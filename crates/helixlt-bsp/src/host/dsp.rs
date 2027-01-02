// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Host side of the DSP links: SPI-slave boot by programmed I/O (spec 03 §3.3) and the run-time
//! link: continuous full-duplex GPDMA with two buffers per direction (spec 03 §4) carrying OHL,
//! our own protocol (docs/link-protocol.md).
use super::gpio;
use crate::board::{dma as d, dsp_timing as t};
use crate::dsp_link::{self, boot_frames, payload_words, zero_fill_wait_us, KERNEL_WORDS};
use crate::ohl::{self, Frame, FRAME_WORDS};
use crate::silence::Silence;
use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::ops::Range;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

/// 16-bit SPI frames per link frame.
const FRAME_HALFWORDS: usize = 2 * FRAME_WORDS;
use crate::pins;
use lpc43xx_hal::gpdma::{config, ChannelConfig, Control, Gpdma, Lli};
use lpc43xx_hal::ssp::{Rate, Ssp, MODE_3};
use lpc43xx_hal::timer::MicroTimer;

/// Which DSP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dsp {
    One,
    Two,
}

struct Wiring {
    cs: &'static pins::PinAssign,
    reset: &'static pins::PinAssign,
    ready: &'static pins::PinAssign,
    rx_ch: u8,
    tx_ch: u8,
    rx_req: u8,
    tx_req: u8,
}

impl Dsp {
    // TRLC-LINKS: REQ-SDK-200, REQ-SDK-022
    fn wiring(self) -> Wiring {
        match self {
            Dsp::One => Wiring {
                cs: &pins::DSP1_CS,
                reset: &pins::DSP1_RESET_N,
                ready: &pins::DSP1_READY_N,
                rx_ch: d::SSP0_RX_CH,
                tx_ch: d::SSP0_TX_CH,
                rx_req: d::SSP0_RX_REQ,
                tx_req: d::SSP0_TX_REQ,
            },
            Dsp::Two => Wiring {
                cs: &pins::DSP2_CS,
                reset: &pins::DSP2_RESET_N,
                ready: &pins::DSP2_READY_N,
                rx_ch: d::SSP1_RX_CH,
                tx_ch: d::SSP1_TX_CH,
                rx_req: d::SSP1_RX_REQ,
                tx_req: d::SSP1_TX_REQ,
            },
        }
    }
    // TRLC-LINKS: REQ-SDK-200, REQ-SDK-022
    fn ssp(self) -> Ssp {
        match self {
            Dsp::One => Ssp::ssp0(),
            Dsp::Two => Ssp::ssp1(),
        }
    }
}

/// Boot failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootError {
    Stream(dsp_link::BootError),
    /// Ready line not low within the poll budget (spec 03 §3.3 step 4).
    NotReady,
}

/// Half order of tag 0x3 (16-bit init) payload words on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag3Order {
    /// Halves exchanged before sending, as spec 03 §3.2 describes for the reference streams.
    Spec03Rotate,
    /// Sent unchanged: streams of open-sharc-toolchain's sharc-ldr, which already pack the
    /// first 16-bit value in the low half (ADI loader manual, 16-bit init blocks).
    AsStored,
}

/// Send one stream word as two 16-bit frames, LSB first (spec 03 §3.2).
// TRLC-LINKS: REQ-SDK-200
fn send_word(ssp: &Ssp, s: u32) {
    ssp.write_discard(&boot_frames(s));
}

/// Both DSPs, in boot order.
const BOTH: [Dsp; 2] = [Dsp::One, Dsp::Two];

/// Reset low time of step 2 (spec 03 §3.3): longer at a cold start.
// TRLC-LINKS: REQ-SDK-200
fn reset_low_us(cold: bool) -> u32 {
    if cold {
        t::RESET_LOW_COLD_US
    } else {
        t::RESET_LOW_US
    }
}

/// A checked boot stream and the half order of its tag 0x3 payload words.
#[derive(Clone, Copy)]
struct BootStream<'a> {
    words: &'a [u32],
    tag3: Tag3Order,
}

impl BootStream<'_> {
    /// Whether the payload words of a block with `tag` go out with their halves exchanged.
    // TRLC-LINKS: REQ-SDK-200
    #[inline]
    fn rotates(self, tag: u8) -> bool {
        tag == 0x3 && self.tag3 == Tag3Order::Spec03Rotate
    }
}

/// How the sender waits: busy waits only ([`Busy`]) or calling an idle hook ([`Idle`]).
trait Pace {
    /// Start of a stream (resets the word tick).
    fn begin(&mut self);
    /// After a kernel or payload word.
    fn tick(&mut self);
    /// Wait `us`.
    fn wait(&mut self, us: u32);
}

/// Plain busy waits on the timer.
struct Busy<'a>(&'a MicroTimer);

impl Pace for Busy<'_> {
    // TRLC-LINKS: REQ-SDK-200
    #[inline]
    fn begin(&mut self) {}
    // TRLC-LINKS: REQ-SDK-200
    #[inline]
    fn tick(&mut self) {}
    // TRLC-LINKS: REQ-SDK-200
    #[inline]
    fn wait(&mut self, us: u32) {
        self.0.wait_us(us);
    }
}

/// Waits that call `idle` about every millisecond (see [`boot_one`]).
struct Idle<'a, 'b> {
    timer: &'a MicroTimer,
    idle: &'b mut dyn FnMut(),
    /// Time of the last `idle` call, by [`Pace::tick`] or [`Pace::wait`].
    last: u32,
}

impl Pace for Idle<'_, '_> {
    // TRLC-LINKS: REQ-SDK-200
    fn begin(&mut self) {
        self.last = self.timer.now_us();
    }
    /// Between words; at 20 MHz a millisecond is ≈ 600 stream words.
    // TRLC-LINKS: REQ-SDK-200
    fn tick(&mut self) {
        if self.timer.now_us().wrapping_sub(self.last) >= 1000 {
            self.last = self.timer.now_us();
            (self.idle)();
        }
    }
    /// Wait `us`, calling `idle` about every millisecond. The millisecond goes on from one wait to the
    /// next: a stream clears memory in hundreds of short blocks, each with a wait of some µs.
    // TRLC-LINKS: REQ-SDK-200
    fn wait(&mut self, us: u32) {
        let t0 = self.timer.now_us();
        while self.timer.now_us().wrapping_sub(t0) < us {
            self.tick();
        }
    }
}

impl Idle<'_, '_> {
    /// [`wait_application_ready`] with `idle` called about every millisecond.
    // TRLC-LINKS: REQ-SDK-200
    fn wait_application_ready(&mut self, dsp: Dsp, timeout_us: u32) -> bool {
        let ready = gpio(dsp.wiring().ready);
        let t0 = self.timer.now_us();
        let mut last = t0;
        let mut seen_high = false;
        loop {
            let level = ready.read();
            if level {
                seen_high = true;
            } else if seen_high {
                return true;
            }
            let now = self.timer.now_us();
            if now.wrapping_sub(t0) > timeout_us {
                return false;
            }
            if now.wrapping_sub(last) >= 1000 {
                last = now;
                (self.idle)();
            }
            self.timer.wait_us(10);
        }
    }

    /// Ready line low within the step 4 bound (spec 03 §3.3), polling with idle waits.
    // TRLC-LINKS: REQ-SDK-200
    fn ready_low(&mut self, w: &Wiring) -> bool {
        let ready = gpio(w.ready);
        let mut polls = 0;
        while ready.read() && polls <= t::READY_MAX_POLLS {
            polls += 1;
            self.wait(t::READY_POLL_US);
        }
        !ready.read()
    }
}

/// One boot stream going out on one SSP.
struct StreamTx<'a, P> {
    ssp: &'a Ssp,
    s: BootStream<'a>,
    pace: &'a mut P,
}

impl<P: Pace> StreamTx<'_, P> {
    /// Kernel, blocks and final block of a checked stream (spec 03 §3.3 step 3), then the SSP
    /// idle and the after-stream wait.
    // ENGMODEL-LINKS: IF-SDK-BSP-DSP-BOOT, DO-SDK-BSP-BOOT-STREAM
    // TRLC-LINKS: REQ-SDK-200
    fn send(&mut self) {
        self.pace.begin();
        for &k in &self.s.words[..KERNEL_WORDS] {
            send_word(self.ssp, k);
            self.pace.tick();
        }
        self.pace.wait(t::AFTER_KERNEL_US);
        let mut i = KERNEL_WORDS;
        loop {
            let (tag, next) = self.block(i);
            i = next;
            if tag == 0 {
                break;
            }
        }
        self.ssp.wait_idle();
        self.pace.wait(t::AFTER_STREAM_US);
    }

    /// The block at stream word `i`: header, payload, zero-fill wait. Returns its tag and the
    /// index of the next block.
    // TRLC-LINKS: REQ-SDK-200
    fn block(&mut self, i: usize) -> (u8, usize) {
        let words = self.s.words;
        let tag = (words[i] & 0xFF) as u8;
        let count = words[i + 1];
        for &h in &words[i..i + 3] {
            send_word(self.ssp, h);
        }
        let i = i + 3;
        // check_boot_stream guarantees a valid tag and enough words.
        let n = payload_words(tag, count).unwrap_or(0) as usize;
        let rotate = self.s.rotates(tag);
        for &p in &words[i..i + n] {
            send_word(self.ssp, if rotate { p.rotate_left(16) } else { p });
            self.pace.tick();
        }
        let wait = zero_fill_wait_us(tag, count);
        if wait > 0 {
            self.pace.wait(wait);
        }
        (tag, i + n)
    }
}

/// Steps 1 and 3–4 of [`boot`] for one DSP at a time (spec 03 §3.3).
struct BootBoth<'a> {
    timer: &'a MicroTimer,
    s: BootStream<'a>,
    app_ready_us: Option<u32>,
}

impl BootBoth<'_> {
    /// Step 1: boot rate, chip select high.
    // TRLC-LINKS: REQ-SDK-200
    fn select(&self, dsp: Dsp, boot_rate: Rate) {
        let w = dsp.wiring();
        dsp.ssp().configure(16, MODE_3, boot_rate);
        gpio(w.cs).write(true);
        self.timer.wait_us(t::CS_HIGH_SETTLE_US);
        self.timer.wait_us(t::CS_LOW_SETUP_US);
    }

    /// Step 3: reset released, chip select low, the stream.
    // TRLC-LINKS: REQ-SDK-200
    fn load(&self, dsp: Dsp) -> Result<(), BootError> {
        let w = dsp.wiring();
        let ssp = dsp.ssp();
        gpio(w.reset).write(true);
        self.timer.wait_us(t::AFTER_RESET_RELEASE_US);
        gpio(w.cs).write(false);
        self.timer.wait_us(t::CS_LOW_SETUP_US);
        let mut busy = Busy(self.timer);
        StreamTx {
            ssp: &ssp,
            s: self.s,
            pace: &mut busy,
        }
        .send();
        // Own DSP firmware: wait for its application's high→low right away, before the next
        // DSP's stream, so the transition cannot be missed (see `wait_application_ready`).
        let ready = self
            .app_ready_us
            .is_none_or(|us| wait_application_ready(self.timer, dsp, us));
        if !ready {
            return Err(BootError::NotReady);
        }
        Ok(())
    }

    /// Step 4: the ready line low within the poll budget.
    // TRLC-LINKS: REQ-SDK-200
    fn ready_low(&self, dsp: Dsp) -> Result<(), BootError> {
        let ready = gpio(dsp.wiring().ready);
        let mut polls = 0;
        while ready.read() {
            polls += 1;
            if polls > t::READY_MAX_POLLS {
                return Err(BootError::NotReady);
            }
            self.timer.wait_us(t::READY_POLL_US);
        }
        Ok(())
    }
}

/// What to boot (spec 03 §3.3): the boot stream in stream words (see
/// [`dsp_link::stream_word`]); `cold` adds the 100 ms cold-start reset hold; `tag3` selects the
/// 16-bit-init half order (reference streams vs. our toolchain's); `app_ready_us`: for DSP
/// firmware that drives the ready line high at start and low when its link is up
/// (templates/dsp), wait for that per DSP right after its stream (bounded by the value),
/// because the line's level before that is not known (spec 03 §2: UNVERIFIED) and may be low.
#[derive(Clone, Copy, Debug)]
pub struct BootImage<'a> {
    pub stream: &'a [u32],
    pub cold: bool,
    pub tag3: Tag3Order,
    pub app_ready_us: Option<u32>,
}

/// The clocks a boot runs on: the microsecond timer for the waits and the SSP peripheral
/// clock (Hz) the boot and run-time bit rates are derived from.
#[derive(Clone, Copy)]
pub struct BootClock<'a> {
    pub timer: &'a MicroTimer,
    pub pclk: u32,
}

/// Boot both DSPs with the same stream (spec 03 §3.3), as `img` describes, on `clk`.
/// On return both chip selects are low and both SSPs are switched to the run-time rate.
// ENGMODEL-LINKS: SM-SDK-BSP-DSP, STATE-SDK-BSP-DSP-BOOTING, EVT-SDK-BSP-DSP-BOOT, EVT-SDK-BSP-DSP-BOOTED, EVT-SDK-BSP-DSP-BOOT-FAILED, TR-SDK-BSP-DSP-BOOT, TR-SDK-BSP-DSP-BOOTED, TR-SDK-BSP-DSP-BOOT-FAILED, IF-SDK-BSP-DSP-BOOT, FLOW-SDK-BSP-DSP-LINK
// TRLC-LINKS: REQ-SDK-200
pub fn boot(clk: BootClock<'_>, img: BootImage<'_>) -> Result<(), BootError> {
    let BootClock { timer, pclk } = clk;
    let BootImage {
        stream,
        cold,
        tag3,
        app_ready_us,
    } = img;
    dsp_link::check_boot_stream(stream).map_err(BootError::Stream)?;
    let job = BootBoth {
        timer,
        s: BootStream {
            words: stream,
            tag3,
        },
        app_ready_us,
    };
    let boot_rate = Rate::spec03(pclk, dsp_link::BOOT_BIT_RATE);
    // Step 1.
    for dsp in BOTH {
        job.select(dsp, boot_rate);
    }
    // Step 2: both resets low.
    for dsp in BOTH {
        gpio(dsp.wiring().reset).write(false);
    }
    timer.wait_us(reset_low_us(cold));
    // Step 3.
    for dsp in BOTH {
        job.load(dsp)?;
    }
    // Step 4: ready lines, DSP 1 then DSP 2 (spec 03 §3.3).
    for dsp in BOTH {
        job.ready_low(dsp)?;
    }
    // Step 5: run-time settings.
    let run = Rate::spec03(pclk, dsp_link::RUN_BIT_RATE);
    for dsp in BOTH {
        dsp.ssp().configure(16, MODE_3, run);
    }
    Ok(())
}

/// The DSP [`boot_one`] boots and the hook it calls while it waits or sends.
pub struct OneDsp<'a> {
    pub dsp: Dsp,
    pub idle: &'a mut dyn FnMut(),
}

/// Boot one DSP while the other keeps running (after [`Event::NeedsBoot`]): the same sequence as
/// [`boot`] (spec 03 §3.3) applied to `one.dsp` only, its SSP alone switched to the boot rate and
/// back to the run-time rate. `img.app_ready_us` as for [`boot`]; without it the ready line must
/// be low within the step 4 bound.
///
/// `one.idle` is called about every millisecond while it waits or sends (the whole call can take
/// up to ≈ 2 s): run the other link's [`LinkMain::process`] and feed the watchdog there.
// ENGMODEL-LINKS: STATE-SDK-BSP-DSP-BOOT-FAILED, TR-SDK-BSP-DSP-REBOOT, TR-SDK-BSP-DSP-BOOT, TR-SDK-BSP-DSP-BOOTED, TR-SDK-BSP-DSP-BOOT-FAILED, IF-SDK-BSP-DSP-BOOT
// TRLC-LINKS: REQ-SDK-200, REQ-SDK-024
pub fn boot_one(clk: BootClock<'_>, img: BootImage<'_>, one: OneDsp<'_>) -> Result<(), BootError> {
    let BootClock { timer, pclk } = clk;
    let BootImage {
        stream,
        cold,
        tag3,
        app_ready_us,
    } = img;
    let OneDsp { dsp, idle } = one;
    dsp_link::check_boot_stream(stream).map_err(BootError::Stream)?;
    let w = dsp.wiring();
    let ssp = dsp.ssp();
    let mut p = Idle {
        timer,
        idle,
        last: 0,
    };
    ssp.configure(16, MODE_3, Rate::spec03(pclk, dsp_link::BOOT_BIT_RATE));
    gpio(w.cs).write(true);
    p.wait(t::CS_HIGH_SETTLE_US);
    p.wait(t::CS_LOW_SETUP_US);
    gpio(w.reset).write(false);
    p.wait(reset_low_us(cold));
    gpio(w.reset).write(true);
    p.wait(t::AFTER_RESET_RELEASE_US);
    gpio(w.cs).write(false);
    p.wait(t::CS_LOW_SETUP_US);
    StreamTx {
        ssp: &ssp,
        s: BootStream {
            words: stream,
            tag3,
        },
        pace: &mut p,
    }
    .send();
    let ok = match app_ready_us {
        Some(us) => p.wait_application_ready(dsp, us),
        None => p.ready_low(&w),
    };
    if !ok {
        return Err(BootError::NotReady);
    }
    ssp.configure(16, MODE_3, Rate::spec03(pclk, dsp_link::RUN_BIT_RATE));
    Ok(())
}

/// Wait until the DSP application signals ready: the ready line seen high (the application
/// took it over, e.g. templates/dsp's `ready_init`) and then low again. Needed because the
/// level before the application drives the line is not known (spec 03 §2: UNVERIFIED): if it is low,
/// the low level of [`boot`] step 4 comes before the application has started its SPI slave.
/// Polls every 10 µs; `timeout_us` bounds
/// the whole wait.
// TRLC-LINKS: REQ-SDK-200
pub fn wait_application_ready(timer: &MicroTimer, dsp: Dsp, timeout_us: u32) -> bool {
    let ready = gpio(dsp.wiring().ready);
    let t0 = timer.now_us();
    let mut seen_high = false;
    loop {
        let level = ready.read();
        if level {
            seen_high = true;
        } else if seen_high {
            return true;
        }
        if timer.now_us().wrapping_sub(t0) > timeout_us {
            return false;
        }
        timer.wait_us(10);
    }
}

/// Stop a DSP: drive its reset low (the link must be stopped first, spec 03 §3.3).
// ENGMODEL-LINKS: STATE-SDK-BSP-DSP-HELD, EVT-SDK-BSP-DSP-HOLD, TR-SDK-BSP-DSP-HOLD-LINKED, TR-SDK-BSP-DSP-HOLD-STARTING, TR-SDK-BSP-DSP-HOLD-FAILED
// TRLC-LINKS: REQ-SDK-021, REQ-SDK-024
pub fn hold(dsp: Dsp) {
    gpio(dsp.wiring().reset).write(false);
}

// ------------------------------------------------------------------ run-time link (OHL)
//
// Zero copy: the receive DMA writes a ring of `RX` frame slots and the transmit DMA reads a ring
// of `TX` slots, both as circular GPDMA linked lists (UM10503 GPDMA LLI). The interrupt side
// only converts the DMA positions into slot counts; the main side parses frames in place in the
// receive slots and builds frames in place in the transmit slots.

/// Why the link restarted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartReason {
    /// The DSP started a new epoch.
    Peer,
    /// The host restarted the link (after a boot or on request).
    Host,
}

/// Event from [`Link::poll`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    None,
    /// First valid frame after start or restart.
    Up {
        epoch: u8,
    },
    /// Payload accepted: complete messages can be taken with [`Link::recv`].
    Message,
    /// The DSP reports a fault (docs/link-protocol.md §5).
    Fault {
        code: u32,
        pc: u32,
    },
    Restarted {
        reason: RestartReason,
    },
    /// The watchdog fired (no new frame count within `dead_us`, or no frame within the boot
    /// timeout, a gap between two calls counted as 20 ms at most), or the DSP broke the message
    /// stream ([`ohl::Rx::Violation`]): the DSP is held in reset; boot it (spec 03 §3.3), then
    /// call [`Link::restart_after_boot`].
    NeedsBoot,
    /// GPDMA error on the link channels.
    DmaError,
}

/// Link counters (with the endpoint's [`ohl::Stats`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkStats {
    /// Receive frames completed by the DMA.
    pub rx_buffers: u32,
    /// Service passes that found the SSP receive FIFO had overrun.
    pub rx_overruns: u32,
    /// Times the 16-bit frame offset changed.
    pub realigns: u32,
    /// Receive frames skipped because the main side fell `RX − 2` frames behind (the DMA would
    /// overwrite them).
    pub rx_ring_full: u32,
    /// Transmit slots the DMA sent again because the main side had not refilled them (OHL
    /// ignores the repeated frame).
    pub tx_repeats: u32,
    /// Always 0 since the zero-copy link (a late refill is a [`LinkStats::tx_repeats`]); kept
    /// for compatibility.
    pub tx_late: u32,
    /// Always 0 since the zero-copy link (skipped frames are [`LinkStats::rx_ring_full`]); kept
    /// for compatibility.
    pub rx_skipped: u32,
    /// Always 0 since the zero-copy link (nothing is copied; a frame the DMA reached while it
    /// was parsed fails its CRC); kept for compatibility.
    pub rx_torn: u32,
}

/// Offset meaning "DSP frames coincide with the receive slots".
const HALF_ALIGNED: usize = FRAME_HALFWORDS;

/// Default message buffer sizes of the host endpoint, in words (each holds one maximum message,
/// docs/link-protocol.md §4).
pub const OUT_WORDS: usize = 1280;
pub const IN_WORDS: usize = 2560;
/// Default slot counts: 8 × 400 µs = 3.2 ms of main-loop latency at 20.4 MHz (the host firmware's 2 ms
/// pass budget plus margin).
pub const RX_FRAMES: usize = 8;
pub const TX_FRAMES: usize = 8;
/// Alignment candidates tried per received frame while the DSP frame offset is unknown.
pub const ALIGN_STEPS: usize = 32;

/// Word `h/2`-based access to `prev ++ cur` (two receive frames of 512 16-bit SPI frames):
/// word `j` of the GPDMA's halfword stream holds 16-bit frame `2j` in bits 15..0 and `2j + 1`
/// in bits 31..16. The DSP word (bits 31..16 sent first) at 16-bit offset `h` is, for
/// `h = 2m`, `W(m)` with its halves exchanged, and for `h = 2m + 1`, the high half of `W(m)`
/// and the low half of `W(m + 1)`.
// TRLC-LINKS: REQ-SDK-022
#[inline(always)]
fn word_at_with(w: &impl Fn(usize) -> u32, h: usize) -> u32 {
    let m = h / 2;
    if h.is_multiple_of(2) {
        w(m).rotate_left(16)
    } else {
        (w(m) & 0xFFFF_0000) | (w(m + 1) & 0xFFFF)
    }
}

/// The words of `prev ++ cur` as one function.
#[cfg(test)]
fn pair<'a>(prev: &'a Frame, cur: &'a Frame) -> impl Fn(usize) -> u32 + 'a {
    move |j| {
        if j < FRAME_WORDS {
            prev[j]
        } else {
            cur[j - FRAME_WORDS]
        }
    }
}

/// Word `i` of the DSP frame that starts at 16-bit offset `h` of `prev ++ cur`.
// TRLC-LINKS: REQ-SDK-022
#[inline(always)]
fn frame_word(w: &impl Fn(usize) -> u32, h: usize, i: usize) -> u32 {
    word_at_with(w, h + 2 * i)
}

/// Whether a valid OHL frame starts at offset `h` (marker first, then the CRC of the used
/// words only).
// TRLC-LINKS: REQ-SDK-022
fn valid_at(w: &impl Fn(usize) -> u32, h: usize) -> bool {
    header_at(w, h).is_some()
}

/// The checked header of the frame at offset `h`, if valid.
// TRLC-LINKS: REQ-SDK-022
fn header_at(w: &impl Fn(usize) -> u32, h: usize) -> Option<ohl::Header> {
    if frame_word(w, h, 0) != ohl::MARKER {
        return None;
    }
    ohl::parse_with(|i| frame_word(w, h, i))
}

/// The DSP frame at 16-bit offset `h` (1..=512) of the receive slots `prev ++ cur`, read in
/// place (no copy): [`ohl::FrameSource`] with one load per word and the halfword exchange or
/// splice decided once per run, not per word.
struct InPlace<'a, const RX: usize, const TX: usize> {
    sh: &'a LinkShared<RX, TX>,
    prev: usize,
    cur: usize,
    /// No frame before `cur` (the first one after the arm): `prev` reads as zeros.
    first: bool,
    h: usize,
}

impl<const RX: usize, const TX: usize> InPlace<'_, RX, TX> {
    /// Word `j` (0..512) of `prev ++ cur`.
    // TRLC-LINKS: REQ-SDK-022
    fn raw(&self, j: usize) -> u32 {
        if j < FRAME_WORDS {
            if self.first {
                0
            } else {
                self.sh.rx_word(self.prev, j)
            }
        } else {
            self.sh.rx_word(self.cur, j - FRAME_WORDS)
        }
    }
    /// `g` over the words `j0 .. j0 + n` of `prev ++ cur` (at most two runs).
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn raw_run(&self, j0: usize, n: usize, mut g: impl FnMut(u32)) {
        let a = FRAME_WORDS.saturating_sub(j0).min(n);
        if a > 0 {
            if self.first {
                (0..a).for_each(|_| g(0));
            } else {
                self.sh.rx_run(self.prev, j0..j0 + a, &mut g);
            }
        }
        if n > a {
            self.sh
                .rx_run(self.cur, j0 + a - FRAME_WORDS..j0 + n - FRAME_WORDS, g);
        }
    }
}

impl<const RX: usize, const TX: usize> ohl::FrameSource for InPlace<'_, RX, TX> {
    // TRLC-LINKS: REQ-SDK-022
    fn word(&self, i: usize) -> u32 {
        frame_word(&|j| self.raw(j), self.h, i)
    }
    // TRLC-LINKS: REQ-SDK-022
    fn crc_words(&self, mut c: u32, words: Range<usize>, dst: Option<&mut [u32]>) -> u32 {
        if !self.first {
            return self.crc_runs(c, words, dst);
        }
        // The first frame after an arm (`prev` reads as zeros): once, word by word.
        match dst {
            Some(d) => {
                for (x, i) in d.iter_mut().zip(words) {
                    *x = self.word(i);
                    c = ohl::crc32_step(c, *x);
                }
            }
            None => words.for_each(|i| c = ohl::crc32_step(c, self.word(i))),
        }
        c
    }
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn for_each(&self, i0: usize, n: usize, mut f: impl FnMut(u32)) {
        let s = self.h + 2 * i0;
        let m = s / 2;
        if s.is_multiple_of(2) {
            self.raw_run(m, n, |x| f(x.rotate_left(16)));
        } else {
            let mut hi = self.raw(m);
            self.raw_run(m + 1, n, |x| {
                f((hi & 0xFFFF_0000) | (x & 0xFFFF));
                hi = x;
            });
        }
    }
}

impl<const RX: usize, const TX: usize> InPlace<'_, RX, TX> {
    /// [`ohl::FrameSource::crc_words`] as straight loops over the slot memory, the halfword
    /// layout chosen once: at most two slot runs (`prev`, `cur`).
    // TRLC-LINKS: REQ-SDK-022
    fn crc_runs(&self, c: u32, words: Range<usize>, dst: Option<&mut [u32]>) -> u32 {
        let n = words.len();
        let s = self.h + 2 * words.start;
        let odd = s % 2 == 1;
        let mut j = s / 2;
        let mut acc = CrcAcc { c, hi: 0 };
        if odd {
            acc.hi = self.raw(j);
            j += 1;
        }
        // Words j .. j + n of `prev ++ cur` (j + n ≤ 512: h ≤ 512 and i0 + n ≤ 256).
        assert!(j + n <= 2 * FRAME_WORDS);
        let dst = dst.map(|d| {
            assert!(d.len() >= n);
            d.as_mut_ptr()
        });
        let mut done = 0;
        while done < n {
            let run = self.slot_run(j, n - done, dst.map(|d| d.wrapping_add(done)));
            // SAFETY: `slot_run` keeps `off + len ≤ FRAME_WORDS` inside slot `slot < RX`; `dst`
            // has ≥ n words (asserted) and `done + len ≤ n`.
            unsafe { crc_run_any(odd, run, &mut acc) };
            done += run.n;
            j += run.n;
        }
        acc.c
    }

    /// The run of at most `left` words starting at word `j` of `prev ++ cur` that stays inside
    /// one slot, copying to `dst` if given.
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn slot_run(&self, j: usize, left: usize, dst: Option<*mut u32>) -> SlotRun {
        let (slot, off) = if j < FRAME_WORDS {
            (self.prev, j)
        } else {
            (self.cur, j - FRAME_WORDS)
        };
        SlotRun {
            src: self.sh.rx_ptr(slot).wrapping_add(off),
            n: left.min(FRAME_WORDS - off),
            dst,
        }
    }
}

/// `n` halfword-stream words at `src` (volatile reads), and where their DSP words are copied.
#[derive(Clone, Copy)]
struct SlotRun {
    src: *const u32,
    n: usize,
    dst: Option<*mut u32>,
}

/// CRC register and the high half carried from one run to the next (odd offsets).
struct CrcAcc {
    c: u32,
    hi: u32,
}

/// [`crc_run`] with its layout and copy chosen at run time.
///
/// # Safety
/// As [`crc_run`].
// TRLC-LINKS: REQ-SDK-022
#[inline(always)]
unsafe fn crc_run_any(odd: bool, run: SlotRun, acc: &mut CrcAcc) {
    match (odd, run.dst.is_some()) {
        // SAFETY: the caller's contract.
        (false, false) => unsafe { crc_run::<false, false>(run, acc) },
        // SAFETY: the caller's contract.
        (true, false) => unsafe { crc_run::<true, false>(run, acc) },
        // SAFETY: the caller's contract; there is a `dst`.
        (false, true) => unsafe { crc_run::<false, true>(run, acc) },
        // SAFETY: the caller's contract; there is a `dst`.
        (true, true) => unsafe { crc_run::<true, true>(run, acc) },
    }
}

/// CRC (and with `COPY` a copy to `run.dst`) of `run.n` DSP words rebuilt from `run.n`
/// halfword-stream words at `run.src` (volatile reads): `ODD` splices the high half of the
/// previous word (`acc.hi`, carried across runs) with the low half of the next; even offsets
/// exchange the halves.
///
/// # Safety
/// `src .. src + n` must be readable; with `COPY`, `dst .. dst + n` writable and not aliased.
// TRLC-LINKS: REQ-SDK-022
#[inline(always)]
unsafe fn crc_run<const ODD: bool, const COPY: bool>(run: SlotRun, acc: &mut CrcAcc) {
    let SlotRun { src, n, dst } = run;
    let dst = dst.unwrap_or(core::ptr::null_mut());
    let mut h = acc.hi;
    let mut c = acc.c;
    let mut word = |k: usize| {
        // SAFETY: the caller's contract (`k < n`): inside the readable run.
        let at = unsafe { src.add(k) };
        // SAFETY: the caller's contract: `at` is readable.
        let x = unsafe { at.read_volatile() };
        if ODD {
            let w = (h & 0xFFFF_0000) | (x & 0xFFFF);
            h = x;
            w
        } else {
            x.rotate_left(16)
        }
    };
    for k in 0..n {
        let w = word(k);
        c = ohl::crc32_step(c, w);
        if COPY {
            // SAFETY: the caller's contract (`k < n`): inside the writable run.
            let to = unsafe { dst.add(k) };
            // SAFETY: the caller's contract: `to` is writable and not aliased.
            unsafe { to.write(w) };
        }
    }
    acc.hi = h;
    acc.c = c;
}

impl<const RX: usize, const TX: usize> ohl::FrameSource for &InPlace<'_, RX, TX> {
    // TRLC-LINKS: REQ-SDK-022
    fn word(&self, i: usize) -> u32 {
        (**self).word(i)
    }
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn for_each(&self, i0: usize, n: usize, f: impl FnMut(u32)) {
        (**self).for_each(i0, n, f);
    }
    // TRLC-LINKS: REQ-SDK-022
    fn crc_words(&self, c: u32, words: Range<usize>, dst: Option<&mut [u32]>) -> u32 {
        (**self).crc_words(c, words, dst)
    }
}

/// Up to [`ALIGN_STEPS`] candidate offsets per frame: the `ALIGN_STEPS / 2` nearest to the
/// current offset every time (`align ± 1, ± 2, …`: a slip moves it by a few 16-bit frames, and
/// the frame the slip cut never matches), then `ALIGN_STEPS / 2` of a sweep over all offsets
/// that `k` continues on the next frame (start-up, large jumps).
// TRLC-LINKS: REQ-SDK-022
fn search_with(w: &impl Fn(usize) -> u32, align: usize, k: &mut usize) -> Option<usize> {
    search_near(w, align).or_else(|| search_sweep(w, align, k))
}

/// The first `ALIGN_STEPS / 2` candidates of [`search_with`]: nearest to `align`.
// TRLC-LINKS: REQ-SDK-022
#[inline]
fn search_near(w: &impl Fn(usize) -> u32, align: usize) -> Option<usize> {
    (1..=ALIGN_STEPS / 2)
        .map(|j| candidate(align, j))
        .find(|&h| valid_at(w, h))
}

/// The sweep part of [`search_with`], continued by `k` from frame to frame.
// TRLC-LINKS: REQ-SDK-022
#[inline]
fn search_sweep(w: &impl Fn(usize) -> u32, align: usize, k: &mut usize) -> Option<usize> {
    let near = ALIGN_STEPS / 2;
    for _ in 0..ALIGN_STEPS - near {
        *k = *k % (FRAME_HALFWORDS - 1 - near) + 1;
        let h = candidate(align, near + *k);
        if valid_at(w, h) {
            *k = 0;
            return Some(h);
        }
    }
    None
}

/// Alignment candidate `k` (1..512) around `align` (1..=512): `align + 1, align − 1, align + 2,
/// …`, wrapped into 1..=512; candidates 1..=511 visit every other offset once.
// TRLC-LINKS: REQ-SDK-022
fn candidate(align: usize, k: usize) -> usize {
    let n = FRAME_HALFWORDS;
    let d = k.div_ceil(2);
    let a = align - 1; // 0..n
    let c = if k % 2 == 1 {
        (a + d) % n
    } else {
        (a + n - d % n) % n
    };
    c + 1
}

/// The DSP frame starting at offset `h` of `prev ++ cur` as a frame (tests).
#[cfg(test)]
fn assemble(prev: &Frame, cur: &Frame, h: usize) -> Frame {
    let w = pair(prev, cur);
    core::array::from_fn(|i| frame_word(&w, h, i))
}

/// Offset `h` (1..=512) at which a valid OHL frame ends inside `cur` (full search; tests).
#[cfg(test)]
fn find_alignment(prev: &Frame, cur: &Frame) -> Option<usize> {
    (1..=FRAME_HALFWORDS)
        .rev()
        .find(|&h| valid_at(&pair(prev, cur), h))
}

// ---------------------------------------------------------------- stage profile

/// Per-stage cycle maxima of [`LinkMain::process`] (feature `link-profile`: DWT CYCCNT, which
/// the firmware must have enabled): 0 control and watchdog, 1 transmit top-up before, 2 receive
/// selection, 3 the frame at the known offset (header, CRC and payload copy in one pass, OHL
/// step), 4 alignment search if that failed, 5 transmit top-up after. Totals per call: 6 idle (no payload either way), 7 a payload
/// received, 8 a payload frame built for sending, 9 an alignment search ran.
#[cfg(feature = "link-profile")]
pub static PROFILE: [AtomicU32; 10] = [const { AtomicU32::new(0) }; 10];

#[inline(always)]
fn cyc() -> u32 {
    #[cfg(all(feature = "link-profile", target_os = "none"))]
    {
        // SAFETY: DWT CYCCNT (Armv7-M ARM C1.8.8), a read without side effects.
        unsafe { (0xE000_1004 as *const u32).read_volatile() }
    }
    #[cfg(not(all(feature = "link-profile", target_os = "none")))]
    0
}

#[inline(always)]
fn stage(_i: usize, _since: u32) {
    #[cfg(feature = "link-profile")]
    {
        let d = cyc().wrapping_sub(_since);
        if d > PROFILE[_i].load(Ordering::Relaxed) {
            PROFILE[_i].store(d, Ordering::Relaxed);
        }
    }
}

// ---------------------------------------------------------------- shared state

/// One-writer counter readable from the other side (no read-modify-write instructions).
#[derive(Debug, Default)]
pub struct Counter(AtomicU32);

impl Counter {
    // TRLC-LINKS: REQ-SDK-022
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }
    // TRLC-LINKS: REQ-SDK-022
    fn bump(&self, n: u32) {
        let v = self.0.load(Ordering::Relaxed).wrapping_add(n);
        self.0.store(v, Ordering::Relaxed);
    }
    // TRLC-LINKS: REQ-SDK-022
    pub fn get(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }
}

/// Link control states (main → interrupt side and back).
const CTL_IDLE: u32 = 0;
/// Main → ISR: stop the DMA, then report `CTL_DRAINED`.
const CTL_STOP: u32 = 1;
const CTL_DRAINED: u32 = 2;
/// Main → ISR: the transmit slots hold fresh frames; build the lists and start.
const CTL_ARM: u32 = 3;
const CTL_RUN: u32 = 4;

/// DMA memory and state shared by the two halves of a link: place it in a `static` the GPDMA
/// can reach (local SRAM bank 2 is fine). `RX` and `TX` are the slot counts (≥ 4).
#[repr(C, align(16))]
pub struct LinkShared<const RX: usize = RX_FRAMES, const TX: usize = TX_FRAMES> {
    /// Receive slots: written by the DMA, read in place by the main side.
    rx: UnsafeCell<[Frame; RX]>,
    /// Transmit slots: written in place by the main side, read by the DMA.
    tx: UnsafeCell<[Frame; TX]>,
    lli_rx: UnsafeCell<[Lli; RX]>,
    lli_tx: UnsafeCell<[Lli; TX]>,
    /// Receive slots the DMA has completed since the arm (written by the ISR side).
    rx_done: AtomicUsize,
    /// Transmit slots the DMA has moved past since the arm (written by the ISR side).
    tx_sent: AtomicUsize,
    /// Slot written by the main side and not yet sent (main sets, ISR clears).
    tx_fresh: [AtomicBool; TX],
    ctl: AtomicU32,
    dma_error: AtomicBool,
    /// Receive frames skipped because the main side fell behind (see [`LinkStats`]).
    pub rx_ring_full: Counter,
    /// Transmit slots sent again unrefilled (see [`LinkStats`]).
    pub tx_repeats: Counter,
    pub rx_overruns: Counter,
}

// SAFETY: the slots are shared with the DMA and between the halves by the slot protocol: the
// main side reads receive slot `k` only while `rx_done − k` ≤ RX − 2 (the DMA writes slot
// `rx_done mod RX`), and writes transmit slot `c` only for `tx_sent + 2 ≤ c < tx_sent + TX`
// (the DMA reads slot `tx_sent mod TX`); the lists are written only by the ISR side while the
// DMA is stopped. Index arithmetic: Kani `proof_slot_windows_4` / `_8`.
unsafe impl<const RX: usize, const TX: usize> Sync for LinkShared<RX, TX> {}

impl<const RX: usize, const TX: usize> LinkShared<RX, TX> {
    const ASSERT: () = assert!(RX >= 4 && TX >= 4, "at least 4 slots each way");

    // TRLC-LINKS: REQ-SDK-022
    pub const fn new() -> Self {
        let () = Self::ASSERT;
        const L: Lli = Lli {
            src: 0,
            dst: 0,
            next: 0,
            control: 0,
        };
        Self {
            rx: UnsafeCell::new([[0; FRAME_WORDS]; RX]),
            tx: UnsafeCell::new([[0; FRAME_WORDS]; TX]),
            lli_rx: UnsafeCell::new([L; RX]),
            lli_tx: UnsafeCell::new([L; TX]),
            rx_done: AtomicUsize::new(0),
            tx_sent: AtomicUsize::new(0),
            tx_fresh: [const { AtomicBool::new(false) }; TX],
            ctl: AtomicU32::new(CTL_IDLE),
            dma_error: AtomicBool::new(false),
            rx_ring_full: Counter::new(),
            tx_repeats: Counter::new(),
            rx_overruns: Counter::new(),
        }
    }

    // TRLC-LINKS: REQ-SDK-022
    fn rx_base(&self) -> usize {
        self.rx.get() as usize
    }
    // TRLC-LINKS: REQ-SDK-022
    fn tx_base(&self) -> usize {
        self.tx.get() as usize
    }
    /// Word `j` of receive slot `slot` (volatile: the DMA writes it).
    // TRLC-LINKS: REQ-SDK-022
    fn rx_word(&self, slot: usize, j: usize) -> u32 {
        debug_assert!(slot < RX && j < FRAME_WORDS);
        let p = self
            .rx
            .get()
            .cast::<u32>()
            .wrapping_add(slot * FRAME_WORDS + j);
        // SAFETY: `slot < RX`, `j < FRAME_WORDS` (callers reduce mod RX / bound j), so `p` is
        // inside the receive slots; a volatile read of DMA-written memory.
        unsafe { p.read_volatile() }
    }
    /// First word of receive slot `slot` (for volatile reads of the slot).
    // TRLC-LINKS: REQ-SDK-022
    fn rx_ptr(&self, slot: usize) -> *const u32 {
        assert!(slot < RX);
        self.rx.get().cast::<u32>().wrapping_add(slot * FRAME_WORDS)
    }
    /// `g(word)` for the words `js` (`j0 .. j0 + n`) of receive slot `slot` (volatile, one
    /// load each).
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn rx_run(&self, slot: usize, js: Range<usize>, mut g: impl FnMut(u32)) {
        let (j0, n) = (js.start, js.len());
        assert!(slot < RX && j0 + n <= FRAME_WORDS);
        let p = self
            .rx
            .get()
            .cast::<u32>()
            .wrapping_add(slot * FRAME_WORDS + j0);
        for k in 0..n {
            // SAFETY: `slot < RX` and `j0 + k < FRAME_WORDS` (asserted), so the address is inside
            // the receive slots; a volatile read of DMA-written memory.
            g(unsafe { p.wrapping_add(k).read_volatile() });
        }
    }
    /// Transmit slot `slot` for writing by the main side.
    ///
    /// # Safety
    /// The slot must be inside the main side's window (see the `Sync` impl) and no other
    /// reference to it may exist.
    #[expect(
        clippy::mut_from_ref,
        reason = "interior mutability by the slot protocol"
    )]
    // TRLC-LINKS: REQ-SDK-022
    unsafe fn tx_slot(&self, slot: usize) -> &mut Frame {
        debug_assert!(slot < TX);
        // SAFETY: the caller's contract; `slot % TX` is inside the array.
        unsafe { &mut (*self.tx.get())[slot % TX] }
    }

    // TRLC-LINKS: REQ-SDK-022
    pub fn stats(&self) -> LinkStats {
        LinkStats {
            rx_buffers: self.rx_done.load(Ordering::Relaxed) as u32,
            rx_overruns: self.rx_overruns.get(),
            realigns: 0,
            rx_ring_full: self.rx_ring_full.get(),
            tx_repeats: self.tx_repeats.get(),
            tx_late: 0,
            rx_skipped: 0,
            rx_torn: 0,
        }
    }
}

impl<const RX: usize, const TX: usize> Default for LinkShared<RX, TX> {
    // TRLC-LINKS: REQ-SDK-022
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- interrupt side

/// The interrupt half of a link. [`LinkIsr::service`] reads the two DMA positions and
/// publishes how many slots completed (no frame data is touched: a few register reads), and
/// handles the start/stop requests. Call it at least once per `RX − 2` frame times (it counts
/// slot changes; a slower call loses frames, counted in `rx_ring_full`).
pub struct LinkIsr<const RX: usize = RX_FRAMES, const TX: usize = TX_FRAMES> {
    pub dsp: Dsp,
    sh: &'static LinkShared<RX, TX>,
    rx_slot: usize,
    tx_slot: usize,
}

impl<const RX: usize, const TX: usize> LinkIsr<RX, TX> {
    // ENGMODEL-LINKS: IF-SDK-BSP-OHL
    // TRLC-LINKS: REQ-SDK-022
    pub fn service(&mut self, dma: &Gpdma) {
        match self.sh.ctl.load(Ordering::Acquire) {
            CTL_RUN => self.track(dma),
            CTL_STOP => {
                self.stop_dma(dma);
                self.sh.ctl.store(CTL_DRAINED, Ordering::Release);
            }
            CTL_ARM => {
                self.arm(dma);
                self.sh.ctl.store(CTL_RUN, Ordering::Release);
            }
            _ => {}
        }
    }

    /// A running link: overrun and error flags, then the slots both channels completed.
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn track(&mut self, dma: &Gpdma) {
        let w = self.dsp.wiring();
        if self.dsp.ssp().take_overrun() {
            self.sh.rx_overruns.bump(1);
        }
        if dma.take_error(w.rx_ch as usize) || dma.take_error(w.tx_ch as usize) {
            self.sh.dma_error.store(true, Ordering::Release);
        }
        let _ = dma.take_tc(w.rx_ch as usize);
        let _ = dma.take_tc(w.tx_ch as usize);
        // Receive: slots before the one the DMA writes are complete.
        let a = slot_of(
            dma.current_dst(w.rx_ch as usize) as usize,
            self.sh.rx_base(),
            RX,
        );
        if let Some(a) = a {
            self.rx_reached(a);
        }
        // Transmit: slots before the one the DMA reads have been sent.
        let b = slot_of(
            dma.current_src(w.tx_ch as usize) as usize,
            self.sh.tx_base(),
            TX,
        );
        if let Some(b) = b {
            self.tx_reached(b);
        }
    }

    /// The receive DMA is on slot `a`: count the slots completed up to it.
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn rx_reached(&mut self, a: usize) {
        let mut done = self.sh.rx_done.load(Ordering::Relaxed);
        while self.rx_slot != a {
            self.rx_slot = (self.rx_slot + 1) % RX;
            done = slot_add(done, 1, RX);
        }
        self.sh.rx_done.store(done, Ordering::Release);
    }

    /// The transmit DMA is on slot `b`: count the slots sent up to it; entering a slot that
    /// was not refilled since it last went out is a repeat.
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn tx_reached(&mut self, b: usize) {
        let mut sent = self.sh.tx_sent.load(Ordering::Relaxed);
        while self.tx_slot != b {
            self.sh.tx_fresh[self.tx_slot].store(false, Ordering::Release);
            self.tx_slot = (self.tx_slot + 1) % TX;
            sent = slot_add(sent, 1, TX);
            if !self.sh.tx_fresh[self.tx_slot].load(Ordering::Acquire) {
                self.sh.tx_repeats.bump(1);
            }
        }
        self.sh.tx_sent.store(sent, Ordering::Release);
    }

    // TRLC-LINKS: REQ-SDK-024
    fn stop_dma(&mut self, dma: &Gpdma) {
        let w = self.dsp.wiring();
        self.dsp.ssp().set_dma(false, false);
        dma.stop(w.tx_ch as usize);
        dma.stop(w.rx_ch as usize);
        let _ = dma.take_tc(w.rx_ch as usize);
        let _ = dma.take_tc(w.tx_ch as usize);
    }

    /// Circular lists over all slots, DMA on, counts from zero.
    // TRLC-LINKS: REQ-SDK-022
    fn arm(&mut self, dma: &Gpdma) {
        let w = self.dsp.wiring();
        let ssp = self.dsp.ssp();
        let dr = ssp.dr_addr();
        let n = FRAME_HALFWORDS as u16;
        let tx_ctl = Control::mem_to_periph16(n, false).bits();
        let rx_ctl = Control::periph_to_mem16(n, false).bits();
        let rx = self.sh.lli_rx.get().cast::<Lli>();
        let tx = self.sh.lli_tx.get().cast::<Lli>();
        for k in 0..RX {
            let item = Lli {
                src: dr,
                dst: (self.sh.rx_base() + k * 4 * FRAME_WORDS) as u32,
                next: rx.wrapping_add((k + 1) % RX) as u32,
                control: rx_ctl,
            };
            // SAFETY: `k < RX`: inside `lli_rx`; the DMA is stopped (only `arm` writes lists).
            unsafe { rx.wrapping_add(k).write_volatile(item) };
        }
        for k in 0..TX {
            let item = Lli {
                src: (self.sh.tx_base() + k * 4 * FRAME_WORDS) as u32,
                dst: dr,
                next: tx.wrapping_add((k + 1) % TX) as u32,
                control: tx_ctl,
            };
            // SAFETY: as above, for `lli_tx`.
            unsafe { tx.wrapping_add(k).write_volatile(item) };
        }
        self.rx_slot = 0;
        self.tx_slot = 0;
        self.sh.rx_done.store(0, Ordering::Release);
        self.sh.tx_sent.store(0, Ordering::Release);
        ssp.drain();
        // SAFETY: the list was just written above (in memory the GPDMA reads).
        let first_rx = unsafe { &*rx };
        // SAFETY: as above, for `lli_tx`.
        let first_tx = unsafe { &*tx };
        dma.start(
            w.rx_ch as usize,
            first_rx,
            config(ChannelConfig::periph_to_mem(w.rx_req)),
        );
        dma.start(
            w.tx_ch as usize,
            first_tx,
            config(ChannelConfig::mem_to_periph(w.tx_req)),
        );
        ssp.set_dma(true, true);
    }
}

/// Slot index of a DMA address inside `n` frame slots at `base`, if it is inside.
// TRLC-LINKS: REQ-SDK-022
fn slot_of(addr: usize, base: usize, n: usize) -> Option<usize> {
    let bytes = 4 * FRAME_WORDS;
    addr.checked_sub(base).map(|o| o / bytes).filter(|&k| k < n)
}

// ---------------------------------------------------------------- main-loop side

/// The main-loop half of a link: OHL endpoint, in-place parsing, the watchdog and the transmit
/// slots. [`LinkMain::process`] handles one received frame per call.
pub struct LinkMain<
    const OUT: usize = OUT_WORDS,
    const IN: usize = IN_WORDS,
    const RX: usize = RX_FRAMES,
    const TX: usize = TX_FRAMES,
    const KEEP: usize = { ohl::RETAIN },
> {
    pub dsp: Dsp,
    pub ohl: ohl::Endpoint<OUT, IN, KEEP>,
    sh: &'static LinkShared<RX, TX>,
    /// Next receive frame count to parse and the next transmit slot count to write.
    next_read: usize,
    tx_written: usize,
    /// 16-bit offset at which DSP frames start in `prev ++ cur` (frames are found by content,
    /// docs/link-protocol.md §1) and the search position while it is unknown.
    align: usize,
    search_k: usize,
    up: bool,
    restarting: bool,
    silence: Silence,
    fresh_seen: u32,
    pub dead_us: u32,
    pub boot_timeout_us: u32,
    pub realigns: u32,
}

/// What a link starts on: the DSP, the GPDMA that moves its frames and the start time.
#[derive(Clone, Copy)]
pub struct Attach<'a> {
    pub dsp: Dsp,
    pub dma: &'a Gpdma,
    pub now_us: u32,
}

/// Build the two halves of a link in caller-supplied storage (no allocation), prepare the
/// transmit slots and start the DMA. `shared` and `main` usually live in `static`s.
// ENGMODEL-LINKS: STATE-SDK-BSP-DSP-STARTING, IF-SDK-BSP-OHL, FLOW-SDK-BSP-DSP-LINK
// TRLC-LINKS: REQ-SDK-022, REQ-SDK-024
pub fn split_link<
    const OUT: usize,
    const IN: usize,
    const RX: usize,
    const TX: usize,
    const KEEP: usize,
>(
    shared: &'static LinkShared<RX, TX>,
    main: &'static mut MaybeUninit<LinkMain<OUT, IN, RX, TX, KEEP>>,
    at: Attach<'_>,
) -> (
    LinkIsr<RX, TX>,
    &'static mut LinkMain<OUT, IN, RX, TX, KEEP>,
) {
    let m = LinkMain::init_in(main, shared, at);
    let mut isr = LinkIsr {
        dsp: at.dsp,
        sh: shared,
        rx_slot: 0,
        tx_slot: 0,
    };
    m.request_arm();
    isr.service(at.dma); // arms the DMA
    (isr, m)
}

impl<const OUT: usize, const IN: usize, const RX: usize, const TX: usize, const KEEP: usize>
    LinkMain<OUT, IN, RX, TX, KEEP>
{
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-024
    fn init_in(
        slot: &'static mut MaybeUninit<Self>,
        sh: &'static LinkShared<RX, TX>,
        at: Attach<'_>,
    ) -> &'static mut Self {
        let Attach { dsp, now_us, .. } = at;
        let p = slot.as_mut_ptr();
        #[expect(
            clippy::multiple_unsafe_ops_per_block,
            reason = "one raw-place write per field, all under the claim below"
        )]
        // SAFETY: every field is written once through its raw place before the reference is
        // formed (the list is checked against the struct by `_link_main_fields_all_written`);
        // the endpoint is written from a constant, not built on the stack.
        unsafe {
            addr_of_mut!((*p).ohl).write(const { ohl::Endpoint::new() });
            addr_of_mut!((*p).dsp).write(dsp);
            addr_of_mut!((*p).sh).write(sh);
            addr_of_mut!((*p).next_read).write(0);
            addr_of_mut!((*p).tx_written).write(0);
            addr_of_mut!((*p).align).write(HALF_ALIGNED);
            addr_of_mut!((*p).search_k).write(0);
            addr_of_mut!((*p).up).write(false);
            addr_of_mut!((*p).restarting).write(false);
            addr_of_mut!((*p).silence).write(Silence::from(now_us));
            addr_of_mut!((*p).fresh_seen).write(0);
            addr_of_mut!((*p).dead_us).write(100_000);
            addr_of_mut!((*p).boot_timeout_us).write(1_000_000);
            addr_of_mut!((*p).realigns).write(0);
        }
        // SAFETY: fully initialised above.
        let m = unsafe { slot.assume_init_mut() };
        m.ohl.set_initiator();
        m.ohl.restart();
        m
    }

    /// With the DMA stopped: a frame into every transmit slot, counts from zero, arm request.
    // TRLC-LINKS: REQ-SDK-022
    fn request_arm(&mut self) {
        for k in 0..TX {
            // SAFETY: the DMA is stopped (state IDLE or DRAINED): no slot is being read.
            let f = unsafe { self.sh.tx_slot(k) };
            self.ohl.next_frame(f);
            self.sh.tx_fresh[k].store(true, Ordering::Release);
        }
        self.next_read = 0;
        self.tx_written = TX;
        self.sh.ctl.store(CTL_ARM, Ordering::Release);
    }

    /// Live slot positions of the two DMA channels (register reads; independent of how
    /// recently the ISR side ran).
    // TRLC-LINKS: REQ-SDK-022
    fn live(&self) -> (Option<usize>, Option<usize>) {
        let w = self.dsp.wiring();
        let dma = lpc43xx_hal::gpdma::Positions::new();
        (
            slot_of(
                dma.current_dst(w.rx_ch as usize) as usize,
                self.sh.rx_base(),
                RX,
            ),
            slot_of(
                dma.current_src(w.tx_ch as usize) as usize,
                self.sh.tx_base(),
                TX,
            ),
        )
    }

    /// Fill the transmit slots the DMA will reach after the next one. The published count is
    /// corrected with the live DMA slot, and every slot is checked against it before writing,
    /// so a late ISR pass cannot let a slot being sent be overwritten.
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
    fn top_up_tx(&mut self) {
        let Some(b) = self.live().1 else {
            return;
        };
        // Lower bound from the live slot (never the slot being sent or the next); upper bound
        // from the ISR's count, so only slots whose "sent" the ISR side has already recorded
        // are refilled (keeps the repeat accounting exact).
        let published = self.sh.tx_sent.load(Ordering::Acquire);
        let (lo, _) = tx_window(catch_up(published, b, TX), TX);
        let (_, hi) = tx_window(published, TX);
        if is_ahead(lo, self.tx_written, TX) {
            self.tx_written = lo; // the DMA passed unrefilled slots (counted as repeats)
        }
        while is_ahead(hi, self.tx_written, TX) {
            let k = self.tx_written % TX;
            if k == b || k == (b + 1) % TX {
                break; // only after a lap the ISR side missed: never touch the DMA's slots
            }
            // SAFETY: slot `k` is neither the one the DMA reads (`b`, live) nor the next (see the
            // `Sync` impl of LinkShared); the write takes a few µs of the ≥ 400 µs the DMA
            // needs to reach it.
            let f = unsafe { self.sh.tx_slot(k) };
            self.ohl.next_frame(f);
            self.sh.tx_fresh[k].store(true, Ordering::Release);
            self.tx_written = slot_add(self.tx_written, 1, TX);
        }
    }

    /// Received frames waiting for [`LinkMain::process`].
    // TRLC-LINKS: REQ-SDK-022
    pub fn pending(&self) -> usize {
        let done = self.sh.rx_done.load(Ordering::Acquire);
        slots_ahead(done, self.next_read, RX).unwrap_or(0)
    }

    // TRLC-LINKS: REQ-SDK-022
    pub fn stats(&self) -> LinkStats {
        LinkStats {
            realigns: self.realigns,
            ..self.sh.stats()
        }
    }

    // TRLC-LINKS: REQ-SDK-023
    pub fn send(&mut self, ty: u16, payload: &[u32]) -> bool {
        self.ohl.send(ty, payload)
    }

    // TRLC-LINKS: REQ-SDK-023
    pub fn send_room(&self) -> usize {
        self.ohl.send_room()
    }

    // TRLC-LINKS: REQ-SDK-022
    pub fn recv(&mut self, buf: &mut [u32]) -> Option<(u16, usize)> {
        self.ohl.recv(buf)
    }

    /// Stop the link (the ISR side stops the DMA on its next pass).
    // TRLC-LINKS: REQ-SDK-024
    pub fn stop(&mut self) {
        self.sh.ctl.store(CTL_STOP, Ordering::Release);
    }

    /// After the caller has booted the DSP again following [`Event::NeedsBoot`]: a new epoch;
    /// the ISR side stops the DMA, this side refills the slots, the ISR side re-arms.
    // ENGMODEL-LINKS: STATE-SDK-BSP-DSP-STARTING, EVT-SDK-BSP-OHL-RESTART
    // TRLC-LINKS: REQ-SDK-024
    pub fn restart_after_boot(&mut self, now_us: u32) {
        self.ohl.restart();
        self.up = false;
        self.align = HALF_ALIGNED;
        self.search_k = 0;
        self.silence = Silence::from(now_us);
        self.fresh_seen = self.ohl.fresh;
        self.restarting = true;
        self.sh.ctl.store(CTL_STOP, Ordering::Release);
    }

    /// One main-loop step: restart handshake, watchdog, one received frame parsed in place
    /// (bounded alignment search, CRC of the used words, OHL), the transmit slots topped up.
    // ENGMODEL-LINKS: IF-SDK-BSP-OHL, DO-SDK-BSP-OHL-FRAME
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023, REQ-SDK-024
    pub fn process(&mut self, now_us: u32) -> Event {
        let t_start = cyc();
        if let Some(ev) = self.control(now_us) {
            return ev;
        }
        stage(0, t_start);
        let mut t = cyc();
        let room0 = self.ohl.send_room();
        self.top_up_tx();
        stage(1, t);
        t = cyc();
        let Some(v) = self.next_frame_in_place() else {
            return Event::None;
        };
        stage(2, t);
        t = cyc();
        // Common case: the frame at the known offset, CRC and payload copy in one pass.
        let acc0 = self.ohl.stats.accepted;
        let (rx, searched) = self.receive(v, &mut t);
        let ev = self.event(rx);
        // The DMA may have reached the previous slot while we parsed (main loop stalled): the
        // CRC has then rejected the frame; nothing else to undo.
        self.top_up_tx();
        stage(5, t);
        stage(self.total_stage(searched, room0, acc0), t_start);
        ev
    }

    /// Restart handshake, link state, DMA errors and the watchdog: `Some` ends the step with
    /// that event.
    // TRLC-LINKS: REQ-SDK-024
    #[inline(always)]
    fn control(&mut self, now_us: u32) -> Option<Event> {
        if self.restarting {
            self.finish_restart();
            return Some(Event::None);
        }
        if self.sh.ctl.load(Ordering::Acquire) != CTL_RUN {
            return Some(Event::None);
        }
        if self.sh.dma_error.load(Ordering::Acquire) {
            self.sh.dma_error.store(false, Ordering::Release);
            return Some(Event::DmaError);
        }
        self.watchdog(now_us)
    }

    /// Once the ISR side has drained the DMA after a restart: refill and request the arm.
    // TRLC-LINKS: REQ-SDK-024
    #[inline(always)]
    fn finish_restart(&mut self) {
        if self.sh.ctl.load(Ordering::Acquire) != CTL_DRAINED {
            return;
        }
        self.restarting = false;
        self.request_arm();
    }

    /// Watchdog (docs/link-protocol.md §5): fresh frames, not merely valid ones; a pause of the
    /// host counts once it has listened again. Until the link is up the count runs from its start.
    // ENGMODEL-LINKS: EVT-SDK-BSP-DSP-SILENT, TR-SDK-BSP-DSP-DEAD, TR-SDK-BSP-DSP-START-TIMEOUT
    // TRLC-LINKS: REQ-SDK-024
    #[inline(always)]
    fn watchdog(&mut self, now_us: u32) -> Option<Event> {
        let fresh = self.ohl.fresh != self.fresh_seen;
        self.fresh_seen = self.ohl.fresh;
        let (silent, limit) = if self.up {
            (self.silence.at(now_us, fresh), self.dead_us)
        } else {
            (self.silence.starting(now_us), self.boot_timeout_us)
        };
        (silent > limit).then(|| self.give_up())
    }

    /// Nothing more can come from this DSP: the DMA stops and the DSP is held in reset.
    // ENGMODEL-LINKS: STATE-SDK-BSP-DSP-HELD
    // TRLC-LINKS: REQ-SDK-024
    fn give_up(&mut self) -> Event {
        self.sh.ctl.store(CTL_STOP, Ordering::Release);
        hold(self.dsp);
        Event::NeedsBoot
    }

    /// The next received frame to parse, read in place, if one is ready and the DMA is not on
    /// its slots (counting the frames skipped).
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn next_frame_in_place(&mut self) -> Option<InPlace<'static, RX, TX>> {
        let a = self.live().0?;
        let done = catch_up(self.sh.rx_done.load(Ordering::Acquire), a, RX);
        let (k, skipped) = rx_next(self.next_read, done, RX)?;
        if skipped > 0 {
            self.sh.rx_ring_full.bump(skipped as u32);
        }
        self.next_read = slot_add(k, 1, RX);
        let on_dma = a == k % RX || (k > 0 && a == (k - 1) % RX);
        if on_dma {
            // Only after a lap the ISR side missed: the DMA is on this slot. Skip it.
            self.sh.rx_ring_full.bump(1);
            return None;
        }
        // Frame k is in slot k mod RX; the frame before it (or nothing at the first one).
        Some(InPlace {
            sh: self.sh,
            prev: (k + RX - 1) % RX,
            cur: k % RX,
            first: k == 0,
            h: self.align,
        })
    }

    /// The frame at the known offset, else after an alignment search (profile stages 3 and 4,
    /// `t` the stage start): what it did and whether the search ran.
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn receive(&mut self, mut v: InPlace<'static, RX, TX>, t: &mut u32) -> (ohl::Rx, bool) {
        let mut rx = self.ohl.try_frame(&v);
        stage(3, *t);
        *t = cyc();
        let searched = rx.is_none();
        if searched {
            rx = self.realign(&mut v);
        }
        let rx = rx.unwrap_or_else(|| {
            self.ohl.count_invalid();
            ohl::Rx::Invalid
        });
        stage(4, *t);
        *t = cyc();
        (rx, searched)
    }

    /// Bounded alignment search; on a hit the offset moves there and the frame is tried again.
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn realign(&mut self, v: &mut InPlace<'static, RX, TX>) -> Option<ohl::Rx> {
        let w = |j: usize| v.raw(j);
        let a = search_with(&w, self.align, &mut self.search_k)?;
        if a != self.align {
            self.realigns = self.realigns.wrapping_add(1);
        }
        self.align = a;
        v.h = a;
        self.ohl.try_frame(&*v)
    }

    /// The event for what the frame did.
    // ENGMODEL-LINKS: EVT-SDK-BSP-DSP-FAULT, TR-SDK-BSP-DSP-FAULT, EVT-SDK-BSP-DSP-VIOLATION, TR-SDK-BSP-DSP-BROKEN
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-024
    #[inline(always)]
    fn event(&mut self, rx: ohl::Rx) -> Event {
        match rx {
            ohl::Rx::Ok { payload } => self.event_ok(payload),
            ohl::Rx::Restarted => {
                self.up = true;
                Event::Restarted {
                    reason: RestartReason::Peer,
                }
            }
            ohl::Rx::Fault { code, pc } => Event::Fault { code, pc },
            ohl::Rx::Violation => self.give_up(),
            ohl::Rx::Invalid | ohl::Rx::Repeat => Event::None,
        }
    }

    /// A valid frame that carried `payload` words: the first one brings the link up.
    // ENGMODEL-LINKS: STATE-SDK-BSP-DSP-LINKED, EVT-SDK-BSP-DSP-FIRST-FRAME, TR-SDK-BSP-DSP-UP
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-024
    #[inline(always)]
    fn event_ok(&mut self, payload: usize) -> Event {
        if !self.up {
            self.up = true;
            Event::Up {
                epoch: self.ohl.epoch(),
            }
        } else if payload > 0 {
            Event::Message
        } else {
            Event::None
        }
    }

    /// Profile slot of the whole step: 9 searched, 8 a payload frame built, 7 a payload
    /// received, 6 idle.
    #[inline(always)]
    fn total_stage(&self, searched: bool, room0: usize, acc0: u32) -> usize {
        if searched {
            9
        } else if self.ohl.send_room() != room0 {
            8
        } else if self.ohl.stats.accepted != acc0 {
            7
        } else {
            6
        }
    }

    /// Words 0, 1, 2 and 255 of the last receive slot and the 16-bit offset (diagnostics).
    pub fn last_rx_words(&self) -> [u32; 5] {
        let s = self.next_read.wrapping_sub(1) % RX;
        let w = |j: usize| self.sh.rx_word(s, j);
        [w(0), w(1), w(2), w(FRAME_WORDS - 1), self.align as u32]
    }
}

/// After so many slots a count of a ring of `n` goes back, before a 32-bit word is full: at 2490 frames a
/// second that is after 20 days. It is a multiple of `n`, so that the slot stays the same.
// TRLC-LINKS: REQ-SDK-540
const fn slot_period(n: usize) -> usize {
    (u32::MAX as usize / n - 2) * n
}

/// The slot count `k` ≤ `n` slots after `count`. The counts below `n` are those of the first slots
/// after the arm only: they do not come again.
// TRLC-LINKS: REQ-SDK-540
#[inline(always)]
const fn slot_add(count: usize, k: usize, n: usize) -> usize {
    let c = count + k;
    if c >= slot_period(n) + n {
        c - slot_period(n)
    } else {
        c
    }
}

/// How many slots `count` is ahead of `other`, less than half a period; none when it is behind.
// TRLC-LINKS: REQ-SDK-540
#[inline(always)]
const fn slots_ahead(count: usize, other: usize, n: usize) -> Option<usize> {
    let period = slot_period(n);
    let ahead = if count >= other {
        count - other
    } else {
        period - (other - count)
    };
    if ahead < period / 2 {
        Some(ahead)
    } else {
        None
    }
}

/// Whether `count` is at least one slot ahead of `other`.
// TRLC-LINKS: REQ-SDK-540
#[inline(always)]
const fn is_ahead(count: usize, other: usize, n: usize) -> bool {
    matches!(slots_ahead(count, other, n), Some(1..))
}

/// A published slot count `count` advanced to the live DMA slot `live` (exact as long as the
/// count is less than `n` slots behind).
// TRLC-LINKS: REQ-SDK-022, REQ-SDK-540
const fn catch_up(count: usize, live: usize, n: usize) -> usize {
    slot_add(count, (live + n - count % n) % n, n)
}

/// The main side's transmit window for `sent` slots sent: the slot counts from the first on, up to
/// the second, may be written (the DMA reads slot `sent` and will read the one after it next).
// TRLC-LINKS: REQ-SDK-022, REQ-SDK-540
const fn tx_window(sent: usize, n: usize) -> (usize, usize) {
    (slot_add(sent, 2, n), slot_add(sent, n, n))
}

/// The next receive frame to parse given `next` (wanted) and `done` (completed): `None` if
/// none; otherwise (frame, frames skipped). The main side keeps at most `n − 2` frames behind
/// the DMA, so the frame and the one before it are not being overwritten.
// TRLC-LINKS: REQ-SDK-022, REQ-SDK-540
const fn rx_next(next: usize, done: usize, n: usize) -> Option<(usize, usize)> {
    let Some(waiting @ 1..) = slots_ahead(done, next, n) else {
        return None;
    };
    if waiting > n - 2 {
        // the oldest frame that the DMA leaves alone for now; `done` does not go round on the way back
        Some((done.saturating_sub(n - 2), waiting - (n - 2)))
    } else {
        Some((next, 0))
    }
}

// ---------------------------------------------------------------- one-object link

/// Both halves in one object, for code that services the link from one context:
/// [`Link::poll`] = [`LinkIsr::service`] then [`LinkMain::process`]. Built in a `static` slot.
pub struct Link<const OUT: usize = OUT_WORDS, const IN: usize = IN_WORDS> {
    pub isr: LinkIsr<8, 8>,
    pub main: &'static mut LinkMain<OUT, IN, 8, 8>,
}

/// Storage of a one-object [`Link`]: place it in a `static` (DMA-reachable RAM).
pub struct LinkSlot<const OUT: usize = OUT_WORDS, const IN: usize = IN_WORDS> {
    pub shared: LinkShared<8, 8>,
    pub main: MaybeUninit<LinkMain<OUT, IN, 8, 8>>,
}

impl<const OUT: usize, const IN: usize> LinkSlot<OUT, IN> {
    // TRLC-LINKS: REQ-SDK-022
    pub const fn new() -> Self {
        Self {
            shared: LinkShared::new(),
            main: MaybeUninit::uninit(),
        }
    }
}

impl<const OUT: usize, const IN: usize> Default for LinkSlot<OUT, IN> {
    // TRLC-LINKS: REQ-SDK-022
    fn default() -> Self {
        Self::new()
    }
}

impl<const OUT: usize, const IN: usize> Link<OUT, IN> {
    /// Start continuous full-duplex DMA on a booted DSP's SSP and a new OHL epoch.
    // ENGMODEL-LINKS: STATE-SDK-BSP-DSP-STARTING
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-024
    pub fn start_in(slot: &'static mut LinkSlot<OUT, IN>, at: Attach<'_>) -> Self {
        let LinkSlot { shared, main } = slot;
        let (isr, main) = split_link(shared, main, at);
        Self { isr, main }
    }

    /// `service` then `process`; call at least once per frame time.
    // ENGMODEL-LINKS: IF-SDK-BSP-OHL
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023, REQ-SDK-024
    pub fn poll(&mut self, dma: &Gpdma, now_us: u32) -> Event {
        self.isr.service(dma);
        self.main.process(now_us)
    }

    // TRLC-LINKS: REQ-SDK-023
    pub fn send(&mut self, ty: u16, payload: &[u32]) -> bool {
        self.main.send(ty, payload)
    }

    // TRLC-LINKS: REQ-SDK-023
    pub fn send_room(&self) -> usize {
        self.main.send_room()
    }

    // TRLC-LINKS: REQ-SDK-022
    pub fn recv(&mut self, buf: &mut [u32]) -> Option<(u16, usize)> {
        self.main.recv(buf)
    }

    // TRLC-LINKS: REQ-SDK-022
    pub fn stats(&self) -> LinkStats {
        self.main.stats()
    }

    // TRLC-LINKS: REQ-SDK-022
    pub fn ohl(&self) -> &ohl::Endpoint<OUT, IN> {
        &self.main.ohl
    }

    pub fn last_rx_words(&self) -> [u32; 5] {
        self.main.last_rx_words()
    }

    /// Stop the DMA now (one context: the ISR side runs right here).
    // TRLC-LINKS: REQ-SDK-024
    pub fn stop(&mut self, dma: &Gpdma) {
        self.main.stop();
        self.isr.service(dma);
    }

    // TRLC-LINKS: REQ-SDK-024
    pub fn restart_after_boot(&mut self, dma: &Gpdma, now_us: u32) {
        self.main.restart_after_boot(now_us);
        self.isr.service(dma); // stop
        let _ = self.main.process(now_us); // refill, arm request
        self.isr.service(dma); // arm
    }
}

/// Compile-time check for `LinkMain::init_in`: a destructuring without `..` that names every
/// field it writes. Adding a field breaks this until `init_in` writes it too.
// TRLC-LINKS: REQ-SDK-024
#[allow(dead_code)]
fn _link_main_fields_all_written<
    const O: usize,
    const I: usize,
    const R: usize,
    const T: usize,
    const K: usize,
>(
    l: LinkMain<O, I, R, T, K>,
) {
    let LinkMain {
        dsp: _,
        ohl: _,
        sh: _,
        next_read: _,
        tx_written: _,
        align: _,
        search_k: _,
        up: _,
        restarting: _,
        silence: _,
        fresh_seen: _,
        dead_us: _,
        boot_timeout_us: _,
        realigns: _,
    } = l;
}

/// Kani: the slot windows never overlap the DMA's slot. For every count, also where the counts go
/// round, and the slot counts used: the frame parsed and the one before it are not the slot the DMA
/// writes; a caught-up count is the live slot; the transmit slots written are neither the one the
/// DMA reads nor the next.
/// Returns whether a frame was ready to parse, so each harness shows both paths are reached.
///
/// Two counts are of one run of the link: [`LinkMain::request_arm`] and [`LinkIsr::arm`] set all of
/// them back before the main side sees `CTL_RUN`. So a count below `N`, which only the first slots
/// after the arm have, never stands beside one that has nearly gone round.
// TRLC-LINKS: REQ-SDK-022, REQ-SDK-540
#[cfg(kani)]
fn slot_windows<const N: usize>() -> bool {
    let any_count = || {
        let c: usize = kani::any();
        kani::assume(c < slot_period(N) + N);
        c
    };
    let of_one_run = |a: usize, b: usize| (a >= N && b >= N) || a.abs_diff(b) < slot_period(N) / 2;
    let (done, next) = (any_count(), any_count());
    kani::assume(of_one_run(done, next));
    // the main side is behind the DMA, by any number of laps
    let behind = slots_ahead(done, next, N);
    kani::assume(behind.is_some());
    let behind = behind.unwrap_or(0);
    let parsed = rx_next(next, done, N);
    if let Some((k, skipped)) = parsed {
        let left = slots_ahead(done, k, N).unwrap_or(0);
        assert!(left >= 1 && left <= N - 2 && left + skipped == behind);
        assert!(k % N != done % N);
        assert!(k == 0 || (k - 1) % N != done % N);
    } else {
        assert!(behind == 0);
    }
    let count = any_count();
    let live: usize = kani::any();
    kani::assume(live < N);
    let c2 = catch_up(count, live, N);
    assert!(c2 % N == live && matches!(slots_ahead(c2, count, N), Some(d) if d < N));
    let sent = any_count();
    let (lo, hi) = tx_window(sent, N);
    let c = any_count();
    kani::assume(of_one_run(sent, c));
    kani::assume(!is_ahead(lo, c, N) && is_ahead(hi, c, N));
    assert!(c % N != sent % N && c % N != (sent + 1) % N);
    parsed.is_some()
}

// TRLC-LINKS: REQ-SDK-022, REQ-SDK-540
#[cfg(kani)]
#[kani::proof]
fn proof_slot_windows_8() {
    let parsed = slot_windows::<8>();
    kani::cover!(parsed);
    kani::cover!(!parsed);
}

// TRLC-LINKS: REQ-SDK-022, REQ-SDK-540
#[cfg(kani)]
#[kani::proof]
fn proof_slot_windows_6() {
    let parsed = slot_windows::<6>();
    kani::cover!(parsed);
    kani::cover!(!parsed);
}

// TRLC-LINKS: REQ-SDK-022, REQ-SDK-540
#[cfg(kani)]
#[kani::proof]
fn proof_slot_windows_4() {
    let parsed = slot_windows::<4>();
    kani::cover!(parsed);
    kani::cover!(!parsed);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Slots per ring in [`RingModel`].
    const N: usize = 8;

    /// A model of the zero-copy rings for `slot_protocol_interleavings`: the DMA writes frame
    /// `f` into receive slot `f mod N` and reads transmit slot `t mod N`, one 16-bit frame per
    /// tick; `service` (publishing `done` / `sent`) and `process` (parsing per `rx_next`,
    /// writing per `tx_window`) run at seeded random times.
    struct RingModel {
        /// Frames since the first tick.
        frames: usize,
        rng: u32,
        slots_rx: [usize; N],
        tick: usize,
        dma_rx: usize,
        dma_tx: usize,
        done: usize,
        sent: usize,
        read: usize,
        written: usize,
        got: usize,
        skipped_total: usize,
        last: Option<usize>,
    }

    impl RingModel {
        /// Both rings have counted `base` slots, a multiple of `N`, and nothing waits.
        fn new(base: usize) -> Self {
            Self {
                frames: 0,
                rng: 0x2545_F491,
                slots_rx: [usize::MAX; N],
                tick: 0,
                dma_rx: base,
                dma_tx: base,
                done: base,
                sent: base,
                read: base,
                written: base + N,
                got: 0,
                skipped_total: 0,
                last: None,
            }
        }

        /// Xorshift32.
        fn next(&mut self) -> u32 {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 17;
            self.rng ^= self.rng << 5;
            self.rng
        }

        /// The DMA completes a frame each way.
        fn dma_frame(&mut self) {
            self.slots_rx[self.dma_rx % N] = self.dma_rx;
            self.frames += 1;
            self.dma_rx = slot_add(self.dma_rx, 1, N);
            self.dma_tx = slot_add(self.dma_tx, 1, N);
        }

        /// A long main-loop stall of up to 20 frames.
        fn stall(&mut self) {
            self.tick += (self.next() as usize % 20) * FRAME_HALFWORDS;
            let frames = self.tick / FRAME_HALFWORDS;
            while self.frames < frames {
                self.dma_frame();
            }
        }

        /// One tick of the DMA (a frame is 512 ticks), maybe a service, maybe a main pass.
        fn step(&mut self) {
            self.tick += 1;
            if self.tick.is_multiple_of(FRAME_HALFWORDS) {
                self.dma_frame();
            }
            let r = self.next();
            if r.is_multiple_of(7) {
                // service: publish counts (a late service only delays them)
                self.done = self.dma_rx;
                self.sent = self.dma_tx;
            }
            // the main side's live corrections (register reads in `process`)
            let done_now = catch_up(self.done, self.dma_rx % N, N);
            let sent_now = catch_up(self.sent, self.dma_tx % N, N);
            if !r.is_multiple_of(11) && r % 1999 != 3 {
                return;
            }
            if r % 1999 == 3 {
                self.stall();
            }
            if self.parse(done_now) {
                self.write_tx(sent_now);
            }
        }

        /// The main side parses the next frame; false if the live check skipped it (the pass
        /// ends there).
        fn parse(&mut self, done_now: usize) -> bool {
            let Some((k, skipped)) = rx_next(self.read, done_now, N) else {
                return true;
            };
            self.read = slot_add(k, 1, N);
            let a = self.dma_rx % N;
            if a == k % N || (k > 0 && a == (k - 1) % N) {
                self.skipped_total += skipped + 1; // the live check skips it
                return false;
            }
            if self.slots_rx[k % N] == k {
                assert!(self.last.is_none_or(|l| is_ahead(k, l, N)), "out of order");
                self.last = Some(k);
            }
            self.skipped_total += skipped;
            self.got += 1;
            true
        }

        /// The main side refills its transmit window, never the DMA's slot or the next.
        fn write_tx(&mut self, sent_now: usize) {
            let (lo, hi) = tx_window(sent_now, N);
            if is_ahead(lo, self.written, N) {
                self.written = lo;
            }
            while is_ahead(hi, self.written, N) {
                let b = self.dma_tx % N;
                if self.written % N == b || self.written % N == (b + 1) % N {
                    break;
                }
                self.written = slot_add(self.written, 1, N);
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn slot_protocol_interleavings() {
        // The main side must never use the slot the DMA is on, must see frames in order and
        // count every skipped one (`RingModel`).
        run_ring(0);
    }

    /// Runs the rings until 20 000 frames have been parsed; the frames that were counted.
    // TRLC-LINKS: REQ-SDK-022
    fn run_ring(base: usize) -> usize {
        let mut m = RingModel::new(base);
        while m.got < 20_000 {
            m.step();
            assert!(m.frames < 200_000, "only {} frames were taken", m.got);
        }
        assert!(m.skipped_total > 0, "the stalls must have caused skips");
        m.frames
    }

    // TRLC-LINKS: REQ-SDK-540
    #[test]
    fn the_rings_go_on_when_their_counts_go_round() {
        let base = slot_period(N) - 100 * N;
        assert!(run_ring(base) > 200 * N, "beyond the end of the counts");
    }

    // TRLC-LINKS: REQ-SDK-540
    #[test]
    fn a_count_goes_round_on_its_slot() {
        for n in [4, 6, 8] {
            let last = slot_period(n) + n - 1;
            assert!(u32::try_from(last + n).is_ok(), "a 32-bit word holds it");
            let next = slot_add(last, 1, n);
            assert_eq!((next % n, next), (0, n));
            let ahead = (slots_ahead(next, last, n), slots_ahead(last, next, n));
            assert_eq!(ahead, (Some(1), None));
            // the functions that go on from the last count
            let window = (n + 1, 2 * n - 1);
            assert_eq!((catch_up(last, 1, n), tx_window(last, n)), (n + 1, window));
            assert_eq!(rx_next(last, n + 1, n), Some((last, 0)));
        }
    }

    // TRLC-LINKS: REQ-SDK-540
    /// The main side is ten slots behind, at each slot count around the one that goes round.
    #[test]
    fn frames_are_skipped_where_the_counts_go_round() {
        for n in [4, 6, 8] {
            let on = |count, slots| (0..slots).fold(count, |c, _| slot_add(c, 1, n));
            for i in 0..40 {
                let next = on(slot_period(n) - 20, i);
                let done = on(next, 10);
                let (k, skipped) = rx_next(next, done, n).expect("frames wait");
                let left = slots_ahead(done, k, n);
                assert_eq!((left, skipped), (Some(n - 2), 12 - n), "{n} {done}");
                assert!(k > 0, "not the first frame of the link");
            }
        }
    }

    /// An idle OHL frame (epoch 1, window 8) with frame count `count` and `payload`.
    fn test_frame(count: u16, payload: &[u32]) -> Frame {
        let mut frame = [0u32; FRAME_WORDS];
        let h = ohl::Header {
            kind: 0,
            epoch: 1,
            seq: 0,
            ack: 0,
            window: 8,
            count,
            len: 0,
        };
        ohl::build(&mut frame, &h, payload);
        frame
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn bounded_search_finds_a_small_slip_at_once() {
        let frame = test_frame(3, &[]);
        // Frames that were at offset `start`, now `slip` 16-bit frames later.
        for (start, slip) in [(512usize, 1usize), (512, 3), (100, 2), (511, 1)] {
            let mut stream = vec![0u16; 4 * FRAME_HALFWORDS];
            for (i, w) in frame.iter().enumerate() {
                stream[start + slip + 2 * i] = (w >> 16) as u16;
                stream[start + slip + 2 * i + 1] = *w as u16;
            }
            let buf = |n: usize| -> Frame {
                core::array::from_fn(|j| {
                    let b = n * FRAME_HALFWORDS + 2 * j;
                    (stream[b] as u32) | ((stream[b + 1] as u32) << 16)
                })
            };
            let e = (start + slip).div_ceil(FRAME_HALFWORDS);
            let (p, c) = (buf(e - 1), buf(e));
            let want = start + slip + FRAME_HALFWORDS - e * FRAME_HALFWORDS;
            let old = start + FRAME_HALFWORDS - e * FRAME_HALFWORDS;
            let mut k = 0;
            let from = if old == 0 { FRAME_HALFWORDS } else { old };
            let got = search_with(&pair(&p, &c), from, &mut k);
            assert_eq!(got, Some(want), "start {start} slip {slip}");
        }
    }

    /// The 16-bit SPI frames of a DSP frame, bits 31..16 of each word first.
    fn halves_of(f: &Frame) -> Vec<u16> {
        f.iter()
            .flat_map(|&w| [(w >> 16) as u16, w as u16])
            .collect()
    }

    /// A continuous DSP → host stream of 40 frames with 16-bit frames dropped (slips) twice,
    /// as the receive buffers `process` sees.
    fn slipped_stream() -> Vec<Frame> {
        let mut halves: Vec<u16> = (0..40u16)
            .flat_map(|n| halves_of(&test_frame(n, &[])))
            .collect();
        for (at, n) in [
            (10 * FRAME_HALFWORDS + 300, 1usize),
            (25 * FRAME_HALFWORDS + 77, 3),
        ] {
            halves.drain(at..at + n);
        }
        halves
            .chunks_exact(FRAME_HALFWORDS)
            .map(|c| core::array::from_fn(|j| (c[2 * j] as u32) | ((c[2 * j + 1] as u32) << 16)))
            .collect()
    }

    /// The receive side's alignment as `process` keeps it, over buffers in memory.
    struct Aligner {
        align: usize,
        k: usize,
    }

    impl Aligner {
        /// Whether a valid frame is found in `prev ++ cur` (at the known offset or after the
        /// bounded search).
        fn valid(&mut self, prev: &Frame, cur: &Frame) -> bool {
            let mut f = assemble(prev, cur, self.align);
            if ohl::parse(&f).is_none() {
                if let Some(a) = search_with(&pair(prev, cur), self.align, &mut self.k) {
                    self.align = a;
                    f = assemble(prev, cur, a);
                }
            }
            ohl::parse(&f).is_some()
        }
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn stream_with_slips_loses_few_frames() {
        // Only the frames the slips cut are lost.
        let mut al = Aligner {
            align: HALF_ALIGNED,
            k: 0,
        };
        let mut bad = 0;
        let mut prev = [0u32; FRAME_WORDS];
        for cur in &slipped_stream() {
            bad += usize::from(!al.valid(&prev, cur));
            prev = *cur;
        }
        assert!(bad <= 1 + 2 * 2, "{bad} invalid frames");
    }

    /// Receive slots of `sh` filled with a pattern.
    fn fill_rx_pattern(sh: &LinkShared<4, 4>) {
        // SAFETY: test only, no DMA and no other reference.
        let rx = unsafe { &mut *sh.rx.get() };
        for (s, f) in rx.iter_mut().enumerate() {
            for (j, w) in f.iter_mut().enumerate() {
                *w = 0x9E37_79B9u32.wrapping_mul((s * 1000 + j + 1) as u32);
            }
        }
    }

    /// Runs, word access and CRC (with and without copy) of slots 2 and 3 of `sh` at offset
    /// `h` agree with [`frame_word`] over the same words.
    fn check_in_place(sh: &LinkShared<4, 4>, first: bool, h: usize) {
        // SAFETY: test only, no DMA and no other reference.
        let rx = unsafe { &*sh.rx.get() };
        let pair: [Frame; 2] = [if first { [0; FRAME_WORDS] } else { rx[2] }, rx[3]];
        let w = |j: usize| pair[j / FRAME_WORDS][j % FRAME_WORDS];
        let v = InPlace {
            sh,
            prev: 2,
            cur: 3,
            first,
            h,
        };
        for (i0, n) in [(0, FRAME_WORDS), (3, 240), (100, 0), (255, 1)] {
            check_run(&v, &w, i0..i0 + n);
        }
    }

    /// [`check_in_place`] for the frame words `words`.
    fn check_run(v: &InPlace<'_, 4, 4>, w: &impl Fn(usize) -> u32, words: Range<usize>) {
        use crate::ohl::FrameSource;
        let (i0, n, h, first) = (words.start, words.len(), v.h, v.first);
        let mut got = [0u32; FRAME_WORDS];
        let mut c = 0;
        v.for_each(i0, n, |x| {
            got[c] = x;
            c += 1;
        });
        assert_eq!(c, n);
        for (i, &g) in got[..n].iter().enumerate() {
            assert_eq!(g, frame_word(w, h, i0 + i), "h {h} i {}", i0 + i);
            assert_eq!(v.word(i0 + i), g);
        }
        let want = got[..n]
            .iter()
            .fold(ohl::CRC_INIT, |c, &x| ohl::crc32_step(c, x));
        let mut copy = [0u32; FRAME_WORDS];
        let c = v.crc_words(ohl::CRC_INIT, words.clone(), Some(&mut copy[..n]));
        assert_eq!((c, &copy[..n]), (want, &got[..n]), "h {h} first {first}");
        assert_eq!(v.crc_words(ohl::CRC_INIT, words, None), want);
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn in_place_runs_match_word_access() {
        let sh: LinkShared<4, 4> = LinkShared::new();
        fill_rx_pattern(&sh);
        for first in [false, true] {
            for h in 1..=FRAME_HALFWORDS {
                check_in_place(&sh, first, h);
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn alignment_candidates_cover_every_offset() {
        for align in [1, 2, 256, 511, 512] {
            let mut seen = vec![false; FRAME_HALFWORDS + 1];
            seen[align] = true;
            for k in 1..FRAME_HALFWORDS {
                let h = candidate(align, k);
                assert!((1..=FRAME_HALFWORDS).contains(&h));
                assert!(!seen[h], "align {align} k {k}: {h} twice");
                seen[h] = true;
            }
            assert!(seen[1..].iter().all(|&b| b), "align {align}");
            assert_eq!(candidate(align, 1), align % FRAME_HALFWORDS + 1);
        }
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn follows_dsp_frame_offset() {
        let frame = test_frame(3, &[0x8001_0001, 7]);
        for start in [0usize, 1, 2, 3, 510, 511, 512, 513] {
            let mut stream = [0u16; 3 * FRAME_HALFWORDS];
            for (i, w) in frame.iter().enumerate() {
                stream[start + 2 * i] = (w >> 16) as u16;
                stream[start + 2 * i + 1] = *w as u16;
            }
            // Receive buffers as the GPDMA fills them: 16-bit frame 2j in bits 15..0 of word j.
            let buf = |n: usize| -> Frame {
                core::array::from_fn(|j| {
                    let b = n * FRAME_HALFWORDS + 2 * j;
                    (stream[b] as u32) | ((stream[b + 1] as u32) << 16)
                })
            };
            let e = start.div_ceil(FRAME_HALFWORDS);
            let p = if e == 0 {
                [0u32; FRAME_WORDS]
            } else {
                buf(e - 1)
            };
            let c = buf(e);
            let hh = find_alignment(&p, &c).unwrap();
            assert_eq!(
                hh,
                start + FRAME_HALFWORDS - e * FRAME_HALFWORDS,
                "start {start}"
            );
            assert_eq!(assemble(&p, &c, hh), frame, "start {start}");
        }
    }
}
