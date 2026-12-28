// ENGMODEL-OWNER-UNIT: FU-SDK-XTASK
//! No program that is built here names a directory of the computer that built it: the compiler puts
//! source paths into panic messages and debug information, and a home directory names its owner.
use std::path::{Path, PathBuf};
use std::process::Command;

/// The directories that must not get into a program, and what stands there instead: the home
/// directory, cargo's packages and the folder of the checkouts. The compiler takes the last that fits.
// TRLC-LINKS: REQ-SDK-307
fn own_places(root: &Path) -> Result<Vec<(String, &'static str)>, String> {
    let beside = root.join("..");
    let beside = beside
        .canonicalize()
        .map_err(|e| format!("{}: {e}", beside.display()))?;
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or("neither HOME nor USERPROFILE is set")?;
    let cargo = std::env::var_os("CARGO_HOME").map(PathBuf::from);
    let cargo = cargo.unwrap_or_else(|| home.join(".cargo"));
    let places = [(home, "home"), (cargo, "cargo"), (beside, ".")];
    Ok(places
        .map(|(p, name)| (p.display().to_string(), name))
        .to_vec())
}

/// Have the cargo build `cmd` write names in place of the directories. Given as a setting, it adds to the
/// flags of `.cargo/config.toml`; RUSTFLAGS in the environment would replace them.
// TRLC-LINKS: REQ-SDK-307
pub fn hide(cmd: &mut Command, root: &Path) -> Result<(), String> {
    cmd.arg("--config").arg(setting(&own_places(root)?));
    Ok(())
}

// TRLC-LINKS: REQ-SDK-307
fn setting(places: &[(String, &str)]) -> String {
    let flags: Vec<String> = places
        .iter()
        .map(|(p, name)| format!("{:?}", format!("--remap-path-prefix={p}={name}")))
        .collect();
    format!("target.'cfg(all())'.rustflags=[{}]", flags.join(","))
}

/// An error if the program `bytes` names one of the directories.
// TRLC-LINKS: REQ-SDK-307
pub fn check(name: &str, bytes: &[u8], root: &Path) -> Result<(), String> {
    match named(bytes, &own_places(root)?) {
        None => Ok(()),
        Some(p) => Err(format!("{name} names a directory of this computer: {p}")),
    }
}

/// Write the program `name` into the folder of the images, unless it names one of the directories.
// TRLC-LINKS: REQ-SDK-307, REQ-SDK-031
pub fn write(ctx: &crate::Ctx, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    check(name, bytes, &ctx.root)?;
    let path = ctx.out.join(name);
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// The first of `places` that `bytes` hold.
// TRLC-LINKS: REQ-SDK-307
fn named<'a>(bytes: &[u8], places: &'a [(String, &str)]) -> Option<&'a str> {
    let holds = |p: &&str| bytes.windows(p.len()).any(|w| w == p.as_bytes());
    places.iter().map(|(p, _)| p.as_str()).find(holds)
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-307
    #[test]
    fn a_directory_of_this_computer_is_found() {
        let places = own_places(&crate::root()).unwrap();
        assert_eq!(places.len(), 3);
        for (p, _) in &places {
            let program = [b"\0panic at ", p.as_bytes(), b"/x.rs"].concat();
            assert!(named(&program, &places).is_some(), "{p}");
        }
        assert_eq!(named(b"panic at ./open-helixlt-sdk/x.rs", &places), None);
    }

    // TRLC-LINKS: REQ-SDK-307
    #[test]
    fn the_setting_quotes_the_directories() {
        let two = [("/a b".to_string(), "."), ("C:\\c".to_string(), "cargo")];
        assert_eq!(
            setting(&two),
            r#"target.'cfg(all())'.rustflags=["--remap-path-prefix=/a b=.","--remap-path-prefix=C:\\c=cargo"]"#
        );
    }

    /// A project that starts from a template has the setting from the template.
    // TRLC-LINKS: REQ-SDK-307
    #[test]
    fn the_templates_bring_the_setting() {
        for t in ["host", "panel"] {
            let dir = crate::root().join("templates").join(t);
            let config = std::fs::read_to_string(dir.join(".cargo/config.toml")).unwrap();
            assert!(config.contains("\nrustc-wrapper = \"./rustc.sh\"\n"), "{t}");
            let mut cmd = Command::new(dir.join("rustc.sh"));
            cmd.args(["echo", "a b"])
                .env("HOME", "/h o")
                .env_remove("CARGO_HOME");
            let said = String::from_utf8(cmd.output().unwrap().stdout).unwrap();
            assert_eq!(
                said.trim(),
                "a b --remap-path-prefix=/h o=home --remap-path-prefix=/h o/.cargo=cargo"
            );
        }
    }
}
