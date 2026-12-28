// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! AT42QT2120-compatible 12-key capacitive touch controller on I2C (spec 06 §5.2; the register
//! numbers used are the ones spec 06 §5.2 gives: key status in 3 and 4, detect thresholds in
//! 0x10–0x1B).
//!
//! Bus use per spec 06 §5.2: a register write is START, address+W, register, value, STOP; a
//! register read is START, address+W, register, STOP, then START, address+R, one byte with NACK,
//! STOP. The driver waits `gap_us` between bus operations (spec: 500 µs).

use embedded_hal::delay::DelayNs;
use embedded_hal::digital::OutputPin;
use embedded_hal::i2c::I2c;

/// Registers (spec 06 §5.2).
pub mod reg {
    pub const KEY_STATUS_0_7: u8 = 3;
    pub const KEY_STATUS_8_11: u8 = 4;
    pub const DETECT_THRESHOLD_0: u8 = 0x10;
}

/// Default detect threshold written at start-up (spec 06 §5.2).
pub const DEFAULT_THRESHOLD: u8 = 0x14;

// TRLC-LINKS: REQ-SDK-010
pub struct Qt2120<I> {
    i2c: I,
    addr: u8,
    gap_us: u32,
}

impl<I: I2c> Qt2120<I> {
    // TRLC-LINKS: REQ-SDK-137
    pub fn new(i2c: I, addr: u8, gap_us: u32) -> Self {
        Self { i2c, addr, gap_us }
    }

    // TRLC-LINKS: REQ-SDK-137
    pub fn release(self) -> I {
        self.i2c
    }

    // TRLC-LINKS: REQ-SDK-137
    pub fn write_reg(&mut self, d: &mut impl DelayNs, r: u8, v: u8) -> Result<(), I::Error> {
        let res = self.i2c.write(self.addr, &[r, v]);
        d.delay_us(self.gap_us);
        res
    }

    // TRLC-LINKS: REQ-SDK-137
    pub fn read_reg(&mut self, d: &mut impl DelayNs, r: u8) -> Result<u8, I::Error> {
        self.i2c.write(self.addr, &[r])?;
        d.delay_us(self.gap_us);
        let mut b = [0u8];
        let res = self.i2c.read(self.addr, &mut b);
        d.delay_us(self.gap_us);
        res.map(|_| b[0])
    }

    /// Start-up of spec 06 §5.2: reset pulse high, low, high (≥ 10 µs each), read registers 0–4,
    /// write `threshold` to the detect thresholds of keys 0–11.
    // ENGMODEL-LINKS: IF-SDK-HAL-TOUCH, FLOW-SDK-HAL-PANEL-INPUT-AND-LEDS
    // TRLC-LINKS: REQ-SDK-132
    pub fn init<P: OutputPin>(
        &mut self,
        d: &mut impl DelayNs,
        reset: &mut P,
        threshold: u8,
    ) -> Result<(), I::Error> {
        let _ = reset.set_high();
        d.delay_us(10);
        let _ = reset.set_low();
        d.delay_us(10);
        let _ = reset.set_high();
        d.delay_us(10);
        for r in 0..=4 {
            self.read_reg(d, r)?;
        }
        for k in 0..12 {
            self.write_reg(d, reg::DETECT_THRESHOLD_0 + k, threshold)?;
        }
        Ok(())
    }

    /// K = reg4 · 256 + reg3 (spec 06 §5.2).
    // ENGMODEL-LINKS: IF-SDK-HAL-TOUCH, DO-SDK-HAL-TOUCH-KEYS
    // TRLC-LINKS: REQ-SDK-137
    pub fn read_keys(&mut self, d: &mut impl DelayNs) -> Result<u16, I::Error> {
        let lo = self.read_reg(d, reg::KEY_STATUS_0_7)?;
        let hi = self.read_reg(d, reg::KEY_STATUS_8_11)?;
        Ok((hi as u16) << 8 | lo as u16)
    }
}
