// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! The update package: container + compressed archive (spec 01 §1, §2).

use std::io::{Read, Write};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;

use crate::archive::Archive;
use crate::checksum::md5;
use crate::iff::{self, Chunk, Layout};
use crate::literals::*;
use crate::Error;

/// Largest inflated archive accepted, so a hostile file cannot make the reader allocate
/// without bound (the 3.80.0 archive is 0x4ca8a71 bytes; capacity of all partitions is below
/// 2 GiB, spec 09 §2.1).
pub const MAX_ARCHIVE: usize = 0x8000_0000;

/// A parsed package. `compressed` and `layout` are kept so an unchanged package can be
/// written back byte-identically.
#[derive(Clone, Debug)]
pub struct Package {
    pub head: [u8; HEAD_LEN],
    pub dinf: [u8; DINF_LEN],
    pub archive: Archive,
    /// The `data` chunk as read: the zlib stream.
    pub compressed: Vec<u8>,
    /// The inflated archive bytes as read.
    pub archive_bytes: Vec<u8>,
    pub layout: Layout,
}

// TRLC-LINKS: REQ-SDK-040
fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Inflate an RFC 1950 stream, refusing trailing bytes and output above `limit`.
// TRLC-LINKS: REQ-SDK-040
pub fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, Error> {
    let mut d = ZlibDecoder::new(data);
    let mut out = Vec::new();
    (&mut d)
        .take(limit as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| Error::Format(format!("zlib: {e}")))?;
    if out.len() > limit {
        return Err(Error::Format(
            "archive inflates beyond the size limit".into(),
        ));
    }
    if d.total_in() as usize != data.len() {
        return Err(Error::Format(format!(
            "{} bytes after the zlib stream",
            data.len() - d.total_in() as usize
        )));
    }
    Ok(out)
}

// TRLC-LINKS: REQ-SDK-040
pub fn deflate(data: &[u8], level: u32) -> Vec<u8> {
    let mut e = ZlibEncoder::new(Vec::new(), Compression::new(level.min(9)));
    e.write_all(data).expect("in-memory write");
    e.finish().expect("in-memory write")
}

/// How to write the `data` chunk.
#[derive(Clone, Debug)]
pub enum Stream {
    /// Compress with zlib at this level (0–9).
    Level(u32),
    /// Use these compressed bytes; they must inflate to the archive being written.
    Reuse(Vec<u8>),
}

/// The chunks must be HEAD, dinf, data (spec 01 §1); the fixed-size HEAD and dinf bodies.
// TRLC-LINKS: REQ-SDK-040
fn fixed_chunks(chunks: &[Chunk]) -> Result<([u8; HEAD_LEN], [u8; DINF_LEN]), Error> {
    let ids: Vec<[u8; 4]> = chunks.iter().map(|c| c.id).collect();
    if ids != [CHUNK_HEAD, CHUNK_DINF, CHUNK_DATA] {
        return Err(Error::Format(format!(
            "chunk order {:?}, expected HEAD dinf data",
            ids.iter()
                .map(|i| String::from_utf8_lossy(i).into_owned())
                .collect::<Vec<_>>()
        )));
    }
    let head: [u8; HEAD_LEN] = chunks[0].body.as_slice().try_into().map_err(|_| {
        Error::Format(format!(
            "HEAD length {}, expected {HEAD_LEN}",
            chunks[0].body.len()
        ))
    })?;
    let dinf: [u8; DINF_LEN] = chunks[1].body.as_slice().try_into().map_err(|_| {
        Error::Format(format!(
            "dinf length {}, expected {DINF_LEN}",
            chunks[1].body.len()
        ))
    })?;
    Ok((head, dinf))
}

/// Inflate the `data` chunk to the archive size HEAD states and check the MD5 (spec 01 §2).
// TRLC-LINKS: REQ-SDK-040
fn inflate_archive(compressed: &[u8], head: &[u8; HEAD_LEN]) -> Result<Vec<u8>, Error> {
    let stated = be32(head, 0x10) as usize;
    if stated > MAX_ARCHIVE {
        return Err(Error::Format(format!(
            "stated archive size {stated:#x} too large"
        )));
    }
    let archive_bytes = inflate(compressed, stated)?;
    if archive_bytes.len() != stated {
        return Err(Error::Format(format!(
            "data inflates to {:#x} bytes, HEAD says {stated:#x}",
            archive_bytes.len()
        )));
    }
    if md5(&archive_bytes) != head[0x14..0x24] {
        return Err(Error::Format("archive MD5 does not match HEAD".into()));
    }
    Ok(archive_bytes)
}

/// `name` words that differ from their spec 01 constants.
// TRLC-LINKS: REQ-SDK-040
fn const_word_errors(name: &str, bytes: &[u8], consts: &[u32]) -> Vec<String> {
    consts
        .iter()
        .enumerate()
        .filter(|&(i, w)| be32(bytes, 4 * i) != *w)
        .map(|(i, w)| {
            format!(
                "{name} word {i} = {:#010x}, expected {w:#010x}",
                be32(bytes, 4 * i)
            )
        })
        .collect()
}

impl Package {
    /// Parse and check the container, sizes and MD5 (spec 01 §1–§2). Record-level checks are
    /// in [`Package::verify`].
    // TRLC-LINKS: REQ-SDK-040
    // ENGMODEL-LINKS: SM-SDK-PKG-CHECK, TR-PKG-PARSE-OK, TR-PKG-PARSE-FAIL, EVT-PKG-PARSE-OK, EVT-PKG-PARSE-FAIL
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let (chunks, layout) = iff::parse(data)?;
        let (head, dinf) = fixed_chunks(&chunks)?;
        let compressed = chunks[2].body.clone();
        let archive_bytes = inflate_archive(&compressed, &head)?;
        let archive = Archive::parse(&archive_bytes)?;
        Ok(Self {
            head,
            dinf,
            archive,
            compressed,
            archive_bytes,
            layout,
        })
    }

    /// A new package around an archive with the spec 01 §1–§2 constants.
    // TRLC-LINKS: REQ-SDK-040
    pub fn new(archive: Archive) -> Self {
        let archive_bytes = archive.to_bytes();
        let mut p = Self {
            head: [0; HEAD_LEN],
            dinf: [0; DINF_LEN],
            archive,
            compressed: Vec::new(),
            archive_bytes,
            layout: Layout {
                last_unpadded: true,
                trailing: 0,
            },
        };
        p.refresh_head();
        p
    }

    // TRLC-LINKS: REQ-SDK-040
    fn refresh_head(&mut self) {
        let n = self.archive_bytes.len() as u32;
        let mut h = [0u8; HEAD_LEN];
        for (i, w) in HEAD_CONST.iter().enumerate() {
            h[4 * i..4 * i + 4].copy_from_slice(&w.to_be_bytes());
        }
        h[0x10..0x14].copy_from_slice(&n.to_be_bytes());
        h[0x14..0x24].copy_from_slice(&md5(&self.archive_bytes));
        self.head = h;
        let mut d = [0u8; DINF_LEN];
        for (i, w) in DINF_CONST.iter().enumerate() {
            d[4 * i..4 * i + 4].copy_from_slice(&w.to_be_bytes());
        }
        d[12..16].copy_from_slice(&n.to_be_bytes());
        self.dinf = d;
    }

    /// Re-serialise the archive after records changed; updates HEAD/dinf (size, MD5).
    /// Returns true if the archive bytes changed.
    // TRLC-LINKS: REQ-SDK-040
    pub fn commit(&mut self) -> bool {
        let bytes = self.archive.to_bytes();
        if bytes == self.archive_bytes {
            return false;
        }
        self.archive_bytes = bytes;
        self.refresh_head();
        self.compressed.clear();
        true
    }

    /// Serialise. With [`Stream::Reuse`], or when the archive is unchanged since parsing and
    /// `stream` is `None`, the existing compressed bytes are kept (a byte-identical rebuild:
    /// spec 01 §1 notes the vendor deflater output differs from zlib's).
    // TRLC-LINKS: REQ-SDK-040
    pub fn to_bytes(&self, stream: Option<Stream>) -> Result<Vec<u8>, Error> {
        let data = match stream {
            None if !self.compressed.is_empty() => self.compressed.clone(),
            None => deflate(&self.archive_bytes, 9),
            Some(Stream::Level(l)) => deflate(&self.archive_bytes, l),
            Some(Stream::Reuse(c)) => {
                if inflate(&c, MAX_ARCHIVE)? != self.archive_bytes {
                    return Err(Error::Format(
                        "reused compressed stream does not inflate to this archive".into(),
                    ));
                }
                c
            }
        };
        Ok(iff::build(
            &[
                Chunk {
                    id: CHUNK_HEAD,
                    body: self.head.to_vec(),
                },
                Chunk {
                    id: CHUNK_DINF,
                    body: self.dinf.to_vec(),
                },
                Chunk {
                    id: CHUNK_DATA,
                    body: data,
                },
            ],
            !self.layout.last_unpadded,
        ))
    }

    /// All deviations from spec 01 (container constants, sizes, MD5, records).
    // TRLC-LINKS: REQ-SDK-040
    pub fn verify(&self) -> Vec<String> {
        let mut bad = const_word_errors("HEAD", &self.head, &HEAD_CONST);
        if self.head[0x24..].iter().any(|&b| b != 0) {
            bad.push("HEAD 0x24..0x34 not zero".into());
        }
        bad.extend(const_word_errors("dinf", &self.dinf, &DINF_CONST));
        let n = self.archive_bytes.len() as u32;
        if be32(&self.head, 0x10) != n || be32(&self.dinf, 12) != n {
            bad.push("stated archive size differs from the inflated size".into());
        }
        if md5(&self.archive_bytes) != self.head[0x14..0x24] {
            bad.push("archive MD5 mismatch".into());
        }
        if self.layout.trailing != 0 {
            bad.push(format!("{} bytes after the FORM", self.layout.trailing));
        }
        bad.extend(self.archive.check());
        bad
    }

    // TRLC-LINKS: REQ-SDK-040
    /// SHA-256 of the inflated archive: the key of simulator evidence and device
    /// authorizations.
    pub fn sha256_hex(&self) -> String {
        crate::checksum::sha256_hex(&self.archive_bytes)
    }

    // TRLC-LINKS: REQ-SDK-040, REQ-SDK-401
    pub fn md5_hex(&self) -> String {
        self.head[0x14..0x24]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// `<Product>_v<major>.<minor>.<patch>_0x<hex>.hxf` (spec 01 §7; suffix meaning unknown).
// TRLC-LINKS: REQ-SDK-040
pub fn file_name(product: &str, version: u32, suffix_hex: &str) -> Option<String> {
    let (a, b, c) = crate::archive::version_parts(version)?;
    Some(format!("{product}_v{a}.{b}.{c}_0x{suffix_hex}.hxf"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::{Record, RecordHead};

    fn sample() -> Package {
        let recs = (0..3)
            .map(|i| {
                Record::new(
                    RecordHead {
                        index: i,
                        version: 0x0380_0000,
                        kind: KIND_DATA,
                    },
                    vec![i as u8; 4 * (i as usize + 1) + 4],
                )
                .unwrap()
            })
            .collect();
        Package::new(Archive::new(recs))
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn build_parse_verify() {
        let p = sample();
        let b = p.to_bytes(None).unwrap();
        let q = Package::parse(&b).unwrap();
        assert!(q.verify().is_empty(), "{:?}", q.verify());
        assert_eq!(q.archive, p.archive);
        // byte-identical write-back of an unchanged parsed package
        assert_eq!(q.to_bytes(None).unwrap(), b);
        // different level, same archive
        let c = q.to_bytes(Some(Stream::Level(1))).unwrap();
        assert_eq!(Package::parse(&c).unwrap().archive_bytes, q.archive_bytes);
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn detects_md5_and_size() {
        let p = sample();
        let mut b = p.to_bytes(None).unwrap();
        b[12 + 8 + 0x14] ^= 1;
        assert!(Package::parse(&b).is_err());
        let mut b = p.to_bytes(None).unwrap();
        b[12 + 8 + 0x13] ^= 1;
        assert!(Package::parse(&b).is_err());
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn reuse_must_match() {
        let mut p = sample();
        let old = p.to_bytes(None).unwrap();
        let oldp = Package::parse(&old).unwrap();
        p.archive.records[0].image[0] ^= 0xff;
        p.archive.records[0].refresh().unwrap();
        assert!(p.commit());
        assert!(p
            .to_bytes(Some(Stream::Reuse(oldp.compressed.clone())))
            .is_err());
        let q = Package::parse(&p.to_bytes(None).unwrap()).unwrap();
        assert!(q.verify().is_empty());
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn trailing_zlib_garbage_rejected() {
        let mut c = deflate(b"abcd", 9);
        assert_eq!(inflate(&c, 100).unwrap(), b"abcd");
        c.push(0);
        assert!(inflate(&c, 100).is_err());
        assert!(inflate(&deflate(&[0; 1000], 9), 999).is_err());
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn names() {
        assert_eq!(
            file_name("Helix_LT", 0x0380_0000, "1a2b3c4d5").unwrap(),
            "Helix_LT_v3.80.0_0x1a2b3c4d5.hxf"
        );
    }
}
