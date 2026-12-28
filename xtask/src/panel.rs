// ENGMODEL-OWNER-UNIT: FU-SDK-XTASK
//! Build of the `templates/panel` firmware (spec 06):
//!
//! 1. `cargo build` of the template for its target (`thumbv7em-none-eabi`, the LPC407x default);
//! 2. flatten the ELF's loadable segments at their load (physical) addresses from flash address 0;
//! 3. set vector-table word 7 so that words 0–7 sum to zero, the ROM bootloader's valid-image
//!    signature (spec 06 §2.1; UM10562 §38.3.1.1 criterion for valid user code);
//! 4. write `panel.bin` (raw flash image), `panel.hdr.bin` (spec 06 §2.1 header + image, as the
//!    host stores and programs it) and `panel.elf`.
//!
//! The version in the header is the firmware's `PANEL_FW_VERSION` symbol.
use crate::{check_mark, places, run, Ctx, Image};
use object::{Object, ObjectSegment, ObjectSymbol};
use std::process::Command;

/// Flash available to the image: sectors 0–17 that the programming procedure erases
/// (spec 06 §2.4: 16 × 4 KiB + 2 × 32 KiB).
pub const FLASH_LIMIT: u32 = 128 * 1024;
/// Panel image header magic (spec 06 §2.1).
pub const MAGIC: u32 = 0x3132_3334;
const BIN: &str = "helixlt-panel-template";

/// Panel MCU family (spec 06 §1: LPC177x/8x or LPC407x/8x, UNVERIFIED): env `PANEL_FAMILY`
/// = `lpc178x` (default; the simulator's panel is an LPC1774) or `lpc407x`.
// TRLC-LINKS: REQ-SDK-031
fn family() -> (&'static str, &'static str) {
    match std::env::var("PANEL_FAMILY").as_deref() {
        Ok("lpc407x") => ("lpc407x", "thumbv7em-none-eabi"),
        _ => ("lpc178x", "thumbv7m-none-eabi"),
    }
}

// TRLC-LINKS: REQ-SDK-030
// TRLC-LINKS: REQ-SDK-031
pub fn build(ctx: &Ctx) -> Result<Vec<Image>, String> {
    let tpl = ctx.root.join("templates/panel");
    let tdir = ctx.root.join("target/panel");
    let (feature, target) = family();
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.current_dir(&tpl)
        .env_remove("CARGO_TARGET_DIR")
        .args([
            "build",
            "--target",
            target,
            "--no-default-features",
            "--features",
            feature,
        ])
        .arg("--target-dir")
        .arg(&tdir);
    if ctx.release {
        cmd.arg("--release");
    }
    places::hide(&mut cmd, &ctx.root)?;
    run(&mut cmd)?;
    let elf_path = tdir.join(target).join(ctx.profile()).join(BIN);
    let elf = std::fs::read(&elf_path).map_err(|e| format!("{}: {e}", elf_path.display()))?;
    let (image, version) = flatten(&elf)?;
    let hdr = with_header(&image, version);
    check_mark("panel.hdr.bin", &hdr)?;
    let out = |n: &str| ctx.out.join(n);
    places::write(ctx, "panel.bin", &image)?;
    places::write(ctx, "panel.hdr.bin", &hdr)?;
    places::write(ctx, "panel.elf", &elf)?;
    Ok(vec![
        Image {
            name: "panel",
            path: out("panel.bin"),
        },
        Image {
            name: "panel-hdr",
            path: out("panel.hdr.bin"),
        },
        Image {
            name: "panel-elf",
            path: out("panel.elf"),
        },
    ])
}

/// Flash image from an ELF: loadable bytes placed at their load addresses, padded to a word
/// multiple, word 7 fixed. Returns the image and the `PANEL_FW_VERSION` value.
// TRLC-LINKS: REQ-SDK-031
pub fn flatten(elf: &[u8]) -> Result<(Vec<u8>, u32), String> {
    let file = object::File::parse(elf).map_err(|e| format!("panel ELF: {e}"))?;
    let segs = load_segments(&file)?;
    let mut image = place_segments(&segs)?;
    if image.len() < 32 {
        return Err("image shorter than the vector table".into());
    }
    image.resize(image.len().div_ceil(4) * 4, 0);
    fix_checksum(&mut image);
    let sym = file
        .symbols()
        .find(|s| s.name() == Ok("PANEL_FW_VERSION"))
        .ok_or("symbol PANEL_FW_VERSION not found")?;
    let a = sym.address() as usize;
    let v = image.get(a..a + 4).ok_or("PANEL_FW_VERSION not in flash")?;
    let version = u32::from_le_bytes(v.try_into().unwrap());
    Ok((image, version))
}

/// Non-empty segments with their load (physical) addresses, in segment order.
// TRLC-LINKS: REQ-SDK-031
fn load_segments<'d>(file: &object::File<'d>) -> Result<Vec<(u32, &'d [u8])>, String> {
    let mut segs = Vec::new();
    for s in file.segments() {
        let data = s.data().map_err(|e| format!("segment: {e}"))?;
        if !data.is_empty() {
            segs.push((load_address(file, s.file_range().0)?, data));
        }
    }
    Ok(segs)
}

/// Physical address of the ELF32 program header with file data at `offset`.
// TRLC-LINKS: REQ-SDK-031
fn load_address(file: &object::File, offset: u64) -> Result<u32, String> {
    let object::File::Elf32(f) = file else {
        return Err("panel ELF is not ELF32".into());
    };
    use object::read::elf::ProgramHeader;
    let e = f.endian();
    let ph = f
        .elf_program_headers()
        .iter()
        .find(|p| p.p_offset(e) as u64 == offset && p.p_filesz(e) > 0)
        .ok_or("segment without program header")?;
    Ok(ph.p_paddr(e))
}

/// The segments' bytes at their load addresses (from 0), within the flash.
// TRLC-LINKS: REQ-SDK-031
fn place_segments(segs: &[(u32, &[u8])]) -> Result<Vec<u8>, String> {
    let mut image: Vec<u8> = Vec::new();
    for (paddr, data) in segs {
        let end = *paddr as usize + data.len();
        if end > FLASH_LIMIT as usize {
            return Err(format!(
                "segment at {paddr:#x} ends at {end:#x}, beyond {FLASH_LIMIT:#x}"
            ));
        }
        if image.len() < end {
            image.resize(end, 0);
        }
        image[*paddr as usize..end].copy_from_slice(data);
    }
    Ok(image)
}

// TRLC-LINKS: REQ-SDK-031
fn word(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap())
}

/// Set word 7 so that words 0–7 sum to zero (spec 06 §2.1).
// TRLC-LINKS: REQ-SDK-031
pub fn fix_checksum(image: &mut [u8]) {
    let s = (0..7).fold(0u32, |a, i| a.wrapping_add(word(image, i)));
    image[28..32].copy_from_slice(&s.wrapping_neg().to_le_bytes());
}

/// The spec 06 §2.1 header (magic, version, N words, sum of the words) followed by the image.
// TRLC-LINKS: REQ-SDK-031
pub fn with_header(image: &[u8], version: u32) -> Vec<u8> {
    assert_eq!(image.len() % 4, 0);
    let n = image.len() / 4;
    let sum = (0..n).fold(0u32, |a, i| a.wrapping_add(word(image, i)));
    let mut out = Vec::with_capacity(16 + image.len());
    for w in [MAGIC, version, n as u32, sum] {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out.extend_from_slice(image);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-031
    #[test]
    fn checksum_and_header() {
        let mut img: Vec<u8> = (0u32..16)
            .flat_map(|w| (w * 0x1111_1111).to_le_bytes())
            .collect();
        fix_checksum(&mut img);
        assert_eq!((0..8).fold(0u32, |a, i| a.wrapping_add(word(&img, i))), 0);
        let h = with_header(&img, 0x0001_0000);
        assert_eq!(&h[0..4], &[0x34, 0x33, 0x32, 0x31]);
        assert_eq!(word(&h, 1), 0x0001_0000);
        assert_eq!(word(&h, 2), 16);
        let sum = (0..16).fold(0u32, |a, i| a.wrapping_add(word(&img, i)));
        assert_eq!(word(&h, 3), sum);
        assert_eq!(&h[16..], &img[..]);
    }
}
