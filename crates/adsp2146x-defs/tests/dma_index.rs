// ENGMODEL-OWNER-UNIT: FU-SDK-ADSP-DEFS
//! Builds and runs tests/c/dma_index_test.c (adsp2146x_dma.h, HWR p. 3-4) with the build host's
//! C compiler; skipped with a note when there is none.
use std::path::Path;
use std::process::Command;

// TRLC-LINKS: REQ-SDK-031
#[test]
fn dma_index_helpers() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    if Command::new(&cc).arg("--version").output().is_err() {
        eprintln!("no host C compiler ({cc}); skipping dma_index_test.c");
        return;
    }
    // Cargo's per-target scratch directory for test artifacts (inside target/).
    let exe = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("dma_index_test");
    let st = Command::new(&cc)
        .args([
            "-std=c99",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-Wno-unused-function",
            "-I",
        ])
        .arg(dir.join("include"))
        .arg(dir.join("tests/c/dma_index_test.c"))
        .arg("-o")
        .arg(&exe)
        .status()
        .expect("cc");
    assert!(st.success(), "dma_index_test.c did not compile");
    let out = Command::new(&exe).output().expect("run");
    let _ = std::fs::remove_file(&exe);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}
