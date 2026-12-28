// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! TIMER0..3 as a free-running microsecond counter (UM10503 ch. 31) and an embedded-hal delay.
//!
//! TCR: CEN bit 0, CRST bit 1. PR: prescale (counter ticks every PR + 1 PCLK). TC: counter.
use crate::pac;
use crate::reg::{rd, wr};

/// A free-running 1 MHz counter on a timer block.
pub struct MicroTimer {
    rb: &'static pac::timer0::RegisterBlock,
}

/// Reads a running [`MicroTimer`]; the timer never stops, so a copy stays good.
#[derive(Clone, Copy)]
pub struct MicroClock {
    rb: &'static pac::timer0::RegisterBlock,
}

impl core::fmt::Debug for MicroClock {
    // TRLC-LINKS: REQ-SDK-010
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("MicroClock")
    }
}

impl MicroClock {
    /// As [`MicroTimer::now_us`].
    // TRLC-LINKS: REQ-SDK-010
    pub fn now_us(self) -> u32 {
        rd(self.rb.tc())
    }
}

/// A timer ownership token (TIMER0..3).
pub trait TimerBlock: sealed::Sealed {
    #[doc(hidden)]
    fn rb() -> &'static pac::timer0::RegisterBlock;
}
mod sealed {
    pub trait Sealed {}
}
macro_rules! timer_block {
    ($($t:ident => $p:ident),*) => {$(
        impl sealed::Sealed for crate::periph::$t {}
        impl TimerBlock for crate::periph::$t {
            fn rb() -> &'static pac::timer0::RegisterBlock {
                // SAFETY: the PAC's fixed MMIO block (TIMER1..3 share TIMER0's layout); the
                // token is the ownership.
                unsafe { &*pac::$p::ptr().cast::<pac::timer0::RegisterBlock>() }
            }
        }
    )*};
}
timer_block!(Timer0 => Timer0, Timer1 => Timer1, Timer2 => Timer2, Timer3 => Timer3);

impl MicroTimer {
    /// Own a timer block, clocked at `pclk` Hz (its branch clock must be on).
    // TRLC-LINKS: REQ-SDK-010
    pub fn own<P: TimerBlock>(_p: P, pclk: u32) -> Self {
        Self::start(P::rb(), pclk)
    }
    /// Use TIMER0 clocked at `pclk` Hz (its branch clock must be on), without the token
    /// (marks it taken).
    // TRLC-LINKS: REQ-SDK-010
    pub fn timer0(pclk: u32) -> Self {
        crate::periph::Timer0::mark();
        // SAFETY: fixed MMIO block owned by the caller.
        Self::start(unsafe { &*pac::Timer0::ptr() }, pclk)
    }
    /// Use TIMER3 (TIMER1..3 share TIMER0's layout), without the token (marks it taken).
    // TRLC-LINKS: REQ-SDK-010
    pub fn timer3(pclk: u32) -> Self {
        crate::periph::Timer3::mark();
        // SAFETY: as above.
        Self::start(unsafe { &*pac::Timer3::ptr() }, pclk)
    }
    // TRLC-LINKS: REQ-SDK-010
    fn start(rb: &'static pac::timer0::RegisterBlock, pclk: u32) -> Self {
        wr(rb.tcr(), 0b10); // reset
                            // a clock below 1 MHz makes longer microseconds, not a stopped timer
        wr(rb.pr(), (pclk / 1_000_000).saturating_sub(1));
        wr(rb.mcr(), 0);
        wr(rb.ctcr(), 0); // timer mode
        wr(rb.tcr(), 0b01);
        Self { rb }
    }
    /// Microseconds since start (wraps after ~71 minutes).
    // TRLC-LINKS: REQ-SDK-010
    pub fn now_us(&self) -> u32 {
        rd(self.rb.tc())
    }
    /// For a driver that keeps time while the timer has another owner.
    // TRLC-LINKS: REQ-SDK-010
    pub fn clock(&self) -> MicroClock {
        MicroClock { rb: self.rb }
    }
    /// Busy-wait at least `us` microseconds.
    // TRLC-LINKS: REQ-SDK-010
    pub fn wait_us(&self, us: u32) {
        let t0 = self.now_us();
        // +1: the first tick may come right after t0 was read.
        while self.now_us().wrapping_sub(t0) <= us {}
    }
}

impl embedded_hal::delay::DelayNs for MicroTimer {
    // TRLC-LINKS: REQ-SDK-010
    fn delay_ns(&mut self, ns: u32) {
        self.wait_us(ns.div_ceil(1000));
    }
}
