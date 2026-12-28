// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Synthetic packages for tests and the simulator demo: all 16 records, valid headers and
//! checksums, no vendor content.

use hxpkg::images::synth;
use hxpkg::literals::{KIND_DATA, KIND_HOST, KIND_HOST_TWIN};
use hxpkg::{Archive, Package, Record, RecordHead};

/// A package with version word `version` and a panel image of `panel_version`. Images are
/// small (a few KiB) so that power-cut sweeps over every chunk stay fast.
// TRLC-LINKS: REQ-SDK-071
pub fn synth_package(version: u32, panel_version: u32) -> Package {
    synth_package_sized(version, panel_version, 0x1800)
}

/// As [`synth_package`] with data images of `data_len` bytes (multiple of 4).
// TRLC-LINKS: REQ-SDK-071
pub fn synth_package_sized(version: u32, panel_version: u32, data_len: usize) -> Package {
    let mut host = synth::host_image(0x2000);
    // Make the host image depend on the version so different packages differ.
    host[0x40..0x44].copy_from_slice(&version.to_le_bytes());
    hxpkg::images::fix_host(&mut host);
    let panel = synth::panel_image(panel_version);
    let recs = (0..16u32)
        .map(|i| {
            let (kind, img) = match i {
                0 => (KIND_HOST, host.clone()),
                1 => (KIND_HOST_TWIN, host.clone()),
                3 => (KIND_DATA, panel.clone()),
                _ => (
                    KIND_DATA,
                    (0..data_len)
                        .map(|b| (b as u32 ^ i ^ version >> 16) as u8)
                        .collect(),
                ),
            };
            Record::new(
                RecordHead {
                    index: i,
                    version,
                    kind,
                },
                img,
            )
            .expect("synthetic record")
        })
        .collect();
    Package::new(Archive::new(recs))
}

/// Record 0 alone with a stand-in for a packaged rescue image, whose hash as built is `programs`.
// TRLC-LINKS: REQ-SDK-071, REQ-SDK-525
pub fn packaged_rescue(pkg: &Package, programs: [u8; 32]) -> Package {
    let holds = with_rescue_stand_in(pkg);
    let mut r = holds.archive.records.first().expect("record 0").clone();
    let at = r.image.len().saturating_sub(64) & !3;
    synth::put_rescue_config(&mut r.image, at, programs);
    r.refresh().expect("same length");
    Package::new(Archive::new(vec![r]))
}

/// `pkg` with a host image in record 0 that declares our update service: what a unit with a
/// rescue image installed holds. A stand-in for the simulator: the vendor's image with our tag, not
/// a program that runs. A record 0 that declares the service already stays.
// TRLC-LINKS: REQ-SDK-071, REQ-SDK-513
pub fn with_rescue_stand_in(pkg: &Package) -> Package {
    let mut p = pkg.clone();
    let tag = hxpkg::images::HOST_SERVICE_TAG;
    if let Some(r) = p.archive.record_mut(0) {
        if !hxpkg::images::declares_update_service(&r.image) {
            if let Some(at) = r.image.get_mut(0x200..0x200 + tag.len()) {
                at.copy_from_slice(tag);
            }
            hxpkg::images::fix_host(&mut r.image);
            r.refresh().expect("same length");
        }
    }
    p.commit();
    p
}
