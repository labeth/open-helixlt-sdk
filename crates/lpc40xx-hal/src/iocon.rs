// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! Pin configuration (UM10562 chapter 7). Each pin has one IOCON register at
//! `0x4002_C000 + 0x80 × port + 4 × pin` (UM10562 Tables 76–81); its layout depends on the pin's
//! IOCON type (D, A, U, I, W; Tables 82–90), so callers pass the full register value.

use crate::gpio::Pin;
use crate::pac;

/// Address offset of the IOCON register of `port`.`pin` (UM10562 §7.4).
// TRLC-LINKS: REQ-SDK-010
pub const fn offset(port: u8, pin: u8) -> usize {
    port as usize * 0x80 + pin as usize * 4
}

/// Function-select field (bits 2..0), common to all pin types.
pub const FUNC_MASK: u32 = 0x7;
/// MODE field values (bits 4..3, types D, A, W): inactive, pull-down, pull-up, repeater.
pub const MODE_NONE: u32 = 0 << 3;
pub const MODE_PULL_DOWN: u32 = 1 << 3;
pub const MODE_PULL_UP: u32 = 2 << 3;
/// Hysteresis (bit 5, types D and W).
pub const HYS: u32 = 1 << 5;
/// Digital mode (bit 7, types A and W; ADMODE = 1).
pub const ADMODE_DIGITAL: u32 = 1 << 7;

/// Write the full IOCON register value of `pin` (its port and pin number).
///
/// Ports 0–5, pins 0–31; the caller is responsible for choosing a value valid for the pin's type.
// TRLC-LINKS: REQ-SDK-010
pub fn set(_iocon: &pac::Iocon, pin: Pin, value: u32) {
    let (port, pin) = (pin.port(), pin.pin());
    assert!(port <= 5 && pin <= 31);
    let reg = (pac::Iocon::PTR as usize + offset(port, pin)) as *mut u32;
    // SAFETY: `reg` is the IOCON register of an existing pin (UM10562 Tables 76–81), owned through
    // `_iocon`; a volatile 32-bit store is the documented access.
    unsafe { core::ptr::write_volatile(reg, value) }
}

/// Read back the IOCON register of `port`.`pin`.
// TRLC-LINKS: REQ-SDK-010
pub fn get(_iocon: &pac::Iocon, port: u8, pin: u8) -> u32 {
    assert!(port <= 5 && pin <= 31);
    let reg = (pac::Iocon::PTR as usize + offset(port, pin)) as *const u32;
    // SAFETY: as in `set`, a volatile 32-bit load of an IOCON register.
    unsafe { core::ptr::read_volatile(reg) }
}

#[cfg(test)]
mod tests {
    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn offsets() {
        // UM10562 Table 76: P0[12] at 0x4002 C030; Table 81: P5[2] at 0x4002 C288.
        assert_eq!(super::offset(0, 12), 0x30);
        assert_eq!(super::offset(5, 2), 0x288);
    }
}
