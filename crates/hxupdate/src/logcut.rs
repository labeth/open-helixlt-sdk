// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Log-based power cuts as sweep evidence.
//!
//! The simulator records every eMMC block write of one complete update (the *parent* run,
//! `helixlt-sim run --emmc-write-log FILE`). A cut is then made offline from the parent's
//! input image and that log (`helixlt-sim emmc-cut --base IMG --log LOG --at N --tear MODE`),
//! and only the recovery runs from the cut image. This module reads the write log, derives the
//! cuts a sweep must cover from it and the package's partition map ([`plan`]), and checks the
//! results lines of such cuts ([`Verifier`]): the hash chain from the parent run to each cut
//! image and on to the image the gate checks at the end, the recovery path, and the final
//! contents. See `PROTOCOL.md` §4.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use hxpkg::partition::{self, MAP};
use hxpkg::Package;
use sha2::{Digest as _, Sha256};

use crate::gate::{self, SweepCut};
use crate::image::Image;

/// Write-log file magic.
pub const MAGIC: [u8; 8] = *b"HXWLOG1\n";
/// Write-log format version this reader takes.
pub const FORMAT_VERSION: u32 = 1;
/// Header: magic, version, block size, base image SHA-256 (32 B), simulator commit (40 B).
pub const HEADER_LEN: usize = 88;
/// Entry: seq, time (ps), LBA field (u64 LE each), then one 512-byte block.
pub const ENTRY_LEN: usize = 536;
/// The block size a write log must declare.
pub const BLOCK: u32 = 512;

/// Storage areas of an entry's LBA field (bit 63 set: bits 56..62 name the area).
pub const AREA_USER: u8 = 0;
pub const AREA_BOOT1: u8 = 1;
pub const AREA_BOOT2: u8 = 2;
pub const AREA_RPMB: u8 = 3;
pub const AREA_BUS_TEST: u8 = 4;
pub const AREA_UNALIGNED: u8 = 5;
pub const AREA_ERASE: u8 = 6;

/// Tear modes of the block a cut lands in, in plan order (`emmc-cut --tear`). `old`: the block
/// is lost; `new`: it lands whole; `erased`: it reads the erased value ([`ERASED`]);
/// `partial@N`: bytes 0..N land, N..512 stay old; `partial-old@N`: bytes 0..N stay old, N..512
/// land (the order in which a card programs a sector's bytes is unknown); `garbage`: it reads
/// as seeded noise.
///
/// The default splits land inside the small headers that decide recovery: a partition's header
/// sector holds magic, version, image CRC-32 and size in its first 16 bytes (spec 09 §2.1), a
/// slot of the slot file system two 12-byte copy headers at offsets 0 and 12 (length,
/// sequence, CRC-32; spec 09 §3). A split at 256 alone never tears them.
pub const DEFAULT_TEARS: &str =
    "old,new,erased,partial@4,partial@8,partial@12,partial@16,partial@24,partial@256,garbage";

/// The value an erased sector reads: EXT_CSD ERASED_MEM_CONT 0 (JEDEC JESD84-B51 §7.4.89),
/// emmc-cut's default; the sweep passes it explicitly (`--erased-byte`).
pub const ERASED: u8 = 0x00;
/// The other value an erased sector may read ([`Tear::ErasedFf`]).
pub const ERASED_FF: u8 = 0xFF;

/// The word for [`TearSet::Rescue`] where a tear set is given (`--tears`, `tears =`).
pub const RESCUE_TEARS: &str = "rescue";

/// What a sweep of the rescue image adds to [`DEFAULT_TEARS`] at a header sector or in the end phase: the
/// splits inside the size field (bytes 12 to 15 of a header), every split in the other direction, and an
/// erased sector that reads 0xFF.
const RESCUE_HEADER: &str = "partial@13,partial@14,partial@15,partial-old@4,partial-old@8,\
    partial-old@12,partial-old@13,partial-old@14,partial-old@15,partial-old@16,partial-old@24,\
    partial-old@256,erased-ff,unreadable";
/// The same at a data write, whose bytes have no fields to split.
const RESCUE_DATA: &str = "partial-old@256,erased-ff,unreadable";

/// Bytes of a sector.
const SECTOR: usize = 512;

/// A tear mode ([`DEFAULT_TEARS`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tear {
    Old,
    New,
    Erased,
    /// `partial@N`: bytes 0..N new.
    Partial(u16),
    /// `partial-old@N`: bytes 0..N old.
    PartialOld(u16),
    Garbage,
    /// `erased-ff`: an erased sector that reads 0xFF (emmc-cut: `erased`, `--erased-byte 0xFF`).
    ErasedFf,
    /// `unreadable`: the sector cannot be read until it is written again ([`read_error`]). The image holds
    /// noise there, for a program that gets the bytes without asking the card.
    Unreadable,
}

/// The tears of a plan at each of its writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TearSet {
    /// These at every write.
    Same(Vec<Tear>),
    /// [`DEFAULT_TEARS`], and what the rescue image has to stand besides, by the role of the write.
    Rescue,
}

impl TearSet {
    /// The set of a vendor update's sweep: [`DEFAULT_TEARS`].
    // TRLC-LINKS: REQ-SDK-052
    pub fn vendor() -> Result<Self, String> {
        parse_tears(DEFAULT_TEARS).map(Self::Same)
    }

    /// [`RESCUE_TEARS`], or a comma-separated set ([`parse_tears`]).
    // TRLC-LINKS: REQ-SDK-052
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            RESCUE_TEARS => Ok(Self::Rescue),
            _ => parse_tears(s).map(Self::Same),
        }
    }

    /// The tears at the write `p`. A sector that several cuts of the end phase share is left unreadable
    /// by the last one alone: what was in it before cannot be read any more. No recovery writes it, so every
    /// later start of the unit has the fault until the firmware writes the sector itself.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
    fn at(&self, p: &Point) -> Result<Vec<Tear>, String> {
        let mut v = match self {
            Self::Same(v) => v.clone(),
            Self::Rescue => {
                let more = if p.role.starts_with("data-") {
                    RESCUE_DATA
                } else {
                    RESCUE_HEADER
                };
                parse_tears(&format!("{DEFAULT_TEARS},{more}"))?
            }
        };
        v.retain(|t| *t != Tear::Unreadable || !p.again);
        Ok(v)
    }
}

impl Tear {
    /// A tear mode as emmc-cut names it; a bare `partial` (older simulators) is `partial@256`.
    /// A split lies in 1..=511 and is written without leading zeros.
    // TRLC-LINKS: REQ-SDK-052
    pub fn parse(s: &str) -> Option<Self> {
        let split = |n: &str| {
            let v: u16 = n.parse().ok()?;
            (v.to_string() == n && (1..SECTOR as u16).contains(&v)).then_some(v)
        };
        match s.split_once('@') {
            Some(("partial", n)) => split(n).map(Self::Partial),
            Some(("partial-old", n)) => split(n).map(Self::PartialOld),
            Some(_) => None,
            None => Self::WHOLE.iter().find(|(n, _)| *n == s).map(|(_, t)| *t),
        }
    }

    /// The modes named by one word.
    const WHOLE: [(&'static str, Self); 7] = [
        ("old", Self::Old),
        ("new", Self::New),
        ("erased", Self::Erased),
        ("partial", Self::Partial(256)),
        ("garbage", Self::Garbage),
        ("erased-ff", Self::ErasedFf),
        ("unreadable", Self::Unreadable),
    ];

    /// The name in plans, descriptors and emmc-cut's `tear=`.
    // TRLC-LINKS: REQ-SDK-052
    pub fn text(self) -> String {
        match self {
            Self::Old => "old".into(),
            Self::New => "new".into(),
            Self::Erased => "erased".into(),
            Self::Partial(n) => format!("partial@{n}"),
            Self::PartialOld(n) => format!("partial-old@{n}"),
            Self::Garbage => "garbage".into(),
            Self::ErasedFf => "erased-ff".into(),
            Self::Unreadable => "unreadable".into(),
        }
    }

    /// What the torn write leaves in its sector, as emmc-cut builds it: `old` the sector's
    /// contents before the write, `new` the logged data, `seed` the garbage seed.
    // TRLC-LINKS: REQ-SDK-052
    pub fn sector(self, old: &[u8; SECTOR], new: &[u8; SECTOR], seed: u64) -> [u8; SECTOR] {
        let mut v = *old;
        let mut copy = |r: std::ops::Range<usize>| {
            if let (Some(d), Some(s)) = (v.get_mut(r.clone()), new.get(r)) {
                d.copy_from_slice(s);
            }
        };
        match self {
            Self::Old => {}
            Self::New => copy(0..SECTOR),
            Self::Partial(n) => copy(0..usize::from(n)),
            Self::PartialOld(n) => copy(usize::from(n)..SECTOR),
            Self::Erased => v = [ERASED; SECTOR],
            Self::ErasedFf => v = [ERASED_FF; SECTOR],
            Self::Garbage | Self::Unreadable => {
                let mut st = seed;
                for ch in v.chunks_mut(8) {
                    ch.copy_from_slice(&splitmix(&mut st).to_le_bytes());
                }
            }
        }
        v
    }
}

/// Splitmix64 (Steele, Lea, Flood 2014): emmc-cut's `--tear garbage` bytes, 8 per step, little
/// endian.
// TRLC-LINKS: REQ-SDK-052
fn splitmix(s: &mut u64) -> u64 {
    *s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *s;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A comma-separated tear set (`--tears`, [`DEFAULT_TEARS`]); each mode once.
// TRLC-LINKS: REQ-SDK-052
pub fn parse_tears(s: &str) -> Result<Vec<Tear>, String> {
    let mut v: Vec<Tear> = Vec::new();
    for w in s.split(',') {
        let t = Tear::parse(w).filter(|t| t.text() == w).ok_or(format!(
            "tear {w:?}: old, new, erased, erased-ff, partial@N, partial-old@N (N 1..511), garbage or \
             unreadable"
        ))?;
        if v.contains(&t) {
            return Err(format!("tear {w} twice"));
        }
        v.push(t);
    }
    Ok(v)
}

/// Two tear names mean the same mode (`partial` is `partial@256`).
// TRLC-LINKS: REQ-SDK-052
pub fn same_tear(a: &str, b: &str) -> bool {
    matches!((Tear::parse(a), Tear::parse(b)), (Some(x), Some(y)) if x == y)
}

/// The fault of a run whose sector `lba` cannot be read until it is written again, as the simulator's
/// `--emmc-read-error` takes it and its `run-config:` line names it.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
pub fn read_error(lba: u64) -> String {
    format!("{lba:#x}+1:heal:timeout")
}

/// Plan kind of a log-cut sweep (recorded as `logcut:DIGEST`).
pub const PLAN_LOGCUT: &str = "logcut";

/// Milestones of the simulator's verdict line that show the documented recovery: update mode
/// entered with FS6+FS12 held at power-on, or by the boot-failure path.
pub const RECOVERY_ENTRIES: [&str; 2] = ["update-mode-forced", "update-mode-bootfail"];
/// Milestone of the rescue image's update service. It shows a recovery only in a run that started that
/// image ([`Verifier::served_by`]).
pub const RESCUE_ENTRY: &str = "rescue-service";
/// Verdict milestone of a normal start.
pub const NORMAL_BOOT: &str = "normal-boot";
/// Verdict milestone of a reply from the unit to a client (the rules file names the
/// simulator's `usb-data-in` condition so): a boot counts only with one after its normal start.
pub const SERVICE_REPLY: &str = "service-reply";

/// SHA-256 hex of a byte slice.
// TRLC-LINKS: REQ-SDK-052
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// SHA-256 hex of a file, read 1 MiB at a time.
// TRLC-LINKS: REQ-SDK-052
pub fn sha256_file(p: &Path) -> Result<String, String> {
    let mut f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", p.display()))?;
        if n == 0 {
            return Ok(hex(&h.finalize()));
        }
        h.update(buf.get(..n).ok_or("read")?);
    }
}

/// The area of an LBA field ([`AREA_USER`] for a plain user-area sector).
// TRLC-LINKS: REQ-SDK-052
pub fn area(raw: u64) -> u8 {
    if raw >> 63 == 0 {
        AREA_USER
    } else {
        ((raw >> 56) & 0x7f) as u8
    }
}

/// A parsed `--emmc-write-log` file: its hashes, and the LBA field of each block write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteLog {
    /// SHA-256 of the whole file.
    pub sha256: String,
    /// SHA-256 of the image the run started from (`--emmc`), from the header.
    pub base_sha256: String,
    /// The simulator commit from the header.
    pub sim_commit: String,
    /// LBA field of the block write with seq `i + 1`.
    pub lbas: Vec<u64>,
    /// Simulated time of the block write with seq `i + 1`, in picoseconds.
    pub times: Vec<u64>,
    /// Erase entries (area 6); they carry no seq of their own.
    pub erases: usize,
}

/// Fill `buf` from `r`: `Ok(false)` at a clean end before the first byte, `Err` on a short
/// read after it.
// TRLC-LINKS: REQ-SDK-052
fn read_entry(r: &mut impl Read, buf: &mut [u8]) -> Result<bool, String> {
    let mut got = 0usize;
    while got < buf.len() {
        let rest = buf.get_mut(got..).ok_or("buffer")?;
        match r.read(rest).map_err(|e| e.to_string())? {
            0 if got == 0 => return Ok(false),
            0 => return Err("write log: the last entry is cut off".into()),
            n => got = got.saturating_add(n),
        }
    }
    Ok(true)
}

/// Little-endian u64 at `off` of `b`.
// TRLC-LINKS: REQ-SDK-052
fn le64(b: &[u8], off: usize) -> Result<u64, String> {
    let s = off
        .checked_add(8)
        .and_then(|end| b.get(off..end))
        .ok_or("short field")?;
    Ok(u64::from_le_bytes(s.try_into().map_err(|_| "u64")?))
}

/// Little-endian u32 at `off` of `b`.
// TRLC-LINKS: REQ-SDK-052
fn le32(b: &[u8], off: usize) -> Result<u32, String> {
    let s = off
        .checked_add(4)
        .and_then(|end| b.get(off..end))
        .ok_or("short field")?;
    Ok(u32::from_le_bytes(s.try_into().map_err(|_| "u32")?))
}

impl WriteLog {
    // TRLC-LINKS: REQ-SDK-052
    pub fn read(p: &Path) -> Result<Self, String> {
        let f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
        Self::from_reader(BufReader::with_capacity(1 << 20, f))
            .map_err(|e| format!("{}: {e}", p.display()))
    }

    /// Parse a write log: header checked, data entries with consecutive seqs from 1, erase
    /// entries repeating the seq of the data entry before them.
    // TRLC-LINKS: REQ-SDK-052
    pub fn from_reader(mut r: impl Read) -> Result<Self, String> {
        let mut h = Sha256::new();
        let mut head = [0u8; HEADER_LEN];
        if !read_entry(&mut r, &mut head)? {
            return Err("write log: empty".into());
        }
        h.update(head);
        if head.get(..8) != Some(&MAGIC[..]) {
            return Err("write log: bad magic (not HXWLOG1)".into());
        }
        let version = le32(&head, 8)?;
        if version != FORMAT_VERSION {
            return Err(format!(
                "write log: format version {version}, need {FORMAT_VERSION}"
            ));
        }
        let block = le32(&head, 12)?;
        if block != BLOCK {
            return Err(format!("write log: block size {block}, need {BLOCK}"));
        }
        let base_sha256 = hex(head.get(16..48).ok_or("header")?);
        let commit = head.get(48..88).ok_or("header")?;
        let sim_commit: String = commit
            .iter()
            .take_while(|b| **b != 0)
            .map(|b| char::from(*b))
            .collect();
        let mut log = WriteLog {
            sha256: String::new(),
            base_sha256,
            sim_commit,
            lbas: Vec::new(),
            times: Vec::new(),
            erases: 0,
        };
        let mut e = vec![0u8; ENTRY_LEN];
        while read_entry(&mut r, &mut e)? {
            h.update(&e);
            log.take(&e)?;
        }
        log.sha256 = hex(&h.finalize());
        Ok(log)
    }

    /// One entry.
    // TRLC-LINKS: REQ-SDK-052
    fn take(&mut self, e: &[u8]) -> Result<(), String> {
        let seq = le64(e, 0)?;
        let raw = le64(e, 16)?;
        let last = self.lbas.len() as u64;
        if area(raw) == AREA_ERASE {
            if seq != last {
                return Err(format!(
                    "write log: erase entry with seq {seq} after data entry {last}"
                ));
            }
            self.erases = self.erases.saturating_add(1);
            return Ok(());
        }
        let want = last.checked_add(1).ok_or("seq overflow")?;
        if seq != want {
            return Err(format!("write log: seq {seq} where {want} was due"));
        }
        self.lbas.push(raw);
        self.times.push(le64(e, 8)?);
        Ok(())
    }

    /// The LBA field of block write `seq` (1-based).
    // TRLC-LINKS: REQ-SDK-052
    pub fn lba(&self, seq: u64) -> Option<u64> {
        let i = usize::try_from(seq.checked_sub(1)?).ok()?;
        self.lbas.get(i).copied()
    }

    /// Entries of areas 1-4 (boot partitions, RPMB, bus test) with seq at most `seq`.
    // TRLC-LINKS: REQ-SDK-052
    pub fn other_area_upto(&self, seq: u64) -> usize {
        let n = usize::try_from(seq).unwrap_or(usize::MAX);
        self.lbas
            .iter()
            .take(n)
            .filter(|r| (AREA_BOOT1..=AREA_BUS_TEST).contains(&area(**r)))
            .count()
    }

    /// Refused for a parent run: writes to the boot partitions, RPMB or unaligned user-area
    /// writes (an update must never make them), and any erase (the whole-sector reasoning of
    /// the cuts would not hold). Returns the count of bus-test entries (allowed).
    // TRLC-LINKS: REQ-SDK-052
    pub fn check_areas(&self) -> Result<usize, String> {
        if self.erases > 0 {
            return Err(format!(
                "the parent write log has {} erase entries: log cuts assume no erase \
                 (relax deliberately in logcut::WriteLog::check_areas)",
                self.erases
            ));
        }
        let areas = || self.lbas.iter().map(|raw| area(*raw));
        let odd = |a: &u8| ![AREA_USER, AREA_BUS_TEST].contains(a);
        if let Some((seq, a)) = (1usize..).zip(areas()).find(|(_, a)| odd(a)) {
            return Err(format!(
                "the parent write log has a write to {} (seq {seq}): an update must never write it",
                area_name(a)
            ));
        }
        Ok(areas().filter(|a| *a == AREA_BUS_TEST).count())
    }
}

/// An area an update must never write, for the refusal.
// TRLC-LINKS: REQ-SDK-052
fn area_name(a: u8) -> &'static str {
    match a {
        AREA_BOOT1 => "boot partition 1",
        AREA_BOOT2 => "boot partition 2",
        AREA_RPMB => "RPMB",
        AREA_UNALIGNED => "an unaligned user-area write",
        _ => "an unknown area",
    }
}

/// The parent run's own changes outside the written partitions: the last block its write log
/// (`p`, whose SHA-256 must be `sha256`, the log checked as the parent's) wrote to each
/// user-area sector outside the partitions of `records`.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
pub fn parent_changes(
    p: &Path,
    sha256: &str,
    records: &[u32],
) -> Result<std::collections::BTreeMap<u64, Box<[u8; 512]>>, String> {
    let f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut r = BufReader::with_capacity(1 << 20, f);
    let mut h = Sha256::new();
    let mut head = [0u8; HEADER_LEN];
    if !read_entry(&mut r, &mut head)? {
        return Err(format!("{}: empty", p.display()));
    }
    h.update(head);
    let mut out = std::collections::BTreeMap::new();
    let mut e = vec![0u8; ENTRY_LEN];
    while read_entry(&mut r, &mut e)? {
        h.update(&e);
        let raw = le64(&e, 16)?;
        if area(raw) != AREA_USER || crate::untouched::in_written(records, raw) {
            continue;
        }
        let mut b = Box::new([0u8; 512]);
        b.copy_from_slice(e.get(24..ENTRY_LEN).ok_or("entry")?);
        out.insert(raw, b);
    }
    if hex(&h.finalize()) != sha256 {
        return Err(format!(
            "{}: changed since it was checked as the parent's write log",
            p.display()
        ));
    }
    Ok(out)
}

/// How densely a log-cut plan samples the data writes of each record and the end writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Density {
    /// The first, a middle and the last data write; the end writes in windows
    /// ([`end_indices`]). The gate's rule.
    Sample,
    /// Every data write and every end write.
    Every,
    /// The sample plus K further data writes per record and K further end writes, chosen
    /// from the package SHA-256.
    Random(usize),
}

impl Density {
    /// `sample`, `every` or `random:K`.
    // TRLC-LINKS: REQ-SDK-052
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "sample" => Ok(Self::Sample),
            "every" => Ok(Self::Every),
            _ => s
                .strip_prefix("random:")
                .and_then(|k| k.parse().ok())
                .map(Self::Random)
                .ok_or(format!("--density {s}: sample, every or random:K")),
        }
    }
}

/// One write a plan cuts at: `record` (index, or `end` for the end-of-update store),
/// `role`, and the write's seq.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point {
    pub record: String,
    pub role: String,
    pub at: u64,
    /// A later cut of the end phase goes to the same sector.
    pub again: bool,
}

/// The records a sweep's update writes: the package's data records, and records 0/1 with
/// `with_host`.
// TRLC-LINKS: REQ-SDK-052
pub fn scope(pkg: &Package, with_host: bool) -> Vec<u32> {
    let mut v: Vec<u32> = pkg
        .archive
        .records
        .iter()
        .map(|r| r.index)
        .filter(|i| with_host || *i > 1)
        .collect();
    v.sort_unstable();
    v
}

/// The sector is some partition's header sector.
// TRLC-LINKS: REQ-SDK-052
fn is_header(lba: u64) -> bool {
    MAP.iter().any(|p| p.header_lba == lba)
}

/// The user-area sector lies in a partition's data ([`crate::untouched::data_range`]) and is no partition's header
/// sector: record 12's extent (its capacity) reaches record 11's header sector (spec 09), so
/// by the extent alone record 11's header writes would count as record 12 data.
// TRLC-LINKS: REQ-SDK-052
fn in_data(p: &partition::Partition, lba: u64) -> bool {
    let (first, end) = crate::untouched::data_range(p);
    !is_header(lba) && (first..end).contains(&lba)
}

/// The user-area sector lies in a partition's header sector or data extent.
// TRLC-LINKS: REQ-SDK-052
fn in_partition(p: &partition::Partition, lba: u64) -> bool {
    lba == p.header_lba || in_data(p, lba)
}

/// Seqs of the header writes and the data writes of partition `p`.
// TRLC-LINKS: REQ-SDK-052
fn writes_of(log: &WriteLog, p: &partition::Partition) -> (Vec<u64>, Vec<u64>) {
    let (mut hdr, mut data) = (Vec::new(), Vec::new());
    for (seq, raw) in (1u64..).zip(log.lbas.iter()) {
        if area(*raw) != AREA_USER {
            continue;
        }
        if *raw == p.header_lba {
            hdr.push(seq);
        } else if in_data(p, *raw) {
            data.push(seq);
        }
    }
    (hdr, data)
}

/// Xorshift step (the same generator as [`gate::cut_plan`]'s choice).
// TRLC-LINKS: REQ-SDK-052
fn xorshift(x: &mut u64) -> u64 {
    *x ^= *x << 13;
    *x ^= *x >> 7;
    *x ^= *x << 17;
    *x
}

/// `k` of the indices `rest`, chosen by the xorshift generator seeded from the package
/// SHA-256 (`key`) and `salt` (the record index; [`END_SALT`] for the end writes).
// TRLC-LINKS: REQ-SDK-052
fn seeded_picks((key, salt): (&str, u64), mut rest: Vec<usize>, k: usize) -> Vec<usize> {
    let mut x = u64::from_str_radix(key.get(..16).unwrap_or("1"), 16).unwrap_or(1) | 1;
    x ^= salt;
    let mut out = Vec::new();
    for _ in 0..k.min(rest.len()) {
        let pick = xorshift(&mut x).checked_rem(rest.len() as u64).unwrap_or(0) as usize;
        out.push(rest.swap_remove(pick));
    }
    out
}

/// The salt of the seeded choice among the end writes: no record has index 0.
const END_SALT: u64 = 0;

/// Width of each window of end writes a [`Density::Sample`] or [`Density::Random`] plan keeps
/// ([`end_indices`]). The end of an update can repeat one multi-write operation many times
/// (a store walked slot by slot, a few writes per slot, then a flag). A torn write matters
/// at each position inside such an operation (its header write first of all), so a window
/// of contiguous writes, wider than one operation, hits every position of it; scattered
/// points over the list would hit only some.
pub const END_WINDOW: usize = 16;

/// Indices into the ordered list of `n` end writes that `density` keeps: all of them for
/// [`Density::Every`], or when `n` is at most 5 [`END_WINDOW`]; else the first and the last
/// [`END_WINDOW`] writes and [`END_WINDOW`] writes centred at n/4, n/2 and 3n/4 (overlapping
/// windows merged), plus for [`Density::Random`] K seeded writes outside the windows.
// TRLC-LINKS: REQ-SDK-052
pub fn end_indices(n: usize, density: Density, key: &str) -> Vec<usize> {
    let w = END_WINDOW;
    if density == Density::Every || n <= w.saturating_mul(5) {
        return (0..n).collect();
    }
    let mut keep = vec![false; n];
    let mut mark = |from: usize| {
        for k in keep.iter_mut().skip(from).take(w) {
            *k = true;
        }
    };
    mark(0);
    for q in 1..4usize {
        mark((n.saturating_mul(q) / 4).saturating_sub(w / 2));
    }
    mark(n.saturating_sub(w));
    let mut v: Vec<usize> = (0..n).filter(|i| keep.get(*i) == Some(&true)).collect();
    if let Density::Random(k) = density {
        let rest = (0..n).filter(|i| keep.get(*i) != Some(&true)).collect();
        v.extend(seeded_picks((key, END_SALT), rest, k));
    }
    v
}

/// The data writes of record `r` that `density` adds to the first, the middle and the last one:
/// their places in `data`, and their seqs. `key` seeds the choice.
// TRLC-LINKS: REQ-SDK-052
fn more_data(data: &[u64], r: u32, (density, key): (Density, &str)) -> Vec<(usize, u64)> {
    let chosen: Vec<usize> = match density {
        Density::Sample => Vec::new(),
        Density::Every => (0..data.len()).collect(),
        Density::Random(k) => seeded_picks((key, u64::from(r)), (0..data.len()).collect(), k),
    };
    let seq = |i: usize| Some((i, *data.get(i)?));
    chosen.into_iter().filter_map(seq).collect()
}

/// The cut points of one record, by role; `pick`: the density and the key of its choice.
// TRLC-LINKS: REQ-SDK-052
fn record_points(
    log: &WriteLog,
    r: u32,
    pick: (Density, &str),
) -> Result<(Vec<Point>, u64), String> {
    let p = partition::for_record(r).ok_or(format!("record {r}: not in the partition map"))?;
    let (hdr, data) = writes_of(log, p);
    let (Some(h0), Some(hn)) = (hdr.first(), hdr.last()) else {
        return Err(format!(
            "record {r}: no write to its header sector {:#x} in the write log",
            p.header_lba
        ));
    };
    let (Some(d0), Some(dn)) = (data.first(), data.last()) else {
        return Err(format!("record {r}: no data write in the write log"));
    };
    if h0 >= d0 || hn <= dn {
        return Err(format!(
            "record {r}: header writes at seq {h0}..{hn} do not enclose the data writes at \
             {d0}..{dn} (header zeroed by cmd 6 first, written by cmd 9 last)"
        ));
    }
    let mid = data.get(data.len() / 2).copied().unwrap_or(*d0);
    let pt = |role: String, at: u64| Point {
        record: r.to_string(),
        role,
        at,
        again: false,
    };
    let mut v = vec![
        pt("hdr-zero".into(), *h0),
        pt("data-first".into(), *d0),
        pt("data-mid".into(), mid),
        pt("data-last".into(), *dn),
        pt("hdr-final".into(), *hn),
    ];
    let more = more_data(&data, r, pick);
    v.extend(more.into_iter().map(|(k, s)| pt(format!("data-{k}"), s)));
    Ok((v, *hn))
}

/// Refused if the log writes a partition the update does not write (`records`: those it does).
// TRLC-LINKS: REQ-SDK-052
fn no_stray_write(log: &WriteLog, records: &[u32]) -> Result<(), String> {
    for p in MAP.iter().filter(|p| !records.contains(&p.record)) {
        let writes = |raw: u64| area(raw) == AREA_USER && in_partition(p, raw);
        if let Some((seq, _)) = (1u64..).zip(&log.lbas).find(|(_, raw)| writes(**raw)) {
            return Err(format!(
                "the write log writes record {}'s partition (seq {seq}), which the update \
                 does not write",
                p.record
            ));
        }
    }
    Ok(())
}

/// The cut points among the end writes: those after seq `last` outside every record partition.
// TRLC-LINKS: REQ-SDK-052
fn end_points(log: &WriteLog, last: u64, (density, key): (Density, &str)) -> Vec<Point> {
    let outside = |raw: u64| !MAP.iter().any(|p| in_partition(p, raw));
    let end: Vec<u64> = (1u64..)
        .zip(&log.lbas)
        .filter(|(seq, raw)| *seq > last && area(**raw) == AREA_USER && outside(**raw))
        .map(|(seq, _)| seq)
        .collect();
    let point = |k: usize| {
        Some(Point {
            record: "end".into(),
            role: format!("w{k}"),
            at: *end.get(k)?,
            again: false,
        })
    };
    let kept = end_indices(end.len(), density, key);
    let mut points: Vec<Point> = kept.into_iter().filter_map(point).collect();
    let mut last = std::collections::BTreeMap::<Option<u64>, u64>::new();
    for p in &points {
        let at = last.entry(log.lba(p.at)).or_default();
        *at = p.at.max(*at);
    }
    for p in &mut points {
        p.again = last.get(&log.lba(p.at)) != Some(&p.at);
    }
    points
}

/// Every write a log-cut sweep cuts at: per record of `records` its header-zeroing write
/// (cmd 6), first, middle and last data write, and final header write (cmd 9), plus the
/// data writes `density` adds; then the writes after the last record's final header write
/// that lie outside every record partition (the cmd 10 end store), role `wK` with K the
/// write's index among all those end writes: every one for [`Density::Every`], else the
/// windows of [`end_indices`] (all of them when there are at most 5 [`END_WINDOW`]), plus k
/// seeded ones for `Random(k)` ([`Density::Random`]). Refused if a record has no such
/// writes, or the log writes a record partition `records` does not hold. `pick`: the density,
/// and the package SHA-256 that seeds its choice.
// TRLC-LINKS: REQ-SDK-052
pub fn points(
    log: &WriteLog,
    records: &[u32],
    pick: (Density, &str),
) -> Result<Vec<Point>, String> {
    log.check_areas()?;
    no_stray_write(log, records)?;
    let mut v = Vec::new();
    let mut last_finish = 0u64;
    for r in records {
        let (pts, fin) = record_points(log, *r, pick)?;
        v.extend(pts);
        last_finish = last_finish.max(fin);
    }
    v.extend(end_points(log, last_finish, pick));
    Ok(v)
}

/// The seed of a seeded tear at `at`, derived from the package SHA-256 (`key`).
// TRLC-LINKS: REQ-SDK-052
pub fn seed(key: &str, at: u64, tear: &str) -> u64 {
    let h = Sha256::digest(format!("{key}:{at}:{tear}").as_bytes());
    let b: [u8; 8] = h
        .get(..8)
        .and_then(|s| s.try_into().ok())
        .unwrap_or_default();
    u64::from_be_bytes(b)
}

/// The tear mode takes a seed (`garbage`, and `unreadable`, which emmc-cut makes as `garbage`; it prints
/// `seed=-` for the others).
// TRLC-LINKS: REQ-SDK-052
pub fn seeded(tear: &str) -> bool {
    matches!(tear, "garbage" | "unreadable")
}

/// A log-cut descriptor: `logcut:RECORD:ROLE:TEAR:at=N[:seed=S]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desc {
    pub record: String,
    pub role: String,
    pub tear: String,
    pub at: u64,
    pub seed: Option<u64>,
}

impl Desc {
    /// How emmc-cut makes the cut: its tear, and the value an erased sector reads (`--erased-byte`).
    // TRLC-LINKS: REQ-SDK-052
    pub fn made_as(&self) -> (&str, u8) {
        match Tear::parse(&self.tear) {
            Some(Tear::ErasedFf) => ("erased", ERASED_FF),
            Some(Tear::Unreadable) => ("garbage", ERASED),
            _ => (&self.tear, ERASED),
        }
    }

    /// The cut leaves its sector unreadable.
    // TRLC-LINKS: REQ-SDK-052
    pub fn unreadable(&self) -> bool {
        self.tear == Tear::Unreadable.text()
    }

    // TRLC-LINKS: REQ-SDK-052
    pub fn text(&self) -> String {
        let mut s = format!(
            "logcut:{}:{}:{}:at={}",
            self.record, self.role, self.tear, self.at
        );
        if let Some(x) = self.seed {
            s.push_str(&format!(":seed={x}"));
        }
        s
    }

    // TRLC-LINKS: REQ-SDK-052
    pub fn parse(s: &str) -> Option<Self> {
        let mut it = s.strip_prefix("logcut:")?.split(':');
        let record = it.next()?.to_string();
        let role = it.next()?.to_string();
        let tear = it.next()?.to_string();
        let at = it.next()?.strip_prefix("at=")?.parse().ok()?;
        let seed = match it.next() {
            Some(x) => Some(x.strip_prefix("seed=")?.parse().ok()?),
            None => None,
        };
        // a bare `partial` (older plans) parses, as `partial@256`, but no plan names it
        let ok =
            it.next().is_none() && Tear::parse(&tear).is_some() && seed.is_some() == seeded(&tear);
        ok.then_some(Self {
            record,
            role,
            tear,
            at,
            seed,
        })
    }
}

/// A planned tear left out because it gives the same cut image as an earlier item of the
/// same write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dropped {
    pub item: String,
    pub same_as: String,
}

impl Dropped {
    /// The plan comment that records it.
    // TRLC-LINKS: REQ-SDK-052
    pub fn comment(&self) -> String {
        format!(
            "# dropped {}: same cut image as {}",
            self.item, self.same_as
        )
    }
}

/// A log-cut plan: the items a sweep must cover, and the tears left out as duplicates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub items: Vec<String>,
    pub dropped: Vec<Dropped>,
}

/// The sector before and after each write of a plan, by seq: (old contents, logged data).
pub type Sectors = std::collections::BTreeMap<u64, ([u8; SECTOR], [u8; SECTOR])>;

/// What a log-cut plan derives from: the parent's write log, the file it was read from, and
/// the parent's input image (the log's base).
#[derive(Clone, Copy, Debug)]
pub struct Source<'a> {
    pub log: &'a WriteLog,
    pub log_path: &'a Path,
    pub base: &'a Path,
}

impl Source<'_> {
    /// The old and new contents of the sector each write of `seqs` writes: the base image with
    /// the earlier writes applied, and the logged data. The file must still be the log
    /// (same SHA-256); a log with erases is refused ([`WriteLog::check_areas`]).
    // TRLC-LINKS: REQ-SDK-052
    pub fn sectors(&self, seqs: &std::collections::BTreeSet<u64>) -> Result<Sectors, String> {
        let lp = self.log_path.display();
        let mut card = Card::open(self.base)?;
        let lbas: std::collections::BTreeSet<u64> =
            seqs.iter().filter_map(|s| self.log.lba(*s)).collect();
        let mut out = Sectors::new();
        let f = File::open(self.log_path).map_err(|e| format!("{lp}: {e}"))?;
        let mut r = BufReader::with_capacity(1 << 20, f);
        let mut h = Sha256::new();
        let mut head = [0u8; HEADER_LEN];
        if !read_entry(&mut r, &mut head)? {
            return Err(format!("{lp}: empty"));
        }
        h.update(head);
        let mut e = vec![0u8; ENTRY_LEN];
        while read_entry(&mut r, &mut e).map_err(|m| format!("{lp}: {m}"))? {
            h.update(&e);
            let (seq, raw) = (le64(&e, 0)?, le64(&e, 16)?);
            if area(raw) == AREA_ERASE {
                return Err(format!("{lp}: an erase entry (log cuts assume none)"));
            }
            if !lbas.contains(&raw) {
                continue;
            }
            let mut new = [0u8; SECTOR];
            new.copy_from_slice(e.get(24..24 + SECTOR).ok_or("entry")?);
            if seqs.contains(&seq) {
                out.insert(seq, (card.sector(seq, raw)?, new));
            }
            card.written.insert(raw, new);
        }
        if hex(&h.finalize()) != self.log.sha256 {
            return Err(format!("{lp}: changed since it was read"));
        }
        Ok(out)
    }
}

/// The unit's card while a write log is replayed: the base image, and what was written to it.
struct Card<'a> {
    path: &'a Path,
    base: File,
    written: std::collections::BTreeMap<u64, [u8; SECTOR]>,
}

impl<'a> Card<'a> {
    // TRLC-LINKS: REQ-SDK-052
    fn open(path: &'a Path) -> Result<Self, String> {
        let base = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            path,
            base,
            written: std::collections::BTreeMap::new(),
        })
    }

    /// What sector `lba` holds before the write `seq`.
    // TRLC-LINKS: REQ-SDK-052
    fn sector(&mut self, seq: u64, lba: u64) -> Result<[u8; SECTOR], String> {
        if let Some(d) = self.written.get(&lba) {
            return Ok(*d);
        }
        let mut d = [0u8; SECTOR];
        let pos = lba.checked_mul(SECTOR as u64).ok_or("lba")?;
        self.base
            .seek(SeekFrom::Start(pos))
            .and_then(|_| self.base.read_exact(&mut d))
            .map_err(|x| {
                let path = self.path.display();
                format!("{path}: sector {lba:#x} (write {seq}): {x}")
            })?;
        Ok(d)
    }
}

/// The log-cut items of a plan: every point with every tear of `tears` (seeded ones with
/// [`seed`] from `key`), one item per (seq, tear) (the first role names it when roles share a
/// write). A tear whose sector (from `sectors`) equals that of an earlier tear of the same write
/// gives the same cut image: it is left out and recorded in [`Plan::dropped`].
// TRLC-LINKS: REQ-SDK-052
pub fn logcut_items(
    points: &[Point],
    (key, tears): (&str, &TearSet),
    sectors: &Sectors,
) -> Result<Plan, String> {
    let mut items = Items {
        key,
        sectors,
        seen: std::collections::BTreeSet::new(),
        kept: std::collections::BTreeMap::new(),
        plan: Plan::default(),
    };
    for p in points {
        for t in tears.at(p)? {
            items.add(p, t);
        }
    }
    Ok(items.plan)
}

/// A plan's items while [`logcut_items`] collects them.
struct Items<'a> {
    key: &'a str,
    sectors: &'a Sectors,
    /// The cuts planned or dropped: write and tear.
    seen: std::collections::BTreeSet<(u64, String)>,
    /// The torn sectors of each write, with the item that gives each.
    kept: std::collections::BTreeMap<u64, Vec<([u8; SECTOR], String)>>,
    plan: Plan,
}

impl Items<'_> {
    /// The cut at `p` with tear `t`, unless it is there already.
    // TRLC-LINKS: REQ-SDK-052
    fn add(&mut self, p: &Point, t: Tear) {
        let name = t.text();
        if !self.seen.insert((p.at, name.clone())) {
            return;
        }
        let seed = seeded(&name).then(|| seed(self.key, p.at, &name));
        let d = Desc {
            record: p.record.clone(),
            role: p.role.clone(),
            tear: name,
            at: p.at,
            seed,
        };
        let item = d.text();
        let sectors = self.sectors.get(&p.at);
        let torn = sectors.map(|(old, new)| t.sector(old, new, seed.unwrap_or(0)));
        match torn.and_then(|s| self.same_as(p.at, &s, &item)) {
            Some(same_as) => self.plan.dropped.push(Dropped { item, same_as }),
            None => self.plan.items.push(item),
        }
    }

    /// The earlier item of the write `at` that leaves the same sector `s`; if there is none,
    /// `item` is the first that does.
    // TRLC-LINKS: REQ-SDK-052
    fn same_as(&mut self, at: u64, s: &[u8; SECTOR], item: &str) -> Option<String> {
        let kept = self.kept.entry(at).or_default();
        let first = kept.iter().find(|(x, _)| x == s).map(|(_, i)| i.clone());
        if first.is_none() {
            kept.push((*s, item.to_string()));
        }
        first
    }
}

/// The update a sweep cuts: its package, and whether it writes records 0/1.
#[derive(Clone, Copy, Debug)]
pub struct Update<'a> {
    pub pkg: &'a Package,
    pub with_host: bool,
}

/// The whole plan of a log-cut sweep of `update`: the protocol stage points of the full plan
/// (`before-cmd:N` and `abort:R:0`, cut by the client with no write in flight), then the
/// log cuts ([`points`], [`logcut_items`]) with every tear of `tears`, less those that give
/// the same image as another tear of their write.
// TRLC-LINKS: REQ-SDK-052
pub fn plan(
    update: Update<'_>,
    src: &Source<'_>,
    (density, tears): (Density, &TearSet),
) -> Result<Plan, String> {
    let Update { pkg, with_host } = update;
    let key = pkg.sha256_hex();
    let pts = points(src.log, &scope(pkg, with_host), (density, &key))?;
    let seqs = pts.iter().map(|p| p.at).collect();
    let sectors = src.sectors(&seqs)?;
    let mut v: Vec<String> = gate::cut_plan(pkg, with_host)
        .into_iter()
        .filter(|d| !d.starts_with("inside:"))
        .collect();
    let mut cuts = logcut_items(&pts, (&key, tears), &sectors)?;
    v.append(&mut cuts.items);
    Ok(Plan {
        items: v,
        dropped: cuts.dropped,
    })
}

/// The gate's plan of a log-cut sweep: [`plan`] at [`Density::Sample`] with
/// [`DEFAULT_TEARS`].
// TRLC-LINKS: REQ-SDK-052
pub fn gate_plan(update: Update<'_>, src: &Source<'_>) -> Result<Plan, String> {
    plan(update, src, (Density::Sample, &TearSet::vendor()?))
}

/// [`gate_plan`] of a sweep in which an image of ours wrote or is installed: with [`TearSet::Rescue`].
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-525, REQ-SDK-551
pub fn rescue_plan(update: Update<'_>, src: &Source<'_>) -> Result<Plan, String> {
    plan(update, src, (Density::Sample, &TearSet::Rescue))
}

/// [`rescue_plan`] of a way back that the maker's firmware wrote, which other sweeps cover for its data
/// records: records 0 and 1, the first data record, the end phase and the protocol stages.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-553
pub fn maker_way_back_plan(update: Update<'_>, src: &Source<'_>) -> Result<Plan, String> {
    let mut p = rescue_plan(update, src)?;
    let data = scope(update.pkg, false).first().copied();
    let cut = |item: &str| {
        let record = match Desc::parse(item) {
            Some(d) => d.record,
            None => match item.split(':').collect::<Vec<_>>()[..] {
                ["abort", r, _] => r.to_string(),
                _ => return true,
            },
        };
        record == "end" || record.parse().is_ok_and(|r: u32| r <= 1 || data == Some(r))
    };
    p.items.retain(|i| cut(i));
    p.dropped.retain(|d| cut(&d.item));
    Ok(p)
}

/// What a client update log shows ([`crate::client::update`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateFacts {
    /// `package: sha256=`.
    pub package: Option<String>,
    /// `update: complete records=…`: the records written, in order.
    pub complete: Option<Vec<u32>>,
    /// `sequence: spec3` (the gate's [`gate::SEQUENCE`]).
    pub sequence_ok: bool,
    pub reduced_inspect: bool,
    /// Absorbed link anomalies from the last `pipe:` line ([`pipe_anomalies`]).
    pub anomalies: Option<u64>,
    /// The client build it names ([`crate::identity::from_log`]).
    pub client: Option<String>,
    /// Cmd 10 was sent (`> cmd 10 End …`).
    pub end_sent: bool,
    /// The session ended with a close both sides acknowledged (`close: closed by both sides`).
    pub closed: bool,
}

/// Why an update log with cmd 10 is no evidence for a recovery.
pub const END_IN_UPDATE_MODE: &str =
    "a recovery in update mode sent cmd 10: there the unit's stores are not set up, and cmd 10 \
     may overwrite the start of the card. Run it with --no-reset, then restart the simulator";

/// Repeats plus trailing-byte transfers from an update log's last `pipe: repeats=R trailing=T`
/// summary.
// TRLC-LINKS: REQ-SDK-052
pub fn pipe_anomalies(t: &str) -> Option<u64> {
    let x = t
        .lines()
        .filter_map(|l| l.trim().strip_prefix("pipe: repeats="))
        .next_back()?;
    let (r, rest) = x.split_once(" trailing=")?;
    let t = rest.split_whitespace().next()?;
    r.parse::<u64>().ok()?.checked_add(t.parse::<u64>().ok()?)
}

// TRLC-LINKS: REQ-SDK-052
pub fn update_facts(t: &str) -> UpdateFacts {
    let last = |p: &str| {
        t.lines()
            .filter_map(|l| l.trim().strip_prefix(p))
            .next_back()
    };
    let complete = last("update: complete records=").map(|x| {
        x.split_whitespace()
            .next()
            .unwrap_or("")
            .split(',')
            .filter_map(|i| i.parse().ok())
            .collect()
    });
    UpdateFacts {
        package: last("package: sha256=").map(|s| s.trim().to_string()),
        complete,
        sequence_ok: last("sequence: ") == Some(gate::SEQUENCE),
        reduced_inspect: t.contains("inspect: reduced"),
        anomalies: pipe_anomalies(t),
        client: crate::identity::from_log(t),
        end_sent: t.lines().any(|l| l.trim().starts_with("> cmd 10 ")),
        closed: last("close: ") == Some("closed by both sides"),
    }
}

/// The firmware reached one of its update modes ([`RECOVERY_ENTRIES`]) in this simulator log.
// TRLC-LINKS: REQ-SDK-052
pub fn entered(log: &str) -> bool {
    verdict(log).is_some_and(|v| in_update_mode(&v))
}

// TRLC-LINKS: REQ-SDK-052
fn in_update_mode(v: &Verdict) -> bool {
    v.milestones
        .iter()
        .any(|m| RECOVERY_ENTRIES.contains(&m.as_str()))
}

/// The run ended at the firmware's own reset, not by a signal or a time limit: the run may
/// otherwise have been cut while the unit was still writing, and its write log is then short.
// TRLC-LINKS: REQ-SDK-052
pub fn ended_at_reset(log: &str) -> Result<(), String> {
    let has = |p: &str| log.lines().any(|l| l.trim().starts_with(p));
    if has("stopping on signal") {
        return Err("was stopped by a signal, not by the firmware's own reset".into());
    }
    if !has("host m4 stopped: ResetRequested ") {
        return Err(
            "does not end at the firmware's own reset (`host m4 stopped: ResetRequested`)".into(),
        );
    }
    Ok(())
}

impl UpdateFacts {
    /// A complete update of the package `sha256` writing exactly `records` (any order).
    // TRLC-LINKS: REQ-SDK-052
    pub fn complete_of(&self, sha256: &str, records: &[u32]) -> bool {
        let mut got = self.complete.clone().unwrap_or_default();
        got.sort_unstable();
        self.package.as_deref() == Some(sha256) && self.complete.is_some() && got == records
    }
}

/// The value of the last `PREFIX ... sha256=<hex>` line of a simulator log.
// TRLC-LINKS: REQ-SDK-052
fn sha_line<'a>(log: &'a str, prefix: &str) -> Option<&'a str> {
    log.lines()
        .filter_map(|l| l.trim().strip_prefix(prefix))
        .next_back()
        .and_then(|l| l.rsplit_once(" sha256="))
        .map(|(_, h)| h.trim())
}

/// `(writes, sha256)` of the `emmc-write-log: FILE writes=N sha256=H` line.
// TRLC-LINKS: REQ-SDK-052
pub fn write_log_line(log: &str) -> Option<(u64, String)> {
    let l = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("emmc-write-log: "))
        .next_back()?;
    let (rest, sha) = l.rsplit_once(" sha256=")?;
    let (_, n) = rest.rsplit_once(" writes=")?;
    Some((n.trim().parse().ok()?, sha.trim().to_string()))
}

/// SHA-256 of the image a run loaded (`emmc-image: IMG sha256=H`).
// TRLC-LINKS: REQ-SDK-052
pub fn emmc_image(log: &str) -> Option<&str> {
    sha_line(log, "emmc-image: ")
}

/// The image file a run loaded (`emmc-image: IMG sha256=H`; for a delta, the delta file).
// TRLC-LINKS: REQ-SDK-052
fn emmc_image_file(log: &str) -> Option<&str> {
    log.lines()
        .filter_map(|l| l.trim().strip_prefix("emmc-image: "))
        .next_back()
        .and_then(|l| l.rsplit_once(" sha256="))
        .map(|(f, _)| f)
}

/// SHA-256 of the image a run saved (`emmc-out: FILE sha256=H`).
// TRLC-LINKS: REQ-SDK-052
pub fn emmc_out(log: &str) -> Option<&str> {
    sha_line(log, "emmc-out: ")
}

/// The simulator's verdict on a run: `verdict: WORD reason="..." at=S milestones=a,b|-`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub word: String,
    pub milestones: Vec<String>,
}

/// The last verdict line of a simulator log.
// TRLC-LINKS: REQ-SDK-052
pub fn verdict(log: &str) -> Option<Verdict> {
    let l = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("verdict: "))
        .next_back()?;
    let word = l.split_whitespace().next()?.to_string();
    let (_, m) = l.rsplit_once(" milestones=")?;
    let milestones = m
        .trim()
        .split(',')
        .filter(|x| !x.is_empty() && *x != "-")
        .map(String::from)
        .collect();
    Some(Verdict { word, milestones })
}

/// The value of `key` in a simulator log's `run-config:` line (how the run was driven:
/// `dsp= inputs= script= window= usbip= switches= verdict=`).
// TRLC-LINKS: REQ-SDK-052
pub fn config_value(log: &str, key: &str) -> Option<String> {
    let l = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("run-config: "))
        .next_back()?;
    l.split_whitespace()
        .filter_map(|w| w.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.to_string())
}

/// FS6 and FS12 were held at power-on (`run-config: switches=`).
// TRLC-LINKS: REQ-SDK-052
pub fn held_recovery_keys(log: &str) -> bool {
    let sw = config_value(log, "switches").unwrap_or_default();
    let held: Vec<&str> = sw.split(',').collect();
    held.contains(&"FS6") && held.contains(&"FS12")
}

/// Whether a simulator log ran without the DSPs (`run-config: dsp=off`), refused unless it is a
/// recovery into update mode by FS6+FS12 (the path shown equivalent without DSPs): the
/// switches held include FS6 and FS12, no `update-mode-bootfail` or `normal-boot` milestone,
/// and, for a `recovery` log (not a cut run), the verdict `recovered`. A log without a
/// `run-config:` line counts as run with DSPs (the simulator's default).
// TRLC-LINKS: REQ-SDK-052
pub fn check_dsp(log: &str, recovery: bool) -> Result<bool, String> {
    if config_value(log, "dsp").as_deref() != Some("off") {
        return Ok(false);
    }
    let sw = config_value(log, "switches").unwrap_or_default();
    if !held_recovery_keys(log) {
        return Err(format!(
            "ran without the DSPs (dsp=off) but not into update mode by FS6+FS12 \
             (switches={sw})"
        ));
    }
    let v = verdict(log);
    let bad = ["update-mode-bootfail", NORMAL_BOOT];
    if let Some(m) = v
        .iter()
        .flat_map(|v| v.milestones.iter())
        .find(|m| bad.contains(&m.as_str()))
    {
        return Err(format!(
            "ran without the DSPs (dsp=off) and reached milestone {m}: only the FS6+FS12 \
             update-mode path is shown equivalent without DSPs"
        ));
    }
    if recovery && v.as_ref().map(|v| v.word.as_str()) != Some("recovered") {
        return Err(format!(
            "ran without the DSPs (dsp=off) and its verdict is {:?}, not recovered",
            v.map(|v| v.word)
        ));
    }
    Ok(true)
}

/// SHA-256 of an empty file: the only `--inputs` file a boot log or the parent may name
/// (`run-config: switches=` lists only switches held at time 0, so any other inputs file could
/// press one later).
pub const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// No inputs, or an empty inputs file ([`EMPTY_SHA256`]).
// TRLC-LINKS: REQ-SDK-052
fn no_inputs(log: &str) -> Result<(), String> {
    match config_value(log, "inputs").as_deref() {
        Some("-" | EMPTY_SHA256) => Ok(()),
        v => Err(format!(
            "run-config inputs={} (needs - or an empty file: nothing may press a switch)",
            v.unwrap_or("missing")
        )),
    }
}

/// What a shared boot log's `run-config:` must say: the DSPs run, no script or window, no
/// switch held at power-on; inputs as [`no_inputs`].
pub const BOOT_CONFIG: [(&str, &str); 4] = [
    ("dsp", "on"),
    ("script", "-"),
    ("window", "off"),
    ("switches", "-"),
];

/// A shared boot log (`boot-log=`): a plain start from power-on of the image `image_sha`
/// ([`BOOT_CONFIG`], no snapshot). Returns its verdict (the caller requires `recovered`
/// with `normal-boot`); `Err` if it is not such a boot of that image, or its card had another read fault
/// than `fault` ([`read_error`]).
// TRLC-LINKS: REQ-SDK-052
pub fn check_boot_log(log: &str, image_sha: &str, fault: Option<&str>) -> Result<Verdict, String> {
    no_inputs(log).map_err(|e| format!("boot log {e}"))?;
    check_start(log, (image_sha, fault), false)
}

/// The run went on from a snapshot, not from power-on.
// TRLC-LINKS: REQ-SDK-052
fn from_snapshot(log: &str) -> bool {
    log.lines()
        .any(|l| l.trim().starts_with("loaded snapshot "))
}

/// One rule of [`BOOT_CONFIG`]; `keys`: FS6 and FS12 held instead of no switch.
// TRLC-LINKS: REQ-SDK-052
fn check_boot_config(log: &str, (k, want): (&str, &str), keys: bool) -> Result<(), String> {
    if keys && k == "switches" {
        return if held_recovery_keys(log) {
            Ok(())
        } else {
            Err("boot log does not hold FS6 and FS12 at power-on".into())
        };
    }
    let v = config_value(log, k);
    if v.as_deref() == Some(want) {
        return Ok(());
    }
    Err(format!(
        "boot log run-config {k}={} (a plain boot needs {k}={want})",
        v.as_deref().unwrap_or("missing")
    ))
}

/// The start of [`check_boot_log`] without its inputs rule; `keys`: with FS6 and FS12 held
/// instead of no switch.
// TRLC-LINKS: REQ-SDK-052
fn check_start(
    log: &str,
    (image_sha, fault): (&str, Option<&str>),
    keys: bool,
) -> Result<Verdict, String> {
    let got = emmc_image(log).ok_or("no emmc-image line")?;
    if got != image_sha {
        return Err(format!(
            "boot log started from image {got}, not the final image {image_sha}"
        ));
    }
    if from_snapshot(log) {
        return Err("boot log started from a snapshot, not from power-on".into());
    }
    for rule in BOOT_CONFIG {
        check_boot_config(log, rule, keys)?;
    }
    reads_as(log, fault).map_err(|e| format!("boot log {e}"))?;
    verdict(log).ok_or_else(|| "boot log has no verdict line".into())
}

/// A boot that counts: verdict `recovered`, the normal start, and a reply to a client after it
/// ([`SERVICE_REPLY`] later in the milestones than [`NORMAL_BOOT`]).
// TRLC-LINKS: REQ-SDK-052
pub fn served(v: &Verdict) -> bool {
    let at = |m: &str| v.milestones.iter().position(|x| x == m);
    v.word == "recovered"
        && matches!((at(NORMAL_BOOT), at(SERVICE_REPLY)), (Some(n), Some(s)) if s > n)
}

/// `sim-log: bytes=N sha256=H` of the simulator log `p` as it is now (a running simulator
/// only appends to it): what a client session on a booted unit logs at its end, so that
/// [`inspect_bound`] can tie the session to that boot.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-505
pub fn sim_log_prefix(p: &Path) -> Result<String, String> {
    let b = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(format!(
        "sim-log: bytes={} sha256={}",
        b.len(),
        hex(&Sha256::digest(&b))
    ))
}

/// A client session on a booted image (`hxupdate inspect --sim-log BOOT --log FILE`, the log
/// `inspect`) checked against that boot's simulator log `boot`. The session log must name a
/// prefix of `boot` (`sim-log: bytes=N sha256=H`, the boot log as it was when the session
/// ended), else it belongs to another run: refused (`Err`). `Ok(true)` when the session
/// succeeded (`inspect: result=ok`, hello and info answered as the protocol says) and, when it
/// ended, the boot log already showed the normal start and the unit's reply to a client
/// ([`SERVICE_REPLY`]: the run served this session); `Ok(false)` otherwise.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-505
pub fn inspect_bound(inspect: &str, boot: &str) -> Result<bool, String> {
    let last = |p: &str| {
        inspect
            .lines()
            .filter_map(|l| l.trim().strip_prefix(p))
            .next_back()
    };
    let b = last("sim-log: ").ok_or("the session log names no boot log (`sim-log:` line)")?;
    let kv = |k: &str| {
        b.split_whitespace()
            .find_map(|w| w.strip_prefix(k))
            .ok_or(format!("`sim-log:` line without {k}"))
    };
    let n: usize = kv("bytes=")?.parse().map_err(|_| "`sim-log:` bad bytes=")?;
    let want = kv("sha256=")?;
    let prefix = boot
        .as_bytes()
        .get(..n)
        .ok_or("the session log names a longer boot log: another run's")?;
    if hex(&Sha256::digest(prefix)) != want {
        return Err("the session ran against another boot log (prefix hash differs)".into());
    }
    let pre = String::from_utf8_lossy(prefix);
    let reached = |m: &str| {
        pre.lines()
            .any(|l| l.trim().ends_with(&format!(" milestone {m}")))
    };
    let ok = last("inspect: ").is_some_and(|r| r.split_whitespace().next() == Some("result=ok"));
    Ok(reached(NORMAL_BOOT) && reached(SERVICE_REPLY) && ok)
}

/// The `emmc-cut ...` provenance line, as `key=value` pairs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provenance {
    pub base: String,
    pub log: String,
    pub at: u64,
    pub lba: u64,
    pub tear: String,
    pub seed: Option<u64>,
    pub erases: u64,
    pub other_area: u64,
    pub out: String,
}

/// Parse the `emmc-cut base=… log=… at=N lba=0x… tear=M seed=S|- changed-sectors=C
/// delta-sha256=H erases=E other-area=O out=H` line of `text` (the tool's output).
// TRLC-LINKS: REQ-SDK-052
pub fn provenance(text: &str) -> Result<Provenance, String> {
    let l = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("emmc-cut "))
        .next_back()
        .ok_or("no `emmc-cut ...` provenance line")?;
    let kv: Vec<(&str, &str)> = l
        .split_whitespace()
        .filter_map(|w| w.split_once('='))
        .collect();
    let get = |k: &str| {
        kv.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| *v)
            .ok_or(format!("provenance: no {k}="))
    };
    let num = |k: &str| -> Result<u64, String> {
        get(k)?.parse().map_err(|_| format!("provenance: bad {k}="))
    };
    let lba = get("lba")?;
    let lba = u64::from_str_radix(lba.trim_start_matches("0x"), 16)
        .map_err(|_| format!("provenance: bad lba={lba}"))?;
    // present even when not checked further: a line without them is not the contract's
    get("changed-sectors")?;
    get("delta-sha256")?;
    Ok(Provenance {
        base: get("base")?.into(),
        log: get("log")?.into(),
        at: num("at")?,
        lba,
        tear: get("tear")?.into(),
        seed: match get("seed")? {
            "-" => None,
            s => Some(s.parse().map_err(|_| "provenance: bad seed=")?),
        },
        erases: num("erases")?,
        other_area: num("other-area")?,
        out: get("out")?.into(),
    })
}

/// The parent run of a log-cut sweep: one complete update of the package with its writes
/// logged, checked once.
#[derive(Debug)]
struct Parent {
    paths: [PathBuf; 4],
    sim_log: String,
    log: WriteLog,
    facts: UpdateFacts,
    /// Its own changes outside the written partitions ([`parent_changes`]).
    changes: Blocks,
    /// The last write to a partition: the writes after it are the end phase.
    last_record: u64,
}

/// Sectors with their exact content.
type Blocks = std::collections::BTreeMap<u64, Box<[u8; 512]>>;

/// Checks the `kind=logcut` lines of an `attest-sweep` results file against one parent run.
#[derive(Debug)]
pub struct Verifier<'a> {
    pkg: &'a Package,
    sha256: String,
    records: Vec<u32>,
    with_host: bool,
    parent: Option<Parent>,
    /// Checked final images by (base, image) path and cut (empty unless the cut left content of
    /// its own in the end phase's sectors, [`Verifier::cut_content`]) (hash, partitions changed, records all held).
    finals: std::collections::HashMap<(PathBuf, PathBuf, String), (String, usize, bool)>,
    /// Base images of stage lines by path, with their SHA-256 (all must be the parent's).
    bases: std::collections::HashMap<PathBuf, String>,
    /// Checked recovery sub-packages by path (SHA-256, records written).
    subs: std::collections::HashMap<PathBuf, (String, Vec<u32>)>,
    /// The verdict rules (SHA-256 of the `--verdict` file) every recovery and boot log used.
    rules: Option<String>,
    /// The simulator's options for the unit ([`gate::sim_options`]) in every run, the parent's included.
    options: Option<String>,
    /// Each checked cut and the verdict rules that decided it.
    pub cut_rules: Vec<(String, String)>,
    /// Sector ranges a final image may change besides the records and the parent's own changes
    /// ([`Verifier::allow`]), and the SHA-256 of the file they came from.
    allowed: Vec<(u64, u64)>,
    allowed_sha: Option<String>,
    /// The host images of ours whose service did the update or may do a recovery
    /// ([`Verifier::served_by`]).
    services: Vec<gate::HostImage>,
    /// The maker's firmware did the update, started by the first of `services`
    /// ([`Verifier::written_by_maker`]).
    by_maker: bool,
    /// What the recoveries write and leave, if not the update's package ([`Verifier::undone_with`]).
    goal: Option<&'a Package>,
    /// The unit has to refuse the maker's record 1 after each recovery ([`Verifier::updates_itself`]).
    must_refuse: bool,
    /// The kinds of damage of record 1 with which a recovery went through the failed start of the maker's
    /// firmware ([`Way::Late`]).
    late: std::collections::BTreeSet<Damage>,
    /// The sector of the unit's own mark: [`crate::untouched::FLAG_HEADER`], which lies too far
    /// out for the small cards of the unit tests; nothing else sets it.
    flag_header: u64,
    /// Whole-card compare of each final image with the parent's input image, by its SHA-256.
    pub cards: std::collections::BTreeMap<String, crate::untouched::CardDiff>,
    /// The same compare for the image the first boot of each final image left (by the final
    /// image's SHA-256): what that boot changed is shown, not judged.
    pub first_boot_cards: std::collections::BTreeMap<String, crate::untouched::CardDiff>,
    /// Checked images that starts of the unit left, by the start's simulator log, the image it
    /// started from, the one it left and its write log, and whether it is a final image's first
    /// start ([`Verifier::start`]).
    starts: std::collections::HashMap<([PathBuf; 4], bool), (String, bool)>,
    /// Pairs of images found equal over the whole card ([`Verifier::shared`]).
    equal: std::collections::BTreeSet<[PathBuf; 2]>,
    /// What each normal start wrote, by the SHA-256 of the image it started from: for the owner.
    pub boot_writes: std::collections::BTreeMap<String, String>,
    /// The client build of the parent's update log: every other update log must name it.
    client: Option<String>,
    /// The cuts checked, by write and cut image ([`Verifier::other_image`]).
    cuts: std::collections::BTreeMap<(u64, String), Vec<Desc>>,
    /// The distinct cut images (`out=`) whose recoveries were checked; lines with the same
    /// image may share one recovery.
    pub images: std::collections::BTreeSet<String>,
}

/// The keys of a log-cut results line that name one file each. `boot-shared-from` and
/// `boot2-shared-from`: the image a shared start really ran from ([`Verifier::shared`]).
const PATH_KEYS: [&str; 26] = [
    "parent-log",
    "parent-update-log",
    "write-log",
    "base-image",
    "cut",
    "cut-log",
    "cut-update-log",
    "final-image",
    "recovery-pkg",
    "boot-log",
    "boot-inspect",
    "boot-image",
    "boot-write-log",
    "boot-shared-from",
    "boot2-log",
    "boot2-inspect",
    "boot2-image",
    "boot2-write-log",
    "boot2-shared-from",
    "ignored-log",
    "ignored-inspect",
    "ignored-image",
    "ignored-write-log",
    "refused-log",
    "refused-update-log",
    "refused-pkg",
];

/// Optional repeats of what the descriptor and the logs say; they must agree.
const WORD_KEYS: [&str; 5] = ["at", "tear", "seed", "verdict", "untouched"];

/// The `key=value` words of one log-cut results line.
#[derive(Default)]
struct Fields {
    /// The files by key ([`PATH_KEYS`]).
    paths: std::collections::BTreeMap<String, PathBuf>,
    /// The other words by key ([`WORD_KEYS`]).
    words: std::collections::BTreeMap<String, String>,
    sim_logs: Vec<PathBuf>,
    update_logs: Vec<PathBuf>,
    recovered: Option<bool>,
    /// The single-valued keys read so far.
    keys: Vec<String>,
}

impl Fields {
    /// The words of a results line after its descriptor.
    // TRLC-LINKS: REQ-SDK-052
    fn parse<'l>(words: impl Iterator<Item = &'l str>) -> Result<Self, String> {
        let mut f = Self::default();
        for kv in words {
            let (k, v) = kv.split_once('=').ok_or(format!("{kv}: not key=value"))?;
            f.take(k, v)?;
        }
        Ok(f)
    }

    // TRLC-LINKS: REQ-SDK-052
    fn take(&mut self, k: &str, v: &str) -> Result<(), String> {
        match k {
            "sim-log" => self.sim_logs.push(v.into()),
            "update-log" => self.update_logs.push(v.into()),
            _ => return self.take_once(k, v),
        }
        Ok(())
    }

    /// A key a line has at most once: given twice it would let the line say two things.
    // TRLC-LINKS: REQ-SDK-052
    fn take_once(&mut self, k: &str, v: &str) -> Result<(), String> {
        if self.keys.iter().any(|x| x == k) {
            return Err(format!("{k}= given twice"));
        }
        self.keys.push(k.to_string());
        if PATH_KEYS.contains(&k) {
            self.paths.insert(k.into(), v.into());
        } else if WORD_KEYS.contains(&k) {
            self.words.insert(k.into(), v.into());
        } else if k == "recovered" {
            self.recovered = Some(v == "true");
        } else if k != "kind" || ![PLAN_LOGCUT, STAGE].contains(&v) {
            return Err(format!("unknown key {k} (or kind={v})"));
        }
        Ok(())
    }

    /// The file named by `key`, if the line has it.
    // TRLC-LINKS: REQ-SDK-052
    fn path(&self, key: &str) -> Option<&PathBuf> {
        self.paths.get(key)
    }

    /// The file named by `key`, which the line must have.
    // TRLC-LINKS: REQ-SDK-052
    fn need(&self, key: &str) -> Result<PathBuf, String> {
        self.path(key).cloned().ok_or(format!("no {key}="))
    }

    /// The log of a start that ignored the keys; without it the line names nothing else of one.
    // TRLC-LINKS: REQ-SDK-052
    fn ignored_log(&self) -> Result<Option<&PathBuf>, String> {
        let log = self.path("ignored-log");
        let others = ["ignored-inspect", "ignored-image", "ignored-write-log"];
        if log.is_none() && others.iter().any(|k| self.path(k).is_some()) {
            return Err("ignored-inspect=/-image=/-write-log= without ignored-log=".into());
        }
        Ok(log)
    }

    /// What the line claims (`recovered=`).
    // TRLC-LINKS: REQ-SDK-052
    fn claimed(&self) -> Result<bool, String> {
        self.recovered.ok_or("no recovered=".into())
    }

    /// The words that repeat the descriptor `d` agree with it.
    // TRLC-LINKS: REQ-SDK-052
    fn agree_with(&self, d: &Desc) -> Result<(), String> {
        let repeats = [
            ("at", d.at.to_string()),
            ("tear", d.tear.clone()),
            ("seed", d.seed.map_or("-".into(), |s| s.to_string())),
        ];
        let differs = |k: &str, want: &String| self.words.get(k).is_some_and(|got| got != want);
        if repeats.iter().any(|(k, want)| differs(k, want)) {
            return Err(format!("at=/tear=/seed= disagree with {}", d.text()));
        }
        Ok(())
    }

    /// `untouched=` agrees with the count of sectors the images say changed.
    // TRLC-LINKS: REQ-SDK-052
    fn check_untouched(&self, changed: usize) -> Result<(), String> {
        let want = match changed {
            0 => "OK".to_string(),
            n => n.to_string(),
        };
        match self.words.get("untouched") {
            Some(u) if *u != want => Err(format!("untouched={u}, the images say {want}")),
            _ => Ok(()),
        }
    }

    /// `verdict=` agrees with the last recovery log's.
    // TRLC-LINKS: REQ-SDK-052
    fn check_verdict(&self, last: Option<&String>) -> Result<(), String> {
        match self.words.get("verdict") {
            Some(v) if Some(v) != last => {
                Err(format!("verdict={v}, the last recovery log says {last:?}"))
            }
            _ => Ok(()),
        }
    }
}

// TRLC-LINKS: REQ-SDK-052
fn read(p: &Path) -> Result<String, String> {
    std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
}

/// Whether results line `ln` is a stage line; otherwise it is a log-cut line. Refused without a
/// `kind=` or with another one.
// TRLC-LINKS: REQ-SDK-052
fn is_stage(ln: usize, line: &str) -> Result<bool, String> {
    let kind = line
        .split_whitespace()
        .find_map(|w| w.strip_prefix("kind="));
    match kind {
        Some(PLAN_LOGCUT) => Ok(false),
        Some(STAGE) => Ok(true),
        Some(k) => Err(format!(
            "results line {ln}: kind={k} (a log-cut sweep takes kind=logcut and kind=stage lines)"
        )),
        None => Err(format!(
            "results line {ln}: no kind= (a log-cut sweep takes only kind=logcut and kind=stage \
             lines; classic lines are not checked against the parent)"
        )),
    }
}

/// The start of the parent run and of a stage item's cut run: the DSPs run, no switch is held.
// TRLC-LINKS: REQ-SDK-052
fn plain_start(log: &str) -> Result<(), String> {
    let is = |k: &str, want: &str| config_value(log, k).as_deref() == Some(want);
    if !(is("dsp", "on") && is("switches", "-")) {
        return Err("its `run-config:` line does not say dsp=on and switches=-".into());
    }
    reads_as(log, None)
}

/// The run had the read fault `want` ([`read_error`]), or none. A run with one that no line of the
/// results explains is no plain run.
// TRLC-LINKS: REQ-SDK-052
fn reads_as(log: &str, want: Option<&str>) -> Result<(), String> {
    let got = config_value(log, "emmc-read-error");
    if got.as_deref() == want {
        return Ok(());
    }
    Err(format!(
        "run-config emmc-read-error={}, the cut needs {}",
        got.as_deref().unwrap_or("-"),
        want.unwrap_or("none")
    ))
}

/// The read fault that the run `log` left on a card that had `fault`: writing the sector heals it.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
pub fn fault_left<'f>(log: &str, fault: Option<&'f str>) -> Result<Option<&'f str>, String> {
    match fault {
        Some(f) => Ok((unreadable_at_end(log)? > 0).then_some(f)),
        None => Ok(None),
    }
}

/// The sectors that a run with a read fault left unreadable
/// (`emmc-read-errors: ... unreadable-at-end=N`).
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
fn unreadable_at_end(log: &str) -> Result<u64, String> {
    let line = |l: &str| Some(l.trim().strip_prefix("emmc-read-errors: ")?.to_string());
    let l = log.lines().filter_map(line).next_back();
    let l = l.ok_or("no `emmc-read-errors:` line")?;
    let mut words = l.split_whitespace();
    words
        .find_map(|w| w.strip_prefix("unreadable-at-end=")?.parse().ok())
        .ok_or("no unreadable-at-end= in its `emmc-read-errors:` line".into())
}

/// The parent's simulator log: a plain `--exact` run with no late call, that ended at the
/// firmware's own reset, from a plain start without inputs.
// TRLC-LINKS: REQ-SDK-052
fn check_parent_log(sim_log: &str) -> Result<(), String> {
    ended_at_reset(sim_log)?;
    plain_start(sim_log)?;
    no_inputs(sim_log)?;
    let (mode, late) = gate::parse_sim_log(sim_log);
    if mode.as_deref() != Some(gate::TIMING_EXACT) || late != Some(0) {
        return Err(format!(
            "not a finished plain --exact run from power-on with 0 late (mode {mode:?}, late \
             {late:?})"
        ));
    }
    Ok(())
}

/// The write log `log`, read from `path`, is the one the parent's simulator log names.
// TRLC-LINKS: REQ-SDK-052
fn check_named_log(sim_log: &str, log: &WriteLog, path: &Path) -> Result<(), String> {
    let (n, h) =
        write_log_line(sim_log).ok_or("no `emmc-write-log: FILE writes=N sha256=H` line")?;
    if h == log.sha256 && n == log.lbas.len() as u64 {
        return Ok(());
    }
    Err(format!(
        "its write log has {n} writes, sha256 {h}; {} has {}, sha256 {}",
        path.display(),
        log.lbas.len(),
        log.sha256
    ))
}

/// The parent ran from the image `base` its write log starts from, on the simulator that log
/// names.
// TRLC-LINKS: REQ-SDK-052
fn check_parent_base(
    sim_log: &str,
    log: &WriteLog,
    (base, sha): (&Path, &str),
) -> Result<(), String> {
    let start = emmc_image(sim_log).ok_or("no `emmc-image: IMG sha256=H` line")?;
    if start != log.base_sha256 || sha != log.base_sha256 {
        return Err(format!(
            "started from image {start}, the write log's base is {}, base-image {} is {sha}",
            log.base_sha256,
            base.display()
        ));
    }
    if gate::sim_commit(sim_log).as_deref() != Some(log.sim_commit.as_str()) {
        return Err(format!(
            "the write log names simulator commit {:?}",
            log.sim_commit
        ));
    }
    Ok(())
}

impl<'a> Verifier<'a> {
    /// A verifier for a sweep of `pkg`; `with_host`: the sweep's update writes records 0/1.
    // TRLC-LINKS: REQ-SDK-052
    pub fn new(pkg: &'a Package, with_host: bool) -> Self {
        Self {
            pkg,
            sha256: pkg.sha256_hex(),
            records: scope(pkg, with_host),
            with_host,
            parent: None,
            finals: std::collections::HashMap::new(),
            bases: std::collections::HashMap::new(),
            subs: std::collections::HashMap::new(),
            rules: None,
            options: None,
            cut_rules: Vec::new(),
            images: std::collections::BTreeSet::new(),
            allowed: Vec::new(),
            allowed_sha: None,
            services: Vec::new(),
            by_maker: false,
            goal: None,
            must_refuse: false,
            late: std::collections::BTreeSet::new(),
            flag_header: crate::untouched::FLAG_HEADER,
            cards: std::collections::BTreeMap::new(),
            first_boot_cards: std::collections::BTreeMap::new(),
            starts: std::collections::HashMap::new(),
            equal: std::collections::BTreeSet::new(),
            boot_writes: std::collections::BTreeMap::new(),
            client: None,
            cuts: std::collections::BTreeMap::new(),
        }
    }

    /// The host image of ours `host` did the update, or is what the update installs, and
    /// may do a recovery: a run whose log names it as started counts as entered at its milestone
    /// [`RESCUE_ENTRY`].
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-525
    pub fn served_by(&mut self, host: gate::HostImage) {
        self.services.push(host);
    }

    /// The maker's firmware did the update, in its normal mode after the image of ours in record 0
    /// ([`Verifier::served_by`], the first one) had started it: way back (b). The sweep cuts records 0 and
    /// 1, one data record and the end phase; every recovery has to go the way the card then needs ([`Way`]).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-553
    pub fn written_by_maker(&mut self) {
        self.by_maker = true;
    }

    /// The recoveries do not complete the update: they write the whole package `goal` back.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-552
    pub fn undone_with(&mut self, goal: &'a Package) {
        self.goal = Some(goal);
    }

    /// The update is an image of ours that replaces another one of ours: each line also names the refused
    /// try to write the maker's record 1 after its recovery (`refused-log=`, `refused-update-log=`,
    /// `refused-pkg=`).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-554
    pub fn updates_itself(&mut self) {
        self.must_refuse = true;
    }

    /// Accept changes of final images in the sector ranges of the allow-list file `p`
    /// ([`crate::untouched::parse_allow_list`]) besides the records and the parent's own
    /// changes. The file's SHA-256 is recorded with the sweep ([`Verifier::allowed_sha`]).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
    pub fn allow(&mut self, p: &Path) -> Result<(), String> {
        let text = read(p)?;
        self.allowed = crate::untouched::parse_allow_list(&text)
            .map_err(|e| format!("{}: {e}", p.display()))?;
        self.allowed_sha = Some(sha256_file(p)?);
        Ok(())
    }

    /// What wrote, and what it wrote: the host image of ours ([`Verifier::served_by`]) and the records of
    /// the parent's update in order, once a log-cut line was checked.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-525
    pub fn written_by(&self) -> Option<(&str, &[u32])> {
        let records = self.parent.as_ref()?.facts.complete.as_deref()?;
        Some((self.services.first()?.sha256.as_str(), records))
    }

    /// The image the parent run started from, once a log-cut line was checked.
    // TRLC-LINKS: REQ-SDK-052
    pub fn base_image(&self) -> Option<&Path> {
        self.parent.as_ref().map(|p| p.paths[3].as_path())
    }

    /// The SHA-256 of the allow-list in use, if any.
    // TRLC-LINKS: REQ-SDK-052
    pub fn allowed_sha(&self) -> Option<&str> {
        self.allowed_sha.as_deref()
    }

    /// Check a whole log-cut results file: one cut per line, `kind=logcut` or `kind=stage`
    /// (the log-cut lines first: the stage lines' final images are compared against the
    /// parent's changes). A line without `kind=`, of another kind, or naming a cut a line
    /// before it named, is refused.
    // TRLC-LINKS: REQ-SDK-052
    pub fn results(&mut self, text: &str) -> Result<Vec<SweepCut>, String> {
        let mut lines = (1usize..)
            .zip(text.lines())
            .filter(|(_, l)| !l.trim().is_empty())
            .map(|(ln, l)| Ok((is_stage(ln, l)?, ln, l)))
            .collect::<Result<Vec<_>, String>>()?;
        lines.sort_by_key(|(stage, ..)| *stage);
        let mut cuts: Vec<SweepCut> = Vec::new();
        for (stage, ln, l) in lines {
            let c = if stage {
                self.stage(ln, l)?
            } else {
                self.line(ln, l)?
            };
            if cuts.iter().any(|x| x.desc == c.desc) {
                return Err(format!("results line {ln}: a second line for {}", c.desc));
            }
            cuts.push(c);
        }
        Ok(cuts)
    }

    /// The plan the sweep must cover ([`gate_plan`], or [`rescue_plan`] with an image of ours); needs a log-cut line first (the
    /// parent's write log).
    // TRLC-LINKS: REQ-SDK-052
    pub fn plan(&self) -> Result<Vec<String>, String> {
        self.full_plan().map(|p| p.items)
    }

    /// [`Verifier::plan`] with the tears it left out as duplicate images.
    // TRLC-LINKS: REQ-SDK-052
    pub fn full_plan(&self) -> Result<Plan, String> {
        let p = self
            .parent
            .as_ref()
            .ok_or("a log-cut sweep needs at least one kind=logcut results line")?;
        if let Some((b, _)) = self
            .bases
            .iter()
            .find(|(_, sha)| **sha != p.log.base_sha256)
        {
            return Err(format!(
                "a stage line's base-image {} is not the parent's input image",
                b.display()
            ));
        }
        let [_, _, wlog, base] = &p.paths;
        let src = Source {
            log: &p.log,
            log_path: wlog,
            base,
        };
        let update = Update {
            pkg: self.pkg,
            with_host: self.with_host,
        };
        if self.by_maker {
            self.check_late(p)?;
            maker_way_back_plan(update, &src)
        } else if self.services.is_empty() {
            gate_plan(update, &src)
        } else {
            rescue_plan(update, &src)
        }
    }

    /// The parent run: a complete, plain `--exact`, finished update of this package from
    /// power-on, whose simulator log names the write log (count and hash) and the image it
    /// started from (the write log's base). Checked once; every line must name the same.
    // TRLC-LINKS: REQ-SDK-052
    fn parent(&mut self, f: &Fields) -> Result<&Parent, String> {
        let paths = [
            f.need("parent-log")?,
            f.need("parent-update-log")?,
            f.need("write-log")?,
            f.need("base-image")?,
        ];
        if let Some(p) = &self.parent {
            if p.paths != paths {
                return Err("every kind=logcut line must name the same parent run".into());
            }
        } else {
            let p = self.check_parent(paths)?;
            self.take(p)?;
        }
        self.parent.as_ref().ok_or_else(|| "parent".into())
    }

    /// Take the parent run before a sweep builds on it, checked: `paths` its simulator log, update log,
    /// write log and input image.
    // TRLC-LINKS: REQ-SDK-052
    pub fn take_parent_run(&mut self, paths: [&Path; 4]) -> Result<(), String> {
        let p = self.check_parent(paths.map(Path::to_path_buf))?;
        self.take(p)
    }

    /// The client that did the parent's update ([`UpdateFacts::client`]).
    // TRLC-LINKS: REQ-SDK-052
    pub fn client(&self) -> Option<&str> {
        self.client.as_deref()
    }

    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-555
    fn take(&mut self, p: Parent) -> Result<(), String> {
        self.same_options(&p.paths[0], &p.sim_log)?;
        self.client.clone_from(&p.facts.client);
        self.parent = Some(p);
        Ok(())
    }

    /// The parent's update log: a whole update of this package, end included, by a client that
    /// names itself, with the full inspection.
    // TRLC-LINKS: REQ-SDK-052
    fn check_parent_update(&self, facts: &UpdateFacts) -> Result<(), String> {
        if facts.reduced_inspect {
            return Err("used the reduced inspection; the parent needs the full one".into());
        }
        if !facts.complete_of(&self.sha256, &self.records) {
            return Err(format!(
                "shows no complete update of package {} writing records {:?}",
                self.sha256, self.records
            ));
        }
        if !facts.end_sent {
            return Err("shows no cmd 10: the parent is a whole update, end included".into());
        }
        if facts.client.is_none() {
            return Err("does not name the client that wrote it (`client:` line)".into());
        }
        Ok(())
    }

    // TRLC-LINKS: REQ-SDK-052
    fn check_parent(&self, paths: [PathBuf; 4]) -> Result<Parent, String> {
        let [sim, upd, wlog, base] = &paths;
        let sim_log = read(sim)?;
        let e = |m: String| format!("parent run {}: {m}", sim.display());
        check_parent_log(&sim_log).map_err(e)?;
        let log = WriteLog::read(wlog)?;
        check_named_log(&sim_log, &log, wlog).map_err(e)?;
        check_parent_base(&sim_log, &log, (base, &sha256_file(base)?)).map_err(e)?;
        let facts = update_facts(&read(upd)?);
        self.check_parent_update(&facts)
            .map_err(|m| e(format!("its update log {} {m}", upd.display())))?;
        if self.by_maker {
            self.check_maker_wrote(&sim_log, &log, base).map_err(e)?;
        }
        // the plan derives from this log: refuses areas, erases, stray partitions
        points(&log, &self.records, (Density::Sample, &self.sha256)).map_err(e)?;
        let changes = parent_changes(wlog, &log.sha256, &self.records)?;
        let last_record = (1u64..)
            .zip(&log.lbas)
            .filter(|(_, l)| area(**l) == AREA_USER && crate::untouched::in_any_partition(**l))
            .map(|(s, _)| s)
            .last()
            .ok_or("the parent wrote no partition")?;
        Ok(Parent {
            paths,
            sim_log,
            log,
            facts,
            changes,
            last_record,
        })
    }

    /// Check one `kind=logcut` results line (`ln`: its number) and return the cut as the gate
    /// records it. Broken provenance or hash chains refuse the sweep (`Err`); a cut whose
    /// recovery did not reach the documented end state is returned as not recovered.
    // TRLC-LINKS: REQ-SDK-052
    pub fn line(&mut self, ln: usize, line: &str) -> Result<SweepCut, String> {
        self.line_inner(line)
            .map_err(|e| format!("results line {ln}: {e}"))
    }

    // TRLC-LINKS: REQ-SDK-052
    fn line_inner(&mut self, line: &str) -> Result<SweepCut, String> {
        let mut it = line.split_whitespace();
        let desc_text = it.next().ok_or("empty")?;
        let desc = Desc::parse(desc_text).ok_or(format!("bad log-cut descriptor {desc_text}"))?;
        let f = Fields::parse(it)?;
        let claimed = f.claimed()?;
        f.agree_with(&desc)?;
        let parent = self.parent(&f)?;
        let (sha256, parent_log) = (parent.log.sha256.clone(), parent.sim_log.clone());
        let parent_facts = parent.facts.clone();
        let base = parent.paths[3].clone();
        let in_end = desc.record == "end" && desc.at > parent.last_record;
        let cut_path = f.need("cut")?;
        let prov =
            provenance(&read(&cut_path)?).map_err(|e| format!("{}: {e}", cut_path.display()))?;
        self.check_provenance(&desc, &prov, &sha256)?;
        self.other_image(&desc, &prov.out)?;
        let fault = desc.unreadable().then(|| read_error(prov.lba));
        let needs = if self.by_maker {
            self.way_after(&desc)?
        } else {
            Way::Rescue
        };
        let cut = Cut {
            fault: fault.as_deref(),
            needs,
            damage: damage(&desc).filter(|_| needs == Way::Rescue),
            image: &prov.out,
            record: match desc.record.as_str() {
                "end" => ANY_RECORD,
                r => r,
            },
            desc: desc_text,
            base: &base,
            end: in_end.then_some(&desc),
        };
        let recovery = self.recovery(&f, &cut)?;
        f.check_untouched(recovery.untouched)?;
        f.check_verdict(recovery.verdict.as_ref())?;
        let facts = [&parent_facts, &recovery.facts];
        Ok(SweepCut {
            recovered: claimed && recovery.ok,
            sim_fast: facts.iter().any(|x| !x.sequence_ok),
            // the recovery may query only the partitions it needs (`--reduced-inspect`): its
            // result is judged on the final image, read whole; the parent's is full (checked)
            reduced_inspect: parent_facts.reduced_inspect,
            anomalies: facts
                .iter()
                .try_fold(0u64, |a, x| x.anomalies.and_then(|n| a.checked_add(n))),
            ..self.swept(desc_text, parent_log, recovery)
        })
    }

    /// The cut `desc` as the gate records it: `log` is that of the run that was cut, the rest
    /// comes from its recovery.
    // TRLC-LINKS: REQ-SDK-052
    fn swept(&self, desc: &str, log: String, recovery: Recovery) -> SweepCut {
        let mut logs = vec![log];
        logs.extend(recovery.sim_logs);
        SweepCut {
            desc: desc.to_string(),
            recovered: false,
            logs,
            sim_fast: false,
            reduced_inspect: false,
            origin: None,
            anomalies: None,
            untouched: Some(recovery.untouched),
            no_dsp: recovery.no_dsp,
            keys_ignored: recovery.keys_ignored,
            client: self.client.clone(),
        }
    }

    /// Check one `kind=stage` results line: a protocol stage point (`before-cmd:N`,
    /// `abort:R:K`) cut by the client (`update --sim-cut DESC`). The cut run must be a plain
    /// start from power-on of the parent's input image (`base-image=`; checked against the
    /// parent when the plan is made) with the DSPs, no switch and no inputs, updating to this
    /// package with the full inspection and stopping at `SIM-CUT DESC`. From its `emmc-out` on,
    /// the recovery is checked as for a log cut ([`Verifier::line`]).
    // TRLC-LINKS: REQ-SDK-052
    pub fn stage(&mut self, ln: usize, line: &str) -> Result<SweepCut, String> {
        self.stage_inner(line)
            .map_err(|e| format!("results line {ln}: {e}"))
    }

    // TRLC-LINKS: REQ-SDK-052
    fn stage_inner(&mut self, line: &str) -> Result<SweepCut, String> {
        let mut it = line.split_whitespace();
        let desc = it.next().ok_or("empty")?;
        let sim_cut = crate::client::SimCut::parse(desc)
            .filter(|c| !matches!(c, crate::client::SimCut::Inside(..)))
            .ok_or(format!(
                "{desc}: not a stage item (before-cmd:N or abort:R:K)"
            ))?;
        let f = Fields::parse(it)?;
        let claimed = f.claimed()?;
        let cut_path = f.need("cut-log")?;
        let cut_log = read(&cut_path)?;
        let upd_path = f.need("cut-update-log")?;
        let upd = read(&upd_path)?;
        let base = f.need("base-image")?;
        let base_sha = self.stage_base(&base)?;
        let e = |m: String| format!("cut run {}: {m}", cut_path.display());
        check_cut_start(&cut_log, (&base, &base_sha)).map_err(e)?;
        self.same_options(&cut_path, &cut_log)?;
        if self.by_maker {
            self.check_handed_over(&cut_log).map_err(e)?;
        }
        let image = emmc_out(&cut_log).ok_or_else(|| e("no emmc-out line".into()))?;
        let facts = update_facts(&upd);
        self.check_cut_update(&upd_path, &facts)?;
        if !stopped_at(&upd, desc) || facts.complete.is_some() {
            return Err(cut_update_error(
                &upd_path,
                &format!("did not stop at SIM-CUT {desc}"),
            ));
        }
        let record = damaged_record(&sim_cut, &upd);
        let cut = Cut {
            fault: None,
            needs: way_after_stage(&upd, &record),
            damage: None,
            image,
            record: &record,
            desc,
            base: &base,
            end: None,
        };
        let recovery = self.recovery(&f, &cut)?;
        f.check_untouched(recovery.untouched)?;
        let fast = upd.contains("sequence: ") && !facts.sequence_ok;
        Ok(SweepCut {
            recovered: claimed && recovery.ok,
            sim_fast: fast || !recovery.facts.sequence_ok,
            reduced_inspect: false,
            anomalies: facts
                .anomalies
                .zip(recovery.facts.anomalies)
                .and_then(|(a, b)| a.checked_add(b)),
            ..self.swept(desc, cut_log.clone(), recovery)
        })
    }

    /// SHA-256 of a stage line's base image, read once ([`Verifier::full_plan`] checks that it
    /// is the parent's).
    // TRLC-LINKS: REQ-SDK-052
    fn stage_base(&mut self, base: &Path) -> Result<String, String> {
        if let Some(s) = self.bases.get(base) {
            return Ok(s.clone());
        }
        let s = sha256_file(base)?;
        self.bases.insert(base.to_path_buf(), s.clone());
        Ok(s)
    }

    /// The update log of a stage item's cut run (`p`): this package, by the parent's client, with
    /// the full inspection.
    // TRLC-LINKS: REQ-SDK-052
    fn check_cut_update(&self, p: &Path, facts: &UpdateFacts) -> Result<(), String> {
        if facts.package.as_deref() != Some(self.sha256.as_str()) {
            return Err(cut_update_error(p, "does not name this package"));
        }
        if facts.reduced_inspect {
            return Err(cut_update_error(p, "used the reduced inspection"));
        }
        self.same_client(p, facts)
    }

    /// The cut was made from the parent's input image and write log, at the descriptor's
    /// write, tear and seed.
    // TRLC-LINKS: REQ-SDK-052
    fn check_provenance(&self, d: &Desc, p: &Provenance, log_sha: &str) -> Result<(), String> {
        let parent = self.parent.as_ref().ok_or("parent")?;
        let wl = &parent.log;
        let lba = wl.lba(d.at).ok_or(format!(
            "at={} beyond the write log's {} writes",
            d.at,
            wl.lbas.len()
        ))?;
        let checks = [
            (
                p.base == wl.base_sha256,
                "base= is not the parent's input image",
            ),
            (p.log == log_sha, "log= is not the parent's write log"),
            (p.at == d.at, "at= differs from the descriptor"),
            (p.lba == lba, "lba= is not the write log's LBA at that seq"),
            (
                same_tear(&p.tear, d.made_as().0),
                "tear= differs from the descriptor",
            ),
            (p.seed == d.seed, "seed= differs from the descriptor"),
            (p.erases == 0, "erases= is not 0"),
            (
                p.other_area == wl.other_area_upto(d.at) as u64,
                "other-area= differs from the write log",
            ),
        ];
        match checks.iter().find(|(ok, _)| !ok) {
            Some((_, why)) => Err(format!("cut provenance: {why}")),
            None => Ok(()),
        }
    }

    /// emmc-cut does not say which value an erased sector got. But a plan names no two cuts of one write
    /// that leave the same sector, so with the right value [`Tear::ErasedFf`] gives an image of its own.
    // TRLC-LINKS: REQ-SDK-052
    fn other_image(&mut self, d: &Desc, out: &str) -> Result<(), String> {
        let ff = |d: &Desc| d.tear == Tear::ErasedFf.text();
        let same = self.cuts.entry((d.at, out.to_string())).or_default();
        if let Some(x) = same.iter().find(|x| *x != d && (ff(x) || ff(d))) {
            return Err(format!(
                "the cut image is that of {} too: made with another --erased-byte?",
                x.text()
            ));
        }
        same.push(d.clone());
        Ok(())
    }

    /// The recovery from the cut image: its simulator logs chained by image hashes from the
    /// cut's `out=` to `final-image`, the documented recovery entry, every recovery log ending
    /// `recovered`, a complete update of this package, the final image holding every record with
    /// nothing else changed against the parent's input image (the whole card,
    /// [`crate::untouched::card_diff`]), and two cold boots of it that each reach the normal
    /// start and serve a client ([`Verifier::boots`]).
    // TRLC-LINKS: REQ-SDK-052
    fn recovery(&mut self, f: &Fields, cut: &Cut<'_>) -> Result<Recovery, String> {
        if f.sim_logs.is_empty() || f.update_logs.is_empty() {
            return Err("needs the recovery's sim-log= and update-log=".into());
        }
        let runs = f
            .sim_logs
            .iter()
            .map(|p| Ok((p.clone(), read(p)?)))
            .collect::<Result<Vec<Log>, String>>()?;
        let final_image = f.need("final-image")?;
        let ignored = self.ignored(f, cut)?;
        let final_sha = chain(&runs, ignored.as_ref().map_or(cut.image, |i| &i.image))?;
        let (untouched, records_ok) =
            self.recovered_card((&final_image, &final_sha), cut, ignored.as_ref())?;
        let ran = Ran::judge(&runs, &self.services, self.by_maker)?;
        let mut fault = cut.fault;
        if ignored.as_ref().is_some_and(|i| i.readable) {
            fault = None;
        }
        for (p, l) in &runs {
            let at = |e: String| format!("{}: {e}", p.display());
            reads_as(l, fault).map_err(at)?;
            fault = fault_left(l, fault).map_err(at)?;
        }
        // a recovery writes the records; a sector of the end phase the firmware has to do without
        let readable = fault.is_none() || cut.end.is_some();
        let by = self.went_as_needed(&runs, cut)?;
        let refused = self.refused(f, (&final_sha, &final_image), cut.base)?;
        let boots = self.boots(f, (&final_sha, &final_image, fault), cut.base)?;
        let started = ignored.as_ref().is_none_or(|i| i.ok);
        let keys_ignored = ignored.is_some();
        let mut logs = runs;
        logs.extend(boots.logs);
        logs.extend(ignored.map(|i| i.log));
        let kept = refused.as_ref().is_none_or(|r| r.ok);
        logs.extend(refused.and_then(|r| r.log));
        let rules = self.same_rules(&logs)?;
        self.cut_rules.push((cut.desc.to_string(), rules));
        let (complete, facts) = self.recovery_updates(f, cut.record)?;
        self.images.insert(cut.image.to_string());
        Ok(Recovery {
            sim_logs: logs.into_iter().map(|(_, l)| l).collect(),
            facts,
            ok: [
                started, ran.ok, by, boots.ok, kept, complete, records_ok, readable,
            ] == [true; 8],
            untouched,
            verdict: ran.verdict,
            no_dsp: ran.no_dsp,
            keys_ignored,
        })
    }

    /// What the recoveries write and leave.
    // TRLC-LINKS: REQ-SDK-052
    fn goal(&self) -> &'a Package {
        self.goal.unwrap_or(self.pkg)
    }

    /// The unit of `log` started with the image of ours, and that one started the maker's firmware.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
    fn check_handed_over(&self, log: &str) -> Result<f64, String> {
        let ours = self.services.first().ok_or("no image of ours named")?;
        gate::started_host_image(log, ours)?;
        let last = gate::image_starts(log).into_iter().skip(1).last();
        let last = last.ok_or("the unit started once: the rescue image did not reach its end")?;
        gate::handed_over(log)
            .filter(|t| *t > last.at)
            .ok_or(format!(
            "no milestone {} after the last start: it does not show that the maker's firmware ran",
            gate::MAKER_IMAGE
        ))
    }

    /// The parent's update ran in the maker's firmware: no record was written before it started. The card had
    /// the package's record 1, which is what started.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
    fn check_maker_wrote(&self, sim: &str, log: &WriteLog, base: &Path) -> Result<(), String> {
        let started = self.check_handed_over(sim)?;
        let writes = log.lbas.iter().zip(&log.times);
        let in_record = |l: u64| area(l) == AREA_USER && crate::untouched::in_any_partition(l);
        let first = writes
            .filter(|(l, _)| in_record(**l))
            .map(|(_, t)| *t)
            .next();
        let first = first.ok_or("the parent wrote no partition")? as f64 / 1e12;
        if first <= started {
            return Err(format!(
                "a record was written at {first} s, before the maker's firmware started at {started} s"
            ));
        }
        let twin = self
            .pkg
            .archive
            .record(1)
            .ok_or("the package has no record 1")?;
        let twin = Package::new(hxpkg::Archive::new(vec![twin.clone()]));
        if !crate::untouched::missing_records(base, &twin)?.is_empty() {
            return Err("base-image does not hold the package's record 1, which started".into());
        }
        Ok(())
    }

    /// With record 1 written first, one recovery per kind of its damage has to go through the failed start.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-553
    fn check_late(&self, p: &Parent) -> Result<(), String> {
        let needed = p.facts.complete.as_deref().is_some_and(twin_first);
        let missing = |k: &Damage| needed && !self.late.contains(k);
        let missing: Vec<Damage> = Damage::ALL.into_iter().filter(missing).collect();
        if missing.is_empty() {
            return Ok(());
        }
        Err(format!(
            "no recovery through the failed start of the maker's firmware with record 1 {missing:?}"
        ))
    }

    /// The way that the card of the log cut `d` needs ([`Way`]).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
    fn way_after(&self, d: &Desc) -> Result<Way, String> {
        let log = &self.parent.as_ref().ok_or("parent")?.log;
        // (as before the update, as after it)
        let whole = |r: u32| {
            let p = MAP.iter().find(|p| p.record == r)?;
            let (hdr, data) = writes_of(log, p);
            let seqs = || hdr.iter().chain(&data).copied();
            let (first, last) = (seqs().min()?, seqs().max()?);
            let before = d.at < first || d.at == first && d.tear == Tear::Old.text();
            let after = d.at > last || d.at == last && d.tear == Tear::New.text();
            Some((before, after))
        };
        Ok(match (whole(0), whole(1)) {
            (Some((true, _)), Some((false, false))) => Way::Rescue,
            (Some((true, _)), _) => Way::Maker,
            _ => Way::Keys,
        })
    }

    /// If the maker's firmware did the update: the last run of the recovery went the way that the card needs.
    /// A valid record 1 has to start; with a damaged one the rescue image serves, within its time or after the
    /// failed start.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
    fn went_as_needed(&mut self, runs: &[Log], cut: &Cut<'_>) -> Result<bool, String> {
        if !self.by_maker {
            return Ok(true);
        }
        let (_, last) = runs.last().ok_or("no recovery run")?;
        let way = way_of(last, &self.services);
        if let (Some(Way::Late), Some(k)) = (way, cut.damage) {
            self.late.insert(k);
        }
        Ok(way == Some(cut.needs) || (way, cut.needs) == (Some(Way::Late), Way::Rescue))
    }

    /// The refused try to write the maker's record 1 to the unit as the recovery left it (`final_sha`): the
    /// image that the update installed serves, says no before anything is written, and the card stays.
    /// `None`: this sweep has none.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-554
    fn refused(
        &self,
        f: &Fields,
        (final_sha, final_image): (&str, &Path),
        base: &Path,
    ) -> Result<Option<Refused>, String> {
        if !self.must_refuse {
            return Ok(None);
        }
        let Some(p) = f.path("refused-log") else {
            return Ok(Some(Refused {
                log: None,
                ok: false,
            }));
        };
        let at = |e: String| format!("{}: {e}", p.display());
        let log = read(p)?;
        let v = check_boot_log(&log, final_sha, None).map_err(at)?;
        let installed = self.pkg.archive.record(0).ok_or("no record 0")?;
        gate::ran_host_image(&log, &gate::HostImage::of(&installed.image)).map_err(at)?;
        let sent = f.need("refused-pkg")?;
        let bytes = std::fs::read(&sent).map_err(|e| format!("{}: {e}", sent.display()))?;
        let sent = Package::parse(&bytes).map_err(|e| format!("{}: {e}", sent.display()))?;
        let twin = matches!(sent.archive.records.as_slice(), [r]
            if r.index == 1 && !hxpkg::images::declares_update_service(&r.image));
        if !twin || !crate::untouched::missing_records(base, &sent)?.is_empty() {
            return Err("refused-pkg= is not the maker's record 1 of this card alone".into());
        }
        let upd = f.need("refused-update-log")?;
        let text = read(&upd)?;
        let facts = update_facts(&text);
        if facts.package.as_deref() != Some(sent.sha256_hex().as_str()) {
            return Err(format!(
                "{}: not an update with refused-pkg=",
                upd.display()
            ));
        }
        self.same_client(&upd, &facts)?;
        let refusal = format!(
            "{}{}",
            crate::client::REFUSED_BEGUN,
            crate::client::TWIN_REFUSED
        );
        let said_no = text.lines().any(|l| l.trim().starts_with(&refusal));
        let wrote = facts.complete.is_some() || text.contains("= record ");
        let served = v.milestones.iter().any(|m| m == RESCUE_ENTRY);
        let same = emmc_out(&log) == Some(final_sha) && final_image.exists();
        Ok(Some(Refused {
            log: Some((p.clone(), log)),
            ok: said_no && !wrote && served && same,
        }))
    }

    /// The final image, which must be the one the last recovery run saved (`saved`): the sectors
    /// changed outside the partitions, and whether every record is there
    /// ([`Verifier::final_image`]).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
    fn recovered_card(
        &mut self,
        (image, saved): (&Path, &str),
        cut: &Cut<'_>,
        ignored: Option<&Ignored>,
    ) -> Result<(usize, bool), String> {
        // what this cut left outside the partitions, and the power-on that ignored the keys
        let mut left = match cut.end {
            Some(d) => self.cut_content(d)?,
            None => Blocks::new(),
        };
        if let Some(i) = ignored {
            left.extend(i.wrote.iter().map(|(k, v)| (*k, v.clone())));
        }
        // the recovery's own power-on, straight from the cut image, may empty a torn header
        let flag = match (ignored, left.get(&self.flag_header)) {
            (None, Some(torn)) => crate::untouched::emptied_flag_header(torn),
            _ => None,
        };
        let flag = flag.as_deref().map(|f| (self.flag_header, f));
        let (sha, untouched, records_ok) = self.final_image(image, cut, (&left, flag))?;
        if sha != saved {
            return Err(format!(
                "final-image {} is {sha}, the last recovery run saved {saved}",
                image.display()
            ));
        }
        Ok((untouched, records_ok))
    }

    /// The recovery's update logs: whether the last one shows a complete update of the package
    /// (or of the sub-package `recovery-pkg=`, for a cut of `record`), and the facts of all.
    // TRLC-LINKS: REQ-SDK-052
    fn recovery_updates(
        &mut self,
        f: &Fields,
        record: &str,
    ) -> Result<(bool, UpdateFacts), String> {
        let last = f.update_logs.last().ok_or("no update log")?;
        let facts = self.recovery_facts(last)?;
        let mut all = facts.clone();
        for p in f.update_logs.iter().rev().skip(1) {
            let x = self.recovery_facts(p)?;
            all.sequence_ok &= x.sequence_ok;
            all.reduced_inspect |= x.reduced_inspect;
            all.anomalies = all
                .anomalies
                .zip(x.anomalies)
                .and_then(|(a, b)| a.checked_add(b));
        }
        let (sha, records) = match f.path("recovery-pkg") {
            None if self.goal.is_none() => (self.sha256.clone(), self.records.clone()),
            None => (self.goal().sha256_hex(), scope(self.goal(), self.with_host)),
            Some(p) => self.sub_package(p, record)?,
        };
        if self.goal.is_some() && records != scope(self.goal(), self.with_host) {
            return Err("recovery-pkg= is not the whole package that undoes the update".into());
        }
        // without cmd 10 the update's last word is the close: every record verified (cmd 9), then
        // the stream closed by both sides
        Ok((facts.complete_of(&sha, &records) && facts.closed, all))
    }

    /// The facts of a recovery's update log, which must show no cmd 10 and, if an update ran,
    /// the parent's client.
    // TRLC-LINKS: REQ-SDK-052
    fn recovery_facts(&self, p: &Path) -> Result<UpdateFacts, String> {
        let facts = update_facts(&read(p)?);
        if facts.end_sent {
            return Err(format!("{}: {END_IN_UPDATE_MODE}", p.display()));
        }
        // empty: the client never ran, an update that did not happen
        if facts.package.is_some() {
            self.same_client(p, &facts)?;
        }
        Ok(facts)
    }

    /// The update log `p` names the client build of the parent's update log.
    // TRLC-LINKS: REQ-SDK-052
    fn same_client(&self, p: &Path, facts: &UpdateFacts) -> Result<(), String> {
        // a stage line needs the parent for its compare, so it is there or the line is refused
        let want = self
            .client
            .as_ref()
            .ok_or("the client check needs the parent run: a kind=logcut line first")?;
        if facts.client.as_ref() == Some(want) {
            return Ok(());
        }
        Err(format!(
            "{}: client {}, the parent's update ran with {want}: a sweep is evidence for one client",
            p.display(),
            facts.client.as_deref().unwrap_or("not named (or two)")
        ))
    }

    /// The exact content of the cut image `d` in every sector the parent wrote after its last
    /// record: the base's, that of the parent's last write before the cut, or at the cut write
    /// the torn block. Without cmd 10 the recovery does not store these again.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
    fn cut_content(&self, d: &Desc) -> Result<Blocks, String> {
        let p = self.parent.as_ref().ok_or("parent")?;
        let [_, _, wlog, base] = &p.paths;
        let src = Source {
            log: &p.log,
            log_path: wlog,
            base,
        };
        let tear = Tear::parse(&d.tear).ok_or("tear")?;
        let mut out = Blocks::new();
        for (seq, (old, new)) in src.sectors(&last_end_writes(p, d.at).into_values().collect())? {
            let lba = p.log.lba(seq).ok_or("seq")?;
            let now = if seq == d.at {
                tear.sector(&old, &new, d.seed.unwrap_or(0))
            } else {
                new
            };
            out.insert(lba, Box::new(now));
        }
        Ok(out)
    }

    /// A power-on with the recovery keys held that ignored them (`ignored-log=`, with its
    /// session, image and write log like a boot's): the parent's end phase ends with a mark
    /// that the next start takes back, and that start does not look at the keys. It is neither
    /// a brick (the unit started normally and served a client) nor a pass (the recovery must
    /// then run from the image it left, with the keys working). Accepted once per cut, and only
    /// for a cut of the end phase; the line must be the whole story of that start: what it wrote
    /// is in its write log and it changed no partition. Counted (`keys-ignored=`) and printed.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
    fn ignored(&mut self, f: &Fields, cut: &Cut<'_>) -> Result<Option<Ignored>, String> {
        let Some(p) = f.ignored_log()? else {
            return Ok(None);
        };
        let at = |e: String| format!("{}: {e}", p.display());
        let d = cut.end.ok_or_else(|| {
            at("only a cut in the end phase can leave a unit that ignores the keys once".into())
        })?;
        let log = read(p)?;
        let v = check_start(&log, (cut.image, cut.fault), true).map_err(at)?;
        if in_update_mode(&v) {
            return Err(at("reached update mode: the keys were not ignored".into()));
        }
        let session = inspect_bound(&read(&f.need("ignored-inspect")?)?, &log).map_err(at)?;
        let image = f.need("ignored-image")?;
        let wlog = f.need("ignored-write-log")?;
        let wrote = start_writes(&log, &wlog, cut.image).map_err(at)?;
        // the image it left: the cut image (rebuilt from the parent's log) with these writes
        let (b, i) = self.open_image(&image, cut.base)?;
        let sha = i.sha256()?;
        if emmc_out(&log) != Some(sha.as_str()) {
            return Err(at(format!(
                "ignored-image {} is {sha}, not what it saved",
                image.display()
            )));
        }
        let mut want = self.cut_content(d)?;
        want.extend(wrote.iter().map(|(k, v)| (*k, v.clone())));
        if let Some(lba) = self.unexplained((&b, &i), &want)? {
            return Err(at(format!(
                "sector {lba:#x} of the image it left is not what the cut and its write log say"
            )));
        }
        // the records the parent wrote are the package's: checked on the final image
        let mut changed = crate::untouched::changed_sectors(&b, &i)?.into_keys();
        let clean =
            !changed.any(|lba| crate::untouched::in_any_partition(lba) && wrote.contains_key(&lba));
        Ok(Some(Ignored {
            image: sha,
            wrote,
            ok: served(&v) && session && clean,
            readable: fault_left(&log, cut.fault).map_err(at)?.is_none(),
            log: (p.clone(), log),
        }))
    }

    /// A sector of image `i` outside the partitions that is neither as `want` says nor, against
    /// the parent's input image `b`, what the parent wrote.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
    fn unexplained(&self, (b, i): (&Image, &Image), want: &Blocks) -> Result<Option<u64>, String> {
        if let Some(lba) = crate::untouched::missing_sector(i, want)? {
            return Ok(Some(lba));
        }
        let mut changed = crate::untouched::changed_sectors(b, i)?.into_iter();
        let explained = |lba: u64, now: &[u8; SECTOR]| {
            crate::untouched::in_any_partition(lba)
                || want.contains_key(&lba)
                || self.parent_wrote(lba, now)
        };
        Ok(changed
            .find(|(lba, now)| !explained(*lba, now))
            .map(|(lba, _)| lba))
    }

    // TRLC-LINKS: REQ-SDK-515
    fn parent_wrote(&self, lba: u64, now: &[u8; 512]) -> bool {
        self.parent
            .as_ref()
            .and_then(|p| p.changes.get(&lba))
            .is_some_and(|b| **b == *now)
    }

    /// The two cold boots of a final image (`final_sha`): `boot-log=` starts from it from
    /// power-on ([`check_boot_log`], with the read fault that the recovery left) and saves `boot-image=`; `boot2-log=` starts from that
    /// image the same way. Each needs verdict `recovered` with the normal start and a reply to
    /// a client after it ([`served`]), and its client session (`boot-inspect=`,
    /// `boot2-inspect=`) bound to it and successful ([`inspect_bound`]); the image between the
    /// boots must still hold every record. A boot, session or image the line does not name
    /// makes the cut not recovered (a failed boot leaves no later evidence); one it names that
    /// is not of this chain (another image, another run, another configuration) refuses it.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-505
    fn boots(
        &mut self,
        f: &Fields,
        (final_sha, final_image, mut fault): (&str, &Path, Option<&str>),
        base: &Path,
    ) -> Result<Boots, String> {
        let mut b = Boots {
            logs: Vec::new(),
            ok: false,
        };
        let mut good = true;
        let mut from = (final_sha.to_string(), final_image.to_path_buf());
        for which in ["boot", "boot2"] {
            let word = |k: &str| f.path(&format!("{which}-{k}"));
            let Some(p) = word("log") else {
                return Ok(b);
            };
            let boot = Boot::read(p, word("inspect"), (&from.0, fault))?;
            fault = fault_left(&boot.log.1, fault).map_err(|e| format!("{}: {e}", p.display()))?;
            b.logs.push(boot.log.clone());
            let (Some(out), Some(img), Some(writes)) =
                (boot.saved, word("image"), word("write-log"))
            else {
                return Ok(b);
            };
            let start = Start {
                log: boot.log,
                from: (&from.0, &from.1),
                to: (&out, img),
                writes,
                first: which == "boot",
            };
            self.shared(&start, word("shared-from"), base)?;
            good &= self.start(&start, base)? && boot.ok;
            from = (out, img.clone());
        }
        b.ok = good;
        Ok(b)
    }

    /// The start `s` ran from the very image file it stands for, or from the one the line names
    /// for it (`boot-shared-from=`, `boot2-shared-from=`): the same start then stands for every
    /// chain that reached the same card. That file must be the one the start's log names, and
    /// hold the same card, sector by sector over its whole length: equal hash lines alone do not
    /// make two images one. A start from another file that the line does not name is refused.
    // TRLC-LINKS: REQ-SDK-052
    fn shared(&mut self, s: &Start<'_>, from: Option<&PathBuf>, base: &Path) -> Result<(), String> {
        let (path, log) = &s.log;
        let at = |e: String| format!("{}: {e}", path.display());
        let ran = emmc_image_file(log).ok_or_else(|| at("no emmc-image line".into()))?;
        let own = s.from.1;
        let Some(other) = from else {
            if Path::new(ran) == own {
                return Ok(());
            }
            return Err(at(format!(
                "ran from {ran}, not from {}: a shared start must be named (-shared-from=)",
                own.display()
            )));
        };
        if other == own {
            return Err(at(format!("shared from its own image {}", own.display())));
        }
        if Path::new(ran) != other.as_path() {
            return Err(at(format!(
                "ran from {ran}, the line says it is shared from {}",
                other.display()
            )));
        }
        let key = [own.to_path_buf(), other.clone()];
        if !self.equal.contains(&key) {
            let (_, a) = self.open_image(own, base)?;
            let (_, b) = self.open_image(other, base)?;
            let differ = crate::untouched::changed_sectors(&a, &b)?;
            if a.byte_len()? != b.byte_len()? || !differ.is_empty() {
                return Err(at(format!(
                    "shared from {}, which is not the same card as {} (first difference: {})",
                    other.display(),
                    own.display(),
                    differ
                        .keys()
                        .next()
                        .map_or("the length".into(), |l| format!("sector {l:#x}"))
                )));
            }
            self.equal.insert(key);
        }
        Ok(())
    }

    /// Whether the card is sound after the normal start `s`: every partition, records 0 and 1
    /// included, still holds what it held before it. The image the start left must be its input
    /// image with exactly the writes its write log names (else refused): nothing changed the
    /// card that is not accounted for. What it wrote elsewhere (settings, derived data) is
    /// shown, not judged: only the firmware knows what belongs there.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-515, REQ-SDK-516
    fn start(&mut self, s: &Start<'_>, base: &Path) -> Result<bool, String> {
        let key = (
            [
                s.log.0.clone(),
                s.from.1.into(),
                s.to.1.into(),
                s.writes.into(),
            ],
            s.first,
        );
        let (sha, clean) = match self.starts.get(&key) {
            Some(r) => r.clone(),
            None => {
                let r = self.check_card_after(s, base)?;
                self.starts.insert(key, r.clone());
                r
            }
        };
        if sha != s.to.0 {
            return Err(not_saved(s, &sha));
        }
        Ok(clean)
    }

    /// The image the start `s` left: its SHA-256, and whether no partition changed
    /// ([`Verifier::start`]).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-515, REQ-SDK-516
    fn check_card_after(&mut self, s: &Start<'_>, base: &Path) -> Result<(String, bool), String> {
        let (path, log) = &s.log;
        let at = |e: String| format!("{}: {e}", path.display());
        let wrote = start_writes(log, s.writes, s.from.0).map_err(at)?;
        let (_, from) = self.open_image(s.from.1, base)?;
        let (b, to) = self.open_image(s.to.1, base)?;
        let sha = to.sha256()?;
        if sha != s.to.0 {
            return Err(not_saved(s, &sha));
        }
        let changed = crate::untouched::changed_sectors(&from, &to)?;
        let stray = changed.keys().copied().find(|l| !wrote.contains_key(l));
        let wrong = crate::untouched::missing_sector(&to, &wrote)?;
        if let Some(l) = stray.or(wrong) {
            return Err(at(format!(
                "sector {l:#x} of the image it left is not what its write log says"
            )));
        }
        let in_parts = |l: &&u64| crate::untouched::in_any_partition(**l);
        let parts = changed.keys().filter(in_parts).count();
        let known = |l: &u64| {
            let p = self.parent.as_ref();
            p.is_some_and(|p| p.changes.contains_key(l))
        };
        let new = wrote.keys().filter(|l| !known(l)).count();
        self.boot_writes.insert(
            s.from.0.to_string(),
            format!(
                "next start: {} sectors written ({new} the parent did not write), {} changed, \
                 {parts} of them in partitions; run from {}",
                wrote.len(),
                changed.len(),
                emmc_image_file(log).unwrap_or("-")
            ),
        );
        if s.first {
            let d = self.card(&b, &to, (&Blocks::new(), None))?;
            self.first_boot_cards.insert(s.from.0.to_string(), d);
        }
        Ok((sha, parts == 0))
    }
}

/// How a recovery got the unit to take the update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// The rescue image's service, within its time after power-on.
    Rescue,
    /// The same service after its time, and after the start of the maker's firmware failed: it then stays.
    Late,
    /// The maker's firmware that the rescue image started after its time.
    Maker,
    /// The maker's update mode, with the recovery keys held at power-on.
    Keys,
}

/// The time without a client after which the rescue image starts the maker's firmware, in seconds.
pub const RESCUE_TIME: f64 = 60.0;

/// The way that the run `log` went, with one of `services` in record 0; `None`: none of them.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-553
fn way_of(log: &str, services: &[gate::HostImage]) -> Option<Way> {
    let v = verdict(log)?;
    let reached = |m: &str| v.milestones.iter().any(|x| x == m);
    let starts = gate::image_starts(log);
    if !services
        .iter()
        .any(|s| gate::started_host_image(log, s).is_ok())
    {
        return (in_update_mode(&v) && held_recovery_keys(log)).then_some(Way::Keys);
    }
    if held_recovery_keys(log) || !reached(RESCUE_ENTRY) {
        return None;
    }
    match (starts.len(), gate::handed_over(log), starts.last()) {
        (2.., Some(t), Some(s)) if t > s.at => {
            (reached(NORMAL_BOOT) || in_update_mode(&v)).then_some(Way::Maker)
        }
        (_, Some(_), _) => None,
        // no third start, and the run went on for longer than the service would have waited
        (2, None, Some(s)) => stopped_after(log)
            .is_some_and(|t| t > s.at + RESCUE_TIME)
            .then_some(Way::Late),
        (0 | 1, None, _) => Some(Way::Rescue),
        _ => None,
    }
}

/// The maker's firmware that the rescue image started shows its normal screen or its update mode, in the
/// log of a run that goes on.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
pub fn maker_serves(log: &str) -> bool {
    let up = |l: &str| {
        let name = l.trim().split_once(" s milestone ").map(|(_, m)| m);
        name.is_some_and(|m| m == NORMAL_BOOT || RECOVERY_ENTRIES.contains(&m))
    };
    gate::handed_over(log).is_some() && log.lines().any(up)
}

/// When the driver ended the run (`stopping on signal at T s`).
// TRLC-LINKS: REQ-SDK-052
fn stopped_after(log: &str) -> Option<f64> {
    let at = |l: &str| {
        let t = l.trim().strip_prefix("stopping on signal at ")?;
        t.strip_suffix(" s")?.parse().ok()
    };
    log.lines().find_map(at)
}

/// The way that a card needs after the client stopped at a protocol stage: `upd` is its log, `record` the one
/// left damaged ([`damaged_record`]).
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
fn way_after_stage(upd: &str, record: &str) -> Way {
    let begun = |r: &str| {
        let line = format!("= record {r}:");
        upd.lines().any(|l| l.trim().starts_with(&line))
    };
    if record == "0" || begun("0") {
        Way::Keys
    } else if record == "1" {
        Way::Rescue
    } else {
        Way::Maker
    }
}

/// What is left of the header of record 1 while the image of ours in record 0 is whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Damage {
    /// Only 0x00.
    Zeroed,
    /// Only 0xFF.
    Erased,
    /// Parts of two headers, or noise.
    Mixed,
    Unreadable,
}

impl Damage {
    const ALL: [Self; 4] = [Self::Zeroed, Self::Erased, Self::Mixed, Self::Unreadable];
}

/// What the cut `d` does to the header of record 1; `None`: nothing, or it cuts another write.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-553
pub fn damage(d: &Desc) -> Option<Damage> {
    let zeroing = match (d.record.as_str(), d.role.as_str()) {
        ("1", "hdr-zero") => true,
        ("1", "hdr-final") => false,
        _ => return None,
    };
    match Tear::parse(&d.tear)? {
        Tear::Old if zeroing => None,
        Tear::New if !zeroing => None,
        Tear::Old | Tear::New | Tear::Erased => Some(Damage::Zeroed),
        Tear::ErasedFf => Some(Damage::Erased),
        Tear::Partial(_) | Tear::PartialOld(_) | Tear::Garbage => Some(Damage::Mixed),
        Tear::Unreadable => Some(Damage::Unreadable),
    }
}

/// Record 1 was written before record 0.
// TRLC-LINKS: REQ-SDK-052
pub fn twin_first(records: &[u32]) -> bool {
    let at = |r: u32| records.iter().position(|x| *x == r);
    at(1) < at(0)
}

/// The refused try to write the maker's record 1 after a recovery ([`Verifier::updates_itself`]).
struct Refused {
    log: Option<Log>,
    /// The unit refused it, and its card did not change.
    ok: bool,
}

/// The image file of a start is not the one the start saved.
// TRLC-LINKS: REQ-SDK-052
fn not_saved(s: &Start<'_>, sha: &str) -> String {
    format!(
        "boot-image {} is {sha}, the boot saved {}",
        s.to.1.display(),
        s.to.0
    )
}

// TRLC-LINKS: REQ-SDK-052
fn cut_update_error(p: &Path, m: &str) -> String {
    format!("cut run update log {}: {m}", p.display())
}

/// A stage item's cut run started from power-on of the image `base` (path, SHA-256), with the
/// DSPs, no switch and no inputs.
// TRLC-LINKS: REQ-SDK-052
fn check_cut_start(log: &str, (base, sha): (&Path, &str)) -> Result<(), String> {
    if emmc_image(log) != Some(sha) {
        return Err(format!("did not start from base-image {}", base.display()));
    }
    if from_snapshot(log) {
        return Err("started from a snapshot, not from power-on".into());
    }
    plain_start(log)?;
    no_inputs(log)
}

/// The client stopped at the cut point `desc`.
// TRLC-LINKS: REQ-SDK-052
pub fn stopped_at(update_log: &str, desc: &str) -> bool {
    let cut = |l: &str| {
        let point = l.trim().strip_prefix("SIM-CUT ")?;
        point.split_whitespace().next().map(|p| p == desc)
    };
    update_log.lines().filter_map(cut).any(|here| here)
}

/// The record a stage cut left damaged: the one an abort names, or the one being written before
/// its first chunk (cmd 7) or its finish (cmd 9); else [`ANY_RECORD`].
// TRLC-LINKS: REQ-SDK-052
pub fn damaged_record(cut: &crate::client::SimCut, update_log: &str) -> String {
    use crate::client::SimCut;
    let in_progress = || {
        update_log
            .lines()
            .filter_map(|l| l.trim().strip_prefix("= record "))
            .filter_map(|x| x.split(':').next())
            .next_back()
    };
    match cut {
        SimCut::Abort(r, _) => r.to_string(),
        SimCut::BeforeCmd(7 | 9) => in_progress().unwrap_or(ANY_RECORD).to_string(),
        _ => ANY_RECORD.to_string(),
    }
}

/// A simulator log: its path and text.
type Log = (PathBuf, String);

/// Each run of `logs` started from the image the one before it saved, the first from `image`.
/// Returns the image the last one saved.
// TRLC-LINKS: REQ-SDK-052
fn chain(logs: &[Log], image: &str) -> Result<String, String> {
    let mut want = image;
    for (p, l) in logs {
        let got = emmc_image(l).ok_or(format!("{}: no emmc-image line", p.display()))?;
        if got != want {
            return Err(format!(
                "{} started from image {got}, not {want} (the cut's out= or the previous run's \
                 emmc-out)",
                p.display()
            ));
        }
        want = emmc_out(l).ok_or(format!("{}: no emmc-out line", p.display()))?;
    }
    Ok(want.to_string())
}

/// How the runs of a recovery ended.
struct Ran {
    /// One of them reached update mode or the service named, and all ended `recovered`: undecided counts as not
    /// recovered as much as bricked does.
    ok: bool,
    /// The last one's verdict.
    verdict: Option<String>,
    /// One ran without the DSPs ([`check_dsp`]).
    no_dsp: bool,
}

impl Ran {
    /// `way_known`: another check says what served the recovery ([`Verifier::went_as_needed`]).
    // TRLC-LINKS: REQ-SDK-052
    fn judge(logs: &[Log], services: &[gate::HostImage], way_known: bool) -> Result<Self, String> {
        let verdicts = logs
            .iter()
            .map(|(p, l)| verdict(l).ok_or(format!("{}: no verdict line", p.display())))
            .collect::<Result<Vec<_>, _>>()?;
        let mut no_dsp = false;
        for (p, l) in logs {
            no_dsp |= check_dsp(l, true).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        let ours = |(v, (_, l)): (&Verdict, &Log)| {
            let reached = v.milestones.iter().any(|m| m == RESCUE_ENTRY);
            let ran = |s: &gate::HostImage| {
                gate::started_host_image(l, s).is_ok() && gate::handed_over(l).is_none()
            };
            reached && services.iter().any(ran)
        };
        let entered =
            way_known || verdicts.iter().any(in_update_mode) || verdicts.iter().zip(logs).any(ours);
        Ok(Self {
            ok: entered && verdicts.iter().all(|v| v.word == "recovered"),
            verdict: verdicts.last().map(|v| v.word.clone()),
            no_dsp,
        })
    }
}

/// The last write to each user-area sector the parent wrote after its last record, up to the
/// write `at`: sector and seq.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
fn last_end_writes(p: &Parent, at: u64) -> std::collections::BTreeMap<u64, u64> {
    let writes = || (1u64..).zip(p.log.lbas.iter().copied());
    let end: std::collections::BTreeSet<u64> = writes()
        .filter(|(s, l)| *s > p.last_record && area(*l) == AREA_USER)
        .map(|(_, l)| l)
        .collect();
    writes()
        .take_while(|(s, _)| *s <= at)
        .filter(|(_, l)| end.contains(l))
        .map(|(s, l)| (l, s))
        .collect()
}

/// One normal start: its simulator log (path, text), the image it started from and the one it
/// left (SHA-256, path), its write log.
struct Start<'a> {
    log: Log,
    from: (&'a str, &'a Path),
    to: (&'a str, &'a Path),
    writes: &'a Path,
    /// The first start of a final image: its whole-card compare is kept.
    first: bool,
}

/// A power-on that ignored the recovery keys ([`Verifier::ignored`]).
struct Ignored {
    /// SHA-256 of the image it left: the recovery starts from it.
    image: String,
    /// Its last write to each sector.
    wrote: Blocks,
    /// It started normally, served a client and changed no partition.
    ok: bool,
    /// It left no sector unreadable.
    readable: bool,
    log: Log,
}

/// The last write to each user-area sector by the run whose simulator log is `log`, from its
/// write log `wlog`, which must be the one the log names and start from image `from`.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
fn start_writes(log: &str, wlog: &Path, from: &str) -> Result<Blocks, String> {
    let w = WriteLog::read(wlog)?;
    let named = write_log_line(log).ok_or("no `emmc-write-log:` line")?;
    if named != (w.lbas.len() as u64, w.sha256.clone()) {
        return Err(format!("write log {} is not this run's", wlog.display()));
    }
    if w.base_sha256 != from {
        return Err(format!(
            "write log {} starts from image {}, not {from}",
            wlog.display(),
            w.base_sha256
        ));
    }
    w.check_areas()?;
    parent_changes(wlog, &w.sha256, &[])
}

/// One boot of a final image, or of the image the boot before it left.
struct Boot {
    log: Log,
    /// It served a client after its normal start, in the session the line names.
    ok: bool,
    /// The image it saved.
    saved: Option<String>,
}

impl Boot {
    /// The boot from image `sha` with the log `p`, and its session `inspect`, bound to it.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-505
    fn read(
        p: &Path,
        inspect: Option<&PathBuf>,
        (sha, fault): (&str, Option<&str>),
    ) -> Result<Self, String> {
        let t = read(p)?;
        let v = check_boot_log(&t, sha, fault).map_err(|e| format!("{}: {e}", p.display()))?;
        let session = match inspect {
            Some(i) => inspect_bound(&read(i)?, &t).map_err(|e| format!("{}: {e}", i.display()))?,
            None => false,
        };
        Ok(Self {
            ok: served(&v) && session,
            saved: emmc_out(&t).map(str::to_string),
            log: (p.to_path_buf(), t),
        })
    }
}

/// The two boots of a final image: their logs (path, text) and whether both counted.
struct Boots {
    logs: Vec<Log>,
    ok: bool,
}

impl Verifier<'_> {
    /// The run `log` (file `p`) modelled the unit as the first run that this reader saw did, the parent's among
    /// them ([`gate::sim_options`]).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-555
    fn same_options(&mut self, p: &Path, log: &str) -> Result<(), String> {
        let got = gate::sim_options(log);
        let want = self.options.get_or_insert_with(|| got.clone());
        if *want == got {
            return Ok(());
        }
        Err(format!(
            "{}: the simulator had other options for the unit than in the sweep's other runs: [{got}], there [{want}]",
            p.display()
        ))
    }

    /// The verdict rules of a cut's `logs` (its recovery's and its boots'): every log names one
    /// through its `run-config:` line, and all logs of the sweep name the same.
    // TRLC-LINKS: REQ-SDK-052
    fn same_rules(&mut self, logs: &[Log]) -> Result<String, String> {
        for (p, l) in logs {
            self.same_options(p, l)?;
            let r = config_value(l, "verdict")
                .filter(|r| r != "-")
                .ok_or(format!(
                    "{}: no verdict rules in its `run-config:` line",
                    p.display()
                ))?;
            match &self.rules {
                None => self.rules = Some(r),
                Some(x) if *x == r => {}
                Some(x) => {
                    return Err(format!(
                        "{}: verdict rules {r}, the sweep's other logs used {x}",
                        p.display()
                    ))
                }
            }
        }
        self.rules.clone().ok_or_else(|| "no verdict rules".into())
    }

    /// A recovery sub-package (`recovery-pkg=`): its SHA-256 and the records its update writes.
    /// Refused unless it is non-empty, every record is byte-identical to the package's (same
    /// version), it writes only records the sweep's update writes, and it holds the cut record
    /// (any record will do for an end-store cut).
    // TRLC-LINKS: REQ-SDK-052
    fn sub_package(&mut self, p: &Path, record: &str) -> Result<(String, Vec<u32>), String> {
        if !self.subs.contains_key(p) {
            let sub = self
                .read_sub_package(p)
                .map_err(|e| format!("recovery-pkg {}: {e}", p.display()))?;
            self.subs.insert(p.to_path_buf(), sub);
        }
        let (sha, recs) = self.subs.get(p).cloned().ok_or("sub-package")?;
        let holds_cut = record == ANY_RECORD || recs.iter().any(|r| r.to_string() == record);
        if !holds_cut {
            return Err(format!(
                "recovery-pkg {} does not hold the cut record {}",
                p.display(),
                record
            ));
        }
        Ok((sha, recs))
    }

    /// The SHA-256 and the records of the sub-package `p` ([`Verifier::sub_package`]).
    // TRLC-LINKS: REQ-SDK-052
    fn read_sub_package(&self, p: &Path) -> Result<(String, Vec<u32>), String> {
        let sub = Package::parse(&std::fs::read(p).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let records = &sub.archive.records;
        let differs = |r: &&hxpkg::Record| self.goal().archive.record(r.index) != Some(*r);
        if let Some(r) = records.iter().find(differs) {
            return Err(format!(
                "record {} is not byte-identical to the package's",
                r.index
            ));
        }
        let recs = scope(&sub, self.with_host);
        if recs.is_empty() || recs.len() != records.len() {
            return Err(
                "needs at least one record, and only records the sweep's update writes".into(),
            );
        }
        Ok((sub.sha256_hex(), recs))
    }

    /// Hash of a final image (a raw image or a delta over the parent's input image), the number
    /// of sectors outside the written partitions that differ from the parent's input image and
    /// are neither the parent's own changes nor allowed ([`crate::untouched::card_diff`], kept
    /// in [`Verifier::cards`]), and whether it holds every record of the package (computed once
    /// per path).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-515, REQ-SDK-516
    fn final_image(
        &mut self,
        img: &Path,
        cut: &Cut<'_>,
        left: (&Blocks, Option<(u64, &[u8; SECTOR])>),
    ) -> Result<(String, usize, bool), String> {
        let base = cut.base;
        let of = if left.0.is_empty() { "" } else { cut.desc };
        let key = (base.to_path_buf(), img.to_path_buf(), of.to_string());
        if let Some(r) = self.finals.get(&key) {
            return Ok(r.clone());
        }
        let (b, i) = self.open_image(img, base)?;
        let sha = i.sha256()?;
        let d = self.card(&b, &i, left)?;
        let r = (
            sha.clone(),
            usize::try_from(d.unexpected.0).unwrap_or(usize::MAX),
            crate::untouched::missing_records_image(&i, self.goal())?.is_empty(),
        );
        self.cards.insert(sha, d);
        self.finals.insert(key, r.clone());
        Ok(r)
    }

    /// The parent's input image `base` (raw) and image `img` (raw, or a delta over `base`: read
    /// as the full image it stands for).
    // TRLC-LINKS: REQ-SDK-052
    fn open_image(&mut self, img: &Path, base: &Path) -> Result<(Image, Image), String> {
        let parent_base = self
            .parent
            .as_ref()
            .filter(|p| p.paths[3] == base)
            .map(|p| p.log.base_sha256.clone());
        let base_sha = match (crate::image::is_delta(img), parent_base) {
            (false, _) => String::new(),
            (true, Some(s)) => s,
            (true, None) => match self.bases.get(base) {
                Some(s) => s.clone(),
                None => sha256_file(base)?,
            },
        };
        let raw = File::open(base).map_err(|e| format!("{}: {e}", base.display()))?;
        Ok((Image::Raw(raw), Image::open(img, (base, &base_sha))?))
    }

    /// Whole-card compare of `i` with the parent's input image `b`; needs the parent run
    /// (its own changes are excused), what the cut left (`left`, [`Verifier::cut_content`]) and
    /// what the recovery's power-on makes of a torn header there
    /// ([`crate::untouched::emptied_flag_header`]).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
    fn card(
        &self,
        b: &Image,
        i: &Image,
        (left, flag_header): (&Blocks, Option<(u64, &[u8; SECTOR])>),
    ) -> Result<crate::untouched::CardDiff, String> {
        let p = self
            .parent
            .as_ref()
            .ok_or("the whole-card compare needs the parent run: a kind=logcut line first")?;
        // the records are compared with the goal's one by one
        let records = scope(self.goal(), self.with_host);
        crate::untouched::card_diff(
            b,
            i,
            &crate::untouched::CardRules {
                records: &records,
                parent: &p.changes,
                cut: left,
                flag_header,
                allowed: &self.allowed,
            },
        )
    }
}

/// What a recovery starts from: the cut image's SHA-256, the record the cut damaged
/// ([`ANY_RECORD`] if none), the descriptor, and the parent's input image.
struct Cut<'a> {
    image: &'a str,
    record: &'a str,
    desc: &'a str,
    base: &'a Path,
    /// The read fault that the recovery has to run with ([`read_error`]).
    fault: Option<&'a str>,
    /// What this card needs if the maker's firmware did the update ([`Verifier::went_as_needed`]).
    needs: Way,
    /// What the cut did to the header of record 1, with record 0 as it was.
    damage: Option<Damage>,
    /// The cut, when it lies in the parent's end phase (the writes after its last record).
    end: Option<&'a Desc>,
}

/// `kind=` of a stage-item line ([`Verifier::stage`]).
pub const STAGE: &str = "stage";

/// A cut that damaged no record: a recovery sub-package may hold any record.
const ANY_RECORD: &str = "-";

/// What a cut's recovery showed.
struct Recovery {
    sim_logs: Vec<String>,
    /// Update-log facts over all recovery updates (complete = the last one's).
    facts: UpdateFacts,
    ok: bool,
    untouched: usize,
    verdict: Option<String>,
    /// A recovery log ran without the DSPs ([`check_dsp`]).
    no_dsp: bool,
    /// The first power-on ignored the keys ([`Verifier::ignored`]).
    keys_ignored: bool,
}

#[cfg(test)]
mod tests;
