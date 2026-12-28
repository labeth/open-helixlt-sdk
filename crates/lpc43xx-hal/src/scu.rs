// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! Pin multiplexing: the SCU SFS registers (UM10503 §16.4, Tables 187–190).
use crate::pac;
use crate::reg::{rd, wr};

/// SFS bits (UM10503 Table 188; EHD Table 189).
pub mod sfs {
    pub const MODE_MASK: u32 = 0x7;
    pub const EPD: u32 = 1 << 3;
    pub const EPUN: u32 = 1 << 4;
    pub const EHS: u32 = 1 << 5;
    pub const EZI: u32 = 1 << 6;
    pub const ZIF: u32 = 1 << 7;
    pub const EHD_SHIFT: u32 = 8;
}

/// Index into the SFS array for pin `group`_`pin` (groups P0..PF = 0..15).
// TRLC-LINKS: REQ-SDK-010
pub const fn sfs_index(group: u8, pin: u8) -> usize {
    group as usize * 32 + pin as usize
}

/// One SCU pin: group P0..PF (0..15) and pin number (0..31).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub group: u8,
    pub pin: u8,
}

impl Pin {
    // TRLC-LINKS: REQ-SDK-010
    pub const fn new(group: u8, pin: u8) -> Self {
        Self { group, pin }
    }
}

/// Write the full SFS value of one pin.
// TRLC-LINKS: REQ-SDK-010
pub fn configure(scu: &pac::scu::RegisterBlock, p: Pin, value: u32) {
    let (group, pin) = (p.group, p.pin);
    debug_assert!(group < 16 && pin < 32);
    wr(scu.sfs(sfs_index(group, pin)), value);
}

/// Read back the SFS value of one pin.
// TRLC-LINKS: REQ-SDK-010
pub fn read(scu: &pac::scu::RegisterBlock, group: u8, pin: u8) -> u32 {
    rd(scu.sfs(sfs_index(group, pin)))
}
