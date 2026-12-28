// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! `hxpkg`: read, verify, print, lint and build Helix LT update packages.
//!
//! Format: `open-helixlt` spec 01 (container, records, CRCs, MD5), with the record header
//! field +0x14 being the Fletcher pair the unit checks after writing (see
//! spec 08 §7.5). Partition map: spec 09 §2.1. Image headers checked by the
//! unit: spec 02 §4.1 (host) and spec 06 §2.1 (panel).
//!
//! The crate contains no vendor data. Constants the unit checks are in [`literals`] and listed
//! in `docs/interop-literals.md`.

pub mod archive;
pub mod checksum;
pub mod devpkg;
pub mod iff;
pub mod images;
pub mod lint;
pub mod literals;
pub mod manifest;
pub mod package;
pub mod partition;

pub use archive::{Archive, Record, RecordHead};
pub use package::Package;

use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The input does not follow the format.
    Format(String),
    /// The manifest is invalid.
    Manifest(String),
    Io(String),
}

impl std::fmt::Display for Error {
    // TRLC-LINKS: REQ-SDK-042
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Format(m) => write!(f, "format: {m}"),
            Error::Manifest(m) => write!(f, "manifest: {m}"),
            Error::Io(m) => write!(f, "io: {m}"),
        }
    }
}

impl std::error::Error for Error {}

// TRLC-LINKS: REQ-SDK-401
fn kind_name(kind: u32) -> &'static str {
    match kind {
        literals::KIND_HOST => "host image",
        literals::KIND_HOST_TWIN => "host image twin",
        literals::KIND_DATA => "data",
        _ => "unknown kind",
    }
}

/// Human-readable description of a package.
// ENGMODEL-LINKS: FLOW-SDK-PKG-INSPECT, DO-SDK-PKG-LISTING
// TRLC-LINKS: REQ-SDK-401
pub fn describe(pkg: &Package) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "archive: {:#x} bytes, MD5 {}",
        pkg.archive_bytes.len(),
        pkg.md5_hex()
    );
    let _ = writeln!(s, "compressed: {:#x} bytes", pkg.compressed.len());
    if let Some(r) = pkg.archive.records.first() {
        let v = archive::version_parts(r.version)
            .map(|(a, b, c)| format!("{a}.{b}.{c}"))
            .unwrap_or_else(|| "?".into());
        let _ = writeln!(s, "version: {v} ({:#010x})", r.version);
    }
    let _ = writeln!(
        s,
        "{:>3} {:>4} {:<16} {:>10} {:>10} {:>17}  partition",
        "idx", "kind", "", "size", "crc", "fletcher"
    );
    for r in &pkg.archive.records {
        let f = r.stored_fletcher();
        let part = partition::for_record(r.index)
            .map(|p| format!("hdr {:#08x} cap {:#x}", p.header_lba, p.capacity))
            .unwrap_or_else(|| "none".into());
        let _ = writeln!(
            s,
            "{:>3} {:>4} {:<16} {:>#10x} {:>10} {:08x}.{:08x}  {part}",
            r.index,
            r.kind,
            kind_name(r.kind),
            r.size,
            format!("{:08x}", r.crc),
            f.a,
            f.b
        );
        let panel = images::panel_header(&r.image).filter(|_| r.index == 3);
        if let Some(h) = panel {
            let _ = writeln!(s, "    panel image version {:#010x}", h.version);
        }
    }
    s
}
