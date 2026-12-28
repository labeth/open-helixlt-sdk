// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! Small drivers for the NXP LPC408x/407x (feature `lpc407x`, default) and LPC178x/177x
//! (feature `lpc178x`), the Helix LT panel controller families (spec 06 §1).
//!
//! Blocking, polled drivers on [`lpc40xx_pac`] with embedded-hal 1.0 traits where one fits:
//!
//! - [`clocks`]: IRC → PLL0 at 96 MHz (spec 06 §1.1), peripheral power
//! - [`iocon`]: pin configuration by port and pin number
//! - [`gpio`]: pins as `embedded_hal::digital` inputs and outputs
//! - [`uart`]: UART0 with the fractional divider, `embedded_hal_nb::serial` and blocking helpers
//! - [`i2c`]: I2C0 master, `embedded_hal::i2c::I2c`
//! - [`qt2120`]: AT42QT2120-compatible capacitive touch controller (spec 06 §5.2)
//! - [`pwm`]: PWM1 as six LED colour channels (spec 06 §6)
//! - [`delay`]: SysTick busy-wait delay, `embedded_hal::delay::DelayNs`
//! - [`input`]: switch debouncing with hold detection and quadrature decoding (spec 06 §4.2,
//!   §5.3), pure logic
//! - [`led_mux`]: LED modes, blinking and the six-slot multiplex schedule (spec 06 §4.3, §6), pure
//!   logic
//!
//! Register facts cite UM10562 (LPC408x/407x) or UM10470 (LPC178x/177x); where the two agree only
//! UM10562 is cited. Every register access through raw bits is marked with a SAFETY note: the
//! value is one the manual defines for that register.
#![cfg_attr(not(test), no_std)]

pub use lpc40xx_pac as pac;

pub mod clocks;
pub mod delay;
pub mod gpio;
pub mod i2c;
pub mod input;
pub mod iocon;
pub mod led_mux;
pub mod pwm;
pub mod qt2120;
pub mod uart;
