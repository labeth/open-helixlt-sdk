//! Model checkers on the JVM (TLC, Apalache) default to heaps of 4 to 8 GB, which nearly filled the
//! swap of a machine. A script that runs `quint verify` must cap them: JVM_ARGS with -Xmx2G for
//! Apalache, and `--tlc-config` (a tlc.json with maxHeap -Xmx2G) on every TLC run.

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    let mut d = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    while !d.join(".git").exists() {
        assert!(d.pop(), "no repository root above the policy crate");
    }
    d
}

fn scripts(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        let is_dir = p.is_dir();
        if is_dir && !skipped_dir(&name) {
            scripts(&p, out);
        } else if !is_dir && name.ends_with(".sh") {
            out.push(p);
        }
    }
}

/// Build, VCS and tool-cache directories the search does not enter.
fn skipped_dir(name: &str) -> bool {
    matches!(name, ".git" | "target" | "node_modules" | ".quint") || name.starts_with("target-")
}

/// The script runs `quint verify` (on a line that is not a comment).
fn runs_quint_verify(text: &str) -> bool {
    let verify = text
        .lines()
        .any(|l| !l.trim_start().starts_with('#') && l.contains(" verify "));
    verify && text.contains("quint")
}

/// Problems of a script that runs `quint verify`.
fn uncapped_heaps(f: &Path, text: &str) -> Vec<String> {
    let mut bad = Vec::new();
    if !text.contains("JVM_ARGS") || !text.contains("-Xmx2G") {
        bad.push(format!(
            "{}: runs quint verify without JVM_ARGS=-Xmx2G",
            f.display()
        ));
    }
    bad.extend(
        text.lines()
            .enumerate()
            .filter(|(_, l)| l.contains("--backend tlc") && !l.contains("--tlc-config"))
            .map(|(i, _)| format!("{}:{}: TLC run without --tlc-config", f.display(), i + 1)),
    );
    bad
}

// TRLC-LINKS: REQ-SDK-070
#[test]
fn quint_jvm_heaps_capped() {
    let mut files = Vec::new();
    scripts(&repo_root(), &mut files);
    let mut bad = Vec::new();
    for f in files {
        let text = fs::read_to_string(&f).unwrap_or_default();
        if runs_quint_verify(&text) {
            bad.extend(uncapped_heaps(&f, &text));
        }
    }
    assert!(bad.is_empty(), "uncapped JVM model checkers: {bad:#?}");
}
