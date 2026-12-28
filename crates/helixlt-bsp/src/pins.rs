// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Host controller pin map (spec 02 §8, spec 03 §2, spec 07 §1, spec 10).
//!
//! Every entry gives the SCU pin (group, number), the full SFS register value
//! (UM10503 Table 188: bits 2..0 MODE, 3 EPD, 4 EPUN, 5 EHS, 6 EZI, 7 ZIF) and, for pins used
//! as GPIO, the GPIO port and bit. Values marked `verified: false` are the spec's
//! "function, EPUN = 0, EZI = 1 for inputs" rule (spec 02 §8.8). No value here was measured on a board.

/// Pin group numbers: P0..P9 are 0..9, PA..PF are 10..15 (UM10503 §16.4).
pub mod group {
    pub const P0: u8 = 0;
    pub const P1: u8 = 1;
    pub const P2: u8 = 2;
    pub const P3: u8 = 3;
    pub const P4: u8 = 4;
    pub const P5: u8 = 5;
    pub const P6: u8 = 6;
    pub const P7: u8 = 7;
    pub const P8: u8 = 8;
    pub const P9: u8 = 9;
    pub const PA: u8 = 10;
    pub const PB: u8 = 11;
    pub const PC: u8 = 12;
    pub const PD: u8 = 13;
    pub const PE: u8 = 14;
    pub const PF: u8 = 15;
}

/// SFS register bits (UM10503 Table 188).
pub mod sfs {
    pub const EPD: u32 = 1 << 3;
    pub const EPUN: u32 = 1 << 4;
    pub const EHS: u32 = 1 << 5;
    pub const EZI: u32 = 1 << 6;
    pub const ZIF: u32 = 1 << 7;
}

/// A GPIO port/bit pair (GPIOn[m]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gpio {
    pub port: u8,
    pub bit: u8,
}

/// Direction a GPIO is used in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    In,
    Out,
    /// Pin is muxed to a peripheral, not used as GPIO.
    Alt,
}

/// One pin assignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinAssign {
    pub name: &'static str,
    pub group: u8,
    pub pin: u8,
    /// Full SFS register value.
    pub scu: u32,
    pub gpio: Option<Gpio>,
    pub dir: Dir,
    /// True: the SCU value agrees with the specification, NOT measured on a board. False: derived by its rule.
    pub verified: bool,
    /// Spec section.
    pub cite: &'static str,
}

impl PinAssign {
    /// Pin `pin` of SCU group `group`, muxed to a peripheral, SCU value 0 as given by the spec,
    /// no citation yet.
    // TRLC-LINKS: REQ-SDK-020
    const fn at(name: &'static str, group: u8, pin: u8) -> Self {
        Self {
            name,
            group,
            pin,
            scu: 0,
            gpio: None,
            dir: Alt,
            verified: true,
            cite: "",
        }
    }
    /// The full SFS register value.
    // TRLC-LINKS: REQ-SDK-020
    const fn scu(self, scu: u32) -> Self {
        Self { scu, ..self }
    }
    /// Used as GPIO `port`[`bit`] in direction `dir`.
    // TRLC-LINKS: REQ-SDK-020
    const fn gpio(self, port: u8, bit: u8, dir: Dir) -> Self {
        Self {
            gpio: Some(Gpio { port, bit }),
            dir,
            ..self
        }
    }
    /// The SCU value is derived by the rule of spec 02 §8.8, not given there.
    // TRLC-LINKS: REQ-SDK-020
    const fn derived(self) -> Self {
        Self {
            verified: false,
            ..self
        }
    }
    /// The spec section.
    // TRLC-LINKS: REQ-SDK-020
    const fn cite(self, cite: &'static str) -> Self {
        Self { cite, ..self }
    }
}
/// Derived SCU value for a GPIO pin of spec 02 §8.8: the function, EPUN = 0, EZI for inputs.
// TRLC-LINKS: REQ-SDK-020
const fn rule(func: u32, dir: Dir) -> u32 {
    match dir {
        In => func | sfs::EZI,
        _ => func,
    }
}

use group::*;
use Dir::*;

// --- DSP links and control (spec 02 §8.1, spec 03 §2) ---
pub const SSP0_SCK: PinAssign = PinAssign::at("SSP0_SCK", P3, 0)
    .scu(0x24)
    .cite("spec 03 §2");
pub const SSP0_MISO: PinAssign = PinAssign::at("SSP0_MISO", P9, 1)
    .scu(0xE7)
    .cite("spec 03 §2");
pub const SSP0_MOSI: PinAssign = PinAssign::at("SSP0_MOSI", P9, 2)
    .scu(0x27)
    .cite("spec 03 §2");
pub const DSP1_CS: PinAssign = PinAssign::at("DSP1_CS", P9, 0)
    .scu(0x00)
    .gpio(4, 12, Out)
    .cite("spec 03 §2");
pub const SSP1_SCK: PinAssign = PinAssign::at("SSP1_SCK", PF, 4)
    .scu(0x20)
    .cite("spec 03 §2");
pub const SSP1_MISO: PinAssign = PinAssign::at("SSP1_MISO", PF, 6)
    .scu(0xE2)
    .cite("spec 03 §2");
pub const SSP1_MOSI: PinAssign = PinAssign::at("SSP1_MOSI", PF, 7)
    .scu(0x22)
    .cite("spec 03 §2");
pub const DSP2_CS: PinAssign = PinAssign::at("DSP2_CS", PF, 5)
    .scu(0x04)
    .gpio(7, 19, Out)
    .cite("spec 03 §2");
pub const DSP1_RESET_N: PinAssign = PinAssign::at("DSP1_RESET_N", PE, 1)
    .scu(0x04)
    .gpio(7, 1, Out)
    .cite("spec 03 §2");
pub const DSP2_RESET_N: PinAssign = PinAssign::at("DSP2_RESET_N", PD, 16)
    .scu(0x04)
    .gpio(6, 30, Out)
    .cite("spec 03 §2");
pub const DSP1_READY_N: PinAssign = PinAssign::at("DSP1_READY_N", PE, 0)
    .scu(0x44)
    .gpio(7, 0, In)
    .cite("spec 03 §2");
pub const DSP2_READY_N: PinAssign = PinAssign::at("DSP2_READY_N", P6, 1)
    .scu(0x40)
    .gpio(3, 0, In)
    .cite("spec 03 §2");

// --- USB audio serial port, I2S0 (spec 02 §8.2) ---
pub const I2S0_RX_SCK: PinAssign = PinAssign::at("I2S0_RX_SCK", P6, 0)
    .scu(0x54)
    .cite("spec 02 §8.2");
pub const I2S0_RX_WS: PinAssign = PinAssign::at("I2S0_RX_WS", P3, 1)
    .scu(0x51)
    .cite("spec 02 §8.2");
pub const I2S0_TX_SDA: PinAssign = PinAssign::at("I2S0_TX_SDA", P3, 2)
    .scu(0x10)
    .cite("spec 02 §8.2");
pub const I2S0_RX_SDA: PinAssign = PinAssign::at("I2S0_RX_SDA", P6, 2)
    .scu(0x53)
    .cite("spec 02 §8.2");

// --- Panel controller (spec 02 §8.3, spec 06 §2.2) ---
pub const U0_TXD: PinAssign = PinAssign::at("U0_TXD", PF, 10)
    .scu(0x01)
    .cite("spec 02 §8.3");
pub const U0_RXD: PinAssign = PinAssign::at("U0_RXD", PF, 11)
    .scu(0xC1)
    .cite("spec 02 §8.3");
pub const PANEL_HOST_READY: PinAssign = PinAssign::at("PANEL_HOST_READY", PE, 15)
    .scu(0x04)
    .gpio(7, 15, Out)
    .cite("spec 02 §8.3");
pub const PANEL_RESET_N: PinAssign = PinAssign::at("PANEL_RESET_N", PF, 1)
    .scu(0x04)
    .gpio(7, 16, Out)
    .cite("spec 02 §8.3");
pub const PANEL_READY: PinAssign = PinAssign::at("PANEL_READY", PD, 10)
    .scu(0x44)
    .gpio(6, 24, In)
    .cite("spec 02 §8.3");

// --- MIDI (spec 02 §8.4, spec 10 §2.1) ---
pub const U1_TXD: PinAssign = PinAssign::at("U1_TXD", P3, 4)
    .scu(0x04)
    .cite("spec 10 §2.1");
pub const U1_RXD: PinAssign = PinAssign::at("U1_RXD", P3, 5)
    .scu(0xC4)
    .cite("spec 10 §2.1");
/// At the MIDI port, purpose UNVERIFIED. An input: spec 10 §4 leaves a pin of unknown role so. If MIDI
/// does not work on a unit, this pin is the first suspect.
pub const MIDI_GPIO: PinAssign = PinAssign::at("MIDI_GPIO", PE, 14)
    .scu(rule(4, In))
    .gpio(7, 14, In)
    .derived()
    .cite("spec 02 §8.8, spec 10 §4");

// --- Display power (spec 07 §1.4) ---
pub const LCD_POWER_OFF: PinAssign = PinAssign::at("LCD_POWER_OFF", P6, 7)
    .scu(0x04)
    .gpio(5, 15, Out)
    .cite("spec 02 §8.5");

// --- Host-read switches (spec 02 §8.6, §8.8; spec 10 §3.4) ---
pub const SW_SEL0: PinAssign = PinAssign::at("SW_SEL0", PF, 9)
    .scu(rule(4, Out))
    .gpio(7, 23, Out)
    .derived()
    .cite("spec 02 §8.8");
pub const SW_SEL1: PinAssign = PinAssign::at("SW_SEL1", P4, 0)
    .scu(rule(0, Out))
    .gpio(2, 0, Out)
    .derived()
    .cite("spec 02 §8.8");
pub const SW_SEL2: PinAssign = PinAssign::at("SW_SEL2", PF, 8)
    .scu(rule(4, Out))
    .gpio(7, 22, Out)
    .derived()
    .cite("spec 02 §8.8");
pub const SW_SENSE_A: PinAssign = PinAssign::at("SW_SENSE_A", P8, 0)
    .scu(rule(0, In))
    .gpio(4, 0, In)
    .derived()
    .cite("spec 02 §8.8");
pub const SW_SENSE_B: PinAssign = PinAssign::at("SW_SENSE_B", PC, 1)
    .scu(rule(4, In))
    .gpio(6, 0, In)
    .derived()
    .cite("spec 02 §8.8");
pub const SW_TOE: PinAssign = PinAssign::at("SW_TOE", PC, 3)
    .scu(rule(4, In))
    .gpio(6, 2, In)
    .derived()
    .cite("spec 02 §8.8");

// --- General outputs (spec 02 §8.7, spec 10 §4) ---
pub const EXT_AMP_TIP: PinAssign = PinAssign::at("EXT_AMP_TIP", PA, 3)
    .scu(rule(0, Out))
    .gpio(4, 10, Out)
    .derived()
    .cite("spec 10 §4");
pub const EXT_AMP_RING: PinAssign = PinAssign::at("EXT_AMP_RING", P8, 1)
    .scu(rule(0, Out))
    .gpio(4, 1, Out)
    .derived()
    .cite("spec 10 §4");
/// High in normal operation, purpose UNVERIFIED (spec 02 §8.7): nothing here may drive it low.
pub const BOOT_HIGH_OUT: PinAssign = PinAssign::at("OUT7", P1, 4)
    .scu(rule(0, Out))
    .gpio(0, 11, Out)
    .derived()
    .cite("spec 10 §4");

/// Every SCU-configured pin of the board that the BSP sets up.
pub const HOST_PINS: &[PinAssign] = &[
    SSP0_SCK,
    SSP0_MISO,
    SSP0_MOSI,
    DSP1_CS,
    SSP1_SCK,
    SSP1_MISO,
    SSP1_MOSI,
    DSP2_CS,
    DSP1_RESET_N,
    DSP2_RESET_N,
    DSP1_READY_N,
    DSP2_READY_N,
    I2S0_RX_SCK,
    I2S0_RX_WS,
    I2S0_TX_SDA,
    I2S0_RX_SDA,
    U0_TXD,
    U0_RXD,
    PANEL_HOST_READY,
    PANEL_RESET_N,
    PANEL_READY,
    U1_TXD,
    U1_RXD,
    MIDI_GPIO,
    LCD_POWER_OFF,
    SW_SEL0,
    SW_SEL1,
    SW_SEL2,
    SW_SENSE_A,
    SW_SENSE_B,
    SW_TOE,
    EXT_AMP_TIP,
    EXT_AMP_RING,
    BOOT_HIGH_OUT,
];

/// Level of a board output from the start (REQ-SDK-021): chosen by us, not checked on a unit.
/// `None`: an input, a peripheral pin, or a pin without a level in the table below, which stays an
/// input.
// TRLC-LINKS: REQ-SDK-021
// TRLC-LINKS: REQ-SDK-020
pub fn start_level(p: &PinAssign) -> Option<bool> {
    if p.dir != Out {
        return None;
    }
    let listed = START_LEVELS.iter().find(|&&(n, _)| n == p.name);
    listed.map(|&(_, level)| level)
}

const START_LEVELS: &[(&str, bool)] = &[
    (DSP1_RESET_N.name, false), // reset held (spec 03 §2)
    (DSP2_RESET_N.name, false),
    (DSP1_CS.name, true), // deselected (spec 03 §2)
    (DSP2_CS.name, true),
    (PANEL_RESET_N.name, false),   // panel held in reset (spec 02 §8.3)
    (PANEL_HOST_READY.name, true), // high after reset (spec 06 §3.2)
    (LCD_POWER_OFF.name, true),    // display off (spec 07 §1.4, polarity UNVERIFIED)
    (EXT_AMP_TIP.name, false),     // contacts open (spec 10 §4, UNVERIFIED)
    (EXT_AMP_RING.name, false),
    (SW_SEL0.name, false), // select value 0, any value is a valid one (spec 02 §8.6)
    (SW_SEL1.name, false),
    (SW_SEL2.name, false),
    (BOOT_HIGH_OUT.name, true), // spec 02 §8.7; what a low level does is not known
];

/// LCD pins (spec 02 §8.5): (group, first pin, last pin, SFS value).
pub const LCD_PIN_RANGES: &[(u8, u8, u8, u32)] = &[
    (P4, 1, 6, 0x32),
    (P4, 7, 7, 0x30),
    (P4, 8, 10, 0x32),
    (P7, 0, 7, 0x33),
    (P8, 3, 7, 0x33),
    (PB, 0, 6, 0x32),
];

/// High-drive pins whose SFS has EHD (bits 9..8) in place of EHS (spec 02 §8, UM10503 Table 189).
// TRLC-LINKS: REQ-SDK-020
pub fn is_high_drive(group: u8, pin: u8) -> bool {
    matches!(
        (group, pin),
        (P1, 17) | (P2, 3..=5) | (P8, 0..=2) | (PA, 1..=3)
    )
}

/// The SFS register offset of a pin in the SCU block (UM10503 §16.4.1: 0x80 per group, 4 per pin).
// TRLC-LINKS: REQ-SDK-020
pub const fn sfs_offset(group: u8, pin: u8) -> u32 {
    (group as u32) * 0x80 + (pin as u32) * 4
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two pins neither share a pin nor a GPIO bit.
    fn check_distinct(a: &PinAssign, b: &PinAssign) {
        assert!(
            !(a.group == b.group && a.pin == b.pin),
            "{} and {}",
            a.name,
            b.name
        );
        if let (Some(x), Some(y)) = (a.gpio, b.gpio) {
            assert_ne!(x, y, "{} and {}", a.name, b.name);
        }
    }

    /// A pin is outside the LCD pin ranges.
    fn check_not_lcd(a: &PinAssign) {
        for &(g, lo, hi, _) in LCD_PIN_RANGES {
            assert!(
                !(a.group == g && (lo..=hi).contains(&a.pin)),
                "{} overlaps LCD",
                a.name
            );
        }
    }

    // TRLC-LINKS: REQ-SDK-020
    #[test]
    fn no_pin_assigned_twice() {
        for (i, a) in HOST_PINS.iter().enumerate() {
            for b in &HOST_PINS[i + 1..] {
                check_distinct(a, b);
            }
            check_not_lcd(a);
        }
    }

    // TRLC-LINKS: REQ-SDK-021
    #[test]
    fn start_levels() {
        for (p, want) in [
            (&DSP1_RESET_N, Some(false)),
            (&DSP2_RESET_N, Some(false)),
            (&DSP1_CS, Some(true)),
            (&DSP2_CS, Some(true)),
            (&PANEL_RESET_N, Some(false)),
            (&LCD_POWER_OFF, Some(true)),
            (&EXT_AMP_TIP, Some(false)),
            (&EXT_AMP_RING, Some(false)),
            (&BOOT_HIGH_OUT, Some(true)),
            (&DSP1_READY_N, None),
            (&MIDI_GPIO, None),
        ] {
            assert_eq!(start_level(p), want, "{}", p.name);
        }
        // Every output states its level; one that does not would stay an input.
        for p in HOST_PINS {
            assert_eq!(start_level(p).is_some(), p.dir == Out, "{}", p.name);
        }
        let unlisted = PinAssign::at("X", P1, 1).gpio(0, 8, Out);
        assert_eq!(start_level(&unlisted), None);
    }

    // TRLC-LINKS: REQ-SDK-020, REQ-SDK-226
    #[test]
    fn inputs_have_input_buffer() {
        for p in HOST_PINS {
            if p.dir == In {
                assert_ne!(p.scu & sfs::EZI, 0, "{}", p.name);
            }
        }
        // Peripheral inputs (MISO, RXD, I2S RX) too.
        for p in [
            SSP0_MISO,
            SSP1_MISO,
            U0_RXD,
            U1_RXD,
            I2S0_RX_SCK,
            I2S0_RX_WS,
            I2S0_RX_SDA,
        ] {
            assert_ne!(p.scu & sfs::EZI, 0, "{}", p.name);
        }
    }

    // TRLC-LINKS: REQ-SDK-020
    #[test]
    fn sfs_offsets() {
        // UM10503 Table 187: SFSP3_0 at 0x180, SFSPF_11 at 0x7AC.
        assert_eq!(sfs_offset(P3, 0), 0x180);
        assert_eq!(sfs_offset(PF, 11), 0x7AC);
    }
}
