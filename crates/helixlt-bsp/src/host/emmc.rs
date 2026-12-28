// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! The board's eMMC (spec 09) with the BSP write policy: read-only unless the firmware
//! explicitly selects another [`WritePolicy`] (REQ-SDK-021: no eMMC writes unless asked).
use crate::emmc_map::{
    self, CopyState, DataCheck, Partition, PartitionHeader, PartitionWrite, SectorWindow,
    StartupCheck, WriteError, WritePolicy, PARTITIONS, SECTOR,
};
use lpc43xx_hal::sdmmc::{limit, Bus, CardInfo, Emmc, Error, SdHost, Sdmmc};
use lpc43xx_hal::time::Deadline;

/// Sectors per transfer of a long read: small, so that the buffer fits any stack.
const PIECE: usize = 4;
/// CMD1 polls of a bring-up (its time is limited too).
const MAX_CMD1: u32 = 10_000;
/// Tries of one transfer before the bus is changed; in a read-back, of all its transfers together.
const TRIES: usize = 3;
/// Longest a finish waits for a card that does not answer, µs. The update tool waits 30 s for an answer.
const _: () = assert!(TRIES as u32 * (limit::OP + limit::ABORT) <= 6_000_000);
/// Time to read one host copy, µs: on the fast bus, and until the slow one is given up too. The
/// slow one moves 1.5 MB/s, and an image is about 1.5 MB.
const FAST_COPY_US: u32 = 2_000_000;
const COPY_US: u32 = 6_000_000;
/// Longest one question about both copies takes, µs: the last transfer may begin just before the
/// limit, and a card that is lost is brought up once more. The update tool waits 30 s for an answer.
const QUESTION_US: u32 = 2 * (COPY_US + limit::OP + limit::ABORT + limit::INIT);
const _: () = assert!(QUESTION_US <= 20_000_000);

pub struct BoardEmmc<H: SdHost = Sdmmc> {
    pub emmc: Emmc<H>,
    policy: WritePolicy,
    /// The bus of the last bring-up, and whether a sector was read on it since.
    bus: Bus,
    has_read: bool,
    /// Called before every transfer of the operations that read or write a whole partition.
    between: fn(),
    /// What is known about records 0 and 1; forgotten when the copy is written.
    copies: [Option<CopyState>; 2],
    /// [`FAST_COPY_US`] and [`COPY_US`].
    copy_us: [u32; 2],
    /// End of the present read of a host copy.
    until: Option<Deadline>,
}

impl BoardEmmc {
    /// Reset the controller and run the bring-up of spec 09 §1. Policy: read-only.
    // ENGMODEL-LINKS: IF-SDK-BSP-EMMC, EVT-SDK-BSP-EMMC-INIT, TR-SDK-BSP-BOARD-EMMC, STATE-SDK-BSP-BOARD-EMMC-READY
    // TRLC-LINKS: REQ-SDK-215, REQ-SDK-125
    pub fn init(sdio_hz: u32) -> Result<(Self, CardInfo), Error> {
        Self::init_with(Sdmmc::new(sdio_hz))
    }

    /// [`BoardEmmc::init`] with the owned controller (`lpc43xx_hal::periph::Sdmmc::take()`).
    // TRLC-LINKS: REQ-SDK-215
    pub fn init_owned(
        p: lpc43xx_hal::periph::Sdmmc,
        sdio_hz: u32,
    ) -> Result<(Self, CardInfo), Error> {
        Self::init_with(Sdmmc::own(p, sdio_hz))
    }

    /// [`BoardEmmc::init`] on a chosen bus, e.g. the slow one when the fast one does not come up.
    // TRLC-LINKS: REQ-SDK-215
    pub fn init_bus(sdio_hz: u32, bus: Bus) -> Result<(Self, CardInfo), Error> {
        Self::init_host_bus(Sdmmc::new(sdio_hz), bus)
    }

    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-215
    fn init_with(sdmmc: Sdmmc) -> Result<(Self, CardInfo), Error> {
        Self::init_host(sdmmc)
    }
}

impl<H: SdHost> BoardEmmc<H> {
    /// The bring-up of spec 09 §1 on any host controller. Policy: read-only.
    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-215
    pub fn init_host(host: H) -> Result<(Self, CardInfo), Error> {
        Self::init_host_bus(host, Bus::Fast)
    }

    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-215
    fn init_host_bus(host: H, bus: Bus) -> Result<(Self, CardInfo), Error> {
        let mut emmc = Emmc::new(host);
        let info = emmc.init_bus(MAX_CMD1, bus)?;
        Ok((
            Self {
                emmc,
                policy: WritePolicy::ReadOnly,
                bus,
                has_read: false,
                between: || (),
                copies: [None; 2],
                copy_us: [FAST_COPY_US, COPY_US],
                until: None,
            },
            info,
        ))
    }

    /// Bring the card up again, e.g. on the slow bus after read errors. The policy stays.
    // TRLC-LINKS: REQ-SDK-215
    pub fn reinit(&mut self, bus: Bus) -> Result<CardInfo, Error> {
        self.bus = bus;
        self.has_read = false;
        self.emmc.init_bus(MAX_CMD1, bus)
    }

    /// Whether the card is up on a bus that works. A bring-up moves no data over the fast bus, so that
    /// one counts only after a sector was read on it.
    // TRLC-LINKS: REQ-SDK-215, REQ-SDK-216
    pub fn is_usable(&self) -> bool {
        self.emmc.info.is_some() && (self.bus == Bus::Slow || self.has_read)
    }

    /// Set what runs between the transfers of a long operation, e.g. a watchdog feed. One
    /// transfer with its recovery takes at most 2 s.
    // TRLC-LINKS: REQ-SDK-218
    pub fn set_between(&mut self, f: fn()) {
        self.between = f;
    }

    // TRLC-LINKS: REQ-SDK-214
    pub fn policy(&self) -> WritePolicy {
        self.policy
    }

    /// Change the write policy. This is the only way to enable writes.
    // ENGMODEL-LINKS: EVT-SDK-BSP-WRITE-ENABLE, TR-SDK-BSP-BOARD-WRITES-NORMAL, TR-SDK-BSP-BOARD-WRITES-UPDATE
    // TRLC-LINKS: REQ-SDK-214
    pub fn set_policy(&mut self, p: WritePolicy) {
        self.policy = p;
    }

    // TRLC-LINKS: REQ-SDK-216
    pub fn read(&mut self, lba: u32, buf: &mut [u8]) -> Result<(), Error> {
        let r = self.emmc.read_blocks(lba, buf);
        self.has_read |= r.is_ok();
        r
    }

    /// Write, if the policy allows sectors `lba .. lba + buf.len()/512`.
    // ENGMODEL-LINKS: IF-SDK-BSP-EMMC
    // TRLC-LINKS: REQ-SDK-214
    pub fn write(&mut self, lba: u32, buf: &[u8]) -> Result<(), Error> {
        if !self.policy.allows(lba, (buf.len() / SECTOR) as u32) {
            return Err(Error::WriteNotAllowed);
        }
        for (state, p) in self.copies.iter_mut().zip([0, 1].map(emmc_map::partition)) {
            let end = lba.saturating_add((buf.len() / SECTOR) as u32);
            if p.is_some_and(|p| lba < emmc_map::writable_end(p) && end > p.header) {
                *state = None;
            }
        }
        self.emmc.write_blocks(lba, buf)
    }

    /// Read window LBAs (e.g. the USB drive volume); out-of-window accesses are refused.
    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-222
    pub fn read_window(&mut self, w: &SectorWindow, lba: u32, buf: &mut [u8]) -> Result<(), Error> {
        let dev = w
            .map(lba, (buf.len() / SECTOR) as u32)
            .ok_or(Error::WriteNotAllowed)?;
        self.read(dev, buf)
    }

    /// Write window LBAs; needs both the window bound and the write policy.
    // TRLC-LINKS: REQ-SDK-214, REQ-SDK-222
    pub fn write_window(&mut self, w: &SectorWindow, lba: u32, buf: &[u8]) -> Result<(), Error> {
        let dev = w
            .map(lba, (buf.len() / SECTOR) as u32)
            .ok_or(Error::WriteNotAllowed)?;
        self.write(dev, buf)
    }

    /// Read the image of package record `record` from its partition (spec 09 §2.1) into
    /// `buf`; returns its size in bytes, or `None` when the header is invalid or the image does
    /// not fit `buf`. The data area holds the image in its little-endian (word-swapped)
    /// form (for our own DSP stream: the toolchain's .ldr bytes, stream word = u32 LE).
    // ENGMODEL-LINKS: FLOW-SDK-BSP-DSP-LINK, DO-SDK-BSP-PARTITION
    // TRLC-LINKS: REQ-SDK-216
    pub fn read_record(&mut self, record: u8, buf: &mut [u8]) -> Result<Option<usize>, Error> {
        let Some(p) = emmc_map::partition(record) else {
            return Ok(None);
        };
        let mut sec = [0u8; SECTOR];
        self.read(p.header, &mut sec)?;
        let h = PartitionHeader::parse(&sec);
        if !h.is_valid(p) || h.size as usize > buf.len() {
            return Ok(None);
        }
        let n = (h.size as usize).div_ceil(SECTOR);
        if n * SECTOR > buf.len() {
            // Read whole sectors into the tail through a bounce sector.
            let full = h.size as usize / SECTOR;
            if full > 0 {
                self.read(p.data, &mut buf[..full * SECTOR])?;
            }
            self.read(p.data + full as u32, &mut sec)?;
            let rest = h.size as usize - full * SECTOR;
            buf[full * SECTOR..h.size as usize].copy_from_slice(&sec[..rest]);
        } else {
            self.read(p.data, &mut buf[..n * SECTOR])?;
        }
        Ok(Some(h.size as usize))
    }

    /// Read the 16 partition headers and run the start-up check (spec 09 §2.1, spec 02 §4.3).
    // ENGMODEL-LINKS: EVT-SDK-BSP-CHECK-OK, EVT-SDK-BSP-CHECK-BAD, TR-SDK-BSP-BOARD-CHECK-OK, TR-SDK-BSP-BOARD-CHECK-BAD
    // TRLC-LINKS: REQ-SDK-217
    pub fn startup_check(&mut self) -> Result<(StartupCheck, [PartitionHeader; 16]), Error> {
        let mut hdrs = [PartitionHeader {
            magic: 0,
            version: 0,
            crc32: 0,
            size: 0,
        }; 16];
        let mut sec = [0u8; SECTOR];
        for (h, p) in hdrs.iter_mut().zip(PARTITIONS.iter()) {
            self.read(p.header, &mut sec)?;
            *h = PartitionHeader::parse(&sec);
        }
        Ok((emmc_map::startup_check(&hdrs), hdrs))
    }
}

/// Error of a partition update step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartitionError {
    Emmc(Error),
    Write(WriteError),
    /// The header sector does not hold what was written to it.
    HeaderReadBack,
}

impl From<Error> for PartitionError {
    // TRLC-LINKS: REQ-SDK-218
    fn from(e: Error) -> Self {
        PartitionError::Emmc(e)
    }
}
impl From<WriteError> for PartitionError {
    // TRLC-LINKS: REQ-SDK-218
    fn from(e: WriteError) -> Self {
        PartitionError::Write(e)
    }
}

/// Firmware-partition updates in the order of spec 08 §7.8 (see [`PartitionWrite`]); the
/// policy must be [`WritePolicy::FirmwarePartitions`] (or wider), else every write is refused.
impl<H: SdHost> BoardEmmc<H> {
    /// Read `size` data bytes of `p` in small pieces and check them.
    // TRLC-LINKS: REQ-SDK-218
    fn check_data(&mut self, p: &Partition, size: u64) -> Result<DataCheck, Error> {
        let mut c = DataCheck::new();
        let mut tries = TRIES;
        let mut buf = [0u8; PIECE * SECTOR];
        let mut left = size;
        let mut lba = p.data;
        while left > 0 {
            let n = usize::try_from(left).unwrap_or(usize::MAX).min(buf.len());
            let sectors = n.div_ceil(SECTOR);
            let b = buf.get_mut(..sectors * SECTOR).unwrap_or_default();
            self.read_tries(lba, b, &mut tries)?;
            c.feed(b.get(..n).unwrap_or_default());
            left -= n as u64;
            lba = lba.saturating_add(u32::try_from(sectors).unwrap_or(u32::MAX));
        }
        Ok(c)
    }

    /// Read until it succeeds; every failure takes one of `tries`.
    // TRLC-LINKS: REQ-SDK-216
    fn read_tries(&mut self, lba: u32, buf: &mut [u8], tries: &mut usize) -> Result<(), Error> {
        loop {
            (self.between)();
            if self.until.is_some_and(|d| d.passed()) {
                return Err(Error::Timeout);
            }
            let r = self.read(lba, buf);
            if r.is_ok() {
                return r;
            }
            *tries = tries.saturating_sub(1);
            if *tries == 0 {
                return r;
            }
        }
    }

    /// Try host copies that could not be read again at the next [`Self::copy_state`]. For the
    /// start of a request: within one, the answer stays the same and the time is limited.
    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-219
    pub fn look_again(&mut self) {
        for c in &mut self.copies {
            c.take_if(|c| *c == CopyState::Unreadable);
        }
    }

    /// The state of host copy `record` (0 or 1), contents included: read on the present bus, after
    /// a new bring-up of the fast one if that was it, then on the slow bus. The slow bus stays, also
    /// if the copy cannot be read there either: whatever else the card holds can be read on it, and
    /// on the fast one perhaps not. Remembered until the copy is written, or [`Self::look_again`].
    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-219
    pub fn copy_state(&mut self, record: u8) -> CopyState {
        let known = self.copies.get(usize::from(record)).copied().flatten();
        if let Some(s) = known {
            return s;
        }
        let [fast, all] = self.copy_us.map(Deadline::after_us);
        let is_slow = self.bus == Bus::Slow;
        self.until = Some(if is_slow { all } else { fast });
        let mut r = self.read_copy(record);
        for (bus, end) in [(Bus::Fast, fast), (Bus::Slow, all)] {
            if r.is_ok() || end.passed() || (is_slow && bus == Bus::Fast) {
                continue;
            }
            self.until = Some(end);
            (self.between)();
            r = self.reinit(bus).and_then(|_| self.read_copy(record));
        }
        self.until = None;
        let s = r.unwrap_or_else(|_| {
            if self.emmc.info.is_none() {
                (self.between)();
                // One more try, on the bus it was on: a card that was slow on purpose may not be able
                // to move data on the fast one. If it fails, every access is refused until a later
                // bring-up.
                let _ = self.reinit(if is_slow { Bus::Slow } else { Bus::Fast });
            }
            CopyState::Unreadable
        });
        if let Some(k) = self.copies.get_mut(usize::from(record)) {
            *k = Some(s);
        }
        s
    }

    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-219
    fn read_copy(&mut self, record: u8) -> Result<CopyState, Error> {
        let Some(p) = emmc_map::partition(record).filter(|_| record <= 1) else {
            return Ok(CopyState::Invalid);
        };
        let mut sec = [0u8; SECTOR];
        self.read_tries(p.header, &mut sec, &mut { TRIES })?;
        let h = PartitionHeader::parse(&sec);
        if !h.is_valid(p) {
            return Ok(CopyState::Invalid);
        }
        if u64::from(h.size) > emmc_map::HOST_IMAGE_MAX {
            return Ok(CopyState::Invalid);
        }
        let c = self.check_data(p, u64::from(h.size))?;
        Ok(if c.crc() == h.crc32 && c.is_host_image() {
            CopyState::Valid
        } else {
            CopyState::Invalid
        })
    }

    /// Whether the card is large enough for the map and holds data partitions where the map puts
    /// them ([`emmc_map::addressing_proven`]).
    // TRLC-LINKS: REQ-SDK-214
    pub fn addressing_proven(&mut self) -> bool {
        let mut sec = [0u8; SECTOR];
        let mut found = 0;
        for p in PARTITIONS.iter().filter(|p| p.record >= 2) {
            let ok = self.read_tries(p.header, &mut sec, &mut 1).is_ok();
            if ok && PartitionHeader::parse(&sec).is_valid(p) {
                found += 1;
            }
        }
        let sectors = self.emmc.info.map_or(0, |i| i.sectors);
        emmc_map::addressing_proven(sectors, found)
    }

    /// Write a header sector and read it back.
    // TRLC-LINKS: REQ-SDK-218
    fn write_header(&mut self, lba: u32, sec: &[u8; SECTOR]) -> Result<(), PartitionError> {
        (self.between)();
        self.write(lba, sec)?;
        let mut back = [0u8; SECTOR];
        self.read_tries(lba, &mut back, &mut { TRIES })?;
        if back != *sec {
            return Err(PartitionError::HeaderReadBack);
        }
        Ok(())
    }

    /// Before an open the copies are read once more, except those that just could not be read.
    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-219
    fn forget_readable(&mut self) {
        for c in &mut self.copies {
            c.take_if(|c| *c != CopyState::Unreadable);
        }
    }

    /// Open `record` for writing: for a host copy the twin rule on both copies as they are on the
    /// card now, then the header sector zeroed and read back (the partition is invalid until
    /// [`Self::finish_partition`]). No other partition is read.
    // ENGMODEL-LINKS: FLOW-SDK-BSP-PARTITION-UPDATE, DO-SDK-BSP-PARTITION, EVT-SDK-BSP-PART-TWIN, TR-SDK-BSP-PART-TWIN
    // TRLC-LINKS: REQ-SDK-218, REQ-SDK-219
    pub fn open_partition(&mut self, record: u8) -> Result<PartitionWrite, PartitionError> {
        let copies = (record <= 1).then(|| {
            self.forget_readable();
            [0, 1].map(|r| self.copy_state(r))
        });
        let (w, header) = PartitionWrite::open(record, copies)?;
        self.write_header(header, &[0u8; SECTOR])?;
        Ok(w)
    }

    /// Open record 0 although neither host copy can be read, which the twin rule refuses: for a
    /// repair that the user has asked for explicitly. If a copy can be read after all, this is
    /// [`Self::open_partition`].
    // TRLC-LINKS: REQ-SDK-218, REQ-SDK-219
    pub fn open_unreadable(&mut self) -> Result<PartitionWrite, PartitionError> {
        if [0, 1].map(|r| self.copy_state(r)) != [CopyState::Unreadable; 2] {
            return self.open_partition(0);
        }
        let as_invalid = [CopyState::Invalid, CopyState::Unreadable];
        let (w, header) = PartitionWrite::open(0, Some(as_invalid))?;
        self.write_header(header, &[0u8; SECTOR])?;
        Ok(w)
    }

    /// Write the next image bytes (`offset` = bytes already written; whole sectors except the
    /// last chunk, which is padded with zeros). After an error `w` is as before, and the same
    /// bytes may be written again.
    // TRLC-LINKS: REQ-SDK-218
    pub fn write_partition_data(
        &mut self,
        w: &mut PartitionWrite,
        offset: u64,
        data: &[u8],
    ) -> Result<(), PartitionError> {
        let mut next = *w;
        let lba = next.data(offset, data.len())?;
        let (whole, tail) = data.split_at(data.len() / SECTOR * SECTOR);
        if !whole.is_empty() {
            (self.between)();
            self.write(lba, whole)?;
        }
        if !tail.is_empty() {
            let mut last = [0u8; SECTOR];
            for (d, s) in last.iter_mut().zip(tail) {
                *d = *s;
            }
            let skip = u32::try_from(whole.len() / SECTOR).unwrap_or(u32::MAX);
            (self.between)();
            self.write(lba.saturating_add(skip), &last)?;
        }
        *w = next;
        Ok(())
    }

    /// Read the written data back, check them against `header` (and a host copy's as a host
    /// image) and only then write the header sector, last, and read it back. If that fails the
    /// sector is zeroed again: a partition never keeps a header that was not confirmed.
    // ENGMODEL-LINKS: EVT-SDK-BSP-PART-TWIN, TR-SDK-BSP-PART-TWIN
    // TRLC-LINKS: REQ-SDK-218
    pub fn finish_partition(
        &mut self,
        w: &mut PartitionWrite,
        header: &PartitionHeader,
    ) -> Result<(), PartitionError> {
        let part = w.part;
        let c = self.check_data(&part, w.written)?;
        let at = w.finish(header, &c)?;
        let words = [header.magic, header.version, header.crc32, header.size];
        let mut h = [0u8; SECTOR];
        for (d, s) in h.iter_mut().zip(words.iter().flat_map(|v| v.to_le_bytes())) {
            *d = s;
        }
        let r = self.write_header(at, &h);
        if r.is_err() {
            for _ in 0..TRIES {
                if self.write_header(at, &[0u8; SECTOR]).is_ok() {
                    break;
                }
            }
        }
        r
    }
}

/// A [`SectorWindow`] of the board eMMC as a USB mass-storage block device: window LBAs only,
/// writes only when the policy allows them (e.g. `WritePolicy::Window(w)`).
pub struct WindowDevice<'a> {
    pub emmc: &'a mut BoardEmmc,
    pub window: SectorWindow,
}

impl crate::usb_msc::BlockDevice for WindowDevice<'_> {
    // TRLC-LINKS: REQ-SDK-221, REQ-SDK-222
    fn blocks(&self) -> u32 {
        self.window.sectors
    }
    // ENGMODEL-LINKS: FLOW-SDK-BSP-USB-DRIVE
    // TRLC-LINKS: REQ-SDK-221, REQ-SDK-222
    fn read(&mut self, lba: u32, buf: &mut [u8; SECTOR]) -> bool {
        self.emmc.read_window(&self.window, lba, buf).is_ok()
    }
    // TRLC-LINKS: REQ-SDK-221, REQ-SDK-214
    fn write(&mut self, lba: u32, buf: &[u8; SECTOR]) -> bool {
        self.emmc.write_window(&self.window, lba, buf).is_ok()
    }
    // TRLC-LINKS: REQ-SDK-214
    fn writable(&self) -> bool {
        self.emmc
            .policy()
            .allows(self.window.first, self.window.sectors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emmc_map::{crc32, partition, test_image, HEADER_MAGIC, MIN_SECTORS};
    use lpc43xx_hal::sdmmc::{Command, Data, Resp, SLOW_HZ};
    use std::collections::{BTreeMap, BTreeSet};
    use std::vec::Vec;

    /// A card in RAM with sectors that cannot be read and writes that fail.
    #[derive(Default)]
    struct Card {
        mem: BTreeMap<u32, [u8; SECTOR]>,
        /// Unreadable on the fast bus, on both.
        bad_fast: BTreeSet<u32>,
        bad: BTreeSet<u32>,
        /// Sectors that the next so many reads do not get.
        left_out: BTreeMap<u32, u32>,
        /// Writes from now on: `Some(n)`: n succeed, the next one fails once.
        fail_write_in: Option<u32>,
        /// The failing write reaches the card all the same (error reported at the end).
        fails_late: bool,
        /// Writes to this sector are acknowledged and lost.
        lost: Option<u32>,
        /// The next bring-ups fail.
        dead: bool,
        /// The next bring-ups of the fast bus fail.
        slow_only: bool,
        /// The next bring-ups of the slow bus fail.
        fast_only: bool,
        hz: u32,
        sectors: u32,
        width: u8,
        at: u32,
        reads: Vec<u32>,
        writes: Vec<u32>,
    }

    impl SdHost for Card {
        fn set_clock(&mut self, hz: u32) {
            self.hz = hz;
        }
        fn set_bus_width(&mut self, bits: u8) {
            self.width = bits;
        }
        fn command(&mut self, c: Command) -> Result<[u32; 4], Error> {
            match (c.index, c.data, c.resp) {
                (1, ..) if self.dead => Err(Error::Timeout),
                (6, ..) if self.slow_only => Err(Error::Timeout),
                (16, ..) if self.fast_only && self.hz == SLOW_HZ => Err(Error::Timeout),
                (8, Data::None, _) | (55, ..) => Err(Error::Timeout),
                (1, ..) => Ok([0xC0FF_8080, 0, 0, 0]),
                (8 | 17 | 18 | 24 | 25, ..) => {
                    self.at = if c.index == 8 { u32::MAX } else { c.arg };
                    Ok([0x900, 0, 0, 0])
                }
                (_, _, Resp::None) => Ok([0; 4]),
                _ => Ok([0x900, 0, 0, 0]),
            }
        }
        fn read(&mut self, buf: &mut [u8]) -> Result<(), Error> {
            if self.at == u32::MAX {
                buf.fill(0);
                buf[212..216].copy_from_slice(&self.sectors.to_le_bytes());
                return Ok(());
            }
            for (lba, b) in (self.at..).zip(buf.chunks_mut(SECTOR)) {
                self.reads.push(lba);
                if self.bad.contains(&lba) || (self.width == 8 && self.bad_fast.contains(&lba)) {
                    return Err(Error::DataError);
                }
                if let Some(n) = self.left_out.get_mut(&lba).filter(|n| **n > 0) {
                    *n -= 1;
                    return Err(Error::Timeout);
                }
                b.copy_from_slice(self.mem.get(&lba).unwrap_or(&[0; SECTOR]));
            }
            Ok(())
        }
        fn write(&mut self, buf: &[u8]) -> Result<(), Error> {
            let fails = self.fail_write_in == Some(0);
            self.fail_write_in = self.fail_write_in.and_then(|n| n.checked_sub(1));
            if fails && !self.fails_late {
                return Err(Error::DataError);
            }
            for (lba, b) in (self.at..).zip(buf.chunks(SECTOR)) {
                self.writes.push(lba);
                self.bad.remove(&lba);
                if self.lost != Some(lba) {
                    self.mem.insert(lba, b.try_into().unwrap());
                }
            }
            if fails {
                return Err(Error::DataError);
            }
            Ok(())
        }
    }

    fn header_for(data: &[u8]) -> PartitionHeader {
        PartitionHeader {
            magic: HEADER_MAGIC,
            version: 1,
            crc32: crc32(data),
            size: data.len() as u32,
        }
    }

    impl Card {
        /// Put `data` with a matching storage header into `record`.
        fn install(&mut self, record: u8, data: &[u8]) {
            let p = partition(record).unwrap();
            let h = header_for(data);
            let mut sec = [0u8; SECTOR];
            for (k, v) in [h.magic, h.version, h.crc32, h.size].iter().enumerate() {
                sec[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
            }
            self.mem.insert(p.header, sec);
            for (lba, b) in (p.data..).zip(data.chunks(SECTOR)) {
                let mut sec = [0u8; SECTOR];
                sec[..b.len()].copy_from_slice(b);
                self.mem.insert(lba, sec);
            }
        }
    }

    const IMG: u32 = 3000;

    fn board() -> BoardEmmc<Card> {
        let mut c = Card {
            sectors: MIN_SECTORS,
            ..Card::default()
        };
        for r in 0..16 {
            c.install(r, &test_image(IMG));
        }
        let (mut e, _) = BoardEmmc::init_host(c).unwrap();
        e.set_policy(WritePolicy::FirmwarePartitions);
        e
    }

    fn header_sector(e: &BoardEmmc<Card>, record: u8) -> [u8; SECTOR] {
        e.emmc.host.mem[&partition(record).unwrap().header]
    }

    /// Write `data` into `record` as the update service does.
    fn update(e: &mut BoardEmmc<Card>, record: u8, data: &[u8]) -> Result<(), PartitionError> {
        let mut w = e.open_partition(record)?;
        let (a, b) = data.split_at(1024);
        e.write_partition_data(&mut w, 0, a)?;
        e.write_partition_data(&mut w, 1024, b)?;
        e.finish_partition(&mut w, &header_for(data))
    }

    // TRLC-LINKS: REQ-SDK-218, REQ-SDK-219
    #[test]
    fn open_reads_only_the_partitions_that_matter() {
        let mut e = board();
        let others = |keep: &[u8]| -> BTreeSet<u32> {
            let ps = PARTITIONS.iter().filter(|p| !keep.contains(&p.record));
            ps.map(|p| p.header).collect()
        };
        e.emmc.host.bad = others(&[2]);
        e.emmc.host.reads.clear();
        update(&mut e, 2, &test_image(IMG)).unwrap();
        let p = partition(2).unwrap();
        let area = p.header..=p.data + p.capacity;
        assert!(e.emmc.host.reads.iter().all(|l| area.contains(l)));
        e.emmc.host.bad = others(&[0, 1]);
        update(&mut e, 0, &test_image(IMG)).unwrap();
    }

    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-219
    #[test]
    fn copy_states_with_contents() {
        let (p0, p1) = (partition(0).unwrap(), partition(1).unwrap());
        let mut e = board();
        assert_eq!([0, 1].map(|r| e.copy_state(r)), [CopyState::Valid; 2]);
        e.write(p1.header, &[0; SECTOR]).unwrap();
        assert_eq!(e.copy_state(1), CopyState::Invalid, "header zero");
        let fresh = |e: &mut BoardEmmc<Card>| {
            e.copies = [None; 2];
            e.copy_state(0)
        };
        e.emmc.host.install(0, &[1; 600]);
        assert_eq!(e.copy_state(0), CopyState::Valid, "remembered");
        assert_eq!(fresh(&mut e), CopyState::Invalid, "good CRC, no image");
        e.emmc.host.install(0, &test_image(IMG));
        assert_eq!(fresh(&mut e), CopyState::Valid);
        e.emmc.host.mem.get_mut(&(p0.data + 1)).unwrap()[9] ^= 1;
        assert_eq!(fresh(&mut e), CopyState::Invalid, "one data bit");
        e.emmc.host.mem.get_mut(&(p0.data + 1)).unwrap()[9] ^= 1;
        for lba in [p0.header, p0.data + 5] {
            e.emmc.host.bad = [lba].into();
            assert_eq!(fresh(&mut e), CopyState::Unreadable);
            e.emmc.host.bad.clear();
            assert_eq!(e.copy_state(0), CopyState::Unreadable, "remembered");
            e.look_again();
            assert_eq!(e.copy_state(0), CopyState::Valid, "asked again");
            e.emmc.host.bad_fast = [lba].into();
            assert_eq!(fresh(&mut e), CopyState::Valid, "on the slow bus");
            assert_eq!(e.emmc.host.width, 1);
            e.reinit(Bus::Fast).unwrap();
        }
    }

    // TRLC-LINKS: REQ-SDK-219
    #[test]
    fn an_open_looks_at_both_copies_again() {
        let mut e = board();
        assert_eq!([0, 1].map(|r| e.copy_state(r)), [CopyState::Valid; 2]);
        let data = partition(1).unwrap().data;
        e.emmc.host.mem.get_mut(&data).unwrap()[9] ^= 1;
        assert_eq!(e.copy_state(1), CopyState::Valid, "remembered");
        assert_eq!(
            e.open_partition(0),
            Err(PartitionError::Write(WriteError::TwinInvalid))
        );
        assert_ne!(header_sector(&e, 0), [0; SECTOR]);
    }

    /// After a bring-up that failed nothing is read or written until one succeeds.
    // TRLC-LINKS: REQ-SDK-215, REQ-SDK-216
    #[test]
    fn a_failed_bring_up_ends_every_access() {
        let mut e = board();
        let (p0, p2) = (partition(0).unwrap(), partition(2).unwrap());
        let mut w = e.open_partition(2).unwrap();
        e.emmc.host.bad = [p0.data].into();
        e.emmc.host.dead = true;
        assert_eq!(e.copy_state(0), CopyState::Unreadable);
        e.emmc.host.bad.clear();
        let writes = e.emmc.host.writes.len();
        assert_eq!(e.read(p2.header, &mut [0; SECTOR]), Err(Error::NotReady));
        assert_eq!(
            e.write_partition_data(&mut w, 0, &[0; SECTOR]),
            Err(PartitionError::Emmc(Error::NotReady))
        );
        assert_eq!(e.copy_state(1), CopyState::Unreadable);
        assert_eq!(e.emmc.host.writes.len(), writes);
        e.emmc.host.dead = false;
        e.look_again();
        assert_eq!(e.copy_state(0), CopyState::Valid);
    }

    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-219
    #[test]
    fn a_copy_is_read_for_a_limited_time() {
        let data = partition(0).unwrap().data;
        let ask = |e: &mut BoardEmmc<Card>, us| {
            e.copies = [None; 2];
            e.copy_us = us;
            e.emmc.host.reads.clear();
            (e.copy_state(0), e.emmc.host.width)
        };
        let mut e = board();
        assert_eq!(ask(&mut e, [0, COPY_US]), (CopyState::Valid, 1), "slow bus");
        assert_eq!(ask(&mut e, [0, 0]), (CopyState::Unreadable, 1));
        assert!(e.emmc.host.reads.is_empty());
        // each pass gives up at its third failure
        e.reinit(Bus::Fast).unwrap();
        e.emmc.host.bad = [data].into();
        let r = ask(&mut e, [FAST_COPY_US, COPY_US]);
        assert_eq!(r, (CopyState::Unreadable, 1));
        let failed = |e: &BoardEmmc<Card>| e.emmc.host.reads.iter().filter(|l| **l == data).count();
        assert_eq!(failed(&e), 3 * TRIES);
        // from then on the slow bus alone
        let r = ask(&mut e, [FAST_COPY_US, COPY_US]);
        assert_eq!(r, (CopyState::Unreadable, 1));
        assert_eq!(failed(&e), 2 * TRIES);
        // an image that cannot be a host image is not read
        e.emmc.host.bad.clear();
        let len = u32::try_from(emmc_map::HOST_IMAGE_MAX).unwrap() + 1;
        let h = PartitionHeader {
            size: len,
            ..header_for(&[])
        };
        let sec = e
            .emmc
            .host
            .mem
            .get_mut(&partition(0).unwrap().header)
            .unwrap();
        sec[12..16].copy_from_slice(&h.size.to_le_bytes());
        let r = ask(&mut e, [FAST_COPY_US, COPY_US]);
        assert_eq!((r, e.emmc.host.reads.len()), ((CopyState::Invalid, 1), 1));
    }

    /// Neither a copy that cannot be read nor the search for it may lose a card that works on the slow
    /// bus only: the other copy and the headers are still read.
    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-219
    #[test]
    fn an_unreadable_copy_keeps_the_bus_that_works() {
        let (p0, p1) = (partition(0).unwrap(), partition(1).unwrap());
        for (no_fast_bring_up, bad) in [(true, p0.header), (false, p0.header), (false, p0.data)] {
            let mut e = board();
            e.emmc.host.slow_only = no_fast_bring_up;
            e.emmc.host.bad = [bad].into();
            e.emmc.host.bad_fast = PARTITIONS.iter().map(|p| p.header).collect();
            assert_eq!(e.copy_state(0), CopyState::Unreadable);
            assert_eq!((e.emmc.host.width, e.bus), (1, Bus::Slow));
            assert!(e.addressing_proven());
            assert_eq!(e.copy_state(1), CopyState::Valid);
            assert!(e.open_unreadable().is_ok(), "record 1 is valid");
            assert_eq!(header_sector(&e, 0), [0; SECTOR]);
            assert_ne!(header_sector(&e, 1), [0; SECTOR]);
            assert_eq!(
                e.emmc
                    .host
                    .reads
                    .iter()
                    .filter(|l| **l == p1.header)
                    .count(),
                2
            );
        }
    }

    /// A card that was on the slow bus and is lost does not end on the fast one, which may move no data.
    // TRLC-LINKS: REQ-SDK-216
    #[test]
    fn a_slow_card_is_never_left_on_the_fast_bus() {
        let mut e = board();
        e.reinit(Bus::Slow).unwrap();
        assert!(e.is_usable(), "no read is needed on the slow bus");
        e.emmc.host.bad = [partition(0).unwrap().header].into();
        e.emmc.host.fast_only = true;
        e.copies = [None; 2];
        assert_eq!(e.copy_state(0), CopyState::Unreadable);
        assert_eq!((e.bus, e.is_usable()), (Bus::Slow, false));
        e.emmc.host.fast_only = false;
        e.reinit(Bus::Slow).unwrap();
        assert_eq!(e.copy_state(1), CopyState::Valid);
    }

    /// A card lost on the slow bus after the fast one is brought up on the fast one again, and that
    /// counts once a sector was read.
    // TRLC-LINKS: REQ-SDK-216
    #[test]
    fn a_card_lost_on_the_slow_bus_comes_back() {
        let mut e = board();
        e.copies = [None; 2];
        e.emmc.host.bad = [partition(0).unwrap().data].into();
        e.emmc.host.fast_only = true;
        assert_eq!(e.copy_state(0), CopyState::Unreadable);
        assert!(!e.is_usable());
        assert_eq!((e.emmc.host.width, e.copy_state(1)), (8, CopyState::Valid));
        assert!(e.is_usable());
    }

    // TRLC-LINKS: REQ-SDK-218
    #[test]
    fn host_copy_with_a_bad_image_keeps_a_zero_header() {
        let mut e = board();
        let mut bad = test_image(IMG);
        bad[2000] ^= 1; // the storage CRC is taken over it, only the image's own CRC is wrong
        let r = update(&mut e, 0, &bad);
        assert_eq!(r, Err(PartitionError::Write(WriteError::BadImage)));
        assert_eq!(header_sector(&e, 0), [0; SECTOR]);
        // Both invalid now would be the end without repair; here record 1 is still good.
        assert_eq!(
            e.open_partition(1),
            Err(PartitionError::Write(WriteError::TwinInvalid))
        );
        update(&mut e, 0, &test_image(IMG)).unwrap();
        assert_eq!(e.copy_state(0), CopyState::Valid);
        update(&mut e, 2, &bad).unwrap();
    }

    // TRLC-LINKS: REQ-SDK-215
    #[test]
    fn bring_up_on_the_slow_bus() {
        let card = Card::default();
        let (e, _) = BoardEmmc::init_host_bus(card, Bus::Slow).unwrap();
        assert_eq!(e.emmc.host.width, 1);
        assert_eq!(e.policy(), WritePolicy::ReadOnly);
    }

    // TRLC-LINKS: REQ-SDK-218, REQ-SDK-219
    #[test]
    fn both_copies_unreadable() {
        let (p0, p1) = (partition(0).unwrap(), partition(1).unwrap());
        let refused = Err(PartitionError::Write(WriteError::TwinInvalid));
        let mut e = board();
        e.emmc.host.bad = [p0.data, p1.data].into();
        assert_eq!(e.open_partition(0), refused);
        assert_ne!(header_sector(&e, 0), [0; SECTOR]);
        assert!(e.open_unreadable().is_ok());
        assert_eq!(header_sector(&e, 0), [0; SECTOR]);
        assert_ne!(header_sector(&e, 1), [0; SECTOR]);
        // one copy can be read: the twin rule again
        let mut e = board();
        e.write(p1.header, &[0; SECTOR]).unwrap();
        assert_eq!(e.open_unreadable(), refused);
    }

    // TRLC-LINKS: REQ-SDK-218
    #[test]
    fn header_sector_is_read_back() {
        let h2 = partition(2).unwrap().header;
        let mut e = board();
        e.emmc.host.lost = Some(h2);
        assert_eq!(e.open_partition(2), Err(PartitionError::HeaderReadBack));
        e.emmc.host.lost = None;
        let img = test_image(IMG);
        let mut w = e.open_partition(2).unwrap();
        e.write_partition_data(&mut w, 0, &img).unwrap();
        e.emmc.host.lost = Some(h2);
        assert_eq!(
            e.finish_partition(&mut w, &header_for(&img)),
            Err(PartitionError::HeaderReadBack)
        );
        assert_eq!(header_sector(&e, 2), [0; SECTOR]);
    }

    /// The header write reports an error although the sector arrived.
    // TRLC-LINKS: REQ-SDK-218
    #[test]
    fn a_failed_header_write_ends_with_a_zero_header() {
        let mut e = board();
        let img = test_image(IMG);
        let mut w = e.open_partition(2).unwrap();
        e.write_partition_data(&mut w, 0, &img).unwrap();
        e.emmc.host.fails_late = true;
        e.emmc.host.fail_write_in = Some(0);
        assert!(e.finish_partition(&mut w, &header_for(&img)).is_err());
        assert_eq!(header_sector(&e, 2), [0; SECTOR]);
    }

    // TRLC-LINKS: REQ-SDK-218
    #[test]
    fn a_failed_data_write_can_be_repeated() {
        let mut e = board();
        let img = test_image(IMG);
        let mut w = e.open_partition(2).unwrap();
        for fail in [0, 1] {
            let before = w;
            e.emmc.host.fail_write_in = Some(fail);
            assert!(e.write_partition_data(&mut w, 0, &img).is_err());
            assert_eq!(w, before);
        }
        e.write_partition_data(&mut w, 0, &img).unwrap();
        e.finish_partition(&mut w, &header_for(&img)).unwrap();
    }

    /// The read-back of a finish asks again for what the card left out, twice in all, and its check takes
    /// each block once. A card that stays silent ends it after three transfers.
    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-218
    #[test]
    fn a_finish_survives_a_block_that_was_left_out() {
        let img = test_image(IMG);
        let p = partition(1).unwrap();
        let last = p.data + (IMG - 1) / SECTOR as u32;
        // at the start, in the middle, at the end; twice; in two pieces
        let good: [&[(u32, u32)]; 5] = [
            &[(p.data, 1)],
            &[(p.data + 2, 1)],
            &[(last, 1)],
            &[(p.data + 2, 2)],
            &[(p.data, 1), (last, 1)],
        ];
        let silent = [(p.data, u32::MAX)];
        for (left_out, is_good) in good
            .map(|l| (l, true))
            .into_iter()
            .chain([(&silent[..], false)])
        {
            let mut e = board();
            let mut w = e.open_partition(1).unwrap();
            e.write_partition_data(&mut w, 0, &img).unwrap();
            e.emmc.host.left_out = left_out.iter().copied().collect();
            e.emmc.host.reads.clear();
            let r = e.finish_partition(&mut w, &header_for(&img));
            assert_eq!(r.is_ok(), is_good, "{left_out:?}: {r:?}");
            assert_eq!(e.copy_state(1) == CopyState::Valid, is_good);
            if !is_good {
                assert_eq!(e.emmc.host.reads[..TRIES], [p.data; TRIES]);
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-214
    #[test]
    fn addressing_is_proven_by_the_data_headers() {
        let mut e = board();
        assert!(e.addressing_proven());
        for p in PARTITIONS.iter().filter(|p| p.record >= 4) {
            e.emmc.host.mem.remove(&p.header);
        }
        assert!(!e.addressing_proven(), "two headers");
    }
}
