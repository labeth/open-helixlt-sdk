// ENGMODEL-OWNER-UNIT: FU-SDK-XTASK
//! `cargo xtask build [--release]`: builds every firmware template (host M4 + M0, panel, DSP),
//! writes the images to `target/images/`, packages them (`dev.hxf`, simulator only), and (with
//! `run`) starts them in the simulator.
//!
//! Each template has its own module with one `build` function returning the produced images.

mod dsp;
mod host;
mod package;
mod panel;
mod places;
mod tools;

use std::path::{Path, PathBuf};
use std::process::Command;

/// Shared build context.
pub struct Ctx {
    /// Repository root.
    pub root: PathBuf,
    /// `target/images/`.
    pub out: PathBuf,
    pub release: bool,
}

impl Ctx {
    // TRLC-LINKS: REQ-SDK-031
    pub fn profile(&self) -> &'static str {
        if self.release {
            "release"
        } else {
            "debug"
        }
    }
}

/// Run a command, failing with its description.
// TRLC-LINKS: REQ-SDK-031
pub fn run(cmd: &mut Command) -> Result<(), String> {
    let desc = format!("{cmd:?}");
    let st = cmd.status().map_err(|e| format!("{desc}: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("{desc}: {st}"))
    }
}

/// An image a template produced.
pub struct Image {
    pub name: &'static str,
    pub path: PathBuf,
}

/// Every program for a unit has to hold the project's mark, by which `hxupdate` refuses it.
// TRLC-LINKS: REQ-SDK-517
fn check_mark(name: &str, image: &[u8]) -> Result<(), String> {
    if hxpkg::images::has_own_mark(image) {
        return Ok(());
    }
    Err(format!(
        "{name}: the mark of this project is missing (hxpkg::images::OWN_MARK)"
    ))
}

// TRLC-LINKS: REQ-SDK-031
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

// TRLC-LINKS: REQ-SDK-031
fn usage() -> ! {
    eprintln!(
        "usage: cargo xtask <build|run|link-test|panel-test|wwdt-test|tools|probe --sim> [--release] [--only host|panel|dsp] [--dsp-ldr FILE]\n\
         build:     build all templates into target/images/\n\
         run:       build, then run them in helixlt-sim (env HELIXLT_SIM or ../open-helixlt-sim)\n\
         link-test: build the DSP template, then the DSP link resync test in a reduced board\n\
         panel-test: build, then check host → panel frames on the wire (simulator)\n\
         wwdt-test: build, then check the watchdog resets the simulated chip\n\
         tools:     build hxpkg and hxupdate for passing on, into target/tools/\n\
         probe:     build the bring-up probe and run it in the simulator (docs/bringup-probe.md); not for a unit"
    );
    std::process::exit(2);
}

/// Command line options besides `--release`.
struct Opts {
    cmd: String,
    /// `--only host|panel|dsp`; `dsp` by default for `link-test` and `probe`.
    only: Option<String>,
    /// `--dsp-ldr FILE`: an existing DSP boot stream (e.g. another project's engine) instead of
    /// building templates/dsp.
    dsp_ldr: Option<String>,
    /// `--sim` (probe).
    sim: bool,
}

/// The argument after `flag`.
// TRLC-LINKS: REQ-SDK-031
fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

impl Opts {
    // ENGMODEL-LINKS: TR-XT-ONLY, EVT-XT-ONLY-SELECTED
    // TRLC-LINKS: REQ-SDK-031
    fn parse(cmd: &str, args: &[String]) -> Opts {
        let only = flag_value(args, "--only")
            .or_else(|| matches!(cmd, "link-test" | "probe").then(|| "dsp".to_string()));
        Opts {
            cmd: cmd.to_string(),
            only,
            dsp_ldr: flag_value(args, "--dsp-ldr"),
            sim: args.iter().any(|a| a == "--sim"),
        }
    }

    /// The build step `name` is left out (`--only`, or the DSP stream given by `--dsp-ldr`).
    // ENGMODEL-LINKS: TR-XT-ONLY
    // TRLC-LINKS: REQ-SDK-031
    fn skips(&self, name: &str) -> bool {
        let other_only = self.only.as_deref().is_some_and(|o| o != name);
        other_only || (name == "dsp" && self.dsp_ldr.is_some())
    }
}

type BuildFn = fn(&Ctx) -> Result<Vec<Image>, String>;
/// The DSP stream is built first: the host template embeds it when present.
const STEPS: [(&str, BuildFn); 3] = [
    ("dsp", dsp::build),
    ("panel", panel::build),
    ("host", host::build),
];

type CommandFn = fn(&Ctx, &Opts, &[Image]) -> Result<(), String>;
/// What each command does after the build.
const COMMANDS: [(&str, CommandFn); 6] = [
    ("build", |_, _, _| Ok(())),
    ("probe", |ctx, opts, _| host::probe(ctx, opts.sim)),
    ("wwdt-test", |ctx, _, _| host::wwdt_test(ctx)),
    ("panel-test", |ctx, _, _| host::panel_test(ctx)),
    ("link-test", |ctx, _, _| host::link_test(ctx)),
    ("run", |ctx, _, images| host::run_sim(ctx, images)),
];

// ENGMODEL-LINKS: IF-SDK-XTASK, FLOW-SDK-BUILD-AND-SIMULATE, DO-SDK-FIRMWARE-IMAGE
// ENGMODEL-LINKS: SM-SDK-XT-BUILD, STATE-XT-DONE, STATE-XT-FAILED
// TRLC-LINKS: REQ-SDK-031
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else { usage() };
    let release = args.iter().any(|a| a == "--release");
    let opts = Opts::parse(cmd, &args);
    let root = root();
    let ctx = Ctx {
        out: root.join("target/images"),
        root,
        release,
    };
    std::fs::create_dir_all(&ctx.out).expect("create target/images");

    if opts.cmd == "tools" {
        return tools::main(&ctx);
    }
    let (images, build_failed) = build_images(&ctx, &opts);
    for i in &images {
        println!("{:8} {}", i.name, i.path.display());
    }
    let command_failed = run_command(&ctx, &opts, &images);
    if build_failed || command_failed {
        std::process::exit(1);
    }
}

/// Build the selected templates (and, for a full build, the development package); the images
/// and whether a step failed.
// ENGMODEL-LINKS: STATE-XT-BUILDING, STATE-XT-PACKAGING, TR-XT-STEP-OK, TR-XT-STEP-FAIL, TR-XT-PACKAGE, TR-XT-SKIP-PACKAGE, EVT-XT-STEPS-DONE
// TRLC-LINKS: REQ-SDK-031
fn build_images(ctx: &Ctx, opts: &Opts) -> (Vec<Image>, bool) {
    let mut images = Vec::new();
    let mut failed = false;
    use_dsp_ldr(ctx, opts);
    for (name, f) in STEPS {
        if opts.skips(name) {
            continue;
        }
        failed |= collect(name, f(ctx), &mut images);
    }
    // The development package needs every image of this build.
    if opts.only.is_none() && !failed {
        failed = collect("package", package::build(ctx), &mut images);
    }
    (images, failed)
}

/// Drop a previous build's DSP stream when the DSP template is rebuilt; copy `--dsp-ldr` in.
// TRLC-LINKS: REQ-SDK-031
fn use_dsp_ldr(ctx: &Ctx, opts: &Opts) {
    if opts.only.as_deref().is_none_or(|o| o == "dsp") && opts.dsp_ldr.is_none() {
        let _ = std::fs::remove_file(ctx.out.join("dsp.ldr"));
    }
    let Some(p) = &opts.dsp_ldr else { return };
    if let Err(e) = std::fs::copy(p, ctx.out.join("dsp.ldr")) {
        eprintln!("xtask: --dsp-ldr {p}: {e}");
        std::process::exit(1);
    }
}

/// Add a step's images; true (after reporting it) if the step failed.
// ENGMODEL-LINKS: EVT-XT-STEP-OK, EVT-XT-STEP-FAIL, TR-XT-PACKAGE-OK, TR-XT-PACKAGE-FAIL
// TRLC-LINKS: REQ-SDK-031
fn collect(name: &str, r: Result<Vec<Image>, String>, images: &mut Vec<Image>) -> bool {
    match r {
        Ok(v) => {
            images.extend(v);
            false
        }
        Err(e) => {
            eprintln!("xtask: {name}: {e}");
            true
        }
    }
}

/// Run the command after the build; true (after reporting it) if it failed.
// ENGMODEL-LINKS: STATE-XT-COMMAND, TR-XT-COMMAND-OK, TR-XT-COMMAND-OK-AFTER-FAILURE, TR-XT-COMMAND-FAIL, EVT-XT-COMMAND-OK, EVT-XT-COMMAND-FAIL
// TRLC-LINKS: REQ-SDK-031
fn run_command(ctx: &Ctx, opts: &Opts, images: &[Image]) -> bool {
    let Some((_, f)) = COMMANDS.iter().find(|(name, _)| *name == opts.cmd) else {
        usage()
    };
    let Err(e) = f(ctx, opts, images) else {
        return false;
    };
    eprintln!("xtask: {}: {e}", opts.cmd);
    true
}

#[cfg(test)]
mod tests {
    // TRLC-LINKS: REQ-SDK-517
    #[test]
    fn a_program_without_the_mark_is_an_error() {
        assert!(super::check_mark("x", b"0123open-helixlt:own").is_ok());
        assert!(super::check_mark("x", b"0123open-helixlt own").is_err());
    }
}
