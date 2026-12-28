// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! I2C0 master, polled (UM10562 chapter 22: register overview Table 491, status codes of the
//! master transmitter and receiver modes Tables 507 and 508).
//!
//! Implements `embedded_hal::i2c::I2c` for 7-bit addresses. Each wait for the SI flag is bounded
//! by a poll budget so a stuck bus returns [`Error::Timeout`] instead of hanging.

use crate::pac;
use embedded_hal::i2c::{
    ErrorKind, ErrorType, I2c, NoAcknowledgeSource, Operation, SevenBitAddress,
};

// CONSET / CONCLR bits (UM10562 Tables 492, 493).
const AA: u32 = 1 << 2;
const SI: u32 = 1 << 3;
const STO: u32 = 1 << 4;
const STA: u32 = 1 << 5;
const I2EN: u32 = 1 << 6;

/// Master status codes (UM10562 Tables 507, 508).
pub mod status {
    pub const START: u8 = 0x08;
    pub const REPEATED_START: u8 = 0x10;
    pub const SLA_W_ACK: u8 = 0x18;
    pub const SLA_W_NACK: u8 = 0x20;
    pub const DATA_TX_ACK: u8 = 0x28;
    pub const DATA_TX_NACK: u8 = 0x30;
    pub const ARBITRATION_LOST: u8 = 0x38;
    pub const SLA_R_ACK: u8 = 0x40;
    pub const SLA_R_NACK: u8 = 0x48;
    pub const DATA_RX_ACK: u8 = 0x50;
    pub const DATA_RX_NACK: u8 = 0x58;
}

/// I2C errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Address not acknowledged.
    AddressNack,
    /// Data byte not acknowledged.
    DataNack,
    ArbitrationLost,
    /// Unexpected status code.
    Bus(u8),
    /// SI did not set within the poll budget.
    Timeout,
}

impl embedded_hal::i2c::Error for Error {
    // TRLC-LINKS: REQ-SDK-010
    fn kind(&self) -> ErrorKind {
        match self {
            Error::AddressNack => ErrorKind::NoAcknowledge(NoAcknowledgeSource::Address),
            Error::DataNack => ErrorKind::NoAcknowledge(NoAcknowledgeSource::Data),
            Error::ArbitrationLost => ErrorKind::ArbitrationLoss,
            Error::Bus(_) => ErrorKind::Bus,
            Error::Timeout => ErrorKind::Other,
        }
    }
}

/// SCL duty-cycle register value for `rate` at `pclk`, equal high and low halves:
/// rate = PCLK / (SCLH + SCLL) (UM10562 §22.8.11).
// TRLC-LINKS: REQ-SDK-010
pub const fn half_period(pclk: u32, rate: u32) -> u32 {
    pclk / rate / 2
}

/// I2C0 master.
pub struct I2c0 {
    i2c: pac::I2c0,
    budget: u32,
}

impl I2c0 {
    /// Enable the interface as master with SCLH = SCLL = `half` (spec 06 §5.2: 120 at 96 MHz for
    /// 400 kHz). The caller powers I2C0 (PCONP) and muxes SDA/SCL. `budget` bounds every wait for
    /// SI, in polls.
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "svd2rust `bits` writes of the cited register values"
    )]
    // TRLC-LINKS: REQ-SDK-010
    pub fn new(i2c: pac::I2c0, half: u32, budget: u32) -> Self {
        // SAFETY: SCLH/SCLL take 16-bit counts (UM10562 §22.8.11); CONCLR/CONSET take the
        // control bits of Tables 492 and 493.
        unsafe {
            i2c.sclh().write(|w| w.bits(half));
            i2c.scll().write(|w| w.bits(half));
            i2c.conclr().write(|w| w.bits(AA | SI | STA | I2EN));
            i2c.conset().write(|w| w.bits(I2EN));
        }
        Self { i2c, budget }
    }

    // TRLC-LINKS: REQ-SDK-010
    fn set(&self, bits: u32) {
        // SAFETY: CONSET control bits (UM10562 Table 492).
        self.i2c.conset().write(|w| unsafe { w.bits(bits) });
    }
    // TRLC-LINKS: REQ-SDK-010
    fn clr(&self, bits: u32) {
        // SAFETY: CONCLR control bits (UM10562 Table 493).
        self.i2c.conclr().write(|w| unsafe { w.bits(bits) });
    }

    /// Wait for SI and return the status code.
    // ENGMODEL-LINKS: STATE-SDK-HAL-I2C-WAIT, STATE-SDK-HAL-I2C-ERROR, TR-SDK-HAL-I2C-POLL, TR-SDK-HAL-I2C-TIMEOUT
    // ENGMODEL-LINKS: TR-SDK-HAL-I2C-ACKED, TR-SDK-HAL-I2C-NACKED, EVT-SDK-HAL-I2C-POLL, EVT-SDK-HAL-I2C-ACK
    // ENGMODEL-LINKS: EVT-SDK-HAL-I2C-NACK
    // TRLC-LINKS: REQ-SDK-131
    fn wait(&self) -> Result<u8, Error> {
        for _ in 0..self.budget {
            if self.i2c.conset().read().bits() & SI != 0 {
                return Ok(self.i2c.stat().read().bits() as u8);
            }
        }
        Err(Error::Timeout)
    }

    // TRLC-LINKS: REQ-SDK-010
    fn start(&self, repeated: bool) -> Result<(), Error> {
        self.set(STA);
        if repeated {
            self.clr(SI);
        }
        match self.wait()? {
            status::START | status::REPEATED_START => {
                self.clr(STA);
                Ok(())
            }
            status::ARBITRATION_LOST => Err(Error::ArbitrationLost),
            s => Err(Error::Bus(s)),
        }
    }

    // ENGMODEL-LINKS: STATE-SDK-HAL-I2C-BUSY, TR-SDK-HAL-I2C-NEXT, EVT-SDK-HAL-I2C-SEND
    // TRLC-LINKS: REQ-SDK-010
    fn send_byte(&self, b: u8) -> Result<u8, Error> {
        // SAFETY: DAT takes any byte.
        self.i2c.dat().write(|w| unsafe { w.bits(b as u32) });
        self.clr(SI);
        self.wait()
    }

    // TRLC-LINKS: REQ-SDK-131
    fn stop(&self) {
        self.set(STO);
        self.clr(SI);
        // STO clears when the STOP has been sent (UM10562 Table 492).
        for _ in 0..self.budget {
            if self.i2c.conset().read().bits() & STO == 0 {
                break;
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-010
    fn run(&mut self, addr: u8, ops: &mut [Operation<'_>]) -> Result<(), Error> {
        let mut first = true;
        let mut prev_read: Option<bool> = None;
        let n = ops.len();
        for i in 0..n {
            let is_read = matches!(ops[i], Operation::Read(_));
            // Adjacent reads form one run: only the run's last byte is NACKed.
            let next_is_read = matches!(ops.get(i + 1), Some(Operation::Read(_)));
            if prev_read != Some(is_read) {
                self.address(addr, is_read, !first)?;
                first = false;
            }
            match &mut ops[i] {
                Operation::Write(buf) => self.write_bytes(buf)?,
                Operation::Read(buf) => self.read_bytes(buf, !next_is_read)?,
            }
            prev_read = Some(is_read);
        }
        Ok(())
    }

    /// (Repeated) START, then SLA+W or SLA+R (UM10562 Tables 507, 508).
    // TRLC-LINKS: REQ-SDK-010
    fn address(&self, addr: u8, is_read: bool, repeated: bool) -> Result<(), Error> {
        self.start(repeated)?;
        let st = self.send_byte(addr << 1 | is_read as u8)?;
        match (is_read, st) {
            (false, status::SLA_W_ACK) | (true, status::SLA_R_ACK) => Ok(()),
            (_, status::SLA_W_NACK) | (_, status::SLA_R_NACK) => Err(Error::AddressNack),
            (_, status::ARBITRATION_LOST) => Err(Error::ArbitrationLost),
            (_, s) => Err(Error::Bus(s)),
        }
    }

    /// Master transmitter data phase (UM10562 Table 507).
    // TRLC-LINKS: REQ-SDK-010
    fn write_bytes(&self, buf: &[u8]) -> Result<(), Error> {
        for &b in buf.iter() {
            match self.send_byte(b)? {
                status::DATA_TX_ACK => {}
                status::DATA_TX_NACK => return Err(Error::DataNack),
                status::ARBITRATION_LOST => return Err(Error::ArbitrationLost),
                s => return Err(Error::Bus(s)),
            }
        }
        Ok(())
    }

    /// Master receiver data phase (UM10562 Table 508); `nack_last` NACKs the final byte.
    // TRLC-LINKS: REQ-SDK-010
    fn read_bytes(&self, buf: &mut [u8], nack_last: bool) -> Result<(), Error> {
        let len = buf.len();
        for (k, b) in buf.iter_mut().enumerate() {
            if k + 1 == len && nack_last {
                self.clr(AA); // NACK the last byte
            } else {
                self.set(AA);
            }
            self.clr(SI);
            *b = self.rx_byte()?;
        }
        Ok(())
    }

    /// Wait for a received byte and read it from DAT.
    // TRLC-LINKS: REQ-SDK-010
    fn rx_byte(&self) -> Result<u8, Error> {
        match self.wait()? {
            status::DATA_RX_ACK | status::DATA_RX_NACK => Ok(self.i2c.dat().read().bits() as u8),
            status::ARBITRATION_LOST => Err(Error::ArbitrationLost),
            s => Err(Error::Bus(s)),
        }
    }
}

impl ErrorType for I2c0 {
    type Error = Error;
}

impl I2c<SevenBitAddress> for I2c0 {
    // ENGMODEL-LINKS: SM-SDK-HAL-I2C, STATE-SDK-HAL-I2C-IDLE, TR-SDK-HAL-I2C-BEGIN, TR-SDK-HAL-I2C-DONE
    // ENGMODEL-LINKS: TR-SDK-HAL-I2C-ABORT, EVT-SDK-HAL-I2C-BEGIN, EVT-SDK-HAL-I2C-STOP
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-131
    fn transaction(&mut self, address: u8, operations: &mut [Operation<'_>]) -> Result<(), Error> {
        let r = self.run(address, operations);
        self.stop();
        r
    }
}

#[cfg(test)]
mod tests {
    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn spec_400khz() {
        // spec 06 §5.2: SCLH = SCLL = 120 at PCLK 96 MHz.
        assert_eq!(super::half_period(96_000_000, 400_000), 120);
    }
}
