// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Interrupt-driven UART queues of the panel link (USART0) and MIDI (UART1).
//!
//! With the default feature `uart-irq` the BSP owns the USART0 and UART1 interrupt handlers:
//! they move queued bytes into the transmit FIFO when it empties (THRE, UM10503 ch. 40/41) and
//! received bytes into a ring, so a queued message goes out whole with nothing else to call.
//! [`PanelLink`](super::panel::PanelLink) and [`MidiPort`](super::midi::MidiPort) unmask the
//! interrupts when created. Without the feature (polling, for code that cannot take these
//! interrupts or installs its own handlers), call `service()` often enough, or call
//! [`usart0_irq`] / [`uart1_irq`] from your handlers.
use crate::txring::SpscRing;
use lpc43xx_hal::uart::{Port, Uart};

/// Queue sizes (bytes).
pub const PANEL_TX_BYTES: usize = 256;
pub const PANEL_RX_BYTES: usize = 128;
pub const MIDI_TX_BYTES: usize = 512;
pub const MIDI_RX_BYTES: usize = 256;

pub static PANEL_TX: SpscRing<PANEL_TX_BYTES> = SpscRing::new();
pub static PANEL_RX: SpscRing<PANEL_RX_BYTES> = SpscRing::new();
pub static MIDI_TX: SpscRing<MIDI_TX_BYTES> = SpscRing::new();
pub static MIDI_RX: SpscRing<MIDI_RX_BYTES> = SpscRing::new();

/// One service pass of a port: up to 16 queued bytes into the empty FIFO, THRE interrupt on
/// while bytes wait, the receive FIFO into the ring. A byte that arrived damaged or not at all
/// counts as dropped. Bounded (≈ 2 µs).
// TRLC-LINKS: REQ-SDK-212, REQ-SDK-547
fn service<const T: usize, const R: usize>(port: Port, tx: &SpscRing<T>, rx: &SpscRing<R>) {
    let u = Uart::handle(port);
    let got = |r| match r {
        Ok(b) => {
            let _ = rx.push(&[b]);
        }
        Err(_) => rx.count_drop(),
    };
    u.service(|| tx.pop(), got);
    u.set_tx_interrupt(!tx.is_empty());
}

/// USART0 (panel link) service: the body of the USART0 handler.
// TRLC-LINKS: REQ-SDK-212
pub fn usart0_irq() {
    service(Port::Usart0, &PANEL_TX, &PANEL_RX);
}

/// UART1 (MIDI) service: the body of the UART1 handler.
// TRLC-LINKS: REQ-SDK-212
pub fn uart1_irq() {
    service(Port::Uart1, &MIDI_TX, &MIDI_RX);
}

/// The same pass from the main context: with the interrupt enabled it runs with that
/// interrupt masked (one queue consumer at a time), for at most ≈ 2 µs.
// TRLC-LINKS: REQ-SDK-212
pub(crate) fn kick(port: Port) {
    let f = || match port {
        Port::Usart0 => usart0_irq(),
        _ => uart1_irq(),
    };
    #[cfg(all(feature = "uart-irq", target_os = "none"))]
    cortex_m::interrupt::free(|_| f());
    #[cfg(not(all(feature = "uart-irq", target_os = "none")))]
    f();
}

/// Unmask the port's interrupt and enable its receive interrupt (feature `uart-irq`).
// TRLC-LINKS: REQ-SDK-212
pub(crate) fn enable(port: Port) {
    #[cfg(all(feature = "uart-irq", target_os = "none"))]
    {
        use lpc43xx_hal::pac::Interrupt;
        Uart::handle(port).set_rx_interrupt(true);
        let irq = if port == Port::Usart0 {
            Interrupt::USART0
        } else {
            Interrupt::UART1
        };
        // SAFETY: the BSP owns these handlers (below); they touch only the SPSC queues.
        unsafe { cortex_m::peripheral::NVIC::unmask(irq) };
    }
    let _ = port;
}

/// Mask the port's interrupt and its UART interrupt sources (e.g. for the panel ISP).
// TRLC-LINKS: REQ-SDK-212, REQ-SDK-205
pub(crate) fn disable(port: Port) {
    #[cfg(all(feature = "uart-irq", target_os = "none"))]
    {
        use lpc43xx_hal::pac::Interrupt;
        let irq = if port == Port::Usart0 {
            Interrupt::USART0
        } else {
            Interrupt::UART1
        };
        cortex_m::peripheral::NVIC::mask(irq);
    }
    let u = Uart::handle(port);
    u.set_rx_interrupt(false);
    u.set_tx_interrupt(false);
}

#[cfg(all(feature = "uart-irq", target_os = "none"))]
mod handlers {
    use lpc43xx_hal::pac::interrupt;

    // TRLC-LINKS: REQ-SDK-212
    #[interrupt]
    fn USART0() {
        super::usart0_irq();
    }

    // TRLC-LINKS: REQ-SDK-212
    #[interrupt]
    fn UART1() {
        super::uart1_irq();
    }
}
