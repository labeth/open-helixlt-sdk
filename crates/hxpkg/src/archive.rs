// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! The inflated archive and its records (spec 01 §3, §4).

use crate::checksum::{crc32, swap_words, Fletcher};
use crate::literals::*;
use crate::Error;

/// One record. `image` is held in its in-memory (little-endian word) form; the archive stores
/// every word byte-reversed (spec 01 §4, "Byte order of images").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub index: u32,
    pub version: u32,
    pub kind: u32,
    /// Header word +0x0c (4 in every conforming record).
    pub word_0c: u32,
    /// Header word +0x10: (size + 0x200) / 4 = words covered by the Fletcher pair.
    pub word_count: u32,
    /// Header +0x14..+0x1c: the Fletcher pair over header sector + image.
    pub fletcher: [u8; 8],
    /// Header +0x1c..+0x24 (zero).
    pub reserved: [u8; 8],
    pub storage_magic: u32,
    pub version2: u32,
    pub crc: u32,
    pub size: u32,
    /// Header +0x34..+0x224 (zero).
    pub pad: Vec<u8>,
    /// Image, in-memory form.
    pub image: Vec<u8>,
}

// TRLC-LINKS: REQ-SDK-040
fn be32(b: &[u8], o: usize) -> u32 {
    let mut be = [0; 4];
    be.copy_from_slice(&b[o..][..4]);
    u32::from_be_bytes(be)
}

/// The header fields a new record is made with (spec 01 §4): its index, version and kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordHead {
    pub index: u32,
    pub version: u32,
    pub kind: u32,
}

impl Record {
    /// A conforming record `head` for an in-memory image: CRC, size, word count and Fletcher
    /// pair are computed (spec 01 §4, §6).
    // TRLC-LINKS: REQ-SDK-040
    pub fn new(head: RecordHead, image: Vec<u8>) -> Result<Self, Error> {
        let RecordHead {
            index,
            version,
            kind,
        } = head;
        if !image.len().is_multiple_of(4) {
            return Err(Error::Format(format!(
                "record {index}: image length {} is not a multiple of 4",
                image.len()
            )));
        }
        let size = u32::try_from(image.len())
            .ok()
            .filter(|s| *s <= u32::MAX - 0x200)
            .ok_or_else(|| Error::Format(format!("record {index}: image too large")))?;
        let mut r = Record {
            index,
            version,
            kind,
            word_0c: RECORD_WORD_0C,
            word_count: (size + 0x200) / 4,
            fletcher: [0; 8],
            reserved: [0; 8],
            storage_magic: STORAGE_MAGIC,
            version2: version,
            crc: crc32(&image),
            size,
            pad: vec![0; STORAGE_PAD],
            image,
        };
        r.fletcher = r.compute_fletcher().to_record_bytes();
        Ok(r)
    }

    /// The 16-byte storage header as the unit stores it (little-endian, spec 09 §2.1).
    // TRLC-LINKS: REQ-SDK-040
    pub fn storage_header(&self) -> [u8; 16] {
        let mut h = [0u8; 16];
        h[0..4].copy_from_slice(&self.storage_magic.to_le_bytes());
        h[4..8].copy_from_slice(&self.version2.to_le_bytes());
        h[8..12].copy_from_slice(&self.crc.to_le_bytes());
        h[12..16].copy_from_slice(&self.size.to_le_bytes());
        h
    }

    /// The whole partition content as the unit writes it: header sector (storage header +
    /// pad) followed by the image, in-memory form. Its length is `word_count * 4` for a
    /// conforming record.
    // TRLC-LINKS: REQ-SDK-040
    pub fn partition_bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(16 + self.pad.len() + self.image.len());
        v.extend_from_slice(&self.storage_header());
        v.extend_from_slice(&self.pad);
        v.extend_from_slice(&self.image);
        v
    }

    /// Fletcher pair over the storage header, the pad and the image (spec 01 §4, +0x14).
    // TRLC-LINKS: REQ-SDK-040
    pub fn compute_fletcher(&self) -> Fletcher {
        let mut f = Fletcher::new();
        f.update(&self.storage_header());
        if self.pad.iter().all(|&b| b == 0) && self.pad.len().is_multiple_of(4) {
            f.update_zero_words(self.pad.len() / 4);
        } else {
            f.update(&self.pad);
        }
        f.update(&self.image);
        f
    }

    // TRLC-LINKS: REQ-SDK-040
    pub fn stored_fletcher(&self) -> Fletcher {
        Fletcher::from_record_bytes(&self.fletcher)
    }

    /// Recompute every derived field after the image changed.
    // TRLC-LINKS: REQ-SDK-040
    pub fn refresh(&mut self) -> Result<(), Error> {
        let fresh = Record::new(
            RecordHead {
                index: self.index,
                version: self.version,
                kind: self.kind,
            },
            std::mem::take(&mut self.image),
        )?;
        *self = fresh;
        Ok(())
    }

    /// Deviations from spec 01 §4/§6; empty when the record conforms.
    // TRLC-LINKS: REQ-SDK-040
    pub fn check(&self) -> Vec<String> {
        let mut bad = Vec::new();
        self.check_header_words(&mut bad);
        self.check_body(&mut bad);
        let f = self.compute_fletcher();
        if f != self.stored_fletcher() {
            bad.push(format!(
                "Fletcher pair {:08x} {:08x}, header says {:08x} {:08x} (the unit rejects the write)",
                f.a,
                f.b,
                self.stored_fletcher().a,
                self.stored_fletcher().b
            ));
        }
        bad
    }

    /// Header words +0x0c..+0x2c (spec 01 §4).
    // TRLC-LINKS: REQ-SDK-040
    fn check_header_words(&self, bad: &mut Vec<String>) {
        if self.word_0c != RECORD_WORD_0C {
            bad.push(format!("word +0x0c = {}, not 4", self.word_0c));
        }
        if u64::from(self.word_count) * 4 != u64::from(self.size) + 0x200 {
            bad.push("word +0x10 != (size + 0x200) / 4".into());
        }
        if self.reserved != [0; 8] {
            bad.push("+0x1c..+0x24 not zero".into());
        }
        if self.storage_magic != STORAGE_MAGIC {
            bad.push(format!("storage magic {:#010x}", self.storage_magic));
        }
        if self.version2 != self.version {
            bad.push("second version field differs".into());
        }
    }

    /// Size, pad and image against the header (spec 01 §4, §6).
    // TRLC-LINKS: REQ-SDK-040
    fn check_body(&self, bad: &mut Vec<String>) {
        if !self.size.is_multiple_of(4) {
            bad.push("size not a multiple of 4".into());
        }
        if self.size == 0 {
            bad.push("size is 0 (the unit treats the partition as invalid)".into());
        }
        if self.pad.iter().any(|&b| b != 0) {
            bad.push("+0x34..+0x224 not zero".into());
        }
        if self.image.len() as u64 != u64::from(self.size) {
            bad.push("image length differs from size".into());
        } else if crc32(&self.image) != self.crc {
            bad.push(format!(
                "image CRC {:#010x}, header says {:#010x}",
                crc32(&self.image),
                self.crc
            ));
        }
    }

    // TRLC-LINKS: REQ-SDK-040
    fn write_header(&self, out: &mut Vec<u8>) {
        for w in [
            self.index,
            self.version,
            self.kind,
            self.word_0c,
            self.word_count,
        ] {
            out.extend_from_slice(&w.to_be_bytes());
        }
        out.extend_from_slice(&self.fletcher);
        out.extend_from_slice(&self.reserved);
        for w in [self.storage_magic, self.version2, self.crc, self.size] {
            out.extend_from_slice(&w.to_be_bytes());
        }
        out.extend_from_slice(&self.pad);
    }
}

/// The record at `off` in the stored archive `arc` and the offset just past its image.
// TRLC-LINKS: REQ-SDK-040
fn parse_record(arc: &[u8], off: usize) -> Result<(Record, usize), Error> {
    if arc.len() - off < RECORD_HEADER_LEN {
        return Err(Error::Format(format!(
            "truncated record header at {off:#x}"
        )));
    }
    let h = &arc[off..off + RECORD_HEADER_LEN];
    let size = be32(h, 0x30);
    let start = off + RECORD_HEADER_LEN;
    let n = size as usize;
    if n > arc.len() - start {
        return Err(Error::Format(format!(
            "record at {off:#x} (index {}) overruns the archive",
            be32(h, 0)
        )));
    }
    if !n.is_multiple_of(4) {
        return Err(Error::Format(format!(
            "record at {off:#x}: size {n:#x} is not a multiple of 4"
        )));
    }
    let mut fletcher = [0u8; 8];
    fletcher.copy_from_slice(&h[0x14..0x1c]);
    let mut reserved = [0u8; 8];
    reserved.copy_from_slice(&h[0x1c..0x24]);
    let record = Record {
        index: be32(h, 0),
        version: be32(h, 4),
        kind: be32(h, 8),
        word_0c: be32(h, 0x0c),
        word_count: be32(h, 0x10),
        fletcher,
        reserved,
        storage_magic: be32(h, 0x24),
        version2: be32(h, 0x28),
        crc: be32(h, 0x2c),
        size,
        pad: h[0x34..].to_vec(),
        image: swap_words(&arc[start..start + n]),
    };
    Ok((record, start + n))
}

/// The inflated archive: header words and records (spec 01 §3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Archive {
    pub header: [u32; 5],
    pub records: Vec<Record>,
}

impl Archive {
    // TRLC-LINKS: REQ-SDK-040
    pub fn new(records: Vec<Record>) -> Self {
        Self {
            header: ARCHIVE_HEADER,
            records,
        }
    }

    /// Parse an archive. Records are read until the end; the last one must end exactly there
    /// (spec 01 §3).
    // TRLC-LINKS: REQ-SDK-040
    pub fn parse(arc: &[u8]) -> Result<Self, Error> {
        if arc.len() < ARCHIVE_HEADER_LEN || arc[..4] != ARCHIVE_MAGIC {
            return Err(Error::Format("archive magic is not L6IA".into()));
        }
        let mut header = [0u32; 5];
        for (i, h) in header.iter_mut().enumerate() {
            *h = be32(arc, 4 + 4 * i);
        }
        let mut records = Vec::new();
        let mut off = ARCHIVE_HEADER_LEN;
        while off < arc.len() {
            let (record, next) = parse_record(arc, off)?;
            records.push(record);
            off = next;
        }
        Ok(Self { header, records })
    }

    // TRLC-LINKS: REQ-SDK-040
    pub fn to_bytes(&self) -> Vec<u8> {
        let total = ARCHIVE_HEADER_LEN
            + self
                .records
                .iter()
                .map(|r| RECORD_HEADER_LEN + r.image.len())
                .sum::<usize>();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&ARCHIVE_MAGIC);
        for w in self.header {
            out.extend_from_slice(&w.to_be_bytes());
        }
        for r in &self.records {
            r.write_header(&mut out);
            out.extend_from_slice(&swap_words(&r.image));
        }
        out
    }

    // TRLC-LINKS: REQ-SDK-040
    pub fn record(&self, index: u32) -> Option<&Record> {
        self.records.iter().find(|r| r.index == index)
    }

    // TRLC-LINKS: REQ-SDK-040
    pub fn record_mut(&mut self, index: u32) -> Option<&mut Record> {
        self.records.iter_mut().find(|r| r.index == index)
    }

    /// Structural deviations from spec 01 §3–§6.
    // TRLC-LINKS: REQ-SDK-040
    pub fn check(&self) -> Vec<String> {
        let mut bad = Vec::new();
        if self.header != ARCHIVE_HEADER {
            bad.push(format!("archive header words {:x?}", self.header));
        }
        for (pos, r) in self.records.iter().enumerate() {
            if r.index as usize != pos {
                bad.push(format!("record at position {pos} has index {}", r.index));
            }
            bad.extend(
                r.check()
                    .into_iter()
                    .map(|b| format!("record {}: {b}", r.index)),
            );
        }
        let mut versions: Vec<u32> = self
            .records
            .iter()
            .flat_map(|r| [r.version, r.version2])
            .collect();
        versions.sort_unstable();
        versions.dedup();
        if versions.len() > 1 {
            bad.push(format!(
                "version fields differ between records: {:x?} (spec 01 §5: reject)",
                versions
            ));
        }
        bad
    }
}

/// `MMmmpp00` as hex digits (spec 01 §4): 3.80.0 → 0x03800000.
// TRLC-LINKS: REQ-SDK-040
pub fn version_word(major: u32, minor: u32, patch: u32) -> Result<u32, Error> {
    if major > 99 || minor > 99 || patch > 99 {
        return Err(Error::Format("version parts must be 0..=99".into()));
    }
    let bcd = |v: u32| ((v / 10) << 4) | (v % 10);
    Ok((bcd(major) << 24) | (bcd(minor) << 16) | (bcd(patch) << 8))
}

/// Inverse of [`version_word`]; `None` if the word is not of that form.
// TRLC-LINKS: REQ-SDK-040
pub fn version_parts(w: u32) -> Option<(u32, u32, u32)> {
    let dec = |b: u32| {
        let (h, l) = (b >> 4, b & 15);
        (h < 10 && l < 10).then_some(h * 10 + l)
    };
    if w & 0xff != 0 {
        return None;
    }
    Some((dec(w >> 24)?, dec((w >> 16) & 0xff)?, dec((w >> 8) & 0xff)?))
}

/// Parse "3.80.0" into the version word.
// TRLC-LINKS: REQ-SDK-040
pub fn parse_version(s: &str) -> Result<u32, Error> {
    let p: Vec<&str> = s.trim().split('.').collect();
    if p.len() != 3 {
        return Err(Error::Format(format!(
            "version {s:?} is not MAJOR.MINOR.PATCH"
        )));
    }
    let n = |x: &str| {
        x.parse::<u32>()
            .map_err(|_| Error::Format(format!("version {s:?}")))
    };
    version_word(n(p[0])?, n(p[1])?, n(p[2])?)
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn version_words() {
        assert_eq!(version_word(3, 80, 0).unwrap(), 0x0380_0000);
        assert_eq!(parse_version("2.31.0").unwrap(), 0x0231_0000);
        assert!(parse_version("3.80").is_err());
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn version_parts_inverts_version_word() {
        assert_eq!(version_parts(0x0380_0000), Some((3, 80, 0)));
        assert_eq!(version_parts(0x03a0_0000), None);
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn record_roundtrip() {
        let img: Vec<u8> = (0..64u8).collect();
        let r0 = Record::new(
            RecordHead {
                index: 0,
                version: 0x0380_0000,
                kind: KIND_DATA,
            },
            img.clone(),
        )
        .unwrap();
        let r1 = Record::new(
            RecordHead {
                index: 1,
                version: 0x0380_0000,
                kind: KIND_DATA,
            },
            vec![1, 2, 3, 4],
        )
        .unwrap();
        assert!(r0.check().is_empty(), "{:?}", r0.check());
        let a = Archive::new(vec![r0.clone(), r1]);
        let bytes = a.to_bytes();
        assert_eq!(bytes.len(), 0x18 + 2 * 0x224 + 64 + 4);
        // stored form is word swapped
        assert_eq!(&bytes[0x18 + 0x224..0x18 + 0x228], &[3, 2, 1, 0]);
        let b = Archive::parse(&bytes).unwrap();
        assert_eq!(a, b);
        assert!(b.check().is_empty(), "{:?}", b.check());
        assert_eq!(r0.partition_bytes().len(), r0.word_count as usize * 4);
        assert_eq!(Fletcher::of(&r0.partition_bytes()), r0.compute_fletcher());
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn check_finds_damage() {
        let mut r = Record::new(
            RecordHead {
                index: 0,
                version: 0x0380_0000,
                kind: KIND_DATA,
            },
            vec![0; 8],
        )
        .unwrap();
        r.image[0] = 1;
        let c = r.check();
        assert!(c.iter().any(|m| m.contains("CRC")));
        assert!(c.iter().any(|m| m.contains("Fletcher")));
        r.refresh().unwrap();
        assert!(r.check().is_empty());
        let mut a = Archive::new(vec![r.clone(), r]);
        assert!(a.check().iter().any(|m| m.contains("index")));
        a.records[1] = Record::new(
            RecordHead {
                index: 1,
                version: 0x0381_0000,
                kind: KIND_DATA,
            },
            vec![0; 4],
        )
        .unwrap();
        assert!(a.check().iter().any(|m| m.contains("version")));
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn parse_rejects_overrun_and_bad_size() {
        let a = Archive::new(vec![Record::new(
            RecordHead {
                index: 0,
                version: 0,
                kind: KIND_DATA,
            },
            vec![0; 8],
        )
        .unwrap()]);
        let b = a.to_bytes();
        assert!(Archive::parse(&b[..b.len() - 1]).is_err());
        assert!(Archive::parse(&b[..0x18 + 0x100]).is_err());
        let mut c = b.clone();
        c[0x18 + 0x30 + 3] = 7;
        assert!(Archive::parse(&c).is_err());
        assert!(Archive::parse(b"L6IB").is_err());
    }
}
