// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! eMMC sector map (spec 09 §2) and partition header checks.
//!
//! All numbers are 512-byte sector addresses (LBA). The BSP's eMMC policy is read-only unless the
//! caller asks for writes explicitly ([`WritePolicy`]).

use core::ops::Range;

/// Sector size (spec 09 §1).
pub const SECTOR: usize = 512;

/// A firmware-image partition: one header sector, then the data area (spec 09 §2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partition {
    /// Package record number (spec 01 §5).
    pub record: u8,
    pub header: u32,
    pub data: u32,
    /// Data-area capacity in sectors.
    pub capacity: u32,
}

// TRLC-LINKS: REQ-SDK-020
const fn p(record: u8, header: u32, capacity: u32) -> Partition {
    Partition {
        record,
        header,
        data: header + 1,
        capacity,
    }
}

/// The 16 firmware partitions, in sector order (spec 09 §2.1).
pub const PARTITIONS: [Partition; 16] = [
    p(0, 0x000000, 0x4001),
    p(1, 0x004003, 0x4001),
    p(2, 0x008006, 0x0400),
    p(3, 0x008809, 0x0080),
    p(4, 0x00890C, 0x0800),
    p(5, 0x00910F, 0x7BF8),
    p(8, 0x0130E8, 0x0080),
    p(9, 0x01327B, 0x6000),
    p(6, 0x01CFBC, 0x0020),
    p(7, 0x01CFFD, 0x0040),
    p(10, 0x11F5C8, 0x1202),
    p(13, 0x1207CB, 0x00A0),
    p(12, 0x12086C, 0x00A0),
    p(11, 0x12090C, 0x80400),
    p(14, 0x1A134D, 0x80400),
    p(15, 0x2A3C06, 0x113A00),
];

/// The partition holding package record `record`.
// TRLC-LINKS: REQ-SDK-020
pub fn partition(record: u8) -> Option<&'static Partition> {
    PARTITIONS.iter().find(|p| p.record == record)
}

/// Header-sector magic (spec 09 §2.1).
pub const HEADER_MAGIC: u32 = 0x5611_2603;

/// First 16 bytes of a header sector (spec 09 §2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartitionHeader {
    pub magic: u32,
    pub version: u32,
    pub crc32: u32,
    pub size: u32,
}

impl PartitionHeader {
    // ENGMODEL-LINKS: DO-SDK-BSP-PARTITION
    // TRLC-LINKS: REQ-SDK-217, REQ-SDK-218
    pub fn parse(sector: &[u8]) -> Self {
        let w =
            |o: usize| u32::from_le_bytes([sector[o], sector[o + 1], sector[o + 2], sector[o + 3]]);
        Self {
            magic: w(0),
            version: w(4),
            crc32: w(8),
            size: w(12),
        }
    }
    /// Valid per spec 09 §2.1: magic matches, size non-zero and fits the data area.
    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-217, REQ-SDK-218
    pub fn is_valid(&self, part: &Partition) -> bool {
        self.magic == HEADER_MAGIC
            && self.size != 0
            && self.size as u64 <= part.capacity as u64 * SECTOR as u64
    }
}

/// Result of the start-up check of all partitions (spec 09 §2.1, spec 02 §4.3 item 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupCheck {
    /// All valid and versions equal.
    Ok { version: u32 },
    /// Partition with this record is invalid: enter update mode.
    Invalid { record: u8 },
    /// Versions differ: enter update mode.
    VersionMismatch { record: u8 },
}

/// Check all 16 partition headers, given in [`PARTITIONS`] order.
// ENGMODEL-LINKS: IF-SDK-BSP-EMMC, STATE-SDK-BSP-BOARD-NORMAL, STATE-SDK-BSP-BOARD-UPDATE-MODE
// TRLC-LINKS: REQ-SDK-217
pub fn startup_check(headers: &[PartitionHeader; 16]) -> StartupCheck {
    let mut version = None;
    for (h, part) in headers.iter().zip(PARTITIONS.iter()) {
        if !h.is_valid(part) {
            return StartupCheck::Invalid {
                record: part.record,
            };
        }
        match version {
            None => version = Some(h.version),
            Some(v) if v != h.version => {
                return StartupCheck::VersionMismatch {
                    record: part.record,
                }
            }
            _ => {}
        }
    }
    StartupCheck::Ok {
        version: version.unwrap_or(0),
    }
}

/// User-data slot volume (spec 09 §2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    pub name: &'static str,
    pub first: u32,
    pub sectors: u32,
    pub sectors_per_slot: u32,
}

impl Volume {
    // TRLC-LINKS: REQ-SDK-020
    pub const fn slots(&self) -> u32 {
        self.sectors / self.sectors_per_slot
    }
    // TRLC-LINKS: REQ-SDK-020
    pub const fn slot_sector(&self, i: u32) -> u32 {
        self.first + i * self.sectors_per_slot
    }
    /// Data bytes per copy, C = (k·512 − 0x18) / 2 (spec 09 §3).
    // TRLC-LINKS: REQ-SDK-020
    pub const fn copy_capacity(&self) -> u32 {
        (self.sectors_per_slot * SECTOR as u32 - 0x18) / 2
    }
}

/// Slot volumes (spec 09 §2.2).
pub const VOLUMES: [Volume; 7] = [
    Volume {
        name: "ir",
        first: 0x01DA80,
        sectors: 0x1202,
        sectors_per_slot: 36,
    },
    Volume {
        name: "globals",
        first: 0x01EC82,
        sectors: 0x00A0,
        sectors_per_slot: 20,
    },
    Volume {
        name: "setlists",
        first: 0x01ED24,
        sectors: 0x00A0,
        sectors_per_slot: 20,
    },
    Volume {
        name: "presets",
        first: 0x01EDC6,
        sectors: 0x80400,
        sectors_per_slot: 512,
    },
    Volume {
        name: "preset_sources",
        first: 0x09F1C8,
        sectors: 0x80400,
        sectors_per_slot: 512,
    },
    Volume {
        name: "aux_a",
        first: 0x22174A,
        sectors: 0x00A0,
        sectors_per_slot: 40,
    },
    Volume {
        name: "aux_b",
        first: 0x2A367C,
        sectors: 0x0100,
        sectors_per_slot: 256,
    },
];

/// CRC-32 (zlib/IEEE, reflected, polynomial 0xEDB88320) as used by spec 01 §6 and spec 09 §2.1.
// TRLC-LINKS: REQ-SDK-218
pub fn crc32(data: &[u8]) -> u32 {
    !crc32_update(0xFFFF_FFFF, data)
}

/// Running CRC-32: start with 0xFFFF_FFFF, feed the data in pieces, finish with `!`.
// TRLC-LINKS: REQ-SDK-218
pub fn crc32_update(mut c: u32, data: &[u8]) -> u32 {
    // a word at a time: a whole host image is summed twice in one answer of the update service
    let (words, rest) = data.as_chunks();
    for w in words {
        c = crate::ohl::crc32_step(c, u32::from_le_bytes(*w));
    }
    for &b in rest {
        c = crate::ohl::crc_step8(c, b);
    }
    c
}

/// Host image header (spec 02 §4.1): magic, format, length of the part its CRC-32 leaves out, and
/// the largest image.
pub const HOST_IMAGE_MAGIC: u32 = 0x230B_0C5E;
pub const HOST_IMAGE_FORMAT: u32 = 2;
pub const HOST_IMAGE_HEADER_LEN: usize = 0x34;
pub const HOST_IMAGE_MAX: u64 = 4 << 20;

/// Local SRAM bank 1, where the entry address is (spec 02 §4.1).
const ENTRY_RANGE: Range<u32> = 0x1000_0000..0x1002_0000;
/// Memory a section may load into (spec 02 §4.1): local SRAM banks 1 and 2, AHB SRAM, and the
/// SDRAM's chip select, as the size of the SDRAM is not known for certain.
const SECTION_RANGES: [Range<u32>; 4] = [
    ENTRY_RANGE,
    0x1008_0000..0x1009_2000,
    0x2000_0000..0x2001_0000,
    0x2800_0000..0x3000_0000,
];

/// What a host copy (record 0 or 1) on the card is worth, contents included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyState {
    /// Storage header, storage CRC and host image checks all pass.
    Valid,
    /// Read completely, and one of the checks fails.
    Invalid,
    /// The header or the data cannot be read: it may be good.
    Unreadable,
}

/// The twin rule: a host copy may be opened, which invalidates it, if the other copy is valid or
/// if there is nothing to lose because it is itself invalid. An unreadable copy counts as one
/// that may be the last good one.
// TRLC-LINKS: REQ-SDK-219
pub const fn may_open_host(target: CopyState, other: CopyState) -> bool {
    matches!(other, CopyState::Valid) || matches!(target, CopyState::Invalid)
}

/// The section headers of a host image, followed while it is fed: `size`, load address and file
/// offset of the next section header, then `size` bytes (spec 02 §4.1).
#[derive(Clone, Copy, Debug)]
struct Chain {
    header: [u8; 12],
    /// Offset of the section header that comes next.
    next: u64,
    count: u32,
    ok: bool,
    /// A section holds the entry address.
    entry: bool,
}

impl Chain {
    // TRLC-LINKS: REQ-SDK-218
    const fn new() -> Self {
        Self {
            header: [0; 12],
            next: HOST_IMAGE_HEADER_LEN as u64,
            count: 0,
            ok: true,
            entry: false,
        }
    }

    /// The bytes from offset `at` on. `entry`: the address of the image header.
    // TRLC-LINKS: REQ-SDK-218
    fn feed(&mut self, mut at: u64, mut data: &[u8], entry: u32) {
        while self.ok && !data.is_empty() {
            let gap = usize::try_from(self.next.saturating_sub(at)).unwrap_or(usize::MAX);
            let (skipped, rest) = data.split_at(gap.min(data.len()));
            at += skipped.len() as u64;
            let have = usize::try_from(at.saturating_sub(self.next)).unwrap_or(usize::MAX);
            let room = self.header.get_mut(have..).unwrap_or_default();
            let (h, rest) = rest.split_at(room.len().min(rest.len()));
            for (d, s) in room.iter_mut().zip(h) {
                *d = *s;
            }
            at += h.len() as u64;
            data = rest;
            if at == self.next + self.header.len() as u64 {
                self.section(at, entry);
            }
        }
    }

    /// A whole section header; its data start at offset `data`.
    // TRLC-LINKS: REQ-SDK-218
    fn section(&mut self, data: u64, entry: u32) {
        let word = |k: usize| {
            let b = self.header.get(4 * k..).and_then(|b| b.first_chunk());
            b.map_or(0, |b| u32::from_le_bytes(*b))
        };
        let (size, to, next) = (word(0), word(1), u64::from(word(2)));
        let end = u64::from(to) + u64::from(size);
        let loads = |r: &Range<u32>| r.contains(&to) && end <= u64::from(r.end);
        self.ok = next >= data + u64::from(size) && SECTION_RANGES.iter().any(loads);
        let at = entry & !1;
        self.entry |= at >= to && u64::from(at) < end;
        self.count = self.count.saturating_add(1);
        self.next = next;
    }
}

/// The checks over a partition's data, fed in order and in pieces of any size: its CRC-32, and
/// whether it is a host image (spec 02 §4.1).
#[derive(Clone, Copy, Debug)]
pub struct DataCheck {
    head: [u8; HOST_IMAGE_HEADER_LEN],
    len: u64,
    data_crc: u32,
    image_crc: u32,
    chain: Chain,
}

impl Default for DataCheck {
    // TRLC-LINKS: REQ-SDK-218
    fn default() -> Self {
        Self::new()
    }
}

impl DataCheck {
    // TRLC-LINKS: REQ-SDK-218
    pub const fn new() -> Self {
        Self {
            head: [0; HOST_IMAGE_HEADER_LEN],
            len: 0,
            data_crc: 0xFFFF_FFFF,
            image_crc: 0xFFFF_FFFF,
            chain: Chain::new(),
        }
    }

    // TRLC-LINKS: REQ-SDK-218
    pub fn feed(&mut self, data: &[u8]) {
        self.data_crc = crc32_update(self.data_crc, data);
        let at = usize::try_from(self.len).unwrap_or(usize::MAX);
        let head = self.head.get_mut(at..).unwrap_or_default();
        let (h, rest) = data.split_at(head.len().min(data.len()));
        for (d, s) in head.iter_mut().zip(h) {
            *d = *s;
        }
        self.image_crc = crc32_update(self.image_crc, rest);
        let entry = self.word(0x14).unwrap_or(0);
        self.chain.feed(self.len + h.len() as u64, rest, entry);
        self.len = self.len.saturating_add(data.len() as u64);
    }

    /// CRC-32 of everything fed.
    // TRLC-LINKS: REQ-SDK-218
    pub fn crc(&self) -> u32 {
        !self.data_crc
    }

    /// A word of the image header.
    // TRLC-LINKS: REQ-SDK-218
    fn word(&self, at: usize) -> Option<u32> {
        let b = self.head.get(at..)?.first_chunk()?;
        Some(u32::from_le_bytes(*b))
    }

    /// Whether everything fed is one host image: magic, length, CRC-32 of the bytes from 0x34 on,
    /// format 2, words 0x24-0x2C zero (a non-zero one asks for a check nobody has described),
    /// at most 4 MiB; the chain of section headers has the stated number of sections, each loads
    /// into memory of the unit, and it ends at the length; the entry is Thumb code in a section
    /// in local SRAM bank 1.
    // TRLC-LINKS: REQ-SDK-218
    pub fn is_host_image(&self) -> bool {
        let fixed = [
            (0x00, HOST_IMAGE_MAGIC),
            (0x08, !self.image_crc),
            (0x0C, HOST_IMAGE_FORMAT),
            (0x10, self.chain.count),
            (0x24, 0),
            (0x28, 0),
            (0x2C, 0),
        ];
        let entry = |e: u32| e & 1 == 1 && ENTRY_RANGE.contains(&e);
        (HOST_IMAGE_HEADER_LEN as u64..=HOST_IMAGE_MAX).contains(&self.len)
            && self.word(4).map(u64::from) == Some(self.len)
            && fixed.iter().all(|&(o, v)| self.word(o) == Some(v))
            && self.chain.ok
            && self.chain.count > 0
            && self.chain.next == self.len
            && self.chain.entry
            && self.word(0x14).is_some_and(entry)
    }
}

/// Data headers (records 2-15) that must stand where the map says before the first write.
pub const PROOF_HEADERS: usize = 3;

/// Whether the map fits the card: it is large enough, and at least [`PROOF_HEADERS`] headers of
/// records 2-15 are at their sectors. A card addressed in the wrong unit shows none.
// TRLC-LINKS: REQ-SDK-214
pub fn addressing_proven(card_sectors: u32, valid_data_headers: usize) -> bool {
    card_sectors >= MIN_SECTORS && valid_data_headers >= PROOF_HEADERS
}

/// Highest sector the map uses + 1 (spec 09 §1: at least 0x3B7607 sectors).
pub const MIN_SECTORS: u32 = 0x3B7607;

/// Whether eMMC writes are allowed. The BSP default is [`WritePolicy::ReadOnly`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WritePolicy {
    #[default]
    ReadOnly,
    /// Writes allowed only inside the slot volumes (user data).
    UserVolumes,
    /// Writes allowed anywhere, including firmware partitions (update mode only).
    Unrestricted,
    /// Writes allowed only inside one sector window (e.g. the USB drive volume).
    Window(SectorWindow),
    /// Writes allowed only inside the 16 firmware partitions, header sector and data area up to
    /// the capacity (spec 09 §2.1): the update service. Never the user-data volumes or the gap
    /// sectors (record 9's read-ahead) between partitions.
    FirmwarePartitions,
}

/// A window of the device exposed as its own block device (USB drive mode,
/// open-helixlt-sounds docs/usb-drive.md): window LBA `n` is device sector `first + n`.
// TRLC-LINKS: REQ-SDK-021
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectorWindow {
    pub first: u32,
    pub sectors: u32,
}

impl SectorWindow {
    /// The USB drive volume: device sectors 0x222800..0x2A1FFF, inside the claimed region
    /// 0x222000..0x2A2FFF between auxiliary volumes A and B (spec 09 §2.2).
    pub const USB_DRIVE: SectorWindow = SectorWindow {
        first: 0x22_2800,
        sectors: 0x7_F800,
    };
    /// The firmware's own store, primary copy: the reserved run between area C and the
    /// descriptor copy (open-helixlt-firmware docs/preset-format.md; inside the claimed region).
    pub const FW_STORE_A: SectorWindow = SectorWindow {
        first: 0x2A_2800,
        sectors: 0x7FF,
    };
    /// Backup copy of the store: the reserved run after the primary descriptor.
    pub const FW_STORE_B: SectorWindow = SectorWindow {
        first: 0x22_2001,
        sectors: 0x7FF,
    };
    /// The third of the three areas of the firmware's store: the run after the drive volume.
    pub const FW_STORE_C: SectorWindow = SectorWindow {
        first: 0x2A_2000,
        sectors: 0x7FF,
    };
    /// The claimed region including descriptors and guard (docs/usb-drive.md).
    pub const USB_DRIVE_REGION: SectorWindow = SectorWindow {
        first: 0x22_2000,
        sectors: 0x8_1000,
    };

    /// Device sector of window LBA `lba` for an access of `n` sectors, or `None` when any
    /// part lies outside the window. The bound is checked before the addition, in u64.
    // TRLC-LINKS: REQ-SDK-222
    pub const fn map(&self, lba: u32, n: u32) -> Option<u32> {
        if n == 0 || lba >= self.sectors || n > self.sectors - lba {
            return None;
        }
        let dev = self.first as u64 + lba as u64;
        if dev + n as u64 > u32::MAX as u64 + 1 {
            return None;
        }
        Some(dev as u32)
    }

    /// Whether device sectors `lba .. lba + n` lie wholly inside the window.
    // TRLC-LINKS: REQ-SDK-214
    pub const fn contains(&self, lba: u32, n: u32) -> bool {
        lba >= self.first && (lba as u64 + n as u64) <= self.first as u64 + self.sectors as u64
    }
}

impl WritePolicy {
    /// May sectors `lba .. lba + n` be written?
    // ENGMODEL-LINKS: IF-SDK-BSP-EMMC
    // TRLC-LINKS: REQ-SDK-214
    pub fn allows(&self, lba: u32, n: u32) -> bool {
        match self {
            WritePolicy::ReadOnly => false,
            WritePolicy::Unrestricted => true,
            WritePolicy::Window(w) => w.contains(lba, n),
            WritePolicy::FirmwarePartitions => PARTITIONS
                .iter()
                .any(|p| lba >= p.header && (lba as u64 + n as u64) <= writable_end(p) as u64),
            WritePolicy::UserVolumes => VOLUMES.iter().any(|v| {
                lba >= v.first && (lba as u64 + n as u64) <= v.first as u64 + v.sectors as u64
            }),
        }
    }
}

// ------------------------------------------------------------------ partition writes

/// First sector after the writable part of a partition: the end of its data area, cut at the
/// next area (another partition's header or a user-data volume). Two listed capacities reach
/// into the next area (spec 09 §2.1: record 12 into record 11's header, record 14 into
/// auxiliary volume A); an image must not be longer than the space before it.
// TRLC-LINKS: REQ-SDK-218
pub fn writable_end(p: &Partition) -> u32 {
    let cap_end = p.data + p.capacity;
    let next_part = PARTITIONS
        .iter()
        .map(|q| q.header)
        .filter(|&h| h > p.header);
    let next_vol = VOLUMES.iter().map(|v| v.first).filter(|&f| f > p.header);
    next_part
        .chain(next_vol)
        .filter(|&a| a < cap_end)
        .min()
        .unwrap_or(cap_end)
}

/// Why a partition write step was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError {
    NoSuchRecord,
    /// The twin rule forbids it ([`may_open_host`]).
    TwinInvalid,
    /// Data not in order (each chunk must start where the last ended) or not whole sectors
    /// before the last chunk.
    OutOfOrder,
    /// Past the data-area capacity.
    TooLong,
    /// Header refused: wrong magic, size not equal to the data written, or CRC mismatch.
    BadHeader,
    /// Host copy whose data are not a host image ([`DataCheck::is_host_image`]).
    BadImage,
    /// Step not allowed in this state (e.g. data before open, header twice).
    State,
}

/// The update of one partition, in the only order that keeps the device contract of spec 08
/// §7.8: the header sector is zeroed first (the partition is invalid from then on), the data
/// are written in order within the capacity, and the header goes last, only for exactly the
/// bytes written and only with the CRC-32 the caller computed over them (spec 01 §6). Each
/// step returns the sector address to write; the caller performs the write (`host::emmc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartitionWrite {
    pub part: Partition,
    /// Bytes of image data accepted so far.
    pub written: u64,
    state: WriteState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteState {
    Data,
    /// Last chunk was partial: only the header may follow.
    Tail,
    Done,
}

impl PartitionWrite {
    /// Open `record`. For a host copy `copies` are the states of records 0 and 1 on the card;
    /// without them it is refused. Returns the writer and the header sector, which the caller
    /// must zero first.
    // ENGMODEL-LINKS: SM-SDK-BSP-PARTITION, STATE-SDK-BSP-PART-DATA, EVT-SDK-BSP-PART-OPEN, TR-SDK-BSP-PART-OPEN, FLOW-SDK-BSP-PARTITION-UPDATE
    // TRLC-LINKS: REQ-SDK-218, REQ-SDK-219
    pub fn open(record: u8, copies: Option<[CopyState; 2]>) -> Result<(Self, u32), WriteError> {
        let part = *partition(record).ok_or(WriteError::NoSuchRecord)?;
        let allowed = match (record, copies) {
            (0, Some([target, other])) | (1, Some([other, target])) => may_open_host(target, other),
            (0 | 1, None) => false,
            _ => true,
        };
        if !allowed {
            return Err(WriteError::TwinInvalid);
        }
        Ok((
            Self {
                part,
                written: 0,
                state: WriteState::Data,
            },
            part.header,
        ))
    }

    /// Accept the next `len` bytes of image data, starting at byte `offset` of the image.
    /// Returns the first sector to write them to. All chunks but the last are whole sectors.
    // ENGMODEL-LINKS: STATE-SDK-BSP-PART-TAIL, EVT-SDK-BSP-PART-SECTORS, EVT-SDK-BSP-PART-LAST, TR-SDK-BSP-PART-SECTORS, TR-SDK-BSP-PART-LAST
    // TRLC-LINKS: REQ-SDK-218
    pub fn data(&mut self, offset: u64, len: usize) -> Result<u32, WriteError> {
        if self.state != WriteState::Data {
            return Err(WriteError::State);
        }
        if offset != self.written || len == 0 {
            return Err(WriteError::OutOfOrder);
        }
        let end = self.written + len as u64;
        if end > (writable_end(&self.part) - self.part.data) as u64 * SECTOR as u64 {
            return Err(WriteError::TooLong);
        }
        let lba = self.part.data + (self.written / SECTOR as u64) as u32;
        self.written = end;
        if !len.is_multiple_of(SECTOR) {
            self.state = WriteState::Tail;
        }
        Ok(lba)
    }

    /// Finish with `header`: accepted only if its magic is right, its size equals the bytes
    /// written, and `read_back` (the written data as the caller read them back) has its CRC and,
    /// for a host copy, is a host image. Returns the header sector to write last.
    // ENGMODEL-LINKS: STATE-SDK-BSP-PART-IDLE, EVT-SDK-BSP-PART-FINISH, TR-SDK-BSP-PART-FINISH-DATA, TR-SDK-BSP-PART-FINISH-TAIL
    // TRLC-LINKS: REQ-SDK-218
    pub fn finish(
        &mut self,
        header: &PartitionHeader,
        read_back: &DataCheck,
    ) -> Result<u32, WriteError> {
        if self.state == WriteState::Done {
            return Err(WriteError::State);
        }
        let complete = header.magic == HEADER_MAGIC && header.size as u64 == self.written;
        let same = read_back.len == self.written && header.crc32 == read_back.crc();
        if !(complete && same && header.is_valid(&self.part)) {
            return Err(WriteError::BadHeader);
        }
        if self.part.record <= 1 && !read_back.is_host_image() {
            return Err(WriteError::BadImage);
        }
        self.state = WriteState::Done;
        Ok(self.part.header)
    }
}

/// A host image of `len` bytes that passes the checks of [`DataCheck`].
#[cfg(test)]
pub(crate) fn test_image(len: u32) -> Vec<u8> {
    let mut img: Vec<u8> = (0..len).map(|i| i.to_le_bytes()[0] ^ 0x5A).collect();
    let put = |img: &mut [u8], o: usize, v: u32| {
        *img.get_mut(o..).unwrap().first_chunk_mut().unwrap() = v.to_le_bytes();
    };
    let words = [
        (0, HOST_IMAGE_MAGIC),
        (4, len),
        (0x0C, HOST_IMAGE_FORMAT),
        (0x10, 1),
        (0x14, 0x1000_0101),
        (0x34, len - 0x40),
        (0x38, 0x1000_0000),
        (0x3C, len),
    ];
    for (o, v) in words
        .into_iter()
        .chain((0x24..0x34).step_by(4).map(|o| (o, 0)))
    {
        put(&mut img, o, v);
    }
    let crc = crc32(img.get(HOST_IMAGE_HEADER_LEN..).unwrap());
    put(&mut img, 8, crc);
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-020
    #[test]
    fn data_follows_header_and_fits() {
        let mut sorted = PARTITIONS;
        sorted.sort_by_key(|p| p.header);
        assert_eq!(sorted, PARTITIONS);
        for w in PARTITIONS.windows(2) {
            // Record 12's data area touches record 11's header (spec 09 §2.1 note); others gap.
            assert!(w[0].data + w[0].capacity <= w[1].header + 1, "{:?}", w[0]);
        }
        let last = PARTITIONS[15];
        assert!(last.data + last.capacity <= MIN_SECTORS);
    }

    // TRLC-LINKS: REQ-SDK-020
    #[test]
    fn slot_capacities() {
        for (k, capacity) in [(3, 131_060), (2, 5_108), (0, 9_204)] {
            assert_eq!(VOLUMES[k].copy_capacity(), capacity, "volume {k}");
        }
        for (k, slots) in [(3, 1026), (0, 128)] {
            assert_eq!(VOLUMES[k].slots(), slots, "volume {k}");
        }
    }

    // TRLC-LINKS: REQ-SDK-214
    #[test]
    fn write_policy() {
        assert!(!WritePolicy::default().allows(0x01EDC6, 1));
        assert!(WritePolicy::UserVolumes.allows(0x01EDC6, 512));
        assert!(!WritePolicy::UserVolumes.allows(0, 1));
        assert!(!WritePolicy::UserVolumes.allows(0x01EC82 + 0x9F, 2));
    }

    // TRLC-LINKS: REQ-SDK-214, REQ-SDK-222
    #[test]
    fn usb_window() {
        let w = SectorWindow::USB_DRIVE;
        for (lba, n, want) in [
            (0, 1, Some(0x22_2800)),
            (0x7_F7FF, 1, Some(0x2A_1FFF)),
            (0x7_F800, 1, None),
            (0x7_F7FF, 2, None),
            (u32::MAX, 2, None),
            (5, 0, None),
        ] {
            assert_eq!(w.map(lba, n), want, "{lba:#x} + {n}");
        }
        // Region lies between aux A (ends 0x2217E9) and aux B (starts 0x2A367C), and holds the window.
        let r = SectorWindow::USB_DRIVE_REGION;
        assert!(r.first > 0x22_17E9 && r.first + r.sectors <= 0x2A_367C);
        assert!(r.contains(w.first, w.sectors));
        for v in VOLUMES {
            assert!(
                v.first + v.sectors <= r.first || v.first >= r.first + r.sectors,
                "{}",
                v.name
            );
        }
        for p in PARTITIONS {
            assert!(
                p.data + p.capacity <= r.first || p.header >= r.first + r.sectors,
                "{}",
                p.record
            );
        }
        // One after the other, without overlap: descriptor, B, drive, C, A, descriptor.
        let descriptor = |first| SectorWindow { first, sectors: 1 };
        let order = [
            descriptor(r.first),
            SectorWindow::FW_STORE_B,
            w,
            SectorWindow::FW_STORE_C,
            SectorWindow::FW_STORE_A,
            descriptor(r.first + r.sectors - 1),
        ];
        assert!(order.iter().all(|a| r.contains(a.first, a.sectors)));
        assert!(order
            .windows(2)
            .all(|p| p[0].first + p[0].sectors <= p[1].first));
        let pol = WritePolicy::Window(w);
        assert!(pol.allows(0x22_2800, 8));
        assert!(!pol.allows(0x22_27FF, 1));
        assert!(pol.allows(0x2A_1FFF, 1));
        assert!(!pol.allows(0x2A_1FFF, 2));
    }

    // TRLC-LINKS: REQ-SDK-218
    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        for n in 0..9 {
            let (a, b) = b"123456789".split_at(n);
            assert_eq!(!crc32_update(crc32_update(!0, a), b), 0xCBF4_3926);
        }
    }

    // TRLC-LINKS: REQ-SDK-216, REQ-SDK-217
    #[test]
    fn startup() {
        let mut h = [PartitionHeader {
            magic: HEADER_MAGIC,
            version: 1,
            crc32: 0,
            size: 512,
        }; 16];
        assert_eq!(startup_check(&h), StartupCheck::Ok { version: 1 });
        h[3].version = 2;
        assert_eq!(
            startup_check(&h),
            StartupCheck::VersionMismatch { record: 3 }
        );
        h[3].version = 1;
        h[2].size = 0x401 * 512;
        assert_eq!(startup_check(&h), StartupCheck::Invalid { record: 2 });
    }

    /// `p` allows a partition's header and data area, not beyond its capacity.
    fn check_partition_writable(p: WritePolicy, r: &Partition) {
        assert!(p.allows(r.header, 1));
        assert!(p.allows(r.data, r.capacity));
        assert!(!p.allows(r.data, r.capacity + 1), "past the capacity");
    }

    /// The two capacities that reach into the next area are cut there (spec 09 §2.1).
    fn check_cut_capacities(p: WritePolicy) {
        assert_eq!(writable_end(partition(12).unwrap()), 0x12_090C);
        assert_eq!(writable_end(partition(14).unwrap()), 0x22_174A);
        assert!(!p.allows(0x12_090B, 2));
    }

    // TRLC-LINKS: REQ-SDK-214
    #[test]
    fn firmware_partition_policy() {
        let p = WritePolicy::FirmwarePartitions;
        let r2 = partition(2).unwrap();
        check_partition_writable(p, r2);
        // Record 9's read-ahead gap and the user volumes are not writable.
        assert!(!p.allows(0x01_927C, 1));
        assert!(VOLUMES.iter().all(|v| !p.allows(v.first, 1)));
        check_cut_capacities(p);
        assert!(!WritePolicy::ReadOnly.allows(r2.header, 1));
    }

    /// Every pair of states: docs/rescue-image.md §4 of open-helixlt-firmware (its table without
    /// the rules of the rescue image itself).
    // TRLC-LINKS: REQ-SDK-219
    #[test]
    fn twin_rule_table() {
        use CopyState::{Invalid as I, Unreadable as U, Valid as V};
        for (r0, r1, open0, open1) in [
            (V, V, true, true),
            (V, I, false, true),
            (V, U, false, true),
            (I, V, true, false),
            (I, I, true, true),
            (I, U, true, false),
            (U, V, true, false),
            (U, I, false, true),
            (U, U, false, false),
        ] {
            for (rec, want) in [(0, open0), (1, open1)] {
                let r = PartitionWrite::open(rec, Some([r0, r1])).map(|_| ());
                let want = if want {
                    Ok(())
                } else {
                    Err(WriteError::TwinInvalid)
                };
                assert_eq!(r, want, "open {rec} with {r0:?} / {r1:?}");
            }
        }
        assert!(PartitionWrite::open(0, None).is_err(), "states not known");
    }

    // TRLC-LINKS: REQ-SDK-218
    #[test]
    fn host_image_checks() {
        let good = test_image(700);
        let ok = |img: &[u8], piece: usize| {
            let mut c = DataCheck::new();
            img.chunks(piece).for_each(|p| c.feed(p));
            assert_eq!(c.crc(), crc32(img));
            c.is_host_image()
        };
        for piece in [1, 7, 0x34, 512, 700] {
            assert!(ok(&good, piece), "pieces of {piece}");
        }
        for at in [0, 4, 8, 0x0C, 0x24, 0x28, 0x2C, 0x34, 699] {
            let mut bad = good.clone();
            *bad.get_mut(at).unwrap() ^= 1;
            assert!(!ok(&bad, 512), "byte {at:#x}");
        }
        for len in [699, 0x20] {
            assert!(!ok(good.get(..len).unwrap(), 512), "{len} bytes");
        }
    }

    fn len32(b: &[u8]) -> u32 {
        u32::try_from(b.len()).unwrap()
    }

    /// An image with sections `(load address, bytes, gap behind them)`.
    fn sections(entry: u32, count: u32, sections: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut img = vec![0u8; HOST_IMAGE_HEADER_LEN];
        for &(to, size, gap) in sections {
            let next = len32(&img) + 12 + size + gap;
            for v in [size, to, next] {
                img.extend(v.to_le_bytes());
            }
            img.resize(next as usize, 0xA5);
        }
        let words = [
            HOST_IMAGE_MAGIC,
            len32(&img),
            crc32(&img[HOST_IMAGE_HEADER_LEN..]),
            HOST_IMAGE_FORMAT,
            count,
            entry,
        ];
        for (k, v) in words.iter().enumerate() {
            img[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
        }
        img
    }

    // TRLC-LINKS: REQ-SDK-218
    #[test]
    fn host_image_sections() {
        let ok = |img: &[u8]| {
            let r = [1, 5, 13, 512, 4096].map(|piece| {
                let mut c = DataCheck::new();
                img.chunks(piece).for_each(|p| c.feed(p));
                c.is_host_image()
            });
            assert!(r.iter().all(|x| *x == r[0]), "the pieces do not matter");
            r[0]
        };
        let code = (0x1000_0000, 0x100, 0);
        let typical = [
            code,
            (0x1008_8000, 0x33, 1),
            (0x2800_0000, 0x1001, 3),
            (0x2000_0000, 0x40, 0),
        ];
        let good = sections(0x1000_0101 - 4, 4, &typical);
        assert!(ok(&good));
        for count in [0, 3, 5] {
            assert!(
                !ok(&sections(0x1000_0001, count, &typical)),
                "count {count}"
            );
        }
        assert!(!ok(&sections(0x1000_0001, 0, &[])), "no section");
        for entry in [
            0x1000_0000,
            0x1000_0101,
            0x1008_8001,
            0x0000_0001,
            0x2000_0001,
        ] {
            assert!(!ok(&sections(entry, 4, &typical)), "entry {entry:#x}");
        }
        for (to, size, want) in [
            (0x1001_FF00, 0x100, true),
            (0x1001_FF00, 0x101, false),
            (0x1009_1FF0, 0x10, true),
            (0x1009_1FF0, 0x11, false),
            (0x2000_FFFF, 1, true),
            (0x2000_FFFF, 2, false),
            (0x2FFF_FFFF, 2, false),
            (0x4005_3100, 4, false),
            (0xFFFF_FFFF, 1, false),
        ] {
            let img = sections(0x1000_0001, 2, &[code, (to, size, 0)]);
            assert_eq!(ok(&img), want, "{size:#x} bytes at {to:#x}");
        }
        // sizes and offsets that lead out of the image, back, or into the middle of a section
        let patched = |at: usize, v: u32| {
            let mut img = good.clone();
            img[at..at + 4].copy_from_slice(&v.to_le_bytes());
            let crc = crc32(&img[HOST_IMAGE_HEADER_LEN..]);
            img[8..12].copy_from_slice(&crc.to_le_bytes());
            ok(&img)
        };
        assert!(patched(0x34, 0x100));
        for (at, v) in [
            (0x34, 0x101),
            (0x34, u32::MAX),
            (0x3C, 0x34),
            (0x3C, 0),
            (0x3C, 0x13F),
            (0x3C, 0x144),
            (0x3C, len32(&good)),
            (0x3C, len32(&good) + 1),
            (0x3C, u32::MAX),
        ] {
            assert!(!patched(at, v), "{v:#x} at {at:#x}");
        }
    }

    // TRLC-LINKS: REQ-SDK-214
    #[test]
    fn addressing_proof() {
        assert!(addressing_proven(MIN_SECTORS, 3));
        assert!(!addressing_proven(MIN_SECTORS - 1, 14));
        assert!(!addressing_proven(MIN_SECTORS, 2));
    }

    // TRLC-LINKS: REQ-SDK-218, REQ-SDK-219
    #[test]
    fn partition_write_order() {
        let (mut w, zero) = PartitionWrite::open(2, None).unwrap();
        assert_eq!(zero, partition(2).unwrap().header);
        let d = partition(2).unwrap().data;
        assert_eq!(w.data(0, 1024), Ok(d));
        assert_eq!(w.data(0, 512), Err(WriteError::OutOfOrder));
        assert_eq!(w.data(1024, 100), Ok(d + 2));
        assert_eq!(
            w.data(1124, 512),
            Err(WriteError::State),
            "nothing after a partial chunk"
        );
        let check = |data: &[u8]| {
            let mut c = DataCheck::new();
            c.feed(data);
            c
        };
        let good = check(&[7; 1124]);
        let h = PartitionHeader {
            magic: HEADER_MAGIC,
            version: 7,
            crc32: crc32(&[7; 1124]),
            size: 1124,
        };
        for (h, c, why) in [
            (PartitionHeader { size: 1000, ..h }, good, "size"),
            (h, check(&[8; 1124]), "CRC mismatch"),
            (h, check(&[7; 1000]), "not all read back"),
        ] {
            assert_eq!(w.finish(&h, &c), Err(WriteError::BadHeader), "{why}");
        }
        assert_eq!(w.finish(&h, &good), Ok(zero));
        assert_eq!(w.finish(&h, &good), Err(WriteError::State));
        let (mut w, _) = PartitionWrite::open(3, None).unwrap();
        let cap = partition(3).unwrap().capacity as usize * SECTOR;
        assert_eq!(w.data(0, cap + 512), Err(WriteError::TooLong));
    }
}
