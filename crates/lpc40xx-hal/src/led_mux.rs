// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! Twelve RGB LEDs multiplexed in six slots (spec 06 §6) and their modes (spec 06 §4.3), pure
//! logic. [`LedEngine::step`] runs once per blink step (about 0.9 ms, spec 06 §4.3);
//! [`LedEngine::slot_duty`] gives the PWM1 match values for a slot.

/// LED count and slot count (spec 06 §6).
pub const LEDS: usize = 12;
pub const SLOTS: usize = 6;

/// LED modes (spec 06 §4.3).
pub mod mode {
    pub const OFF: u8 = 1;
    pub const ON: u8 = 2;
    pub const BLINK_SYNC: u8 = 6;
    pub const BLINK_FREE: u8 = 10;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Led {
    mode: u8,
    colour: [u8; 3],
    period: u32,
    lit: bool,
    left: u32,
}

const DARK: Led = Led {
    mode: mode::OFF,
    colour: [0; 3],
    period: 0,
    lit: false,
    left: 0,
};

/// Phase length in steps: max(⌊P/2⌋, 1) + 1 (spec 06 §4.3).
// TRLC-LINKS: REQ-SDK-135
pub const fn phase_steps(period: u32) -> u32 {
    let h = period / 2;
    (if h > 1 { h } else { 1 }) + 1
}

/// One LED command's mode, blink period in steps and colour bytes (spec 06 §4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LedCommand {
    pub mode: u8,
    pub period: u32,
    pub colour: [u8; 3],
}

impl LedCommand {
    // TRLC-LINKS: REQ-SDK-135
    pub const fn new(mode: u8, period: u32, colour: [u8; 3]) -> Self {
        Self {
            mode,
            period,
            colour,
        }
    }
}

impl Led {
    /// Advance a blinking LED by one step; other modes are unchanged.
    // ENGMODEL-LINKS: TR-SDK-HAL-LED-TICK-LIT, TR-SDK-HAL-LED-TICK-DARK
    // TRLC-LINKS: REQ-SDK-135
    fn step(&mut self) {
        if self.mode == mode::BLINK_SYNC || self.mode == mode::BLINK_FREE {
            self.left = self.left.saturating_sub(1);
            if self.left == 0 {
                self.lit = !self.lit;
                self.left = phase_steps(self.period);
            }
        }
    }
}

/// LED state for all twelve LEDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedEngine {
    leds: [Led; LEDS],
}

impl Default for LedEngine {
    // TRLC-LINKS: REQ-SDK-135
    fn default() -> Self {
        Self::new()
    }
}

impl LedEngine {
    // ENGMODEL-LINKS: SM-SDK-HAL-LED, STATE-SDK-HAL-LED-OFF
    // TRLC-LINKS: REQ-SDK-135
    pub const fn new() -> Self {
        Self { leds: [DARK; LEDS] }
    }

    /// Apply an LED command (spec 06 §4.3). Returns false (and changes nothing) for an index
    /// above 11 or an unknown mode.
    // ENGMODEL-LINKS: STATE-SDK-HAL-LED-ON, STATE-SDK-HAL-LED-LIT, STATE-SDK-HAL-LED-DARK, TR-SDK-HAL-LED-OFF-OFF
    // ENGMODEL-LINKS: TR-SDK-HAL-LED-OFF-ON, TR-SDK-HAL-LED-OFF-LIT, TR-SDK-HAL-LED-OFF-DARK, TR-SDK-HAL-LED-ON-OFF
    // ENGMODEL-LINKS: TR-SDK-HAL-LED-ON-ON, TR-SDK-HAL-LED-ON-LIT, TR-SDK-HAL-LED-ON-DARK, TR-SDK-HAL-LED-BLINK-OFF
    // ENGMODEL-LINKS: TR-SDK-HAL-LED-BLINK-ON, TR-SDK-HAL-LED-BLINK-LIT, TR-SDK-HAL-LED-BLINK-DARK, EVT-SDK-HAL-LED-OFF
    // ENGMODEL-LINKS: EVT-SDK-HAL-LED-ON, EVT-SDK-HAL-LED-BLINK, IF-SDK-HAL-PANEL-UI, DO-SDK-HAL-LED-COMMAND
    // ENGMODEL-LINKS: FLOW-SDK-HAL-PANEL-INPUT-AND-LEDS
    // TRLC-LINKS: REQ-SDK-135
    pub fn command(&mut self, index: u8, cmd: LedCommand) -> bool {
        let i = index as usize;
        if i >= LEDS {
            return false;
        }
        let blinking = Led {
            mode: cmd.mode,
            colour: cmd.colour,
            period: cmd.period,
            lit: true,
            left: phase_steps(cmd.period),
        };
        match cmd.mode {
            mode::OFF => {
                // Colour bytes ignored, stored colour kept.
                self.leds[i].mode = mode::OFF;
                self.leds[i].lit = false;
            }
            mode::ON => {
                self.leds[i] = Led {
                    period: 0,
                    left: 0,
                    ..blinking
                };
            }
            mode::BLINK_SYNC => {
                self.leds[i] = blinking;
                // Restart the phase of every LED in mode 6.
                for l in self.leds.iter_mut().filter(|l| l.mode == mode::BLINK_SYNC) {
                    l.lit = true;
                    l.left = phase_steps(l.period);
                }
            }
            mode::BLINK_FREE => self.leds[i] = blinking,
            _ => return false,
        }
        true
    }

    /// Advance every blinking LED by one step.
    // ENGMODEL-LINKS: TR-SDK-HAL-LED-TOGGLE-LIT, TR-SDK-HAL-LED-TOGGLE-DARK, EVT-SDK-HAL-LED-STEP
    // TRLC-LINKS: REQ-SDK-135
    pub fn step(&mut self) {
        for l in self.leds.iter_mut() {
            l.step();
        }
    }

    /// The colour an LED shows now; dark is all zero (spec 06 §6).
    // TRLC-LINKS: REQ-SDK-135, REQ-SDK-136
    pub fn shown(&self, i: usize) -> [u8; 3] {
        let l = &self.leds[i];
        if l.lit {
            l.colour
        } else {
            [0; 3]
        }
    }

    /// PWM1 match values for slot `s` (spec 06 §6): outputs 1–3 = LED s c2, c1, c0; outputs 4–6 =
    /// LED s + 6 c2, c1, c0; each colour byte / 2.
    // ENGMODEL-LINKS: DO-SDK-HAL-LED-COMMAND
    // TRLC-LINKS: REQ-SDK-136
    pub fn slot_duty(&self, s: usize) -> [u8; 6] {
        let a = self.shown(s);
        let b = self.shown(s + SLOTS);
        [a[2] / 2, a[1] / 2, a[0] / 2, b[2] / 2, b[1] / 2, b[0] / 2]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-135
    #[test]
    fn phases() {
        assert_eq!(phase_steps(0), 2);
        assert_eq!(phase_steps(3), 2);
        assert_eq!(phase_steps(500), 251);
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-135, REQ-SDK-136
    #[test]
    fn modes_and_slots() {
        let mut e = LedEngine::new();
        assert!(e.command(7, LedCommand::new(mode::ON, 0, [0x10, 0x20, 0xFF])));
        assert_eq!(e.slot_duty(1), [0, 0, 0, 0x7F, 0x10, 0x08]);
        assert!(e.command(7, LedCommand::new(mode::OFF, 0, [1, 2, 3])));
        assert_eq!(e.slot_duty(1), [0; 6]);
        // Off keeps the colour; it is not shown.
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-135
    #[test]
    fn bad_index_or_mode_rejected() {
        let mut e = LedEngine::new();
        assert!(!e.command(12, LedCommand::new(mode::ON, 0, [1, 1, 1])));
        assert!(!e.command(0, LedCommand::new(3, 0, [1, 1, 1])));
        assert_eq!(e, LedEngine::new());
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-135
    #[test]
    fn blink_and_sync() {
        let mut e = LedEngine::new();
        e.command(0, LedCommand::new(mode::BLINK_SYNC, 4, [2, 2, 2])); // phase 3 steps
        e.step();
        e.step();
        e.command(1, LedCommand::new(mode::BLINK_SYNC, 4, [2, 2, 2])); // restarts LED 0 too
        for _ in 0..2 {
            e.step();
            assert_eq!(e.shown(0), [2, 2, 2]);
            assert_eq!(e.shown(1), [2, 2, 2]);
        }
        e.step();
        assert_eq!(e.shown(0), [0; 3]);
        assert_eq!(e.shown(1), [0; 3]);
        // Free running LED is not restarted by a mode-6 command.
        e.command(2, LedCommand::new(mode::BLINK_FREE, 4, [1, 1, 1]));
        e.step();
        e.step();
        e.step();
        assert_eq!(e.shown(2), [0; 3]);
        e.command(3, LedCommand::new(mode::BLINK_SYNC, 4, [1, 1, 1]));
        assert_eq!(e.shown(2), [0; 3]);
    }
}
