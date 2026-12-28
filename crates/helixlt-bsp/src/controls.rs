// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Switch event generation in the encoding of spec 06 §4.2 (pressed 1, released 2,
//! released-without-hold 3, held 5; hold after 100 samples of 10 ms), shared by the host-read
//! switches (indices 32–44, spec 06 §7, spec 10 §3.4) and any other sampled switch set.

use crate::panel_link::SwitchValue;

/// Per-switch tracker for up to 32 switches sampled at a fixed period.
#[derive(Clone, Copy, Debug)]
pub struct SwitchTracker<const N: usize> {
    pressed: u32,
    held: u32,
    count: [u16; N],
    pub hold_samples: u16,
}

impl<const N: usize> Default for SwitchTracker<N> {
    // TRLC-LINKS: REQ-SDK-207
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> SwitchTracker<N> {
    // ENGMODEL-LINKS: SM-SDK-BSP-SWITCH, STATE-SDK-BSP-SW-RELEASED
    // TRLC-LINKS: REQ-SDK-207
    pub const fn new() -> Self {
        assert!(N <= 32);
        Self {
            pressed: 0,
            held: 0,
            count: [0; N],
            hold_samples: crate::board::controls::HOLD_SAMPLES as u16,
        }
    }

    /// Feed one sample (bit i = switch i pressed). Calls `emit(i, value)` for every event in
    /// order: per switch, a state change gives Pressed or Released (+ ReleasedNoHold when no
    /// Held was sent for this press); a press lasting `hold_samples` gives Held once.
    // TRLC-LINKS: REQ-SDK-207
    pub fn sample(&mut self, now: u32, mut emit: impl FnMut(u8, SwitchValue)) {
        for i in 0..N {
            self.sample_one(i, now & (1u32 << i) != 0, &mut emit);
        }
    }

    /// Switch `i` sampled pressed (`is`) or not.
    // ENGMODEL-LINKS: STATE-SDK-BSP-SW-PRESSED, EVT-SDK-BSP-SW-DOWN, EVT-SDK-BSP-SW-UP, TR-SDK-BSP-SW-PRESS, TR-SDK-BSP-SW-RELEASE-SHORT, TR-SDK-BSP-SW-RELEASE-LONG
    // TRLC-LINKS: REQ-SDK-207
    fn sample_one(&mut self, i: usize, is: bool, emit: &mut impl FnMut(u8, SwitchValue)) {
        let m = 1u32 << i;
        let was = self.pressed & m != 0;
        match (was, is) {
            (false, true) => {
                self.pressed |= m;
                self.held &= !m;
                self.count[i] = 0;
                emit(i as u8, SwitchValue::Pressed);
            }
            (true, false) => {
                self.pressed &= !m;
                emit(i as u8, SwitchValue::Released);
                if self.held & m == 0 {
                    emit(i as u8, SwitchValue::ReleasedNoHold);
                }
            }
            (true, true) => self.count_hold(i, emit),
            (false, false) => {}
        }
    }

    /// Switch `i` still pressed: Held once after `hold_samples`.
    // ENGMODEL-LINKS: STATE-SDK-BSP-SW-HELD, EVT-SDK-BSP-SW-HOLD, TR-SDK-BSP-SW-HOLD
    // TRLC-LINKS: REQ-SDK-207
    fn count_hold(&mut self, i: usize, emit: &mut impl FnMut(u8, SwitchValue)) {
        let m = 1u32 << i;
        if self.held & m != 0 {
            return;
        }
        self.count[i] += 1;
        if self.count[i] >= self.hold_samples {
            self.held |= m;
            emit(i as u8, SwitchValue::Held);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-207
    #[test]
    fn short_and_long_press() {
        let mut t = SwitchTracker::<13>::new();
        let mut ev = Vec::new();
        t.sample(1, |i, v| ev.push((i, v)));
        t.sample(1, |i, v| ev.push((i, v)));
        t.sample(0, |i, v| ev.push((i, v)));
        use SwitchValue::*;
        assert_eq!(ev, [(0, Pressed), (0, Released), (0, ReleasedNoHold)]);
        ev.clear();
        t.sample(1 << 12, |i, v| ev.push((i, v)));
        for _ in 0..100 {
            t.sample(1 << 12, |i, v| ev.push((i, v)));
        }
        t.sample(0, |i, v| ev.push((i, v)));
        assert_eq!(ev, [(12, Pressed), (12, Held), (12, Released)]);
    }
}
