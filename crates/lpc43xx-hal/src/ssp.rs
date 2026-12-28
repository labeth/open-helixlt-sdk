// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! SSP0/1 in SPI master mode (UM10503 ch. 41).
//!
//! CR0: DSS 3..0 (bits − 1), FRF 5..4 (0 = SPI), CPOL 6, CPHA 7, SCR 15..8. CR1: LBM 0, SSE 1,
//! MS 2 (0 = master), SOD 3. SR: TFE 0, TNF 1, RNE 2, RFF 3, BSY 4. CPSR 7..0 even 2..254.
//! DMACR: RXDMAE 0, TXDMAE 1. Bit rate = PCLK / (CPSDVSR · (SCR + 1)).
use crate::pac;
use crate::reg::{rd, wr};

pub const SR_TFE: u32 = 1 << 0;
pub const SR_TNF: u32 = 1 << 1;
pub const SR_RNE: u32 = 1 << 2;
pub const SR_BSY: u32 = 1 << 4;
pub const CR1_SSE: u32 = 1 << 1;
pub const DMACR_RX: u32 = 1 << 0;
pub const DMACR_TX: u32 = 1 << 1;
/// FIFO depth in frames.
pub const FIFO_DEPTH: usize = 8;

/// SPI mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub cpol: bool,
    pub cpha: bool,
}

/// SPI mode 3, used for the DSP links (spec 03 §2.1).
pub const MODE_3: Mode = Mode {
    cpol: true,
    cpha: true,
};

/// Prescaler and SCR for a requested rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    pub cpsdvsr: u8,
    pub scr: u8,
}

impl Rate {
    /// Dividers for the rates of spec 03 §2.1 (origin of the rule not recorded):
    /// CPSDVSR = 2, SCR = ⌊(f/2 − 1) / rate⌋ (never above the rate
    /// requested).
    // TRLC-LINKS: REQ-SDK-103
    pub const fn spec03(pclk: u32, rate: u32) -> Self {
        let scr = (pclk / 2 - 1) / rate;
        Self {
            cpsdvsr: 2,
            scr: if scr > 255 { 255 } else { scr as u8 },
        }
    }
    // TRLC-LINKS: REQ-SDK-103
    pub const fn hz(&self, pclk: u32) -> u32 {
        pclk / (self.cpsdvsr as u32 * (self.scr as u32 + 1))
    }
}

/// CR0 value.
// TRLC-LINKS: REQ-SDK-010
pub const fn cr0(bits: u8, mode: Mode, rate: Rate) -> u32 {
    ((bits as u32 - 1) & 0xF)
        | ((mode.cpol as u32) << 6)
        | ((mode.cpha as u32) << 7)
        | ((rate.scr as u32) << 8)
}

/// One SSP port in master mode.
pub struct Ssp {
    rb: &'static pac::ssp0::RegisterBlock,
}

/// An SSP ownership token ([`crate::periph::Ssp0`] or [`crate::periph::Ssp1`]).
pub trait SspBlock: sealed::Sealed {
    #[doc(hidden)]
    fn unchecked() -> Ssp;
}
mod sealed {
    pub trait Sealed {}
    impl Sealed for crate::periph::Ssp0 {}
    impl Sealed for crate::periph::Ssp1 {}
}
impl SspBlock for crate::periph::Ssp0 {
    // TRLC-LINKS: REQ-SDK-010
    fn unchecked() -> Ssp {
        Ssp {
            // SAFETY: as for `Ssp::ssp0`.
            rb: unsafe { &*pac::Ssp0::ptr() },
        }
    }
}
impl SspBlock for crate::periph::Ssp1 {
    // TRLC-LINKS: REQ-SDK-010
    fn unchecked() -> Ssp {
        Ssp {
            // SAFETY: as for `Ssp::ssp0`.
            rb: unsafe { &*pac::Ssp1::ptr() },
        }
    }
}

impl Ssp {
    /// Own SSP0 or SSP1.
    // TRLC-LINKS: REQ-SDK-010
    pub fn own<P: SspBlock>(_p: P) -> Self {
        P::unchecked()
    }
    /// SSP0 (0x4008_3000) without the token (marks it taken).
    // TRLC-LINKS: REQ-SDK-010
    pub fn ssp0() -> Self {
        crate::periph::Ssp0::mark();
        Self {
            // SAFETY: the PAC's fixed MMIO address of the block (UM10503 memory map, checked by lpc43xx-pac tests/layout.rs); shared references to its registers are sound, every access is volatile. Exclusive use of the peripheral is a convention of the caller (docs/unsafe-audit.md).
            rb: unsafe { &*pac::Ssp0::ptr() },
        }
    }
    /// SSP1 (0x400C_5000), same register layout (the SVD derives it from SSP0), without the
    /// token (marks it taken).
    // TRLC-LINKS: REQ-SDK-010
    pub fn ssp1() -> Self {
        crate::periph::Ssp1::mark();
        Self {
            // SAFETY: as for `ssp0`.
            rb: unsafe { &*pac::Ssp1::ptr() },
        }
    }

    /// Disable, configure frame size/mode/rate as master, enable. Drains the receive FIFO.
    // TRLC-LINKS: REQ-SDK-010
    pub fn configure(&self, bits: u8, mode: Mode, rate: Rate) {
        wr(self.rb.cr1(), 0);
        wr(self.rb.cr0(), cr0(bits, mode, rate));
        wr(self.rb.cpsr(), rate.cpsdvsr as u32);
        wr(self.rb.imsc(), 0);
        wr(self.rb.cr1(), CR1_SSE);
        self.drain();
    }

    // TRLC-LINKS: REQ-SDK-010
    pub fn disable(&self) {
        wr(self.rb.cr1(), 0);
    }

    // TRLC-LINKS: REQ-SDK-010
    pub fn status(&self) -> u32 {
        rd(self.rb.sr())
    }

    /// Discard received frames.
    // TRLC-LINKS: REQ-SDK-010
    pub fn drain(&self) {
        while self.status() & SR_RNE != 0 {
            let _ = rd(self.rb.dr());
        }
    }

    /// Full-duplex exchange of one frame (programmed I/O).
    // TRLC-LINKS: REQ-SDK-010
    pub fn transfer(&self, tx: u16) -> u16 {
        while self.status() & SR_TNF == 0 {}
        wr(self.rb.dr(), tx as u32);
        while self.status() & SR_RNE == 0 {}
        rd(self.rb.dr()) as u16
    }

    /// Send frames, discarding what is received, keeping the FIFO full (spec 03 §3.2: RX
    /// frames read and discarded during boot).
    // TRLC-LINKS: REQ-SDK-010
    pub fn write_discard(&self, frames: &[u16]) {
        let mut in_flight = 0usize;
        for &f in frames {
            while in_flight >= FIFO_DEPTH || self.status() & SR_TNF == 0 {
                self.discard_rx(&mut in_flight);
            }
            wr(self.rb.dr(), f as u32);
            in_flight += 1;
        }
        while in_flight > 0 {
            self.discard_rx(&mut in_flight);
        }
    }

    /// If a received frame is waiting, read and drop it and count it off `in_flight`.
    // TRLC-LINKS: REQ-SDK-010
    fn discard_rx(&self, in_flight: &mut usize) {
        if self.status() & SR_RNE != 0 {
            let _ = rd(self.rb.dr());
            *in_flight -= 1;
        }
    }

    /// Wait until idle.
    // TRLC-LINKS: REQ-SDK-010
    pub fn wait_idle(&self) {
        while self.status() & (SR_BSY) != 0 || self.status() & SR_TFE == 0 {}
    }

    /// Enable or disable the DMA requests.
    // TRLC-LINKS: REQ-SDK-010
    pub fn set_dma(&self, rx: bool, tx: bool) {
        wr(
            self.rb.dmacr(),
            (rx as u32 * DMACR_RX) | (tx as u32 * DMACR_TX),
        );
    }

    /// Receive overrun since the last call (RIS bit 0 RORRIS, cleared through ICR bit 0;
    /// UM10503 ch. 41): a frame arrived while the receive FIFO was full and was lost.
    // TRLC-LINKS: REQ-SDK-010
    pub fn take_overrun(&self) -> bool {
        if rd(self.rb.ris()) & 1 != 0 {
            wr(self.rb.icr(), 1);
            true
        } else {
            false
        }
    }

    /// Address of the data register (for GPDMA).
    // TRLC-LINKS: REQ-SDK-010
    pub fn dr_addr(&self) -> u32 {
        self.rb.dr().as_ptr() as u32
    }
}

impl embedded_hal::spi::ErrorType for Ssp {
    type Error = core::convert::Infallible;
}

impl embedded_hal::spi::SpiBus<u16> for Ssp {
    // TRLC-LINKS: REQ-SDK-010
    fn read(&mut self, words: &mut [u16]) -> Result<(), Self::Error> {
        for w in words {
            *w = Ssp::transfer(self, 0);
        }
        Ok(())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn write(&mut self, words: &[u16]) -> Result<(), Self::Error> {
        self.write_discard(words);
        Ok(())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn transfer(&mut self, read: &mut [u16], write: &[u16]) -> Result<(), Self::Error> {
        let n = read.len().max(write.len());
        for i in 0..n {
            let r = Ssp::transfer(self, write.get(i).copied().unwrap_or(0));
            if let Some(x) = read.get_mut(i) {
                *x = r;
            }
        }
        Ok(())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn transfer_in_place(&mut self, words: &mut [u16]) -> Result<(), Self::Error> {
        for w in words {
            *w = Ssp::transfer(self, *w);
        }
        Ok(())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn flush(&mut self) -> Result<(), Self::Error> {
        self.wait_idle();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-103
    #[test]
    fn spec03_rates() {
        let boot = Rate::spec03(204_000_000, 20_000_000);
        assert_eq!(boot, Rate { cpsdvsr: 2, scr: 5 });
        assert_eq!(boot.hz(204_000_000), 17_000_000);
        let run = Rate::spec03(204_000_000, 23_000_000);
        assert_eq!(run.scr, 4);
        assert_eq!(run.hz(204_000_000), 20_400_000);
        assert_eq!(cr0(16, MODE_3, run), 0x04CF);
    }
}
