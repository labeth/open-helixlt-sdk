// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! Busy-wait delay on the Cortex-M SysTick counter (Armv7-M ARM §B3.3), clocked from the CPU
//! clock. Use it only while SysTick is not otherwise in use; [`CycleDelay`] needs no timer.

use cortex_m::peripheral::syst::SystClkSource;
use cortex_m::peripheral::SYST;
use embedded_hal::delay::DelayNs;

/// SysTick-based delay. Waits in chunks of at most 2^24 − 1 cycles.
// TRLC-LINKS: REQ-SDK-010
pub struct SysTickDelay {
    syst: SYST,
    cclk: u32,
}

impl SysTickDelay {
    // TRLC-LINKS: REQ-SDK-010
    pub fn new(mut syst: SYST, cclk: u32) -> Self {
        syst.disable_interrupt();
        syst.set_clock_source(SystClkSource::Core);
        Self { syst, cclk }
    }
    // TRLC-LINKS: REQ-SDK-010
    pub fn free(self) -> SYST {
        self.syst
    }
    // TRLC-LINKS: REQ-SDK-010
    fn wait_cycles(&mut self, mut cycles: u64) {
        while cycles > 0 {
            let n = cycles.min(0x00FF_FFFF) as u32;
            self.syst.set_reload(n.max(1));
            self.syst.clear_current();
            self.syst.enable_counter();
            while !self.syst.has_wrapped() {}
            self.syst.disable_counter();
            cycles -= n as u64;
        }
    }
}

impl DelayNs for SysTickDelay {
    // TRLC-LINKS: REQ-SDK-010
    fn delay_ns(&mut self, ns: u32) {
        let cycles = (ns as u64 * self.cclk as u64).div_ceil(1_000_000_000);
        self.wait_cycles(cycles);
    }
}

/// Delay by counting CPU cycles in a loop (`cortex_m::asm::delay`, at least the given cycles).
pub struct CycleDelay {
    cclk: u32,
}

impl CycleDelay {
    // TRLC-LINKS: REQ-SDK-010
    pub const fn new(cclk: u32) -> Self {
        Self { cclk }
    }
}

impl DelayNs for CycleDelay {
    // TRLC-LINKS: REQ-SDK-010
    fn delay_ns(&mut self, ns: u32) {
        let cycles = (ns as u64 * self.cclk as u64).div_ceil(1_000_000_000);
        cortex_m::asm::delay(cycles.min(u32::MAX as u64) as u32);
    }
}
