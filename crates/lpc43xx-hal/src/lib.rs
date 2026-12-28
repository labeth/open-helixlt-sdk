// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! Small blocking drivers for the NXP LPC4350, for both cores (feature `m4` or `m0`).
//!
//! Design (ADR-SDK-HAL-BLOCKING): blocking embedded-hal 1.0 / embedded-io traits plus explicit
//! poll methods; no executor, no allocation. Every register value cites UM10503 rev 1.7. Pure
//! encoders (divisors, control words) are separated from register access and unit-tested on the
//! host.
//!
//! | module | peripheral |
//! |---|---|
//! | [`adc`] | ADC0/1 single conversions |
//! | [`clocks`] | CGU PLL1, base clocks, integer dividers; CCU branch clocks |
//! | [`scu`] | pin multiplexing (SFS registers) |
//! | [`gpio`] | GPIO ports, embedded-hal pins |
//! | [`uart`] | USART0/2/3, UART1 (16550-style) |
//! | [`ssp`] | SSP0/1 in SPI mode |
//! | [`gpdma`] | GPDMA channels and linked lists |
//! | [`sdmmc`] | SD/MMC controller and an eMMC driver |
//! | [`lcd`] | LCD controller (PL111-compatible) |
//! | [`i2s`] | I2S0/1 |
//! | [`timer`] | TIMER0..3 as a µs time base, `DelayNs` |
//! | [`time`] | time limits for waits on hardware |
//! | [`reset`] | RGU resets (M0APP hold/release), CREG inter-core events |
//! | [`mailbox`] | our M4↔M0 mailbox (ADR-SDK-MAILBOX) |
//! | [`usb`] | USB0 device controller (dQH/dTD, polled) |
//! | [`periph`] | take()-once ownership tokens, one per block |
#![cfg_attr(not(test), no_std)]

pub use lpc43xx_pac as pac;

pub mod adc;
pub mod clocks;
pub mod gpdma;
pub mod gpio;
pub mod i2s;
pub mod lcd;
pub mod mailbox;
pub mod periph;
pub mod reg;
pub mod reset;
pub mod scu;
pub mod sdmmc;
pub mod ssp;
pub mod time;
pub mod timer;
pub mod uart;
pub mod usb;
pub mod wwdt;
