// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! System clocks: the 12 MHz IRC through PLL0 to 96 MHz (spec 06 §1.1; UM10562 §3.3, §3.10).

use crate::pac;

/// IRC frequency (UM10562 §3.4.1).
pub const IRC_HZ: u32 = 12_000_000;

/// Frozen clock frequencies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clocks {
    pub cclk: u32,
    pub pclk: u32,
}

/// Peripheral power bits in PCONP (UM10562 Table 16).
pub mod pconp {
    pub const UART0: u32 = 1 << 3;
    pub const PWM1: u32 = 1 << 6;
    pub const I2C0: u32 = 1 << 7;
    pub const GPIO: u32 = 1 << 15;
}

/// PLL0 configuration: MSEL = M − 1 (bits 4..0), PSEL (bits 6..5) (UM10562 Table 11).
// TRLC-LINKS: REQ-SDK-130
pub const fn pll0cfg(m: u32, psel: u32) -> u32 {
    (m - 1) | (psel << 5)
}

/// PLL0 output for a configuration word: F_in × M (UM10562 §3.10.4).
// TRLC-LINKS: REQ-SDK-130
pub const fn pll0_out(f_in: u32, cfg: u32) -> u32 {
    f_in * ((cfg & 0x1F) + 1)
}

/// The current-controlled oscillator frequency, F_out × 2 × P, which must be 156–320 MHz
/// (UM10562 §3.10.4).
// TRLC-LINKS: REQ-SDK-130
pub const fn pll0_fcco(f_in: u32, cfg: u32) -> u32 {
    pll0_out(f_in, cfg) * 2 * (1 << ((cfg >> 5) & 3))
}

/// Value for PLL0CFG of spec 06 §1.1: M = 8, P = 1.
pub const PLL0CFG_96MHZ: u32 = 0x07;

/// Bring up CCLK = PCLK = 96 MHz from the IRC, in the order of spec 06 §1.1, and power the
/// peripherals in `pconp_bits` (OR-ed into PCONP).
///
/// Leaves FLASHCFG and PBOOST at their reset values (FLASHTIM 3 is valid to 120 MHz with boost on,
/// UM10562 Tables 18 and 49).
#[expect(
    clippy::multiple_unsafe_ops_per_block,
    reason = "svd2rust `bits` writes, one claim per sequence: each value is cited above"
)]
// ENGMODEL-LINKS: SM-SDK-HAL-PCLK, STATE-SDK-HAL-PCLK-IRC, STATE-SDK-HAL-PCLK-PLL0-STARTING, STATE-SDK-HAL-PCLK-LOCKED
// ENGMODEL-LINKS: STATE-SDK-HAL-PCLK-AT-96, TR-SDK-HAL-PCLK-CONFIGURE, TR-SDK-HAL-PCLK-LOCK, TR-SDK-HAL-PCLK-SWITCH
// ENGMODEL-LINKS: EVT-SDK-HAL-PCLK-START, EVT-SDK-HAL-PCLK-LOCK, EVT-SDK-HAL-PCLK-SWITCH
// TRLC-LINKS: REQ-SDK-130
pub fn init_96mhz(syscon: &pac::Syscon, pconp_bits: u32) -> Clocks {
    // SAFETY: (all writes in this function) the values are the ones spec 06 §1.1 gives, each
    // legal for its register per UM10562 §3.3.
    unsafe {
        // 1. SCS = 0x05 (EMC shift control, burst control); CLKSRCSEL = IRC.
        syscon.scs().write(|w| w.bits(0x05));
        syscon.clksrcsel().write(|w| w.bits(0));
        // 2. PLL0 M = 8, P = 1, enable, feed.
        syscon.pllcfg(0).write(|w| w.bits(PLL0CFG_96MHZ));
        syscon.pllcon(0).write(|w| w.bits(1));
        syscon.pllfeed(0).write(|w| w.bits(0xAA));
        syscon.pllfeed(0).write(|w| w.bits(0x55));
        // 3. CPU and peripheral dividers 1, EMC divider 1; CCLK still from sysclk (IRC).
        syscon.cclksel().write(|w| w.bits(1));
        syscon.pclksel().write(|w| w.bits(1));
        syscon.emcclksel().write(|w| w.bits(0));
    }
    // 4. Wait for lock (PLL0STAT bit 10, PLOCK), then switch CCLK and USB to PLL0.
    while syscon.pllstat(0).read().bits() & (1 << 10) == 0 {}
    // SAFETY: as above (CCLKSEL/USBCLKSEL bit 8 selects PLL0, PCONP takes power bits).
    unsafe {
        syscon.cclksel().modify(|r, w| w.bits(r.bits() | 0x100));
        syscon.usbclksel().modify(|r, w| w.bits(r.bits() | 0x100));
        syscon.pconp().modify(|r, w| w.bits(r.bits() | pconp_bits));
    }
    Clocks {
        cclk: 96_000_000,
        pclk: 96_000_000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-130
    #[test]
    fn spec_pll_values() {
        assert_eq!(pll0cfg(8, 0), PLL0CFG_96MHZ);
        assert_eq!(pll0_out(IRC_HZ, PLL0CFG_96MHZ), 96_000_000);
        let fcco = pll0_fcco(IRC_HZ, PLL0CFG_96MHZ);
        assert!((156_000_000..=320_000_000).contains(&fcco), "{fcco}");
    }
}
