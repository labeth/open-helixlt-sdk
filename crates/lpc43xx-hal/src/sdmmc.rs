// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! SD/MMC controller (UM10503 ch. 21) and an eMMC driver (JEDEC eMMC, spec 09 §1).
//!
//! The eMMC logic ([`Emmc`]) runs over the [`SdHost`] trait, so its command sequence and the
//! addressing rule are unit-tested on the host with a fake card; [`Sdmmc`] implements the trait
//! on the controller with programmed I/O through the data FIFO.
//!
//! Addressing rule (JEDEC eMMC, OCR bits 30..29): a device that answers CMD1 with access mode
//! `10b` (sector mode, devices above 2 GB) takes block numbers as data addresses; a device
//! answering `00b` (byte mode) takes byte addresses, i.e. block number × 512. The host offers
//! sector mode in its CMD1 argument.
//!
//! Every wait has a limit in time ([`limit`]), and so has every operation of [`Emmc`] as a
//! whole: a dead card, a card stuck busy or a dead controller ends in an error, never in a hang.
use crate::pac;
use crate::reg::{rd, wr};
use crate::time::Deadline;

/// Time limits, µs, beside those of the card ([`Limits`]). A transfer of up to 64 sectors ends within `OP + ABORT`, 2 s.
pub mod limit {
    /// The controller takes a command, resets itself or its FIFO.
    pub const CONTROLLER: u32 = 20_000;
    /// Command sent and response received (at 400 kHz with the initialisation clocks < 1 ms).
    pub const RESPONSE: u32 = 20_000;
    /// A read or write of up to `OP_SECTORS` sectors, all steps together.
    pub const OP: u32 = 1_500_000;
    pub const OP_SECTORS: u32 = 64;
    /// More for each further sector (1 MB/s; one data line at 12 MHz moves 1.5 MB/s).
    pub const OP_PER_SECTOR: u32 = 500;
    /// Return to the transfer state after a failure.
    pub const ABORT: u32 = 500_000;
    /// The whole bring-up.
    pub const INIT: u32 = 2_000_000;
}

/// Response type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resp {
    None,
    /// 48-bit with CRC (R1, R6, R7).
    R1,
    /// R1 then busy on DAT0.
    R1b,
    /// 136-bit (R2).
    R2,
    /// 48-bit without CRC (R3: OCR).
    R3,
}

/// Data phase of a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Data {
    None,
    /// Read `blocks` blocks of `block_len` bytes.
    Read {
        blocks: u32,
        block_len: u32,
    },
    Write {
        blocks: u32,
        block_len: u32,
    },
}

/// One command: index, argument, response type, data phase, and whether the controller sends
/// the 80-clock initialisation sequence first (CMD0 at power-up).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    pub index: u8,
    pub arg: u32,
    pub resp: Resp,
    pub data: Data,
    pub init: bool,
}

impl Command {
    /// A command without data phase or initialisation sequence.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn new(index: u8, arg: u32, resp: Resp) -> Self {
        Self {
            index,
            arg,
            resp,
            data: Data::None,
            init: false,
        }
    }
    /// The same command with a data phase.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn with_data(self, data: Data) -> Self {
        Self { data, ..self }
    }
    /// The same command preceded by the initialisation sequence.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn with_init(self) -> Self {
        Self { init: true, ..self }
    }
}

/// Errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Timeout,
    Crc,
    ResponseError,
    DataError,
    /// An SD card answered: the board uses MMC only (spec 09 §1).
    NotMmc,
    /// CMD1 never reported power-up complete.
    InitTimeout,
    /// Card status reported an error.
    CardStatus(u32),
    /// Write refused by the caller's policy.
    WriteNotAllowed,
    /// The last bring-up failed: how the card is addressed is not known.
    NotReady,
}

/// What the eMMC driver needs from a host controller.
pub trait SdHost {
    fn set_clock(&mut self, hz: u32);
    /// 1, 4 or 8.
    fn set_bus_width(&mut self, bits: u8);
    /// Issue a command; returns the response words (resp[0] = bits 31..0, for R2 resp[3] =
    /// bits 127..96). For a data command, the data phase is then done with `read`/`write`.
    fn command(&mut self, c: Command) -> Result<[u32; 4], Error>;
    fn read(&mut self, buf: &mut [u8]) -> Result<(), Error>;
    fn write(&mut self, buf: &[u8]) -> Result<(), Error>;
    /// Take the longest waits of the card that was found. Default: they are not used.
    // TRLC-LINKS: REQ-SDK-125
    fn set_limits(&mut self, _limits: Limits) {}
    /// Return the controller to a clean state after a failed access: no transfer under way, no old
    /// data, no old error. Default: nothing.
    // TRLC-LINKS: REQ-SDK-107, REQ-SDK-544
    fn recover(&mut self) {}
    /// Start an operation that must end within `limit_us`: from then on every wait of the host
    /// ends at that time at the latest. Default: no clock, no limit.
    // TRLC-LINKS: REQ-SDK-107
    fn begin(&mut self, _limit_us: u32) {}
    /// Whether the time of [`Self::begin`] is over.
    // TRLC-LINKS: REQ-SDK-107
    fn expired(&self) -> bool {
        false
    }
}

/// Shortest limit of a wait for the card. An assumption of this driver: no card's own figure was seen
/// for its worst case, and to give up too early loses data that the card would still have taken.
pub const MIN_WAIT_US: u32 = 500_000;
/// How long the card may take, in microseconds without any progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Until the next data of a read.
    pub read_us: u32,
    /// Busy after a write, a stop or a switch.
    pub busy_us: u32,
}

/// The longest wait, whatever the card's figures say: no access takes longer as a whole.
const MAX_WAIT_US: u32 = limit::OP;

impl Limits {
    /// Before the card has told its figures, and for a card that gives none.
    pub const ASSUMED: Self = Self {
        read_us: MIN_WAIT_US,
        busy_us: MIN_WAIT_US,
    };

    /// From the card's CSD (JEDEC eMMC): ten times the typical read access time TAAC + 100 x NSAC
    /// clocks, for a write times 2 to the R2W_FACTOR; never below [`Limits::ASSUMED`] nor above
    /// 1.5 s. `csd[3]` holds bits 127..96.
    // TRLC-LINKS: REQ-SDK-125, REQ-SDK-544
    pub fn from_csd(csd: [u32; 4], clock_hz: u32) -> Self {
        // TAAC bits 6..3 in tenths, bits 2..0 a power of ten of nanoseconds
        const TENTHS: [u64; 16] = [
            0, 10, 12, 13, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60, 70, 80,
        ];
        let [low, _, _, high] = csd;
        let taac = u64::from(high >> 16);
        let taac_ns = TENTHS[(taac >> 3 & 0xF) as usize] * 10u64.pow(taac as u32 & 7) / 10;
        let nsac_clocks = 100 * u64::from(high >> 8 & 0xFF);
        let typical_ns = taac_ns + nsac_clocks * 1_000_000_000 / u64::from(clock_hz);
        let read = typical_ns.div_ceil(100);
        let limit = |us: u64| {
            u32::try_from(us)
                .unwrap_or(MAX_WAIT_US)
                .clamp(MIN_WAIT_US, MAX_WAIT_US)
        };
        Self {
            read_us: limit(read),
            busy_us: limit(read << (low >> 26 & 7)),
        }
    }
}

/// CMD1 argument: sector mode, 2.7–3.6 V and 1.70–1.95 V (JEDEC OCR).
pub const CMD1_ARG: u32 = 0x40FF_8080;
/// OCR bit 31: power-up complete; bits 30..29: access mode.
pub const OCR_READY: u32 = 1 << 31;
pub const OCR_SECTOR_MODE: u32 = 1 << 30;
/// Relative card address assigned with CMD3 (spec 09 §1: 1).
pub const RCA: u32 = 1;
/// CMD6 SWITCH arguments of spec 09 §1.
pub const SWITCH_HS_TIMING: u32 = 0x03B9_0100;
pub const SWITCH_BUS_WIDTH_8: u32 = 0x03B7_0200;
/// Bus clocks (spec 09 §1).
pub const IDENT_HZ: u32 = 400_000;
pub const RUN_HZ: u32 = 51_000_000;
/// Clock of the fallback bus, within the 20 MHz every MMC takes after its identification.
pub const SLOW_HZ: u32 = 12_000_000;
/// EXT_CSD SEC_COUNT bytes 215..212 (JEDEC).
pub const EXT_CSD_SEC_COUNT: usize = 212;
/// Card status error bits (JEDEC eMMC device status): 31..26 address/length/erase/WP errors,
/// 24 LOCK_UNLOCK_FAILED, 23 COM_CRC_ERROR, 22 ILLEGAL_COMMAND, 21 DEVICE_ECC_FAILED,
/// 20 CC_ERROR, 19 ERROR, 16 CID/CSD_OVERWRITE, 15 WP_ERASE_SKIP, 7 SWITCH_ERROR.
pub const R1_ERRORS: u32 = 0xFDF9_8080;

/// Card status CURRENT_STATE (bits 12..9, JEDEC): waits for the next access, sends, receives.
const STATE_TRAN: u32 = 4;
const STATE_DATA: u32 = 5;
const STATE_RCV: u32 = 6;

// TRLC-LINKS: REQ-SDK-107, REQ-SDK-543
const fn card_state(status: u32) -> u32 {
    status >> 9 & 0xF
}

/// Card addressing mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Addressing {
    Byte,
    Sector,
}

impl Addressing {
    // TRLC-LINKS: REQ-SDK-106
    pub const fn from_ocr(ocr: u32) -> Self {
        if ocr & (3 << 29) == OCR_SECTOR_MODE {
            Addressing::Sector
        } else {
            Addressing::Byte
        }
    }
    /// Data address argument for block `lba`.
    // TRLC-LINKS: REQ-SDK-106
    pub const fn arg(&self, lba: u32) -> u32 {
        match self {
            Addressing::Sector => lba,
            Addressing::Byte => lba * 512,
        }
    }
}

/// How the card is driven after the bring-up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    /// 8 data lines, high speed, [`RUN_HZ`] (spec 09 §1).
    Fast,
    /// One data line, [`SLOW_HZ`], no CMD6: a fallback when the fast bus gives errors.
    Slow,
}

/// Information gathered at initialisation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardInfo {
    pub ocr: u32,
    pub cid: [u32; 4],
    pub csd: [u32; 4],
    pub addressing: Addressing,
    /// EXT_CSD SEC_COUNT (sectors).
    pub sectors: u32,
}

/// eMMC driver over any [`SdHost`].
pub struct Emmc<H: SdHost> {
    pub host: H,
    pub info: Option<CardInfo>,
}

impl<H: SdHost> Emmc<H> {
    // ENGMODEL-LINKS: SM-SDK-HAL-EMMC, STATE-SDK-HAL-EMMC-UNINIT
    // TRLC-LINKS: REQ-SDK-104
    pub fn new(host: H) -> Self {
        Self { host, info: None }
    }

    // TRLC-LINKS: REQ-SDK-104
    fn check_r1(r: [u32; 4]) -> Result<u32, Error> {
        if r[0] & R1_ERRORS != 0 {
            Err(Error::CardStatus(r[0]))
        } else {
            Ok(r[0])
        }
    }

    /// The bring-up of spec 09 §1 (MMC path). `max_cmd1` bounds the CMD1 busy loop.
    // TRLC-LINKS: REQ-SDK-104, REQ-SDK-105
    pub fn init(&mut self, max_cmd1: u32) -> Result<CardInfo, Error> {
        self.init_bus(max_cmd1, Bus::Fast)
    }

    /// [`Emmc::init`] with a choice of the bus afterwards. May be called again at any time.
    // ENGMODEL-LINKS: STATE-SDK-HAL-EMMC-PROBE, STATE-SDK-HAL-EMMC-IDENT, STATE-SDK-HAL-EMMC-CONFIG, STATE-SDK-HAL-EMMC-TRANSFER
    // ENGMODEL-LINKS: STATE-SDK-HAL-EMMC-FAILED, TR-SDK-HAL-EMMC-START, TR-SDK-HAL-EMMC-RETRY, TR-SDK-HAL-EMMC-PROBE-ERROR
    // ENGMODEL-LINKS: TR-SDK-HAL-EMMC-IDENT-ERROR, TR-SDK-HAL-EMMC-CONFIGURED, TR-SDK-HAL-EMMC-CONFIG-ERROR, EVT-SDK-HAL-EMMC-INIT
    // ENGMODEL-LINKS: EVT-SDK-HAL-EMMC-CMD-ERROR, EVT-SDK-HAL-EMMC-CONFIG-DONE, IF-SDK-HAL-EMMC, FLOW-SDK-HAL-EMMC-BLOCK-IO
    // ENGMODEL-LINKS: DO-SDK-HAL-EMMC-BLOCK
    // TRLC-LINKS: REQ-SDK-104, REQ-SDK-105
    pub fn init_bus(&mut self, max_cmd1: u32, bus: Bus) -> Result<CardInfo, Error> {
        let h = &mut self.host;
        self.info = None;
        h.begin(limit::INIT);
        h.set_limits(Limits::ASSUMED);
        h.recover();
        h.set_bus_width(1);
        h.set_clock(IDENT_HZ);
        h.command(Command::new(0, 0, Resp::None).with_init())?;
        // CMD8 with 0x1AA is SD's SEND_IF_COND; an MMC does not answer it in idle state.
        Self::expect_no_answer(h, Command::new(8, 0x1AA, Resp::R1))?;
        // CMD55 (APP_CMD): answered only by SD cards.
        Self::expect_no_answer(h, Command::new(55, 0, Resp::R1))?;
        h.command(Command::new(0, 0, Resp::None))?;
        let ocr = Self::wait_ready(h, max_cmd1)?;
        let cid = h.command(Command::new(2, 0, Resp::R2))?;
        Self::check_r1(h.command(Command::new(3, RCA << 16, Resp::R1))?)?;
        let csd = h.command(Command::new(9, RCA << 16, Resp::R2))?;
        let hz = if bus == Bus::Fast { RUN_HZ } else { SLOW_HZ };
        h.set_limits(Limits::from_csd(csd, hz));
        Self::check_r1(h.command(Command::new(7, RCA << 16, Resp::R1b))?)?;
        let sectors = Self::ext_csd_sectors(h)?;
        if bus == Bus::Fast {
            Self::check_r1(h.command(Command::new(6, SWITCH_HS_TIMING, Resp::R1b))?)?;
            Self::check_r1(h.command(Command::new(6, SWITCH_BUS_WIDTH_8, Resp::R1b))?)?;
            h.set_bus_width(8);
        }
        h.set_clock(hz);
        Self::check_r1(h.command(Command::new(16, 512, Resp::R1))?)?;
        let info = CardInfo {
            ocr,
            cid,
            csd,
            addressing: Addressing::from_ocr(ocr),
            sectors,
        };
        self.info = Some(info);
        Ok(info)
    }

    /// A command only SD cards answer: an answer is `NotMmc`, a timeout is the MMC case.
    // ENGMODEL-LINKS: TR-SDK-HAL-EMMC-SD, TR-SDK-HAL-EMMC-MMC, EVT-SDK-HAL-EMMC-SD-ANSWER, EVT-SDK-HAL-EMMC-SD-SILENT
    // TRLC-LINKS: REQ-SDK-105
    fn expect_no_answer(h: &mut H, c: Command) -> Result<(), Error> {
        match h.command(c) {
            Ok(_) => Err(Error::NotMmc),
            Err(Error::Timeout) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// CMD1 until the OCR reports power-up complete, at most `max_cmd1` times and within the
    /// time of the bring-up; the final OCR.
    // ENGMODEL-LINKS: TR-SDK-HAL-EMMC-BUSY, TR-SDK-HAL-EMMC-TIMEOUT, TR-SDK-HAL-EMMC-READY, EVT-SDK-HAL-EMMC-CMD1-BUSY
    // ENGMODEL-LINKS: EVT-SDK-HAL-EMMC-CMD1-READY
    // TRLC-LINKS: REQ-SDK-104
    fn wait_ready(h: &mut H, max_cmd1: u32) -> Result<u32, Error> {
        for _ in 0..max_cmd1 {
            let ocr = h.command(Command::new(1, CMD1_ARG, Resp::R3))?[0];
            if ocr & OCR_READY != 0 {
                return Ok(ocr);
            }
            if h.expired() {
                break;
            }
        }
        Err(Error::InitTimeout)
    }

    /// CMD8 SEND_EXT_CSD and its SEC_COUNT field.
    // TRLC-LINKS: REQ-SDK-104
    fn ext_csd_sectors(h: &mut H) -> Result<u32, Error> {
        let mut ext = [0u8; 512];
        Self::check_r1(
            h.command(Command::new(8, 0, Resp::R1).with_data(Data::Read {
                blocks: 1,
                block_len: 512,
            }))?,
        )?;
        h.read(&mut ext)?;
        Ok(u32::from_le_bytes([
            ext[EXT_CSD_SEC_COUNT],
            ext[EXT_CSD_SEC_COUNT + 1],
            ext[EXT_CSD_SEC_COUNT + 2],
            ext[EXT_CSD_SEC_COUNT + 3],
        ]))
    }

    /// The address of block `lba` in a command; none until the card is up.
    // TRLC-LINKS: REQ-SDK-106
    fn argument(&self, lba: u32) -> Result<u32, Error> {
        let i = self.info.ok_or(Error::NotReady)?;
        Ok(i.addressing.arg(lba))
    }

    /// Read `buf.len() / 512` blocks starting at `lba` (CMD17 or CMD18 + CMD12).
    // ENGMODEL-LINKS: TR-SDK-HAL-EMMC-IO, TR-SDK-HAL-EMMC-DATA-FAIL, EVT-SDK-HAL-EMMC-BLOCK-IO, EVT-SDK-HAL-EMMC-DATA-FAIL
    // ENGMODEL-LINKS: IF-SDK-HAL-EMMC, DO-SDK-HAL-EMMC-BLOCK
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-106, REQ-SDK-107
    pub fn read_blocks(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), Error> {
        assert!(buf.len().is_multiple_of(512) && !buf.is_empty());
        let blocks = (buf.len() / 512) as u32;
        let idx = if blocks == 1 { 17 } else { 18 };
        let c = Command::new(idx, self.argument(lba)?, Resp::R1).with_data(Data::Read {
            blocks,
            block_len: 512,
        });
        self.transfer(c, blocks, |h| h.read(buf))
    }

    /// One data transfer: command, data phase `phase`, CMD12 after several blocks, and the card's own
    /// verdict: an error found while it carried the access out stands only in the answer to the next
    /// command (JEDEC JESD84-A43 p. 61-62). Whatever step fails, also the answer to the first command
    /// (the card may have taken it), the card is returned to the transfer state and the first error is
    /// reported.
    // ENGMODEL-LINKS: TR-SDK-HAL-EMMC-DATA-FAIL, EVT-SDK-HAL-EMMC-DATA-FAIL
    // TRLC-LINKS: REQ-SDK-107, REQ-SDK-542, REQ-SDK-543, REQ-SDK-544
    fn transfer(
        &mut self,
        c: Command,
        blocks: u32,
        phase: impl FnOnce(&mut H) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.host.begin(op_limit(blocks));
        let r = Self::steps(&mut self.host, c, blocks, phase);
        if r.is_err() {
            // an access after a failed abort fails by itself
            let _ = self.abort();
        }
        r
    }

    // TRLC-LINKS: REQ-SDK-107
    fn steps(
        h: &mut H,
        c: Command,
        blocks: u32,
        phase: impl FnOnce(&mut H) -> Result<(), Error>,
    ) -> Result<(), Error> {
        Self::check_r1(h.command(c)?)?;
        phase(h)?;
        if blocks > 1 {
            Self::check_r1(h.command(STOP)?)?;
        }
        Self::settled(h, false)
    }

    /// Ask for the card's status (CMD13) until it shows the transfer state and no error; an error ends
    /// the question at once. With `stop`, for a card after a failure, errors are old ones, which the
    /// answer clears, and a card still in the data or receive state gets another CMD12 (the first one
    /// may have been lost).
    // TRLC-LINKS: REQ-SDK-107, REQ-SDK-543, REQ-SDK-544
    fn settled(h: &mut H, stop: bool) -> Result<(), Error> {
        for _ in 0..MAX_STATUS_POLLS {
            let status = h.command(SEND_STATUS).and_then(Self::check_r1);
            match status.map(card_state) {
                Ok(STATE_TRAN) => return Ok(()),
                Ok(STATE_DATA | STATE_RCV) if stop => {
                    let _ = h.command(STOP);
                }
                Err(e) if !stop => return Err(e),
                _ => {}
            }
            if h.expired() {
                break;
            }
        }
        Err(Error::Timeout)
    }

    /// After a failed transfer: reset the controller side, stop what the card may still be doing
    /// (CMD12, JEDEC: required to leave the data/rcv state) and wait until it reports the transfer
    /// state again, so that later commands work. An error when it does not come back within
    /// [`limit::ABORT`].
    // ENGMODEL-LINKS: STATE-SDK-HAL-EMMC-RECOVERING, TR-SDK-HAL-EMMC-RECOVERED, EVT-SDK-HAL-EMMC-ABORT-DONE
    // TRLC-LINKS: REQ-SDK-107, REQ-SDK-544
    pub fn abort(&mut self) -> Result<(), Error> {
        self.host.begin(limit::ABORT);
        self.host.recover();
        // a card that already waits for an access does not answer this, and reports it afterwards
        let _ = self.host.command(STOP);
        Self::settled(&mut self.host, true)
    }

    /// Write blocks (CMD24 or CMD25 + CMD12). `Ok` means that the card itself said so after it
    /// programmed them; after an error the content of these blocks is unknown, and the same call may be
    /// made again. The board policy (BSP) decides whether a caller may reach this; the HAL itself does
    /// not restrict addresses.
    // ENGMODEL-LINKS: IF-SDK-HAL-EMMC, DO-SDK-HAL-EMMC-BLOCK
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-106, REQ-SDK-107
    pub fn write_blocks(&mut self, lba: u32, buf: &[u8]) -> Result<(), Error> {
        assert!(buf.len().is_multiple_of(512) && !buf.is_empty());
        let blocks = (buf.len() / 512) as u32;
        let idx = if blocks == 1 { 24 } else { 25 };
        let c = Command::new(idx, self.argument(lba)?, Resp::R1).with_data(Data::Write {
            blocks,
            block_len: 512,
        });
        self.transfer(c, blocks, |h| h.write(buf))
    }
}

/// CMD12: stop the transfer.
const STOP: Command = Command::new(12, 0, Resp::R1b);
/// CMD13: the status of the selected card.
const SEND_STATUS: Command = Command::new(13, RCA << 16, Resp::R1);
/// Bound of the CMD13 loop for a host without a clock.
const MAX_STATUS_POLLS: u32 = 1_000_000;

/// Time for a transfer of `blocks` sectors, all steps together.
// TRLC-LINKS: REQ-SDK-107
pub const fn op_limit(blocks: u32) -> u32 {
    limit::OP.saturating_add(
        blocks
            .saturating_sub(limit::OP_SECTORS)
            .saturating_mul(limit::OP_PER_SECTOR),
    )
}

// ------------------------------------------------------------------ controller

/// CMD register bits (UM10503 Table 365).
pub mod cmd {
    pub const RESPONSE_EXPECT: u32 = 1 << 6;
    pub const RESPONSE_LONG: u32 = 1 << 7;
    pub const CHECK_CRC: u32 = 1 << 8;
    pub const DATA_EXPECTED: u32 = 1 << 9;
    pub const WRITE: u32 = 1 << 10;
    pub const WAIT_PRVDATA: u32 = 1 << 13;
    pub const STOP_ABORT: u32 = 1 << 14;
    pub const SEND_INIT: u32 = 1 << 15;
    pub const UPDATE_CLOCK_ONLY: u32 = 1 << 21;
    pub const START: u32 = 1 << 31;
}

/// RINTSTS bits (UM10503 Table 371).
pub mod int {
    pub const RE: u32 = 1 << 1;
    pub const CDONE: u32 = 1 << 2;
    pub const DTO: u32 = 1 << 3;
    pub const TXDR: u32 = 1 << 4;
    pub const RXDR: u32 = 1 << 5;
    pub const RCRC: u32 = 1 << 6;
    pub const DCRC: u32 = 1 << 7;
    pub const RTO: u32 = 1 << 8;
    pub const DRTO: u32 = 1 << 9;
    pub const HTO: u32 = 1 << 10;
    pub const FRUN: u32 = 1 << 11;
    pub const SBE: u32 = 1 << 13;
    pub const EBE: u32 = 1 << 15;
    pub const DATA_ERRORS: u32 = DCRC | DRTO | HTO | FRUN | SBE | EBE;
}

/// STATUS bits (UM10503 Table 372).
pub const STATUS_DATA_BUSY: u32 = 1 << 9;
pub const STATUS_FIFO_COUNT_SHIFT: u32 = 17;

/// CMD register value for a command (the argument goes to CMDARG). CMD12 and the status command
/// must not wait for the end of the data transfer they are meant to stop or to ask about.
// TRLC-LINKS: REQ-SDK-010
pub const fn cmd_word(c: Command) -> u32 {
    let r = match c.resp {
        Resp::None => 0,
        Resp::R1 | Resp::R1b => cmd::RESPONSE_EXPECT | cmd::CHECK_CRC,
        Resp::R2 => cmd::RESPONSE_EXPECT | cmd::RESPONSE_LONG | cmd::CHECK_CRC,
        Resp::R3 => cmd::RESPONSE_EXPECT,
    };
    let d = match c.data {
        Data::None => 0,
        Data::Read { .. } => cmd::DATA_EXPECTED,
        Data::Write { .. } => cmd::DATA_EXPECTED | cmd::WRITE,
    };
    let order = match c.index {
        12 => cmd::STOP_ABORT,
        13 => 0,
        _ => cmd::WAIT_PRVDATA,
    };
    cmd::START | order | (c.index as u32 & 0x3F) | r | d | if c.init { cmd::SEND_INIT } else { 0 }
}

/// CLKDIV divider n for `hz` from `base` (card clock = base / 2n, n = 0 bypass), never faster
/// than requested.
// TRLC-LINKS: REQ-SDK-010
pub const fn clk_divider(base: u32, hz: u32) -> u32 {
    if hz >= base {
        0
    } else {
        let n = base.div_ceil(2 * hz);
        if n > 255 {
            255
        } else {
            n
        }
    }
}

/// The registers the driver uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reg {
    Ctrl,
    Pwren,
    Clkdiv,
    Clksrc,
    Clkena,
    Tmout,
    Ctype,
    Blksiz,
    Bytcnt,
    Intmask,
    Cmdarg,
    Cmd,
    Resp0,
    Resp1,
    Resp2,
    Resp3,
    Rintsts,
    Status,
    /// The data FIFO: a read pops one word, a write pushes one.
    Data,
}

/// Access to the controller's registers: [`Mmio`], or a model of the controller in a test.
pub trait Regs {
    fn rd(&self, r: Reg) -> u32;
    fn wr(&self, r: Reg, v: u32);
}

/// The registers of the chip (UM10503 Table 353).
pub struct Mmio(&'static pac::sdmmc::RegisterBlock);

impl core::fmt::Debug for Mmio {
    /// The name only: reading the registers has effects.
    // TRLC-LINKS: REQ-SDK-010
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Mmio")
    }
}

macro_rules! at {
    ($rb:expr, $r:expr, $f:ident $(, $v:expr)?) => {
        match $r {
            Reg::Ctrl => $f($rb.ctrl() $(, $v)?),
            Reg::Pwren => $f($rb.pwren() $(, $v)?),
            Reg::Clkdiv => $f($rb.clkdiv() $(, $v)?),
            Reg::Clksrc => $f($rb.clksrc() $(, $v)?),
            Reg::Clkena => $f($rb.clkena() $(, $v)?),
            Reg::Tmout => $f($rb.tmout() $(, $v)?),
            Reg::Ctype => $f($rb.ctype() $(, $v)?),
            Reg::Blksiz => $f($rb.blksiz() $(, $v)?),
            Reg::Bytcnt => $f($rb.bytcnt() $(, $v)?),
            Reg::Intmask => $f($rb.intmask() $(, $v)?),
            Reg::Cmdarg => $f($rb.cmdarg() $(, $v)?),
            Reg::Cmd => $f($rb.cmd() $(, $v)?),
            Reg::Resp0 => $f($rb.resp0() $(, $v)?),
            Reg::Resp1 => $f($rb.resp1() $(, $v)?),
            Reg::Resp2 => $f($rb.resp2() $(, $v)?),
            Reg::Resp3 => $f($rb.resp3() $(, $v)?),
            Reg::Rintsts => $f($rb.rintsts() $(, $v)?),
            Reg::Status => $f($rb.status() $(, $v)?),
            Reg::Data => $f($rb.data() $(, $v)?),
        }
    };
}

impl Regs for Mmio {
    // TRLC-LINKS: REQ-SDK-010
    #[inline(always)]
    fn rd(&self, r: Reg) -> u32 {
        at!(self.0, r, rd)
    }
    // TRLC-LINKS: REQ-SDK-010
    #[inline(always)]
    fn wr(&self, r: Reg, v: u32) {
        at!(self.0, r, wr, v);
    }
}

/// CTRL reset bits (UM10503 Table 354), all self-clearing.
const CTRL_CONTROLLER_RESET: u32 = 1 << 0;
const CTRL_FIFO_RESET: u32 = 1 << 1;
const CTRL_DMA_RESET: u32 = 1 << 2;

/// The controller with programmed I/O.
pub struct Sdmmc<R: Regs = Mmio> {
    rb: R,
    base_hz: u32,
    /// The end of the operation in progress ([`SdHost::begin`]).
    op: Option<Deadline>,
    limits: Limits,
}

impl Sdmmc {
    /// Own the controller, reset it and power the card. `base_hz` is BASE_SDIO_CLK.
    // TRLC-LINKS: REQ-SDK-010
    pub fn own(_p: crate::periph::Sdmmc, base_hz: u32) -> Self {
        Self::mmio(base_hz)
    }
    /// [`Sdmmc::own`] without the token (marks it taken).
    // TRLC-LINKS: REQ-SDK-010
    pub fn new(base_hz: u32) -> Self {
        crate::periph::Sdmmc::mark();
        Self::mmio(base_hz)
    }
    // TRLC-LINKS: REQ-SDK-010
    fn mmio(base_hz: u32) -> Self {
        // SAFETY: fixed MMIO block owned by the caller (token or convention).
        Self::with_regs(Mmio(unsafe { &*pac::Sdmmc::ptr() }), base_hz)
    }
}

impl<R: Regs> Sdmmc<R> {
    /// Reset the controller behind `rb` and power the card. A controller that does not come out
    /// of its reset is noticed at the first command, which then times out.
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-107
    pub fn with_regs(rb: R, base_hz: u32) -> Self {
        let s = Self {
            rb,
            base_hz,
            op: None,
            limits: Limits::ASSUMED,
        };
        let _ = s.ctrl_reset(CTRL_CONTROLLER_RESET | CTRL_FIFO_RESET | CTRL_DMA_RESET);
        s.rb.wr(Reg::Pwren, 1);
        s.rb.wr(Reg::Intmask, 0);
        s.rb.wr(Reg::Rintsts, 0xFFFF_FFFF);
        s.rb.wr(Reg::Tmout, 0xFFFF_FFFF);
        s.rb.wr(Reg::Blksiz, 512);
        s
    }

    /// Wait until `done`, at most `us` and at most until the operation's own end.
    // TRLC-LINKS: REQ-SDK-107
    fn wait(&self, us: u32, mut done: impl FnMut() -> bool) -> Result<(), Error> {
        if done() {
            return Ok(());
        }
        let d = Deadline::after_us(us);
        while !d.passed() && !self.expired() {
            if done() {
                return Ok(());
            }
        }
        if done() {
            return Ok(());
        }
        Err(Error::Timeout)
    }

    // TRLC-LINKS: REQ-SDK-107
    fn ctrl_reset(&self, bits: u32) -> Result<(), Error> {
        self.rb.wr(Reg::Ctrl, bits);
        self.wait(limit::CONTROLLER, || self.rb.rd(Reg::Ctrl) & bits == 0)
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-107
    fn issue(&self, word: u32) -> Result<(), Error> {
        self.rb.wr(Reg::Cmd, word);
        self.wait(limit::CONTROLLER, || self.rb.rd(Reg::Cmd) & cmd::START == 0)
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-107
    fn wait_not_busy(&self) -> Result<(), Error> {
        self.wait(self.limits.busy_us, || {
            self.rb.rd(Reg::Status) & STATUS_DATA_BUSY == 0
        })
    }

    // TRLC-LINKS: REQ-SDK-010
    fn fifo_count(&self) -> u32 {
        (self.rb.rd(Reg::Status) >> STATUS_FIFO_COUNT_SHIFT) & 0x1FFF
    }

    /// For a data command: FIFO reset, block size and byte count.
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-107
    fn prepare_data(&self, data: Data) -> Result<(), Error> {
        if let Data::Read { blocks, block_len } | Data::Write { blocks, block_len } = data {
            self.ctrl_reset(CTRL_FIFO_RESET)?;
            self.rb.wr(Reg::Blksiz, block_len);
            self.rb.wr(Reg::Bytcnt, blocks * block_len);
        }
        Ok(())
    }

    /// Poll RINTSTS until command done; the RINTSTS value that showed it.
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-107
    fn wait_cdone(&self) -> Result<u32, Error> {
        let mut s = 0;
        self.wait(limit::RESPONSE, || {
            s = self.rb.rd(Reg::Rintsts);
            s & int::CDONE != 0
        })?;
        Ok(s)
    }

    /// Pop up to `avail` FIFO words into `buf` from byte `i` on; the new byte position.
    // TRLC-LINKS: REQ-SDK-010
    fn pop_words(&self, buf: &mut [u8], i: usize, avail: u32) -> usize {
        let (words, rest) = buf[i..].as_chunks_mut::<4>();
        let whole = words.len().min(avail as usize);
        for d in &mut words[..whole] {
            *d = self.rb.rd(Reg::Data).to_le_bytes();
        }
        let mut end = i + 4 * whole;
        if whole < avail as usize && !rest.is_empty() {
            let w = self.rb.rd(Reg::Data).to_le_bytes();
            rest.copy_from_slice(&w[..rest.len()]);
            end += rest.len();
        }
        end
    }

    /// Push the first (up to) four bytes of `rest` as one FIFO word; the bytes taken.
    // TRLC-LINKS: REQ-SDK-010
    fn push_word(&self, rest: &[u8]) -> usize {
        let mut w = [0u8; 4];
        let k = rest.len().min(4);
        w[..k].copy_from_slice(&rest[..k]);
        self.rb.wr(Reg::Data, u32::from_le_bytes(w));
        k
    }

    /// `Timeout` after the operation's end, however steadily the data still trickle.
    // TRLC-LINKS: REQ-SDK-107
    fn in_time(&self) -> Result<(), Error> {
        if self.expired() {
            return Err(Error::Timeout);
        }
        Ok(())
    }

    /// Whether RINTSTS shows a data error.
    // TRLC-LINKS: REQ-SDK-107
    fn data_ok(&self) -> Result<(), Error> {
        if self.rb.rd(Reg::Rintsts) & int::DATA_ERRORS != 0 {
            return Err(Error::DataError);
        }
        Ok(())
    }

    /// Wait for "data transfer over", then clear it. The CRC of the last block and the card's
    /// answer to it come after the last FIFO word, and DTO is set after a failed transfer too:
    /// the error bits decide.
    // TRLC-LINKS: REQ-SDK-107
    fn wait_dto(&self, limit_us: u32) -> Result<(), Error> {
        let mut s = 0;
        let r = self.wait(limit_us, || {
            s = self.rb.rd(Reg::Rintsts);
            s & (int::DTO | int::DATA_ERRORS) != 0
        });
        if s & int::DATA_ERRORS != 0 {
            return Err(Error::DataError);
        }
        r?;
        self.rb.wr(Reg::Rintsts, int::DTO);
        Ok(())
    }
}

/// Response errors in a RINTSTS value, in the order timeout, CRC, response error.
// TRLC-LINKS: REQ-SDK-010
const fn response_status(st: u32) -> Result<(), Error> {
    if st & int::RTO != 0 {
        return Err(Error::Timeout);
    }
    if st & int::RCRC != 0 {
        return Err(Error::Crc);
    }
    if st & int::RE != 0 {
        return Err(Error::ResponseError);
    }
    Ok(())
}

impl<R: Regs> SdHost for Sdmmc<R> {
    // TRLC-LINKS: REQ-SDK-107
    fn begin(&mut self, limit_us: u32) {
        self.op = Some(Deadline::after_us(limit_us));
    }

    // TRLC-LINKS: REQ-SDK-107
    fn expired(&self) -> bool {
        self.op.is_some_and(|d| d.passed())
    }

    // TRLC-LINKS: REQ-SDK-125
    fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
    }

    // TRLC-LINKS: REQ-SDK-010
    fn set_clock(&mut self, hz: u32) {
        let _ = self.wait_not_busy();
        self.rb.wr(Reg::Clkena, 0);
        let _ = self.issue(UPDATE_CLOCK);
        self.rb.wr(Reg::Clkdiv, clk_divider(self.base_hz, hz));
        self.rb.wr(Reg::Clksrc, 0);
        let _ = self.issue(UPDATE_CLOCK);
        self.rb.wr(Reg::Clkena, 1);
        let _ = self.issue(UPDATE_CLOCK);
    }

    /// Controller and FIFO reset (Table 354): the controller may still wait for the data of the
    /// failed transfer, and would then not take the next command. The card clock settings are
    /// registers and stay; they are handed to the card interface again.
    // TRLC-LINKS: REQ-SDK-107
    fn recover(&mut self) {
        let _ = self.ctrl_reset(CTRL_CONTROLLER_RESET | CTRL_FIFO_RESET);
        self.rb.wr(Reg::Rintsts, 0xFFFF_FFFF);
        let _ = self.issue(UPDATE_CLOCK & !cmd::WAIT_PRVDATA);
    }

    // TRLC-LINKS: REQ-SDK-010
    fn set_bus_width(&mut self, bits: u8) {
        // CTYPE: CARD_WIDTH0 bit 0 = 4-bit, CARD_WIDTH1 bit 16 = 8-bit (Table 360).
        self.rb.wr(
            Reg::Ctype,
            match bits {
                8 => 1 << 16,
                4 => 1,
                _ => 0,
            },
        );
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-107
    fn command(&mut self, c: Command) -> Result<[u32; 4], Error> {
        // The card takes the stop and the status command while it is busy (JEDEC eMMC).
        if !matches!(c.index, 12 | 13) {
            self.wait_not_busy()?;
        }
        self.rb.wr(Reg::Rintsts, 0xFFFF_FFFF);
        self.prepare_data(c.data)?;
        self.rb.wr(Reg::Cmdarg, c.arg);
        self.issue(cmd_word(c))?;
        let st = self.wait_cdone()?;
        self.rb.wr(Reg::Rintsts, int::CDONE);
        response_status(st)?;
        let r = [
            self.rb.rd(Reg::Resp0),
            self.rb.rd(Reg::Resp1),
            self.rb.rd(Reg::Resp2),
            self.rb.rd(Reg::Resp3),
        ];
        if c.resp == Resp::R1b {
            self.wait_not_busy()?;
        }
        Ok(r)
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-107
    fn read(&mut self, buf: &mut [u8]) -> Result<(), Error> {
        let mut i = 0;
        while i < buf.len() {
            self.data_ok()?;
            let mut avail = self.fifo_count();
            if avail == 0 {
                self.in_time()?;
                self.wait(self.limits.read_us, || {
                    avail = self.fifo_count();
                    avail != 0 || self.data_ok().is_err()
                })?;
                continue;
            }
            i = self.pop_words(buf, i, avail);
            self.rb.wr(Reg::Rintsts, int::RXDR);
        }
        self.wait_dto(self.limits.read_us)
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-107
    fn write(&mut self, buf: &[u8]) -> Result<(), Error> {
        // FIFO is 32 words deep (UM10503 ch. 21, FIFOTH reset: TX watermark 0); fill while
        // there is room.
        const FIFO_WORDS: u32 = 32;
        let mut i = 0;
        while i < buf.len() {
            self.data_ok()?;
            if self.fifo_count() >= FIFO_WORDS {
                self.in_time()?;
                self.wait(self.limits.busy_us, || {
                    self.fifo_count() < FIFO_WORDS || self.data_ok().is_err()
                })?;
                continue;
            }
            i += self.push_word(&buf[i..]);
        }
        self.wait_dto(self.limits.busy_us)?;
        self.wait_not_busy()
    }
}

/// CMD word that hands the clock registers to the card interface.
const UPDATE_CLOCK: u32 = cmd::START | cmd::UPDATE_CLOCK_ONLY | cmd::WAIT_PRVDATA;

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// R1 with CURRENT_STATE tran and READY_FOR_DATA.
    const OK: [u32; 4] = [0x900, 0, 0, 0];

    /// What goes wrong at the next access.
    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        /// A block arrives damaged.
        Data,
        /// The card takes the command, and its answer is disturbed.
        Answer,
        /// The card takes the data and cannot program it.
        Program,
        /// The card never comes back from programming.
        Stuck,
    }

    const TRAN: u32 = STATE_TRAN;
    const DATA: u32 = STATE_DATA;
    const RCV: u32 = STATE_RCV;
    /// The commands an operation of [`FakeCard`] may take.
    const COMMANDS: usize = 200;
    const PRG: u32 = 7;
    const ILLEGAL_COMMAND: u32 = 1 << 22;
    const ERROR: u32 = 1 << 19;

    /// A fake eMMC following the JEDEC state machine closely enough for the driver.
    struct FakeCard {
        state: u32,
        /// Error bits for the next answer (cleared by it).
        pending: u32,
        fault: Option<Fault>,
        recovered: u32,
        sector_mode: bool,
        cmd1_busy: u32,
        log: Vec<(u8, u32)>,
        mem: Vec<u8>,
        pending_data: Vec<u8>,
        write_addr: Option<usize>,
        clock: u32,
        width: u8,
        csd: [u32; 4],
        limits: Option<Limits>,
        /// Commands before the present operation.
        begun: usize,
    }

    impl FakeCard {
        fn new(sector_mode: bool) -> Self {
            Self {
                state: TRAN,
                pending: 0,
                fault: None,
                recovered: 0,
                sector_mode,
                cmd1_busy: 3,
                log: Vec::new(),
                mem: vec![0; 64 * 512],
                pending_data: Vec::new(),
                write_addr: None,
                clock: 0,
                width: 0,
                csd: OK,
                limits: None,
                begun: 0,
            }
        }
        fn byte_addr(&self, arg: u32) -> usize {
            if self.sector_mode {
                arg as usize * 512
            } else {
                arg as usize
            }
        }
        /// CMD1: busy for the first `cmd1_busy` tries, then ready.
        fn cmd1(&mut self) -> [u32; 4] {
            let mode = if self.sector_mode { OCR_SECTOR_MODE } else { 0 };
            if self.cmd1_busy > 0 {
                self.cmd1_busy -= 1;
                [0x00FF_8080 | mode, 0, 0, 0]
            } else {
                [OCR_READY | 0x00FF_8080 | mode, 0, 0, 0]
            }
        }
        /// CMD8 SEND_EXT_CSD: an EXT_CSD with SEC_COUNT 0x40_0000.
        fn send_ext_csd(&mut self) -> [u32; 4] {
            let mut ext = vec![0u8; 512];
            ext[212..216].copy_from_slice(&0x0040_0000u32.to_le_bytes());
            self.pending_data = ext;
            OK
        }
        /// The card status R1, with the state before the command.
        fn status(&mut self) -> [u32; 4] {
            let errors = core::mem::take(&mut self.pending);
            [errors | self.state << 9 | 1 << 8, 0, 0, 0]
        }
        fn illegal(&mut self) -> Result<[u32; 4], Error> {
            self.pending |= ILLEGAL_COMMAND;
            Err(Error::Timeout)
        }
        fn strikes(&mut self, f: Fault) -> bool {
            let hit = self.fault == Some(f);
            if hit {
                self.fault = None;
            }
            hit
        }
        /// CMD17, 18, 24, 25: only in the transfer state.
        fn start_access(&mut self, c: Command) -> Result<[u32; 4], Error> {
            if self.state != TRAN {
                return self.illegal();
            }
            let answer = self.status();
            if c.index < 24 {
                self.start_read(c);
                self.state = DATA;
            } else {
                self.write_addr = Some(self.byte_addr(c.arg));
                self.state = RCV;
            }
            if self.strikes(Fault::Answer) {
                return Err(Error::Crc);
            }
            Ok(answer)
        }
        /// CMD12: only while data moves.
        fn stop(&mut self) -> Result<[u32; 4], Error> {
            if self.state != DATA && self.state != RCV {
                return self.illegal();
            }
            let answer = self.status();
            self.state = TRAN;
            Ok(answer)
        }
        /// A single-block access ends by itself.
        fn data_done(&mut self, bytes: usize) {
            if bytes == 512 {
                self.state = TRAN;
            }
        }
        /// The indices of the last `n` commands, oldest first.
        fn last(&self, n: usize) -> Vec<u8> {
            self.log[self.log.len() - n..].iter().map(|c| c.0).collect()
        }
        /// CMD17/18: the addressed blocks become the pending read data.
        fn start_read(&mut self, c: Command) {
            let Data::Read { blocks, .. } = c.data else {
                panic!()
            };
            let a = self.byte_addr(c.arg);
            self.pending_data = self.mem[a..a + blocks as usize * 512].to_vec();
        }
        /// Commands without data: answered, not answered (SD-only), or illegal.
        fn no_data(index: u8) -> Result<[u32; 4], Error> {
            match index {
                0 | 2 | 3 | 6 | 7 | 9 | 16 => Ok(OK),
                8 | 55 => Err(Error::Timeout),
                _ => Err(Error::ResponseError),
            }
        }
    }

    impl SdHost for FakeCard {
        fn set_clock(&mut self, hz: u32) {
            self.clock = hz;
        }
        fn set_bus_width(&mut self, bits: u8) {
            self.width = bits;
        }
        fn command(&mut self, c: Command) -> Result<[u32; 4], Error> {
            self.log.push((c.index, c.arg));
            match c.index {
                1 => Ok(self.cmd1()),
                8 if c.arg != 0x1AA => Ok(self.send_ext_csd()),
                9 => Ok(self.csd),
                12 => self.stop(),
                13 => Ok(self.status()),
                17 | 18 | 24 | 25 => self.start_access(c),
                i => Self::no_data(i),
            }
        }
        fn read(&mut self, buf: &mut [u8]) -> Result<(), Error> {
            if self.strikes(Fault::Data) {
                return Err(Error::DataError);
            }
            buf.copy_from_slice(&self.pending_data[..buf.len()]);
            self.data_done(buf.len());
            Ok(())
        }
        fn write(&mut self, buf: &[u8]) -> Result<(), Error> {
            let a = self.write_addr.take().unwrap();
            if self.strikes(Fault::Data) {
                return Err(Error::DataError);
            }
            self.data_done(buf.len());
            if self.fault == Some(Fault::Stuck) {
                self.state = PRG;
            } else if self.strikes(Fault::Program) {
                self.pending |= ERROR;
            } else {
                self.mem[a..a + buf.len()].copy_from_slice(buf);
            }
            Ok(())
        }
        fn recover(&mut self) {
            self.recovered += 1;
        }
        /// Time is counted in commands.
        fn begin(&mut self, _: u32) {
            self.begun = self.log.len();
        }
        fn expired(&self) -> bool {
            self.log.len() - self.begun >= COMMANDS
        }
        fn set_limits(&mut self, limits: Limits) {
            self.limits = Some(limits);
        }
    }

    // TRLC-LINKS: REQ-SDK-125
    #[test]
    fn the_cards_own_figures_set_the_limits() {
        // TAAC: code 15 = 8.0 and 10 ms; NSAC 255; R2W_FACTOR 5
        let slow = [5 << 26, 0, 0, 0x7F << 16 | 0xFF << 8];
        // 10 x (80 ms + 25,500 clocks at 51 MHz = 0.5 ms), and 32 times that, which is cut
        let want = Limits {
            read_us: 805_000,
            busy_us: MAX_WAIT_US,
        };
        assert_eq!(Limits::from_csd(slow, RUN_HZ), want);
        // each figure alone counts
        let read = |high| Limits::from_csd([0, 0, 0, high], 1_000).read_us;
        assert_eq!(read(0x6F << 16), 600_000); // 6.0 x 10 ms
        assert_eq!(read(0x37 << 16), MIN_WAIT_US); // 2.5 x 10 ms: below the least
        let busy = Limits::from_csd([1 << 26, 0, 0, 0x6F << 16], RUN_HZ).busy_us;
        assert_eq!(busy, 1_200_000);
        assert_eq!(read(1 << 8), 1_000_000); // 100 clocks at 1 kHz
                                             // fast or silent cards get the least wait, not none
        for csd in [[0; 4], [0, 0, 0, 0x4F << 8], [7 << 26, 0, 0, 0]] {
            assert_eq!(Limits::from_csd(csd, RUN_HZ), Limits::ASSUMED);
        }
        // the bring-up hands them to the controller
        let mut card = FakeCard::new(true);
        card.csd = slow;
        let mut e = Emmc::new(card);
        e.init(100).unwrap();
        assert_eq!(e.host.limits, Some(want));
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-104
    #[test]
    fn init_sequence_spec09() {
        let mut e = Emmc::new(FakeCard::new(true));
        let info = e.init(100).unwrap();
        assert_eq!(
            (info.addressing, info.sectors),
            (Addressing::Sector, 0x0040_0000)
        );
        let cmds: Vec<u8> = e.host.log.iter().map(|c| c.0).collect();
        assert_eq!(cmds, [0, 8, 55, 0, 1, 1, 1, 1, 2, 3, 9, 7, 8, 6, 6, 16]);
        let log = &e.host.log;
        assert!(log.contains(&(6, SWITCH_HS_TIMING)) && log.contains(&(6, SWITCH_BUS_WIDTH_8)));
        assert_eq!(e.host.log[9], (3, 1 << 16));
        assert_eq!((e.host.clock, e.host.width), (RUN_HZ, 8));
    }

    // TRLC-LINKS: REQ-SDK-104
    #[test]
    fn slow_bus_after_a_fast_one() {
        let mut e = Emmc::new(FakeCard::new(true));
        e.init(100).unwrap();
        e.host.log.clear();
        e.init_bus(100, Bus::Slow).unwrap();
        assert!(e.host.log.iter().all(|c| c.0 != 6));
        assert_eq!((e.host.clock, e.host.width), (SLOW_HZ, 1));
    }

    // TRLC-LINKS: REQ-SDK-106
    #[test]
    fn addressing_rule() {
        for sector in [true, false] {
            let mut e = Emmc::new(FakeCard::new(sector));
            e.init(100).unwrap();
            let data: Vec<u8> = (0..=255).cycle().take(1024).collect();
            e.write_blocks(5, &data).unwrap();
            let arg = e.host.log.iter().rev().find(|c| c.0 == 25).unwrap().1;
            assert_eq!(arg, if sector { 5 } else { 5 * 512 });
            let mut back = vec![0u8; 1024];
            e.read_blocks(5, &mut back).unwrap();
            assert_eq!(back, data);
            assert_eq!(&e.host.mem[5 * 512..7 * 512], &data[..]);
        }
    }

    /// A card that is ready for its first access.
    fn ready() -> Emmc<FakeCard> {
        let mut e = Emmc::new(FakeCard::new(true));
        e.init(100).unwrap();
        e.host.recovered = 0; // the bring-up starts with one
        e
    }

    /// Before the first bring-up, and after one that failed, the addressing is not known: no command
    /// goes to the card.
    // TRLC-LINKS: REQ-SDK-106
    #[test]
    fn no_transfer_without_a_bring_up() {
        let mut e = ready();
        e.host.cmd1_busy = 1000;
        assert_eq!(e.init(5), Err(Error::InitTimeout));
        let mut fresh = Emmc::new(FakeCard::new(true));
        for e in [&mut e, &mut fresh] {
            e.host.log.clear();
            assert_eq!(e.read_blocks(3, &mut [0; 512]), Err(Error::NotReady));
            assert_eq!(e.write_blocks(3, &[0; 1024]), Err(Error::NotReady));
            assert!(e.host.log.is_empty());
        }
    }

    /// Every fault, on one and on several blocks: `access` reports it, the card is ready again, and
    /// the second try goes through.
    fn fails_once(fault: Fault, access: fn(&mut Emmc<FakeCard>, usize) -> Result<(), Error>) {
        for bytes in [512, 1024] {
            let mut e = ready();
            e.host.fault = Some(fault);
            let want = match fault {
                Fault::Data => Error::DataError,
                Fault::Answer => Error::Crc,
                // CMD13 tells after one block, CMD12 after several, which finds the card receiving
                _ if bytes == 512 => Error::CardStatus(ERROR | TRAN << 9 | 1 << 8),
                _ => Error::CardStatus(ERROR | RCV << 9 | 1 << 8),
            };
            assert_eq!(access(&mut e, bytes), Err(want));
            assert_eq!((e.host.recovered, e.host.state), (1, TRAN));
            assert_eq!(e.host.pending, 0, "no error is left for the next access");
            assert_eq!(access(&mut e, bytes), Ok(()), "a retry is harmless");
            assert_eq!(e.host.recovered, 1);
        }
    }

    fn write(e: &mut Emmc<FakeCard>, bytes: usize) -> Result<(), Error> {
        let done = e.write_blocks(3, &vec![7; bytes]);
        let stored = e.host.mem[3 * 512..][..bytes].iter().all(|&b| b == 7);
        assert_eq!(done.is_ok(), stored, "Ok means stored");
        done
    }

    fn read(e: &mut Emmc<FakeCard>, bytes: usize) -> Result<(), Error> {
        e.read_blocks(3, &mut vec![0; bytes])
    }

    // TRLC-LINKS: REQ-SDK-107, REQ-SDK-544
    #[test]
    fn failed_multiblock_write_is_stopped() {
        let mut e = ready();
        e.host.fault = Some(Fault::Data);
        assert_eq!(write(&mut e, 1024), Err(Error::DataError));
        assert_eq!(e.host.last(3), [25, 12, 13]);
    }

    // TRLC-LINKS: REQ-SDK-107, REQ-SDK-542, REQ-SDK-544
    #[test]
    fn an_error_is_reported_and_the_card_works_again() {
        fails_once(Fault::Data, read);
        fails_once(Fault::Data, write);
        // the card took a command whose answer the host could not read
        fails_once(Fault::Answer, read);
        fails_once(Fault::Answer, write);
    }

    // TRLC-LINKS: REQ-SDK-543
    #[test]
    fn a_write_counts_only_when_the_card_says_so() {
        fails_once(Fault::Program, write);
        let mut e = ready();
        write(&mut e, 512).unwrap();
        assert_eq!(e.host.last(2), [24, 13]);
        write(&mut e, 1024).unwrap();
        assert_eq!(e.host.last(3), [25, 12, 13]);
    }

    // TRLC-LINKS: REQ-SDK-543, REQ-SDK-544
    #[test]
    fn a_card_that_stays_busy_ends_the_access() {
        let mut e = ready();
        e.host.fault = Some(Fault::Stuck);
        let before = e.host.log.len();
        assert_eq!(write(&mut e, 512), Err(Error::Timeout));
        assert!(e.host.log.len() - before <= 2 * COMMANDS + 2);
        // it still does not work, and says so at once
        assert_eq!(write(&mut e, 512), Err(Error::Timeout));
    }

    // TRLC-LINKS: REQ-SDK-104, REQ-SDK-105
    #[test]
    fn sd_card_rejected_and_cmd1_timeout() {
        struct Sd;
        impl SdHost for Sd {
            fn set_clock(&mut self, _: u32) {}
            fn set_bus_width(&mut self, _: u8) {}
            fn set_limits(&mut self, _: Limits) {}
            fn command(&mut self, _: Command) -> Result<[u32; 4], Error> {
                Ok([0x1AA, 0, 0, 0])
            }
            fn read(&mut self, _: &mut [u8]) -> Result<(), Error> {
                Ok(())
            }
            fn write(&mut self, _: &[u8]) -> Result<(), Error> {
                Ok(())
            }
        }
        assert_eq!(Emmc::new(Sd).init(10), Err(Error::NotMmc));
        let mut c = FakeCard::new(true);
        c.cmd1_busy = 1000;
        assert_eq!(Emmc::new(c).init(10), Err(Error::InitTimeout));
    }

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn clock_dividers() {
        assert_eq!(clk_divider(204_000_000, 400_000), 255);
        assert_eq!(204_000_000 / (2 * 255), 400_000);
        assert_eq!(clk_divider(204_000_000, 51_000_000), 2);
    }

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn cmd_words() {
        assert_eq!(
            cmd_word(Command::new(0, 0, Resp::None).with_init()),
            0x8000_A000
        );
        let read = Command::new(17, 0, Resp::R1).with_data(Data::Read {
            blocks: 1,
            block_len: 512,
        });
        assert_eq!(cmd_word(read), 0x8000_2351);
        // the stop overtakes the data (bit 13 clear) and is marked as a stop (bit 14)
        assert_eq!(cmd_word(Command::new(12, 0, Resp::R1b)), 0x8000_414C);
        assert_eq!(cmd_word(SEND_STATUS), 0x8000_014D);
    }

    // ---------------------------------------------- the controller behind a register model

    use std::cell::RefCell;

    /// What the modelled controller or card does wrong.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Hang {
        None,
        /// CTRL reset bits never clear.
        ResetStuck,
        /// CMD.START never clears.
        StartStuck,
        /// No "command done".
        NoCdone,
        /// No answer to this command.
        NoAnswer(u8),
        /// DAT0 low for ever from the start / from the first write on.
        Busy,
        BusyAfterWrite,
        /// The FIFO never moves a word.
        FifoStuck,
        /// No "data transfer over".
        NoDto,
        /// The CRC of the last block is wrong: the error comes with DTO, after the last word.
        CrcAtEnd,
        /// Programming the last block failed: only the next status shows it.
        ProgramError,
        /// One word every 10 ms, each in time.
        Trickle,
    }

    struct Model {
        fault: Hang,
        rintsts: u32,
        arg: u32,
        resp: u32,
        fifo: Vec<u32>,
        /// Data words still to move.
        left: usize,
        writing: bool,
        busy: bool,
        /// The controller waits for the end of a data phase.
        data_phase: bool,
        /// JEDEC CURRENT_STATE: 4 tran, 5 data, 6 rcv.
        state: u32,
        status: u32,
        blocks: u32,
        cmds: Vec<u8>,
        next_word: Option<Deadline>,
    }

    struct Ctl(RefCell<Model>);

    impl Model {
        fn end_of_data(&mut self) {
            self.data_phase = false;
            if self.fault != Hang::NoDto {
                self.rintsts |= int::DTO;
            }
            match self.fault {
                Hang::CrcAtEnd => self.rintsts |= int::DCRC,
                Hang::ProgramError if self.writing => self.status |= 1 << 19,
                Hang::BusyAfterWrite if self.writing => self.busy = true,
                _ => {}
            }
            if self.blocks == 1 {
                self.state = 4;
            }
        }
        fn answer(&mut self, st: u32) {
            self.rintsts |= int::CDONE;
            self.resp = (st << 9) | self.status;
            self.status = 0;
        }
        fn cmd(&mut self, w: u32) {
            let index = (w & 0x3F) as u8;
            if w & cmd::UPDATE_CLOCK_ONLY != 0 {
                return;
            }
            // As the controller does: a command with WAIT_PRVDATA is held back.
            if self.data_phase && w & cmd::WAIT_PRVDATA != 0 {
                return;
            }
            self.cmds.push(index);
            if self.fault == Hang::NoCdone {
                return;
            }
            if self.fault == Hang::NoAnswer(index) || (index == 13 && self.state == 0) {
                if self.fault == Hang::NoAnswer(12) {
                    self.fault = Hang::None; // lost once
                }
                self.rintsts |= int::CDONE | int::RTO;
                return;
            }
            let before = self.state;
            match index {
                12 => {
                    if w & cmd::STOP_ABORT != 0 {
                        self.data_phase = false;
                    }
                    self.state = 4;
                }
                17 | 18 | 24 | 25 if self.state != 4 => self.status |= 1 << 22,
                17 | 18 | 24 | 25 => {
                    self.writing = index >= 24;
                    self.state = if self.writing { 6 } else { 5 };
                    self.data_phase = true;
                }
                _ => {}
            }
            self.answer(before);
        }
        fn status(&mut self) -> u32 {
            if !self.writing && self.data_phase && self.fifo.is_empty() && self.left > 0 {
                let due = match self.fault {
                    Hang::FifoStuck => false,
                    Hang::Trickle => {
                        let due = self.next_word.is_none_or(|d| d.passed());
                        if due {
                            self.next_word = Some(Deadline::after_us(10_000));
                        }
                        due
                    }
                    _ => true,
                };
                if due {
                    self.fifo.push(0x5A5A_5A5A);
                }
            }
            let n = if self.writing && self.fault == Hang::FifoStuck {
                32
            } else {
                u32::try_from(self.fifo.len()).unwrap()
            };
            let busy = self.busy || self.fault == Hang::Busy;
            (n << STATUS_FIFO_COUNT_SHIFT) | if busy { STATUS_DATA_BUSY } else { 0 }
        }
    }

    impl Regs for Ctl {
        fn rd(&self, r: Reg) -> u32 {
            let mut m = self.0.borrow_mut();
            match r {
                Reg::Ctrl if m.fault == Hang::ResetStuck => 7,
                Reg::Cmd if m.fault == Hang::StartStuck => cmd::START,
                Reg::Rintsts => m.rintsts,
                Reg::Resp0 => m.resp,
                Reg::Status => m.status(),
                Reg::Data => {
                    let w = m.fifo.remove(0);
                    m.left -= 1;
                    if m.left == 0 {
                        m.end_of_data();
                    }
                    w
                }
                _ => 0,
            }
        }
        fn wr(&self, r: Reg, v: u32) {
            let mut m = self.0.borrow_mut();
            match r {
                Reg::Ctrl => {
                    if v & CTRL_CONTROLLER_RESET != 0 {
                        m.data_phase = false;
                    }
                    m.fifo.clear();
                }
                Reg::Rintsts => m.rintsts &= !v,
                Reg::Cmdarg => m.arg = v,
                Reg::Bytcnt => {
                    m.left = v as usize / 4;
                    m.blocks = v / 512;
                }
                Reg::Cmd => m.cmd(v),
                Reg::Data => {
                    m.left -= 1;
                    if m.left == 0 {
                        m.end_of_data();
                    }
                }
                _ => {}
            }
        }
    }

    fn emmc(fault: Hang) -> Emmc<Sdmmc<Ctl>> {
        let m = Model {
            fault,
            rintsts: 0,
            arg: 0,
            resp: 0,
            fifo: Vec::new(),
            left: 0,
            writing: false,
            busy: false,
            data_phase: false,
            state: 4,
            status: 0,
            blocks: 0,
            cmds: Vec::new(),
            next_word: None,
        };
        let mut e = Emmc::new(Sdmmc::with_regs(Ctl(RefCell::new(m)), 204_000_000));
        e.info = Some(CardInfo {
            ocr: 0,
            cid: [0; 4],
            csd: [0; 4],
            addressing: Addressing::Sector,
            sectors: 1,
        });
        e
    }

    // TRLC-LINKS: REQ-SDK-107
    #[test]
    fn an_error_after_the_last_word_is_an_error() {
        for n in [1, 4] {
            let mut buf = vec![0u8; n * 512];
            let mut e = emmc(Hang::CrcAtEnd);
            assert_eq!(e.read_blocks(0, &mut buf), Err(Error::DataError));
            assert_eq!(e.write_blocks(0, &buf), Err(Error::DataError));
            e.host.rb.0.borrow_mut().fault = Hang::None;
            e.read_blocks(0, &mut buf).unwrap();
            assert!(buf.iter().all(|&b| b == 0x5A));
            e.write_blocks(0, &buf).unwrap();
        }
    }

    // TRLC-LINKS: REQ-SDK-107
    #[test]
    fn a_programming_error_of_the_last_block_is_an_error() {
        for n in [1, 4] {
            let mut e = emmc(Hang::ProgramError);
            let r = e.write_blocks(0, &vec![0u8; n * 512]);
            assert!(matches!(r, Err(Error::CardStatus(_))), "{r:?}");
        }
    }

    /// The first CMD12 gets no answer and does not reach the card: the abort sends another.
    // TRLC-LINKS: REQ-SDK-107
    #[test]
    fn a_failed_stop_command_leaves_the_card_in_the_transfer_state() {
        let mut e = emmc(Hang::NoAnswer(12));
        let mut buf = [0u8; 1024];
        assert_eq!(e.read_blocks(0, &mut buf), Err(Error::Timeout));
        assert_eq!(e.host.rb.0.borrow().state, 4);
        e.read_blocks(0, &mut buf).unwrap();
        let mut e = emmc(Hang::NoAnswer(12));
        assert_eq!(e.write_blocks(0, &buf), Err(Error::Timeout));
        e.write_blocks(0, &buf).unwrap();
    }

    /// The data command's own answer is lost: the card sends data nobody asked for any more.
    // TRLC-LINKS: REQ-SDK-107
    #[test]
    fn a_lost_answer_to_a_data_command_is_recovered() {
        let mut e = emmc(Hang::NoAnswer(18));
        let mut buf = [0u8; 1024];
        assert_eq!(e.read_blocks(0, &mut buf), Err(Error::Timeout));
        assert!(e.host.rb.0.borrow().cmds.contains(&12));
        e.host.rb.0.borrow_mut().fault = Hang::None;
        e.read_blocks(0, &mut buf).unwrap();
    }

    /// Whatever hangs, an operation with its recovery ends well below the 4 s of the firmware's
    /// watchdog, and reports an error.
    // TRLC-LINKS: REQ-SDK-107
    #[test]
    fn every_hang_ends_in_time() {
        for f in [
            Hang::ResetStuck,
            Hang::StartStuck,
            Hang::NoCdone,
            Hang::Busy,
            Hang::BusyAfterWrite,
            Hang::FifoStuck,
            Hang::NoDto,
            Hang::Trickle,
        ] {
            for write in [false, true] {
                if (write && f == Hang::Trickle) || (!write && f == Hang::BusyAfterWrite) {
                    continue;
                }
                let mut e = emmc(f);
                let mut buf = vec![0u8; 8 * 512];
                let t = Deadline::after_us(0);
                let r = if write {
                    e.write_blocks(0, &buf)
                } else {
                    e.read_blocks(0, &mut buf)
                };
                assert!(r.is_err(), "{f:?}");
                let us = t.elapsed_us();
                assert!(us <= 2_100_000, "{f:?} write {write}: {us} us");
            }
            let t = Deadline::after_us(0);
            assert!(emmc(f).init(10_000).is_err(), "{f:?}");
            let us = t.elapsed_us();
            assert!(us <= 2_300_000, "{f:?} init: {us} us");
        }
    }
}
