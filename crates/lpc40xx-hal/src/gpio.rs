// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! GPIO (UM10562 chapter 8, Table 93): per port DIR at +0x00, MASK +0x10, PIN +0x14, SET +0x18,
//! CLR +0x1C, 0x20 bytes per port, ports 0–5. MASK is left at 0 (all bits visible).

use crate::pac;
use core::convert::Infallible;
use embedded_hal::digital::{ErrorType, InputPin, OutputPin, StatefulOutputPin};

/// One GPIO pin. Several `Pin`s may share a port: SET/CLR writes affect only their own bit, and
/// direction changes use a read-modify-write that the caller must not interleave across contexts.
// TRLC-LINKS: REQ-SDK-010
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    port: u8,
    pin: u8,
}

// TRLC-LINKS: REQ-SDK-010
fn regs() -> &'static pac::gpio::RegisterBlock {
    // SAFETY: the GPIO block is always present; this module only uses SET/CLR (write-1 bit
    // registers, no read-modify-write races) and PIN reads, plus DIR updates in `into_*`.
    unsafe { &*pac::Gpio::PTR }
}

/// What a pin's start writes, so that a test can see the order.
trait Port {
    fn level(&mut self, pin: Pin, high: bool);
    fn make_output(&mut self, pin: Pin);
}

/// The registers of the chip.
struct Registers;

impl Port for Registers {
    // TRLC-LINKS: REQ-SDK-010
    fn level(&mut self, pin: Pin, high: bool) {
        pin.write(high);
    }
    // TRLC-LINKS: REQ-SDK-010
    fn make_output(&mut self, pin: Pin) {
        // SAFETY: DIR accepts any bit pattern (UM10562 Table 95).
        regs()
            .dir(pin.port as usize)
            .modify(|r, w| unsafe { w.bits(r.bits() | pin.mask()) });
    }
}

/// The level comes before the direction: the pin never drives the other level in between.
// TRLC-LINKS: REQ-SDK-010
fn start_output(port: &mut impl Port, pin: Pin, high: bool) {
    port.level(pin, high);
    port.make_output(pin);
}

impl Pin {
    /// A pin handle without touching its direction. Ports 0–5, pins 0–31.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn new(port: u8, pin: u8) -> Self {
        assert!(port <= 5 && pin <= 31);
        Self { port, pin }
    }
    // TRLC-LINKS: REQ-SDK-010
    pub const fn port(&self) -> u8 {
        self.port
    }
    // TRLC-LINKS: REQ-SDK-010
    pub const fn pin(&self) -> u8 {
        self.pin
    }
    // TRLC-LINKS: REQ-SDK-010
    const fn mask(&self) -> u32 {
        1 << self.pin
    }
    /// Make the pin an output, first setting its level.
    // TRLC-LINKS: REQ-SDK-010
    pub fn into_output(self, high: bool) -> Self {
        start_output(&mut Registers, self, high);
        self
    }
    /// Make the pin an input.
    // TRLC-LINKS: REQ-SDK-010
    pub fn into_input(self) -> Self {
        let p = self.port as usize;
        // SAFETY: as in `make_output`.
        regs()
            .dir(p)
            .modify(|r, w| unsafe { w.bits(r.bits() & !self.mask()) });
        self
    }
    /// Drive the level (output pins).
    // TRLC-LINKS: REQ-SDK-010
    pub fn write(&self, high: bool) {
        let p = self.port as usize;
        if high {
            // SAFETY: SET sets only the bits written as 1 (UM10562 Table 98).
            regs().set(p).write(|w| unsafe { w.bits(self.mask()) });
        } else {
            // SAFETY: CLR clears only the bits written as 1 (UM10562 Table 99).
            regs().clr(p).write(|w| unsafe { w.bits(self.mask()) });
        }
    }
    /// The pin level (PIN register; for outputs, the pin level as well, UM10562 Table 97).
    // TRLC-LINKS: REQ-SDK-010
    pub fn read(&self) -> bool {
        regs().pin(self.port as usize).read().bits() & self.mask() != 0
    }
    /// The level the output latch holds (SET reads back the output register, UM10562 Table 98).
    // TRLC-LINKS: REQ-SDK-010
    pub fn output_level(&self) -> bool {
        regs().set(self.port as usize).read().bits() & self.mask() != 0
    }
}

/// Read a whole port's PIN register.
// TRLC-LINKS: REQ-SDK-010
pub fn read_port(port: u8) -> u32 {
    regs().pin(port as usize).read().bits()
}

impl ErrorType for Pin {
    type Error = Infallible;
}

impl OutputPin for Pin {
    // TRLC-LINKS: REQ-SDK-010
    fn set_low(&mut self) -> Result<(), Infallible> {
        self.write(false);
        Ok(())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn set_high(&mut self) -> Result<(), Infallible> {
        self.write(true);
        Ok(())
    }
}

impl StatefulOutputPin for Pin {
    // TRLC-LINKS: REQ-SDK-010
    fn is_set_high(&mut self) -> Result<bool, Infallible> {
        Ok(self.output_level())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn is_set_low(&mut self) -> Result<bool, Infallible> {
        Ok(!self.output_level())
    }
}

impl InputPin for Pin {
    // TRLC-LINKS: REQ-SDK-010
    fn is_high(&mut self) -> Result<bool, Infallible> {
        Ok(self.read())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn is_low(&mut self) -> Result<bool, Infallible> {
        Ok(!self.read())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum Wrote {
        Level(Pin, bool),
        Output(Pin),
    }

    impl Port for Vec<Wrote> {
        fn level(&mut self, pin: Pin, high: bool) {
            self.push(Wrote::Level(pin, high));
        }
        fn make_output(&mut self, pin: Pin) {
            self.push(Wrote::Output(pin));
        }
    }

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn an_output_has_its_level_before_it_drives() {
        let pin = Pin::new(3, 7);
        for high in [false, true] {
            let mut wrote = Vec::new();
            start_output(&mut wrote, pin, high);
            assert_eq!(wrote, [Wrote::Level(pin, high), Wrote::Output(pin)]);
        }
    }
}
