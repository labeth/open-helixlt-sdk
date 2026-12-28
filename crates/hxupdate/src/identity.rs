// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Which hxupdate build is running: its version, git commit and the SHA-256 of its binary, for
//! the update log and the evidence lines. The device gate counts simulator evidence only from a
//! client with this one's wire digest ([`same_wire`]; PROTOCOL.md §1).

use std::path::Path;
use std::sync::OnceLock;

/// The git commit this program was built from (`-dirty`: with local changes; `unknown`: outside
/// a git checkout).
pub const COMMIT: &str = env!("HXUPDATE_COMMIT");

/// SHA-256 (hex) over every source that can change what this client sends to a unit (`build.rs`:
/// this crate and hxpkg without the files that only judge evidence, the manifests, the lockfile).
/// Two builds with one digest send the same bytes to the same unit; the binary's own hash differs
/// with every change of the gate or of the build directory, so it is recorded but not compared.
pub const WIRE: &str = env!("HXUPDATE_WIRE");

/// SHA-256 (hex) of the running program's file, or `unknown`. Read once: call it before a session
/// is opened.
// TRLC-LINKS: REQ-SDK-055
pub fn binary_sha256() -> &'static str {
    static SHA: OnceLock<String> = OnceLock::new();
    SHA.get_or_init(|| {
        // On Linux the link names the running program also when its file was replaced since.
        let link = Path::new("/proc/self/exe");
        std::fs::read(link)
            .or_else(|_| std::env::current_exe().and_then(std::fs::read))
            .map_or_else(|_| "unknown".into(), |b| hxpkg::checksum::sha256_hex(&b))
    })
}

/// The identity as one word, `COMMIT/BINARY_SHA256/WIRE` (`client=` in an evidence line).
// TRLC-LINKS: REQ-SDK-052
pub fn token() -> String {
    format!("{COMMIT}/{}/{WIRE}", binary_sha256())
}

/// The evidence line's client (`client=`, a [`token`]) sends what this one sends.
// TRLC-LINKS: REQ-SDK-052
pub fn same_wire(client: Option<&str>) -> bool {
    client.and_then(|c| c.split('/').nth(2)) == Some(WIRE)
}

/// The identity an update log names ([`line`]), as a [`token`]; `None` if it names none, or two.
// TRLC-LINKS: REQ-SDK-052
pub fn from_log(log: &str) -> Option<String> {
    let mut found = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("client: hxupdate "))
        .map(|l| {
            let field = |k: &str| l.split_whitespace().find_map(|w| w.strip_prefix(k));
            Some(format!(
                "{}/{}/{}",
                field("commit=")?,
                field("binary-sha256=")?,
                field("wire=")?
            ))
        });
    let first = found.next()??;
    found.all(|x| x.as_ref() == Some(&first)).then_some(first)
}

/// The identity as a line of the update log.
// TRLC-LINKS: REQ-SDK-055
pub fn line() -> String {
    format!(
        "client: hxupdate {} commit={COMMIT} binary-sha256={} wire={WIRE}",
        env!("CARGO_PKG_VERSION"),
        binary_sha256()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-055
    #[test]
    fn a_log_names_its_client() {
        assert_eq!(WIRE.len(), 64);
        let log = format!("{}\npackage: sha256=00\n", line());
        assert_eq!(from_log(&log), Some(token()));
        assert!(same_wire(Some(&token())));
    }

    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-055
    /// Appended by the same client: one identity; by another, or without a digest: none.
    #[test]
    fn a_log_of_two_clients_names_none() {
        let log = format!("{}\npackage: sha256=00\n", line());
        let other = log.replace(WIRE, &"0".repeat(64));
        let undigested = "client: hxupdate 0.1.0 commit=c binary-sha256=b\n";
        for (text, want) in [
            (format!("{log}{log}"), Some(token())),
            (format!("{log}{other}"), None),
            (undigested.to_string(), None),
            ("package: sha256=00\n".to_string(), None),
        ] {
            assert_eq!(from_log(&text), want, "{text}");
        }
        assert!(!same_wire(from_log(&other).as_deref()));
        // another binary or commit of the same wire sources is the same client on the wire
        assert!(same_wire(Some(&format!("c0ffee/ab12/{WIRE}"))));
        for bad in [None, Some("-"), Some("c0ffee/ab12"), Some(WIRE)] {
            assert!(!same_wire(bad), "{bad:?}");
        }
    }
}
