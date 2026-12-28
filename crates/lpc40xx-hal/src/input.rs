// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! Input decoding, pure logic: switches with hold detection (spec 06 §4.2) and quadrature
//! encoders (spec 06 §5.3). The caller samples the pins at the spec's rates (switches every
//! 10 ms, encoders every 250 µs) and passes levels in.

/// Switch event values (spec 06 §4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchEvent {
    Pressed = 1,
    Released = 2,
    /// Sent right after `Released` when `Held` was not sent for this press.
    ReleasedNoHold = 3,
    Held = 5,
}

/// One switch: a change between two samples is one event; `Held` after `hold` samples pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    pressed: bool,
    samples: u32,
    held: bool,
    hold: u32,
}

impl Switch {
    /// `hold`: samples from the press until `Held` (spec 06 §4.2: 100).
    // TRLC-LINKS: REQ-SDK-133
    pub const fn new(hold: u32) -> Self {
        Self {
            pressed: false,
            samples: 0,
            held: false,
            hold,
        }
    }

    // TRLC-LINKS: REQ-SDK-133
    pub const fn is_pressed(&self) -> bool {
        self.pressed
    }

    /// Feed one sample (`true` = pressed). Returns up to two events, in order.
    // ENGMODEL-LINKS: SM-SDK-HAL-SW, STATE-SDK-HAL-SW-RELEASED, STATE-SDK-HAL-SW-PRESSED, STATE-SDK-HAL-SW-HELD
    // ENGMODEL-LINKS: TR-SDK-HAL-SW-PRESS, TR-SDK-HAL-SW-COUNT, TR-SDK-HAL-SW-HOLD, TR-SDK-HAL-SW-KEEP
    // ENGMODEL-LINKS: TR-SDK-HAL-SW-SHORT, TR-SDK-HAL-SW-LONG, EVT-SDK-HAL-SW-DOWN, EVT-SDK-HAL-SW-UP
    // ENGMODEL-LINKS: IF-SDK-HAL-PANEL-UI, DO-SDK-HAL-SWITCH-EVENT, FLOW-SDK-HAL-PANEL-INPUT-AND-LEDS
    // TRLC-LINKS: REQ-SDK-133
    pub fn sample(&mut self, pressed: bool) -> [Option<SwitchEvent>; 2] {
        match (self.pressed, pressed) {
            (false, true) => {
                self.pressed = true;
                self.samples = 0;
                self.held = false;
                [Some(SwitchEvent::Pressed), None]
            }
            (true, true) => {
                self.samples = self.samples.saturating_add(1);
                if !self.held && self.samples >= self.hold {
                    self.held = true;
                    [Some(SwitchEvent::Held), None]
                } else {
                    [None, None]
                }
            }
            (true, false) => {
                self.pressed = false;
                let extra = if self.held {
                    None
                } else {
                    Some(SwitchEvent::ReleasedNoHold)
                };
                [Some(SwitchEvent::Released), extra]
            }
            (false, false) => [None, None],
        }
    }
}

/// Encoder step mode (spec 06 §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepMode {
    /// 4 counts per cycle.
    Full,
    /// 1 count per cycle.
    Single,
}

/// Count change for a state transition, s = 2·A + B (spec 06 §5.3).
// TRLC-LINKS: REQ-SDK-134
pub const fn delta(mode: StepMode, old: u8, new: u8) -> i32 {
    match mode {
        StepMode::Full => match (old, new) {
            (0, 2) | (2, 3) | (3, 1) | (1, 0) => 1,
            (0, 1) | (1, 3) | (3, 2) | (2, 0) => -1,
            _ => 0,
        },
        StepMode::Single => match (old, new) {
            (0, 2) => 1,
            (2, 0) => -1,
            _ => 0,
        },
    }
}

/// A quadrature encoder accumulating steps between reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Encoder {
    mode: StepMode,
    state: Option<u8>,
    count: i32,
}

impl Encoder {
    // TRLC-LINKS: REQ-SDK-134
    pub const fn new(mode: StepMode) -> Self {
        Self {
            mode,
            state: None,
            count: 0,
        }
    }

    /// Feed one sample of the A and B pin levels (`true` = high). The first sample only sets the
    /// state.
    // ENGMODEL-LINKS: IF-SDK-HAL-PANEL-UI, DO-SDK-HAL-SWITCH-EVENT
    // TRLC-LINKS: REQ-SDK-134
    pub fn sample(&mut self, a: bool, b: bool) {
        let s = 2 * a as u8 + b as u8;
        if let Some(old) = self.state {
            self.count = self.count.wrapping_add(delta(self.mode, old, s));
        }
        self.state = Some(s);
    }

    /// The count since the last `take`, then reset to 0.
    // TRLC-LINKS: REQ-SDK-134
    pub fn take(&mut self) -> i32 {
        core::mem::take(&mut self.count)
    }

    // TRLC-LINKS: REQ-SDK-134
    pub const fn pending(&self) -> i32 {
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-133
    #[test]
    fn short_press() {
        let mut s = Switch::new(100);
        assert_eq!(s.sample(true), [Some(SwitchEvent::Pressed), None]);
        for _ in 0..10 {
            assert_eq!(s.sample(true), [None, None]);
        }
        assert_eq!(
            s.sample(false),
            [
                Some(SwitchEvent::Released),
                Some(SwitchEvent::ReleasedNoHold)
            ]
        );
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-133
    #[test]
    fn long_press() {
        let mut s = Switch::new(100);
        s.sample(true);
        for i in 1..100 {
            assert_eq!(s.sample(true), [None, None], "sample {i}");
        }
        assert_eq!(s.sample(true), [Some(SwitchEvent::Held), None]);
        assert_eq!(s.sample(true), [None, None]);
        assert_eq!(s.sample(false), [Some(SwitchEvent::Released), None]);
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-134
    #[test]
    fn full_steps() {
        let mut e = Encoder::new(StepMode::Full);
        // One forward cycle 00 → 10 → 11 → 01 → 00: +4.
        for (a, b) in [
            (false, false),
            (true, false),
            (true, true),
            (false, true),
            (false, false),
        ] {
            e.sample(a, b);
        }
        assert_eq!(e.take(), 4);
        // Backward cycle: −4.
        for (a, b) in [(false, true), (true, true), (true, false), (false, false)] {
            e.sample(a, b);
        }
        assert_eq!(e.take(), -4);
        assert_eq!(e.take(), 0);
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-134
    #[test]
    fn single_steps() {
        let mut e = Encoder::new(StepMode::Single);
        for (a, b) in [
            (false, false),
            (true, false),
            (true, true),
            (false, true),
            (false, false),
        ] {
            e.sample(a, b);
        }
        assert_eq!(e.take(), 1);
        for (a, b) in [(false, true), (true, true), (true, false), (false, false)] {
            e.sample(a, b);
        }
        assert_eq!(e.take(), -1);
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-134
    #[test]
    fn skipped_state_counts_zero() {
        assert_eq!(delta(StepMode::Full, 0, 3), 0);
        assert_eq!(delta(StepMode::Full, 1, 2), 0);
    }
}
