// ENGMODEL-OWNER-UNIT: FU-SDK-POLICY
//! Repository policy tests (see the crate README).

use repo_policy::{fnv1a, repo_root, tracked_files, without_notice};
use std::fs;

/// Sibling repositories checked out next to this one (CI and the local workspace).
const SIBLINGS: &[&str] = &[
    "open-helixlt-sim",
    "open-sharc-toolchain",
    "open-helixlt-sdk",
    "open-helixlt-sounds",
    "open-helixlt-firmware",
];

/// Hashes of vendor and vendor-product names, exact case (FNV-1a 64 of the name).
const VENDOR_HASHES: &[u64] = &[
    0xe881f8063fb32e49,
    0x695e3e6014116e69,
    0x787c15b5462dcb23,
    0x8c9476c0a9893a43,
    0x7999fc7a8c006fb6,
    0xf5df852869b720d6,
    0x28b8e4eece31a676,
    0x8113b1128068068c,
    0x478e087bf59703ac,
    0x0b7bc596b2df93ff,
    0xfda1bca6851457fb,
    0x397df863b4bb579b,
    0xd314bb9a83a5971b,
    0xca93255d13dd08eb,
    0xead17086492da759,
    0x6d36b717fe4d62f9,
    0xe57ff0846630b2b4,
    0x030ce9044a2b14d4,
];

/// Crates whose source files model documented behaviour and must cite their sources.
const CITING_CRATES: &[&str] = &[
    "lpc43xx-hal",
    "lpc40xx-hal",
    "helixlt-bsp",
    "hxpkg",
    "hxupdate",
    "adsp2146x-defs",
];

/// Source files of those crates that model no documented behaviour (glue, CLI, test support).
const CITATION_EXEMPT: &[&str] = &[
    "crates/adsp2146x-defs/src/bin/gen.rs", // generator command line
    "crates/hxupdate/src/testpkg.rs",       // synthetic test packages
];

/// A citation: a spec, a manual, a standard or one of our own format documents.
const CITATION_MARKERS: &[&str] = &[
    "spec 0",
    "spec 1",
    "§",
    "UM10",
    "Table ",
    "PGR",
    "HWR",
    "data sheet",
    "datasheet",
    "loader manual",
    "JEDEC",
    "USB 2",
    "UAC2",
    "USB MIDI",
    "gABI",
    "DWARF",
    "ISO",
    "RFC",
    "IEEE",
    "docs/",
    "SVD",
    "usbip_protocol",
    "ARM",
    "Armv7",
    "Armv6",
    "TRM",
    "chapter",
    "ch. ",
    "USB/IP",
    "remote serial protocol",
    "Debug Adapter Protocol",
];

/// The register crates hold code made from files whose terms are not stated
/// (docs/third-party.md): `cargo publish` must refuse them, and everything that builds on them.
// TRLC-LINKS: REQ-SDK-070
#[test]
fn no_crate_can_be_published() {
    let root = repo_root();
    let open: Vec<String> = tracked_files()
        .into_iter()
        .filter(|f| f.ends_with("Cargo.toml"))
        .filter(|f| {
            let text = fs::read_to_string(root.join(f)).unwrap_or_default();
            let locked = text.lines().any(|l| l == "publish = false");
            text.contains("[package]") && !locked
        })
        .collect();
    assert!(open.is_empty(), "no `publish = false`: {open:?}");
}

/// The text of a file that a check needs: without it nothing would be compared.
// TRLC-LINKS: REQ-SDK-070
fn needed_text(path: &std::path::Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

// TRLC-LINKS: REQ-SDK-070
#[test]
fn dependencies_recorded() {
    let root = repo_root();
    // A crate pulled in through a sibling repository's path dependency is recorded by that sibling.
    let mut listed = needed_text(&root.join("docs/third-party.md"));
    for sib in SIBLINGS {
        listed += &needed_text(&root.join("..").join(sib).join("docs/third-party.md"));
    }
    let files = tracked_files();
    let locks: Vec<_> = files.iter().filter(|f| f.ends_with("Cargo.lock")).collect();
    assert!(!locks.is_empty(), "no Cargo.lock is tracked");
    let mut missing = Vec::new();
    for f in locks {
        let lock = needed_text(&root.join(f));
        let crates: Vec<&str> = lock
            .split("[[package]]")
            .filter_map(registry_crate)
            .collect();
        assert!(!crates.is_empty(), "{f}: no registry crate found");
        let unlisted = crates
            .iter()
            .filter(|c| !listed.contains(&format!("`{c}`")));
        missing.extend(unlisted.map(|c| format!("{f}: {c}")));
    }
    assert!(
        missing.is_empty(),
        "registry crates missing from docs/third-party.md: {missing:?}"
    );
}

/// The registry crate that a `[[package]]` entry of a Cargo.lock names, if it comes from a registry.
fn registry_crate(pkg: &str) -> Option<&str> {
    let name = pkg
        .lines()
        .find_map(|l| l.strip_prefix("name = \""))
        .map(|s| s.trim_end_matches('"'))?;
    pkg.contains("source = \"registry+").then_some(name)
}

/// The notice is let through in its own file, and only word for word.
// TRLC-LINKS: REQ-SDK-070
#[test]
fn only_the_notice_may_name_the_maker() {
    let readme = fs::read_to_string(repo_root().join("README.md")).expect("the README");
    let rest = without_notice("README.md", &readme);
    assert!(rest.len() < readme.len(), "the README lacks the notice");
    assert_eq!(rest.lines().count(), readme.lines().count());
    assert_eq!(without_notice("docs/ci.md", &readme), readme);
    let changed = readme.replace("not affiliated", "affiliated");
    assert_eq!(without_notice("README.md", &changed), changed);
}

// TRLC-LINKS: REQ-SDK-070
#[test]
fn no_vendor_names() {
    let root = repo_root();
    let mut hits = Vec::new();
    for f in tracked_files() {
        if let Some(text) = small_text_file(&root.join(&f)) {
            hits.extend(vendor_name_hits(&f, &without_notice(&f, &text)));
        }
    }
    assert!(hits.is_empty(), "vendor names found: {hits:?}");
}

/// A readable file of at most 8 MiB without NUL bytes, as text.
fn small_text_file(path: &std::path::Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let text_like = bytes.len() <= 8 << 20 && !bytes.contains(&0);
    text_like.then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// `file:line` once for every word of `text` that starts a vendor name.
fn vendor_name_hits(f: &str, text: &str) -> Vec<String> {
    text.lines()
        .enumerate()
        .flat_map(|(n, line)| std::iter::repeat_n(format!("{f}:{}", n + 1), vendor_names_in(line)))
        .collect()
}

/// Words of `line` that, alone or with the next word (spaced or joined), are a vendor name.
fn vendor_names_in(line: &str) -> usize {
    let words: Vec<&str> = line
        .split(|c: char| !(c.is_alphanumeric() || c == '-'))
        .filter(|w| !w.is_empty())
        .collect();
    (0..words.len())
        .filter(|&i| starts_vendor_name(&words, i))
        .count()
}

/// `words[i]`, or it with `words[i + 1]`, hashes to a vendor name.
fn starts_vendor_name(words: &[&str], i: usize) -> bool {
    let mut cands = vec![words[i].to_string()];
    if let Some(next) = words.get(i + 1) {
        cands.push(format!("{} {}", words[i], next));
        cands.push(format!("{}{}", words[i], next));
    }
    cands.iter().any(|c| VENDOR_HASHES.contains(&fnv1a(c)))
}

/// Content this project made itself, allowed despite the ban (prefix, suffix); each with its reason.
/// Every allowed file must have its sha256 listed in `<prefix>README.md` (its provenance record),
/// so a file without a recorded provenance cannot use the exception.
const CONTENT_ALLOWED: &[(&str, &str)] = &[];

const BANNED_EXT: &[&str] = &[
    ".hxf", ".bin", ".img", ".ldr", ".dxe", ".doj", ".dlb", ".nam", ".wav", ".aif", ".aiff",
    ".flac", ".pcap", ".pcapng", ".sal", ".elf", ".hex",
];

// TRLC-LINKS: REQ-SDK-071
#[test]
fn no_firmware_or_content_files() {
    let mut bad = Vec::new();
    for f in tracked_files() {
        if let Some((p, _)) = CONTENT_ALLOWED
            .iter()
            .find(|(p, x)| f.starts_with(p) && f.ends_with(x))
        {
            bad.extend(unrecorded_provenance(&f, p));
            continue;
        }
        if is_banned_file(&f) {
            bad.push(f);
        }
    }
    bad.truncate(20);
    assert!(
        bad.is_empty(),
        "firmware, content or build files are tracked: {bad:?}"
    );
}

/// Inside a build directory, or with a firmware / content extension.
fn is_banned_file(f: &str) -> bool {
    let low = f.to_lowercase();
    let in_build_dir = low.split('/').any(|p| p == "target");
    in_build_dir || BANNED_EXT.iter().any(|e| low.ends_with(e))
}

/// An allowed content file whose sha256 is not recorded in `<prefix>README.md`.
fn unrecorded_provenance(f: &str, prefix: &str) -> Option<String> {
    let readme = fs::read_to_string(repo_root().join(prefix).join("README.md")).unwrap_or_default();
    let out = std::process::Command::new("sha256sum")
        .arg(repo_root().join(f))
        .output()
        .expect("sha256sum");
    let sum = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    let recorded = sum.len() == 64 && readme.contains(&sum);
    (!recorded).then(|| format!("{f} (sha256 {sum} not recorded in {prefix}README.md)"))
}

/// Files that define or test the assembler's loop-check switch itself.
const LOOP_CHECK_DEFINITIONS: &[&str] = &[];

/// A build script, CI workflow or tool call must not switch off the hardware-loop restriction
/// check (PGR 4-54..4-74), unless the same line names the PGR exception and carries
/// `loop-check exception (reviewed`.
// TRLC-LINKS: REQ-SDK-032
#[test]
fn hardware_loop_check_not_disabled() {
    let root = repo_root();
    let mut bad = Vec::new();
    for f in tracked_files() {
        if loop_check_exempt(&f) {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(&f)) else {
            continue;
        };
        bad.extend(
            text.lines()
                .enumerate()
                .filter(|(_, line)| disables_loop_check(line))
                .map(|(n, _)| format!("{f}:{}", n + 1)),
        );
    }
    assert!(
        bad.is_empty(),
        "hardware-loop check switched off without a reviewed PGR exception: {bad:?}"
    );
}

/// Files that may name the switch: its definitions, and the policy and model files.
fn loop_check_exempt(f: &str) -> bool {
    let definition = LOOP_CHECK_DEFINITIONS.contains(&f);
    let policy_or_model = ["crates/repo-policy/", "policy/", "model/"]
        .iter()
        .any(|p| f.starts_with(p));
    definition || policy_or_model
}

/// The line switches the check off without naming a reviewed PGR exception.
fn disables_loop_check(line: &str) -> bool {
    let off =
        line.contains("--no-loop-check") || line.replace(' ', "").contains("no_loop_check:true");
    let reviewed = line.contains("PGR ") && line.contains("loop-check exception (reviewed");
    off && !reviewed
}

// TRLC-LINKS: REQ-SDK-070
#[test]
fn behaviour_files_cite_sources() {
    let root = repo_root();
    let mut bad = Vec::new();
    for f in tracked_files() {
        let Some(rest) = f.strip_prefix("crates/") else {
            continue;
        };
        let krate = rest.split('/').next().unwrap_or("");
        if !CITING_CRATES.contains(&krate) || !f.contains("/src/") || !f.ends_with(".rs") {
            continue;
        }
        if CITATION_EXEMPT.contains(&f.as_str()) {
            continue;
        }
        let text = fs::read_to_string(root.join(&f)).unwrap_or_default();
        if !CITATION_MARKERS.iter().any(|m| text.contains(m)) {
            bad.push(f);
        }
    }
    assert!(
        bad.is_empty(),
        "source files without a source citation: {bad:?}"
    );
}

/// DSP index registers (II…) hold only the low address bits (HWR p. 3-4): DSP C and assembly
/// must not compare or subtract them against addresses directly, only through
/// `dma_index_of` / `dma_index_eq` (crates/adsp2146x-defs/include/adsp2146x_dma.h).
// TRLC-LINKS: REQ-SDK-070
#[test]
fn dma_index_registers_compared_through_helper() {
    let root = repo_root();
    let mut bad = Vec::new();
    for f in tracked_files() {
        if !is_checked_dsp_source(&f) {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(&f)) else {
            continue;
        };
        bad.extend(
            text.lines()
                .enumerate()
                .filter(|(_, line)| reads_index_register(line))
                .map(|(n, line)| format!("{f}:{}: {}", n + 1, line.trim())),
        );
    }
    assert!(
        bad.is_empty(),
        "DMA index register read outside dma_index_of/dma_index_eq: {bad:?}"
    );
}

/// DSP C or assembly in the templates or the register headers, except the headers that define
/// the registers and the helpers.
fn is_checked_dsp_source(f: &str) -> bool {
    let c_or_asm = [".c", ".h", ".s"].iter().any(|e| f.ends_with(e));
    let dsp_dir =
        f.starts_with("templates/dsp/") || f.starts_with("crates/adsp2146x-defs/include/");
    let defining = f.ends_with("adsp2146x.h") || f.ends_with("adsp2146x_dma.h");
    c_or_asm && dsp_dir && !defining
}

/// A code line that reads an index register into arithmetic or a comparison without the helper.
fn reads_index_register(line: &str) -> bool {
    let t = line.trim_start();
    if ["*", "/*", "//"].iter().any(|p| t.starts_with(p)) {
        return false; // comment line
    }
    let code = line
        .split("/*")
        .next()
        .unwrap_or("")
        .split("//")
        .next()
        .unwrap_or("");
    if !has_index_register(code) || code.contains("dma_index_") {
        return false;
    }
    // Writing an index register (`REG(IISPI) = …`) is fine; reading it into arithmetic
    // or a comparison is not.
    let is_write = code
        .split_once('=')
        .is_some_and(|(lhs, rhs)| has_index_register(lhs) && !rhs.starts_with('='));
    let compares = ["==", "!=", "<", ">", " - "]
        .iter()
        .any(|op| code.contains(op));
    !is_write || compares
}

/// An II… register name (IISPI, IISPIB, IISP0A, …) as a whole word.
fn has_index_register(code: &str) -> bool {
    code.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| {
            w.len() > 2
                && w.starts_with("II")
                && w[2..]
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
}
