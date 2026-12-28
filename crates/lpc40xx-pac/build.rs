// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-PAC
//! Checks that the register code was made, and puts the interrupt vector names (`device.x`) of the selected part on the linker path for the
//! `rt` feature (cortex-m-rt includes `device.x` from `link.x`).
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

// TRLC-LINKS: REQ-SDK-123
fn main() {
    assert!(
        Path::new("src/lpc407x/mod.rs").exists() && Path::new("src/lpc178x/mod.rs").exists(),
        "the register code is not in the repository: run scripts/registers.sh of \
         open-helixlt-sdk first"
    );
    let v = if env::var_os("CARGO_FEATURE_LPC178X").is_some() {
        "lpc178x"
    } else {
        "lpc407x"
    };
    if env::var_os("CARGO_FEATURE_RT").is_some() {
        let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
        fs::copy(format!("device-{v}.x"), out.join("device.x")).unwrap();
        println!("cargo:rustc-link-search={}", out.display());
    }
    println!("cargo:rerun-if-changed=device-lpc407x.x");
    println!("cargo:rerun-if-changed=device-lpc178x.x");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
}
