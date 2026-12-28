// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! Build a package from images and a TOML manifest, and extract one into that form.
//!
//! ```toml
//! version = "3.80.0"          # MAJOR.MINOR.PATCH, written as MMmmpp00 (spec 01 §4)
//! compression = 9             # zlib level, default 9
//! reuse_stream = "orig.hxf"   # optional: keep this package's compressed bytes if the
//!                             # archive is identical (byte-identical rebuild)
//!
//! [[record]]
//! index = 0
//! kind = 2
//! image = "00_host.bin"       # path relative to the manifest
//! form = "memory"             # "memory" (default, as the processor uses it) or "stored"
//! ```
//!
//! CRCs, sizes, the word count and the Fletcher pair are always computed; images are never
//! modified (use `hxpkg fix-image` for the host and panel image headers).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::archive::{parse_version, version_parts, Archive, Record, RecordHead};
use crate::checksum::swap_words;
use crate::package::{Package, Stream};
use crate::Error;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reuse_stream: Option<PathBuf>,
    /// The package the unit runs. Records 0/1 (host firmware, with update mode) must equal it,
    /// or declare the spec 08 §7 update service, or the manifest must be `simulator_only`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<PathBuf>,
    /// Allow a host image without the update-service declaration: for the simulator only (the
    /// gate refuses such a package for a unit).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub simulator_only: bool,
    #[serde(rename = "record")]
    pub records: Vec<RecordEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RecordEntry {
    pub index: u32,
    pub kind: u32,
    pub image: PathBuf,
    #[serde(default, skip_serializing_if = "Form::is_memory")]
    pub form: Form,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Form {
    /// In-memory (little-endian words), as a firmware build produces it.
    #[default]
    Memory,
    /// Stored form as in the archive (every word byte-reversed).
    Stored,
}

impl Form {
    // TRLC-LINKS: REQ-SDK-041
    fn is_memory(&self) -> bool {
        *self == Form::Memory
    }
}

impl Manifest {
    // TRLC-LINKS: REQ-SDK-041
    pub fn from_toml(s: &str) -> Result<Self, Error> {
        toml::from_str(s).map_err(|e| Error::Manifest(e.to_string()))
    }

    // TRLC-LINKS: REQ-SDK-041
    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("manifest serialises")
    }

    /// Build the package. `base` is the directory relative paths resolve against.
    // TRLC-LINKS: REQ-SDK-041
    // ENGMODEL-LINKS: IF-SDK-PKG-MANIFEST, FLOW-SDK-PKG-REBUILD, DO-SDK-PKG-MANIFEST, DO-SDK-PACKAGE
    pub fn build(&self, base: &Path) -> Result<(Package, Vec<u8>), Error> {
        let version = parse_version(&self.version)?;
        let mut recs = Vec::new();
        for e in &self.records {
            let img = read_image(base, e)?;
            recs.push(Record::new(
                RecordHead {
                    index: e.index,
                    version,
                    kind: e.kind,
                },
                img,
            )?);
        }
        check_order(&recs)?;
        let pkg = Package::new(Archive::new(recs));
        self.check_host_records(&pkg, base)?;
        let stream = self.stream(&pkg, base)?;
        let bytes = pkg.to_bytes(Some(stream))?;
        Ok((pkg, bytes))
    }

    /// The compressed stream to write: `reuse_stream`'s bytes if its archive is identical.
    // TRLC-LINKS: REQ-SDK-041
    fn stream(&self, pkg: &Package, base: &Path) -> Result<Stream, Error> {
        let level = Stream::Level(self.compression.unwrap_or(9));
        let Some(p) = &self.reuse_stream else {
            return Ok(level);
        };
        let path = base.join(p);
        let data =
            fs::read(&path).map_err(|err| Error::Io(format!("{}: {err}", path.display())))?;
        let other = Package::parse(&data)?;
        if other.archive_bytes == pkg.archive_bytes {
            Ok(Stream::Reuse(other.compressed))
        } else {
            Ok(level)
        }
    }
}

/// A record image in in-memory form, read from its manifest entry.
// TRLC-LINKS: REQ-SDK-041
fn read_image(base: &Path, e: &RecordEntry) -> Result<Vec<u8>, Error> {
    let path = base.join(&e.image);
    let raw = fs::read(&path).map_err(|err| Error::Io(format!("{}: {err}", path.display())))?;
    if raw.len() % 4 != 0 {
        return Err(Error::Format(format!(
            "{}: length {} is not a multiple of 4",
            path.display(),
            raw.len()
        )));
    }
    Ok(match e.form {
        Form::Memory => raw,
        Form::Stored => swap_words(&raw),
    })
}

/// Records must be listed in index order 0, 1, 2, … without gaps (spec 01 §4).
// TRLC-LINKS: REQ-SDK-041
fn check_order(recs: &[Record]) -> Result<(), Error> {
    let mut sorted: Vec<u32> = recs.iter().map(|r| r.index).collect();
    sorted.sort_unstable();
    let gapless = sorted == (0..recs.len() as u32).collect::<Vec<_>>();
    if !gapless || recs.iter().enumerate().any(|(i, r)| r.index as usize != i) {
        return Err(Error::Manifest(
            "records must be listed in index order 0, 1, 2, … without gaps (spec 01 §4)".into(),
        ));
    }
    Ok(())
}

impl Manifest {
    /// Records 0/1 hold the host firmware and with it update mode (spec 08 §7.1): refuse to
    /// build a package that replaces them with an image not declaring the update service,
    /// unless it equals the baseline or the manifest is for the simulator only.
    // TRLC-LINKS: REQ-SDK-400
    fn check_host_records(&self, pkg: &Package, base: &Path) -> Result<(), Error> {
        let baseline = match &self.baseline {
            Some(p) => {
                let path = base.join(p);
                let data =
                    fs::read(&path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
                Some(Package::parse(&data)?)
            }
            None => None,
        };
        for i in 0..2 {
            let Some(r) = pkg.archive.record(i) else {
                continue;
            };
            let same = baseline
                .as_ref()
                .and_then(|b| b.archive.record(i))
                .is_some_and(|b| crate::images::same_partition(r, b));
            if !same && !crate::images::declares_update_service(&r.image) && !self.simulator_only {
                return Err(Error::Manifest(format!(
                    "record {i} replaces the host firmware (and update mode) with an image that does \
                     not declare a spec 08 §7 update service: not installable; give `baseline` (the \
                     package the unit runs) or set `simulator_only = true`"
                )));
            }
        }
        Ok(())
    }
}

/// Packages an extracted manifest refers to (its `reuse_stream` and `baseline`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractRefs {
    pub reuse_stream: Option<PathBuf>,
    pub baseline: Option<PathBuf>,
}

/// Write every record image (in-memory form) and a manifest into `dir`.
// TRLC-LINKS: REQ-SDK-041
// ENGMODEL-LINKS: IF-SDK-PKG-MANIFEST, FLOW-SDK-PKG-REBUILD, DO-SDK-PKG-MANIFEST
pub fn extract(pkg: &Package, dir: &Path, refs: ExtractRefs) -> Result<Manifest, Error> {
    fs::create_dir_all(dir).map_err(|e| Error::Io(format!("{}: {e}", dir.display())))?;
    let version = pkg
        .archive
        .records
        .first()
        .map(|r| r.version)
        .unwrap_or_default();
    let (a, b, c) = version_parts(version)
        .ok_or_else(|| Error::Format(format!("version word {version:#010x} is not MMmmpp00")))?;
    let mut records = Vec::new();
    for r in &pkg.archive.records {
        let name = format!("{:02}_k{}.bin", r.index, r.kind);
        let path = dir.join(&name);
        fs::write(&path, &r.image).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        records.push(RecordEntry {
            index: r.index,
            kind: r.kind,
            image: name.into(),
            form: Form::Memory,
        });
    }
    let m = Manifest {
        version: format!("{a}.{b}.{c}"),
        compression: None,
        reuse_stream: refs.reuse_stream,
        baseline: refs.baseline,
        simulator_only: false,
        records,
    };
    let path = dir.join("manifest.toml");
    fs::write(&path, m.to_toml()).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hxpkg-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    // TRLC-LINKS: REQ-SDK-041
    #[test]
    fn build_extract_rebuild_identical() {
        let d = tmpdir("roundtrip");
        fs::write(d.join("a.bin"), [1u8, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        fs::write(d.join("b.bin"), [8u8, 7, 6, 5]).unwrap();
        let m = Manifest::from_toml(
            r#"
version = "1.2.3"
simulator_only = true
[[record]]
index = 0
kind = 6
image = "a.bin"
[[record]]
index = 1
kind = 6
image = "b.bin"
form = "stored"
"#,
        )
        .unwrap();
        let (pkg, bytes) = m.build(&d).unwrap();
        assert_eq!(pkg.archive.records[1].image, vec![5, 6, 7, 8]);
        assert_eq!(pkg.archive.records[0].version, 0x0102_0300);
        fs::write(d.join("p.hxf"), &bytes).unwrap();
        let parsed = Package::parse(&bytes).unwrap();
        assert!(parsed.verify().is_empty());
        let e = d.join("ex");
        let refs = ExtractRefs {
            reuse_stream: Some("../p.hxf".into()),
            baseline: Some("../p.hxf".into()),
        };
        let m2 = extract(&parsed, &e, refs).unwrap();
        assert!(
            !m2.simulator_only,
            "an extract keeps 0/1 by baseline, not by the simulator flag"
        );
        let m3 =
            Manifest::from_toml(&fs::read_to_string(e.join("manifest.toml")).unwrap()).unwrap();
        assert_eq!(m2, m3);
        let (_, again) = m3.build(&e).unwrap();
        assert_eq!(again, bytes);
        let _ = fs::remove_dir_all(&d);
    }

    // TRLC-LINKS: REQ-SDK-041
    #[test]
    fn manifest_errors() {
        assert!(Manifest::from_toml("version = \"1.0.0\"\nfoo = 1\nrecord = []").is_err());
        let d = tmpdir("errors");
        fs::write(d.join("a.bin"), [0u8; 3]).unwrap();
        let m = Manifest::from_toml(
            "version = \"1.0.0\"\n[[record]]\nindex = 0\nkind = 6\nimage = \"a.bin\"\n",
        )
        .unwrap();
        assert!(m.build(&d).is_err());
        fs::write(d.join("a.bin"), [0u8; 4]).unwrap();
        let m = Manifest::from_toml(
            "version = \"1.0.0\"\n[[record]]\nindex = 1\nkind = 6\nimage = \"a.bin\"\n",
        )
        .unwrap();
        assert!(m.build(&d).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    // TRLC-LINKS: REQ-SDK-042
    // TRLC-LINKS: REQ-SDK-400
    #[test]
    fn host_records_refused_without_baseline_or_declaration() {
        let d = tmpdir("host");
        fs::write(d.join("h.bin"), [0u8; 8]).unwrap();
        let toml = |extra: &str| {
            Manifest::from_toml(&format!(
                "version = \"1.0.0\"\n{extra}\n[[record]]\nindex = 0\nkind = 2\nimage = \"h.bin\"\n"
            ))
            .unwrap()
        };
        let e = toml("").build(&d).unwrap_err();
        assert!(format!("{e}").contains("not installable"), "{e}");
        assert!(toml("simulator_only = true").build(&d).is_ok());
        let mut img = vec![0u8; 64];
        img[8..8 + crate::images::HOST_SERVICE_TAG.len()]
            .copy_from_slice(crate::images::HOST_SERVICE_TAG);
        fs::write(d.join("h.bin"), &img).unwrap();
        assert!(toml("").build(&d).is_ok(), "declared image builds");
        let _ = fs::remove_dir_all(&d);
    }
}
