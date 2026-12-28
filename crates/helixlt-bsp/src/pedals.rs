// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Expression pedals (spec 10 §3): ADC0 inputs, scaling with calibration, dead band, polarity
//! and taper (§3.2), and the calibration sweep (§3.3). Pure logic; `host::pedals` reads the ADC.

/// The three pedal inputs and their ADC0 channels (spec 10 §3.1). Which is the built-in
/// treadle and which are the EXP jacks is UNVERIFIED (channel 7 most likely the treadle).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// Expression input "pot", ADC0 channel 7.
    Pot,
    /// Expression input 0, ADC0 channel 2 (dead band 0.3 at the top, wired inverted).
    Exp0,
    /// Expression input 1, ADC0 channel 5.
    Exp1,
}

impl Input {
    pub const ALL: [Input; 3] = [Input::Pot, Input::Exp0, Input::Exp1];

    // TRLC-LINKS: REQ-SDK-020, REQ-SDK-209
    pub const fn adc_channel(self) -> u8 {
        match self {
            Input::Pot => 7,
            Input::Exp0 => 2,
            Input::Exp1 => 5,
        }
    }

    /// Top dead band `d` of spec 10 §3.2 step 2.
    // TRLC-LINKS: REQ-SDK-209
    pub const fn top_dead_band(self) -> f32 {
        match self {
            Input::Exp0 => 0.3,
            _ => 0.05,
        }
    }
}

/// Full-scale raw value (10-bit ADC, clamped, spec 10 §3.1).
pub const RAW_MAX: u16 = 1023;

/// Per-pedal calibration (spec 10 §3.2; stored in the global settings, spec 11).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Calibration {
    pub lo: u16,
    pub hi: u16,
    pub polarity: bool,
    pub taper: bool,
}

impl Default for Calibration {
    /// Uncalibrated: 0 and 1023, no flags.
    // TRLC-LINKS: REQ-SDK-209
    fn default() -> Self {
        Self {
            lo: 0,
            hi: RAW_MAX,
            polarity: false,
            taper: false,
        }
    }
}

/// Pedal position 0.0–1.0 from a raw value (spec 10 §3.2). `None`: no calibration data, so
/// `p = r / 1023`. The dead-band arithmetic is UNVERIFIED in the spec; implemented as written.
// TRLC-LINKS: REQ-SDK-209
pub fn position(input: Input, raw: u16, cal: Option<&Calibration>) -> f32 {
    let r = raw.min(RAW_MAX) as f32;
    let Some(c) = cal else {
        return r / RAW_MAX as f32;
    };
    let lo = c.lo as f32 * 1.1;
    let hi = c.hi as f32 * (1.0 - input.top_dead_band());
    let mut p = if hi > lo {
        ((r - lo) / (hi - lo)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if c.polarity {
        p = 1.0 - p;
    }
    if input == Input::Exp0 {
        p = 1.0 - p;
    }
    if c.taper {
        p *= p;
    }
    p
}

/// MIDI CC value 0–127 for a position (spec 10 §2: CC 1–3 carry EXP 1–3; rounding UNVERIFIED).
// TRLC-LINKS: REQ-SDK-209
pub fn cc_value(p: f32) -> u8 {
    let v = p.clamp(0.0, 1.0) * 127.0 + 0.5;
    (v as u32).min(127) as u8
}

/// Calibration sweep (spec 10 §3.2): running average; its smallest and largest values become `lo`
/// and `hi`. The specification says "a few samples"; the origin of the 4 used here is not recorded.
#[derive(Clone, Copy, Debug, Default)]
pub struct Calibrator {
    window: [u16; 4],
    n: usize,
    pub lo: Option<u16>,
    pub hi: Option<u16>,
}

impl Calibrator {
    // TRLC-LINKS: REQ-SDK-210
    pub const fn new() -> Self {
        Self {
            window: [0; 4],
            n: 0,
            lo: None,
            hi: None,
        }
    }

    /// Add a sample; returns the running average once 4 samples are in.
    // TRLC-LINKS: REQ-SDK-210
    pub fn sample(&mut self, raw: u16) -> Option<u16> {
        self.window[self.n % 4] = raw.min(RAW_MAX);
        self.n += 1;
        if self.n < 4 {
            return None;
        }
        let avg = (self.window.iter().map(|&v| v as u32).sum::<u32>() / 4) as u16;
        self.lo = Some(self.lo.map_or(avg, |l| l.min(avg)));
        self.hi = Some(self.hi.map_or(avg, |h| h.max(avg)));
        Some(avg)
    }

    /// The result, keeping the given flags.
    // TRLC-LINKS: REQ-SDK-210
    pub fn result(&self, polarity: bool, taper: bool) -> Option<Calibration> {
        Some(Calibration {
            lo: self.lo?,
            hi: self.hi?,
            polarity,
            taper,
        })
    }
}

/// Pedals 1–3 of the settings and the CC map (EXP 1–3) to inputs. UNVERIFIED (spec 10 §3.1,
/// spec 11 §3): channel 7 most likely the built-in treadle (pedal 1).
pub const PEDAL_INPUTS: [Input; 3] = [Input::Pot, Input::Exp0, Input::Exp1];

/// Global-settings ids of pedal `n` (1–3): calibration minimum, maximum (spec 11 §3, spec 09 §6
/// ids 57–62) and polarity (ids 68–70). A firmware that rewrites the global-settings file must
/// keep these (spec 11 §3).
// TRLC-LINKS: REQ-SDK-210
pub const fn settings_ids(n: u8) -> Option<(u16, u16, u16)> {
    match n {
        1..=3 => {
            let k = (n - 1) as u16;
            Some((57 + 2 * k, 58 + 2 * k, 68 + k))
        }
        _ => None,
    }
}

/// Calibration of pedals 1–3 from global settings (`get(id)` returns an int setting). Missing
/// or out-of-range values fall back to the defaults 0 / 1023 (spec 11 §3); taper is not a
/// stored setting in the known ids and stays off.
// TRLC-LINKS: REQ-SDK-210
pub fn calibration_from_settings(get: impl Fn(u16) -> Option<i64>) -> [Calibration; 3] {
    let raw = |id: u16, default: u16| {
        get(id)
            .filter(|v| (0..=RAW_MAX as i64).contains(v))
            .map_or(default, |v| v as u16)
    };
    core::array::from_fn(|k| {
        let (lo, hi, pol) = settings_ids(k as u8 + 1).unwrap_or((0, 0, 0));
        Calibration {
            lo: raw(lo, 0),
            hi: raw(hi, RAW_MAX),
            polarity: get(pol).unwrap_or(0) != 0,
            taper: false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-209
    #[test]
    fn scaling_follows_spec_10_3_2() {
        assert_eq!(position(Input::Pot, 0, None), 0.0);
        assert_eq!(position(Input::Pot, 1023, None), 1.0);
        assert_eq!(position(Input::Pot, 2000, None), 1.0, "clamped to 1023");
        let c = Calibration {
            lo: 100,
            hi: 900,
            polarity: false,
            taper: false,
        };
        // lo' = 110, hi' = 855 for the 0.05 inputs.
        assert_eq!(position(Input::Exp1, 110, Some(&c)), 0.0);
        assert_eq!(position(Input::Exp1, 855, Some(&c)), 1.0);
        assert!((position(Input::Exp1, 482, Some(&c)) - 0.4993).abs() < 1e-3);
        check_exp0_inverted(&c);
        let pol = Calibration {
            polarity: true,
            ..c
        };
        assert_eq!(position(Input::Exp1, 110, Some(&pol)), 1.0);
        let tap = Calibration { taper: true, ..c };
        let p = position(Input::Exp1, 482, Some(&c));
        assert!((position(Input::Exp1, 482, Some(&tap)) - p * p).abs() < 1e-6);
        check_cc_values();
        assert_eq!(
            [Input::Pot, Input::Exp0, Input::Exp1].map(Input::adc_channel),
            [7, 2, 5]
        );
    }

    /// Expression input 0: hi' = 630 and inverted.
    fn check_exp0_inverted(c: &Calibration) {
        assert_eq!(position(Input::Exp0, 630, Some(c)), 0.0);
        assert_eq!(position(Input::Exp0, 110, Some(c)), 1.0);
    }

    /// Positions 0, 1 and ½ as MIDI CC values (rounded).
    fn check_cc_values() {
        assert_eq!(cc_value(0.0), 0);
        assert_eq!(cc_value(1.0), 127);
        assert_eq!(cc_value(0.5), 64);
    }

    // TRLC-LINKS: REQ-SDK-210
    #[test]
    fn calibration_sweep_uses_4_sample_average() {
        let mut c = Calibrator::new();
        for v in [500, 500, 500] {
            assert_eq!(c.sample(v), None);
        }
        assert_eq!(c.sample(500), Some(500));
        // A single spike is averaged out.
        assert_eq!(c.sample(900), Some(600));
        for _ in 0..4 {
            c.sample(40);
        }
        for _ in 0..4 {
            c.sample(1000);
        }
        let r = c.result(false, true).unwrap();
        assert_eq!((r.lo, r.hi, r.taper), (40, 1000, true));
    }

    // TRLC-LINKS: REQ-SDK-210
    #[test]
    fn settings_ids_follow_spec_11() {
        assert_eq!(settings_ids(1), Some((57, 58, 68)));
        assert_eq!(settings_ids(3), Some((61, 62, 70)));
        assert_eq!(settings_ids(0), None);
        let c = calibration_from_settings(|id| match id {
            57 => Some(30),
            58 => Some(990),
            59 => Some(-5), // out of range: default
            68 => Some(1),
            _ => None,
        });
        assert_eq!((c[0].lo, c[0].hi, c[0].polarity), (30, 990, true));
        assert_eq!((c[1].lo, c[1].hi, c[1].polarity), (0, 1023, false));
        assert_eq!(c[2], Calibration::default());
    }
}
