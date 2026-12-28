// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! Development packages for the simulator: our own host, DSP and panel images in records 0–3,
//! placeholders for the records without open content yet (4–15).

use crate::archive::{Archive, Record, RecordHead};
use crate::images;
use crate::lint::{self, Context, Report};
use crate::literals::{KIND_DATA, KIND_HOST, KIND_HOST_TWIN};
use crate::package::Package;
use crate::Error;

/// Images of a development build, in memory (little-endian word) form.
pub struct Images<'a> {
    /// Host image (spec 02 §4.1); written as records 0 and 1.
    pub host: &'a [u8],
    /// DSP boot stream (record 2).
    pub dsp: &'a [u8],
    /// Panel image with its header (spec 06 §2.1), record 3.
    pub panel: &'a [u8],
}

/// Build the package and lint it for the simulator. Fails if an image breaks a rule the unit
/// checks (host image, panel image, sizes); placeholders are reported as info.
// TRLC-LINKS: REQ-SDK-040, REQ-SDK-042
pub fn build(version: u32, img: &Images) -> Result<(Package, Report), Error> {
    let host = images::check_host(img.host);
    if !host.is_empty() {
        return Err(Error::Format(format!("host image: {}", host.join("; "))));
    }
    let panel = images::check_panel(img.panel);
    if !panel.is_empty() {
        return Err(Error::Format(format!("panel image: {}", panel.join("; "))));
    }
    let images = [
        (KIND_HOST, img.host),
        (KIND_HOST_TWIN, img.host),
        (KIND_DATA, img.dsp),
        (KIND_DATA, img.panel),
    ];
    let mut recs = (0u32..)
        .zip(images)
        .map(|(index, (kind, image))| {
            let head = RecordHead {
                index,
                version,
                kind,
            };
            Record::new(head, image.to_vec())
        })
        .collect::<Result<Vec<_>, _>>()?;
    recs.extend((4..16).map(|i| lint::placeholder(i, version)));
    let pkg = Package::new(Archive::new(recs));
    let ctx = Context {
        unit_panel_version: images::panel_header(img.panel).map(|h| h.version),
        ..Default::default()
    };
    let rep = lint::lint(&pkg, &ctx);
    if let Some(f) = rep.errors().next() {
        return Err(Error::Format(format!("lint: {f}")));
    }
    Ok((pkg, rep))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::synth;
    use crate::lint::{Rule, Severity};

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn builds_and_refuses_for_a_unit() {
        let host = synth::host_image(0x400);
        let panel = synth::panel_image(5);
        let dsp = vec![1u8; 64];
        let imgs = Images {
            host: &host,
            dsp: &dsp,
            panel: &panel,
        };
        let (pkg, rep) = build(0x0001_0000, &imgs).unwrap();
        assert_eq!(pkg.archive.records.len(), 16);
        assert!(pkg.verify().is_empty());
        assert!(rep
            .findings
            .iter()
            .any(|f| f.rule == Rule::Placeholder && f.severity == Severity::Info));
        let back = Package::parse(&pkg.to_bytes(None).unwrap()).unwrap();
        let ctx = Context {
            unit_panel_version: Some(5),
            baseline: Some(&back),
            for_device: true,
            ..Default::default()
        };
        assert!(lint::lint(&back, &ctx)
            .errors()
            .any(|f| f.rule == Rule::Placeholder));
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn rejects_bad_images() {
        let mut host = synth::host_image(0x400);
        host[0x100] ^= 1;
        let panel = synth::panel_image(5);
        let imgs = Images {
            host: &host,
            dsp: &[0; 4],
            panel: &panel,
        };
        assert!(build(1 << 16, &imgs).is_err());
        let host = synth::host_image(0x400);
        let mut panel = synth::panel_image(5);
        panel[20] ^= 1;
        let imgs = Images {
            host: &host,
            dsp: &[0; 4],
            panel: &panel,
        };
        assert!(build(1 << 16, &imgs).is_err());
    }
}
