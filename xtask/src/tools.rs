// ENGMODEL-OWNER-UNIT: FU-SDK-XTASK
//! `cargo xtask tools`: the command line tools as they are passed on. A plain `cargo build` leaves
//! the directories of the computer in them.
use crate::{places, run, Ctx};
use std::path::PathBuf;
use std::process::Command;

const TOOLS: [&str; 2] = ["hxpkg", "hxupdate"];

// TRLC-LINKS: REQ-SDK-307
pub fn main(ctx: &Ctx) {
    match build(ctx) {
        Ok(paths) => paths.iter().for_each(|p| println!("{}", p.display())),
        Err(e) => {
            eprintln!("xtask: tools: {e}");
            std::process::exit(1);
        }
    }
}

/// Build the tools (release) in a folder of their own; a tool that names a directory of this
/// computer is an error, and is removed.
// TRLC-LINKS: REQ-SDK-307
fn build(ctx: &Ctx) -> Result<Vec<PathBuf>, String> {
    let tdir = ctx.root.join("target/tools");
    let mut cmd = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    cmd.current_dir(&ctx.root)
        .env_remove("CARGO_TARGET_DIR")
        .args(["build", "--release", "--target-dir"])
        .arg(&tdir);
    for t in TOOLS {
        cmd.args(["-p", t]);
    }
    places::hide(&mut cmd, &ctx.root)?;
    run(&mut cmd)?;
    let exe = |t| {
        tdir.join("release")
            .join(t)
            .with_extension(std::env::consts::EXE_EXTENSION)
    };
    let mut paths = Vec::new();
    for t in TOOLS {
        let path = exe(t);
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if let Err(e) = places::check(t, &bytes, &ctx.root) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        paths.push(path);
    }
    Ok(paths)
}
