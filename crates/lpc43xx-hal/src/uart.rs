// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! USART0/2/3 and UART1 (UM10503 ch. 39, 40): 16550-style, polled, 8N1.
//!
//! The four ports share the registers used here at the same offsets (UM10503 USART and UART1
//! register overviews): RBR/THR/DLL 0x00, DLM/IER 0x04, FCR 0x08, LCR 0x0C, LSR 0x14,
//! FDR 0x28, TER 0x5C. USARTs keep OSR (0x2C) at its reset value, 16× oversampling.
use crate::reg::{rd_abs, wr_abs};

/// UART register access: `base` is a [`Port`] base address (UM10503 Table 939/967: USART0/2/3
/// and UART1), `off` one of the register offsets below (all < 0x60, inside the block).
// TRLC-LINKS: REQ-SDK-010
fn ureg_wr(base: usize, off: usize, v: u32) {
    debug_assert!(off < 0x60);
    // SAFETY: a documented register of a UART block (above); callers write values its table
    // allows. The caller set up the UART's register clock (Board::take, spec 02 §7).
    unsafe { wr_abs(base + off, v) }
}
// TRLC-LINKS: REQ-SDK-010
fn ureg_rd(base: usize, off: usize) -> u32 {
    debug_assert!(off < 0x60);
    // SAFETY: as for `ureg_wr`; reading RBR pops a byte and reading LSR clears error bits, as the
    // callers intend.
    unsafe { rd_abs(base + off) }
}
use core::convert::Infallible;

/// Port base addresses (spec 02 §7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Port {
    Usart0 = 0x4008_1000,
    Uart1 = 0x4008_2000,
    Usart2 = 0x400C_1000,
    Usart3 = 0x400C_2000,
}

const RBR: usize = 0x00;
const THR: usize = 0x00;
const DLL: usize = 0x00;
const DLM: usize = 0x04;
const IER: usize = 0x04;
const FCR: usize = 0x08;
const LCR: usize = 0x0C;
const LSR: usize = 0x14;
const FDR: usize = 0x28;

/// LCR: 8 data bits, 1 stop, no parity = 0x03; DLAB bit 7.
pub const LCR_8N1: u32 = 0x03;
pub const LCR_DLAB: u32 = 1 << 7;
/// LSR bits: RDR 0, OE 1, PE 2, FE 3, BI 4, THRE 5, TEMT 6, RXFE 7.
pub const LSR_RDR: u32 = 1 << 0;
pub const LSR_OE: u32 = 1 << 1;
pub const LSR_PE: u32 = 1 << 2;
pub const LSR_FE: u32 = 1 << 3;
pub const LSR_BI: u32 = 1 << 4;
pub const LSR_THRE: u32 = 1 << 5;
pub const LSR_TEMT: u32 = 1 << 6;
/// FCR: FIFO enable 0, RX reset 1, TX reset 2, RX trigger 7..6 (0 = 1 byte).
pub const FCR_ENABLE_RESET: u32 = 0x07;

/// Divisor triple.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Divisor {
    pub dl: u16,
    /// FDR: MULVAL << 4 | DIVADDVAL.
    pub fdr: u8,
}

impl Divisor {
    /// Baud rate this divisor gives at `pclk`, in mHz (integer, for tests and checks):
    /// PCLK / (16 · DL · (1 + DIVADDVAL/MULVAL)) (UM10503 ch. 39, FDR).
    // TRLC-LINKS: REQ-SDK-102
    pub const fn baud_milli(&self, pclk: u32) -> u64 {
        let mul = (self.fdr >> 4) as u64;
        let add = (self.fdr & 0xF) as u64;
        (pclk as u64 * 1000 * mul) / (16 * self.dl as u64 * (mul + add))
    }

    /// Search the divisor closest to `baud` under the fractional-divider rules of UM10503
    /// ch. 39 (FDR): 1 ≤ MULVAL ≤ 15, 0 ≤ DIVADDVAL < MULVAL, DL ≥ 3 if DIVADDVAL > 0.
    /// Ties prefer DIVADDVAL = 0, then the smallest MULVAL.
    // TRLC-LINKS: REQ-SDK-102
    pub fn search(pclk: u32, baud: u32) -> Option<Divisor> {
        let target = baud as u64 * 1000;
        let candidate = |mul: u8, add: u8| -> Option<Divisor> {
            if add == 0 && mul != 1 {
                return None;
            }
            // DL = PCLK / (16 · baud · (1 + add/mul)), rounded.
            let num = pclk as u64 * mul as u64;
            let den = 16 * baud as u64 * (mul as u64 + add as u64);
            let dl = ((num + den / 2) / den).clamp(1, 0xFFFF) as u16;
            if add > 0 && dl < 3 {
                return None;
            }
            Some(Divisor {
                dl,
                fdr: (mul << 4) | add,
            })
        };
        let all = (1u8..=15).flat_map(|mul| (0u8..mul).filter_map(move |add| candidate(mul, add)));
        let mut best: Option<(u64, Divisor)> = None;
        for d in all {
            let err = d.baud_milli(pclk).abs_diff(target);
            if best.is_none_or(|(e, _)| err < e) {
                best = Some((err, d));
            }
        }
        best.map(|(_, d)| d)
    }
}

/// A polled UART port.
#[derive(Debug)]
pub struct Uart {
    base: usize,
}

/// Receive error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A byte that came after the ones already received found no room and is lost; those are good.
    Overrun,
    /// The byte is not what was sent: no stop bit, or a break.
    Framing,
}

/// The registers that [`pass`] uses.
trait Line {
    /// LSR. The read clears OE, PE, FE and BI.
    fn status(&self) -> u32;
    fn receive(&self) -> u8;
    fn send(&self, b: u8);
}

impl Line for Uart {
    // TRLC-LINKS: REQ-SDK-010
    fn status(&self) -> u32 {
        self.lsr()
    }
    // TRLC-LINKS: REQ-SDK-010
    fn receive(&self) -> u8 {
        ureg_rd(self.base, RBR) as u8
    }
    // TRLC-LINKS: REQ-SDK-010
    fn send(&self, b: u8) {
        ureg_wr(self.base, THR, b as u32);
    }
}

/// See [`Uart::service`]. Each read of LSR is used for both directions: its error bits are gone
/// afterwards.
// TRLC-LINKS: REQ-SDK-547
fn pass(
    line: &impl Line,
    mut next: impl FnMut() -> Option<u8>,
    mut got: impl FnMut(Result<u8, Error>),
) {
    let mut may_fill = true;
    loop {
        let lsr = line.status();
        if lsr & LSR_OE != 0 {
            got(Err(Error::Overrun));
        }
        if may_fill && lsr & LSR_THRE != 0 {
            may_fill = false;
            let bytes = core::iter::from_fn(&mut next);
            bytes.take(Uart::TX_FIFO).for_each(|b| line.send(b));
        }
        if lsr & LSR_RDR == 0 {
            return;
        }
        got(received(lsr, line.receive()));
    }
}

/// Byte `b` that was at the top of the FIFO when LSR was read.
// TRLC-LINKS: REQ-SDK-547
fn received(lsr: u32, b: u8) -> Result<u8, Error> {
    if lsr & (LSR_PE | LSR_FE | LSR_BI) == 0 {
        Ok(b)
    } else {
        Err(Error::Framing)
    }
}

impl embedded_io::Error for Error {
    // TRLC-LINKS: REQ-SDK-010
    fn kind(&self) -> embedded_io::ErrorKind {
        embedded_io::ErrorKind::Other
    }
}

/// A UART ownership token (USART0, UART1, USART2, USART3).
pub trait UartBlock: sealed::Sealed {
    const PORT: Port;
}
mod sealed {
    pub trait Sealed {}
}
macro_rules! uart_block {
    ($($t:ident),*) => {$(
        impl sealed::Sealed for crate::periph::$t {}
        impl UartBlock for crate::periph::$t {
            const PORT: Port = Port::$t;
        }
    )*};
}
uart_block!(Usart0, Uart1, Usart2, Usart3);

impl Uart {
    /// Own a port and configure 8N1 with the given divisor. Pins and the base/branch clocks
    /// must already be set up.
    // TRLC-LINKS: REQ-SDK-010
    pub fn own<P: UartBlock>(_p: P, div: Divisor) -> Self {
        Self::configure(P::PORT, div)
    }
    /// [`Uart::own`] without the token (marks it taken; exclusive use is the caller's
    /// convention, e.g. a console written from several places).
    // TRLC-LINKS: REQ-SDK-010
    pub fn new(port: Port, div: Divisor) -> Self {
        match port {
            Port::Usart0 => crate::periph::Usart0::mark(),
            Port::Uart1 => crate::periph::Uart1::mark(),
            Port::Usart2 => crate::periph::Usart2::mark(),
            Port::Usart3 => crate::periph::Usart3::mark(),
        }
        Self::configure(port, div)
    }
    // TRLC-LINKS: REQ-SDK-010
    fn configure(port: Port, div: Divisor) -> Self {
        let base = port as usize;
        let u = Self { base };
        u.set_divisor(div);
        ureg_wr(base, FCR, FCR_ENABLE_RESET);
        ureg_wr(base, IER, 0);
        u
    }

    /// A handle to a port that is already configured (e.g. from its interrupt handler).
    // TRLC-LINKS: REQ-SDK-010
    pub const fn handle(port: Port) -> Self {
        Self {
            base: port as usize,
        }
    }

    /// Change the baud rate (e.g. USART0 to the panel ROM loader rate, spec 06 §2.4).
    // TRLC-LINKS: REQ-SDK-010
    pub fn set_divisor(&self, div: Divisor) {
        let b = self.base;
        ureg_wr(b, LCR, LCR_8N1 | LCR_DLAB);
        ureg_wr(b, DLL, (div.dl & 0xFF) as u32);
        ureg_wr(b, DLM, (div.dl >> 8) as u32);
        ureg_wr(b, FDR, div.fdr as u32);
        ureg_wr(b, LCR, LCR_8N1);
    }

    // TRLC-LINKS: REQ-SDK-010
    pub fn lsr(&self) -> u32 {
        ureg_rd(self.base, LSR)
    }

    /// Try to send one byte; `false` if the transmit FIFO is not empty (THRE clear).
    // TRLC-LINKS: REQ-SDK-010
    pub fn try_write(&self, b: u8) -> bool {
        if self.lsr() & LSR_THRE == 0 {
            return false;
        }
        ureg_wr(self.base, THR, b as u32);
        true
    }

    /// Transmit FIFO depth (UM10503 ch. 40/41: 16-byte TX FIFO).
    pub const TX_FIFO: usize = 16;

    /// Non-blocking burst: when the transmit FIFO is empty (THRE), move up to
    /// [`Self::TX_FIFO`] bytes from `next` into it. Returns the bytes written; never waits. It
    /// loses the errors of received bytes: a port that also receives uses [`Self::service`].
    // TRLC-LINKS: REQ-SDK-010
    pub fn fill_tx(&self, mut next: impl FnMut() -> Option<u8>) -> usize {
        if self.lsr() & LSR_THRE == 0 {
            return 0;
        }
        let mut n = 0;
        while n < Self::TX_FIFO {
            let Some(b) = next() else { break };
            ureg_wr(self.base, THR, b as u32);
            n += 1;
        }
        n
    }

    /// One pass of both directions: when the transmit FIFO is empty, up to [`Self::TX_FIFO`]
    /// bytes from `next` into it; all received bytes, and each lost one as an error, to `got`.
    /// Never waits.
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-547
    pub fn service(&self, next: impl FnMut() -> Option<u8>, got: impl FnMut(Result<u8, Error>)) {
        pass(self, next, got);
    }

    /// Enable or disable the transmit-holding-register-empty interrupt (IER bit 1), keeping
    /// the receive interrupt setting. Call it from the port's interrupt handler, or while that
    /// interrupt is masked: the register is read, changed and written.
    // TRLC-LINKS: REQ-SDK-010
    pub fn set_tx_interrupt(&self, on: bool) {
        let ier = ureg_rd(self.base, IER) & 0x7;
        ureg_wr(self.base, IER, if on { ier | 2 } else { ier & !2 });
    }

    /// Send one byte, waiting for room (blocks for up to one byte time: never call it with
    /// interrupts masked; the BSP's links use [`Self::service`]).
    // TRLC-LINKS: REQ-SDK-010
    pub fn write_byte(&self, b: u8) {
        while !self.try_write(b) {}
    }

    /// Try to receive one byte. That another one was lost after it is not told here
    /// ([`Self::service`] does).
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-547
    pub fn try_read(&self) -> Option<Result<u8, Error>> {
        let lsr = self.lsr();
        if lsr & LSR_RDR == 0 {
            return None;
        }
        Some(received(lsr, self.receive()))
    }

    /// Enable or disable the receive-data interrupt (IER bit 0, RBR/timeout), keeping the
    /// transmit interrupt setting. As for [`Self::set_tx_interrupt`], not while the port's
    /// interrupt can come.
    // TRLC-LINKS: REQ-SDK-010
    pub fn set_rx_interrupt(&self, on: bool) {
        let ier = ureg_rd(self.base, IER) & 0x7;
        ureg_wr(self.base, IER, if on { ier | 1 } else { ier & !1 });
    }

    /// Wait until the transmitter is completely idle (TEMT).
    // TRLC-LINKS: REQ-SDK-010
    pub fn flush_blocking(&self) {
        while self.lsr() & LSR_TEMT == 0 {}
    }

    /// Discard anything in the receive FIFO.
    // TRLC-LINKS: REQ-SDK-010
    pub fn drain_rx(&self) {
        while self.try_read().is_some() {}
    }
}

impl embedded_io::ErrorType for Uart {
    type Error = Infallible;
}

impl embedded_io::Write for Uart {
    // TRLC-LINKS: REQ-SDK-010
    fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        for &b in buf {
            self.write_byte(b);
        }
        Ok(buf.len())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn flush(&mut self) -> Result<(), Infallible> {
        self.flush_blocking();
        Ok(())
    }
}

impl core::fmt::Write for Uart {
    // TRLC-LINKS: REQ-SDK-010
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(b);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;
    use std::collections::VecDeque;

    /// The receive side as UM10503 describes LSR: PE, FE and BI belong to the byte at the top of
    /// the FIFO, and a read clears them and OE.
    #[derive(Default)]
    struct Port16550 {
        fifo: RefCell<VecDeque<(u8, u32)>>,
        overrun: RefCell<u32>,
        sent: RefCell<Vec<u8>>,
    }
    impl Line for Port16550 {
        fn status(&self) -> u32 {
            let mut fifo = self.fifo.borrow_mut();
            let top = fifo
                .front_mut()
                .map_or(0, |(_, e)| LSR_RDR | core::mem::take(e));
            let is_empty = self.sent.borrow().is_empty();
            top | self.overrun.take() | if is_empty { LSR_THRE } else { 0 }
        }
        fn receive(&self) -> u8 {
            self.fifo.borrow_mut().pop_front().unwrap().0
        }
        fn send(&self, b: u8) {
            self.sent.borrow_mut().push(b);
        }
    }

    // TRLC-LINKS: REQ-SDK-547
    #[test]
    fn no_receive_error_is_lost_beside_the_sending() {
        let port = Port16550::default();
        let bytes = [
            (0x90, 0),
            (0x00, LSR_FE | LSR_BI),
            (0x40, 0),
            (0x41, LSR_PE),
        ];
        port.fifo.borrow_mut().extend(bytes);
        port.overrun.replace(LSR_OE);
        let mut queue = 0..20u8;
        let mut got = vec![];
        pass(&port, || queue.next(), |r| got.push(r));
        let bad = Err(Error::Framing);
        // the byte that is there when another one is lost is good
        assert_eq!(got, [Err(Error::Overrun), Ok(0x90), bad, Ok(0x40), bad]);
        assert_eq!(*port.sent.borrow(), (0..16).collect::<Vec<_>>());
        // an error of the first byte is seen in a pass that sends
        let port = Port16550::default();
        port.fifo.borrow_mut().push_back((0xFF, LSR_FE));
        got.clear();
        pass(&port, || queue.next(), |r| got.push(r));
        assert_eq!(got, [bad]);
        assert_eq!(*port.sent.borrow(), [16, 17, 18, 19]);
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-102
    #[test]
    fn spec_divisors_are_legal_and_as_good_as_search() {
        // spec 02 §7.1 values at 204 MHz.
        let spec = [
            (250_000, Divisor { dl: 51, fdr: 0x10 }),
            (57_600, Divisor { dl: 161, fdr: 0x83 }),
            (31_250, Divisor { dl: 408, fdr: 0x10 }),
            (115_200, Divisor { dl: 83, fdr: 0x31 }),
            (230_400, Divisor { dl: 31, fdr: 0xEB }),
        ];
        for (baud, d) in spec {
            let target = baud as u64 * 1000;
            let found = Divisor::search(204_000_000, baud).unwrap();
            let e_spec = d.baud_milli(204_000_000).abs_diff(target);
            let e_found = found.baud_milli(204_000_000).abs_diff(target);
            assert!(
                e_found <= e_spec,
                "{baud}: search {found:?} worse than spec {d:?}"
            );
            // Spec values obey the rules.
            let (mul, add) = (d.fdr >> 4, d.fdr & 0xF);
            assert!((1..=15).contains(&mul) && add < mul && (add == 0 || d.dl >= 3));
            // and are within 0.05 %.
            assert!(e_spec * 2000 <= target, "{baud}");
        }
    }

    // TRLC-LINKS: REQ-SDK-102, REQ-SDK-010
    #[test]
    fn exact_rates() {
        assert_eq!(
            Divisor { dl: 51, fdr: 0x10 }.baud_milli(204_000_000),
            250_000_000
        );
        assert_eq!(
            Divisor { dl: 408, fdr: 0x10 }.baud_milli(204_000_000),
            31_250_000
        );
    }
}
