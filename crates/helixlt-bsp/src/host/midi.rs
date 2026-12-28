// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! MIDI DIN on UART1 (spec 10 §2.1): 31 250 8N1 on P3_4/P3_5. Received bytes go through a
//! ring buffer filled by the BSP's UART1 interrupt (feature `uart-irq`, default; see
//! `host::uart_irq`), so that a long UI frame does not overflow the 16-byte FIFO (≈ 5 ms).
//! Sending is queued ([`MidiPort::write_all`] / [`MidiPort::queue`]) and moved into the FIFO by
//! the same `service()`, 16 bytes at a time, with the THRE interrupt on while bytes wait: no
//! call waits for the line (one byte takes 320 µs at 31 250 baud).
use super::divisor;
use super::uart_irq::{self, MIDI_RX, MIDI_TX};
use crate::board::uart as uart_div;
use lpc43xx_hal::uart::{Port, Uart};

/// Ring sizes (bytes).
pub const RX_RING: usize = uart_irq::MIDI_RX_BYTES;
pub const TX_RING: usize = uart_irq::MIDI_TX_BYTES;

pub struct MidiPort {
    uart: Uart,
}

impl Default for MidiPort {
    // TRLC-LINKS: REQ-SDK-211
    fn default() -> Self {
        Self::new()
    }
}

impl MidiPort {
    /// Configure UART1. With feature `uart-irq` the BSP's UART1 interrupt moves the bytes in both
    /// directions. If MIDI does not work on a unit, look at [`crate::pins::MIDI_GPIO`] first: a pin
    /// at the MIDI port whose purpose is not known and which we leave an input.
    // ENGMODEL-LINKS: IF-SDK-BSP-MIDI, FLOW-SDK-BSP-MIDI
    // TRLC-LINKS: REQ-SDK-211
    pub fn new() -> Self {
        Self::start(|| Uart::new(Port::Uart1, divisor(uart_div::UART1_MIDI)))
    }

    /// [`MidiPort::new`] with the owned UART1 (`lpc43xx_hal::periph::Uart1::take()`).
    // TRLC-LINKS: REQ-SDK-211
    pub fn own(p: lpc43xx_hal::periph::Uart1) -> Self {
        Self::start(|| Uart::own(p, divisor(uart_div::UART1_MIDI)))
    }

    // TRLC-LINKS: REQ-SDK-211
    fn start(open: impl FnOnce() -> Uart) -> Self {
        let uart = open();
        while MIDI_RX.pop().is_some() {}
        uart_irq::enable(Port::Uart1);
        Self { uart }
    }

    /// Kept for compatibility: the receive interrupt is enabled by `new` (feature `uart-irq`).
    // TRLC-LINKS: REQ-SDK-212
    pub fn enable_rx_interrupt(&self) {
        self.uart.set_rx_interrupt(true);
    }

    /// One pass of the UART1 queues; only needed when polling (feature `uart-irq` off).
    // TRLC-LINKS: REQ-SDK-212
    pub fn service(&mut self) {
        uart_irq::kick(Port::Uart1);
    }

    /// Bytes or errors lost on receive (ring full, overrun, framing).
    // TRLC-LINKS: REQ-SDK-212
    pub fn overruns(&self) -> u32 {
        MIDI_RX.dropped.load(core::sync::atomic::Ordering::Relaxed)
    }

    /// Messages refused on send (queue full).
    // TRLC-LINKS: REQ-SDK-213
    pub fn tx_dropped(&self) -> u32 {
        MIDI_TX.dropped.load(core::sync::atomic::Ordering::Relaxed)
    }

    // ENGMODEL-LINKS: DO-SDK-BSP-MIDI-MESSAGE
    // TRLC-LINKS: REQ-SDK-211, REQ-SDK-212
    pub fn try_read(&mut self) -> Option<u8> {
        if MIDI_RX.is_empty() {
            self.service();
        }
        MIDI_RX.pop()
    }

    /// Queue one byte; `false` if the queue is full.
    // TRLC-LINKS: REQ-SDK-212, REQ-SDK-213
    pub fn try_write(&mut self, b: u8) -> bool {
        self.queue(&[b])
    }

    /// Queue a message (all bytes or none, never waits); `false` and `tx_dropped` counted if
    /// it does not fit.
    // ENGMODEL-LINKS: IF-SDK-BSP-MIDI, DO-SDK-BSP-MIDI-MESSAGE
    // TRLC-LINKS: REQ-SDK-212, REQ-SDK-213
    pub fn queue(&mut self, bytes: &[u8]) -> bool {
        let ok = MIDI_TX.push(bytes);
        self.service();
        ok
    }

    /// Same as [`MidiPort::queue`] (kept name; no longer waits for the line).
    // TRLC-LINKS: REQ-SDK-212, REQ-SDK-213
    pub fn write_all(&mut self, bytes: &[u8]) -> bool {
        self.queue(bytes)
    }
}
