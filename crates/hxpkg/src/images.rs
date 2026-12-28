// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! Checks of the images inside records whose content the unit inspects: the host image
//! (records 0/1, spec 02 §4.1, spec 01 §6) and the panel image (record 3, spec 06 §2.1).

use crate::checksum::{crc32, swap_words};
use crate::literals::*;

// TRLC-LINKS: REQ-SDK-042
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Problems with a host image (in-memory form). Empty = acceptable to the unit's post-write
/// image check (spec 02 §4.1, spec 08 §7.4 cmd 9) as far as it is known.
/// Marker a host image carries to declare that it implements the spec 08 §7 update service
/// with the §7.8 guarantees (our own convention, not a unit interop literal). Records 0/1 hold
/// the host firmware and with it update mode: a host image without this declaration is not
/// installable on a unit.
pub const HOST_SERVICE_TAG: &[u8] = b"open-helixlt:update-service:spec08-7:v1";

/// The host image declares the update service ([`HOST_SERVICE_TAG`] anywhere in the image).
// TRLC-LINKS: REQ-SDK-042
pub fn declares_update_service(img: &[u8]) -> bool {
    img.windows(HOST_SERVICE_TAG.len())
        .any(|w| w == HOST_SERVICE_TAG)
}

/// The mark of this project: every program built from it (host, panel, DSP) holds a text that starts
/// so, as plain constant data; [`HOST_SERVICE_TAG`] does too. Our own convention: nothing on a unit
/// reads it. Programs built before the mark was introduced do not hold it. It stays in a record that is taken out of a package and put into another.
pub const OWN_MARK: &[u8] = b"open-helixlt:";

/// The image holds [`OWN_MARK`], in the byte order of a record in memory or with the bytes of every
/// word reversed, as the archive stores it.
// TRLC-LINKS: REQ-SDK-517
pub fn has_own_mark(img: &[u8]) -> bool {
    let plain = |b: &[u8]| b.windows(OWN_MARK.len()).any(|w| w == OWN_MARK);
    let words = img.as_chunks::<4>().0.as_flattened();
    plain(img) || plain(&swap_words(words))
}

/// First word and size of the block that packaging writes into a rescue image (`ohfw_rescue::config`
/// of open-helixlt-firmware): 6 words, the SHA-256 of the image as built, and the CRC-32 of all that
/// in its last word.
const RESCUE_CONFIG: (u32, usize) = (0x4746_4352, 64);

/// SHA-256 of a rescue image as it was built, before packaging: the same words tell the build that
/// runs on a unit. `None`: no packaged rescue image, or more than one such block.
// TRLC-LINKS: REQ-SDK-548
pub fn rescue_programs(img: &[u8]) -> Option<[u8; 32]> {
    let (magic, len) = RESCUE_CONFIG;
    let blocks = img.windows(len).step_by(4);
    let mut whole = blocks.filter(|b| {
        let (body, sum) = b.split_at(len - 4);
        le32(b, 0) == magic && crc32(body).to_le_bytes() == *sum
    });
    let one = whole.next().filter(|_| whole.next().is_none())?;
    let hash = one.get(24..)?.first_chunk().copied()?;
    (hash != [0; 32]).then_some(hash)
}

/// Records 0/1 of `a` equal those of `b` as the unit stores them (kind, version, CRC, size,
/// image).
// TRLC-LINKS: REQ-SDK-400
pub fn same_partition(a: &crate::Record, b: &crate::Record) -> bool {
    let same_header = a.kind == b.kind && a.version == b.version;
    let same_stored = a.crc == b.crc && a.size == b.size;
    same_header && same_stored && a.image == b.image
}

// TRLC-LINKS: REQ-SDK-042
pub fn check_host(img: &[u8]) -> Vec<String> {
    let mut bad = Vec::new();
    if img.len() < HOST_IMAGE_HEADER_LEN {
        bad.push(format!(
            "host image shorter than its {HOST_IMAGE_HEADER_LEN:#x}-byte header"
        ));
        return bad;
    }
    check_host_fields(img, &mut bad);
    check_host_layout(img, &mut bad);
    bad
}

/// Magic, length and CRC fields of a host image at least a header long (spec 02 §4.1).
// TRLC-LINKS: REQ-SDK-042
fn check_host_fields(img: &[u8], bad: &mut Vec<String>) {
    if le32(img, 0) != HOST_IMAGE_MAGIC {
        bad.push(format!(
            "host image magic {:#010x}, expected {HOST_IMAGE_MAGIC:#010x}",
            le32(img, 0)
        ));
    }
    if le32(img, 4) as usize != img.len() {
        bad.push(format!(
            "host image length field {:#x}, image is {:#x}",
            le32(img, 4),
            img.len()
        ));
    }
    let crc = crc32(&img[HOST_IMAGE_HEADER_LEN..]);
    if le32(img, 8) != crc {
        bad.push(format!(
            "host image CRC field {:#010x}, computed {crc:#010x}",
            le32(img, 8)
        ));
    }
}

/// Header format, size limit and reserved header bytes of a host image (spec 02 §4.1).
// TRLC-LINKS: REQ-SDK-042
fn check_host_layout(img: &[u8], bad: &mut Vec<String>) {
    if le32(img, 0x0c) != HOST_IMAGE_FORMAT {
        bad.push(format!(
            "host image header format {}, expected 2",
            le32(img, 0x0c)
        ));
    }
    if img.len() > HOST_IMAGE_MAX {
        bad.push(format!(
            "host image {:#x} bytes, above the 4 MiB the unit accepts (spec 08 §7.4)",
            img.len()
        ));
    }
    if img[0x20..0x34].iter().any(|&b| b != 0) {
        bad.push("host image header 0x20..0x34 not zero (spec 02 §4.1)".into());
    }
}

/// Recompute the host image length and CRC fields in place (spec 02 §4.1).
// TRLC-LINKS: REQ-SDK-042
pub fn fix_host(img: &mut [u8]) -> bool {
    if img.len() < HOST_IMAGE_HEADER_LEN {
        return false;
    }
    let n = img.len() as u32;
    img[4..8].copy_from_slice(&n.to_le_bytes());
    let crc = crc32(&img[HOST_IMAGE_HEADER_LEN..]);
    img[8..12].copy_from_slice(&crc.to_le_bytes());
    true
}

/// Fields of the panel image header (spec 06 §2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelHeader {
    pub magic: u32,
    pub version: u32,
    pub words: u32,
    pub checksum: u32,
}

// TRLC-LINKS: REQ-SDK-042
pub fn panel_header(img: &[u8]) -> Option<PanelHeader> {
    (img.len() >= PANEL_IMAGE_HEADER_LEN).then(|| PanelHeader {
        magic: le32(img, 0),
        version: le32(img, 4),
        words: le32(img, 8),
        checksum: le32(img, 12),
    })
}

/// Problems with a panel image (in-memory form, header included). Each is fatal for an
/// update: an image that reports another version than its header makes the host reflash the
/// panel on every start (spec 06 §2.1; what other faults do is not recorded), and a protection
/// word locks the panel's ROM bootloader for good (UM10562 CRP).
// TRLC-LINKS: REQ-SDK-042
pub fn check_panel(img: &[u8]) -> Vec<String> {
    let mut bad = Vec::new();
    let Some(h) = panel_header(img) else {
        bad.push("panel image shorter than its 16-byte header".into());
        return bad;
    };
    if h.magic != PANEL_IMAGE_MAGIC {
        bad.push(format!(
            "panel image magic {:#010x}, expected {PANEL_IMAGE_MAGIC:#010x}",
            h.magic
        ));
    }
    let body = &img[PANEL_IMAGE_HEADER_LEN..];
    if !body.len().is_multiple_of(4) || h.words as usize != body.len() / 4 {
        bad.push(format!(
            "panel image word count {:#x}, body has {:#x} bytes",
            h.words,
            body.len()
        ));
        return bad;
    }
    let sum = body
        .chunks_exact(4)
        .fold(0u32, |s, w| s.wrapping_add(le32(w, 0)));
    if sum != h.checksum {
        bad.push(format!(
            "panel image checksum {:#010x}, computed {sum:#010x}",
            h.checksum
        ));
    }
    check_panel_vectors(body, &mut bad);
    check_panel_crp(body, &mut bad);
    bad
}

/// Vector table words 0-7 of a panel image body must sum to 0 (spec 06 §2.1).
// TRLC-LINKS: REQ-SDK-042
fn check_panel_vectors(body: &[u8], bad: &mut Vec<String>) {
    if body.len() < 32 {
        bad.push("panel image shorter than a vector table".into());
        return;
    }
    let v = (0..8).fold(0u32, |s, i| s.wrapping_add(le32(body, 4 * i)));
    if v != 0 {
        bad.push(format!(
            "panel vector table words 0-7 sum to {v:#010x}, not 0: the bootloader would not \
             start it"
        ));
    }
}

/// A code read protection word at flash 0x2FC locks the panel's ROM bootloader (UM10562 CRP).
// TRLC-LINKS: REQ-SDK-042
fn check_panel_crp(body: &[u8], bad: &mut Vec<String>) {
    if body.len() < PANEL_CRP_ADDR + 4 {
        return;
    }
    let w = le32(body, PANEL_CRP_ADDR);
    for (_, name) in PANEL_CRP_VALUES.into_iter().filter(|&(v, _)| v == w) {
        bad.push(format!(
            "panel image sets {name} at flash 0x2FC: this permanently restricts or \
             disables the panel MCU bootloader"
        ));
    }
}

/// Recompute the vector-table signature word 7 and the header word count and checksum
/// (spec 06 §2.1). Refuses (returns false) if a protection word is set.
// TRLC-LINKS: REQ-SDK-042
pub fn fix_panel(img: &mut [u8]) -> bool {
    if img.len() < PANEL_IMAGE_HEADER_LEN + 32
        || !(img.len() - PANEL_IMAGE_HEADER_LEN).is_multiple_of(4)
    {
        return false;
    }
    let body_start = PANEL_IMAGE_HEADER_LEN;
    if img.len() >= body_start + PANEL_CRP_ADDR + 4 {
        let w = le32(img, body_start + PANEL_CRP_ADDR);
        if PANEL_CRP_VALUES.iter().any(|(v, _)| *v == w) {
            return false;
        }
    }
    let s = (0..7).fold(0u32, |s, i| s.wrapping_add(le32(img, body_start + 4 * i)));
    img[body_start + 28..body_start + 32].copy_from_slice(&s.wrapping_neg().to_le_bytes());
    let body = &img[body_start..];
    let words = (body.len() / 4) as u32;
    let sum = body
        .chunks_exact(4)
        .fold(0u32, |s, w| s.wrapping_add(le32(w, 0)));
    img[8..12].copy_from_slice(&words.to_le_bytes());
    img[12..16].copy_from_slice(&sum.to_le_bytes());
    true
}

/// Synthetic images for tests and examples: no vendor content, valid headers.
pub mod synth {
    use super::*;

    /// A host image of `len` bytes with a valid header and CRC (content is a counter).
    // TRLC-LINKS: REQ-SDK-042
    pub fn host_image(len: usize) -> Vec<u8> {
        let mut v = vec![0u8; len];
        v[0..4].copy_from_slice(&HOST_IMAGE_MAGIC.to_le_bytes());
        v[0x0c..0x10].copy_from_slice(&2u32.to_le_bytes());
        for (i, b) in v[0x34..].iter_mut().enumerate() {
            *b = i as u8;
        }
        fix_host(&mut v);
        v
    }

    /// Write the block of a packaged rescue image into `img` at `at`, with the hash `programs`
    /// ([`rescue_programs`]); the vendor's constants in it are zeros.
    // TRLC-LINKS: REQ-SDK-548
    pub fn put_rescue_config(img: &mut [u8], at: usize, programs: [u8; 32]) {
        let (magic, len) = RESCUE_CONFIG;
        let mut b = vec![0u8; len];
        b[..4].copy_from_slice(&magic.to_le_bytes());
        b[24..56].copy_from_slice(&programs);
        let sum = crc32(&b[..len - 4]);
        b[len - 4..].copy_from_slice(&sum.to_le_bytes());
        img[at..at + len].copy_from_slice(&b);
        fix_host(img);
    }

    /// A 1 KiB panel image with the given version, valid checksum and vector signature.
    // TRLC-LINKS: REQ-SDK-042
    pub fn panel_image(version: u32) -> Vec<u8> {
        let mut v = vec![0u8; 16 + 0x400];
        v[0..4].copy_from_slice(&PANEL_IMAGE_MAGIC.to_le_bytes());
        v[4..8].copy_from_slice(&version.to_le_bytes());
        v[16..20].copy_from_slice(&0x1000_2000u32.to_le_bytes());
        v[20..24].copy_from_slice(&0x0000_00c1u32.to_le_bytes());
        assert!(fix_panel(&mut v));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::synth::*;
    use super::*;

    /// The hash is read only from one whole block; a changed byte of it, a second block and an image
    /// that was never packaged give none.
    // TRLC-LINKS: REQ-SDK-548
    #[test]
    fn the_build_of_a_packaged_rescue_image() {
        let mut img = host_image(0x400);
        assert_eq!(rescue_programs(&img), None);
        put_rescue_config(&mut img, 0x100, [7; 32]);
        assert_eq!(rescue_programs(&img), Some([7; 32]));
        for at in 0x100..0x140 {
            let mut bad = img.clone();
            bad[at] ^= 1;
            assert_eq!(rescue_programs(&bad), None, "{at:#x}");
        }
        let mut two = img.clone();
        put_rescue_config(&mut two, 0x200, [7; 32]);
        assert_eq!(rescue_programs(&two), None);
        put_rescue_config(&mut img, 0x100, [0; 32]);
        assert_eq!(rescue_programs(&img), None);
        assert_eq!(rescue_programs(&img[..8]), None);
    }

    // TRLC-LINKS: REQ-SDK-517
    #[test]
    fn the_own_mark_is_found_in_both_byte_orders() {
        assert!(HOST_SERVICE_TAG.starts_with(OWN_MARK));
        for off in 0..4 {
            let mut img = vec![0u8; 32];
            assert!(!has_own_mark(&img));
            img[off..][..OWN_MARK.len()].copy_from_slice(OWN_MARK);
            assert!(has_own_mark(&img) && has_own_mark(&swap_words(&img)));
            // an image that does not end on a word
            assert!(has_own_mark(&img[..30]));
            img[off + 3] ^= 1;
            assert!(!has_own_mark(&img));
        }
        assert!(!has_own_mark(&[]));
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn host_ok_and_damage() {
        let mut h = host_image(0x100);
        assert!(check_host(&h).is_empty(), "{:?}", check_host(&h));
        h[0x50] ^= 1;
        assert!(check_host(&h)[0].contains("CRC"));
        h[0x10] ^= 1; // not covered by the CRC
        fix_host(&mut h);
        assert!(check_host(&h).is_empty());
        h[0x24] = 1;
        assert!(check_host(&h)[0].contains("0x20"));
        assert!(!check_host(&[0; 4]).is_empty());
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn panel_ok_and_crp() {
        let mut p = panel_image(0x0315_0161);
        assert!(check_panel(&p).is_empty(), "{:?}", check_panel(&p));
        assert_eq!(panel_header(&p).unwrap().version, 0x0315_0161);
        p[16 + 0x2FC..16 + 0x300].copy_from_slice(&0x8765_4321u32.to_le_bytes());
        assert!(check_panel(&p).iter().any(|m| m.contains("CRP2")));
        assert!(!fix_panel(&mut p));
        let mut q = panel_image(1);
        q[16 + 4] ^= 1;
        let c = check_panel(&q);
        assert!(c.iter().any(|m| m.contains("checksum")));
        assert!(c.iter().any(|m| m.contains("vector")));
    }
}
