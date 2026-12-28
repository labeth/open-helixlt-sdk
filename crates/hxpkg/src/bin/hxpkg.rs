// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! `hxpkg` command line: info, verify, lint, extract, build, rebuild, fix-image,
//! rescue-package.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use hxpkg::lint::{host_word18, lint, Context, Severity};
use hxpkg::manifest::{extract, ExtractRefs, Manifest};
use hxpkg::{describe, images, Archive, Package};

#[derive(Parser)]
#[command(
    name = "hxpkg",
    version,
    about = "Helix LT update-package tool (spec 01)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print the records of a package.
    Info { package: PathBuf },
    /// Check a package against spec 01 (exit 1 on any deviation).
    Verify { package: PathBuf },
    /// Run the safety lints (exit 1 on any error).
    Lint {
        package: PathBuf,
        #[command(flatten)]
        ctx: LintArgs,
    },
    /// Write the record images and a manifest.toml into a directory.
    Extract {
        package: PathBuf,
        dir: PathBuf,
        /// Record this package in the manifest as the compressed stream to reuse.
        #[arg(long)]
        reuse_stream: bool,
    },
    /// Build a package from a manifest.
    Build {
        manifest: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Parse and write back a package; report whether the output is byte-identical.
    Rebuild {
        package: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Recompute the header fields of a host (records 0/1) or panel (record 3) image.
    FixImage {
        #[arg(value_parser = ["host", "panel"])]
        which: String,
        input: PathBuf,
        output: PathBuf,
    },
    /// Package a host image of ours for record 0 alone, with its way back.
    ///
    /// Header words 0x18 and 0x1c come from the vendor package. Writes three files into DIR:
    /// rescue-install.hxf (record 0, our image), rescue-installed.hxf (what the unit holds after
    /// the install, for simulator runs) and rescue-way-back.hxf (record 0, the
    /// vendor's image). The last two hold vendor firmware: do not pass them on.
    RescuePackage {
        /// The host image, in-memory form with its header (spec 02 §4.1).
        image: PathBuf,
        /// The complete vendor package the unit runs.
        #[arg(long)]
        vendor: PathBuf,
        #[arg(long, value_name = "DIR")]
        out_dir: PathBuf,
    },
}

#[derive(clap::Args)]
struct LintArgs {
    /// Panel version word the unit's panel runs (e.g. 0x03150161; default: from the baseline's
    /// record 3).
    #[arg(long, value_parser = parse_u32)]
    unit_panel_version: Option<u32>,
    /// Package the unit currently runs (record 3 comparison, panel version).
    #[arg(long)]
    baseline: Option<PathBuf>,
    /// Accept a changed record 3.
    #[arg(long)]
    force_record3: bool,
    /// Lint as for writing to a real unit (unknowns are errors).
    #[arg(long)]
    device: bool,
}

// TRLC-LINKS: REQ-SDK-042, REQ-SDK-053
fn parse_u32(s: &str) -> Result<u32, String> {
    let t = s.trim_start_matches("0x").trim_start_matches("0X");
    u32::from_str_radix(t, if t.len() == s.len() { 10 } else { 16 }).map_err(|e| e.to_string())
}

// TRLC-LINKS: REQ-SDK-042
fn load(p: &PathBuf) -> Result<Package, String> {
    let d = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Package::parse(&d).map_err(|e| format!("{}: {e}", p.display()))
}

// ENGMODEL-LINKS: IF-SDK-HXPKG-CLI, FLOW-SDK-PKG-INSPECT, DO-SDK-PKG-LISTING
// TRLC-LINKS: REQ-SDK-040, REQ-SDK-041, REQ-SDK-042, REQ-SDK-401
fn run(cli: Cli) -> Result<bool, String> {
    match cli.cmd {
        Cmd::Info { package } => {
            print!("{}", describe(&load(&package)?));
            Ok(true)
        }
        Cmd::Verify { package } => verify(&package),
        Cmd::Lint { package, ctx } => lint_cmd(&package, &ctx),
        Cmd::Extract {
            package,
            dir,
            reuse_stream,
        } => extract_cmd(package, &dir, reuse_stream),
        Cmd::Build { manifest, output } => build(&manifest, &output),
        Cmd::Rebuild { package, output } => rebuild(&package, output),
        Cmd::FixImage {
            which,
            input,
            output,
        } => fix_image(&which, &input, &output),
        Cmd::RescuePackage {
            image,
            vendor,
            out_dir,
        } => rescue_package(&image, &vendor, &out_dir),
    }
}

// ENGMODEL-LINKS: IF-SDK-HXPKG-CLI, FLOW-SDK-PKG-CHECK, DO-SDK-PKG-FINDINGS
// TRLC-LINKS: REQ-SDK-042
fn verify(package: &PathBuf) -> Result<bool, String> {
    let p = load(package)?;
    let bad = p.verify();
    for b in &bad {
        println!("{b}");
    }
    if bad.is_empty() {
        println!(
            "OK: {} records, MD5 {}",
            p.archive.records.len(),
            p.md5_hex()
        );
    }
    Ok(bad.is_empty())
}

// ENGMODEL-LINKS: IF-SDK-HXPKG-CLI, FLOW-SDK-PKG-CHECK, DO-SDK-PKG-FINDINGS, SM-SDK-PKG-CHECK, STATE-PKG-READ, STATE-PKG-ACCEPTED, STATE-PKG-REFUSED
// TRLC-LINKS: REQ-SDK-042, REQ-SDK-053, REQ-SDK-054, REQ-SDK-400
fn lint_cmd(package: &PathBuf, ctx: &LintArgs) -> Result<bool, String> {
    let p = load(package)?;
    let base = ctx.baseline.as_ref().map(load).transpose()?;
    let c = Context {
        // as hxupdate: given, or that of the baseline's record 3 (spec 06 §2)
        unit_panel_version: ctx.unit_panel_version.or_else(|| {
            base.as_ref()
                .and_then(|b| b.archive.record(3))
                .and_then(|r| images::panel_header(&r.image))
                .map(|h| h.version)
        }),
        baseline: base.as_ref(),
        force_record3: ctx.force_record3,
        for_device: ctx.device,
        // only hxupdate's gate, with simulator evidence and the owner's decision
        host_install_ok: false,
        subset_ok: false,
    };
    let r = lint(&p, &c);
    for f in &r.findings {
        println!("{f}");
    }
    let n = r
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .count();
    println!("{n} error(s)");
    Ok(n == 0)
}

// ENGMODEL-LINKS: IF-SDK-HXPKG-CLI, FLOW-SDK-PKG-REBUILD
// TRLC-LINKS: REQ-SDK-041
fn extract_cmd(package: PathBuf, dir: &Path, reuse_stream: bool) -> Result<bool, String> {
    let p = load(&package)?;
    let reuse = reuse_stream.then(|| fs::canonicalize(&package).unwrap_or(package.clone()));
    // The source package is the baseline of its own extract (records 0/1 equal it).
    let src = fs::canonicalize(&package).unwrap_or(package.clone());
    let refs = ExtractRefs {
        reuse_stream: reuse,
        baseline: Some(src),
    };
    let m = extract(&p, dir, refs).map_err(|e| e.to_string())?;
    println!("{} records written to {}", m.records.len(), dir.display());
    Ok(true)
}

// ENGMODEL-LINKS: IF-SDK-HXPKG-CLI, FLOW-SDK-PKG-REBUILD
// TRLC-LINKS: REQ-SDK-040
fn build(manifest: &PathBuf, output: &PathBuf) -> Result<bool, String> {
    let text = fs::read_to_string(manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let m = Manifest::from_toml(&text).map_err(|e| e.to_string())?;
    let base = manifest.parent().map(PathBuf::from).unwrap_or_default();
    let (pkg, bytes) = m.build(&base).map_err(|e| e.to_string())?;
    if !m.simulator_only {
        check_word18(&pkg)?;
    }
    fs::write(output, &bytes).map_err(|e| format!("{}: {e}", output.display()))?;
    println!(
        "{}: {} bytes, archive MD5 {}",
        output.display(),
        bytes.len(),
        pkg.md5_hex()
    );
    let r = lint(&pkg, &Context::default());
    for f in r
        .findings
        .iter()
        .filter(|f| f.severity >= Severity::Warning)
    {
        println!("{f}");
    }
    Ok(true)
}

// TRLC-LINKS: REQ-SDK-041
fn identical(same: bool) -> &'static str {
    if same {
        "identical"
    } else {
        "DIFFERENT"
    }
}

// TRLC-LINKS: REQ-SDK-041
fn rebuild(package: &PathBuf, output: Option<PathBuf>) -> Result<bool, String> {
    let orig = fs::read(package).map_err(|e| e.to_string())?;
    let p = Package::parse(&orig).map_err(|e| e.to_string())?;
    let mut q = p.clone();
    q.archive = Archive::parse(&p.archive.to_bytes()).map_err(|e| e.to_string())?;
    q.commit();
    let out = q.to_bytes(None).map_err(|e| e.to_string())?;
    let same = out == orig;
    println!(
        "archive {}, file {}",
        identical(q.archive_bytes == p.archive_bytes),
        identical(same)
    );
    if let Some(o) = output {
        fs::write(&o, &out).map_err(|e| e.to_string())?;
    }
    Ok(same)
}

// TRLC-LINKS: REQ-SDK-040
fn fix_image(which: &str, input: &PathBuf, output: &PathBuf) -> Result<bool, String> {
    let mut d = fs::read(input).map_err(|e| e.to_string())?;
    let ok = if which == "host" {
        images::fix_host(&mut d)
    } else {
        images::fix_panel(&mut d)
    };
    if !ok {
        return Err("image too short, misaligned, or (panel) sets a protection word".into());
    }
    let left = if which == "host" {
        images::check_host(&d)
    } else {
        images::check_panel(&d)
    };
    for l in &left {
        println!("{l}");
    }
    fs::write(output, &d).map_err(|e| e.to_string())?;
    Ok(left.is_empty())
}

/// A host image of ours in a package that is not for the simulator only has header word 0x18.
// TRLC-LINKS: REQ-SDK-042, REQ-SDK-400
fn check_word18(pkg: &Package) -> Result<(), String> {
    for r in pkg.archive.records.iter().filter(|r| r.index < 2) {
        if images::declares_update_service(&r.image) && host_word18(&r.image) == Some(0) {
            return Err(format!(
                "record {}: host image header word 0x18 is 0: not for a unit. Take it from the \
                 vendor's image (`hxpkg rescue-package`) or set `simulator_only = true`",
                r.index
            ));
        }
    }
    Ok(())
}

/// The packages around a host image of ours in record 0 alone.
#[derive(Debug)]
struct Rescue {
    install: Package,
    /// What the unit holds afterwards: the vendor package with our record 0.
    installed: Package,
    way_back: Package,
}

/// The header words a host image takes from the vendor's (spec 02 §4.1): 0x18 (meaning not
/// known) and 0x1c.
const VENDOR_WORDS: [usize; 2] = [0x18, 0x1c];

/// Set the header words of `image` that are 0 to the vendor's; any other value must be the
/// vendor's already.
// TRLC-LINKS: REQ-SDK-040, REQ-SDK-400
fn take_vendor_words(image: &mut [u8], vendor: &[u8]) -> Result<(), String> {
    for at in VENDOR_WORDS {
        let theirs = vendor
            .get(at..at + 4)
            .ok_or("vendor host image too short")?;
        let ours = image.get_mut(at..at + 4).ok_or("host image too short")?;
        if theirs == [0; 4] {
            return Err(format!("the vendor's host image header word {at:#x} is 0"));
        }
        if ours != [0; 4] && ours != theirs {
            return Err(format!(
                "host image header word {at:#x} is neither 0 nor the vendor's"
            ));
        }
        ours.copy_from_slice(theirs);
    }
    Ok(())
}

/// Build the three packages. `vendor` must be complete and valid, with one host image in records
/// 0 and 1 that is not ours; whether it is a vendor package known to work, hxupdate's gate checks.
// TRLC-LINKS: REQ-SDK-040, REQ-SDK-042, REQ-SDK-400
fn rescue(mut image: Vec<u8>, vendor: &Package) -> Result<Rescue, String> {
    let bad = vendor.verify();
    if !bad.is_empty() || vendor.archive.records.len() != 16 {
        return Err(format!("vendor package: not complete and valid {bad:?}"));
    }
    let (Some(r0), Some(r1)) = (vendor.archive.record(0), vendor.archive.record(1)) else {
        return Err("vendor package: no records 0 and 1".into());
    };
    if r0.image != r1.image || images::declares_update_service(&r0.image) {
        return Err("vendor package: records 0 and 1 do not both hold the vendor's image".into());
    }
    let bad = images::check_host(&r0.image);
    if !bad.is_empty() {
        return Err(format!("vendor host image: {}", bad.join("; ")));
    }
    if !images::declares_update_service(&image) {
        return Err("the host image does not declare the update service (spec 08 §7)".into());
    }
    take_vendor_words(&mut image, &r0.image)?;
    let bad = images::check_host(&image);
    if !bad.is_empty() {
        return Err(format!("host image: {}", bad.join("; ")));
    }
    let mut ours = r0.clone();
    ours.image = image;
    ours.refresh().map_err(|e| e.to_string())?;
    let mut installed = vendor.clone();
    if let Some(r) = installed.archive.record_mut(0) {
        r.clone_from(&ours);
    }
    installed.commit();
    let alone = |r: &hxpkg::Record| Package::new(Archive::new(vec![r.clone()]));
    Ok(Rescue {
        install: alone(&ours),
        installed,
        way_back: alone(r0),
    })
}

// TRLC-LINKS: REQ-SDK-040, REQ-SDK-042, REQ-SDK-400
fn rescue_package(image: &Path, vendor: &PathBuf, out: &Path) -> Result<bool, String> {
    let img = fs::read(image).map_err(|e| format!("{}: {e}", image.display()))?;
    let base = load(vendor)?;
    let r = rescue(img, &base)?;
    // as for a unit; that the gate has evidence for the image is hxupdate's business
    let ctx = Context {
        baseline: Some(&base),
        for_device: true,
        host_install_ok: true,
        ..Context::default()
    };
    let rep = lint(&r.install, &ctx);
    if let Some(f) = rep.errors().next() {
        return Err(format!("lint: {f}"));
    }
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    for (name, p) in [
        ("rescue-install.hxf", &r.install),
        ("rescue-installed.hxf", &r.installed),
        ("rescue-way-back.hxf", &r.way_back),
    ] {
        let path = out.join(name);
        let bytes = p.to_bytes(None).map_err(|e| e.to_string())?;
        fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("{}: archive SHA-256 {}", path.display(), p.sha256_hex());
    }
    let r0 = r.install.archive.records.first();
    if let Some((r0, hash)) = r0.and_then(|x| Some((x, images::rescue_programs(&x.image)?))) {
        let hash: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        println!(
            "build: SHA-256 as built {hash}; record 0: {} bytes, CRC-32 {:#010x} (`hxupdate inspect \
             --build-of rescue-install.hxf` compares both with the unit)",
            r0.image.len(),
            hxpkg::checksum::crc32(&r0.image)
        );
    } else {
        println!(
            "build: not recorded in the image; hxupdate cannot tell whether a unit runs this package"
        );
    }
    println!(
        "rescue-installed.hxf and rescue-way-back.hxf hold vendor firmware: do not pass them on.\n\
         For simulator runs: hxupdate refuses to write rescue-install.hxf to a unit, whatever the options.\n\
         The way back from a unit that runs the rescue image is the whole vendor package, nothing else.\n\
         Write it with the maker's own update program, once the unit runs the maker's firmware again. This\n\
         way was not tried on a unit."
    );
    Ok(true)
}

// ENGMODEL-LINKS: IF-SDK-HXPKG-CLI
// TRLC-LINKS: REQ-SDK-040, REQ-SDK-041, REQ-SDK-042
fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("hxpkg: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hxpkg::literals::{KIND_DATA, KIND_HOST, KIND_HOST_TWIN};
    use hxpkg::{Record, RecordHead};

    /// A stand-in vendor package with host image `host` in both copies.
    fn vendor(host: &[u8]) -> Package {
        let recs = (0..16u32).map(|index| {
            let (kind, img) = match index {
                0 => (KIND_HOST, host.to_vec()),
                1 => (KIND_HOST_TWIN, host.to_vec()),
                3 => (KIND_DATA, images::synth::panel_image(7)),
                _ => (KIND_DATA, vec![index as u8; 8]),
            };
            let version = 0x0380_0000;
            let head = RecordHead {
                index,
                version,
                kind,
            };
            Record::new(head, img).unwrap()
        });
        Package::new(Archive::new(recs.collect()))
    }

    fn host(words: [u32; 2], ours: bool) -> Vec<u8> {
        let mut h = images::synth::host_image(0x400);
        for (at, w) in VENDOR_WORDS.into_iter().zip(words) {
            h[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }
        if ours {
            h[0x100..][..images::HOST_SERVICE_TAG.len()].copy_from_slice(images::HOST_SERVICE_TAG);
            images::fix_host(&mut h);
        }
        h
    }

    const WORDS: [u32; 2] = [0x1008_1234, 0x20];

    // TRLC-LINKS: REQ-SDK-040, REQ-SDK-400
    #[test]
    fn rescue_packages_fit_together() {
        let v = vendor(&host(WORDS, false));
        let r = rescue(host([0, 0], true), &v).unwrap();
        for p in [&r.install, &r.installed, &r.way_back] {
            assert!(p.verify().is_empty(), "{:?}", p.verify());
        }
        // the header words are the vendor's
        let ours = &r.install.archive.records[0];
        assert_eq!(
            ours.image[0x18..0x20],
            v.archive.records[0].image[0x18..0x20]
        );
        assert_eq!(r.install.archive.records.len(), 1);
        // installed: the vendor package but for record 0; the way back restores it exactly
        assert_eq!(r.installed.archive.records[0], *ours);
        assert_eq!(r.installed.archive.records[1..], v.archive.records[1..]);
        let mut back = r.installed.clone();
        back.archive.records[0].clone_from(&r.way_back.archive.records[0]);
        back.commit();
        assert_eq!(back.sha256_hex(), v.sha256_hex());
    }

    // TRLC-LINKS: REQ-SDK-040, REQ-SDK-042, REQ-SDK-400
    #[test]
    fn rescue_package_writes_three_files() {
        let d = std::env::temp_dir().join(format!("hxpkg-rescue-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let v = vendor(&host(WORDS, false));
        let (vp, ip) = (d.join("vendor.hxf"), d.join("host.bin"));
        fs::write(&vp, v.to_bytes(None).unwrap()).unwrap();
        fs::write(&ip, host([0, 0], true)).unwrap();
        let out = d.join("out");
        assert!(rescue_package(&ip, &vp, &out).unwrap());
        let want = rescue(host([0, 0], true), &v).unwrap();
        for (name, p) in [
            ("rescue-install.hxf", want.install),
            ("rescue-installed.hxf", want.installed),
            ("rescue-way-back.hxf", want.way_back),
        ] {
            assert_eq!(load(&out.join(name)).unwrap().archive, p.archive, "{name}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    // TRLC-LINKS: REQ-SDK-042, REQ-SDK-400
    #[test]
    fn rescue_package_refusals() {
        let v = vendor(&host(WORDS, false));
        let no = |img: Vec<u8>, v: &Package| rescue(img, v).unwrap_err();
        assert!(no(host([1, 0], true), &v).contains("neither 0 nor the vendor's"));
        assert!(no(host(WORDS, false), &v).contains("does not declare"));
        let zero = vendor(&host([0, 0x20], false));
        assert!(no(host([0, 0], true), &zero).contains("header word 0x18 is 0"));
        // not the vendor's own two copies, or not all records
        assert!(no(host([0, 0], true), &vendor(&host(WORDS, true))).contains("do not both"));
        let mut part = v.clone();
        part.archive.records.truncate(15);
        part.commit();
        assert!(no(host([0, 0], true), &part).contains("not complete"));
        let mut img = host([0, 0], true);
        img[0x200] ^= 1;
        assert!(no(img, &v).contains("CRC"));
    }

    // TRLC-LINKS: REQ-SDK-042, REQ-SDK-400
    #[test]
    fn build_refuses_header_word_0x18_of_0_for_a_unit() {
        let d = std::env::temp_dir().join(format!("hxpkg-word18-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let (m, out) = (d.join("manifest.toml"), d.join("out.hxf"));
        let try_build = |words, extra: &str| {
            fs::write(d.join("h.bin"), host(words, true)).unwrap();
            let text = format!(
                "version = \"3.80.0\"\n{extra}\n[[record]]\nindex = 0\nkind = 2\nimage = \"h.bin\"\n"
            );
            fs::write(&m, text).unwrap();
            let _ = fs::remove_file(&out);
            build(&m, &out)
        };
        assert!(try_build([0, 0x20], "").unwrap_err().contains("0x18 is 0"));
        assert!(!out.exists());
        assert!(try_build([0, 0x20], "simulator_only = true").is_ok());
        assert!(try_build(WORDS, "").is_ok() && out.exists());
        let _ = fs::remove_dir_all(&d);
    }
}
