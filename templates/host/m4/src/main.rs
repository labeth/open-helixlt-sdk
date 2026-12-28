// ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
//! Host template, Cortex-M4 side. Hello-world level, each step reported on the console
//! (USART2, 115 200 8N1):
//!
//! 1. board into its start state, not checked on a unit (DSP resets held, I2S muted, EXT AMP open, display off);
//! 2. LCD test pattern in SDRAM, LCD started (spec 07);
//! 3. SDK mailbox initialised, M0APP released, its hello and an echo received;
//! 4. panel controller started, READY received, LED 0 blinked through LED commands (spec 06);
//! 5. if a DSP boot stream was built in: both DSPs booted (spec 03 §3), the run-time link
//!    started with OHL (docs/link-protocol.md), the DSP template's echo answered;
//! 6. the M0 brings up USB (spec 08 descriptors) and reports enumeration.
//!
//! The run ends with `host-template: done failures=N`; with feature `semihosting-exit` the
//! simulator exits with N.
#![no_std]
#![no_main]
#![expect(
    clippy::deref_addrof,
    reason = "statics are reached through &raw mut, never through a &mut to a static mut"
)]

use core::fmt::Write;
use cortex_m_rt::entry;
use helixlt_bsp::board::{lcd, mem};
use helixlt_bsp::host::dsp::{self, Attach, Dsp, Event, Link};
use helixlt_bsp::host::panel::{Deadline, PanelLink, State};
use helixlt_bsp::host::Board;
use helixlt_bsp::panel_link::{LedCommand, LedMode, Message};
use helixlt_bsp::test_pattern;
use lpc43xx_hal::gpdma::Gpdma;
use lpc43xx_hal::mailbox::{Dir, Mailbox};
use lpc43xx_hal::{pac, reset};

/// The M0APP image, placed at 0x2000_0000 by memory.x (built first by xtask).
#[link_section = ".m0_image"]
#[used]
static M0_IMAGE: [u8; include_bytes!(concat!(env!("OUT_DIR"), "/m0.bin")).len()] =
    *include_bytes!(concat!(env!("OUT_DIR"), "/m0.bin"));

/// Optional DSP boot stream (bytes of the stored image; stream word = u32 LE, spec 03).
static DSP_LDR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dsp.ldr"));
include!(concat!(env!("OUT_DIR"), "/dsp_crc.rs"));

/// Two frame buffers in SDRAM (spec 07 §1.3).
const FB0: u32 = mem::SDRAM;
const FB1: u32 = mem::SDRAM + lcd::FRAME_BYTES as u32;

/// Host → DSP link bit rate: spec 03 §2.1 requests 23 MHz (20.4 MHz achieved); 2_000_000 is the
/// fallback for DSP code that moves words by core interrupt.
const DSP_LINK_HZ: u32 = 23_000_000;
/// Mailbox message types shared with the M0 side (our own numbering).
const MSG_SERIAL: u16 = 0x0010;
const MSG_USB: u16 = 0x0011;

static LINK_FRAMES_PER_S: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// The two DSP links (message buffers sized for the template's small messages).
static mut LINKS: [helixlt_bsp::host::dsp::LinkSlot<1100, 1100>; 2] = [
    helixlt_bsp::host::dsp::LinkSlot::new(),
    helixlt_bsp::host::dsp::LinkSlot::new(),
];
static mut STREAM: [u32; 0] = [];

struct Report<'a> {
    con: &'a mut lpc43xx_hal::uart::Uart,
    failures: u32,
}

impl Report<'_> {
    // ENGMODEL-LINKS: TR-TPL-HOST-STEP-OK, TR-TPL-HOST-STEP-SKIPPED, TR-TPL-HOST-STEP-FAILED, EVT-TPL-HOST-STEP-OK, EVT-TPL-HOST-STEP-SKIPPED, EVT-TPL-HOST-STEP-FAILED, IF-SDK-TPL-CONSOLE, DO-SDK-TPL-STEP-REPORT
    // TRLC-LINKS: REQ-SDK-300
    fn step(&mut self, name: &str, r: Result<(), &str>) {
        match r {
            Ok(()) => {
                let _ = writeln!(self.con, "host-template: {name}: ok");
            }
            Err(e) if e.starts_with("skip") => {
                let _ = writeln!(self.con, "host-template: {name}: {e}");
            }
            Err(e) => {
                self.failures += 1;
                let _ = writeln!(self.con, "host-template: {name}: FAIL {e}");
            }
        }
    }
}

// ENGMODEL-LINKS: IF-SDK-TEMPLATES, DO-SDK-FIRMWARE-IMAGE
// TRLC-LINKS: REQ-SDK-030
// TRLC-LINKS: REQ-SDK-021
// ENGMODEL-LINKS: SM-SDK-TPL-HOST, STATE-TPL-HOST-RESET, STATE-TPL-HOST-STEPS, STATE-TPL-HOST-DONE, TR-TPL-HOST-SAFE, TR-TPL-HOST-REPORT, EVT-TPL-HOST-BOARD-TAKEN, EVT-TPL-HOST-REPORT, FLOW-SDK-TPL-HOST-BRINGUP, IF-SDK-TPL-CONSOLE, DO-SDK-TPL-STEP-REPORT
// TRLC-LINKS: REQ-SDK-300
#[entry]
fn main() -> ! {
    let mut board = Board::take();
    let mut con = core::mem::replace(
        &mut board.console,
        lpc43xx_hal::uart::Uart::new(
            lpc43xx_hal::uart::Port::Usart2,
            helixlt_bsp::host::divisor(helixlt_bsp::board::uart::USART2_CONSOLE),
        ),
    );
    let _ = writeln!(con, "\nhost-template: hello from the Cortex-M4");
    let mut rep = Report {
        con: &mut con,
        failures: 0,
    };
    if cfg!(feature = "wwdt-test") {
        wwdt_test(&board, rep.con);
    }
    if cfg!(feature = "link-test") {
        // Link test only (`cargo xtask link-test`): DSP boot and links, links started at the
        // fixed time LINK_TEST_START_US so that the simulator's --link-slip times land in the
        // echo window, never in the boot.
        let r = dsp_echo(&board, rep.con);
        rep.step("dsp link", r);
        let failures = rep.failures;
        let _ = writeln!(con, "host-template: done failures={failures}");
        con.flush_blocking();
        exit(failures)
    }
    rep.step("start levels", Ok(()));

    // 2. LCD test pattern.
    // SAFETY: SDRAM is set up by the resident loader (spec 02 §4.2); nothing else uses FB0/FB1.
    let fb = unsafe { core::slice::from_raw_parts_mut(FB0 as *mut u16, lcd::WIDTH * lcd::HEIGHT) };
    test_pattern::fill(fb);
    let lcd_ctl = board.start_lcd(FB0);
    rep.step("lcd test pattern", Ok(()));
    let _ = FB1;
    let _ = lcd_ctl;

    // 3. M0APP and mailbox.
    rep.step("m0 mailbox", m0_hello(&board));

    // 4. Panel LED blink.
    rep.step("panel led blink", panel_blink(&board));

    // 5. DSPs.
    let r = dsp_echo(&board, rep.con);
    rep.step("dsp link", r);
    let fps = LINK_FRAMES_PER_S.load(core::sync::atomic::Ordering::Relaxed);
    if fps > 0 {
        let _ = writeln!(rep.con, "host-template: dsp link: {fps} frames/s on DSP 1");
    }

    // 6. USB (run by the M0).
    let r = usb_status(&board, rep.con);
    rep.step("usb", r);

    let failures = rep.failures;
    let _ = writeln!(con, "host-template: done failures={failures}");
    con.flush_blocking();
    exit(failures)
}

// TRLC-LINKS: REQ-SDK-300
fn m0_hello(board: &Board) -> Result<(), &'static str> {
    if M0_IMAGE.is_empty() {
        return Err("skipped (no M0 image built in)");
    }
    // SAFETY: fixed MMIO blocks.
    let (rgu, creg) = unsafe { (&*pac::Rgu::ptr(), &*pac::Creg::ptr()) };
    // SAFETY: memory.x of both cores reserves the top 4 KiB of AHB SRAM for the mailbox.
    let mb = unsafe { Mailbox::at_base() };
    reset::hold_m0app(rgu);
    mb.init();
    reset::set_m0app_memmap(creg, mem::M0_IMAGE);
    reset::release_m0app(rgu);
    let mut buf = [0u8; 64];
    let hello = wait_msg(board, &mb, &mut buf).ok_or("no hello from M0 within 100 ms")?;
    if hello.0 != 0x0001 {
        return Err("unexpected first message from M0");
    }
    mb.send(Dir::M4ToM0, 0x0042, b"ping")
        .map_err(|_| "mailbox send")?;
    reset::signal_other_core();
    let (ty, n) = wait_msg(board, &mb, &mut buf).ok_or("no echo from M0")?;
    if ty != 0x8042 || &buf[..n] != b"ping" {
        return Err("wrong echo from M0");
    }
    // The unit serial (spec 11) is not read by this template: 0 stands in. The M0 starts USB
    // when it has a serial (spec 08 §2).
    mb.send(Dir::M4ToM0, MSG_SERIAL, &0u32.to_le_bytes())
        .map_err(|_| "mailbox send")?;
    reset::signal_other_core();
    reset::m4_clear_m0_event(creg);
    Ok(())
}

/// Wait for the M0's USB reports; a run without a USB host attached ends at the timeout.
// TRLC-LINKS: REQ-SDK-300
fn usb_status(board: &Board, con: &mut lpc43xx_hal::uart::Uart) -> Result<(), &'static str> {
    if M0_IMAGE.is_empty() {
        return Err("skipped (no M0 image built in)");
    }
    // SAFETY: as in m0_hello.
    let mb = unsafe { Mailbox::at_base() };
    let mut buf = [0u8; 64];
    let t0 = board.timer.now_us();
    while board.timer.now_us().wrapping_sub(t0) < 2_000_000 {
        let Ok(Some((ty, n))) = mb.recv(Dir::M0ToM4, &mut buf) else {
            continue;
        };
        if ty != MSG_USB {
            continue;
        }
        let text = core::str::from_utf8(&buf[..n.min(64)]).unwrap_or("?");
        let _ = writeln!(con, "host-template: usb: {text}");
        if text == "configured" {
            return Ok(());
        }
    }
    Err("skipped (not configured by a USB host within 2 s)")
}

/// How long the M4 waits for each M0 mailbox reply (hello, echo).
const M0_REPLY_TIMEOUT_US: u32 = 100_000;

// TRLC-LINKS: REQ-SDK-300
fn wait_msg(board: &Board, mb: &Mailbox, buf: &mut [u8]) -> Option<(u16, usize)> {
    let t0 = board.timer.now_us();
    loop {
        if let Ok(Some(m)) = mb.recv(Dir::M0ToM4, buf) {
            return Some(m);
        }
        if board.timer.now_us().wrapping_sub(t0) > M0_REPLY_TIMEOUT_US {
            return None;
        }
    }
}

/// LED 0 on, off, on, off, on, off (250 ms each).
const BLINK: [LedMode; 6] = [
    LedMode::On,
    LedMode::Off,
    LedMode::On,
    LedMode::Off,
    LedMode::On,
    LedMode::Off,
];

// TRLC-LINKS: REQ-SDK-300
fn panel_blink(board: &Board) -> Result<(), &'static str> {
    let t = &board.timer;
    let mut link = PanelLink::new();
    link.start(t);
    wait_panel_ready(&mut link, t)?;
    let red = LedCommand::rgb(0x00FF_0000);
    for mode in BLINK {
        let cmd = LedCommand {
            index: 0,
            mode,
            period: 0,
            colour: red,
        };
        let wait = Deadline {
            timer: t,
            timeout_us: 1_000_000,
        };
        if !link.send_led(wait, cmd, |_m: Message| {}) {
            return Err("LED command not accepted (handshake)");
        }
        // Nothing services the link meanwhile: the BSP's USART0 interrupt sends the queued
        // bytes (`cargo xtask panel-test` checks the frames on the wire).
        t.wait_us(250_000);
    }
    Ok(())
}

/// Poll the panel link until the panel reported READY (spec 06).
// TRLC-LINKS: REQ-SDK-300
fn wait_panel_ready(
    link: &mut PanelLink,
    t: &lpc43xx_hal::timer::MicroTimer,
) -> Result<(), &'static str> {
    let t0 = t.now_us();
    while !matches!(link.state, State::Running { .. }) {
        let _ = link.poll(t);
        if t.now_us().wrapping_sub(t0) > 1_500_000 {
            return Err("no READY from the panel within 1.5 s");
        }
    }
    Ok(())
}

// ENGMODEL-LINKS: IF-SDK-TPL-DSP-MESSAGES, FLOW-SDK-TPL-HOST-BRINGUP, DO-SDK-TPL-ECHO
// TRLC-LINKS: REQ-SDK-300
fn dsp_echo(board: &Board, con: &mut lpc43xx_hal::uart::Uart) -> Result<(), &'static str> {
    let _ = &raw const STREAM;
    let stream = load_stream(board, con)?;
    boot_dsps(board, stream)?;
    // The GPDMA is owned once (lpc43xx_hal::periph): no second driver can take it.
    let dma = Gpdma::own(lpc43xx_hal::periph::Gpdma::take().ok_or("GPDMA already owned")?);
    #[cfg(feature = "link-test")]
    wait_link_test_start(board)?;
    let now = board.timer.now_us();
    let _ = writeln!(console(), "host-template: dsp links start at {} us", now);
    // The links live in static RAM, built in place (each is ≈ 30 KiB with the default buffers).
    // SAFETY: used only by this function, once.
    let slots = unsafe { &mut *(&raw mut LINKS) };
    let [s1, s2] = slots;
    let attach = |dsp| Attach {
        dsp,
        dma: &dma,
        now_us: now,
    };
    let links = [
        Link::start_in(s1, attach(Dsp::One)),
        Link::start_in(s2, attach(Dsp::Two)),
    ];
    let mut echo = Echo {
        board,
        dma: &dma,
        links,
        buf: [0u32; 64],
        hello: [false; 2],
        answered: [false; 2],
        sent: [0u32; 2],
        back: [0u32; 2],
    };
    echo.first_echo()?;
    echo.throughput();
    echo.report();
    if echo.back != echo.sent {
        return Err("echoes during the throughput window not all answered");
    }
    if cfg!(feature = "link-test") {
        echo.link_timing();
    }
    for l in echo.links.iter_mut() {
        l.stop(&dma);
    }
    Ok(())
}

/// The DSP boot stream as stream words, in SDRAM after the frame buffers. Source: record 2 of
/// the eMMC when the package carries one (`--package` runs, spec 09 §2.1), else the copy built
/// into the image.
// TRLC-LINKS: REQ-SDK-300
fn load_stream(
    board: &Board,
    con: &mut lpc43xx_hal::uart::Uart,
) -> Result<&'static mut [u32], &'static str> {
    let base = (mem::SDRAM + 2 * lcd::FRAME_BYTES as u32) as *mut u8;
    const MAX: usize = 0x400 * 512; // record 2 partition capacity (spec 09 §2.1)
                                    // SAFETY: SDRAM beyond the two frame buffers is unused by this template.
    let bytes = unsafe { core::slice::from_raw_parts_mut(base, MAX) };
    let (len, source) = read_stream(board, bytes)?;
    if !len.is_multiple_of(4) {
        return Err("DSP stream length not a multiple of 4");
    }
    let crc = helixlt_bsp::emmc_map::crc32(&bytes[..len]);
    let _ = writeln!(con, "host-template: dsp stream: {source}, {len} bytes, crc32 {crc:#010x} (built-in {DSP_LDR_CRC:#010x})");
    // Stream words: the stored bytes read as u32 LE (our toolchain's .ldr, spec 03 "stream word").
    // SAFETY: same buffer, viewed as words; `len` is a multiple of 4 and SDRAM is word aligned.
    let stream = unsafe { core::slice::from_raw_parts_mut(base as *mut u32, len / 4) };
    for w in stream.iter_mut() {
        *w = u32::from_le(*w);
    }
    Ok(stream)
}

/// Fill `bytes` with the stream: (length, source named on the console).
// TRLC-LINKS: REQ-SDK-300
fn read_stream(board: &Board, bytes: &mut [u8]) -> Result<(usize, &'static str), &'static str> {
    let from_emmc = emmc_record2(board, bytes);
    let source = if from_emmc.is_some() {
        "eMMC record 2"
    } else {
        "built-in"
    };
    let len = from_emmc.unwrap_or(0);
    if len != 0 {
        return Ok((len, source));
    }
    if DSP_LDR.is_empty() {
        return Err("skipped (no DSP boot stream in record 2 or built in)");
    }
    bytes[..DSP_LDR.len()].copy_from_slice(DSP_LDR);
    Ok((DSP_LDR.len(), source))
}

/// Length of record 2 read from the eMMC into `bytes`, if the eMMC holds one.
// TRLC-LINKS: REQ-SDK-300
fn emmc_record2(board: &Board, bytes: &mut [u8]) -> Option<usize> {
    let Ok((mut emmc, _)) = helixlt_bsp::host::emmc::BoardEmmc::init(board.clocks.sdio) else {
        return None;
    };
    emmc.read_record(2, bytes).ok().flatten()
}

/// Says what the host saw and what it did (`cargo xtask link-test` looks for it).
const NOT_READY: &str = "DSP not ready: ready line not low within 1 s; both DSPs held in reset";

/// Boot both DSPs from the stream (spec 03 §3), then set the run-time link bit rate. A failed boot
/// leaves both DSPs in reset.
// TRLC-LINKS: REQ-SDK-300
fn boot_dsps(board: &Board, stream: &mut [u32]) -> Result<(), &'static str> {
    dsp::boot(
        dsp::BootClock {
            timer: &board.timer,
            pclk: board.clocks.ssp0,
        },
        dsp::BootImage {
            stream,
            cold: true,
            tag3: dsp::Tag3Order::AsStored,
            app_ready_us: Some(1_000_000),
        },
    )
    .map_err(|e| {
        dsp::hold(Dsp::One);
        dsp::hold(Dsp::Two);
        match e {
            dsp::BootError::Stream(_) => "malformed boot stream",
            dsp::BootError::NotReady => NOT_READY,
        }
    })?;
    // Run-time bit rate: spec 03 §2.1 asks for 23 MHz (20.4 MHz achieved). The DSP template
    // uses chained DMA (ohl_dma.c); DSP_LINK_HZ selects the rate (2 MHz fallback).
    if DSP_LINK_HZ != helixlt_bsp::dsp_link::RUN_BIT_RATE {
        let rate = lpc43xx_hal::ssp::Rate::spec03(board.clocks.ssp0, DSP_LINK_HZ);
        lpc43xx_hal::ssp::Ssp::ssp0().configure(16, lpc43xx_hal::ssp::MODE_3, rate);
        lpc43xx_hal::ssp::Ssp::ssp1().configure(16, lpc43xx_hal::ssp::MODE_3, rate);
    }
    Ok(())
}

/// Link-test build: start the links at the fixed time LINK_TEST_START_US.
// TRLC-LINKS: REQ-SDK-300
#[cfg(feature = "link-test")]
fn wait_link_test_start(board: &Board) -> Result<(), &'static str> {
    if board.timer.now_us() > LINK_TEST_START_US {
        return Err("DSP boot not done by LINK_TEST_START_US");
    }
    while board.timer.now_us() < LINK_TEST_START_US {}
    Ok(())
}

/// The echo payload of the first exchange on each link.
const ECHO: [u32; 2] = [0x1234_5678, 0x9ABC_DEF0];

/// The two running DSP links and the echo exchange's state.
struct Echo<'a> {
    board: &'a Board,
    dma: &'a Gpdma,
    links: [Link<1100, 1100>; 2],
    buf: [u32; 64],
    /// HELLO received, per link.
    hello: [bool; 2],
    /// First echo answered, per link.
    answered: [bool; 2],
    /// Sequenced echoes sent and answered in order, per link.
    sent: [u32; 2],
    back: [u32; 2],
}

impl Echo<'_> {
    /// Send [`ECHO`] on both links and wait (1 s) until both answered it.
    // TRLC-LINKS: REQ-SDK-300
    fn first_echo(&mut self) -> Result<(), &'static str> {
        for l in self.links.iter_mut() {
            l.send(ohl_msg::ECHO_REQ, &ECHO);
        }
        let t0 = self.board.timer.now_us();
        while !(self.answered[0] && self.answered[1]) {
            for k in 0..2 {
                self.poll_first(k, t0)?;
            }
            if self.board.timer.now_us().wrapping_sub(t0) > 1_000_000 {
                self.diag(&mut console());
                return Err("no echo from both DSPs within 1 s");
            }
        }
        Ok(())
    }

    /// Service link `k` and take its HELLO and echo reply; a fault, DMA error or watchdog ends
    /// the test (reported with the counters).
    // TRLC-LINKS: REQ-SDK-300
    fn poll_first(&mut self, k: usize, t0: u32) -> Result<(), &'static str> {
        if let e @ (Event::Fault { .. } | Event::DmaError | Event::NeedsBoot) =
            self.links[k].poll(self.dma, self.board.timer.now_us())
        {
            let mut con = console();
            let _ = writeln!(
                con,
                "host-template: dsp{} event {:?} at {} us after start",
                k + 1,
                e,
                self.board.timer.now_us().wrapping_sub(t0)
            );
            self.diag(&mut con);
            return Err(event_error(e));
        }
        while let Some((ty, n)) = self.links[k].recv(&mut self.buf) {
            match ty {
                ohl_msg::HELLO => self.hello[k] = true,
                ohl_msg::ECHO_REPLY if self.buf[..n.min(64)] == ECHO => self.answered[k] = true,
                _ => {}
            }
        }
        Ok(())
    }

    /// Link throughput: receive buffers per second on DSP 1 over 100 ms (1024-byte frames; at
    /// the spec 03 §2.1 rate of 20.4 MHz ≈ 2490 per second each way). Meanwhile an echo with a
    /// sequence number every 5 ms on both links; the last one must come back, so a disturbance
    /// (e.g. helixlt-sim --link-slip) must have been recovered from.
    // TRLC-LINKS: REQ-SDK-300
    fn throughput(&mut self) {
        let t1 = self.board.timer.now_us();
        let f0 = self.links[0].stats().rx_buffers;
        self.sequenced_echoes(t1);
        let frames = self.links[0].stats().rx_buffers.wrapping_sub(f0);
        LINK_FRAMES_PER_S.store(frames * 10, core::sync::atomic::Ordering::Relaxed);
        self.drain_echoes();
    }

    /// For 100 ms from `t1`: every 5 ms the next sequenced echo on both links.
    // TRLC-LINKS: REQ-SDK-300
    fn sequenced_echoes(&mut self, t1: u32) {
        let mut last_send = t1.wrapping_sub(5_000);
        while self.board.timer.now_us().wrapping_sub(t1) < 100_000 {
            let now = self.board.timer.now_us();
            let tick = now.wrapping_sub(last_send) >= 5_000;
            if tick {
                last_send = now;
            }
            for k in 0..2 {
                self.send_sequenced(k, tick);
                self.rx(k);
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-300
    fn send_sequenced(&mut self, k: usize, tick: bool) {
        if tick && self.links[k].send(ohl_msg::ECHO_REQ, &[0xEC00_0000 + self.sent[k] + 1, 0]) {
            self.sent[k] += 1;
        }
    }

    /// Up to 200 ms for the outstanding sequenced echoes.
    // TRLC-LINKS: REQ-SDK-300
    fn drain_echoes(&mut self) {
        let t2 = self.board.timer.now_us();
        while self.back != self.sent && self.board.timer.now_us().wrapping_sub(t2) < 200_000 {
            for k in 0..2 {
                self.rx(k);
            }
        }
    }

    /// Service link `k` and count its in-order sequenced echo replies.
    // TRLC-LINKS: REQ-SDK-300
    fn rx(&mut self, k: usize) {
        let _ = self.links[k].poll(self.dma, self.board.timer.now_us());
        while let Some((ty, n)) = self.links[k].recv(&mut self.buf) {
            let echo_reply = ty == ohl_msg::ECHO_REPLY && n == 2;
            if echo_reply && self.buf[0] == 0xEC00_0000 + self.back[k] + 1 {
                self.back[k] += 1;
            }
        }
    }

    /// Echo and link counters of both links on the console.
    // TRLC-LINKS: REQ-SDK-300
    fn report(&self) {
        let mut con = console();
        for (k, l) in self.links.iter().enumerate() {
            let s = l.ohl().stats;
            let _ = writeln!(
                con,
                "host-template: dsp{} echoes {}/{}, invalid {} lost {} retx {} realigns {}; ring_full {} tx_repeats {}",
                k + 1,
                self.back[k],
                self.sent[k],
                s.invalid,
                s.lost,
                s.retransmits,
                l.stats().realigns,
                l.stats().rx_ring_full,
                l.stats().tx_repeats
            );
        }
    }

    /// Link counters of both DSPs on the console.
    // TRLC-LINKS: REQ-SDK-300
    fn diag(&self, con: &mut lpc43xx_hal::uart::Uart) {
        for (k, l) in self.links.iter().enumerate() {
            let s = l.ohl().stats;
            let _ = writeln!(
                con,
                "host-template: dsp{} ohl: buffers {} overruns {} rx {} invalid {} lost {} repeats {} accepted {} retx {} realigns {} ring_full {} hello {} echo {}",
                k + 1, l.stats().rx_buffers, l.stats().rx_overruns, s.frames_rx, s.invalid, s.lost, s.repeats, s.accepted, s.retransmits, l.stats().realigns, l.stats().rx_ring_full, self.hello[k], self.answered[k]
            );
            let w = l.last_rx_words();
            let _ = writeln!(
                con,
                "host-template: dsp{} last rx: {:08x} {:08x} {:08x} .. {:08x} align {}",
                k + 1,
                w[0],
                w[1],
                w[2],
                w[3],
                w[4]
            );
        }
    }
}

/// The test error of a link event that ends it.
// TRLC-LINKS: REQ-SDK-300
fn event_error(e: Event) -> &'static str {
    match e {
        Event::Fault { .. } => "DSP fault frame",
        Event::DmaError => "link DMA error",
        _ => "DSP link watchdog",
    }
}

/// Watchdog test (`cargo xtask wwdt-test`): after a watchdog reset report it; otherwise start
/// the WWDT with 50 ms, feed it for 200 ms, then stop feeding: the chip must reset within the
/// time-out (UM10503 §37.7). Reaching the end of the wait is a failure.
// TRLC-LINKS: REQ-SDK-010
fn wwdt_test(board: &Board, con: &mut lpc43xx_hal::uart::Uart) {
    use lpc43xx_hal::wwdt::Wwdt;
    if Wwdt::reset_was_watchdog() {
        Wwdt::clear_reset_flag();
        let _ = writeln!(con, "host-template: wwdt: started after a watchdog reset");
        con.flush_blocking();
        exit(0);
    }
    let t = &board.timer;
    let Some(wd) = lpc43xx_hal::periph::Wwdt::take() else {
        let _ = writeln!(con, "host-template: wwdt: already owned");
        return;
    };
    let w = Wwdt::own(wd, 50_000);
    let t0 = t.now_us();
    while t.now_us().wrapping_sub(t0) < 200_000 {
        w.feed();
        t.wait_us(10_000);
    }
    let _ = writeln!(
        con,
        "host-template: wwdt: fed for 200 ms; feeding stopped at {} us",
        t.now_us()
    );
    con.flush_blocking();
    let t1 = t.now_us();
    while t.now_us().wrapping_sub(t1) < 500_000 {}
    let _ = writeln!(
        con,
        "host-template: wwdt: FAIL no reset 500 ms after the last feed"
    );
    con.flush_blocking();
    exit(1);
}

/// Worst cycle counts of [`Echo::link_timing`] and the number of frames measured.
#[derive(Default)]
struct LinkTiming {
    svc_max: u32,
    idle_max: u32,
    full_max: u32,
    full_n: u32,
    idle_n: u32,
}

impl LinkTiming {
    /// A frame received by `LinkMain::process` in `dt` cycles, with or without payload.
    fn frame(&mut self, payload: bool, dt: u32) {
        if payload {
            self.full_max = dt.max(self.full_max);
            self.full_n += 1;
        } else {
            self.idle_max = dt.max(self.idle_max);
            self.idle_n += 1;
        }
    }
}

const DEMCR: *mut u32 = 0xE000_EDFC as *mut u32;
const DWT_CTRL: *mut u32 = 0xE000_1000 as *mut u32;
const CYCCNT: *const u32 = 0xE000_1004 as *const u32;

fn enable_cycle_counter() {
    // SAFETY: Armv7-M debug registers (ARM ARM C1.6.5 DEMCR.TRCENA, C1.8.7 DWT_CTRL.CYCCNTENA),
    // always present on the Cortex-M4; enabling the cycle counter has no other effect.
    unsafe {
        DEMCR.write_volatile(DEMCR.read_volatile() | (1 << 24));
        DWT_CTRL.write_volatile(DWT_CTRL.read_volatile() | 1);
    }
}

fn cycles() -> u32 {
    // SAFETY: as in enable_cycle_counter; a read of the cycle counter.
    unsafe { CYCCNT.read_volatile() }
}

impl Echo<'_> {
    /// DWT cycle counts of the two link halves (link-test build): `LinkIsr::service` per call,
    /// `LinkMain::process` per idle frame and per full frame (a 240-word echo fills frames both
    /// ways), on link 1. Printed for docs and the host firmware's budget.
    fn link_timing(&mut self) {
        enable_cycle_counter();
        #[cfg(feature = "link-test")]
        for p in &helixlt_bsp::host::dsp::PROFILE {
            p.store(0, core::sync::atomic::Ordering::Relaxed);
        }
        let LinkTiming {
            svc_max,
            idle_max,
            full_max,
            full_n,
            idle_n,
        } = self.measure_link_timing();
        let _ = writeln!(
            console(),
            "host-template: link-timing: service max {svc_max} cyc; process idle frame max {idle_max} cyc ({idle_n}), payload frame max {full_max} cyc ({full_n}); at 204 MHz"
        );
        #[cfg(feature = "link-test")]
        print_link_profile();
    }

    /// 60 ms of link 1 service with full frames both ways: a 240-word echo whenever one fits.
    fn measure_link_timing(&mut self) -> LinkTiming {
        let (l, buf, board) = (&mut self.links[0], &mut self.buf, self.board);
        let big = [0x5A5A_0000u32; 240];
        let mut t = LinkTiming::default();
        let t0 = board.timer.now_us();
        while board.timer.now_us().wrapping_sub(t0) < 60_000 {
            if l.send_room() > big.len() {
                let _ = l.send(ohl_msg::ECHO_REQ, &big);
            }
            let c0 = cycles();
            l.isr.service(self.dma);
            t.svc_max = t.svc_max.max(cycles().wrapping_sub(c0));
            let (rx0, in0) = (l.ohl().stats.frames_rx, l.ohl().stats.accepted);
            let c1 = cycles();
            let _ = l.main.process(board.timer.now_us());
            let dt = cycles().wrapping_sub(c1);
            if l.ohl().stats.frames_rx != rx0 {
                t.frame(l.ohl().stats.accepted != in0, dt);
            }
            while l.recv(buf).is_some() {}
        }
        t
    }
}

/// Per-stage maximum cycle counts of the link (`helixlt-bsp/link-profile`).
#[cfg(feature = "link-test")]
fn print_link_profile() {
    let p: [u32; 10] = core::array::from_fn(|i| {
        helixlt_bsp::host::dsp::PROFILE[i].load(core::sync::atomic::Ordering::Relaxed)
    });
    let _ = writeln!(
        console(),
        "host-template: link-stages (max cyc): control {} tx-top-up {} rx-select {} frame {} search {} tx-top-up {} | totals: idle {} rx-payload {} tx-payload {} searched {}",
        p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9]
    );
}

/// Link start time of the link-test build (µs since reset); `cargo xtask link-test` places
/// its slips after it.
#[cfg(feature = "link-test")]
const LINK_TEST_START_US: u32 = 400_000;

// TRLC-LINKS: REQ-SDK-300
fn console() -> lpc43xx_hal::uart::Uart {
    lpc43xx_hal::uart::Uart::new(
        lpc43xx_hal::uart::Port::Usart2,
        helixlt_bsp::host::divisor(helixlt_bsp::board::uart::USART2_CONSOLE),
    )
}

/// SDK message types (docs/link-protocol.md §4).
mod ohl_msg {
    pub const HELLO: u16 = 0x8001;
    pub const ECHO_REQ: u16 = 0x0002;
    pub const ECHO_REPLY: u16 = 0x8002;
}

// TRLC-LINKS: REQ-SDK-300
#[cfg(feature = "semihosting-exit")]
fn exit(code: u32) -> ! {
    // Semihosting SYS_EXIT_EXTENDED (0x20) with {ADP_Stopped_ApplicationExit, code}.
    let block = [0x2_0026u32, code];
    // SAFETY: semihosting call; only built for the simulator.
    unsafe {
        core::arch::asm!("bkpt 0xAB", in("r0") 0x20u32, in("r1") block.as_ptr(), options(nostack));
    }
    loop {
        cortex_m::asm::wfi();
    }
}

// TRLC-LINKS: REQ-SDK-300
#[cfg(not(feature = "semihosting-exit"))]
fn exit(_code: u32) -> ! {
    loop {
        cortex_m::asm::wfi();
    }
}

// TRLC-LINKS: REQ-SDK-300
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let mut con = lpc43xx_hal::uart::Uart::new(
        lpc43xx_hal::uart::Port::Usart2,
        helixlt_bsp::host::divisor(helixlt_bsp::board::uart::USART2_CONSOLE),
    );
    let _ = writeln!(con, "host-template: PANIC {info}");
    con.flush_blocking();
    exit(255)
}
