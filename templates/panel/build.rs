// ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
//! Puts `memory.x` on the linker path for cortex-m-rt's `link.x`.
use std::{env, fs, path::PathBuf};

// TRLC-LINKS: REQ-SDK-031
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::copy("memory.x", out.join("memory.x")).unwrap();
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=memory.x");
}
