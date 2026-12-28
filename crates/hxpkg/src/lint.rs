// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! Safety lints: what must hold before a package may be written to a unit.
//!
//! Errors block `hxupdate update`; warnings are printed and need no flag. The rules come from
//! `docs/architecture.md` (safety rules) and the specs cited on each [`Rule`].

use std::fmt;

use crate::archive::{Record, RecordHead};
use crate::images;
use crate::package::Package;
use crate::partition;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// Rule identifiers (stable; printed and accepted by `--allow`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// Container, record header, CRC, Fletcher or MD5 deviates from spec 01.
    Structure,
    /// Record index has an unexpected kind (spec 01 §5, spec 09 §2.1).
    Kind,
    /// Image does not fit its partition (spec 09 §2.1).
    Size,
    /// Not all 16 records present; the unit checks all 16 partitions at start-up (spec 09 §2.1).
    Incomplete,
    /// Host image header, CRC or size invalid (spec 02 §4.1).
    HostImage,
    /// Records 0 and 1 (host image and its twin) are not a valid identical pair.
    Twin,
    /// Panel image header, checksum, vector signature or protection word invalid (spec 06 §2.1).
    PanelImage,
    /// Panel image version differs from the version the unit's panel reports (spec 06 §2:
    /// the host reflashes the panel on every boot until they match).
    PanelVersion,
    /// Record 3 (panel firmware) changed against the baseline.
    Record3Changed,
    /// Informational notes on device behaviour around a record.
    Note,
    /// A placeholder record (all-zero image of at most 64 bytes): fine in the simulator, but on
    /// a unit it would replace real content (assets, presets, IR table).
    Placeholder,
    /// Records 0/1 (host firmware, which provides update mode) differ from the unit's: allowed
    /// only for a host image that declares the spec 08 §7 service and has evidence for it.
    HostRecords,
    /// Record word count (descriptor N) below 0x80 or inconsistent with the size: the unit
    /// does not check N and its read-back breaks (spec 08 §7.4).
    WordCount,
}

/// [`Rule::id`] strings in declaration order of [`Rule`].
const RULE_IDS: [&str; 13] = [
    "structure",
    "kind",
    "size",
    "incomplete",
    "host-image",
    "twin",
    "panel-image",
    "panel-version",
    "record3",
    "note",
    "placeholder",
    "host-records",
    "word-count",
];

impl Rule {
    // TRLC-LINKS: REQ-SDK-042
    pub fn id(self) -> &'static str {
        RULE_IDS
            .get(self as usize)
            .copied()
            .expect("RULE_IDS has one id per Rule")
    }

    /// A finding of this rule.
    // TRLC-LINKS: REQ-SDK-042
    fn finding(self, severity: Severity, record: Option<u32>, message: String) -> Finding {
        Finding {
            severity,
            rule: self,
            record,
            message,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub rule: Rule,
    pub record: Option<u32>,
    pub message: String,
}

impl fmt::Display for Finding {
    // TRLC-LINKS: REQ-SDK-042
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self.severity {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        match self.record {
            Some(r) => write!(f, "{s}[{}] record {r}: {}", self.rule.id(), self.message),
            None => write!(f, "{s}[{}]: {}", self.rule.id(), self.message),
        }
    }
}

/// What the linter knows about the target.
#[derive(Clone, Debug, Default)]
pub struct Context<'a> {
    /// Panel firmware version word the unit's panel runs: given by the user, or that of the
    /// baseline's record 3 (the update service cannot report it). Unknown = the panel-version
    /// rule is an error for a device target.
    pub unit_panel_version: Option<u32>,
    /// The package currently on the unit (or the last vendor package), to detect record changes.
    pub baseline: Option<&'a Package>,
    /// Accept a changed record 3 (the panel firmware); still requires a matching version.
    pub force_record3: bool,
    /// Lints for writing to a real unit: unknowns become errors.
    pub for_device: bool,
    /// The gate has evidence that the package's host image runs a working spec 08 §7 update
    /// service, and the owner decided to install it (only the gate sets this).
    pub host_install_ok: bool,
    /// The gate accepts this subset package for a unit (its rules: hxupdate `PROTOCOL.md` §4a;
    /// only the gate sets this). Nothing but the missing positions is accepted with it.
    pub subset_ok: bool,
}

impl Context<'_> {
    /// `device` when linting for a real unit, `simulator` otherwise.
    // TRLC-LINKS: REQ-SDK-042
    // ENGMODEL-LINKS: TR-PKG-TARGET-DEVICE, EVT-PKG-DEVICE-TARGET
    fn severity(&self, device: Severity, simulator: Severity) -> Severity {
        if self.for_device {
            device
        } else {
            simulator
        }
    }
}

pub struct Report {
    pub findings: Vec<Finding>,
}

impl Report {
    // TRLC-LINKS: REQ-SDK-042
    pub fn errors(&self) -> impl Iterator<Item = &Finding> {
        self.findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
    }
    // TRLC-LINKS: REQ-SDK-042
    pub fn has_errors(&self) -> bool {
        self.errors().next().is_some()
    }
}

/// Run every lint over a package.
// TRLC-LINKS: REQ-SDK-042
// ENGMODEL-LINKS: STATE-PKG-PARSED, TR-PKG-ACCEPT, TR-PKG-REFUSE, EVT-PKG-LINT-DONE, TR-PKG-PLACEHOLDER-UNIT, TR-PKG-PLACEHOLDER-SIM, EVT-PKG-PLACEHOLDER-FOUND
pub fn lint(pkg: &Package, ctx: &Context) -> Report {
    let mut out = Vec::new();
    lint_structure(pkg, ctx, &mut out);
    let recs = &pkg.archive.records;
    let mut seen = [false; 16];
    for r in recs {
        lint_record(r, &mut seen, &mut out);
    }
    out.extend(lint_incomplete(recs.len(), &seen, ctx));
    for r in recs.iter().filter(|r| is_placeholder(r)) {
        out.push(Rule::Placeholder.finding(
            ctx.severity(Severity::Error, Severity::Info),
            Some(r.index),
            "placeholder image (all zero, ≤ 64 bytes): for the simulator only".into(),
        ));
    }
    lint_twin(pkg.archive.record(0), pkg.archive.record(1), &mut out);
    for i in 0..2u32 {
        if let Some(r) = pkg.archive.record(i) {
            out.extend(lint_host_record(i, r, ctx));
            out.extend(lint_host_word18(i, r, ctx));
        }
    }
    out.extend(lint_unit_host_copies(pkg, ctx));
    if let Some(r3) = pkg.archive.record(3) {
        lint_panel(r3, ctx, &mut out);
    }
    Report { findings: out }
}

/// Records absent from the package (the unit checks all 16 partitions at start-up).
// TRLC-LINKS: REQ-SDK-042
fn lint_incomplete(records: usize, seen: &[bool; 16], ctx: &Context) -> Option<Finding> {
    let complete = records == 16 && seen.iter().all(|&s| s);
    if complete {
        return None;
    }
    let missing: Vec<usize> = (0..16).filter(|&i| seen.get(i) == Some(&false)).collect();
    Some(Rule::Incomplete.finding(
        ctx.severity(Severity::Warning, Severity::Info),
        None,
        format!(
            "records {missing:?} absent: the unit's partitions for them must already hold \
                  the same version, or it stays in update mode"
        ),
    ))
}

/// Container-level problems ([`Package::verify`]).
// TRLC-LINKS: REQ-SDK-042
// ENGMODEL-LINKS: TR-PKG-CHECK-FAILS, EVT-PKG-CHECK-FAILS
fn lint_structure(pkg: &Package, ctx: &Context, out: &mut Vec<Finding>) {
    // A subset package (fewer than 16 records, indices ascending) is fine for the simulator
    // (spec 01 §5: records are identified by index, not position) but is not something the
    // vendor ships: an error for a unit, unless the gate accepts it.
    let ascending = pkg
        .archive
        .records
        .windows(2)
        .all(|w| matches!(w, [a, b] if a.index < b.index));
    for m in pkg.verify() {
        let position = ascending && m.starts_with("record at position ");
        let finding = if position && ctx.subset_ok {
            Rule::Structure.finding(
                Severity::Warning,
                None,
                format!("{m} (subset package, accepted by the gate)"),
            )
        } else if position {
            Rule::Structure.finding(
                ctx.severity(Severity::Error, Severity::Warning),
                None,
                format!("{m} (subset package: simulator only)"),
            )
        } else {
            Rule::Structure.finding(Severity::Error, None, m)
        };
        out.push(finding);
    }
}

/// Partition, duplicate-index and per-record checks of one record; marks its index in `seen`.
// TRLC-LINKS: REQ-SDK-042
fn lint_record(r: &Record, seen: &mut [bool; 16], out: &mut Vec<Finding>) {
    let Some(part) = partition::for_record(r.index) else {
        out.push(Rule::Kind.finding(
            Severity::Error,
            Some(r.index),
            "no partition for this index (0-15 only)".into(),
        ));
        return;
    };
    let slot = seen.get_mut(r.index as usize);
    if slot.as_deref() == Some(&true) {
        out.push(Rule::Structure.finding(
            Severity::Error,
            Some(r.index),
            "index appears twice".into(),
        ));
    }
    if let Some(s) = slot {
        *s = true;
    }
    lint_record_fit(r, part, out);
}

/// Kind, word count and size of a record against its partition.
// TRLC-LINKS: REQ-SDK-042
fn lint_record_fit(r: &Record, part: &partition::Partition, out: &mut Vec<Finding>) {
    if r.kind != part.kind {
        out.push(Rule::Kind.finding(
            Severity::Error,
            Some(r.index),
            format!("kind {}, partition holds kind {}", r.kind, part.kind),
        ));
    }
    let words_match = u64::from(r.word_count) * 4 == u64::from(r.size) + 0x200;
    if r.word_count < 0x80 || !words_match {
        out.push(Rule::WordCount.finding(
            Severity::Error,
            Some(r.index),
            format!(
                "word count (descriptor N) {:#x}: must be (size + 0x200) / 4 = {:#x} and at \
                 least 0x80 (spec 08 §7.4)",
                r.word_count,
                (u64::from(r.size) + 0x200) / 4
            ),
        ));
    }
    if u64::from(r.size) > part.max_image_bytes() {
        out.push(Rule::Size.finding(
            Severity::Error,
            Some(r.index),
            format!(
                "image {:#x} bytes exceeds the {:#x} bytes before the next area (partition \
                 capacity {:#x} sectors)",
                r.size,
                part.max_image_bytes(),
                part.capacity
            ),
        ));
    }
    if let Some(ext) = part.read_extent {
        out.push(Rule::Note.finding(
            Severity::Info,
            Some(r.index),
            format!(
                "the unit reads {ext:#x} sectors from this partition's data area regardless \
                      of the image size (spec 09 §2.1); images must fit {:#x} sectors and \
                      nothing may be placed in the {:#x} sectors after it",
                part.capacity,
                ext - part.capacity
            ),
        ));
    }
}

/// Host record `i` (0 or 1): unchanged against the baseline, or allowed to replace update mode.
// TRLC-LINKS: REQ-SDK-042
// ENGMODEL-LINKS: TR-PKG-HOST-RECORDS-UNIT, TR-PKG-HOST-RECORDS-SIM, EVT-PKG-HOST-RECORDS-REPLACED
// TRLC-LINKS: REQ-SDK-400
fn lint_host_record(i: u32, r: &Record, ctx: &Context) -> Option<Finding> {
    let same = ctx
        .baseline
        .and_then(|b| b.archive.record(i))
        .is_some_and(|b| images::same_partition(r, b));
    let declared = images::declares_update_service(&r.image);
    if same {
        return Some(Rule::HostRecords.finding(
            Severity::Info,
            Some(i),
            "identical to the baseline's host copy: not sent (update mode stays the unit's)".into(),
        ));
    }
    if !declared && !ctx.host_install_ok {
        return Some(Rule::HostRecords.finding(ctx.severity(Severity::Error, Severity::Warning), Some(i),
             "not installable: replaces the host firmware (and with it update mode), but the image \
              does not declare a spec 08 §7 update service".into()));
    }
    if ctx.for_device && !ctx.host_install_ok {
        return Some(
            Rule::HostRecords.finding(
                Severity::Error,
                Some(i),
                "replaces the host firmware: needs simulator evidence of its update service and \
              the owner's decision (gate)"
                    .into(),
            ),
        );
    }
    (!declared).then(|| {
        Rule::HostRecords.finding(
            Severity::Info,
            Some(i),
            "replaces the host firmware with a known vendor image: allowed by the gate (field \
                 evidence and the owner's decision)"
                .into(),
        )
    })
}

/// Header word 0x18 of a host image (spec 02 §4.1: meaning unverified, copy a known-good image's);
/// `None`: the image is shorter than that.
// TRLC-LINKS: REQ-SDK-042
pub fn host_word18(img: &[u8]) -> Option<u32> {
    let b = img.get(0x18..0x1c)?;
    Some(u32::from_le_bytes(b.try_into().ok()?))
}

/// A host image that would be written to a unit carries header word 0x18 of the vendor's image:
/// never 0, and for an image of ours the value of the baseline's record 1.
// TRLC-LINKS: REQ-SDK-042, REQ-SDK-400
fn lint_host_word18(i: u32, r: &Record, ctx: &Context) -> Option<Finding> {
    let base = |k| ctx.baseline.and_then(|b| b.archive.record(k));
    let declared = images::declares_update_service(&r.image);
    let same = base(i).is_some_and(|b| images::same_partition(r, b));
    // not sent, or byte for byte a known vendor image (the gate compared its SHA-256)
    if !ctx.for_device || same || (!declared && ctx.host_install_ok) {
        return None;
    }
    let word = host_word18(&r.image)?;
    let vendor = base(1).and_then(|b| host_word18(&b.image));
    let error = |m| Some(Rule::HostImage.finding(Severity::Error, Some(i), m));
    if word == 0 {
        return error(
            "host image header word 0x18 is 0: take it from the vendor image of the unit \
             (`hxpkg rescue-package`), its meaning is not known (spec 02 §4.1)"
                .into(),
        );
    }
    if let Some(v) = vendor.filter(|v| declared && *v != word) {
        return error(format!(
            "host image header word 0x18 is {word:#010x}, the baseline's record 1 has {v:#010x} \
             (spec 02 §4.1: copy the value of a known-good image)"
        ));
    }
    None
}

/// Record 1 of a unit stays the vendor's: no image of ours in it, and a package with record 0
/// alone needs the baseline to show what record 1 holds and at which version.
// TRLC-LINKS: REQ-SDK-042, REQ-SDK-400
fn lint_unit_host_copies(pkg: &Package, ctx: &Context) -> Option<Finding> {
    if !ctx.for_device {
        return None;
    }
    let ours = |r: &Record| images::declares_update_service(&r.image);
    let error = |m: &str| Some(Rule::Twin.finding(Severity::Error, Some(1), m.into()));
    if let Some(r1) = pkg.archive.record(1) {
        return ours(r1).then_some(()).and_then(|()| {
            error(
                "holds an image of ours: record 1 of a unit keeps the vendor's host image, the \
                 way back; put our image in record 0 alone",
            )
        });
    }
    let r0 = pkg.archive.record(0)?;
    match ctx.baseline.and_then(|b| b.archive.record(1)) {
        None => error(
            "not in the package: --baseline must show the host image the unit keeps in record 1",
        ),
        Some(b1) if ours(b1) => {
            error("the baseline's record 1 is an image of ours, not the vendor's host image")
        }
        Some(b1) if b1.version != r0.version => {
            error("the baseline's record 1 has another version than record 0 of the package")
        }
        Some(_) => None,
    }
}

// TRLC-LINKS: REQ-SDK-042
/// An all-zero image of at most 64 bytes (what [`placeholder`] builds).
pub fn is_placeholder(r: &Record) -> bool {
    r.image.len() <= 64 && r.image.iter().all(|&b| b == 0)
}

/// A placeholder record for development packages (simulator only; refused for a unit).
// TRLC-LINKS: REQ-SDK-042
pub fn placeholder(index: u32, version: u32) -> Record {
    let kind = partition::for_record(index).map_or(crate::literals::KIND_DATA, |p| p.kind);
    Record::new(
        RecordHead {
            index,
            version,
            kind,
        },
        vec![0; 4],
    )
    .expect("4-byte image")
}

// TRLC-LINKS: REQ-SDK-042
fn lint_twin(r0: Option<&Record>, r1: Option<&Record>, out: &mut Vec<Finding>) {
    for r in [r0, r1].into_iter().flatten() {
        for m in images::check_host(&r.image) {
            out.push(Rule::HostImage.finding(Severity::Error, Some(r.index), m));
        }
    }
    match (r0, r1) {
        (Some(a), Some(b)) if a.image != b.image => out.push(Rule::Twin.finding(
            Severity::Error,
            None,
            "records 0 and 1 differ: the two host copies must be identical, so that either one \
             the start-up loader picks runs the same code (which it picks is unknown)"
                .into(),
        )),
        (Some(_), None) | (None, Some(_)) => out.push(Rule::Twin.finding(
            Severity::Warning,
            None,
            "only one host copy in the package: the other copy on the unit keeps its old image; \
             the unit refuses to write a host copy while its twin is invalid"
                .into(),
        )),
        _ => {}
    }
}

// TRLC-LINKS: REQ-SDK-042
fn lint_panel(r3: &Record, ctx: &Context, out: &mut Vec<Finding>) {
    for m in images::check_panel(&r3.image) {
        out.push(Rule::PanelImage.finding(Severity::Error, Some(3), m));
    }
    out.extend(lint_panel_version(r3, ctx));
    out.extend(lint_record3_baseline(r3, ctx));
}

/// The panel image version must equal the unit's panel version (spec 06 §2).
// TRLC-LINKS: REQ-SDK-042
fn lint_panel_version(r3: &Record, ctx: &Context) -> Option<Finding> {
    let pv = images::panel_header(&r3.image).map(|h| h.version);
    match (pv, ctx.unit_panel_version) {
        (Some(p), Some(u)) if p != u => Some(Rule::PanelVersion.finding(
            Severity::Error,
            Some(3),
            format!(
            "panel image version {p:#010x} differs from the unit's panel version {u:#010x}: the \
             host would reflash the panel at every start, with no retry limit, before footswitch \
             recovery is read (spec 06 §2)"),
        )),
        (_, None) => Some(Rule::PanelVersion.finding(
            ctx.severity(Severity::Error, Severity::Warning),
            Some(3),
            "the unit's panel version is unknown: pass --baseline <package the unit runs> (its \
             record 3 gives the version) or --unit-panel-version (`hxupdate inspect` cannot \
             report it)"
                .into(),
        )),
        _ => None,
    }
}

/// Record 3 changed against the baseline, or no baseline to compare with.
// TRLC-LINKS: REQ-SDK-042
fn lint_record3_baseline(r3: &Record, ctx: &Context) -> Option<Finding> {
    let Some(b) = ctx.baseline.and_then(|b| b.archive.record(3)) else {
        let forced_or_sim = ctx.force_record3 || !ctx.for_device;
        return Some(Rule::Record3Changed.finding(
            if forced_or_sim {
                Severity::Warning
            } else {
                Severity::Error
            },
            Some(3),
            "no baseline package to compare record 3 with: pass --baseline <package the unit runs>"
                .into(),
        ));
    };
    (b.image != r3.image).then(|| {
        Rule::Record3Changed.finding(
            if ctx.force_record3 {
                Severity::Warning
            } else {
                Severity::Error
            },
            Some(3),
            "panel firmware (record 3) differs from the baseline; refused unless forced \
             (--force-record3)"
                .into(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::{Archive, Record};
    use crate::literals::*;

    fn synth(panel_version: u32) -> Package {
        let host = images::synth::host_image(0x200);
        let panel = images::synth::panel_image(panel_version);
        let recs = (0..16)
            .map(|i| {
                let (kind, img) = match i {
                    0 => (KIND_HOST, host.clone()),
                    1 => (KIND_HOST_TWIN, host.clone()),
                    3 => (KIND_DATA, panel.clone()),
                    _ => (KIND_DATA, vec![i as u8; 8]),
                };
                Record::new(
                    RecordHead {
                        index: i,
                        version: 0x0380_0000,
                        kind,
                    },
                    img,
                )
                .unwrap()
            })
            .collect();
        Package::new(Archive::new(recs))
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn rule_ids_follow_declaration_order() {
        let all = [
            (Rule::Structure, "structure"),
            (Rule::Kind, "kind"),
            (Rule::Size, "size"),
            (Rule::Incomplete, "incomplete"),
            (Rule::HostImage, "host-image"),
            (Rule::Twin, "twin"),
            (Rule::PanelImage, "panel-image"),
            (Rule::PanelVersion, "panel-version"),
            (Rule::Record3Changed, "record3"),
            (Rule::Note, "note"),
            (Rule::Placeholder, "placeholder"),
            (Rule::HostRecords, "host-records"),
            (Rule::WordCount, "word-count"),
        ];
        for (rule, id) in all {
            assert_eq!(rule.id(), id);
        }
    }

    fn rules(r: &Report, s: Severity) -> Vec<&'static str> {
        r.findings
            .iter()
            .filter(|f| f.severity == s)
            .map(|f| f.rule.id())
            .collect()
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn clean_package_with_context() {
        let p = synth(7);
        let base = p.clone();
        let ctx = Context {
            unit_panel_version: Some(7),
            baseline: Some(&base),
            for_device: true,
            ..Default::default()
        };
        let r = lint(&p, &ctx);
        assert!(!r.has_errors(), "{:?}", r.findings);
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn device_needs_context() {
        let p = synth(7);
        let r = lint(
            &p,
            &Context {
                for_device: true,
                ..Default::default()
            },
        );
        let e = rules(&r, Severity::Error);
        assert!(
            e.contains(&"panel-version") && e.contains(&"record3"),
            "{e:?}"
        );
        let r = lint(&p, &Context::default());
        assert!(!r.has_errors());
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn unknown_panel_version_points_at_baseline_not_inspect() {
        let r = lint(&synth(7), &Context::default());
        let f = r
            .findings
            .iter()
            .find(|f| f.rule.id() == "panel-version")
            .expect("panel-version finding");
        assert!(f.message.contains("--baseline"), "{}", f.message);
        assert!(f.message.contains("--unit-panel-version"), "{}", f.message);
        assert!(
            !f.message.contains("run `hxupdate inspect`"),
            "{}",
            f.message
        );
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn panel_version_mismatch_and_record3_change() {
        let p = synth(8);
        let base = synth(7);
        let ctx = Context {
            unit_panel_version: Some(7),
            baseline: Some(&base),
            ..Default::default()
        };
        let e = rules(&lint(&p, &ctx), Severity::Error);
        assert!(e.contains(&"panel-version") && e.contains(&"record3"));
        let ctx = Context {
            unit_panel_version: Some(8),
            baseline: Some(&base),
            force_record3: true,
            ..Default::default()
        };
        assert!(!lint(&p, &ctx).has_errors());
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn size_kind_twin() {
        let mut p = synth(7);
        p.archive.records[2] = Record::new(
            RecordHead {
                index: 2,
                version: 0x0380_0000,
                kind: KIND_DATA,
            },
            vec![0; 0x400 * 512 + 4],
        )
        .unwrap();
        p.archive.records[4].kind = KIND_HOST;
        let mut img = p.archive.records[1].image.clone();
        img[0x40] ^= 1;
        images::fix_host(&mut img);
        p.archive.records[1] = Record::new(
            RecordHead {
                index: 1,
                version: 0x0380_0000,
                kind: KIND_HOST_TWIN,
            },
            img,
        )
        .unwrap();
        p.archive.records[0].image[0x80] ^= 1;
        p.archive.records[0].refresh().unwrap();
        p.commit();
        let r = lint(&p, &Context::default());
        let e = rules(&r, Severity::Error);
        for want in ["size", "kind", "twin", "host-image"] {
            assert!(e.contains(&want), "{want} missing in {e:?}");
        }
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn word_count_below_0x80_is_an_error() {
        let mut p = synth(7);
        p.archive.records[5].word_count = 3;
        p.commit();
        let r = lint(&p, &Context::default());
        assert!(r
            .errors()
            .any(|f| f.rule == Rule::WordCount && f.record == Some(5)));
        let ok = synth(7);
        assert!(!lint(&ok, &Context::default())
            .findings
            .iter()
            .any(|f| f.rule == Rule::WordCount));
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn subset_package_is_simulator_only() {
        let full = synth(7);
        let recs = vec![
            full.archive.records[2].clone(),
            full.archive.records[6].clone(),
        ];
        let p = Package::new(Archive::new(recs));
        let sim = lint(&p, &Context::default());
        assert!(!sim.has_errors(), "{:?}", sim.findings);
        assert!(rules(&sim, Severity::Warning).contains(&"structure"));
        let dev = lint(
            &p,
            &Context {
                for_device: true,
                ..Default::default()
            },
        );
        assert!(rules(&dev, Severity::Error).contains(&"structure"));
        // indices out of order stay an error everywhere
        let recs = vec![
            full.archive.records[6].clone(),
            full.archive.records[2].clone(),
        ];
        let q = Package::new(Archive::new(recs));
        assert!(rules(&lint(&q, &Context::default()), Severity::Error).contains(&"structure"));
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn undeclared_host_image_allowed_only_with_the_gates_approval() {
        let base = synth(7);
        let mut p = synth(7);
        let mut img = p.archive.records[0].image.clone();
        img[0x60] ^= 1; // differs from the baseline, declares nothing
        images::fix_host(&mut img);
        for i in 0..2 {
            let k = p.archive.records[i].kind;
            p.archive.records[i] = Record::new(
                RecordHead {
                    index: i as u32,
                    version: 0x0380_0000,
                    kind: k,
                },
                img.clone(),
            )
            .unwrap();
        }
        p.commit();
        let ctx = |ok| Context {
            baseline: Some(&base),
            unit_panel_version: Some(7),
            for_device: true,
            host_install_ok: ok,
            ..Default::default()
        };
        assert!(rules(&lint(&p, &ctx(false)), Severity::Error).contains(&"host-records"));
        let r = lint(&p, &ctx(true));
        assert!(
            !rules(&r, Severity::Error).contains(&"host-records"),
            "{:?}",
            r.findings
        );
        assert!(rules(&r, Severity::Info).contains(&"host-records"));
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn host_records_need_declaration_and_evidence() {
        let base = synth(7);
        let ctx = |b, ok| Context {
            unit_panel_version: Some(7),
            baseline: Some(b),
            for_device: true,
            host_install_ok: ok,
            ..Default::default()
        };
        let hr = |p: &Package, c: &Context| {
            lint(p, c)
                .errors()
                .filter(|f| f.rule == Rule::HostRecords)
                .count()
        };
        // identical to the unit: fine, not sent
        assert_eq!(hr(&base, &ctx(&base, false)), 0);
        // host image without the declaration: refused unless the gate allows it (only for a
        // known vendor image with field evidence and the owner's decision)
        let mut own = base.clone();
        let mut img = own.archive.records[0].image.clone();
        img[0x60] ^= 1;
        images::fix_host(&mut img);
        for i in 0..2 {
            own.archive.records[i] = Record::new(
                RecordHead {
                    index: i as u32,
                    version: 0x0380_0000,
                    kind: own.archive.records[i].kind,
                },
                img.clone(),
            )
            .unwrap();
        }
        own.commit();
        assert_eq!(hr(&own, &ctx(&base, false)), 2);
        assert!(
            !lint(&own, &Context::default()).has_errors(),
            "simulator: warning only"
        );
        // declared: refused without evidence, accepted with it
        let mut img2 = img.clone();
        img2[0x100..0x100 + images::HOST_SERVICE_TAG.len()]
            .copy_from_slice(images::HOST_SERVICE_TAG);
        images::fix_host(&mut img2);
        for i in 0..2 {
            own.archive.records[i] = Record::new(
                RecordHead {
                    index: i as u32,
                    version: 0x0380_0000,
                    kind: own.archive.records[i].kind,
                },
                img2.clone(),
            )
            .unwrap();
        }
        own.commit();
        assert_eq!(hr(&own, &ctx(&base, false)), 2);
        assert_eq!(hr(&own, &ctx(&base, true)), 0);
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn placeholders_are_simulator_only() {
        let mut p = synth(7);
        p.archive.records[9] = placeholder(9, 0x0380_0000);
        p.commit();
        let base = p.clone();
        let sim = lint(&p, &Context::default());
        assert!(!sim.has_errors() && sim.findings.iter().any(|f| f.rule == Rule::Placeholder));
        let ctx = Context {
            unit_panel_version: Some(7),
            baseline: Some(&base),
            for_device: true,
            ..Default::default()
        };
        assert!(lint(&p, &ctx).errors().any(|f| f.rule == Rule::Placeholder));
    }

    // TRLC-LINKS: REQ-SDK-042
    #[test]
    fn incomplete_and_note() {
        let mut p = synth(7);
        p.archive.records.truncate(10);
        p.commit();
        let r = lint(&p, &Context::default());
        assert!(r.findings.iter().any(|f| f.rule == Rule::Incomplete));
        assert!(r
            .findings
            .iter()
            .any(|f| f.rule == Rule::Note && f.record == Some(9)));
    }

    /// `synth(7)` with header word 0x18 set in both host copies, as a vendor image has it.
    fn vendorlike(word: u32) -> Package {
        let mut p = synth(7);
        for i in 0..2 {
            let r = p.archive.record_mut(i).unwrap();
            r.image[0x18..0x1c].copy_from_slice(&word.to_le_bytes());
            r.refresh().unwrap();
        }
        p.commit();
        p
    }

    /// Record 0 alone: `vendor`'s, with our declaration and header word 0x18 `word`.
    fn rescue(vendor: &Package, word: u32) -> Package {
        let mut r = vendor.archive.record(0).unwrap().clone();
        r.image[0x100..][..images::HOST_SERVICE_TAG.len()]
            .copy_from_slice(images::HOST_SERVICE_TAG);
        r.image[0x18..0x1c].copy_from_slice(&word.to_le_bytes());
        images::fix_host(&mut r.image);
        r.refresh().unwrap();
        Package::new(Archive::new(vec![r]))
    }

    fn for_unit<'a>(baseline: &'a Package, ok: bool) -> Context<'a> {
        Context {
            baseline: Some(baseline),
            for_device: true,
            host_install_ok: ok,
            ..Default::default()
        }
    }

    // TRLC-LINKS: REQ-SDK-042, REQ-SDK-400
    #[test]
    fn record_0_alone_is_a_package_form() {
        const W: u32 = 0x1008_1234;
        let vendor = vendorlike(W);
        let p = rescue(&vendor, W);
        assert!(p.verify().is_empty(), "{:?}", p.verify());
        assert!(!lint(&p, &Context::default()).has_errors());
        // for a unit only the gate's evidence is left to ask for
        let e: Vec<Finding> = lint(&p, &for_unit(&vendor, false))
            .errors()
            .cloned()
            .collect();
        assert!(
            matches!(&e[..], [f] if f.rule == Rule::HostRecords),
            "{e:?}"
        );
        assert!(!lint(&p, &for_unit(&vendor, true)).has_errors());
    }

    // TRLC-LINKS: REQ-SDK-042, REQ-SDK-400
    #[test]
    fn a_unit_package_needs_the_vendors_header_word_0x18() {
        const W: u32 = 0x1008_1234;
        let vendor = vendorlike(W);
        let has = |p: &Package, c: &Context, text: &str| {
            lint(p, c)
                .errors()
                .any(|f| f.rule == Rule::HostImage && f.message.contains(text))
        };
        let zero = rescue(&vendor, 0);
        // the gate's approval does not excuse it; the simulator does not mind
        for ok in [false, true] {
            assert!(has(&zero, &for_unit(&vendor, ok), "0x18 is 0"));
        }
        assert!(!lint(&zero, &Context::default()).has_errors());
        let other = rescue(&vendor, W + 4);
        assert!(has(
            &other,
            &for_unit(&vendor, true),
            "record 1 has 0x10081234"
        ));
        // unchanged records are not sent
        let old = synth(7);
        assert!(!has(&old, &for_unit(&old, false), "0x18"));
        assert_eq!(host_word18(&[0; 0x1b]), None);
    }

    // TRLC-LINKS: REQ-SDK-042, REQ-SDK-400
    #[test]
    fn record_1_of_a_unit_stays_the_vendors() {
        const W: u32 = 0x1008_1234;
        let vendor = vendorlike(W);
        let p = rescue(&vendor, W);
        let twin = |p: &Package, c: &Context| {
            let r = lint(p, c);
            let m = r.errors().find(|f| f.rule == Rule::Twin);
            m.map(|f| f.message.clone()).unwrap_or_default()
        };
        // our image in both copies
        let mut both = vendor.clone();
        for i in 0..2 {
            let r = both.archive.record_mut(i).unwrap();
            r.image.clone_from(&p.archive.records[0].image);
            r.refresh().unwrap();
        }
        both.commit();
        assert!(twin(&both, &for_unit(&vendor, true)).contains("image of ours"));
        assert!(!lint(&both, &Context::default()).has_errors());
        // record 0 alone: record 1 of the unit unknown, ours, or at another version
        let none = Context {
            baseline: None,
            ..for_unit(&vendor, true)
        };
        assert!(twin(&p, &none).contains("--baseline"));
        assert!(twin(&p, &for_unit(&both, true)).contains("not the vendor's"));
        let mut newer = p.clone();
        let r = newer.archive.record_mut(0).unwrap();
        r.version = 0x0381_0000;
        r.version2 = r.version;
        r.refresh().unwrap();
        newer.commit();
        assert!(twin(&newer, &for_unit(&vendor, true)).contains("another version"));
    }
}
