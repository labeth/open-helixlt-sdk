// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Panel controller pin map (spec 06 §1.2, §5, §6).
//!
//! `Pp.n` is port p pin n. IOCON values are full register values (UM10562 / UM10470 §7.4).
//! Which physical control each switch or encoder index is, is UNVERIFIED (spec 06 §5).

/// A port/pin pair of the panel MCU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub port: u8,
    pub pin: u8,
}

// TRLC-LINKS: REQ-SDK-020
const fn p(port: u8, pin: u8) -> Pin {
    Pin { port, pin }
}

/// UART0 TXD / RXD to the host (spec 06 §1.2): IOCON 0x31 (FUNC 1, pull-up, hysteresis).
pub const UART0_TXD: Pin = p(0, 2);
pub const UART0_RXD: Pin = p(0, 3);
pub const UART0_IOCON: u32 = 0x31;

/// Panel-ready line to the host, driven 1 at start (spec 06 §1.2, §3.2).
pub const PANEL_READY: Pin = p(3, 0);
/// Host-ready line from the host; also the ROM-bootloader entry pin (spec 06 §1.2, §2).
pub const HOST_READY: Pin = p(2, 10);

/// I2C0 SDA / SCL to the touch controller: IOCON 0x01 (spec 06 §1.2).
pub const I2C0_SDA: Pin = p(0, 27);
pub const I2C0_SCL: Pin = p(0, 28);
pub const I2C0_IOCON: u32 = 0x01;
/// Touch controller reset, active low (spec 06 §1.2, §5.2).
pub const TOUCH_RESET_N: Pin = p(3, 23);
/// Touch controller change line (not needed: touch is polled).
pub const TOUCH_CHANGE: Pin = p(0, 29);
/// Touch controller 7-bit I2C address (spec 06 §5.2).
pub const TOUCH_I2C_ADDR: u8 = 0x1C;

/// Switch inputs 0..=19, active low (spec 06 §5.1).
pub const SWITCHES: [Pin; 20] = [
    p(2, 7),
    p(4, 10),
    p(2, 9),
    p(2, 8),
    p(1, 8),
    p(1, 9),
    p(1, 4),
    p(4, 31),
    p(1, 15),
    p(1, 17),
    p(1, 16),
    p(4, 25),
    p(0, 18),
    p(0, 20),
    p(2, 11),
    p(4, 4),
    p(0, 10),
    p(0, 0),
    p(0, 15),
    p(1, 10),
];
/// Switch IOCON: pull-up, hysteresis (spec 06 §1.2).
pub const SWITCH_IOCON: u32 = 0x30;
/// Switch IOCON on type W pins of the LPC407x/8x (P1.16, P1.17): ADMODE = digital (spec 06 §1.2).
pub const SWITCH_IOCON_TYPE_W: u32 = 0xB0;

/// Encoder step mode (spec 06 §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Steps {
    /// 4 counts per cycle.
    Full,
    /// 1 count per cycle.
    Single,
}

/// Encoder pins A, B and step mode, encoders 0..=7 (spec 06 §5.3).
pub const ENCODERS: [(Pin, Pin, Steps); 8] = [
    (p(0, 17), p(4, 8), Steps::Full),
    (p(4, 7), p(0, 19), Steps::Full),
    (p(5, 2), p(0, 21), Steps::Full),
    (p(2, 12), p(4, 5), Steps::Full),
    (p(0, 11), p(2, 13), Steps::Full),
    (p(0, 1), p(4, 3), Steps::Full),
    (p(0, 16), p(4, 9), Steps::Single),
    (p(4, 24), p(1, 14), Steps::Single),
];
/// Encoder IOCON: pull-down, hysteresis (spec 06 §1.2).
pub const ENCODER_IOCON: u32 = 0x28;
/// P1.14 on the LPC407x/8x (type W): 0xA8 (spec 06 §1.2).
pub const ENCODER_IOCON_TYPE_W: u32 = 0xA8;
/// P5.2 (type I, no pull resistors; pull on the board): 0x00 (spec 06 §1.2).
pub const ENCODER_IOCON_TYPE_I: u32 = 0x00;
/// P0.1 (encoder 5 A) uses a pull-up: 0x30 (spec 06 §1.2; whether needed UNVERIFIED).
pub const ENCODER5_A_IOCON: u32 = 0x30;

/// PWM1 outputs 1..=6 on P3.24, P3.25, P3.26, P1.23, P1.24, P1.26; IOCON 0x32 (spec 06 §1.2).
pub const PWM1_OUTPUTS: [Pin; 6] = [p(3, 24), p(3, 25), p(3, 26), p(1, 23), p(1, 24), p(1, 26)];
pub const PWM1_IOCON: u32 = 0x32;
/// Type A pins (P0.12, P0.23) as digital with pull-up: ADMODE (bit 7) | MODE pull-up (bits 4..3).
/// Spec 06 §1.2 gives 0xB0, which also sets bit 5; on type A pins bit 5 is reserved, "only zero
/// should be written" (UM10562 Table 84, UM10470 Table 84), so the BSP writes 0x90.
pub const TYPE_A_DIGITAL_PULL_UP: u32 = 0x90;
/// LED row select bits 0, 1, 2 (spec 06 §1.2, §6) and their IOCON values.
pub const ROW_SELECT: [(Pin, u32); 3] = [
    (p(3, 5), 0x30),
    (p(0, 23), TYPE_A_DIGITAL_PULL_UP),
    (p(3, 6), 0x30),
];
/// LED driver enable: drive 0, wait ≥ 10 µs, drive 1 at start-up (spec 06 §1.2).
pub const LED_ENABLE: Pin = p(0, 12);
pub const LED_ENABLE_IOCON: u32 = TYPE_A_DIGITAL_PULL_UP;

/// IOCON value for an encoder pin, per part family (spec 06 §1.2).
// TRLC-LINKS: REQ-SDK-020
pub fn encoder_iocon(pin: Pin, lpc407x: bool) -> u32 {
    match (pin.port, pin.pin) {
        (5, 2) => ENCODER_IOCON_TYPE_I,
        (0, 1) => ENCODER5_A_IOCON,
        (1, 14) if lpc407x => ENCODER_IOCON_TYPE_W,
        _ => ENCODER_IOCON,
    }
}

/// IOCON value for a switch pin, per part family (spec 06 §1.2).
// TRLC-LINKS: REQ-SDK-020
pub fn switch_iocon(pin: Pin, lpc407x: bool) -> u32 {
    match (pin.port, pin.pin) {
        (1, 16) | (1, 17) if lpc407x => SWITCH_IOCON_TYPE_W,
        _ => SWITCH_IOCON,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-020
    #[test]
    fn no_pin_used_twice() {
        let mut all = Vec::new();
        all.extend(SWITCHES);
        for (a, b, _) in ENCODERS {
            all.push(a);
            all.push(b);
        }
        all.extend(PWM1_OUTPUTS);
        all.extend(ROW_SELECT.iter().map(|r| r.0));
        all.extend([
            UART0_TXD,
            UART0_RXD,
            PANEL_READY,
            HOST_READY,
            I2C0_SDA,
            I2C0_SCL,
            TOUCH_RESET_N,
            TOUCH_CHANGE,
            LED_ENABLE,
        ]);
        for (i, a) in all.iter().enumerate() {
            assert!(!all[i + 1..].contains(a), "{a:?} used twice");
        }
    }
}
