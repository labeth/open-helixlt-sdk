// ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
//! Bring-up probe (docs/bringup-probe.md): a read-only survey of the board that answers the
//! open real-unit questions, reported as text on the console (USART2) and over USB (a
//! vendor-specific interface: bulk IN 0x81 returns the report).
//!
//! Not for a unit yet: it drives pins for which no source says that they are outputs on this board
//! (docs/bringup-probe.md), so it builds only with `semihosting-exit`, for the simulator.
//!
//! It has no code that writes the eMMC, the SPIFI flash, OTP or EEPROM or programs the panel
//! controller. The host's I2S0 transmitter stays muted. It drives the pins that `Board::take` and the
//! DSP boot drive (spec 02 §8, spec 03 §3.3). SDRAM (volatile) is written by the size probe and
//! restored.
//!
//! Sections (each line `key: value`):
//! - `loader.*`: SCU pin functions, GPIO levels and UART line settings as the resident loader
//!   left them (read before the board is touched): console pins, board straps;
//! - `cgu.*`: clock generation registers (PLL1, PLL0USB, base clocks) as running;
//! - `emc.*`, `sdram.*`: SDRAM controller settings and a non-destructive size probe;
//! - `switch.*`: host-read switch scans at idle (spec 10 §3.4);
//! - `adc0.*`: all ADC0 channels (pedal channel order, spec 10 §3.1);
//! - `dsp.*`: ready lines before and after the boot of the probe's DSP stream, OHL link state on
//!   both sides (word order / 16-bit phase), DSP counters (spec 03 §2, docs/link-protocol.md).
#![no_std]
#![no_main]
#![expect(
    clippy::deref_addrof,
    reason = "statics are reached through &raw mut, never through a &mut to a static mut"
)]

#[cfg(not(feature = "semihosting-exit"))]
compile_error!(
    "the probe is for the simulator only: docs/bringup-probe.md; use `cargo xtask probe --sim`"
);

use core::fmt::Write;
use cortex_m_rt::entry;
use helixlt_bsp::board::mem;
use helixlt_bsp::host::dsp::{self, Attach, Dsp, Event, Link};
use helixlt_bsp::host::switches::HostSwitches;
use helixlt_bsp::host::{gpio, Board};
use helixlt_bsp::pins;
use lpc43xx_hal::adc::Adc;
use lpc43xx_hal::gpdma::Gpdma;
use lpc43xx_hal::reg::rd_abs;

/// Read a register of one of the blocks listed above (SCU, GPIO, UART LCR/FDR, CGU, EMC).
// TRLC-LINKS: REQ-SDK-303, REQ-SDK-304
fn rd(addr: usize) -> u32 {
    // SAFETY: every caller passes BASE + offset of a documented register (UM10503 Tables cited
    // at the constants), 4-aligned; the UART reads are guarded by their CCU1 clock status and
    // the SCU, GPIO, CGU and EMC clocks run after the resident loader.
    unsafe { rd_abs(addr) }
}
use lpc43xx_hal::usb::{Dir, Ep, EpConfig, Event as UsbEvent, Usb0, UsbMem};

/// DSP boot stream of the probe (templates/dsp built with TEMPLATE_NO_AUDIO: no DAI pin driven).
static DSP_LDR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dsp.ldr"));
include!(concat!(env!("OUT_DIR"), "/dsp_crc.rs"));

const REPORT_BYTES: usize = 12 * 1024;
static mut REPORT: [u8; REPORT_BYTES] = [0; REPORT_BYTES];
static mut USB_MEM: UsbMem = UsbMem::new();
static mut EP0_BUF: [u8; 512] = [0; 512];
static mut LINKS: [helixlt_bsp::host::dsp::LinkSlot<512, 1024>; 2] = [
    helixlt_bsp::host::dsp::LinkSlot::new(),
    helixlt_bsp::host::dsp::LinkSlot::new(),
];

/// The report text.
struct Report {
    buf: &'static mut [u8; REPORT_BYTES],
    len: usize,
}

impl Write for Report {
    // TRLC-LINKS: REQ-SDK-304
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let n = s.len().min(REPORT_BYTES - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

// Register blocks read (UM10503): SCU SFS at 0x40086000 + 4 × (32 × group + pin) (ch. 16),
// GPIO PIN/DIR at 0x400F6100 / 0x400F6000 + 4 × port (ch. 18, Table 242), UART LCR/FDR at
// +0x0C/+0x28 (ch. 40/41), CGU at 0x40050000 (ch. 13), EMC at 0x40005000 (ch. 21).
const SCU: usize = 0x4008_6000;
const GPIO_DIR: usize = 0x400F_6000;
const GPIO_PIN: usize = 0x400F_6100;
const UARTS: [(&str, usize); 4] = [
    ("usart0", 0x4008_1000),
    ("uart1", 0x4008_2000),
    ("usart2", 0x400C_1000),
    ("usart3", 0x400C_2000),
];
const CGU: usize = 0x4005_0000;
const CGU_REGS: [(&str, usize); 10] = [
    ("pll0usb_stat", 0x1C),
    ("pll0usb_ctrl", 0x20),
    ("pll0usb_mdiv", 0x24),
    ("pll0usb_np_div", 0x28),
    ("pll1_stat", 0x40),
    ("pll1_ctrl", 0x44),
    ("idiva_ctrl", 0x48),
    ("base_m4_clk", 0x6C),
    ("base_usb0_clk", 0x60),
    ("base_spifi_clk", 0x70),
];
const EMC: usize = 0x4000_5000;
const EMC_REGS: [(&str, usize); 5] = [
    ("control", 0x000),
    ("config", 0x008),
    ("dynamiccontrol", 0x020),
    ("dynamicconfig0", 0x100),
    ("dynamicrascas0", 0x104),
];

// TRLC-LINKS: REQ-SDK-030
// ENGMODEL-LINKS: FLOW-SDK-TPL-PROBE-REPORT, IF-SDK-TPL-CONSOLE, DO-SDK-TPL-PROBE-REPORT
// TRLC-LINKS: REQ-SDK-303, REQ-SDK-304
#[entry]
fn main() -> ! {
    // SAFETY: REPORT is used only through this value.
    let mut r = Report {
        buf: unsafe { &mut *(&raw mut REPORT) },
        len: 0,
    };
    let _ = writeln!(r, "probe: open-helixlt bring-up probe v1");
    loader_state(&mut r);
    // Start levels first thing after the read-only snapshot: DSP resets held, I2S0 transmitter muted,
    // EXT AMP and display off (spec 02 §8; not checked on a unit).
    let mut board = Board::take();
    clocks(&mut r, &board);
    sdram(&mut r);
    switches(&mut r, &board);
    adc(&mut r);
    dsp_probe(&mut r, &board);
    let _ = writeln!(r, "probe: end");

    let mut con = core::mem::replace(
        &mut board.console,
        lpc43xx_hal::uart::Uart::new(
            lpc43xx_hal::uart::Port::Usart2,
            helixlt_bsp::host::divisor(helixlt_bsp::board::uart::USART2_CONSOLE),
        ),
    );
    let text = &r.buf[..r.len];
    for chunk in text.chunks(64) {
        let _ = con.write_str(core::str::from_utf8(chunk).unwrap_or("?"));
    }
    con.flush_blocking();
    serve_usb(&board, text)
}

/// Pins, GPIO levels and UART settings as the resident loader left them.
// TRLC-LINKS: REQ-SDK-304
fn loader_state(r: &mut Report) {
    loader_pins(r);
    for port in 0..8usize {
        let _ = writeln!(
            r,
            "loader.gpio{port}: dir {:08x} pin {:08x}",
            rd(GPIO_DIR + 4 * port),
            rd(GPIO_PIN + 4 * port)
        );
    }
    loader_uarts(r);
}

/// SCU pin function bytes, one line per pin group.
// TRLC-LINKS: REQ-SDK-304
fn loader_pins(r: &mut Report) {
    for g in 0..16usize {
        let _ = write!(r, "loader.sfs.{g:x}:");
        for p in 0..32usize {
            let _ = write!(r, " {:02x}", rd(SCU + 4 * (32 * g + p)) & 0xFF);
        }
        let _ = writeln!(r);
    }
}

/// UART line settings of the UARTs whose register clock runs.
// TRLC-LINKS: REQ-SDK-304
fn loader_uarts(r: &mut Report) {
    // A UART's registers are read only when its register clock runs (CCU1 CLK_M4_x STAT bit 0,
    // UM10503 ch. 13): a peripheral access with its branch clock off faults.
    // SAFETY: CCU1 is a fixed MMIO block; only status registers are read.
    let ccu1 = unsafe { &*lpc43xx_pac::Ccu1::ptr() };
    let running = [
        ccu1.clk_m4_usart0_stat().read().bits() & 1 != 0,
        ccu1.clk_m4_uart1_stat().read().bits() & 1 != 0,
        ccu1.clk_m4_usart2_stat().read().bits() & 1 != 0,
        ccu1.clk_m4_usart3_stat().read().bits() & 1 != 0,
    ];
    for ((name, base), on) in UARTS.into_iter().zip(running) {
        if on {
            // LCR and FDR only: reading DLL/DLM needs DLAB set (a write).
            let _ = writeln!(
                r,
                "loader.{name}: lcr {:02x} fdr {:02x}",
                rd(base + 0x0C) & 0xFF,
                rd(base + 0x28) & 0xFF
            );
        } else {
            let _ = writeln!(r, "loader.{name}: clock off");
        }
    }
}

// TRLC-LINKS: REQ-SDK-304
fn clocks(r: &mut Report, board: &Board) {
    for (name, off) in CGU_REGS {
        let _ = writeln!(r, "cgu.{name}: {:08x}", rd(CGU + off));
    }
    let c = &board.clocks;
    let _ = writeln!(
        r,
        "cgu.derived: m4 {} ssp0 {} sdio {} Hz",
        c.m4, c.ssp0, c.sdio
    );
}

const MIB: u32 = 1024 * 1024;

/// SDRAM: EMC settings and an alias probe. Markers are written at 8, 16 and 32 MiB and at 0,
/// the original words saved and restored; the first offset that reads back the marker of
/// offset 0 is the size (a smaller device repeats in the CS0 window). No alias: 64 MiB, the
/// largest device the EMC supports (spec 02 §2). Nothing at or above 64 MiB is accessed.
// TRLC-LINKS: REQ-SDK-303, REQ-SDK-304
fn sdram(r: &mut Report) {
    for (name, off) in EMC_REGS {
        let _ = writeln!(r, "emc.{name}: {:08x}", rd(EMC + off));
    }
    let (size, base) = sdram_alias();
    match size {
        Some(s) => {
            let _ = writeln!(r, "sdram.size_mib: {}", s / MIB);
        }
        None => {
            let _ = writeln!(
                r,
                "sdram.size_mib: 64 (no alias up to 32 MiB; base marker {base:08x})"
            );
        }
    }
}

// TRLC-LINKS: REQ-SDK-303, REQ-SDK-304
fn sdram_word(o: u32) -> *mut u32 {
    (mem::SDRAM + o) as *mut u32
}

/// The alias probe: (first offset that reads back the marker of offset 0, that marker).
// TRLC-LINKS: REQ-SDK-303, REQ-SDK-304
fn sdram_alias() -> (Option<u32>, u32) {
    let offs = [32 * MIB, 16 * MIB, 8 * MIB, 0];
    let mut saved = [0u32; 4];
    // SAFETY: SDRAM is not used by this image (memory.x); every word written is restored.
    unsafe {
        for (k, &o) in offs.iter().enumerate() {
            saved[k] = sdram_word(o).read_volatile();
        }
        for (k, &o) in offs.iter().enumerate() {
            sdram_word(o).write_volatile(0x5D5D_0000 | k as u32);
        }
        let base = sdram_word(0).read_volatile();
        let size = offs
            .iter()
            .rev()
            .skip(1)
            .copied()
            .find(|&o| sdram_word(o).read_volatile() == base);
        for (k, &o) in offs.iter().enumerate().rev() {
            sdram_word(o).write_volatile(saved[k]);
        }
        (size, base)
    }
}

/// Host-read switches at idle: 8 scans (spec 10 §3.4; bit i = switch 32 + i pressed).
// TRLC-LINKS: REQ-SDK-304
fn switches(r: &mut Report, board: &Board) {
    let _ = write!(r, "switch.idle_scans:");
    for _ in 0..8 {
        let _ = write!(r, " {:04x}", HostSwitches::scan(&board.timer));
        board.timer.wait_us(1000);
    }
    let _ = writeln!(r);
    let _ = writeln!(r, "switch.toe_line: {}", gpio(&pins::SW_TOE).read() as u8);
}

/// All eight ADC0 channels, mean of 8 conversions (pedals on 2, 5, 7 per spec 10 §3.1).
// TRLC-LINKS: REQ-SDK-304
fn adc(r: &mut Report) {
    let Some(p) = lpc43xx_hal::periph::Adc0::take() else {
        let _ = writeln!(r, "adc0: already owned");
        return;
    };
    let mut a = Adc::own(p, helixlt_bsp::host::pedals::ADC0_CLKDIV);
    let _ = write!(r, "adc0.mean8:");
    for ch in 0..8u8 {
        let mut sum = 0u32;
        for _ in 0..8 {
            sum += a.read(ch) as u32;
        }
        let _ = write!(r, " {}", sum / 8);
    }
    let _ = writeln!(r);
}

// TRLC-LINKS: REQ-SDK-304
fn ready(d: &pins::PinAssign) -> u8 {
    gpio(d).read() as u8
}

/// DSP boot and link: ready-line levels, OHL frame offset on the host, the DSP receiver's
/// 16-bit phase. The DSPs are held in reset again at the end.
// TRLC-LINKS: REQ-SDK-304
fn dsp_probe(r: &mut Report, board: &Board) {
    let _ = writeln!(
        r,
        "dsp.ready_in_reset: dsp1 {} dsp2 {}",
        ready(&pins::DSP1_READY_N),
        ready(&pins::DSP2_READY_N)
    );
    if DSP_LDR.is_empty() || !DSP_LDR.len().is_multiple_of(4) {
        let _ = writeln!(r, "dsp.skipped: no probe DSP stream built in");
        return;
    }
    let _ = writeln!(
        r,
        "dsp.stream: {} bytes crc32 {DSP_LDR_CRC:08x}",
        DSP_LDR.len()
    );
    let res = dsp::boot(
        dsp::BootClock {
            timer: &board.timer,
            pclk: board.clocks.ssp0,
        },
        dsp::BootImage {
            stream: stream_in_sdram(),
            cold: true,
            tag3: dsp::Tag3Order::AsStored,
            app_ready_us: Some(1_000_000),
        },
    );
    let _ = writeln!(
        r,
        "dsp.boot: {} (application ready = ready line high then low, FLAG{} assumed); ready now dsp1 {} dsp2 {}",
        boot_outcome(res),
        helixlt_bsp::board::dsp_timing::READY_FLAG,
        ready(&pins::DSP1_READY_N),
        ready(&pins::DSP2_READY_N)
    );
    link_probe(r, board);
}

/// Both OHL links: state on the host and the DSP side's stats reply; then both DSPs are held in
/// reset again.
// TRLC-LINKS: REQ-SDK-304
fn link_probe(r: &mut Report, board: &Board) {
    let Some(p) = lpc43xx_hal::periph::Gpdma::take() else {
        let _ = writeln!(r, "dsp: GPDMA already owned");
        return;
    };
    let dma = Gpdma::own(p);
    // SAFETY: used only here, once.
    let slots = unsafe { &mut *(&raw mut LINKS) };
    let [s1, s2] = slots;
    let now = board.timer.now_us();
    let attach = |dsp| Attach {
        dsp,
        dma: &dma,
        now_us: now,
    };
    let links = [
        Link::start_in(s1, attach(Dsp::One)),
        Link::start_in(s2, attach(Dsp::Two)),
    ];
    let mut probe = LinkProbe {
        board,
        dma: &dma,
        links,
        stats: [[0u32; 5]; 2],
        got: [false; 2],
        up: [false; 2],
        asked: [false; 2],
        buf: [0u32; 16],
    };
    probe.collect();
    probe.report(r);
    dsp::hold(Dsp::One);
    dsp::hold(Dsp::Two);
}

/// The probe's stream words in SDRAM (u32 LE of the stored bytes, spec 03 §3.1).
// TRLC-LINKS: REQ-SDK-304
fn stream_in_sdram() -> &'static mut [u32] {
    let words = DSP_LDR.len() / 4;
    // SAFETY: SDRAM is unused by this image; the size probe has restored it.
    let stream = unsafe { core::slice::from_raw_parts_mut(mem::SDRAM as *mut u32, words) };
    for (k, w) in stream.iter_mut().enumerate() {
        let b = &DSP_LDR[4 * k..4 * k + 4];
        *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    }
    stream
}

// TRLC-LINKS: REQ-SDK-304
fn boot_outcome(res: Result<(), dsp::BootError>) -> &'static str {
    match res {
        Ok(()) => "ok",
        Err(dsp::BootError::NotReady) => "not ready",
        Err(dsp::BootError::Stream(_)) => "bad stream",
    }
}

/// Both DSP links of the probe and what they reported.
struct LinkProbe<'a> {
    board: &'a Board,
    dma: &'a Gpdma,
    links: [Link<512, 1024>; 2],
    /// The DSP side's stats reply (version, frames_valid, resyncs, odd_phase, rx_words).
    stats: [[u32; 5]; 2],
    got: [bool; 2],
    up: [bool; 2],
    asked: [bool; 2],
    buf: [u32; 16],
}

impl LinkProbe<'_> {
    /// Service both links for up to 1.5 s, until both DSPs answered the stats request.
    // TRLC-LINKS: REQ-SDK-304
    fn collect(&mut self) {
        let t0 = self.board.timer.now_us();
        while !(self.got[0] && self.got[1])
            && self.board.timer.now_us().wrapping_sub(t0) < 1_500_000
        {
            for k in 0..2 {
                self.poll(k);
            }
        }
    }

    /// Service link `k`; ask for the stats once it is up.
    // TRLC-LINKS: REQ-SDK-304
    fn poll(&mut self, k: usize) {
        match self.links[k].poll(self.dma, self.board.timer.now_us()) {
            Event::Up { .. } | Event::Restarted { .. } => self.up[k] = true,
            Event::NeedsBoot => {}
            _ => {}
        }
        if self.up[k] && !self.asked[k] {
            self.asked[k] = self.links[k].send(0x0006, &[]);
        }
        self.take_stats(k);
    }

    // TRLC-LINKS: REQ-SDK-304
    fn take_stats(&mut self, k: usize) {
        while let Some((ty, n)) = self.links[k].recv(&mut self.buf) {
            if ty == 0x8006 && n >= 5 {
                self.stats[k].copy_from_slice(&self.buf[..5]);
                self.got[k] = true;
            }
        }
    }

    /// Both links' state and the DSP side's stats; each link is stopped after its lines.
    // TRLC-LINKS: REQ-SDK-304
    fn report(&mut self, r: &mut Report) {
        for k in 0..2 {
            self.report_link(r, k);
            self.links[k].stop(self.dma);
        }
    }

    // TRLC-LINKS: REQ-SDK-304
    fn report_link(&self, r: &mut Report, k: usize) {
        let l = &self.links[k];
        let s = l.ohl().stats;
        let w = l.last_rx_words();
        let _ = writeln!(
            r,
            "dsp{}.link: up {} host_offset16 {} (512 = aligned) host_rx {} invalid {} lost {} realigns {}",
            k + 1,
            self.up[k] as u8,
            w[4],
            s.frames_rx,
            s.invalid,
            s.lost,
            l.stats().realigns
        );
        if !self.got[k] {
            let _ = writeln!(r, "dsp{}.dsp_side: no stats reply", k + 1);
            return;
        }
        let st = self.stats[k];
        let _ = writeln!(
            r,
            "dsp{}.dsp_side: version {} frames_valid {} resyncs {} odd_phase {} rx_words {}",
            k + 1,
            st[0],
            st[1],
            st[2],
            st[3],
            st[4]
        );
    }
}

// ------------------------------------------------------------------ USB (vendor interface)

/// pid.codes test VID/PID (0x1209/0x0001, "for testing only"); the probe's own PID is an owner
/// decision (docs/bringup-probe.md).
const VID: u16 = 0x1209;
const PID: u16 = 0x0001;
const DEVICE: [u8; 18] = [
    18,
    1,
    0x00,
    0x02,
    0xFF,
    0x00,
    0x00,
    64,
    VID as u8,
    (VID >> 8) as u8,
    PID as u8,
    (PID >> 8) as u8,
    0x01,
    0x00,
    1,
    2,
    3,
    1,
];
const QUALIFIER: [u8; 10] = [10, 6, 0x00, 0x02, 0xFF, 0x00, 0x00, 64, 1, 0];
/// Configuration: one vendor interface, bulk OUT 0x01 and bulk IN 0x81 (`mps` 512 / 64).
// TRLC-LINKS: REQ-SDK-304
const fn config(mps: u16) -> [u8; 32] {
    [
        9,
        2,
        32,
        0,
        1,
        1,
        0,
        0xC0,
        50, // config, self-powered
        9,
        4,
        0,
        0,
        2,
        0xFF,
        0x00,
        0x00,
        0, // interface 0, vendor
        7,
        5,
        0x81,
        2,
        mps as u8,
        (mps >> 8) as u8,
        0, // bulk IN
        7,
        5,
        0x01,
        2,
        mps as u8,
        (mps >> 8) as u8,
        0, // bulk OUT
    ]
}
const CONFIG_HS: [u8; 32] = config(512);
const CONFIG_FS: [u8; 32] = config(64);
const STRINGS: [&str; 3] = ["open-helixlt", "bring-up probe", "0"];

// ENGMODEL-LINKS: IF-SDK-TPL-PROBE-USB, FLOW-SDK-TPL-PROBE-REPORT, DO-SDK-TPL-PROBE-REPORT
// TRLC-LINKS: REQ-SDK-304
fn serve_usb(board: &Board, text: &[u8]) -> ! {
    // SAFETY: USB_MEM and EP0_BUF are handed to this loop once.
    let mut usb = Usb0::new(unsafe { &mut *(&raw mut USB_MEM) });
    let ep0 = unsafe { &mut *(&raw mut EP0_BUF) };
    usb.connect(false);
    let mut server = UsbServer {
        usb,
        ep0,
        text,
        hs: true,
        configured: false,
        pos: 0,
        mps: 512,
        sent_once: false,
    };
    let t0 = board.timer.now_us();
    loop {
        server.event();
        #[cfg(feature = "semihosting-exit")]
        if server.sent_once || board.timer.now_us().wrapping_sub(t0) > 1_000_000 {
            exit(0);
        }
        let _ = (server.sent_once, t0);
    }
}

/// The vendor-interface device: control requests on endpoint 0, the report on bulk IN 0x81.
struct UsbServer<'a> {
    usb: Usb0,
    ep0: &'static mut [u8; 512],
    text: &'a [u8],
    hs: bool,
    configured: bool,
    /// Next report byte to send (past the end: the zero-length end packet was queued).
    pos: usize,
    mps: usize,
    /// The whole report went out at least once.
    sent_once: bool,
}

impl UsbServer<'_> {
    // TRLC-LINKS: REQ-SDK-304
    fn event(&mut self) {
        match self.usb.poll() {
            UsbEvent::Reset => {
                self.configured = false;
                self.hs = false;
            }
            UsbEvent::PortChange { high_speed } => self.hs = high_speed,
            UsbEvent::Setup(raw) => self.setup(raw),
            UsbEvent::Complete(bits) => self.complete(bits),
            UsbEvent::Suspend | UsbEvent::None => {}
        }
    }

    // TRLC-LINKS: REQ-SDK-304
    fn ep0_addr(&self) -> u32 {
        self.ep0.as_ptr() as u32
    }

    /// Start a transfer; one that is too long for the controller stalls the endpoint, so that the host
    /// sees an error instead of wrong data.
    // TRLC-LINKS: REQ-SDK-304, REQ-SDK-541
    fn start(&mut self, at: Ep, addr: u32, len: usize) {
        if self.usb.start(at, addr, len).is_err() {
            self.usb.stall(at.num, at.dir);
        }
    }

    // TRLC-LINKS: REQ-SDK-304
    fn setup(&mut self, raw: [u8; 8]) {
        let (rt, req) = (raw[0], raw[1]);
        let value = u16::from_le_bytes([raw[2], raw[3]]);
        let len = u16::from_le_bytes([raw[6], raw[7]]) as usize;
        let addr = self.ep0_addr();
        match (rt, req) {
            (0x80, 0x06) => self.get_descriptor(value, len),
            (0x80, 0x00) => self.reply(&[1, 0], len),
            (0x80, 0x08) => self.reply(&[self.configured as u8], len),
            (0x00, 0x05) => {
                self.usb.set_address((value & 0x7F) as u8);
                self.start(Ep::new(0, Dir::In), addr, 0);
            }
            (0x00, 0x09) => self.set_configuration(value),
            (0x00, 0x01) | (0x00, 0x03) | (0x01, 0x0B) | (0x02, 0x01) => {
                self.start(Ep::new(0, Dir::In), addr, 0)
            }
            _ => self.usb.stall(0, Dir::In),
        }
    }

    /// Data stage of `d` (at most the `len` the host asked for), then the status stage.
    // TRLC-LINKS: REQ-SDK-304
    fn reply(&mut self, d: &[u8], len: usize) {
        let n = d.len().min(len);
        self.ep0[..n].copy_from_slice(&d[..n]);
        let addr = self.ep0_addr();
        self.start(Ep::new(0, Dir::In), addr, n);
        self.start(Ep::new(0, Dir::Out), addr, 0);
    }

    // TRLC-LINKS: REQ-SDK-304
    fn get_descriptor(&mut self, value: u16, len: usize) {
        let (ty, idx) = ((value >> 8) as u8, value as u8);
        match ty {
            1 => self.reply(&DEVICE, len),
            2 => self.reply(if self.hs { &CONFIG_HS } else { &CONFIG_FS }, len),
            6 => self.reply(&QUALIFIER, len),
            3 => self.string(idx, len),
            _ => self.usb.stall(0, Dir::In),
        }
    }

    // TRLC-LINKS: REQ-SDK-304
    fn string(&mut self, idx: u8, len: usize) {
        let mut d = [0u8; 64];
        let n = string_bytes(idx, &mut d);
        if n == 0 {
            self.usb.stall(0, Dir::In);
        } else {
            self.reply(&d[..n], len);
        }
    }

    // TRLC-LINKS: REQ-SDK-304
    fn set_configuration(&mut self, value: u16) {
        let addr = self.ep0_addr();
        self.configured = value == 1;
        if self.configured {
            self.mps = if self.hs { 512 } else { 64 };
            let mps = self.mps as u16;
            self.usb
                .configure_ep(Ep::new(1, Dir::In), EpConfig::bulk(mps));
            self.usb
                .configure_ep(Ep::new(1, Dir::Out), EpConfig::bulk(mps));
            self.pos = 0;
            self.send_chunk();
        }
        self.start(Ep::new(0, Dir::In), addr, 0);
    }

    /// Bulk IN 0x81 done: next chunk, then a zero-length packet marking the end, then the
    /// report again from the start.
    // TRLC-LINKS: REQ-SDK-304
    fn complete(&mut self, bits: u32) {
        let bulk_in_done = bits & (1 << 17) != 0;
        if !(bulk_in_done && self.configured) {
            return;
        }
        if self.pos > self.text.len() {
            self.pos = 0;
            self.sent_once = true;
        }
        self.send_chunk();
    }

    /// Queue the next part of the report on bulk IN (≤ 16 KiB per transfer; a transfer that is
    /// not a multiple of `mps` ends with a short packet, so the host sees the end).
    // TRLC-LINKS: REQ-SDK-304
    fn send_chunk(&mut self) {
        let n = (self.text.len() - self.pos).min(16 * 1024 / self.mps * self.mps);
        self.start(
            Ep::new(1, Dir::In),
            self.text[self.pos..].as_ptr() as u32,
            n,
        );
        self.pos += n.max(1); // n = 0: the zero-length end packet; pos then passes the end
    }
}

/// String descriptor `idx` (0: the language list) in `d`; its length, 0 if there is none.
// TRLC-LINKS: REQ-SDK-304
fn string_bytes(idx: u8, d: &mut [u8; 64]) -> usize {
    if idx == 0 {
        d[..4].copy_from_slice(&[4, 3, 0x09, 0x04]);
        4
    } else if let Some(s) = STRINGS.get(idx as usize - 1) {
        helixlt_bsp::usb::string_descriptor(s.as_bytes(), d)
    } else {
        0
    }
}

// TRLC-LINKS: REQ-SDK-304
#[cfg(feature = "semihosting-exit")]
fn exit(code: u32) -> ! {
    let block = [0x2_0026u32, code];
    // SAFETY: semihosting SYS_EXIT_EXTENDED; built for the simulator only.
    unsafe {
        core::arch::asm!("bkpt 0xAB", in("r0") 0x20u32, in("r1") block.as_ptr(), options(nostack));
    }
    loop {
        cortex_m::asm::wfi();
    }
}

// TRLC-LINKS: REQ-SDK-304
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let mut con = lpc43xx_hal::uart::Uart::new(
        lpc43xx_hal::uart::Port::Usart2,
        helixlt_bsp::host::divisor(helixlt_bsp::board::uart::USART2_CONSOLE),
    );
    let _ = writeln!(con, "probe: PANIC {info}");
    loop {
        cortex_m::asm::wfi();
    }
}
