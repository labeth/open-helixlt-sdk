// ENGMODEL-OWNER-UNIT: FU-SDK-XTASK
//! Build of the `templates/dsp` firmware with open-sharc-toolchain:
//!
//! 1. host test of the OHL link protocol (`test/ohl_test.c`) when a host C compiler (`cc`) exists;
//! 2. toolchain binaries `sharc-cc`, `sharc-as`, `sharc-ldr` built with cargo from the
//!    toolchain repository (env `SHARC_TOOLCHAIN`, default the sibling `../open-sharc-toolchain`);
//! 3. `sharc-cc -c` for each `src/*.c`, `sharc-as --strict-dag` for each `src/*.s` (no DAG
//!    register is the data of a same-DAG access, loads included: toolchain docs/assembler.md
//!    rule R1, PGR 9-13, 9-56, 6-15);
//! 4. link with `sharc-cc` as the driver (it adds crt0, libsharc-rt and the default ADSP-21469
//!    memory map, and calls sharc-ld), then `sharc-loopcheck --strict-dag` over the image;
//! 5. `sharc-ldr build` into the 32-bit SPI-slave boot stream `target/images/dsp.ldr`
//!    (spec 03 §3.1) with the toolchain's built-in boot kernel, checked with `sharc-ldr walk`.
//!
//! A tool the toolchain does not provide yet is reported by name.
use crate::{check_mark, places, run, Ctx, Image};
use helixlt_bsp::ohl;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Toolchain binaries the build needs.
const TOOLS: [&str; 4] = ["sharc-cc", "sharc-as", "sharc-ldr", "sharc-loopcheck"];

/// The template's directories and the built toolchain.
struct DspBuild<'a> {
    ctx: &'a Ctx,
    /// `templates/dsp`.
    tpl: PathBuf,
    /// The register headers of adsp2146x-defs.
    defs: PathBuf,
    /// `target/dsp/<profile>`.
    work: PathBuf,
    /// Directory of the toolchain binaries.
    bins: PathBuf,
}

// TRLC-LINKS: REQ-SDK-030
// TRLC-LINKS: REQ-SDK-031
pub fn build(ctx: &Ctx) -> Result<Vec<Image>, String> {
    let tpl = ctx.root.join("templates/dsp");
    let defs = ctx.root.join("crates/adsp2146x-defs/include");
    let work = ctx.root.join("target/dsp").join(ctx.profile());
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;

    host_test(&tpl, &work)?;

    let tc = toolchain_dir(ctx)?;
    let bins = build_tools(ctx, &tc)?;
    let b = DspBuild {
        ctx,
        tpl,
        defs,
        work,
        bins,
    };
    let sources = b.sources()?;
    b.sharc_tests()?;
    // The template, and the bring-up probe's variant that drives no DAI pin (no audio).
    let mut images = Vec::new();
    for (name, defines) in [
        ("dsp", &[][..]),
        ("dsp-probe", &["-DTEMPLATE_NO_AUDIO"][..]),
    ] {
        images.push(b.variant(name, defines, &sources)?);
    }
    Ok(images)
}

impl DspBuild<'_> {
    // TRLC-LINKS: REQ-SDK-030
    fn tool(&self, name: &str) -> PathBuf {
        self.bins.join(name)
    }

    /// The C and assembly sources of `src/` and `ohl/`, sorted.
    // TRLC-LINKS: REQ-SDK-030
    fn sources(&self) -> Result<Vec<PathBuf>, String> {
        let mut sources: Vec<PathBuf> = Vec::new();
        for dir in ["src", "ohl"] {
            sources.extend(
                std::fs::read_dir(self.tpl.join(dir))
                    .map_err(|e| format!("templates/dsp/{dir}: {e}"))?
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| matches!(p.extension().and_then(|x| x.to_str()), Some("c" | "s"))),
            );
        }
        sources.sort();
        Ok(sources)
    }

    /// Compile, link, loop-check and package one variant into `target/images/<name>.ldr`.
    // TRLC-LINKS: REQ-SDK-030
    // TRLC-LINKS: REQ-SDK-031
    fn variant(
        &self,
        name: &'static str,
        defines: &[&str],
        sources: &[PathBuf],
    ) -> Result<Image, String> {
        let dir = self.work.join(name);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut objs = Vec::new();
        for src in sources {
            let obj = dir.join(src.file_name().unwrap()).with_extension("o");
            run(self.compile_cmd(src, defines).arg("-o").arg(&obj))?;
            objs.push(obj);
        }
        let elf = dir.join(format!("{name}.elf"));
        run(Command::new(self.tool("sharc-cc"))
            .args(&objs)
            .arg("-o")
            .arg(&elf))?;
        run(Command::new(self.tool("sharc-loopcheck"))
            .arg("--strict-dag")
            .arg(&elf))?;
        let ldr = self.ctx.out.join(format!("{name}.ldr"));
        run(Command::new(self.tool("sharc-ldr"))
            .arg("build")
            .arg(&elf)
            .arg("-o")
            .arg(&ldr))?;
        run(Command::new(self.tool("sharc-ldr")).arg("walk").arg(&ldr))?;
        let stream = std::fs::read(&ldr).map_err(|e| format!("{}: {e}", ldr.display()))?;
        check_mark(&format!("{name}.ldr"), &stream)?;
        places::check(&format!("{name}.ldr"), &stream, &self.ctx.root)?;
        Ok(Image { name, path: ldr })
    }

    /// `sharc-cc -c <defines>` for C, `sharc-as --strict-dag` for assembly, with the include
    /// directories and the source (the caller adds `-o`).
    // TRLC-LINKS: REQ-SDK-030
    fn compile_cmd(&self, src: &Path, defines: &[&str]) -> Command {
        let is_c = src.extension().is_some_and(|x| x == "c");
        let mut cmd = Command::new(self.tool(if is_c { "sharc-cc" } else { "sharc-as" }));
        if is_c {
            cmd.arg("-c").args(defines);
        } else {
            cmd.arg("--strict-dag");
        }
        for inc in [
            self.tpl.join("include"),
            self.tpl.join("src"),
            self.tpl.join("ohl"),
            self.defs.clone(),
        ] {
            cmd.arg("-I").arg(inc);
        }
        cmd.arg(src);
        cmd
    }
}

/// Compile and run the OHL protocol test on the build host, if it has a C compiler.
// TRLC-LINKS: REQ-SDK-031
fn host_test(tpl: &Path, work: &Path) -> Result<(), String> {
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    if Command::new(&cc).arg("--version").output().is_err() {
        eprintln!("xtask: dsp: no host C compiler ({cc}); skipping test/ohl_test.c");
        return Ok(());
    }
    let exe = work.join("ohl_test");
    run(Command::new(&cc)
        .args(["-std=c99", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(tpl.join("ohl"))
        .arg(tpl.join("test/ohl_test.c"))
        .arg(tpl.join("ohl/ohl.c"))
        .arg("-o")
        .arg(&exe))?;
    run(&mut Command::new(&exe))
}

/// The tests built with sharc-cc and run on the simulated SHARC (sharc-dbg of open-helix-sim).
impl DspBuild<'_> {
    /// Both tests. Skipped with a note when no simulator checkout is found (`SHARC_DBG` names a
    /// sharc-dbg binary).
    // TRLC-LINKS: REQ-SDK-031
    fn sharc_tests(&self) -> Result<(), String> {
        let Some(dbg) = sharc_dbg(self.ctx)? else {
            eprintln!(
                "xtask: dsp: no ../open-helix-sim (or SHARC_DBG); skipping the SHARC runs of test/"
            );
            return Ok(());
        };
        self.ohl_test(&dbg)?;
        self.ready_test(&dbg)
    }

    /// The ready line (`src/ready.s`) with the flag pins held low from outside.
    // TRLC-LINKS: REQ-SDK-030
    fn ready_test(&self, dbg: &Path) -> Result<(), String> {
        let mut objs = Vec::new();
        for src in ["src/ready.s", "test/ready_flags.s", "test/ready_test.c"] {
            let src = self.tpl.join(src);
            let name = src.file_stem().unwrap().to_string_lossy().into_owned();
            let obj = self.work.join(format!("test-{name}.o"));
            run(self.compile_cmd(&src, &[]).arg("-o").arg(&obj))?;
            objs.push(obj);
        }
        let elf = self.work.join("ready_test.elf");
        run(Command::new(self.tool("sharc-cc"))
            .args(&objs)
            .arg("-o")
            .arg(&elf))?;
        let text = run_sharc_test(dbg, &elf, &["ready_test_result"])?;
        let result = printed_value(&text, "ready_test_result");
        eprintln!("xtask: dsp: ready_test on SHARC: result {result:x?}");
        if result == Some(0x600D_0000) {
            Ok(())
        } else {
            Err(format!(
                "ready_test on the simulated SHARC failed (result {result:x?}, expected 0x600d0000; \
                 the bits are explained in test/ready_test.c)"
            ))
        }
    }

    /// The OHL protocol: catches DSP compiler faults the build-host run cannot (known-answer CRC
    /// shared with the Rust `helixlt_bsp::ohl` test, lossy-channel delivery).
    // TRLC-LINKS: REQ-SDK-031
    fn ohl_test(&self, dbg: &Path) -> Result<(), String> {
        let elf = self.work.join("ohl_test.elf");
        run(Command::new(self.tool("sharc-cc"))
            .args([
                "-DOHL_TEST_ON_SHARC",
                "-DOHL_OUT_WORDS=1024u",
                "-DOHL_IN_WORDS=1024u",
                "-I",
            ])
            .arg(self.tpl.join("ohl"))
            .arg(self.tpl.join("test/ohl_test.c"))
            .arg(self.tpl.join("ohl/ohl.c"))
            .arg("-o")
            .arg(&elf))?;
        let names = ["ohl_test_result", "ohl_test_crc", "ohl_test_sum"];
        let text = run_sharc_test(dbg, &elf, &names)?;
        let [result, crc, sum] = names.map(|n| printed_value(&text, n));
        eprintln!("xtask: dsp: ohl_test on SHARC: result {result:x?}, known-answer CRC {crc:x?}");
        let host = checksum_lengths();
        if sum != Some(host) {
            Err(format!(
                "ohl_test on the simulated SHARC: checksums of all lengths {sum:x?}, on the host's side {host:#x}"
            ))
        } else if result == Some(0x600D_0000) && crc == Some(OHL_KNOWN_CRC) {
            Ok(())
        } else {
            Err(format!(
                "ohl_test on the simulated SHARC failed (result {result:x?}, CRC {crc:x?}, expected \
                 0x600d0000 and {OHL_KNOWN_CRC:#x}): the DSP build of ohl.c differs from the host's"
            ))
        }
    }
}

/// The checksums of 0 to all words before the check word of a frame in one word, by the host's side:
/// `checksum_lengths` of test/ohl_test.c with the same words.
// TRLC-LINKS: REQ-SDK-022
fn checksum_lengths() -> u32 {
    let next = |s: &u32| Some(s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223));
    let states = std::iter::successors(Some(1), next).skip(1);
    let words: Vec<u32> = states
        .map(|s| s ^ (s >> 13))
        .take(ohl::FRAME_WORDS - 1)
        .collect();
    (0..=words.len()).fold(0u32, |sum, n| {
        sum.rotate_left(1) ^ ohl::crc32_words(words.get(..n).unwrap_or_default())
    })
}

/// Run a test image in sharc-dbg to its end and print the result words `names`; the output.
// TRLC-LINKS: REQ-SDK-031
fn run_sharc_test(dbg: &Path, elf: &Path, names: &[&str]) -> Result<String, String> {
    let mut child = Command::new(dbg)
        .arg(elf)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", dbg.display()))?;
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().ok_or("sharc-dbg stdin")?;
        let prints: String = names.iter().map(|n| format!("p {n}\n")).collect();
        stdin
            .write_all(format!("c 2000000000\n{prints}q\n").as_bytes())
            .map_err(|e| format!("sharc-dbg: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("sharc-dbg: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The value sharc-dbg printed for `name` (`name @ … Some(<hex>)`).
// TRLC-LINKS: REQ-SDK-031
fn printed_value(text: &str, name: &str) -> Option<u32> {
    text.lines()
        .find_map(|l| {
            l.split_once(&format!("{name} @ "))?
                .1
                .split_once("Some(")?
                .1
                .split_once(')')
        })
        .and_then(|(v, _)| u32::from_str_radix(v, 16).ok())
}

/// CRC of the known-answer frame (same constant in test/ohl_test.c and helixlt_bsp::ohl).
const OHL_KNOWN_CRC: u32 = 0xF7BC_B8B1;

/// sharc-dbg: `SHARC_DBG`, or built from the sibling ../open-helix-sim into target/sim.
// TRLC-LINKS: REQ-SDK-031
fn sharc_dbg(ctx: &Ctx) -> Result<Option<PathBuf>, String> {
    if let Some(p) = std::env::var_os("SHARC_DBG") {
        return Ok(Some(PathBuf::from(p)));
    }
    let repo = ctx.root.join("../open-helix-sim");
    if !repo.join("Cargo.toml").exists() {
        return Ok(None);
    }
    let tdir = ctx.root.join("target/sim");
    run(Command::new("cargo")
        .current_dir(&repo)
        .env_remove("CARGO_TARGET_DIR")
        .args([
            "build",
            "--release",
            "-p",
            "tools",
            "--bin",
            "sharc-dbg",
            "--target-dir",
        ])
        .arg(&tdir))?;
    Ok(Some(tdir.join("release/sharc-dbg")))
}

// TRLC-LINKS: REQ-SDK-031
fn toolchain_dir(ctx: &Ctx) -> Result<PathBuf, String> {
    let dir = match std::env::var_os("SHARC_TOOLCHAIN") {
        Some(d) => PathBuf::from(d),
        None => ctx.root.join("../open-sharc-toolchain"),
    };
    if dir.join("Cargo.toml").is_file() {
        Ok(dir)
    } else {
        Err(format!(
            "open-sharc-toolchain not found at {} (set SHARC_TOOLCHAIN)",
            dir.display()
        ))
    }
}

/// Build the toolchain binaries (release); returns their directory. Errors name any tool the
/// toolchain does not have yet.
// TRLC-LINKS: REQ-SDK-031
fn build_tools(ctx: &Ctx, tc: &Path) -> Result<PathBuf, String> {
    let out = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(tc)
        .output()
        .map_err(|e| format!("cargo metadata in {}: {e}", tc.display()))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(format!("cargo metadata in {}: {why}", tc.display()));
    }
    let meta = String::from_utf8_lossy(&out.stdout);
    let missing: Vec<&str> = TOOLS
        .iter()
        .copied()
        .filter(|t| !has_bin(&meta, t))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "open-sharc-toolchain at {} has no binary yet for: {} (the DSP template sources and \
             its link test are ready; rebuild when the toolchain provides them)",
            tc.display(),
            missing.join(", ")
        ));
    }
    let target = ctx.root.join("target/sharc-toolchain");
    let mut cmd = Command::new("cargo");
    cmd.current_dir(tc)
        .env("CARGO_TARGET_DIR", &target)
        .args(["build", "--release"]);
    for t in TOOLS {
        cmd.args(["--bin", t]);
    }
    run(&mut cmd)?;
    Ok(target.join("release"))
}

/// Does `cargo metadata` output list a binary target named `name`? (A bin target is listed
/// with `"kind":["bin"]` followed by its `"name"`.)
// TRLC-LINKS: REQ-SDK-031
fn has_bin(meta: &str, name: &str) -> bool {
    meta.split("\"kind\":[\"bin\"]").skip(1).any(|rest| {
        rest.split("\"name\":\"")
            .nth(1)
            .is_some_and(|n| n.split('"').next() == Some(name))
    })
}
