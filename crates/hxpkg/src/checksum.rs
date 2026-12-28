// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! Checksums and the word swap (spec 01 §4, §6).

use md5::{Digest, Md5};

/// Reverse the bytes of every 32-bit word: stored (archive) form <-> in-memory form
/// (spec 01 §4, "Byte order of images"). Panics if the length is not a multiple of 4;
/// callers check that first.
// TRLC-LINKS: REQ-SDK-040
pub fn swap_words(data: &[u8]) -> Vec<u8> {
    assert!(data.len().is_multiple_of(4), "length not a multiple of 4");
    let mut out = Vec::with_capacity(data.len());
    for w in data.chunks_exact(4) {
        out.extend(w.iter().rev());
    }
    out
}

/// CRC-32 (IEEE 802.3 reflected, zlib `crc32`), spec 01 §6.
// TRLC-LINKS: REQ-SDK-040
pub fn crc32(data: &[u8]) -> u32 {
    crc32fast::hash(data)
}

/// SHA-256, hex: the identity our tools bind evidence and authorizations to (the format's own
/// MD5 is kept only where spec 01 §2 needs it).
// TRLC-LINKS: REQ-SDK-052
pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// MD5 of the inflated archive (spec 01 §2).
// TRLC-LINKS: REQ-SDK-040
pub fn md5(data: &[u8]) -> [u8; 16] {
    Md5::digest(data).into()
}

/// Running Fletcher-style pair over little-endian u32 words: `a = Σ w`, `b = Σ a`, both mod 2^32.
///
/// The update protocol checks this pair over each chunk and over the whole partition as read
/// back (spec 08 §7.5); spec 01 §4 stores it in the record header at +0x14.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fletcher {
    pub a: u32,
    pub b: u32,
}

impl Fletcher {
    // TRLC-LINKS: REQ-SDK-040
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed bytes; the length must be a multiple of 4 (whole little-endian words).
    // TRLC-LINKS: REQ-SDK-040
    pub fn update(&mut self, le_bytes: &[u8]) {
        assert!(
            le_bytes.len().is_multiple_of(4),
            "Fletcher input not word aligned"
        );
        let (mut a, mut b) = (self.a, self.b);
        for w in le_bytes.chunks_exact(4) {
            let mut le = [0; 4];
            le.copy_from_slice(w);
            a = a.wrapping_add(u32::from_le_bytes(le));
            b = b.wrapping_add(a);
        }
        self.a = a;
        self.b = b;
    }

    /// Feed `n` zero words (the pad of the header sector) without allocating.
    // TRLC-LINKS: REQ-SDK-040
    pub fn update_zero_words(&mut self, n: usize) {
        for _ in 0..n {
            self.b = self.b.wrapping_add(self.a);
        }
    }

    // TRLC-LINKS: REQ-SDK-040
    pub fn of(le_bytes: &[u8]) -> Self {
        let mut f = Self::new();
        f.update(le_bytes);
        f
    }

    /// The 8 bytes as stored in the record header (+0x14: A then B, big-endian, spec 01 §4).
    // TRLC-LINKS: REQ-SDK-040
    pub fn to_record_bytes(self) -> [u8; 8] {
        let mut o = [0u8; 8];
        o[..4].copy_from_slice(&self.a.to_be_bytes());
        o[4..].copy_from_slice(&self.b.to_be_bytes());
        o
    }

    // TRLC-LINKS: REQ-SDK-040
    pub fn from_record_bytes(b: &[u8; 8]) -> Self {
        Self {
            a: u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
            b: u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn crc32_check_value() {
        // The standard check value of CRC-32/ISO-HDLC.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn md5_empty() {
        assert_eq!(md5(b"")[..4], [0xd4, 0x1d, 0x8c, 0xd9]);
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn swap_is_involution() {
        let d: Vec<u8> = (0..16).collect();
        let s = swap_words(&d);
        assert_eq!(&s[..4], &[3, 2, 1, 0]);
        assert_eq!(swap_words(&s), d);
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn fletcher_small() {
        let f = Fletcher::of(&[1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]);
        assert_eq!((f.a, f.b), (6, 1 + 3 + 6));
        let mut g = Fletcher::of(&[1, 0, 0, 0]);
        g.update_zero_words(2);
        assert_eq!((g.a, g.b), (1, 3));
        assert_eq!(Fletcher::from_record_bytes(&f.to_record_bytes()), f);
    }

    // TRLC-LINKS: REQ-SDK-040
    #[test]
    fn fletcher_wraps() {
        let f = Fletcher::of(&[0xff; 8]);
        assert_eq!(f.a, 0xffff_fffe);
        assert_eq!(f.b, 0xffff_ffff_u32.wrapping_add(0xffff_fffe));
    }
}

/// Kani proofs of the Fletcher pair (spec 01 §4, spec 08 §7.5): the stored form round-trips,
/// feeding words in two parts gives the pair of feeding them at once, and the zero-word pad
/// path gives the pair of feeding zero words.
#[cfg(kani)]
mod verification {
    use super::Fletcher;

    // TRLC-LINKS: REQ-SDK-040
    #[kani::proof]
    fn fletcher_record_bytes_round_trip() {
        let f = Fletcher {
            a: kani::any(),
            b: kani::any(),
        };
        let bytes = f.to_record_bytes();
        assert_eq!(Fletcher::from_record_bytes(&bytes), f);
        assert_eq!(bytes[0..4], f.a.to_be_bytes());
        kani::cover!(f.a != f.b);
    }

    // TRLC-LINKS: REQ-SDK-040
    #[kani::proof]
    #[kani::unwind(4)]
    fn fletcher_update_is_incremental() {
        let data: [u8; 12] = kani::any();
        let cut: usize = kani::any();
        kani::assume(cut <= 3);
        let mut f = Fletcher::new();
        f.update(&data[..4 * cut]);
        f.update(&data[4 * cut..]);
        assert_eq!(f, Fletcher::of(&data));
        kani::cover!(cut == 1 && f.a != 0);
    }

    // TRLC-LINKS: REQ-SDK-040
    #[kani::proof]
    #[kani::unwind(5)]
    fn fletcher_zero_words_match_zero_bytes() {
        let start = Fletcher {
            a: kani::any(),
            b: kani::any(),
        };
        let n: usize = kani::any();
        kani::assume(n <= 4);
        let zeros = [0u8; 16];
        let mut padded = start;
        padded.update_zero_words(n);
        let mut fed = start;
        fed.update(&zeros[..4 * n]);
        assert_eq!(padded, fed);
        kani::cover!(n == 4 && start.a != 0);
    }
}
