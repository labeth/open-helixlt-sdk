// ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
//! Puts `memory.x` on the linker path for cortex-m-rt's `link.x`; on the M4 side also stages the
//! M0 image named by `HOST_M0_BIN` and the DSP boot stream named by `HOST_DSP_LDR` (empty when
//! unset).
use std::{
    env, fs,
    path::{Path, PathBuf},
};

// TRLC-LINKS: REQ-SDK-031
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::copy("memory.x", out.join("memory.x")).unwrap();
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=memory.x");
    if env::var("CARGO_PKG_NAME").unwrap() != "helixlt-host-m0" {
        stage_m0_image(&out);
        stage_dsp_stream(&out);
    }
}

/// The file named by environment variable `var` (empty when unset).
// TRLC-LINKS: REQ-SDK-031
fn read_named(var: &str) -> Vec<u8> {
    match env::var_os(var) {
        Some(p) => fs::read(&p).expect(var),
        None => Vec::new(),
    }
}

/// Rebuild when `var` or the file it names changes.
// TRLC-LINKS: REQ-SDK-031
fn rerun_on(var: &str) {
    println!("cargo:rerun-if-env-changed={var}");
    if let Some(p) = env::var_os(var) {
        println!("cargo:rerun-if-changed={}", PathBuf::from(p).display());
    }
}

// TRLC-LINKS: REQ-SDK-031
fn stage_m0_image(out: &Path) {
    fs::write(out.join("m0.bin"), read_named("HOST_M0_BIN")).unwrap();
    rerun_on("HOST_M0_BIN");
}

/// Optional DSP boot stream (spec 03 §3.1), booted into both DSPs when present.
// TRLC-LINKS: REQ-SDK-031
fn stage_dsp_stream(out: &Path) {
    let mut ldr = read_named("HOST_DSP_LDR");
    // Local SRAM bank 1 holds the whole M4 image (memory.x): a large stream is not built
    // in; the firmware then boots record 2 from the eMMC (package runs) only.
    const MAX_BUILT_IN: usize = 96 * 1024; // the M4 image region is 128 KiB
    if ldr.len() > MAX_BUILT_IN {
        println!(
            "cargo:warning=DSP stream of {} bytes not built in (> {MAX_BUILT_IN}); boot it from record 2",
            ldr.len()
        );
        ldr.clear();
    }
    // CRC-32 (zlib) of the embedded stream, printed by the firmware at boot.
    fs::write(
        out.join("dsp_crc.rs"),
        format!("const DSP_LDR_CRC: u32 = {:#010x};\n", crc32(&ldr)),
    )
    .unwrap();
    fs::write(out.join("dsp.ldr"), ldr).unwrap();
    rerun_on("HOST_DSP_LDR");
}

/// CRC-32 (zlib: reflected polynomial 0xEDB88320, initial and final inversion).
// TRLC-LINKS: REQ-SDK-031
fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = crc_shift(c);
        }
    }
    !c
}

// TRLC-LINKS: REQ-SDK-031
fn crc_shift(c: u32) -> u32 {
    if c & 1 != 0 {
        (c >> 1) ^ 0xEDB8_8320
    } else {
        c >> 1
    }
}
