// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! Time limits for waits on hardware, without a timer block.
//!
//! The M4 reads its cycle counter (DWT CYCCNT, Armv7-M ARM C1.8.8), the M0APP has none and counts
//! delay loops of 1 µs. Both assume the core clock of spec 02 §3 (204 MHz): on a slower clock a
//! limit is longer in real time, by the same factor, unless the program is told the clock with
//! [`set_core_hz`]. On a build host each reading advances the clock by 1 µs, so that every wait ends
//! in a test too.
use core::sync::atomic::{AtomicU32, Ordering};

/// Core clock the limits are computed for (spec 02 §3).
pub const CORE_HZ: u32 = 204_000_000;

/// Longest limit, µs: well inside one turn of the 32-bit cycle counter (21 s at 204 MHz).
pub const MAX_LIMIT_US: u32 = 10_000_000;

/// Core cycles in a microsecond.
static CYCLES_PER_US: AtomicU32 = AtomicU32::new(CORE_HZ / 1_000_000);

/// Cycles in a microsecond at `hz`, rounded up: a limit is never shorter than asked. Between 1 and
/// what [`MAX_LIMIT_US`] allows in the 32-bit counter.
// TRLC-LINKS: REQ-SDK-107
const fn cycles_per_us(hz: u32) -> u32 {
    match hz.div_ceil(1_000_000) {
        0 => 1,
        t if t > u32::MAX / MAX_LIMIT_US => u32::MAX / MAX_LIMIT_US,
        t => t,
    }
}

/// The core clock as it really is, for a program that did not set it up itself. Holds for every limit
/// that is set from now on, on the core that calls it.
// TRLC-LINKS: REQ-SDK-107
pub fn set_core_hz(hz: u32) {
    CYCLES_PER_US.store(cycles_per_us(hz), Ordering::Relaxed);
}

#[cfg(all(target_arch = "arm", feature = "m4"))]
mod clock {
    use crate::reg::{rd_abs, wr_abs};
    const DEMCR: usize = 0xE000_EDFC;
    const DEMCR_TRCENA: u32 = 1 << 24;
    const DWT_CTRL: usize = 0xE000_1000;
    const DWT_CYCCNTENA: u32 = 1;
    const CYCCNT: usize = 0xE000_1004;

    /// The counter counts cycles.
    // TRLC-LINKS: REQ-SDK-107
    pub fn ticks_per_us() -> u32 {
        super::CYCLES_PER_US.load(super::Ordering::Relaxed)
    }

    /// Switch the counter on, if it is not on already; its value is left alone.
    // TRLC-LINKS: REQ-SDK-107
    pub fn enable() {
        for (reg, bit) in [(DEMCR, DEMCR_TRCENA), (DWT_CTRL, DWT_CYCCNTENA)] {
            // SAFETY: Armv7-M debug registers (C1.6.5 DEMCR, C1.8.7 DWT_CTRL), present on the
            // Cortex-M4; a read without side effects.
            let v = unsafe { rd_abs(reg) };
            // SAFETY: as above; setting TRCENA and CYCCNTENA only makes the counter run.
            unsafe { wr_abs(reg, v | bit) };
        }
    }
    // TRLC-LINKS: REQ-SDK-107
    #[inline(always)]
    pub fn now() -> u32 {
        // SAFETY: DWT CYCCNT, a read without side effects.
        unsafe { rd_abs(CYCCNT) }
    }
}

#[cfg(not(all(target_arch = "arm", feature = "m4")))]
mod clock {
    use super::{AtomicU32, Ordering};
    #[cfg(not(test))]
    static NOW: AtomicU32 = AtomicU32::new(0);
    #[cfg(test)]
    std::thread_local!(static NOW: AtomicU32 = const { AtomicU32::new(0) });

    // TRLC-LINKS: REQ-SDK-107
    pub fn enable() {}
    // TRLC-LINKS: REQ-SDK-107
    pub fn ticks_per_us() -> u32 {
        1
    }
    /// One reading takes 1 µs and counts it. Load and store: the Cortex-M0 has no atomic add,
    /// and an interrupt between them only makes a limit longer.
    // TRLC-LINKS: REQ-SDK-107
    pub fn now() -> u32 {
        #[cfg(target_arch = "arm")]
        cortex_m::asm::delay(super::CYCLES_PER_US.load(Ordering::Relaxed));
        let step = |n: &AtomicU32| {
            let t = n.load(Ordering::Relaxed).wrapping_add(1);
            n.store(t, Ordering::Relaxed);
            t
        };
        #[cfg(not(test))]
        return step(&NOW);
        #[cfg(test)]
        NOW.with(step)
    }
}

/// A point in time by which something must have happened.
#[derive(Clone, Copy, Debug)]
pub struct Deadline {
    start: u32,
    ticks: u32,
}

impl Deadline {
    /// `us` microseconds from now, at most [`MAX_LIMIT_US`]. Ask [`Self::passed`] at least every
    /// 10 s: the counter wraps.
    // TRLC-LINKS: REQ-SDK-107
    pub fn after_us(us: u32) -> Self {
        clock::enable();
        Self {
            start: clock::now(),
            ticks: us.min(MAX_LIMIT_US) * clock::ticks_per_us(),
        }
    }
    // TRLC-LINKS: REQ-SDK-107
    pub fn passed(&self) -> bool {
        clock::now().wrapping_sub(self.start) >= self.ticks
    }
    /// Time since the deadline was set, µs.
    // TRLC-LINKS: REQ-SDK-107
    pub fn elapsed_us(&self) -> u32 {
        clock::now().wrapping_sub(self.start) / clock::ticks_per_us().max(1)
    }
}

/// Wait until `done`, at most `us` microseconds; whether it happened.
// TRLC-LINKS: REQ-SDK-107
pub fn wait(us: u32, mut done: impl FnMut() -> bool) -> bool {
    if done() {
        return true;
    }
    let d = Deadline::after_us(us);
    while !d.passed() {
        if done() {
            return true;
        }
    }
    // An interrupt or the other core may have taken the time: the last word is the hardware's.
    done()
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-107
    #[test]
    fn limits_follow_the_core_clock() {
        assert_eq!(cycles_per_us(CORE_HZ), 204);
        assert_eq!(cycles_per_us(12_000_000), 12);
        assert_eq!(cycles_per_us(12_000_001), 13, "never shorter");
        assert_eq!(cycles_per_us(0), 1);
        let most = cycles_per_us(u32::MAX);
        assert!(MAX_LIMIT_US.checked_mul(most).is_some(), "{most}");
    }

    // TRLC-LINKS: REQ-SDK-107
    #[test]
    fn a_wait_ends_at_its_limit_or_when_done() {
        let d = Deadline::after_us(100_000);
        assert!(!wait(1000, || false));
        let t = d.elapsed_us();
        assert!((1000..1100).contains(&t), "{t} us");
        let mut n = 0;
        assert!(wait(1000, || {
            n += 1;
            n == 5
        }));
        assert!(!d.passed());
    }
}
