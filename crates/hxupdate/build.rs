// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The client's own git commit, logged by every update and named in new evidence lines
//! (`src/identity.rs`): the full commit hash, with `-dirty` when tracked files had changes, or
//! `unknown` outside a git checkout. And its wire digest: the SHA-256 over every source that can
//! change what it sends to a unit, which binds simulator evidence to the client that writes.
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

// TRLC-LINKS: REQ-SDK-055
fn git(args: &[&str]) -> Option<String> {
    let o = Command::new("git").args(args).output().ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

// TRLC-LINKS: REQ-SDK-055
fn commit_id() -> String {
    let Some(h) = git(&["rev-parse", "HEAD"]).filter(|h| h.len() == 40) else {
        return "unknown".into();
    };
    match git(&["status", "--porcelain", "--untracked-files=no"]) {
        Some(s) if s.is_empty() => h,
        _ => format!("{h}-dirty"),
    }
}

/// Sources that only judge evidence or packages (they refuse a write, they never send anything):
/// not part of the wire digest. Everything else is, new files included.
const JUDGES: [&str; 9] = [
    "crates/hxpkg/src/bin/",
    "crates/hxpkg/src/lint.rs",
    "crates/hxupdate/src/gate.rs",
    "crates/hxupdate/src/image.rs",
    "crates/hxupdate/src/known.rs",
    "crates/hxupdate/src/logcut",
    "crates/hxupdate/src/sweeprun",
    "crates/hxupdate/src/untouched.rs",
    "crates/hxupdate/src/identity.rs",
];

/// Every `.rs` file below `dir`.
// TRLC-LINKS: REQ-SDK-052
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    for p in entries.map(|e| e.expect("directory entry").path()) {
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// SHA-256 over `PATH NUL LENGTH NUL CONTENT` of the lockfile, the two manifests and every source
/// of this crate and hxpkg but the [`JUDGES`], in path order.
// TRLC-LINKS: REQ-SDK-052
fn wire_digest(ws: &Path) -> String {
    let mut files = vec![
        ws.join("Cargo.lock"),
        ws.join("crates/hxpkg/Cargo.toml"),
        ws.join("crates/hxupdate/Cargo.toml"),
    ];
    sources(&ws.join("crates/hxpkg/src"), &mut files);
    sources(&ws.join("crates/hxupdate/src"), &mut files);
    let mut named: Vec<(String, PathBuf)> = files
        .into_iter()
        .map(|p| {
            let rel = p.strip_prefix(ws).expect("below the workspace");
            (rel.to_string_lossy().replace('\\', "/"), p)
        })
        .filter(|(n, _)| !JUDGES.iter().any(|j| n.starts_with(j)))
        .collect();
    named.sort();
    let mut h = Sha256::new();
    for (n, p) in named {
        let b = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        h.update(format!("{n}\0{}\0", b.len()));
        h.update(&b);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// TRLC-LINKS: REQ-SDK-055
fn main() {
    println!("cargo:rustc-env=HXUPDATE_COMMIT={}", commit_id());
    // a new commit (this worktree's HEAD and index, the shared refs) or any source change
    let dirs = ["--absolute-git-dir", "--git-common-dir"];
    let dirs = dirs.map(|d| git(&["rev-parse", "--path-format=absolute", d]));
    for d in dirs.iter().flatten() {
        let files = ["HEAD", "index", "refs", "packed-refs"].map(|f| Path::new(d).join(f));
        // a path that does not exist would rerun this on every build
        for p in files.iter().filter(|p| p.exists()) {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }
    let ws = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the workspace directory")
        .to_path_buf();
    println!("cargo:rustc-env=HXUPDATE_WIRE={}", wire_digest(&ws));
    for d in ["crates", "Cargo.toml", "Cargo.lock"] {
        println!("cargo:rerun-if-changed={}", ws.join(d).display());
    }
}
