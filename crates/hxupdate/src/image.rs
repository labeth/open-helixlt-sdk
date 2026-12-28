// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! eMMC images as the gate reads them: a raw image file, or an image delta over a base image
//! (the simulator's `--emmc-out-delta`, format version 1 in its user guide §8a: a 128-byte header
//! with magic `HXDELT1\n`, then `u64 sector index + 512 data bytes` per sector, ascending).
//!
//! A delta stands for its full logical image: the base file's bytes (zero beyond its end) with
//! the delta's sectors in place, `image length` bytes long. Its SHA-256 is that image's, the
//! same value a materialised file has, so a delta's hash compares with the simulator's
//! `emmc-out:` lines exactly like a raw image's.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
#[cfg(unix)]
use std::os::unix::fs::FileExt;
#[cfg(windows)]
use std::os::windows::fs::FileExt;
use std::path::Path;

use sha2::{Digest as _, Sha256};

/// Delta file magic.
pub const DELTA_MAGIC: [u8; 8] = *b"HXDELT1\n";
/// Delta format version this reader takes.
pub const DELTA_VERSION: u32 = 1;
/// Delta header bytes.
pub const DELTA_HEADER: usize = 128;
/// Sector bytes.
const SECTOR: u64 = 512;

/// A raw image, or a base image plus a delta.
#[derive(Debug)]
pub enum Image {
    Raw(File),
    Delta {
        base: File,
        base_len: u64,
        len: u64,
        sectors: Sectors,
    },
}

/// Whether the file is an image delta (starts with [`DELTA_MAGIC`]).
// TRLC-LINKS: REQ-SDK-052
pub fn is_delta(p: &Path) -> bool {
    let mut m = [0u8; 8];
    File::open(p).and_then(|mut f| f.read_exact(&mut m)).is_ok() && m == DELTA_MAGIC
}

// TRLC-LINKS: REQ-SDK-052
fn le64(h: &[u8], o: usize) -> Result<u64, String> {
    let b = h.get(o..o.saturating_add(8)).ok_or("delta header")?;
    Ok(u64::from_le_bytes(
        b.try_into().map_err(|_| "delta header")?,
    ))
}

// TRLC-LINKS: REQ-SDK-052
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Sectors by index.
type Sectors = BTreeMap<u64, Box<[u8; 512]>>;

/// What a delta's header says: the length of its image and of its base, and how many sectors
/// follow.
struct Head {
    len: u64,
    base_len: u64,
    n: u64,
}

impl Head {
    /// The header `h` of a delta, which must be of this reader's version and against `base`.
    // TRLC-LINKS: REQ-SDK-052
    fn read(h: &[u8; DELTA_HEADER], base: (&Path, &str)) -> Result<Self, String> {
        let ver = le64(h, 8)?;
        if ver != u64::from(DELTA_VERSION) | (SECTOR << 32) {
            return Err(format!(
                "delta version/sector size {ver:#x} (this reader takes version {DELTA_VERSION}, \
                 512-byte sectors)"
            ));
        }
        let base_sha = hex(h.get(16..48).ok_or("delta header")?);
        if base_sha != base.1 {
            return Err(format!(
                "a delta against base {base_sha}, not {} ({})",
                base.0.display(),
                base.1
            ));
        }
        Ok(Self {
            len: le64(h, 80)?,
            base_len: le64(h, 88)?,
            n: le64(h, 96)?,
        })
    }
}

/// The `n` sectors of a delta, ascending, for an image of `len` bytes.
// TRLC-LINKS: REQ-SDK-052
fn read_sectors(r: &mut impl Read, n: u64, len: u64) -> Result<Sectors, String> {
    let mut sectors = Sectors::new();
    for _ in 0..n {
        let mut ix = [0u8; 8];
        let mut d = Box::new([0u8; 512]);
        r.read_exact(&mut ix).map_err(|e| e.to_string())?;
        r.read_exact(&mut d[..]).map_err(|e| e.to_string())?;
        let ix = u64::from_le_bytes(ix);
        let end = ix.checked_add(1).and_then(|e| e.checked_mul(SECTOR));
        let last = sectors.last_key_value().map(|(q, _)| *q);
        if last.is_some_and(|q| ix <= q) || end.is_none_or(|e| e > len) {
            return Err(format!("sector {ix:#x} out of order or beyond the image"));
        }
        sectors.insert(ix, d);
    }
    Ok(sectors)
}

/// Copy the part of sector `ix` (contents `d`) that lies in `buf`, which begins at byte `off` of
/// the image.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515, REQ-SDK-516
fn lay_sector(buf: &mut [u8], off: u64, (ix, d): (u64, &[u8; 512])) -> Result<(), String> {
    let s = ix.saturating_mul(SECTOR);
    // the overlap of [s, s+512) with [off, off+buf.len())
    let a = s.max(off);
    let b = s
        .saturating_add(SECTOR)
        .min(off.saturating_add(buf.len() as u64));
    if a >= b {
        return Ok(());
    }
    let within = |from: u64| a.saturating_sub(from) as usize..b.saturating_sub(from) as usize;
    buf.get_mut(within(off))
        .ok_or("range")?
        .copy_from_slice(d.get(within(s)).ok_or("range")?);
    Ok(())
}

impl Image {
    /// Open `p`: a delta must have been made against `base` (path, SHA-256 hex): its header
    /// names that hash and the base's length; anything else is read as a raw image.
    // TRLC-LINKS: REQ-SDK-052
    pub fn open(p: &Path, base: (&Path, &str)) -> Result<Image, String> {
        let err = |m: String| format!("{}: {m}", p.display());
        let f = File::open(p).map_err(|e| err(e.to_string()))?;
        if !is_delta(p) {
            return Ok(Image::Raw(f));
        }
        let mut r = BufReader::with_capacity(1 << 20, f);
        let mut h = [0u8; DELTA_HEADER];
        r.read_exact(&mut h).map_err(|e| err(e.to_string()))?;
        let Head { len, base_len, n } = Head::read(&h, base).map_err(err)?;
        let at_base = |e: std::io::Error| format!("{}: {e}", base.0.display());
        let bf = File::open(base.0).map_err(at_base)?;
        let blen = bf.metadata().map_err(at_base)?.len();
        if blen != base_len {
            return Err(err(format!(
                "made against a base of {base_len} bytes; {} has {blen}",
                base.0.display()
            )));
        }
        let sectors = read_sectors(&mut r, n, len).map_err(err)?;
        let mut rest = [0u8; 1];
        if r.read(&mut rest).map_err(|e| err(e.to_string()))? != 0 {
            return Err(err("bytes after the last sector".into()));
        }
        Ok(Image::Delta {
            base: bf,
            base_len,
            len,
            sectors,
        })
    }

    /// Fill `buf` from byte `off` of the image; bytes past its end read as zero (as for a
    /// short raw image: unwritten sectors).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-515, REQ-SDK-516
    pub fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<(), String> {
        match self {
            Image::Raw(f) => read_file_at((f, u64::MAX), off, buf),
            Image::Delta {
                base,
                base_len,
                len,
                sectors,
            } => {
                let end = off.saturating_add(buf.len() as u64);
                let visible = end.min(*len).saturating_sub(off);
                let (head, tail) = buf.split_at_mut(usize::try_from(visible).unwrap_or(0));
                tail.fill(0);
                read_file_at((base, *base_len), off, head)?;
                let first = off / SECTOR;
                for (ix, d) in sectors.range(first..end.div_ceil(SECTOR)) {
                    lay_sector(head, off, (*ix, d))?;
                }
                Ok(())
            }
        }
    }

    /// The sectors a delta lists (`None` for a raw image): every other sector reads as its
    /// base's.
    // TRLC-LINKS: REQ-SDK-052
    pub fn delta_sectors(&self) -> Option<Vec<u64>> {
        match self {
            Image::Raw(_) => None,
            Image::Delta { sectors, .. } => Some(sectors.keys().copied().collect()),
        }
    }

    /// Length of the image in bytes.
    // TRLC-LINKS: REQ-SDK-052
    pub fn byte_len(&self) -> Result<u64, String> {
        match self {
            Image::Raw(f) => Ok(f.metadata().map_err(|e| e.to_string())?.len()),
            Image::Delta { len, .. } => Ok(*len),
        }
    }

    /// SHA-256 hex of the whole (logical) image, streamed 1 MiB at a time.
    // TRLC-LINKS: REQ-SDK-052
    pub fn sha256(&self) -> Result<String, String> {
        let len = self.byte_len()?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        let mut off = 0u64;
        while off < len {
            let n =
                usize::try_from(len.saturating_sub(off).min(1 << 20)).map_err(|e| e.to_string())?;
            let b = buf.get_mut(..n).ok_or("buffer")?;
            self.read_at(off, b)?;
            h.update(&*b);
            off = off.saturating_add(n as u64);
        }
        Ok(hex(&h.finalize()))
    }
}

/// One read of `f` at byte `off`, whatever the position of the file, so that readers may share it.
// TRLC-LINKS: REQ-SDK-052
fn read_part(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
    #[cfg(unix)]
    return f.read_at(buf, off);
    #[cfg(windows)]
    return f.seek_read(buf, off);
}

/// Fill `buf` from `f` at `off`, zero beyond `limit` or the end of the file.
// TRLC-LINKS: REQ-SDK-052
fn read_file_at((f, limit): (&File, u64), off: u64, buf: &mut [u8]) -> Result<(), String> {
    let want = usize::try_from(limit.saturating_sub(off).min(buf.len() as u64))
        .map_err(|e| e.to_string())?;
    let mut got = 0usize;
    while got < want {
        let rest = buf.get_mut(got..want).ok_or("buffer")?;
        match read_part(f, rest, off.saturating_add(got as u64)).map_err(|e| e.to_string())? {
            0 => break,
            n => got = got.saturating_add(n),
        }
    }
    buf.get_mut(got..).ok_or("buffer")?.fill(0);
    Ok(())
}

/// A delta file as the simulator writes it (format version 1), for tests.
#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
pub(crate) fn delta_bytes(base: &[u8], img: &[u8]) -> Vec<u8> {
    let changed: Vec<usize> = (0..img.len() / 512)
        .filter(|&s| {
            let b = base.get(s * 512..(s + 1) * 512).unwrap_or(&[0; 512]);
            b != &img[s * 512..(s + 1) * 512]
        })
        .collect();
    let mut v = DELTA_MAGIC.to_vec();
    v.extend(1u32.to_le_bytes());
    v.extend(512u32.to_le_bytes());
    v.extend(Sha256::digest(base));
    v.extend(Sha256::digest(img));
    v.extend((img.len() as u64).to_le_bytes());
    v.extend((base.len() as u64).to_le_bytes());
    v.extend((changed.len() as u64).to_le_bytes());
    v.resize(DELTA_HEADER, 0);
    for s in changed {
        v.extend((s as u64).to_le_bytes());
        v.extend(&img[s * 512..(s + 1) * 512]);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("hxupdate-image-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    // TRLC-LINKS: REQ-SDK-052
    /// A delta reads, hashes and compares like the full image it stands for (also when the
    /// image is longer than its base); one against another base is refused.
    #[test]
    fn delta_reads_as_its_full_image() {
        let base: Vec<u8> = (0..8 * 512u32).map(|i| (i * 7) as u8).collect();
        let mut img = base.clone();
        img[512 * 2 + 10] ^= 0xFF;
        img[512 * 7] = 1;
        img.extend(vec![0u8; 512]);
        img.extend(vec![9u8; 512]);
        let (bp, dp, ip) = (tmp("base.img"), tmp("d.delta"), tmp("full.img"));
        std::fs::write(&bp, &base).unwrap();
        std::fs::write(&dp, delta_bytes(&base, &img)).unwrap();
        std::fs::write(&ip, &img).unwrap();
        let bsha = hex(&Sha256::digest(&base));
        assert!(is_delta(&dp) && !is_delta(&ip));
        let d = Image::open(&dp, (&bp, &bsha)).unwrap();
        let r = Image::open(&ip, (&bp, &bsha)).unwrap();
        assert_eq!(d.sha256().unwrap(), hex(&Sha256::digest(&img)));
        assert_eq!(d.sha256().unwrap(), r.sha256().unwrap());
        for (off, n) in [(0u64, 4096usize), (1000, 700), (3583, 3000), (4600, 2000)] {
            let (mut a, mut b) = (vec![1u8; n], vec![2u8; n]);
            d.read_at(off, &mut a).unwrap();
            r.read_at(off, &mut b).unwrap();
            assert_eq!(a, b, "{off}+{n}");
        }
        assert!(Image::open(&dp, (&bp, &"0".repeat(64))).is_err());
    }

    /// A delta of an image of `len` bytes against the base `base` whose sectors are `at`, each filled
    /// with its place in that list, counted from 1.
    fn delta_of(base: &[u8], len: u64, at: &[u64]) -> Vec<u8> {
        let mut v = delta_bytes(base, base);
        v[80..88].copy_from_slice(&len.to_le_bytes());
        v[96..104].copy_from_slice(&(at.len() as u64).to_le_bytes());
        for (k, ix) in (1u8..).zip(at) {
            v.extend(ix.to_le_bytes());
            v.extend([k; 512]);
        }
        v
    }

    // TRLC-LINKS: REQ-SDK-052
    /// Each sector of a delta comes after the one before it and lies whole within the image. One of the
    /// two alone is enough to refuse it.
    #[test]
    fn the_sectors_of_a_delta_ascend_and_lie_within_the_image() {
        let base = vec![7u8; 4 * 512];
        let (bp, dp) = (tmp("order-base.img"), tmp("order.delta"));
        std::fs::write(&bp, &base).unwrap();
        let sha = hex(&Sha256::digest(&base));
        let open = |bytes: &[u8]| {
            std::fs::write(&dp, bytes).unwrap();
            Image::open(&dp, (&bp, &sha))
        };
        let len = 6 * 512;
        let good = open(&delta_of(&base, len, &[1, 5])).unwrap();
        assert_eq!(good.delta_sectors(), Some(vec![1, 5]));
        for (len, at) in [
            // within the image, but not ascending
            (len, &[2u64, 1][..]),
            (len, &[2, 2]),
            (len, &[0, 0]),
            // ascending, but beyond the image: just, in part, and past the largest number of bytes
            (len, &[6]),
            (len, &[1, 6]),
            (len - 1, &[1, 5]),
            (len, &[1, u64::MAX / 512]),
            (len, &[1, u64::MAX]),
        ] {
            let e = open(&delta_of(&base, len, at)).unwrap_err();
            assert!(e.contains("out of order or beyond"), "{len} {at:?}: {e}");
        }
        // a sector more or fewer than the header says
        let mut more = delta_of(&base, len, &[1, 5]);
        more.push(0);
        assert!(open(&more).unwrap_err().contains("after the last sector"));
        more.truncate(more.len() - 2);
        assert!(open(&more).is_err());
        // the version alone, the size of a sector alone, the length of the base alone
        for (at, what) in [(8, "version"), (12, "version"), (88, "against a base of")] {
            let mut other = delta_of(&base, len, &[1, 5]);
            other[at] ^= 1;
            let e = open(&other).unwrap_err();
            assert!(e.contains(what), "{at}: {e}");
        }
    }
}
