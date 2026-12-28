// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! LCD controller (UM10503 ch. 28, PL111-compatible): timing set-up, power sequence, frame
//! buffer swap on the next-base-update interrupt flag.
use crate::pac;
use crate::reg::{rd, rmw, wr};

/// CTRL bits (UM10503 ch. 28, LCD_CTRL): LcdEn 0, BPP 3..1, BW 4, TFT 5, MONO8 6, DUAL 7,
/// BGR 8, BEBO 9, BEPO 10, LcdPwr 11, LcdVComp 13..12, WATERMARK 16.
pub const CTRL_LCDEN: u32 = 1 << 0;
pub const CTRL_LCDPWR: u32 = 1 << 11;
/// Interrupt bits (INTMSK/INTRAW/INTCLR): FUF 1, LNBU 2, VCOMP 3, BER 4.
pub const INT_LNBU: u32 = 1 << 2;

/// Panel timing registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub timh: u32,
    pub timv: u32,
    pub pol: u32,
    pub le: u32,
    /// CTRL format bits without LcdEn/LcdPwr.
    pub ctrl: u32,
}

/// Horizontal timing: pixels per line, sync pulse width, front and back porch (in pixels).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HTiming {
    pub ppl: u32,
    pub hsw: u32,
    pub hfp: u32,
    pub hbp: u32,
}

/// TIMH from pixels per line and porches (UM10503 ch. 28, LCD_TIMH: PPL 7..2 = PPL/16 − 1,
/// HSW 15..8 = HSW − 1, HFP 23..16 = HFP − 1, HBP 31..24 = HBP − 1).
// TRLC-LINKS: REQ-SDK-010, REQ-SDK-120
pub const fn timh(h: HTiming) -> u32 {
    ((h.ppl / 16 - 1) << 2) | ((h.hsw - 1) << 8) | ((h.hfp - 1) << 16) | ((h.hbp - 1) << 24)
}

/// What [`Lcd::init`] programs: panel timing, frame buffer address (8-byte aligned) and
/// interrupt mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    pub timing: Timing,
    pub fb: u32,
    pub intmsk: u32,
}

pub struct Lcd {
    rb: &'static pac::lcd::RegisterBlock,
}

impl Lcd {
    /// Own the controller.
    // TRLC-LINKS: REQ-SDK-010
    pub fn own(_p: crate::periph::Lcd) -> Self {
        Self::unchecked()
    }
    /// [`Lcd::own`] without the token (marks it taken).
    // TRLC-LINKS: REQ-SDK-010
    pub fn new() -> Self {
        crate::periph::Lcd::mark();
        Self::unchecked()
    }
    // TRLC-LINKS: REQ-SDK-010
    fn unchecked() -> Self {
        Self {
            // SAFETY: the PAC's fixed MMIO address of the block (UM10503 memory map, checked by lpc43xx-pac tests/layout.rs); shared references to its registers are sound, every access is volatile. Exclusive use of the peripheral is a convention of the caller (docs/unsafe-audit.md).
            rb: unsafe { &*pac::Lcd::ptr() },
        }
    }

    /// Spec 07 §1.2 start-up: timing, base, clear palettes, CTRL format, LcdEn, wait, LcdPwr.
    /// `wait_ms` is the caller's delay (spec 07: 100 ms between LcdEn and LcdPwr).
    // ENGMODEL-LINKS: SM-SDK-HAL-LCD, STATE-SDK-HAL-LCD-OFF, STATE-SDK-HAL-LCD-ENABLED, STATE-SDK-HAL-LCD-ON
    // ENGMODEL-LINKS: TR-SDK-HAL-LCD-ENABLE, TR-SDK-HAL-LCD-WAIT, TR-SDK-HAL-LCD-POWER, EVT-SDK-HAL-LCD-ENABLE
    // ENGMODEL-LINKS: EVT-SDK-HAL-LCD-WAIT, EVT-SDK-HAL-LCD-POWER
    // TRLC-LINKS: REQ-SDK-120
    pub fn init(&self, s: &Setup, mut wait_ms: impl FnMut(u32)) {
        let (t, fb, intmsk) = (&s.timing, s.fb, s.intmsk);
        assert_eq!(
            fb & 7,
            0,
            "frame buffer must be 8-byte aligned (spec 07 §1.3)"
        );
        wr(self.rb.ctrl(), 0);
        wr(self.rb.timh(), t.timh);
        wr(self.rb.timv(), t.timv);
        wr(self.rb.pol(), t.pol);
        wr(self.rb.le(), t.le);
        wr(self.rb.upbase(), fb);
        for i in 0..128 {
            wr(self.rb.pal(i), 0);
        }
        wr(self.rb.crsr_pal0(), 0);
        wr(self.rb.crsr_pal1(), 0);
        wr(self.rb.crsr_ctrl(), 0);
        wr(self.rb.intclr(), 0x1E);
        wr(self.rb.intmsk(), intmsk);
        wr(self.rb.ctrl(), t.ctrl);
        wr(self.rb.ctrl(), t.ctrl | CTRL_LCDEN);
        wait_ms(100);
        wr(self.rb.ctrl(), t.ctrl | CTRL_LCDEN | CTRL_LCDPWR);
    }

    /// Request a new frame buffer; it takes effect at the next frame start (LNBU raised). LNBU is
    /// cleared after the write: a frame that starts between the two then counts as not yet the new
    /// one, and the next one tells. The other way round it would tell of the old buffer.
    // TRLC-LINKS: REQ-SDK-121
    pub fn set_base(&self, fb: u32) {
        wr(self.rb.upbase(), fb);
        wr(self.rb.intclr(), INT_LNBU);
    }

    /// Has the last [`set_base`](Self::set_base) taken effect?
    // ENGMODEL-LINKS: TR-SDK-HAL-LCD-SWAPPED, EVT-SDK-HAL-LCD-LNBU
    // TRLC-LINKS: REQ-SDK-121
    pub fn base_updated(&self) -> bool {
        rd(self.rb.intraw()) & INT_LNBU != 0
    }

    /// Double buffering (spec 07 §1.3): show `fb` from the next frame on.
    // ENGMODEL-LINKS: TR-SDK-HAL-LCD-SWAP, EVT-SDK-HAL-LCD-SWAP
    // TRLC-LINKS: REQ-SDK-121
    pub fn swap(&self, fb: u32) {
        self.set_base(fb);
    }

    /// The last [`swap`](Self::swap) took effect (LNBU): the old buffer may be drawn into.
    // TRLC-LINKS: REQ-SDK-121
    pub fn swap_done(&self) -> bool {
        self.base_updated()
    }

    // TRLC-LINKS: REQ-SDK-121
    pub fn current_base(&self) -> u32 {
        rd(self.rb.upbase())
    }

    /// Power down: clear LcdPwr, then LcdEn.
    // ENGMODEL-LINKS: TR-SDK-HAL-LCD-OFF, EVT-SDK-HAL-LCD-OFF
    // TRLC-LINKS: REQ-SDK-124
    pub fn off(&self) {
        rmw(self.rb.ctrl(), CTRL_LCDPWR, 0);
        rmw(self.rb.ctrl(), CTRL_LCDEN, 0);
    }
}

impl Default for Lcd {
    // TRLC-LINKS: REQ-SDK-010
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-120
    #[test]
    fn timh_matches_spec07() {
        // spec 07 §1.2: PPL 800, HSW 48, HFP 40, HBP 88 → 0x5727_2FC4.
        let h = HTiming {
            ppl: 800,
            hsw: 48,
            hfp: 40,
            hbp: 88,
        };
        assert_eq!(timh(h), 0x5727_2FC4);
    }
}
