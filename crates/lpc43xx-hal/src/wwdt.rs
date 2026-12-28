// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! Windowed watchdog (UM10503 ch. 37), used as a plain reset watchdog: no window, no warning
//! interrupt. WDCLK is the 12 MHz IRC with a fixed divide-by-4, so the counter runs at 3 MHz
//! (§37.5); TC is 24 bits with a minimum of 0xFF (§37.7.2). Once WDEN and WDRESET are set they
//! stay set until a chip reset (§37.7.1), and a time-out resets the chip.
//!
//! Register offsets (Table 901): MOD 0x00 (WDEN 0, WDRESET 1, WDTOF 2, WDINT 3, WDPROTECT 4),
//! TC 0x04, FEED 0x08, TV 0x0C. Where to feed is the firmware's policy, not this driver's.
use crate::reg::{rd_abs, wr_abs};

/// WWDT register access: BASE + MOD/TC/FEED/TV (UM10503 Table 901), the WWDT register clock
/// runs after reset.
// TRLC-LINKS: REQ-SDK-010
fn w_wr(off: usize, v: u32) {
    debug_assert!(off <= TV);
    // SAFETY: a documented WWDT register (above); callers write values Table 902-905 allow.
    unsafe { wr_abs(BASE + off, v) }
}
// TRLC-LINKS: REQ-SDK-010
fn w_rd(off: usize) -> u32 {
    debug_assert!(off <= TV);
    // SAFETY: as for `w_wr`; reads have no side effect.
    unsafe { rd_abs(BASE + off) }
}

const BASE: usize = 0x4008_0000;
const MOD: usize = 0x00;
const TC: usize = 0x04;
const FEED: usize = 0x08;
const TV: usize = 0x0C;
const MOD_WDEN: u32 = 1 << 0;
const MOD_WDRESET: u32 = 1 << 1;
const MOD_WDTOF: u32 = 1 << 2;
const MOD_WDINT: u32 = 1 << 3;

/// Counter rate: WDCLK (12 MHz IRC) / 4 (UM10503 §37.5).
pub const COUNT_HZ: u32 = 3_000_000;
/// Smallest TC value (§37.7.2) and the 24-bit maximum.
pub const TC_MIN: u32 = 0xFF;
pub const TC_MAX: u32 = 0xFF_FFFF;

/// TC for a time-out of `timeout_us` (clamped to 0xFF..=0xFFFFFF: 85 µs .. 5.59 s).
// TRLC-LINKS: REQ-SDK-118
pub fn tc_for(timeout_us: u32) -> u32 {
    let t = u64::from(timeout_us) * u64::from(COUNT_HZ) / 1_000_000;
    u32::try_from(t).unwrap_or(TC_MAX).clamp(TC_MIN, TC_MAX)
}

/// Time-out of the reset on purpose, should its feed error not work, µs.
#[cfg(any(test, all(target_arch = "arm", feature = "m4")))]
const RESET_NOW_US: u32 = 1_000;

/// Reset the chip through the watchdog, at once: switch it on (it may run already, which cannot
/// be undone), then break its feed sequence (§37.7.3). A feed error counts only after one good
/// feed, and new MOD and TC values need three WDCLK cycles (§37.6): `settle` waits longer than
/// that. Returns while the reset is on its way; WDTOF then reports a watchdog reset.
// TRLC-LINKS: REQ-SDK-118
#[cfg(any(test, all(target_arch = "arm", feature = "m4")))]
pub(crate) fn break_feed(mut wr: impl FnMut(usize, u32), mut settle: impl FnMut()) {
    wr(TC, tc_for(RESET_NOW_US));
    wr(MOD, MOD_WDEN | MOD_WDRESET);
    settle();
    wr(FEED, 0xAA);
    wr(FEED, 0x55);
    settle();
    wr(FEED, 0xAA);
    wr(FEED, 0xAA);
}

/// [`break_feed`] on the chip's registers.
// TRLC-LINKS: REQ-SDK-118
#[cfg(all(target_arch = "arm", feature = "m4"))]
pub(crate) fn reset_now() {
    break_feed(w_wr, || cortex_m::asm::delay(SETTLE_CYCLES));
}
/// 10 µs at 204 MHz.
#[cfg(all(target_arch = "arm", feature = "m4"))]
const SETTLE_CYCLES: u32 = 2_040;

#[derive(Debug)]
pub struct Wwdt(());

impl Wwdt {
    /// Whether the last reset was caused by the watchdog (MOD.WDTOF, which survives a
    /// watchdog reset and is cleared by an external reset or by [`Wwdt::clear_reset_flag`]).
    // ENGMODEL-LINKS: SM-SDK-HAL-WWDT, STATE-SDK-HAL-WWDT-STOPPED, TR-SDK-HAL-WWDT-TIMEOUT, EVT-SDK-HAL-WWDT-TIMEOUT
    // TRLC-LINKS: REQ-SDK-119
    pub fn reset_was_watchdog() -> bool {
        w_rd(MOD) & MOD_WDTOF != 0
    }

    /// Clear WDTOF (write 0 to it; the set-only bits keep their value, WDINT is not touched).
    // ENGMODEL-LINKS: TR-SDK-HAL-WWDT-CLEAR, EVT-SDK-HAL-WWDT-CLEAR
    // TRLC-LINKS: REQ-SDK-119
    pub fn clear_reset_flag() {
        let m = w_rd(MOD) & !(MOD_WDTOF | MOD_WDINT);
        w_wr(MOD, m);
    }

    /// Start the watchdog with a reset after `timeout_us` without a feed (≈ 2 s is typical)
    /// and do the first feed, which starts the counter (§37.7.3). The WWDT register clock
    /// (CCU1 CLK_M4_WWDT) must run; it is on after reset. Cannot be stopped again.
    // TRLC-LINKS: REQ-SDK-118
    pub fn start(timeout_us: u32) -> Self {
        crate::periph::Wwdt::mark();
        Self::run(timeout_us)
    }
    /// Own the watchdog and start it ([`Wwdt::start`] with the token).
    // TRLC-LINKS: REQ-SDK-118
    pub fn own(_p: crate::periph::Wwdt, timeout_us: u32) -> Self {
        Self::run(timeout_us)
    }
    // ENGMODEL-LINKS: STATE-SDK-HAL-WWDT-RUNNING, TR-SDK-HAL-WWDT-START, EVT-SDK-HAL-WWDT-START
    // TRLC-LINKS: REQ-SDK-118
    fn run(timeout_us: u32) -> Self {
        w_wr(TC, tc_for(timeout_us));
        let m = w_rd(MOD) & !(MOD_WDTOF | MOD_WDINT);
        w_wr(MOD, m | MOD_WDEN | MOD_WDRESET | MOD_WDTOF);
        let w = Self(());
        w.feed();
        w
    }

    /// Feed: 0xAA then 0x55 to FEED. Any other WWDT register access between the two writes is a
    /// feed error and resets the chip (§37.7.3), so the pair runs with interrupts masked (two
    /// stores, a few cycles). Interrupt handlers must not access the WWDT anyway.
    // ENGMODEL-LINKS: TR-SDK-HAL-WWDT-FEED, EVT-SDK-HAL-WWDT-FEED
    // TRLC-LINKS: REQ-SDK-118
    pub fn feed(&self) {
        cortex_m::interrupt::free(|_| {
            w_wr(FEED, 0xAA);
            w_wr(FEED, 0x55);
        });
    }

    /// Current counter value (TV; it lags the counter by up to 3 WDCLK cycles, Table 906).
    // TRLC-LINKS: REQ-SDK-010
    pub fn counter(&self) -> u32 {
        w_rd(TV)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-118
    #[test]
    fn timeout_to_tc() {
        assert_eq!(tc_for(2_000_000), 6_000_000);
        assert_eq!(tc_for(10), TC_MIN, "minimum 0xFF");
        assert_eq!(tc_for(10_000_000), TC_MAX, "24-bit maximum");
        assert_eq!(tc_for(1_000), 3_000);
    }

    /// The registers as §37.7 describes them: an error resets only once the watchdog runs.
    // TRLC-LINKS: REQ-SDK-118
    #[test]
    fn a_reset_on_purpose_breaks_a_running_feed_sequence() {
        use std::cell::Cell;
        let (enabled, settled) = (Cell::new(false), Cell::new(false));
        let (running, armed, reset) = (Cell::new(false), Cell::new(false), Cell::new(false));
        break_feed(
            |off, v| {
                assert!(!reset.get(), "nothing after the feed error");
                match (off, v) {
                    (MOD, v) => {
                        enabled.set(v & 3 == 3);
                        settled.set(false);
                    }
                    (FEED, 0xAA) if armed.get() => reset.set(running.get()),
                    (FEED, 0xAA) => armed.set(true),
                    (FEED, 0x55) if armed.get() => {
                        armed.set(false);
                        running.set(enabled.get() && settled.get());
                    }
                    (TC, v) => assert!(v >= TC_MIN),
                    _ => panic!("{off:#x} = {v:#x}"),
                }
            },
            || settled.set(true),
        );
        assert!(reset.get());
    }
}
