// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! GPIO ports (UM10503 ch. 18, Table 242): DIR, PIN, SET, CLR, NOT per port.
//!
//! Pins are runtime (port, bit) pairs; the SCU must have selected the GPIO function first.
use crate::pac;
use crate::reg::{rd, rmw, wr};
use core::convert::Infallible;

// TRLC-LINKS: REQ-SDK-010
fn port() -> &'static pac::gpio_port::RegisterBlock {
    // SAFETY: GPIO_PORT is a fixed MMIO block; SET/CLR/NOT writes are atomic per bit, DIR is
    // changed only during set-up.
    unsafe { &*pac::GpioPort::ptr() }
}

/// A GPIO pin GPIOn[m].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub port: u8,
    pub bit: u8,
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
        rmw(port().dir(pin.port as usize), 0, pin.mask());
    }
}

/// The level comes before the direction: the pin never drives the other level in between.
// TRLC-LINKS: REQ-SDK-010
fn start_output(port: &mut impl Port, pin: Pin, high: bool) {
    port.level(pin, high);
    port.make_output(pin);
}

impl Pin {
    // TRLC-LINKS: REQ-SDK-010
    pub const fn new(port: u8, bit: u8) -> Self {
        Self { port, bit }
    }
    // TRLC-LINKS: REQ-SDK-010
    const fn mask(&self) -> u32 {
        1 << self.bit
    }
    /// Make the pin an output, first setting its level (no glitch to the other level).
    // TRLC-LINKS: REQ-SDK-010
    pub fn into_output(self, high: bool) -> Output {
        start_output(&mut Registers, self, high);
        Output(self)
    }
    /// Make the pin an input.
    // TRLC-LINKS: REQ-SDK-010
    pub fn into_input(self) -> Input {
        rmw(port().dir(self.port as usize), self.mask(), 0);
        Input(self)
    }
    /// Drive level (SET/CLR registers, one write, no read-modify-write).
    // TRLC-LINKS: REQ-SDK-010
    pub fn write(&self, high: bool) {
        let p = port();
        if high {
            wr(p.set(self.port as usize), self.mask());
        } else {
            wr(p.clr(self.port as usize), self.mask());
        }
    }
    /// Pin level as read from PIN.
    // TRLC-LINKS: REQ-SDK-010
    pub fn read(&self) -> bool {
        rd(port().pin(self.port as usize)) & self.mask() != 0
    }
    /// Output latch level as read from SET (UM10503 GPIO SET: reading returns the output
    /// bits). For an output this is the driven level even when the pad's input buffer is off
    /// (SFS EZI = 0), where PIN reads 0 (UM10503 Table 188).
    // TRLC-LINKS: REQ-SDK-010
    pub fn output_level(&self) -> bool {
        rd(port().set(self.port as usize)) & self.mask() != 0
    }
    /// Toggle (NOT register).
    // TRLC-LINKS: REQ-SDK-010
    pub fn toggle(&self) {
        wr(port().not(self.port as usize), self.mask());
    }
    /// Whether DIR says output.
    // TRLC-LINKS: REQ-SDK-010
    pub fn is_output(&self) -> bool {
        rd(port().dir(self.port as usize)) & self.mask() != 0
    }
}

/// Output pin (embedded-hal).
#[derive(Debug)]
pub struct Output(pub Pin);
/// Input pin (embedded-hal).
#[derive(Debug)]
pub struct Input(pub Pin);

impl embedded_hal::digital::ErrorType for Output {
    type Error = Infallible;
}
impl embedded_hal::digital::OutputPin for Output {
    // TRLC-LINKS: REQ-SDK-010
    fn set_low(&mut self) -> Result<(), Infallible> {
        self.0.write(false);
        Ok(())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn set_high(&mut self) -> Result<(), Infallible> {
        self.0.write(true);
        Ok(())
    }
}
impl embedded_hal::digital::StatefulOutputPin for Output {
    // TRLC-LINKS: REQ-SDK-010
    fn is_set_high(&mut self) -> Result<bool, Infallible> {
        Ok(self.0.output_level())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn is_set_low(&mut self) -> Result<bool, Infallible> {
        Ok(!self.0.output_level())
    }
}
impl embedded_hal::digital::ErrorType for Input {
    type Error = Infallible;
}
impl embedded_hal::digital::InputPin for Input {
    // TRLC-LINKS: REQ-SDK-010
    fn is_high(&mut self) -> Result<bool, Infallible> {
        Ok(self.0.read())
    }
    // TRLC-LINKS: REQ-SDK-010
    fn is_low(&mut self) -> Result<bool, Infallible> {
        Ok(!self.0.read())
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
