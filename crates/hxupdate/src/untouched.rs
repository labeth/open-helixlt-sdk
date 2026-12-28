// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Did a power-cut run touch partitions it should not have? Compares the header sector and the
//! data extent of every partition not written (spec 09 §2.1 map) between two raw eMMC images,
//! and the whole card ([`card_diff`]): every sector outside the written partitions that
//! differs, the user-data volumes of spec 09 §2.2 (presets, settings) included.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;

use crate::image::Image;

use hxpkg::partition::{Partition, AUX_A_FIRST, MAP, SECTOR};

/// The data sectors of partition `p` as the gate judges them, `(first, end)`, `end` exclusive:
/// everything the firmware may read or write there ([`Partition::extent`], the space behind the
/// image included), cut off only where a volume that is no partition is known to start.
// TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
pub(crate) fn data_range(p: &Partition) -> (u64, u64) {
    let end = p.data_lba.saturating_add(p.extent());
    if (p.data_lba..end).contains(&AUX_A_FIRST) {
        (p.data_lba, AUX_A_FIRST)
    } else {
        (p.data_lba, end)
    }
}

/// The sector with the two copy headers of the volume that holds the unit's own mark after an
/// update (one slot of four sectors, the slot format of spec 09 §3). Cmd 10 sets the mark; every
/// power-on opens the volume before it looks at the keys (PROTOCOL.md §4).
pub(crate) const FLAG_HEADER: u64 = 0x2A_3677;

/// What a power-on makes of `found` in [`FLAG_HEADER`] when that is no slot: no copy header is
/// valid (CRC-32 over length and sequence, spec 09 §3) and the first is not the empty one (length
/// and CRC 0). The firmware then empties the first header, bytes 0..12, and leaves the rest as it
/// was. `None` in every other state: it writes nothing, or (one valid header) repairs the other
/// copy, which nothing here excuses.
// TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
pub(crate) fn emptied_flag_header(found: &[u8; 512]) -> Option<Box<[u8; 512]>> {
    let (first, rest) = found.split_first_chunk::<12>()?;
    let second = rest.first_chunk::<12>()?;
    let valid = |h: &[u8; 12]| {
        let (body, crc) = h.split_at(8);
        hxpkg::checksum::crc32(body).to_le_bytes() == *crc
    };
    let [l0, l1, l2, l3, _, _, _, _, crc @ ..] = first;
    let empty = [l0, l1, l2, l3].iter().all(|b| **b == 0) && *crc == [0; 4];
    if valid(first) || valid(second) || empty {
        return None;
    }
    let mut out = Box::new(*found);
    out.first_chunk_mut::<12>()?.fill(0);
    Some(out)
}

/// Partitions (record indices) whose sectors differ between `parent` and `result`, ignoring
/// the partitions in `written`.
// ENGMODEL-LINKS: IF-SDK-UPD-EMMC-IMAGE, DO-SDK-UPD-EMMC-IMAGE, FLOW-SDK-UPD-QUALIFY
// TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
pub fn changed(parent: &Path, result: &Path, written: &[u32]) -> Result<Vec<u32>, String> {
    let open = |p: &Path| File::open(p).map_err(|e| format!("{}: {e}", p.display()));
    changed_images(
        &Image::Raw(open(parent)?),
        &Image::Raw(open(result)?),
        written,
    )
}

/// [`changed`] for images that may be deltas ([`Image`]).
// TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
pub fn changed_images(a: &Image, b: &Image, written: &[u32]) -> Result<Vec<u32>, String> {
    let files = Pair { a, b };
    let mut out = Vec::new();
    for p in MAP.iter().filter(|p| !written.contains(&p.record)) {
        let (first, end) = data_range(p);
        let ranges = [(p.header_lba, 1), (first, end.saturating_sub(first))];
        if !files.same_ranges(&ranges)? {
            out.push(p.record);
        }
    }
    Ok(out)
}

/// What a whole-card compare may excuse outside the written partitions.
#[derive(Clone, Copy, Debug)]
pub struct CardRules<'a> {
    /// The partitions (record indices) the update writes: changes inside them are image-check's
    /// business (spec 09 §2.1 header sector and data extent).
    pub records: &'a [u32],
    /// The parent run's own changes: the last block it wrote to each sector outside the
    /// written partitions. A sector that differs and holds exactly that block is the update's
    /// documented end state.
    pub parent: &'a BTreeMap<u64, Box<[u8; 512]>>,
    /// What one cut left (and a normal start before its recovery wrote): sectors outside the
    /// partitions with their exact content. Without cmd 10 a recovery does not write them again.
    pub cut: &'a BTreeMap<u64, Box<[u8; 512]>>,
    /// For the final image of a recovery from a cut that tore [`FLAG_HEADER`]: that sector and
    /// exactly what the recovery's power-on makes of the cut's content ([`emptied_flag_header`]).
    pub flag_header: Option<(u64, &'a [u8; 512])>,
    /// Sector ranges (first, last, inclusive) the gate was told to accept (`--allow-changed`).
    pub allowed: &'a [(u64, u64)],
}

/// Sectors kept per class in a [`CardDiff`] (the counts are exact).
pub const CARD_LIST: usize = 32;

/// How a final image differs from the base image over the whole card.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardDiff {
    /// Differing sectors inside the written partitions.
    pub in_records: u64,
    /// Differing sectors that hold the parent run's last write there.
    pub parent: Vec<u64>,
    /// Differing sectors that still hold exactly what the cut left there (count, first
    /// [`CARD_LIST`]).
    pub cut: (u64, Vec<u64>),
    /// The sector [`FLAG_HEADER`], if it differs and holds exactly the cut's content with its
    /// first copy header emptied by the recovery's power-on ([`CardRules::flag_header`]).
    pub flag_emptied: Option<u64>,
    /// Differing sectors on the allow-list (count, first [`CARD_LIST`]).
    pub allowed: (u64, Vec<u64>),
    /// Every other differing sector (count, first [`CARD_LIST`]): a stray write. Any differing
    /// sector of a partition the update does not write is one, whatever it holds.
    pub unexpected: (u64, Vec<u64>),
}

impl CardDiff {
    /// One line for the owner: what differs outside the written partitions.
    // TRLC-LINKS: REQ-SDK-515
    pub fn describe(&self) -> String {
        let list = |v: &[u64], n: u64| {
            let mut s: Vec<String> = v.iter().map(|x| format!("{x:#x}")).collect();
            if n > v.len() as u64 {
                s.push(format!("+{}", n.saturating_sub(v.len() as u64)));
            }
            if s.is_empty() {
                "-".into()
            } else {
                s.join(",")
            }
        };
        format!(
            "parent={} cut={} flag-emptied={} allowed={} unexpected={}",
            list(&self.parent, self.parent.len() as u64),
            list(&self.cut.1, self.cut.0),
            list(
                self.flag_emptied.as_slice(),
                u64::from(self.flag_emptied.is_some())
            ),
            list(&self.allowed.1, self.allowed.0),
            list(&self.unexpected.1, self.unexpected.0)
        )
    }
}

/// The sector lies in a written partition: its header sector, or its data ([`data_range`]) where
/// that is no partition's header sector (record 12's extent reaches record 11's header, spec 09 §2.1).
// TRLC-LINKS: REQ-SDK-515
pub(crate) fn in_written(records: &[u32], lba: u64) -> bool {
    let header = |l: u64| MAP.iter().any(|p| p.header_lba == l);
    MAP.iter().filter(|p| records.contains(&p.record)).any(|p| {
        let (first, end) = data_range(p);
        lba == p.header_lba || (!header(lba) && (first..end).contains(&lba))
    })
}

/// The sector lies in some partition ([`in_written`] over the whole map).
// TRLC-LINKS: REQ-SDK-515
pub fn in_any_partition(lba: u64) -> bool {
    in_written(&MAP.map(|p| p.record), lba)
}

/// Compare `b` with the base image `a` over the whole card (the longer of the two; past an
/// image's end it reads as zeros) and sort every differing sector by `rules`. `a` is the raw
/// base image; `b` may be a delta, which must be over `a`'s file (only its listed sectors and
/// any length difference are read then).
// ENGMODEL-LINKS: IF-SDK-UPD-EMMC-IMAGE, DO-SDK-UPD-EMMC-IMAGE, FLOW-SDK-UPD-QUALIFY
// TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
pub fn card_diff(a: &Image, b: &Image, rules: &CardRules<'_>) -> Result<CardDiff, String> {
    let mut d = CardDiff::default();
    let mut take = |lba: u64, sector: &[u8]| d.take(rules, lba, sector);
    let (alen, blen) = (a.byte_len()?, b.byte_len()?);
    let (lo, hi) = (alen.min(blen), alen.max(blen));
    let from = match b.delta_sectors() {
        Some(listed) => {
            let lo_sec = lo / SECTOR;
            diff_sectors(
                (a, b),
                listed.into_iter().filter(|l| *l < lo_sec),
                &mut take,
            )?;
            lo_sec.saturating_mul(SECTOR)
        }
        None => 0,
    };
    diff_range((a, b), from..hi, &mut take)?;
    Ok(d)
}

impl CardDiff {
    /// Sort the sector `lba`, which holds `sector` now, by `rules`.
    // TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
    fn take(&mut self, rules: &CardRules<'_>, lba: u64, sector: &[u8]) {
        if in_written(rules.records, lba) {
            self.in_records = self.in_records.saturating_add(1);
        } else if in_any_partition(lba) {
            keep(&mut self.unexpected, lba);
        } else {
            self.take_outside(rules, lba, sector);
        }
    }

    /// [`CardDiff::take`] for a sector outside the partitions.
    // TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
    fn take_outside(&mut self, rules: &CardRules<'_>, lba: u64, sector: &[u8]) {
        let holds =
            |m: &BTreeMap<u64, Box<[u8; 512]>>| m.get(&lba).is_some_and(|p| p.as_slice() == sector);
        let is_flag = |(l, f): (u64, &[u8; 512])| l == lba && f == sector;
        if holds(rules.parent) {
            self.parent.push(lba);
        } else if holds(rules.cut) {
            keep(&mut self.cut, lba);
        } else if rules.flag_header.is_some_and(is_flag) {
            self.flag_emptied = Some(lba);
        } else if rules.allowed.iter().any(|(f, l)| (*f..=*l).contains(&lba)) {
            keep(&mut self.allowed, lba);
        } else {
            keep(&mut self.unexpected, lba);
        }
    }
}

/// Count sector `lba` in `c`, and list it while the list is short.
// TRLC-LINKS: REQ-SDK-515
fn keep(c: &mut (u64, Vec<u64>), lba: u64) {
    c.0 = c.0.saturating_add(1);
    if c.1.len() < CARD_LIST {
        c.1.push(lba);
    }
}

/// The sectors in which `b` differs from `a`, with `b`'s content. Both are the parent's input
/// image or deltas over it, or raw images: between two deltas only their listed sectors are read.
// TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
pub fn changed_sectors(a: &Image, b: &Image) -> Result<BTreeMap<u64, Box<[u8; 512]>>, String> {
    let mut out = BTreeMap::new();
    let mut take = |lba: u64, sector: &[u8]| {
        let mut s = Box::new([0u8; 512]);
        if let Some(d) = s.get_mut(..sector.len()) {
            d.copy_from_slice(sector);
        }
        out.insert(lba, s);
    };
    let (alen, blen) = (a.byte_len()?, b.byte_len()?);
    match (a.delta_sectors(), b.delta_sectors()) {
        (Some(x), Some(y)) if alen == blen => {
            let both: std::collections::BTreeSet<u64> = x.into_iter().chain(y).collect();
            diff_sectors((a, b), both, &mut take)?;
        }
        _ => diff_range((a, b), 0..alen.max(blen), &mut take)?,
    }
    Ok(out)
}

/// The first sector of `want` that `img` does not hold with that content.
// TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
pub fn missing_sector(
    img: &Image,
    want: &BTreeMap<u64, Box<[u8; 512]>>,
) -> Result<Option<u64>, String> {
    let mut got = [0u8; 512];
    for (lba, w) in want {
        img.read_at(lba.checked_mul(SECTOR).ok_or("offset overflow")?, &mut got)?;
        if got != **w {
            return Ok(Some(*lba));
        }
    }
    Ok(None)
}

/// Every sector of `lbas` in which the two images differ, with the second one's content.
// TRLC-LINKS: REQ-SDK-515
fn diff_sectors(
    (a, b): (&Image, &Image),
    lbas: impl IntoIterator<Item = u64>,
    take: &mut impl FnMut(u64, &[u8]),
) -> Result<(), String> {
    let (mut x, mut y) = ([0u8; 512], [0u8; 512]);
    for lba in lbas {
        let off = lba.checked_mul(SECTOR).ok_or("offset overflow")?;
        a.read_at(off, &mut x)?;
        b.read_at(off, &mut y)?;
        if x != y {
            take(lba, &y);
        }
    }
    Ok(())
}

/// Every differing sector of the `bytes` of two images (from a sector's start), 1 MiB at a time,
/// with the second one's content.
// TRLC-LINKS: REQ-SDK-515
fn diff_range(
    (a, b): (&Image, &Image),
    bytes: std::ops::Range<u64>,
    take: &mut impl FnMut(u64, &[u8]),
) -> Result<(), String> {
    let mut x = vec![0u8; 1 << 20];
    let mut y = vec![0u8; 1 << 20];
    let mut off = bytes.start;
    while off < bytes.end {
        let left = bytes.end.saturating_sub(off).min(1 << 20);
        let n = usize::try_from(left).map_err(|e| e.to_string())?;
        let n = n.next_multiple_of(SECTOR as usize).min(1 << 20);
        let (xa, yb) = (
            x.get_mut(..n).ok_or("buffer")?,
            y.get_mut(..n).ok_or("buffer")?,
        );
        a.read_at(off, xa)?;
        b.read_at(off, yb)?;
        let sectors = (off / SECTOR..).zip(xa.chunks(512).zip(yb.chunks(512)));
        for (lba, (_, now)) in sectors.filter(|(_, (was, now))| was != now) {
            take(lba, now);
        }
        off = off.saturating_add(n as u64);
    }
    Ok(())
}

/// Parse an allow-list (`--allow-changed`): one sector or inclusive range per line,
/// `0xFIRST` or `0xFIRST-0xLAST` (hexadecimal), `#` starts a comment.
// TRLC-LINKS: REQ-SDK-515
pub fn parse_allow_list(text: &str) -> Result<Vec<(u64, u64)>, String> {
    let hex = |w: &str| {
        w.strip_prefix("0x")
            .and_then(|h| u64::from_str_radix(h, 16).ok())
            .ok_or(format!("{w}: a sector is 0xHEX"))
    };
    let mut v = Vec::new();
    for (ln, raw) in (1usize..).zip(text.lines()) {
        let l = raw.split('#').next().unwrap_or("").trim();
        if l.is_empty() {
            continue;
        }
        let (f, t) = l.split_once('-').unwrap_or((l, l));
        let (f, t) = (
            hex(f.trim()).map_err(|e| format!("line {ln}: {e}"))?,
            hex(t.trim()).map_err(|e| format!("line {ln}: {e}"))?,
        );
        if t < f {
            return Err(format!("line {ln}: {l}: last before first"));
        }
        v.push((f, t));
    }
    Ok(v)
}

/// Records of `pkg` that a raw eMMC image does not hold exactly as the unit stores them
/// (storage header, pad and image from the record's header sector on). Host side, no cmd 4.
// ENGMODEL-LINKS: IF-SDK-UPD-EMMC-IMAGE, DO-SDK-UPD-EMMC-IMAGE
// TRLC-LINKS: REQ-SDK-516
pub fn missing_records(image: &Path, pkg: &hxpkg::Package) -> Result<Vec<u32>, String> {
    let f = File::open(image).map_err(|e| format!("{}: {e}", image.display()))?;
    missing_records_image(&Image::Raw(f), pkg)
}

/// [`missing_records`] for an image that may be a delta ([`Image`]).
// TRLC-LINKS: REQ-SDK-516
pub fn missing_records_image(img: &Image, pkg: &hxpkg::Package) -> Result<Vec<u32>, String> {
    let mut out = Vec::new();
    for r in &pkg.archive.records {
        let p = hxpkg::partition::for_record(r.index).ok_or("record index beyond the map")?;
        let want = r.partition_bytes();
        let start = p.header_lba.checked_mul(SECTOR).ok_or("offset overflow")?;
        if !holds_bytes(img, start, &want)? {
            out.push(r.index);
        }
    }
    Ok(out)
}

/// Whether `img`, read from `start`, holds `want` (compared 1 MiB at a time).
// TRLC-LINKS: REQ-SDK-516
fn holds_bytes(img: &Image, start: u64, want: &[u8]) -> Result<bool, String> {
    let mut got = vec![0u8; 1 << 20];
    let mut off = start;
    for part in want.chunks(1 << 20) {
        let buf = got.get_mut(..part.len()).ok_or("buffer")?;
        img.read_at(off, buf)?;
        if buf != part {
            return Ok(false);
        }
        off = off.saturating_add(part.len() as u64);
    }
    Ok(true)
}

/// The two images compared.
struct Pair<'a> {
    a: &'a Image,
    b: &'a Image,
}

impl Pair<'_> {
    /// Whether every `(lba, sectors)` range is the same in both images (stops at the first
    /// difference).
    // TRLC-LINKS: REQ-SDK-515
    fn same_ranges(&self, ranges: &[(u64, u64)]) -> Result<bool, String> {
        for &(lba, n) in ranges {
            if !self.same_range(lba, n)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // TRLC-LINKS: REQ-SDK-515
    fn same_range(&self, lba: u64, sectors: u64) -> Result<bool, String> {
        let mut off = lba.checked_mul(SECTOR).ok_or("offset overflow")?;
        let mut left = sectors.checked_mul(SECTOR).ok_or("length overflow")?;
        let mut x = vec![0u8; 1 << 20];
        let mut y = vec![0u8; 1 << 20];
        while left > 0 {
            let n = usize::try_from(left.min(1 << 20)).map_err(|e| e.to_string())?;
            let (xa, yb) = (
                x.get_mut(..n).ok_or("buffer")?,
                y.get_mut(..n).ok_or("buffer")?,
            );
            // a short image reads as zeros past its end (unwritten sectors)
            self.a.read_at(off, xa)?;
            self.b.read_at(off, yb)?;
            if xa != yb {
                return Ok(false);
            }
            left = left.saturating_sub(n as u64);
            off = off.saturating_add(n as u64);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};
    use std::path::PathBuf;

    fn img(name: &str, edits: &[(u64, u8)]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("hxu-untouched-{}-{name}", std::process::id()));
        let mut f = File::create(&p).unwrap();
        let end = MAP
            .iter()
            .map(|m| (m.data_lba + m.extent()) * SECTOR)
            .max()
            .unwrap();
        f.set_len(end).unwrap(); // sparse
        for (off, v) in edits {
            f.seek(SeekFrom::Start(*off)).unwrap();
            f.write_all(&[*v]).unwrap();
        }
        p
    }

    // TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
    #[test]
    fn finds_writes_outside_the_written_partitions() {
        let p5 = hxpkg::partition::for_record(5).unwrap();
        let p2 = hxpkg::partition::for_record(2).unwrap();
        let p9 = hxpkg::partition::for_record(9).unwrap();
        let parent = img("parent", &[]);
        let same = img(
            "same",
            &[(p2.data_lba * SECTOR + 7, 1), (p2.header_lba * SECTOR, 9)],
        );
        assert_eq!(changed(&parent, &same, &[2, 6]).unwrap(), Vec::<u32>::new());
        let stray = img(
            "stray",
            &[(p5.data_lba * SECTOR + 4096, 1), (p2.data_lba * SECTOR, 1)],
        );
        assert_eq!(changed(&parent, &stray, &[2, 6]).unwrap(), vec![5]);
        // record 9's read extent (0x8000 sectors) is checked past its capacity
        let tail = (p9.data_lba + p9.capacity + 1) * SECTOR;
        let late = img("late", &[(tail, 1)]);
        assert_eq!(changed(&parent, &late, &[2, 6]).unwrap(), vec![9]);
        for p in [parent, same, stray, late] {
            let _ = std::fs::remove_file(p);
        }
    }

    /// First sector of the preset sources (spec 09 §2.2), a user volume beyond every partition
    /// map range the per-partition compare reads.
    const PRESET: u64 = 0x09_F1C8;
    /// Record 1's last sector, one the parent wrote itself, and the first of an allowed range.
    const STRAY: u64 = 0x8004;
    const OWN: u64 = 0x8005;
    const ALLOWED: u64 = 0x1_DA90;

    /// The first data sector of record 2.
    fn data2() -> u64 {
        hxpkg::partition::for_record(2).unwrap().data_lba
    }

    /// Two images `name-…` that differ in record 2, [`STRAY`], [`OWN`], [`ALLOWED`] and
    /// [`PRESET`]; removed when dropped.
    struct Cards([PathBuf; 2]);

    impl Cards {
        fn new(name: &str) -> Self {
            let edits = [
                (data2().saturating_mul(SECTOR).saturating_add(3), 1),
                (STRAY * SECTOR, 1),
                (OWN * SECTOR, 7),
                (ALLOWED * SECTOR + 9, 1),
                (PRESET * SECTOR + 100, 1),
            ];
            Self([
                img(&format!("{name}-parent"), &[]),
                img(&format!("{name}-final"), &edits),
            ])
        }

        fn open(&self) -> [Image; 2] {
            self.0
                .each_ref()
                .map(|p| Image::Raw(File::open(p).unwrap()))
        }

        fn diff(&self, rules: &CardRules<'_>) -> CardDiff {
            let [parent, fin] = self.open();
            card_diff(&parent, &fin, rules).unwrap()
        }
    }

    impl Drop for Cards {
        fn drop(&mut self) {
            for p in &self.0 {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    /// Sector `lba` holding `byte` where [`Cards`] changed it.
    fn sector(lba: u64, byte: u8) -> BTreeMap<u64, Box<[u8; 512]>> {
        let mut b = Box::new([0u8; 512]);
        b[if lba == PRESET { 100 } else { 0 }] = byte;
        BTreeMap::from([(lba, b)])
    }

    /// Record 2 written, `parent` and `cut` known, a range from [`ALLOWED`] allowed.
    fn rules<'a>(
        parent: &'a BTreeMap<u64, Box<[u8; 512]>>,
        cut: &'a BTreeMap<u64, Box<[u8; 512]>>,
    ) -> CardRules<'a> {
        CardRules {
            records: &[2],
            parent,
            cut,
            flag_header: None,
            allowed: &[(ALLOWED, ALLOWED + 3)],
        }
    }

    // TRLC-LINKS: REQ-SDK-515
    /// The whole card: a change in a user volume is found; the written partitions, the parent's
    /// own last write and allowed ranges are sorted out (delta images: the log-cut oracle tests).
    #[test]
    fn card_diff_sorts_every_changed_sector() {
        let cards = Cards::new("card");
        let (mine, none) = (sector(OWN, 7), BTreeMap::new());
        let d = cards.diff(&rules(&mine, &none));
        assert_eq!((d.in_records, &d.parent), (1, &vec![OWN]));
        assert_eq!(d.allowed, (1, vec![ALLOWED]));
        assert_eq!(d.unexpected, (2, vec![STRAY, PRESET]));
        assert_eq!(
            d.describe(),
            format!(
                "parent={OWN:#x} cut=- flag-emptied=- allowed={ALLOWED:#x} \
                 unexpected={STRAY:#x},{PRESET:#x}"
            )
        );
        // the parent's sector with other content is a stray write
        let other = sector(OWN, 8);
        assert_eq!(cards.diff(&rules(&other, &none)).unexpected.0, 3);
        let [parent, fin] = cards.open();
        let c = changed_sectors(&parent, &fin).unwrap();
        let lbas: Vec<u64> = c.keys().copied().collect();
        assert_eq!(lbas, [STRAY, OWN, data2(), ALLOWED, PRESET]);
        assert_eq!(c[&OWN][0], 7);
    }

    // TRLC-LINKS: REQ-SDK-515
    /// What the cut left in a sector, exactly, is known; in a partition nothing excuses a
    /// change.
    #[test]
    fn card_diff_knows_what_the_cut_left() {
        let cards = Cards::new("card-cut");
        let (mine, none) = (sector(OWN, 7), BTreeMap::new());
        let d = cards.diff(&rules(&mine, &sector(PRESET, 1)));
        assert_eq!((d.cut, d.unexpected), ((1, vec![PRESET]), (1, vec![STRAY])));
        for cut in [sector(PRESET, 2), sector(STRAY, 1)] {
            assert_eq!(cards.diff(&rules(&mine, &cut)).unexpected.0, 2, "{cut:?}");
        }
        let d = cards.diff(&CardRules {
            records: &[4],
            allowed: &[(data2(), data2())],
            ..rules(&mine, &none)
        });
        assert!(d.unexpected.1.contains(&data2()), "{d:?}");
        assert!(in_any_partition(data2()) && !in_any_partition(PRESET));
    }

    // TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
    /// Record 14's judged data ends where auxiliary volume A starts (spec 09 §2.1, §2.2); every
    /// other partition keeps its whole extent, record 14's own space behind its image too.
    #[test]
    fn record_14_ends_before_auxiliary_volume_a() {
        let p14 = hxpkg::partition::for_record(14).unwrap();
        assert_eq!(data_range(p14), (p14.data_lba, 0x22_174A));
        assert_eq!(p14.data_lba + p14.extent(), 0x22_174E);
        for p in MAP.iter().filter(|p| p.record != 14) {
            let whole = (p.data_lba, p.data_lba + p.extent());
            assert_eq!(data_range(p), whole, "record {}", p.record);
        }
        let last = 0x22_1749u64;
        let aux = 0x22_174A..=0x22_174Du64;
        assert!(in_any_partition(last) && in_written(&[14], last));
        assert!(!aux.clone().any(in_any_partition));
        let parent = img("aux-parent", &[]);
        let open = |p: &Path| Image::Raw(File::open(p).unwrap());
        let none = BTreeMap::new();
        let rules = |records: &'static [u32]| CardRules {
            records,
            parent: &none,
            cut: &none,
            flag_header: None,
            allowed: &[],
        };
        // the last sector of record 14: a changed partition, whatever the image's length
        let tail = img("aux-tail", &[(last * SECTOR, 1)]);
        assert_eq!(changed(&parent, &tail, &[2]).unwrap(), vec![14]);
        let d = card_diff(&open(&parent), &open(&tail), &rules(&[2])).unwrap();
        assert_eq!(d.unexpected, (1, vec![last]));
        // the four sectors of volume A: found and named, not charged to record 14, and not
        // excused by writing record 14 either
        let edits: Vec<(u64, u8)> = aux.clone().map(|l| (l * SECTOR + 9, 1)).collect();
        let vol = img("aux-vol", &edits);
        assert_eq!(changed(&parent, &vol, &[2]).unwrap(), Vec::<u32>::new());
        for records in [&[2u32][..], &[14]] {
            let records: &'static [u32] = Box::leak(records.to_vec().into_boxed_slice());
            let d = card_diff(&open(&parent), &open(&vol), &rules(records)).unwrap();
            assert_eq!(d.unexpected, (4, aux.clone().collect()), "{records:?}");
            assert_eq!(d.in_records, 0);
        }
        // record 12's extent reaches record 11's header, which stays record 11's
        let p11 = hxpkg::partition::for_record(11).unwrap();
        assert!(!in_written(&[12], p11.header_lba) && in_written(&[11], p11.header_lba));
        assert!(in_written(&[12], p11.header_lba - 1));
        for p in [parent, tail, vol] {
            let _ = std::fs::remove_file(p);
        }
    }

    /// A copy header (spec 09 §3): length, sequence, CRC-32 over both.
    fn header(len: u32, seq: u32) -> [u8; 12] {
        let mut h = [0u8; 12];
        h[..4].copy_from_slice(&len.to_le_bytes());
        h[4..8].copy_from_slice(&seq.to_le_bytes());
        let crc = hxpkg::checksum::crc32(&h[..8]);
        h[8..].copy_from_slice(&crc.to_le_bytes());
        h
    }

    // TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
    /// The power-on empties the first copy header of the mark's volume only if neither header is
    /// valid and the first is not empty already; it changes nothing else.
    #[test]
    fn a_power_on_empties_only_a_torn_flag_header() {
        let mut torn = [0xA5u8; 512];
        let out = emptied_flag_header(&torn).unwrap();
        assert_eq!((&out[..12], &out[12..]), (&[0u8; 12][..], &torn[12..]));
        // the sequence alone makes no header; a length or a CRC does
        for (at, some) in [(0, true), (3, true), (4, false), (7, false), (8, true)] {
            let mut s = torn;
            s[..12].fill(0);
            s[at] = 1;
            assert_eq!(emptied_flag_header(&s).is_some(), some, "byte {at}");
        }
        // a valid header, the first or the second, one of an empty slot included
        for (at, h) in [(0, header(4, 1)), (12, header(4, 1)), (12, header(0, 2))] {
            let mut s = torn;
            s[at..at + 12].copy_from_slice(&h);
            assert_eq!(emptied_flag_header(&s), None, "header at {at}");
            s[at + 8] ^= 1;
            assert!(emptied_flag_header(&s).is_some(), "broken header at {at}");
        }
        torn[..24].fill(0);
        assert_eq!(emptied_flag_header(&torn), None, "empty headers");
    }

    // TRLC-LINKS: REQ-SDK-515, REQ-SDK-052
    /// The emptied header is its own class, in its one sector only and with its one content.
    #[test]
    fn card_diff_names_the_emptied_flag_header() {
        let at = FLAG_HEADER * SECTOR;
        let parent = img("flag-parent", &[]);
        let fin = img("flag-final", &[(at + 12, 9), (at + SECTOR + 12, 9)]);
        let open = |p: &Path| Image::Raw(File::open(p).unwrap());
        let none = BTreeMap::new();
        let mut want = [0u8; 512];
        want[12] = 9;
        let diff = |flag_header| {
            let rules = CardRules {
                records: &[2],
                parent: &none,
                cut: &none,
                flag_header,
                allowed: &[],
            };
            card_diff(&open(&parent), &open(&fin), &rules).unwrap()
        };
        let d = diff(Some((FLAG_HEADER, &want)));
        assert_eq!(d.flag_emptied, Some(FLAG_HEADER));
        assert_eq!(d.unexpected, (1, vec![FLAG_HEADER + 1]));
        assert_eq!(
            d.describe(),
            "parent=- cut=- flag-emptied=0x2a3677 allowed=- unexpected=0x2a3678"
        );
        let mut other = want;
        other[511] = 1;
        for rule in [None, Some((FLAG_HEADER, &other))] {
            let d = diff(rule);
            assert_eq!((d.flag_emptied, d.unexpected.0), (None, 2));
        }
        for p in [parent, fin] {
            let _ = std::fs::remove_file(p);
        }
    }

    // TRLC-LINKS: REQ-SDK-515
    #[test]
    fn allow_lists_parse() {
        let v = parse_allow_list("# reviewed\n0x9f1c8\n0x10-0x1f # range\n\n").unwrap();
        assert_eq!(v, vec![(0x9f1c8, 0x9f1c8), (0x10, 0x1f)]);
        for bad in ["9f1c8", "0x20-0x10", "0xzz", "0x1-"] {
            assert!(parse_allow_list(bad).is_err(), "{bad}");
        }
    }
}
