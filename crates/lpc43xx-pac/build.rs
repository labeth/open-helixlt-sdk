// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-PAC
//! Checks that the register code was made, and puts the interrupt-handler symbol list of the selected view on the linker path (`rt` feature).
use std::path::{Path, PathBuf};
use std::{env, fs};

// TRLC-LINKS: REQ-SDK-002
fn main() {
    assert!(
        Path::new("src/m4/mod.rs").exists() && Path::new("src/m0/mod.rs").exists(),
        "the register code is not in the repository: run scripts/registers.sh of \
         open-helixlt-sdk first"
    );
    let m0 = env::var_os("CARGO_FEATURE_M0").is_some();
    if env::var_os("CARGO_FEATURE_RT").is_some() {
        let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
        let src = if m0 { "device-m0.x" } else { "device-m4.x" };
        fs::copy(src, out.join("device.x")).unwrap();
        println!("cargo:rustc-link-search={}", out.display());
    }
    println!("cargo:rerun-if-changed=device-m0.x");
    println!("cargo:rerun-if-changed=device-m4.x");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
}
