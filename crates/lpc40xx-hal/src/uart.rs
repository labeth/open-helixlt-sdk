// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! UART0 (UM10562 chapter 18, register overview Table 387): 8N1, FIFOs on, fractional baud-rate
//! divider. Polled; `embedded_hal_nb::serial` traits plus blocking helpers with timeouts.

use crate::pac;
use core::convert::Infallible;
use embedded_hal_nb::serial::{ErrorType, Read, Write};

/// Baud-rate divisor: DLM, DLL and FDR (DIVADDVAL bits 3..0, MULVAL bits 7..4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Divisor {
    pub dlm: u8,
    pub dll: u8,
    pub fdr: u8,
}

impl Divisor {
    /// The panel link at 96 MHz PCLK: 250 000 baud exactly (spec 06 §3.1).
    pub const PANEL_LINK_96MHZ: Divisor = Divisor {
        dlm: 0,
        dll: 24,
        fdr: 0x10,
    };

    /// Achieved baud: PCLK / (16 × (256·DLM + DLL) × (1 + DIVADDVAL / MULVAL)) (UM10562 §18.6.11, Table 400).
    // TRLC-LINKS: REQ-SDK-102
    pub fn baud(&self, pclk: u32) -> f64 {
        let dl = (self.dlm as u32) << 8 | self.dll as u32;
        let mul = (self.fdr >> 4) as f64;
        let add = (self.fdr & 0xF) as f64;
        pclk as f64 / (16.0 * dl as f64 * (1.0 + add / mul))
    }

    /// Integer-only divisor (FDR = 0x10) for `baud` at `pclk`, rounding to nearest.
    // TRLC-LINKS: REQ-SDK-102
    pub fn integer(pclk: u32, baud: u32) -> Self {
        let dl = ((pclk + 8 * baud) / (16 * baud)).clamp(1, 0xFFFF);
        Divisor {
            dlm: (dl >> 8) as u8,
            dll: dl as u8,
            fdr: 0x10,
        }
    }

    /// Valid per the fractional-divider rules: 1 ≤ MULVAL ≤ 15, DIVADDVAL < MULVAL, divisor ≥ 1,
    /// and DLL ≥ 3 when DIVADDVAL > 0 (UM10562 §18.6.11, Table 400).
    // TRLC-LINKS: REQ-SDK-102
    pub fn is_valid(&self) -> bool {
        let mul = self.fdr >> 4;
        let add = self.fdr & 0xF;
        let dl = (self.dlm as u16) << 8 | self.dll as u16;
        let fdr_ok = (1..=15).contains(&mul) && add < mul;
        let dl_ok = dl >= 1 && (add == 0 || dl >= 3);
        fdr_ok && dl_ok
    }
}

/// UART0 driver.
pub struct Uart0 {
    uart: pac::Uart0,
}

const LSR_RDR: u32 = 1 << 0;
const LSR_THRE: u32 = 1 << 5;
const LSR_TEMT: u32 = 1 << 6;

impl Uart0 {
    /// Configure 8N1 with `div`, FIFOs enabled and reset, receive trigger level 0 (1 byte).
    /// The caller powers UART0 (PCONP) and muxes the pins.
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "svd2rust `bits` writes of the cited register values"
    )]
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-102
    pub fn new(uart: pac::Uart0, div: Divisor) -> Self {
        assert!(div.is_valid());
        // SAFETY: (writes below) values defined by UM10562 Table 387 registers: LCR 0x83 = 8N1
        // with DLAB, then 0x03; FCR 0x07 = FIFO enable, reset RX and TX FIFOs, trigger 0.
        unsafe {
            uart.lcr().write(|w| w.bits(0x83));
            uart.dll().write(|w| w.bits(div.dll as u32));
            uart.dlm().write(|w| w.bits(div.dlm as u32));
            uart.fdr().write(|w| w.bits(div.fdr as u32));
            uart.lcr().write(|w| w.bits(0x03));
            uart.fcr().write(|w| w.bits(0x07));
            uart.ier().write(|w| w.bits(0));
        }
        Self { uart }
    }

    /// Change the divisor (e.g. between the link and the ROM bootloader rate).
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "svd2rust `bits` writes of the cited register values"
    )]
    // TRLC-LINKS: REQ-SDK-010
    pub fn set_divisor(&mut self, div: Divisor) {
        assert!(div.is_valid());
        self.flush_blocking();
        // SAFETY: as in `new`.
        unsafe {
            self.uart.lcr().write(|w| w.bits(0x83));
            self.uart.dll().write(|w| w.bits(div.dll as u32));
            self.uart.dlm().write(|w| w.bits(div.dlm as u32));
            self.uart.fdr().write(|w| w.bits(div.fdr as u32));
            self.uart.lcr().write(|w| w.bits(0x03));
        }
    }

    /// A received byte, if one is waiting.
    // TRLC-LINKS: REQ-SDK-010
    pub fn try_read(&mut self) -> Option<u8> {
        if self.uart.lsr().read().bits() & LSR_RDR != 0 {
            Some(self.uart.rbr().read().bits() as u8)
        } else {
            None
        }
    }

    /// Queue a byte if the transmit holding register/FIFO has room.
    // TRLC-LINKS: REQ-SDK-010
    pub fn try_write(&mut self, b: u8) -> bool {
        if self.uart.lsr().read().bits() & LSR_THRE != 0 {
            // SAFETY: THR takes any byte.
            self.uart.thr().write(|w| unsafe { w.bits(b as u32) });
            true
        } else {
            false
        }
    }

    /// Send all bytes, waiting for room.
    // TRLC-LINKS: REQ-SDK-010
    pub fn write_all(&mut self, bytes: &[u8]) {
        for &b in bytes {
            while !self.try_write(b) {}
        }
    }

    /// Wait until the transmitter is empty (TEMT).
    // TRLC-LINKS: REQ-SDK-010
    pub fn flush_blocking(&mut self) {
        while self.uart.lsr().read().bits() & LSR_TEMT == 0 {}
    }

    // TRLC-LINKS: REQ-SDK-010
    pub fn free(self) -> pac::Uart0 {
        self.uart
    }
}

impl ErrorType for Uart0 {
    type Error = Infallible;
}

impl Read<u8> for Uart0 {
    // TRLC-LINKS: REQ-SDK-010
    fn read(&mut self) -> nb::Result<u8, Infallible> {
        self.try_read().ok_or(nb::Error::WouldBlock)
    }
}

impl Write<u8> for Uart0 {
    // TRLC-LINKS: REQ-SDK-010
    fn write(&mut self, b: u8) -> nb::Result<(), Infallible> {
        if self.try_write(b) {
            Ok(())
        } else {
            Err(nb::Error::WouldBlock)
        }
    }
    // TRLC-LINKS: REQ-SDK-010
    fn flush(&mut self) -> nb::Result<(), Infallible> {
        if self.uart.lsr().read().bits() & LSR_TEMT != 0 {
            Ok(())
        } else {
            Err(nb::Error::WouldBlock)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-102
    #[test]
    fn panel_link_divisor() {
        let d = Divisor::PANEL_LINK_96MHZ;
        assert!(d.is_valid());
        assert_eq!(d.baud(96_000_000), 250_000.0);
        assert_eq!(Divisor::integer(96_000_000, 250_000), d);
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-102
    #[test]
    fn validity_rules() {
        assert!(!Divisor {
            dlm: 0,
            dll: 2,
            fdr: 0x21
        }
        .is_valid());
        assert!(Divisor {
            dlm: 0,
            dll: 3,
            fdr: 0x21
        }
        .is_valid());
        assert!(!Divisor {
            dlm: 0,
            dll: 10,
            fdr: 0x22
        }
        .is_valid());
        assert!(!Divisor {
            dlm: 0,
            dll: 10,
            fdr: 0x00
        }
        .is_valid());
    }
}
