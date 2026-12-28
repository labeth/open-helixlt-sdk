// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! ADC0/ADC1 (10-bit SAR, UM10503 ch. 46), single software-started conversions.
//!
//! CR (Table 1109): SEL 7..0, CLKDIV 15..8 (ADC clock = PCLK / (CLKDIV + 1)), BURST 16,
//! CLKS 19..17 (0 = 11 clocks, 10 bits), PDN 21 (1 = operational), START 26..24 (1 = now).
//! DRn at 0x10 + 4n (Table 1112): V_VREF 15..6, OVERRUN 30, DONE 31.
use crate::reg::{rd_abs, wr_abs};

/// ADCn register access: `base` is ADC0_BASE or ADC1_BASE (UM10503 Table 1108), `off` CR
/// (0x00) or DRn (0x10 + 4n, n < 8), all inside the block.
// TRLC-LINKS: REQ-SDK-010
fn adc_wr(base: usize, off: usize, v: u32) {
    debug_assert!((base == ADC0_BASE || base == ADC1_BASE) && off < 0x30);
    // SAFETY: a documented ADC register (above); CR takes any SEL/CLKDIV/START value.
    unsafe { wr_abs(base + off, v) }
}
// TRLC-LINKS: REQ-SDK-010
fn adc_rd(base: usize, off: usize) -> u32 {
    debug_assert!((base == ADC0_BASE || base == ADC1_BASE) && off < 0x30);
    // SAFETY: as for `adc_wr`; reading DRn has no side effect beyond clearing DONE/OVERRUN.
    unsafe { rd_abs(base + off) }
}

pub const ADC0_BASE: usize = 0x400E_3000;
pub const ADC1_BASE: usize = 0x400E_4000;
pub const CR_PDN: u32 = 1 << 21;
pub const CR_START_NOW: u32 = 1 << 24;
pub const DR_DONE: u32 = 1 << 31;

/// CR value for one conversion on `ch`.
// TRLC-LINKS: REQ-SDK-010
pub const fn cr(ch: u8, clkdiv: u8, start: bool) -> u32 {
    (1 << (ch & 7)) | ((clkdiv as u32) << 8) | CR_PDN | if start { CR_START_NOW } else { 0 }
}

/// Result from a DR value, if DONE.
// TRLC-LINKS: REQ-SDK-010
pub const fn result(dr: u32) -> Option<u16> {
    if dr & DR_DONE != 0 {
        Some(((dr >> 6) & 0x3FF) as u16)
    } else {
        None
    }
}

pub struct Adc {
    base: usize,
    clkdiv: u8,
}

impl Adc {
    /// ADC0 with the board's divider (spec 10 §1: CLKDIV 46, 204 MHz / 47 = 4.34 MHz). The
    /// APB3 ADC0 branch clock must be on.
    // TRLC-LINKS: REQ-SDK-010
    pub fn adc0(clkdiv: u8) -> Self {
        crate::periph::Adc0::mark();
        Self::start(clkdiv)
    }
    /// Own ADC0 ([`Adc::adc0`] with the token).
    // TRLC-LINKS: REQ-SDK-010
    pub fn own(_p: crate::periph::Adc0, clkdiv: u8) -> Self {
        Self::start(clkdiv)
    }
    // TRLC-LINKS: REQ-SDK-010
    fn start(clkdiv: u8) -> Self {
        adc_wr(ADC0_BASE, 0, cr(0, clkdiv, false));
        Self {
            base: ADC0_BASE,
            clkdiv,
        }
    }

    /// Start a conversion on `ch` and wait for DONE (spec 10 §3.1); 0..=1023.
    // TRLC-LINKS: REQ-SDK-010
    pub fn read(&mut self, ch: u8) -> u16 {
        adc_wr(self.base, 0, cr(ch, self.clkdiv, true));
        let dr = 0x10 + 4 * (ch as usize & 7);
        loop {
            if let Some(v) = result(adc_rd(self.base, dr)) {
                return v.min(1023);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn words() {
        assert_eq!(cr(7, 46, true), 0x80 | (46 << 8) | (1 << 21) | (1 << 24));
        assert_eq!(result(0x8000_FFC0), Some(1023));
        assert_eq!(result(0x0000_FFC0), None);
    }
}
