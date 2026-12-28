// ENGMODEL-OWNER-UNIT: FU-SDK-ADSP-DEFS
//! Regenerates `include/adsp2146x.h`, `include/adsp2146x.inc` and `src/generated.rs` from
//! `table/adsp2146x.toml`.
#[path = "../../gen/mod.rs"]
mod gen;

use std::path::Path;

// TRLC-LINKS: REQ-SDK-003
fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(dir.join("table/adsp2146x.toml")).expect("read table");
    let t = gen::load(&text).unwrap_or_else(|e| panic!("table: {e}"));
    for (rel, body) in [
        ("include/adsp2146x.h", gen::render_h(&t)),
        ("include/adsp2146x.inc", gen::render_inc(&t)),
        ("src/generated.rs", gen::render_rs(&t)),
    ] {
        std::fs::write(dir.join(rel), body).unwrap_or_else(|e| panic!("{rel}: {e}"));
        println!("wrote {rel}");
    }
}
