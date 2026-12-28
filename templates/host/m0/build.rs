// ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
//! Puts `memory.x` on the linker path for cortex-m-rt's `link.x`; on the M4 side also stages the
//! M0 image named by `HOST_M0_BIN` (empty when unset).
use std::{env, fs, path::PathBuf};

// TRLC-LINKS: REQ-SDK-031
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::copy("memory.x", out.join("memory.x")).unwrap();
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=memory.x");
    if env::var("CARGO_PKG_NAME").unwrap().ends_with("m4") {
        let bin = match env::var_os("HOST_M0_BIN") {
            Some(p) => fs::read(&p).expect("HOST_M0_BIN"),
            None => Vec::new(),
        };
        fs::write(out.join("m0.bin"), bin).unwrap();
        println!("cargo:rerun-if-env-changed=HOST_M0_BIN");
        if let Some(p) = env::var_os("HOST_M0_BIN") {
            println!("cargo:rerun-if-changed={}", PathBuf::from(p).display());
        }
    }
}
