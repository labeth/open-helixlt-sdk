// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Safety gate for physical units (`docs/architecture.md` safety rules).
//!
//! Writing to a real unit needs, all at once: the risk flag, a log file, a package without
//! lint errors under the device context (panel version known and equal, record 3 unchanged
//! or forced), a passing simulator run with power cuts for the same archive, a unit that
//! is not on the unanalysed old firmware, and an interactive confirmation. For now it also needs
//! a package of the unit's maker, unchanged (`not_the_makers`).

use std::fs;
use std::io::{BufRead, Write};
use std::path::Path;

use hxpkg::lint::{self, Context, Severity};
use hxpkg::Package;

use crate::client::HostRecords;
use crate::known::Known;
use crate::usb::Identity;

/// Proof that the gate passed. Only this module creates one.
#[derive(Debug)]
pub struct Authorization {
    write: bool,
    host: HostRecords,
    /// What the unit runs; `None`: any unit that can be read.
    unit: Option<Identity>,
    /// SHA-256 of the archive this authorization was given for.
    archive_sha256: Option<String>,
}

impl Authorization {
    // TRLC-LINKS: REQ-SDK-051
    pub fn can_write(&self) -> bool {
        self.write
    }

    /// This authorization was given for exactly this package (its archive SHA-256).
    // TRLC-LINKS: REQ-SDK-051
    pub fn covers(&self, pkg: &Package) -> bool {
        self.archive_sha256.as_deref() == Some(pkg.sha256_hex().as_str())
    }

    /// What the gate allowed for records 0/1 (the host firmware).
    // TRLC-LINKS: REQ-SDK-051, REQ-SDK-052, REQ-SDK-521
    pub fn host_records(&self) -> HostRecords {
        self.host
    }

    /// This authorization is for a unit that shows itself as `unit`: the write rules differ.
    // TRLC-LINKS: REQ-SDK-051, REQ-SDK-514
    pub fn for_unit(&self, unit: Identity) -> bool {
        match self.unit {
            Some(u) => u == unit,
            None => !self.write && unit.refusal().is_none(),
        }
    }

    /// For `inspect`: opening a unit to send only cmds 1, 3, 4. The session enforces
    /// read-only access on every request.
    // TRLC-LINKS: REQ-SDK-051
    pub fn read_only() -> Self {
        Self {
            write: false,
            host: HostRecords::Keep,
            unit: None,
            archive_sha256: None,
        }
    }
}

/// One recorded simulator run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimRun {
    pub key: String,
    /// One of the `RUN_*` targets.
    pub target: String,
    /// Power-cut points exercised and how many left the unit unrecoverable over USB.
    pub cuts: usize,
    pub bricks: usize,
    pub ok: bool,
    /// Simulator timing mode from its log ("exact", "default", "fast"); "n/a" for the
    /// reference unit, which has no timing.
    pub timing: String,
    /// Late deliveries (calls and signals) from the simulator's final `timing:` line, once
    /// attested.
    pub late_calls: Option<u64>,
    /// The client used the shortened simulator sequence (`--sim-fast`); never qualifies.
    pub sim_fast: bool,
    /// The cut plan a firmware sweep covered: `KIND:DIGEST` ([`PLAN_FULL`] or [`PLAN_VENDOR`],
    /// [`plan_digest`]).
    pub plan: Option<String>,
    /// `COMMIT@MIN`: the simulator commit its logs name, verified to descend from `MIN`
    /// ([`MIN_SIM_COMMIT`] at attestation time).
    pub sim: Option<String>,
    /// The client queried cmd 4 only for the partitions it needed before cmd 2 (simulator
    /// only; `inspect=reduced`). Allowed only in vendor-representative sweeps.
    pub reduced_inspect: bool,
    /// Runs that started from a snapshot: `SNAPSHOT_SHA256/PARENT_LOG_SHA256`, comma-separated.
    pub snap: Option<String>,
    /// Link anomalies the client absorbed (dropped repeats + ignored trailing-byte transfers),
    /// `None` if unknown. Evidence runs need 0: the simulator produces neither.
    pub anomalies: Option<u64>,
    /// Some recoveries of this sweep ran without the DSPs (`run-config: dsp=off`, FS6+FS12
    /// held): the note that shows that path equivalent with DSPs (`nodsp=PATH`).
    pub nodsp: Option<String>,
    /// The whole-card compare accepted changes from an allow-list: its SHA-256 (`allow=SHA`).
    pub allowed: Option<String>,
    /// Cuts of this sweep whose first power-on ignored the recovery keys (the unit started
    /// normally) and whose second one reached update mode (`keys-ignored=N`; no word: none).
    pub keys_ignored: usize,
    /// The hxupdate build that ran the updates behind this line ([`crate::identity::token`],
    /// `client=COMMIT/BINARY/WIRE`), for a sweep as its update logs name it. A device write
    /// counts only evidence of a client with its own wire digest
    /// ([`crate::identity::same_wire`]).
    pub client: Option<String>,
    /// The records the update wrote, in order (`records=0,1`): of the complete run, or of a
    /// sweep's run without a cut. `None`: not named (lines of older clients, failed runs).
    pub records: Option<Vec<u32>>,
    /// The host image (SHA-256) whose update mode did the writing, checked against the image the
    /// runs started from (`host=`; [`RUN_INSTALL_SWEEP`]) or its logs name ([`RUN_WAY_BACK_SWEEP`]).
    pub host: Option<String>,
    /// How the simulator modelled the unit in every run ([`sim_options`], `options=`), e.g. its loader. `None`:
    /// without options, or a line of an older client.
    pub options: Option<String>,
    /// The build of the image of ours that wrote (`programs=`): the hash that the running image reports
    /// ([`hxpkg::images::rescue_programs`]). `None`: no packaged rescue image, or a line of an older client.
    pub programs: Option<String>,
}

impl SimRun {
    // TRLC-LINKS: REQ-SDK-052
    pub fn line(&self) -> String {
        let mut s = format!(
            "{} target={} cuts={} bricks={} ok={} timing={} late_calls={} seq={} plan={}",
            self.key,
            self.target,
            self.cuts,
            self.bricks,
            self.ok,
            if self.timing.is_empty() {
                "n/a"
            } else {
                &self.timing
            },
            self.late_calls.map_or("-".to_string(), |n| n.to_string()),
            if self.sim_fast { "sim-fast" } else { SEQUENCE },
            self.plan.as_deref().unwrap_or("-")
        );
        s.push_str(&format!(
            " sim={} inspect={} snap={} anom={}",
            self.sim.as_deref().unwrap_or("-"),
            if self.reduced_inspect {
                "reduced"
            } else {
                "full"
            },
            self.snap.as_deref().unwrap_or("-"),
            self.anomalies.map_or("-".to_string(), |n| n.to_string())
        ));
        if let Some(n) = &self.nodsp {
            s.push_str(&format!(" nodsp={n}"));
        }
        if let Some(a) = &self.allowed {
            s.push_str(&format!(" allow={a}"));
        }
        if self.keys_ignored > 0 {
            s.push_str(&format!(" keys-ignored={}", self.keys_ignored));
        }
        if let Some(r) = &self.records {
            let list: Vec<String> = r.iter().map(u32::to_string).collect();
            s.push_str(&format!(" records={}", list.join(",")));
        }
        if let Some(h) = &self.host {
            s.push_str(&format!(" host={h}"));
        }
        if let Some(o) = &self.options {
            s.push_str(&format!(" options={o}"));
        }
        if let Some(p) = &self.programs {
            s.push_str(&format!(" programs={p}"));
        }
        if let Some(c) = &self.client {
            s.push_str(&format!(" client={c}"));
        }
        s
    }

    // TRLC-LINKS: REQ-SDK-052
    pub fn parse(l: &str) -> Option<Self> {
        let mut it = l.split_whitespace();
        let sha256 = it.next()?.to_string();
        let mut r = SimRun {
            key: sha256,
            target: String::new(),
            cuts: 0,
            bricks: 0,
            ok: false,
            timing: "n/a".into(),
            late_calls: None,
            sim_fast: false,
            plan: None,
            sim: None,
            reduced_inspect: false,
            snap: None,
            anomalies: None,
            nodsp: None,
            allowed: None,
            keys_ignored: 0,
            client: None,
            records: None,
            host: None,
            options: None,
            programs: None,
        };
        set_fields(it, &mut r, &SIM_RUN_FIELDS).ok()?;
        Some(r)
    }
}

/// Sets one field of a record from the value of its `key=value` word; `Err` when the value
/// does not parse (where that refuses the whole record).
type Setter<F> = fn(&mut F, &str) -> Result<(), ()>;

/// Apply `key=value` words through `table` (unknown keys ignored). `Err` on a word without `=`
/// or a value its setter refuses, at the first such word.
// TRLC-LINKS: REQ-SDK-052
fn set_fields<'a, F>(
    words: impl Iterator<Item = &'a str>,
    f: &mut F,
    table: &[(&str, Setter<F>)],
) -> Result<(), ()> {
    for kv in words {
        let (k, v) = kv.split_once('=').ok_or(())?;
        if let Some((_, set)) = table.iter().find(|(name, _)| *name == k) {
            set(f, v)?;
        }
    }
    Ok(())
}

/// The `key=value` fields of a run line ([`SimRun::line`]).
const SIM_RUN_FIELDS: [(&str, Setter<SimRun>); 20] = [
    ("target", |r, v| {
        r.target = v.into();
        Ok(())
    }),
    ("cuts", |r, v| {
        r.cuts = v.parse().map_err(drop)?;
        Ok(())
    }),
    ("bricks", |r, v| {
        r.bricks = v.parse().map_err(drop)?;
        Ok(())
    }),
    ("ok", |r, v| {
        r.ok = v == "true";
        Ok(())
    }),
    ("timing", |r, v| {
        r.timing = v.into();
        Ok(())
    }),
    ("late_calls", |r, v| {
        r.late_calls = v.parse().ok();
        Ok(())
    }),
    // an older client sequence counts as not the current one: never qualifies
    ("seq", |r, v| {
        r.sim_fast = v != SEQUENCE;
        Ok(())
    }),
    ("plan", |r, v| {
        r.plan = (v != "-").then(|| v.to_string());
        Ok(())
    }),
    ("sim", |r, v| {
        r.sim = (v != "-").then(|| v.to_string());
        Ok(())
    }),
    ("inspect", |r, v| {
        r.reduced_inspect = v != "full";
        Ok(())
    }),
    ("snap", |r, v| {
        r.snap = (v != "-").then(|| v.to_string());
        Ok(())
    }),
    ("anom", |r, v| {
        r.anomalies = v.parse().ok();
        Ok(())
    }),
    ("nodsp", |r, v| {
        r.nodsp = Some(v.to_string());
        Ok(())
    }),
    ("allow", |r, v| {
        r.allowed = Some(v.to_string());
        Ok(())
    }),
    ("keys-ignored", |r, v| {
        r.keys_ignored = v.parse().map_err(drop)?;
        Ok(())
    }),
    ("client", |r, v| {
        r.client = Some(v.to_string());
        Ok(())
    }),
    ("records", |r, v| {
        let list: Result<Vec<u32>, _> = v.split(',').map(str::parse).collect();
        r.records = Some(list.map_err(drop)?);
        Ok(())
    }),
    ("host", |r, v| {
        r.host = Some(v.to_string());
        Ok(())
    }),
    ("options", |r, v| {
        r.options = Some(v.to_string());
        Ok(())
    }),
    ("programs", |r, v| {
        r.programs = Some(v.to_string());
        Ok(())
    }),
];

/// Append a run to the record file.
// ENGMODEL-LINKS: IF-SDK-UPD-RUN-RECORDS, DO-SDK-UPD-RUN-RECORD, FLOW-SDK-UPD-QUALIFY
// TRLC-LINKS: REQ-SDK-052
pub fn record_run(path: &Path, run: &SimRun) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d)?;
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{}", run.line())
}

/// Targets a run can have.
pub const RUN_MODEL: &str = "model";
/// Power-cut sweep through the simulator's USB stack against the reference unit.
pub const RUN_USBIP_REFERENCE: &str = "usbip-reference";
/// Update against an external simulator (the unit's own firmware in open-helixlt-sim).
pub const RUN_USBIP_EXTERNAL: &str = "usbip-external";
/// Power-cut sweep against the simulator running the unit's own firmware, with cuts injected
/// through the board's power-cut hook.
pub const RUN_FIRMWARE_SWEEP: &str = "firmware-sweep";

/// Power-cut sweep of the vendor firmware's own update mode on the representative plan
/// ([`vendor_plan`]); keyed by the SHA-256 of that vendor host image.
pub const RUN_VENDOR_SWEEP: &str = "vendor-sweep";

/// Power-cut sweep of the install of an image of ours into record 0, written by the update mode of
/// the vendor host image `host=` names. Keyed by the archive with record 0 alone; log-cut plan only,
/// because only its results name the image the runs started from, which shows who wrote.
pub const RUN_INSTALL_SWEEP: &str = "install-sweep";

/// Power-cut sweep of the maker's whole package written by the update service of an image of ours, the
/// one `host=` names, in the order `records=` names ([`WAY_BACK_ORDER`]): the way back to the maker's
/// firmware. Keyed by the archive; log-cut plan only. A [`RUN_FIRMWARE_SWEEP`] says nothing about it:
/// the maker's firmware wrote there, and the data records alone.
pub const RUN_WAY_BACK_SWEEP: &str = "way-back-sweep";

/// The cuts of a [`RUN_INSTALL_SWEEP`] with every interrupted install undone instead of completed: each
/// recovery wrote the maker's whole package back. Key, `records=` and `host=` as there.
pub const RUN_INSTALL_UNDO_SWEEP: &str = "install-undo-sweep";

/// Power-cut sweep of the maker's whole package written by the maker's own firmware, which the rescue
/// image `host=` had started: way back (b), in the order that `records=` names. Keyed by the archive;
/// log-cut plan only. It is never evidence for a [`RUN_WAY_BACK_SWEEP`]: our service wrote nothing.
pub const RUN_MAKER_WAY_BACK_SWEEP: &str = "maker-way-back-sweep";

/// Power-cut sweep of a rescue image that the rescue image `host=` wrote over itself in record 0. Keyed by
/// the archive with the new image alone; log-cut plan only. No rule of the gate reads it: it says
/// nothing about a unit with the maker's firmware, nor about the way back.
pub const RUN_SELF_UPDATE_SWEEP: &str = "self-update-sweep";

/// The order in which a unit that runs our update service takes the records.
pub const WAY_BACK_ORDER: [u32; 16] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0, 1];

/// Power-cut sweep over USB/IP against the reference unit with the rescue image's rules: the order
/// of records 0/1 differs from a vendor unit's, so [`RUN_USBIP_REFERENCE`] says nothing about it.
pub const RUN_RESCUE_REFERENCE: &str = "rescue-reference";

/// The owner's own decision to write a subset of the unit's vendor package although its
/// firmware-simulator sweep is unfinished ([`Evidence::owner_acceptance`]). It is not evidence of a passed
/// sweep and stands in for nothing else.
pub const OWNER_ACCEPTS_PARTIAL: &str = "owner-accepts-partial-sweep";

/// Plan kinds. `full`: [`cut_plan`], per archive (our own update service). `vendor-representative`:
/// [`vendor_plan`] (the vendor's update mode; this repository records no update on a unit with it).
pub const PLAN_FULL: &str = "full";
pub const PLAN_VENDOR: &str = "vendor-representative";
/// Log-cut plan ([`crate::logcut::plan`]): derived from the eMMC write log of one complete
/// update of the archive, checked when the sweep is attested; it replaces the chunk sampling of
/// either plan above.
pub const PLAN_LOGCUT: &str = crate::logcut::PLAN_LOGCUT;

/// A recorded plan is a log-cut plan (`logcut:DIGEST`).
// TRLC-LINKS: REQ-SDK-052
fn logcut_plan(r: &SimRun) -> bool {
    r.plan
        .as_deref()
        .is_some_and(|p| p.starts_with(&format!("{PLAN_LOGCUT}:")))
}

/// The client's command sequence that evidence must have used (`seq=` in a run line, and the
/// `sequence:` line of an update log). Version 3, the sequence of the maker's update program: hello,
/// info, cmd 2, cmd 4 for the partitions, then per record select, open, 4096-word chunks,
/// finish (no cmd 4 between records, except our own check around host copies), invalid
/// partitions first, cmd 10 with flag 1 (PROTOCOL.md §2b). Runs with an older sequence or the
/// shortened simulator sequence never qualify.
pub const SEQUENCE: &str = "spec3";

/// Oldest simulator commit whose runs count as evidence. Raised whenever a simulator fidelity
/// fix lands; every run must then be attested again on a newer simulator. What the evidence
/// needs from it: the identity-device transactions per site (`ident:`, `ident_site:` and
/// `ident_sites=N end`, [`ident_ok`]), the boot-ROM reads per site (`rom:`,
/// `rom_read:` and `rom_sites=N end`, [`rom_ok`]), the DSP ready line on
/// FLAG3 and the DSP 1 identity strap by default, the commit line, the fidelity fixes of GPDMA,
/// interrupt timing, USB IN FIFO, exception priority and host timing, the eMMC trace's
/// response and data hash, eMMC errors where the manuals show them, and a reset of the chip that
/// resets the cores, the pins and the DMA of the DSPs.
pub const MIN_SIM_COMMIT: &str = "9f447bf1cd12e18cbc6962b4c9bc9b4cf96e7543";

/// The minimum is provisional while a known simulator fidelity fix is still to land (not now).
/// Runs attested meanwhile are recorded as `sim=COMMIT@MIN~provisional` and never qualify, also not after the minimum is raised; the final evidence is run again then.
pub const SIM_MIN_PROVISIONAL: bool = false;

/// The simulator commit a log names (`simulator commit: <40 hex>`); `None` if missing, not a
/// full commit, or from a tree with local changes (`-dirty`).
// ENGMODEL-LINKS: IF-SDK-UPD-SIM-LOG, DO-SDK-UPD-SIM-LOG
// TRLC-LINKS: REQ-SDK-052
pub fn sim_commit(log: &str) -> Option<String> {
    let c = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("simulator commit: "))
        .next()?
        .trim();
    (c.len() == 40 && c.bytes().all(|b| b.is_ascii_hexdigit())).then(|| c.to_ascii_lowercase())
}

/// The host image that the simulator of `log` started (`host-image: record N sha256=HEX`, or `given` for a
/// file): its SHA-256. `None`: the log does not name one, names two, names one more often than the unit
/// started, or the run started from a snapshot, which may hold another image. [`LOADER_CHOOSES`] names none.
// ENGMODEL-LINKS: IF-SDK-UPD-SIM-LOG, DO-SDK-UPD-SIM-LOG
// TRLC-LINKS: REQ-SDK-526
pub fn sim_host_image<'l>(log: &'l str) -> Option<&'l str> {
    let named: Vec<&str> = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("host-image: "))
        .filter(|l| *l != LOADER_CHOOSES)
        .collect();
    let (first, others) = named.split_first()?;
    if snapshot_load(log).is_some() || others.len() >= image_starts(log).len().max(1) {
        return None;
    }
    let sha = |l: &&'l str| l.rsplit_once(" sha256=").map(|(_, sha)| sha);
    let one = sha(first)?;
    if others.iter().any(|l| sha(l) != Some(one)) {
        return None;
    }
    let sha = one;
    (sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then_some(sha)
}

/// What names a host image: its SHA-256, and its CRC-32, which is all that a simulator's log says of an
/// image that the loader model chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostImage {
    pub sha256: String,
    /// `None`: not known, and then a log that has only the CRC-32 shows nothing.
    pub crc32: Option<u32>,
}

impl HostImage {
    /// The names of the image `img`.
    // TRLC-LINKS: REQ-SDK-526
    pub fn of(img: &[u8]) -> Self {
        Self {
            sha256: host_sha256(img),
            crc32: Some(hxpkg::checksum::crc32(img)),
        }
    }
}

impl From<&str> for HostImage {
    // TRLC-LINKS: REQ-SDK-526
    fn from(sha256: &str) -> Self {
        Self {
            sha256: sha256.into(),
            crc32: None,
        }
    }
}

/// One start of the unit in a simulator's log (`event: T s start N: copy C crc32=0xX pc=...`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageStart {
    /// Simulated time, in seconds.
    pub at: f64,
    /// The host copy that the loader model took, and the CRC-32 of its image; `None`: another image.
    pub copy: Option<(u32, u32)>,
}

/// The starts of the unit that `log` names: none from a simulator run without the restart options.
// ENGMODEL-LINKS: IF-SDK-UPD-SIM-LOG, DO-SDK-UPD-SIM-LOG
// TRLC-LINKS: REQ-SDK-526
pub fn image_starts(log: &str) -> Vec<ImageStart> {
    let copy = |what: &str| {
        let mut w = what.strip_prefix("copy ")?.split_whitespace();
        let n = w.next()?.parse().ok()?;
        let crc = w.next()?.strip_prefix("crc32=0x")?;
        Some((n, u32::from_str_radix(crc, 16).ok()?))
    };
    let start = |l: &str| {
        let (at, what) = l.trim().strip_prefix("event: ")?.split_once(" s start ")?;
        let (_, what) = what.split_once(": ")?;
        Some(ImageStart {
            at: at.parse().ok()?,
            copy: copy(what),
        })
    };
    log.lines().filter_map(start).collect()
}

/// The words of a `run-config:` line that belong to one run of a sweep: its keys, client, rules and read fault.
const PER_RUN: [&str; 8] = [
    "dsp",
    "inputs",
    "script",
    "window",
    "usbip",
    "switches",
    "verdict",
    "emmc-read-error",
];

/// How the simulator of `log` modelled the unit: every word of its `run-config:` line that is not of the run
/// alone ([`PER_RUN`]), such as `loader=`, `chip-restarts=` or `emmc-addressing=`, joined by `|`; empty
/// without any. A word that this tool does not know counts as well.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-555, REQ-SDK-559
pub fn sim_options(log: &str) -> String {
    let line = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("run-config: "))
        .next_back();
    let mut words: Vec<&str> = line
        .unwrap_or_default()
        .split_whitespace()
        .filter(|w| !PER_RUN.contains(&w.split('=').next().unwrap_or_default()))
        .collect();
    words.sort_unstable();
    words.join("|")
}

/// The one set of options that all `logs` name ([`sim_options`]); `Err`: two of them differ.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-555
fn one_set_of_options(logs: &[&str]) -> Result<Option<String>, String> {
    let mut sets: Vec<String> = logs.iter().map(|l| sim_options(l)).collect();
    sets.sort_unstable();
    sets.dedup();
    if let [a, b, ..] = &sets[..] {
        return Err(format!(
            "the simulator runs had different options for the unit: [{a}] and [{b}]"
        ));
    }
    Ok(sets.pop().filter(|s| !s.is_empty()))
}

/// The simulator of `log` ran the host image `key` and nothing else; `Err`: why that is not shown. After
/// a second start another image may have done the work (the rescue image starts the maker's firmware
/// so), so a log with one is refused.
// TRLC-LINKS: REQ-SDK-526
pub fn ran_host_image(log: &str, key: &HostImage) -> Result<(), String> {
    if image_starts(log).len() > 1 {
        return Err(
            "the unit started more than once, so its log does not show which image did the work"
                .into(),
        );
    }
    started_host_image(log, key)
}

/// Every start of the unit in `log` took the host image `key`, the first one by the `host-image:` line.
/// That image may have started another one itself ([`handed_over`]).
// TRLC-LINKS: REQ-SDK-526
pub fn started_host_image(log: &str, key: &HostImage) -> Result<(), String> {
    let starts = image_starts(log);
    let copy0 = key.crc32.map(|crc| (0, crc));
    // the loader model alone says that it chooses, or it names the image as well
    let chosen = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("host-image: "))
        .eq([LOADER_CHOOSES]);
    if chosen && (starts.is_empty() || snapshot_load(log).is_some()) {
        return Err(
            "the simulator's log names no image that the loader started from power-on".into(),
        );
    }
    if let Some(s) = starts.iter().find(|s| copy0.is_none() || s.copy != copy0) {
        return Err(format!(
            "the start at {} s did not take the named image ({}) from host copy 0",
            s.at, key.sha256
        ));
    }
    if chosen {
        return Ok(());
    }
    match sim_host_image(log) {
        Some(sha) if sha.eq_ignore_ascii_case(&key.sha256) => Ok(()),
        Some(sha) => Err(format!(
            "the simulator ran host image {sha}, not the named one ({})",
            key.sha256
        )),
        None => Err(
            "the simulator's log does not name the host image that ran (one `host-image:` line, \
             no snapshot; an older simulator does not print it)"
                .into(),
        ),
    }
}

/// The `host-image:` line of a run whose loader model picks the image: the start events name it.
const LOADER_CHOOSES: &str = "the loader chooses it (event: start)";

/// Milestone of the verdict rules: the maker's firmware, started by the rescue image, runs.
pub const MAKER_IMAGE: &str = "maker-image";

/// When the image that `log` names started the maker's firmware (simulated seconds,
/// [`MAKER_IMAGE`]); `None`: it did not, or the run had no verdict rules that would say so.
// TRLC-LINKS: REQ-SDK-526
pub fn handed_over(log: &str) -> Option<f64> {
    let at = |l: &str| {
        let (at, name) = l.trim().split_once(" s milestone ")?;
        at.parse().ok().filter(|_| name == MAKER_IMAGE)
    };
    log.lines().find_map(at)
}

/// The run was attested on a simulator that descends from the current [`MIN_SIM_COMMIT`], with
/// the known-sites file given now (never without one).
// TRLC-LINKS: REQ-SDK-052
pub fn sim_ok(r: &SimRun, known: &Known) -> bool {
    let attested = r.sim.as_deref().and_then(|s| s.split_once('@'));
    // `MIN~provisional` never equals the minimum: provisional runs never qualify
    let with = attested.and_then(|(_, a)| a.strip_prefix(MIN_SIM_COMMIT)?.strip_prefix('/'));
    with.is_some() && with == known.sha256().ok()
}

/// Checks that a simulator commit descends from [`MIN_SIM_COMMIT`] (`git merge-base
/// --is-ancestor` in the simulator's repository).
pub type SimVerifier<'a> = &'a dyn Fn(&str) -> Result<(), String>;

/// [`SimVerifier`] using git in `repo`.
// TRLC-LINKS: REQ-SDK-052
pub fn git_verifier(repo: &Path) -> impl Fn(&str) -> Result<(), String> + '_ {
    move |commit: &str| {
        let st = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["merge-base", "--is-ancestor", MIN_SIM_COMMIT, commit])
            .status()
            .map_err(|e| format!("git: {e}"))?;
        if st.success() {
            Ok(())
        } else {
            Err(format!(
                "simulator commit {commit} does not descend from the minimum {MIN_SIM_COMMIT} \
                 (or is not in {})",
                repo.display()
            ))
        }
    }
}

/// The simulator's report of host accesses to the unmodelled boot ROM (`rom:` line).
#[derive(Clone, Debug, PartialEq)]
pub struct RomReport {
    pub reads: u64,
    pub writes: u64,
    /// `(seconds, master, address)` of the first and last read.
    pub first_read: Option<(f64, String, u64)>,
    pub last_read: Option<(f64, String, u64)>,
}

/// A group of boot-ROM reads the simulator reports (`rom_read:` line): one per master,
/// instruction address (pc 0: not made by an instruction), core address and ROM address.
#[derive(Clone, Debug, PartialEq)]
pub struct RomSite {
    pub master: String,
    pub pc: u64,
    pub addr: u64,
    pub phys: u64,
    pub count: u64,
    /// Seconds of the first and last read.
    pub first: f64,
    pub last: f64,
}

// TRLC-LINKS: REQ-SDK-052
fn hex_u64(v: &str) -> Option<u64> {
    u64::from_str_radix(v.strip_prefix("0x")?, 16).ok()
}

/// How a per-site report is closed: the error without the closing line, and the names in the
/// error for a count that does not match.
struct ReportEnd {
    missing: &'static str,
    report: &'static str,
    key: &'static str,
}

/// The sites of a report whose closing `KEY=N end` line said `end`.
// TRLC-LINKS: REQ-SDK-052
fn closed_report<T>(v: Vec<T>, end: Option<usize>, e: &ReportEnd) -> Result<Vec<T>, String> {
    match end {
        None => Err(e.missing.into()),
        Some(n) if n != v.len() => Err(format!(
            "the {} lists {} sites but ends with {}={n}",
            e.report,
            v.len(),
            e.key
        )),
        Some(_) => Ok(v),
    }
}

const ROM_SITES_END: ReportEnd = ReportEnd {
    missing: "a simulator log has no `rom_sites=N end` line (a simulator before the per-site \
              boot-ROM report, or a cut-off report)",
    report: "boot-ROM report",
    key: "rom_sites",
};

/// The fields of a `rom_read:` line as read so far.
#[derive(Default)]
struct RomSiteFields {
    master: Option<String>,
    pc: Option<u64>,
    addr: Option<u64>,
    phys: Option<u64>,
    count: Option<u64>,
    first: Option<f64>,
    last: Option<f64>,
}

const ROM_SITE_FIELDS: [(&str, Setter<RomSiteFields>); 7] = [
    ("master", |f, x| {
        f.master = Some(x.to_string());
        Ok(())
    }),
    ("pc", |f, x| {
        f.pc = hex_u64(x);
        Ok(())
    }),
    ("addr", |f, x| {
        f.addr = hex_u64(x);
        Ok(())
    }),
    ("phys", |f, x| {
        f.phys = hex_u64(x);
        Ok(())
    }),
    ("count", |f, x| {
        f.count = x.parse().ok();
        Ok(())
    }),
    ("first", |f, x| {
        f.first = x.parse().ok();
        Ok(())
    }),
    ("last", |f, x| {
        f.last = x.parse().ok();
        Ok(())
    }),
];

/// One `rom_read:` line `l` (`r`: after the prefix).
// TRLC-LINKS: REQ-SDK-052
fn parse_rom_site(l: &str, r: &str) -> Result<RomSite, String> {
    let bad = || format!("bad `rom_read:` line: {l}");
    let mut f = RomSiteFields::default();
    set_fields(r.split_whitespace(), &mut f, &ROM_SITE_FIELDS).map_err(|()| bad())?;
    Ok(RomSite {
        master: f.master.ok_or_else(bad)?,
        pc: f.pc.ok_or_else(bad)?,
        addr: f.addr.ok_or_else(bad)?,
        phys: f.phys.ok_or_else(bad)?,
        count: f.count.ok_or_else(bad)?,
        first: f.first.ok_or_else(bad)?,
        last: f.last.ok_or_else(bad)?,
    })
}

/// Parse a log's per-site boot-ROM report: the `rom_read:` lines and the closing
/// `rom_sites=N end` line, whose N must match.
// TRLC-LINKS: REQ-SDK-052
pub fn parse_rom_sites(log: &str) -> Result<Vec<RomSite>, String> {
    let mut v = Vec::new();
    let mut end = None;
    for l in log.lines().map(str::trim) {
        if let Some(r) = l.strip_prefix("rom_read: ") {
            v.push(parse_rom_site(l, r)?);
            continue;
        }
        let Some(n) = l
            .strip_prefix("rom_sites=")
            .and_then(|r| r.strip_suffix(" end"))
        else {
            continue;
        };
        if end.is_some() {
            return Err("several `rom_sites=` lines".into());
        }
        end = Some(n.parse::<usize>().map_err(|_| format!("bad line: {l}"))?);
    }
    closed_report(v, end, &ROM_SITES_END)
}

// TRLC-LINKS: REQ-SDK-052
fn rom_access(f: &str) -> Option<(f64, String, u64)> {
    if f == "-" {
        return None;
    }
    let mut it = f.splitn(3, ':');
    let t = it.next()?.parse().ok()?;
    let m = it.next()?.to_string();
    let a = u64::from_str_radix(it.next()?.trim_start_matches("0x"), 16).ok()?;
    Some((t, m, a))
}

/// Parse a log's `rom: host boot ROM (not modelled) reads=N writes=M first_read=F first_write=F
/// last_read=F` line (F = `-` or `SECONDS:MASTER:ADDRESS`).
// TRLC-LINKS: REQ-SDK-052
pub fn parse_rom(log: &str) -> Option<RomReport> {
    let l = log
        .lines()
        .find_map(|l| l.trim().strip_prefix("rom: host boot ROM (not modelled) "))?;
    let mut r = RomReport {
        reads: 0,
        writes: 0,
        first_read: None,
        last_read: None,
    };
    let (mut reads, mut writes) = (None, None);
    for kv in l.split_whitespace() {
        let (k, v) = kv.split_once('=')?;
        match k {
            "reads" => reads = v.parse().ok(),
            "writes" => writes = v.parse().ok(),
            "first_read" => r.first_read = rom_access(v),
            "last_read" => r.last_read = rom_access(v),
            _ => {}
        }
    }
    r.reads = reads?;
    r.writes = writes?;
    Some(r)
}

/// A run's boot-ROM accesses allow it as evidence: the `rom:` line and the per-site report
/// present, no writes, and every read at a known site ([`Known::check_rom`]: same master, pc,
/// core and ROM address; at most its count; its last read before its time). The groups must add
/// up to the `rom:` line's reads. Anything else means the run depended on ROM or loader contents
/// the simulator does not model.
// TRLC-LINKS: REQ-SDK-052
pub fn rom_ok(log: &str, known: &Known) -> Result<(), String> {
    let r = parse_rom(log)
        .ok_or("a simulator log has no `rom:` line (a simulator before the boot-ROM report)")?;
    if r.writes != 0 {
        return Err(format!(
            "the run wrote the unmodelled boot ROM {} times",
            r.writes
        ));
    }
    let sites = parse_rom_sites(log)?;
    let mut total: u64 = 0;
    for x in &sites {
        total = total.saturating_add(x.count);
        known.check_rom(x)?;
    }
    if total != r.reads {
        return Err(format!(
            "the boot-ROM sites add up to {total} reads, the `rom:` line says {}",
            r.reads
        ));
    }
    Ok(())
}

/// The simulator's report of firmware reads of the identity device (`ident:` line).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentReport {
    pub reads: u64,
    /// Reads the simulator's identity-device model does not answer.
    pub unsupported: u64,
    /// The first unsupported read as the simulator prints it, `None` for `-`.
    pub first_unsupported: Option<String>,
}

/// Parse a log's `ident: reads=N unsupported=M first_unsupported=F` line.
// TRLC-LINKS: REQ-SDK-052
pub fn parse_ident(log: &str) -> Option<IdentReport> {
    let l = log.lines().find_map(|l| l.trim().strip_prefix("ident: "))?;
    let (mut reads, mut unsupported, mut first) = (None, None, None);
    for kv in l.split_whitespace() {
        let (k, v) = kv.split_once('=')?;
        match k {
            "reads" => reads = v.parse().ok(),
            "unsupported" => unsupported = v.parse().ok(),
            "first_unsupported" => first = Some((v != "-").then(|| v.to_string())),
            _ => {}
        }
    }
    Some(IdentReport {
        reads: reads?,
        unsupported: unsupported?,
        first_unsupported: first?,
    })
}

/// One group of identity-device transactions the simulator reports (`ident_site:` line): the
/// command and address bytes the host sent (`None` for none), the data bytes delivered, the
/// outcome (`ok`, `cmd_refused`, `addr_refused`, `overrun`, `empty`). The pc is always the
/// firmware's bit-bang helper, so sites are told apart by these fields, not by pc.
#[derive(Clone, Debug, PartialEq)]
pub struct IdentSite {
    pub cmd: Option<u8>,
    pub addr: Option<u8>,
    pub len: u64,
    pub outcome: String,
    pub count: u64,
    pub first: f64,
    pub last: f64,
}

/// The identity-device read commands, seen in runs of the maker's firmware in the simulator. Any
/// other command byte could be a write or verify and fails the run.
pub const IDENT_READ_CMDS: [u8; 4] = [0xBD, 0xB5, 0xB9, 0xBE];

// TRLC-LINKS: REQ-SDK-052
fn hex_byte(v: &str) -> Result<Option<u8>, ()> {
    if v == "-" {
        return Ok(None);
    }
    let h = v.strip_prefix("0x").ok_or(())?;
    u8::from_str_radix(h, 16).map(Some).map_err(|_| ())
}

const IDENT_SITES_END: ReportEnd = ReportEnd {
    missing: "a simulator log has no `ident_sites=N end` line (a simulator before the per-site \
              identity report, or a cut-off report)",
    report: "identity-device report",
    key: "ident_sites",
};

/// The fields of an `ident_site:` line as read so far.
#[derive(Default)]
struct IdentSiteFields {
    cmd: Option<Option<u8>>,
    addr: Option<Option<u8>>,
    len: Option<u64>,
    outcome: Option<String>,
    count: Option<u64>,
    first: Option<f64>,
    last: Option<f64>,
}

const IDENT_SITE_FIELDS: [(&str, Setter<IdentSiteFields>); 7] = [
    ("cmd", |f, x| {
        f.cmd = Some(hex_byte(x)?);
        Ok(())
    }),
    ("addr", |f, x| {
        f.addr = Some(hex_byte(x)?);
        Ok(())
    }),
    ("len", |f, x| {
        f.len = x.parse().ok();
        Ok(())
    }),
    ("outcome", |f, x| {
        f.outcome = Some(x.to_string());
        Ok(())
    }),
    ("count", |f, x| {
        f.count = x.parse().ok();
        Ok(())
    }),
    ("first", |f, x| {
        f.first = x.parse().ok();
        Ok(())
    }),
    ("last", |f, x| {
        f.last = x.parse().ok();
        Ok(())
    }),
];

/// One `ident_site:` line `l` (`r`: after the prefix).
// TRLC-LINKS: REQ-SDK-052
fn parse_ident_site(l: &str, r: &str) -> Result<IdentSite, String> {
    let bad = || format!("bad `ident_site:` line: {l}");
    let mut f = IdentSiteFields::default();
    set_fields(r.split_whitespace(), &mut f, &IDENT_SITE_FIELDS).map_err(|()| bad())?;
    Ok(IdentSite {
        cmd: f.cmd.ok_or_else(bad)?,
        addr: f.addr.ok_or_else(bad)?,
        len: f.len.ok_or_else(bad)?,
        outcome: f.outcome.ok_or_else(bad)?,
        count: f.count.ok_or_else(bad)?,
        first: f.first.ok_or_else(bad)?,
        last: f.last.ok_or_else(bad)?,
    })
}

/// The N of an `ident_sites=N end` line `l` (`r`: after `ident_sites=`).
// TRLC-LINKS: REQ-SDK-052
fn parse_ident_sites_end(l: &str, r: &str) -> Result<usize, String> {
    let mut w = r.split_whitespace();
    let n = w.next().and_then(|n| n.parse::<usize>().ok());
    match (n, w.next(), w.next()) {
        (Some(n), Some("end"), None) => Ok(n),
        (Some(_), Some(d), _) if d.starts_with("dropped=") => Err(format!(
            "the identity-device report dropped transactions ({d}): not all of the \
             run's accesses are listed"
        )),
        _ => Err(format!("bad line: {l}")),
    }
}

/// Parse a log's per-site identity-device report: the `ident_site:` lines and the closing
/// `ident_sites=N end` line, whose N must match. A report that dropped transactions
/// (`dropped=M`) is refused.
// TRLC-LINKS: REQ-SDK-052
pub fn parse_ident_sites(log: &str) -> Result<Vec<IdentSite>, String> {
    let mut v = Vec::new();
    let mut end = None;
    for l in log.lines().map(str::trim) {
        if let Some(r) = l.strip_prefix("ident_site: ") {
            v.push(parse_ident_site(l, r)?);
            continue;
        }
        let Some(r) = l.strip_prefix("ident_sites=") else {
            continue;
        };
        if end.is_some() {
            return Err("several `ident_sites=` lines".into());
        }
        end = Some(parse_ident_sites_end(l, r)?);
    }
    closed_report(v, end, &IDENT_SITES_END)
}

/// A run's identity-device transactions allow it as evidence: the `ident:` line and the
/// per-site report present and complete, every command byte a read command
/// ([`IDENT_READ_CMDS`]), every site a known one ([`Known::check_ident`]: with its exact
/// count and time where it has them), and the sites adding up to the `ident:` line (refused transactions to
/// `unsupported=`, bytes delivered by modelled reads to `reads=`).
// TRLC-LINKS: REQ-SDK-052
pub fn ident_ok(log: &str, known: &Known) -> Result<(), String> {
    let r = parse_ident(log)
        .ok_or("a simulator log has no `ident:` line (a simulator before the identity report)")?;
    let sites = parse_ident_sites(log)?;
    let (mut refused, mut bytes): (u64, u64) = (0, 0);
    for x in &sites {
        known.check_ident(x)?;
        if x.outcome == "ok" {
            bytes = bytes.saturating_add(x.count.saturating_mul(x.len));
        } else {
            refused = refused.saturating_add(x.count);
        }
    }
    if refused != r.unsupported || bytes != r.reads {
        return Err(format!(
            "the identity-device sites add up to {refused} refused and {bytes} bytes read, the \
             `ident:` line says unsupported={} reads={}",
            r.unsupported, r.reads
        ));
    }
    Ok(())
}

/// The verified `COMMIT@MIN/KNOWN_SITES_SHA256` of one or more logs (all must name the same
/// commit).
// TRLC-LINKS: REQ-SDK-052
fn verified_sim(logs: &[&str], known: &Known, verify: SimVerifier) -> Result<String, String> {
    let mut commits: Vec<String> = Vec::new();
    for l in logs {
        let c = sim_commit(l)
            .ok_or("a simulator log has no `simulator commit: <40 hex>` line (or a dirty tree)")?;
        if !commits.contains(&c) {
            commits.push(c);
        }
    }
    let [c] = commits.as_slice() else {
        return Err(format!(
            "the logs name several simulator commits: {commits:?}"
        ));
    };
    verify(c)?;
    for l in logs {
        rom_ok(l, known)?;
        ident_ok(l, known)?;
    }
    let provisional = if SIM_MIN_PROVISIONAL {
        "~provisional"
    } else {
        ""
    };
    Ok(format!(
        "{c}@{MIN_SIM_COMMIT}{provisional}/{}",
        known.sha256()?
    ))
}

/// The simulator's reference timing mode (`--exact`).
pub const TIMING_EXACT: &str = "exact";

/// The timing mode and the late deliveries (calls plus signals) of a finished simulator log. A
/// log that loaded a snapshot has mode `…-from-snapshot` (never evidence) unless its snapshot's
/// origin was verified ([`check_snapshot_origin`]).
// TRLC-LINKS: REQ-SDK-052
pub fn parse_sim_log(text: &str) -> (Option<String>, Option<u64>) {
    parse_sim_log_with(text, false)
}

/// [`parse_sim_log`] for a log whose snapshot origin has been verified (`origin_ok`).
// TRLC-LINKS: REQ-SDK-052
pub fn parse_sim_log_with(text: &str, origin_ok: bool) -> (Option<String>, Option<u64>) {
    let line = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("timing mode: "))
        .next_back();
    // Speculative spans are not byte-identical to plain `--exact` (simulator user guide §3), so
    // they are their own mode and never evidence.
    let speculative = line.is_some_and(|m| m.contains("speculative"))
        || text.lines().any(|l| l.trim().starts_with("speculation: "));
    // A run started from a snapshot counts only if the snapshot was saved by a run from
    // power-on in plain --exact on the same simulator (>= MIN_SIM_COMMIT, where a restart from
    // a snapshot is byte-identical to the straight run). Saving a snapshot changes nothing.
    let from_snapshot = !origin_ok && snapshot_load(text).is_some();
    let mode = line.and_then(|m| m.split_whitespace().next()).map(|m| {
        let mut m = m.to_string();
        if speculative {
            m.push_str("-speculative");
        }
        if from_snapshot {
            m.push_str("-from-snapshot");
        }
        m
    });
    // "N synchronous calls, M late (max ...); K signals, L late (max ...); ..." -> M + L
    let late = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("timing: "))
        .next_back()
        .and_then(|t| {
            let mut parts = t.split(';');
            let late_in = |p: &str| -> Option<u64> {
                p.split(',').nth(1)?.split_whitespace().next()?.parse().ok()
            };
            let calls = late_in(parts.next()?)?;
            let signals = match parts.next() {
                Some(p) if p.contains("signals") => late_in(p)?,
                _ => 0,
            };
            calls.checked_add(signals)
        });
    (mode, late)
}

/// Where the snapshot a run started from came from: the snapshot file (SHA-256 and length)
/// and the log of the run that saved it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotOrigin {
    pub snapshot_sha256: String,
    pub snapshot_len: u64,
    pub parent_log: String,
}

/// `(path, time)` of a log's `loaded snapshot PATH at T s` line.
// TRLC-LINKS: REQ-SDK-052
fn snapshot_load(log: &str) -> Option<(String, String)> {
    let l = log
        .lines()
        .find_map(|l| l.trim().strip_prefix("loaded snapshot "))?;
    let (path, rest) = l.rsplit_once(" at ")?;
    Some((
        path.to_string(),
        rest.trim().trim_end_matches(" s").to_string(),
    ))
}

/// `(time, bytes)` of each `saved snapshot PATH at T s (N bytes)` line.
// TRLC-LINKS: REQ-SDK-052
fn snapshot_saves(log: &str) -> Vec<(String, u64)> {
    log.lines()
        .filter_map(|l| l.trim().strip_prefix("saved snapshot "))
        .filter_map(|l| {
            let (_, rest) = l.rsplit_once(" at ")?;
            let (t, n) = rest.split_once(" s (")?;
            let n = n.strip_suffix(" bytes)")?.parse().ok()?;
            Some((t.trim().to_string(), n))
        })
        .collect()
}

/// Check that `child` started from a snapshot saved by a qualifying run: the parent ran from
/// power-on (no snapshot loaded), in plain `--exact` (not speculative), on the same simulator
/// commit, finished with 0 late deliveries, and saved a snapshot at the time the child loaded
/// one, with the snapshot file's length. Returns `SNAPSHOT_SHA256/PARENT_LOG_SHA256`.
// TRLC-LINKS: REQ-SDK-052
pub fn check_snapshot_origin(
    child: &str,
    o: &SnapshotOrigin,
    known: &Known,
) -> Result<String, String> {
    let (_, t) = snapshot_load(child).ok_or("the run did not load a snapshot")?;
    let p = &o.parent_log;
    rom_ok(p, known).map_err(|e| format!("the snapshot's parent run: {e}"))?;
    ident_ok(p, known).map_err(|e| format!("the snapshot's parent run: {e}"))?;
    if snapshot_load(p).is_some() {
        return Err("the snapshot's parent run itself started from a snapshot".into());
    }
    let (mode, late) = parse_sim_log(p);
    if mode.as_deref() != Some(TIMING_EXACT) {
        return Err(format!(
            "the snapshot's parent run is not plain --exact: {mode:?}"
        ));
    }
    if late != Some(0) {
        return Err(format!(
            "the snapshot's parent run is unfinished or late: {late:?}"
        ));
    }
    match (sim_commit(child), sim_commit(p)) {
        (Some(a), Some(b)) if a == b => {}
        (a, b) => {
            return Err(format!(
                "the snapshot's parent ran on another simulator: {b:?}, this run {a:?}"
            ))
        }
    }
    if !snapshot_saves(p)
        .iter()
        .any(|(pt, n)| *pt == t && *n == o.snapshot_len)
    {
        return Err(format!(
            "the parent run saved no snapshot at {t} s of {} bytes",
            o.snapshot_len
        ));
    }
    Ok(format!(
        "{}/{}",
        o.snapshot_sha256,
        host_sha256(p.as_bytes())
    ))
}

/// Add the late-call count from a finished simulator log to the last matching firmware run
/// (`hxupdate attest-timing`). Returns the run as recorded.
// TRLC-LINKS: REQ-SDK-052
pub fn attest_timing(
    ev: &Evidence<'_>,
    a: &TimingAttestation<'_>,
    verify: SimVerifier,
) -> Result<SimRun, String> {
    let sim_log = a.sim_log;
    let sim = verified_sim(&[sim_log], ev.known, verify)?;
    let snap = a
        .origin
        .map(|o| check_snapshot_origin(sim_log, o, ev.known))
        .transpose()?;
    let (mode, late) = parse_sim_log_with(sim_log, snap.is_some());
    let late = late.ok_or("the simulator log has no final `timing:` line (run not finished?)")?;
    let mode = mode.ok_or("the simulator log has no `timing mode:` line")?;
    let text = fs::read_to_string(ev.path).map_err(|e| format!("{}: {e}", ev.path.display()))?;
    let mut run = text
        .lines()
        .filter_map(SimRun::parse)
        .rfind(|r| waits_for_timing(r, a.sha256))
        .ok_or("no firmware run of this archive waiting for timing")?;
    if run.timing != mode {
        return Err(format!(
            "run recorded timing {}, the log says {mode}",
            run.timing
        ));
    }
    run.late_calls = Some(late);
    run.sim = Some(sim);
    run.snap = snap;
    run.options = one_set_of_options(&[sim_log])?;
    record_run(ev.path, &run).map_err(|e| e.to_string())?;
    Ok(run)
}

/// What [`attest_timing`] attests: the archive (`sha256`), the finished simulator log, and the
/// snapshot that log started from, if any.
#[derive(Clone, Copy, Debug)]
pub struct TimingAttestation<'a> {
    pub sha256: &'a str,
    pub sim_log: &'a str,
    pub origin: Option<&'a SnapshotOrigin>,
}

/// A firmware run of archive `sha256` without its late-call count yet.
// TRLC-LINKS: REQ-SDK-052
fn waits_for_timing(r: &SimRun, sha256: &str) -> bool {
    let firmware =
        [RUN_USBIP_EXTERNAL, RUN_FIRMWARE_SWEEP, RUN_SERVICE_FULL].contains(&r.target.as_str());
    r.key == sha256 && firmware && r.late_calls.is_none()
}

/// One cut of a firmware-simulator sweep, as the harness reports it (`attest-sweep --results`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SweepCut {
    /// The plan descriptor ([`cut_plan`]).
    pub desc: String,
    /// After the cut the unit came back on USB, the update completed and a final start found
    /// all partitions valid.
    pub recovered: bool,
    /// Contents of the simulator logs of this cut (the cut run and the restart, at least).
    pub logs: Vec<String>,
    /// The client used `--sim-fast` in this cut's updates.
    pub sim_fast: bool,
    /// The client used the reduced inspection in this cut's updates.
    pub reduced_inspect: bool,
    /// The cut run (`logs[0]`) started from this snapshot.
    pub origin: Option<SnapshotOrigin>,
    /// Link anomalies from this cut's update logs (`pipe:` lines), `None` if a log has none.
    pub anomalies: Option<u64>,
    /// Partitions outside the written ones that differ from the parent image after recovery
    /// ([`crate::untouched::changed`]); `None` if not checked. Required: `Some(0)`.
    pub untouched: Option<usize>,
    /// A restart or recovery log of this cut ran without the DSPs
    /// ([`crate::logcut::check_dsp`]).
    pub no_dsp: bool,
    /// The first power-on after the cut ignored the recovery keys, the second did not.
    pub keys_ignored: bool,
    /// The one client build all update logs of this cut name; `None` if one names none.
    pub client: Option<String>,
}

/// The client build all `clients` (one per update log, [`crate::identity::from_log`]) name;
/// `None` if one names none, refused if two differ: one sweep is evidence for one client.
// TRLC-LINKS: REQ-SDK-052
pub fn one_client(clients: &[Option<String>]) -> Result<Option<String>, String> {
    let mut named = clients.iter().flatten();
    let first = named.next();
    if let Some(other) = named.find(|c| Some(*c) != first) {
        return Err(format!(
            "update logs of two client builds: {} and {other}",
            first.map_or("-", String::as_str)
        ));
    }
    Ok(first
        .filter(|_| clients.iter().all(Option::is_some))
        .cloned())
}

/// Record a power-cut sweep against the firmware simulator. It must cover every item of `plan`
/// with at least a cut-run and a restart log each; otherwise it is refused (nothing recorded).
/// It counts as exact only if every log is exact and finished; late calls are summed.
// TRLC-LINKS: REQ-SDK-052
pub fn record_firmware_sweep(
    ev: &Evidence<'_>,
    a: &SweepAttestation<'_>,
    verify: SimVerifier,
) -> Result<SimRun, String> {
    let plan = a.plan;
    let covered = covered_cuts(plan, a.cuts)?;
    let logs: Vec<&str> = covered
        .iter()
        .flat_map(|c| c.logs.iter().map(String::as_str))
        .collect();
    let sim = verified_sim(&logs, ev.known, verify)?;
    let options = one_set_of_options(&logs)?;
    let ran = match a.target {
        RUN_SERVICE_SWEEP | RUN_VENDOR_SWEEP => Some(a.key),
        RUN_WAY_BACK_SWEEP
        | RUN_SELF_UPDATE_SWEEP
        | RUN_MAKER_WAY_BACK_SWEEP
        | RUN_INSTALL_SWEEP
        | RUN_INSTALL_UNDO_SWEEP => Some(a.host.ok_or("the sweep names no host image that wrote")?),
        _ => None,
    };
    let ran = ran.map(|sha256| HostImage {
        sha256: sha256.into(),
        crc32: a.crc32,
    });
    ran.map_or(Ok(()), |host| cut_runs_ran(&covered, &host, a.target))?;
    let t = sweep_timing(&covered, ev.known)?;
    let nodsp = no_dsp_evidence(a, &covered)?;
    // a stray write outside the written partitions counts as a failed cut
    let unrecovered = covered
        .iter()
        .filter(|c| !c.recovered || c.untouched != Some(0))
        .count();
    let run = SimRun {
        key: a.key.into(),
        target: a.target.into(),
        cuts: plan.len(),
        bricks: unrecovered,
        ok: unrecovered == 0 && t.late.is_some(),
        timing: if t.exact { TIMING_EXACT } else { "mixed" }.into(),
        late_calls: t.late,
        sim_fast: covered.iter().any(|c| c.sim_fast),
        plan: Some(format!("{}:{}", a.kind, plan_digest(plan))),
        sim: Some(sim),
        reduced_inspect: covered.iter().any(|c| c.reduced_inspect),
        snap: (!t.snaps.is_empty()).then(|| t.snaps.join(",")),
        anomalies: covered
            .iter()
            .try_fold(0u64, |a, c| c.anomalies.and_then(|n| a.checked_add(n))),
        nodsp,
        allowed: a.allowed.map(str::to_string),
        keys_ignored: covered.iter().filter(|c| c.keys_ignored).count(),
        client: one_client(&covered.iter().map(|c| c.client.clone()).collect::<Vec<_>>())?,
        records: a.records.map(<[u32]>::to_vec),
        host: a.host.map(str::to_string),
        options,
        programs: a.programs.map(hex),
    };
    record_run(ev.path, &run).map_err(|e| e.to_string())?;
    Ok(run)
}

/// Every run that was cut ran the host image `key` and nothing else, or for a [`RUN_MAKER_WAY_BACK_SWEEP`]
/// the maker's firmware after it. What starts after the cut may be another copy.
// TRLC-LINKS: REQ-SDK-526, REQ-SDK-551
fn cut_runs_ran(cuts: &[&SweepCut], key: &HostImage, target: &str) -> Result<(), String> {
    let ran = |log: &str| {
        if target != RUN_MAKER_WAY_BACK_SWEEP {
            return ran_host_image(log, key);
        }
        started_host_image(log, key)?;
        handed_over(log).map(drop).ok_or(format!(
            "no milestone {MAKER_IMAGE}: the maker's firmware did not run"
        ))
    };
    cuts.iter().try_for_each(|c| {
        let log = c.logs.first().map_or("", String::as_str);
        ran(log).map_err(|e| format!("{}: {e}", c.desc))
    })
}

/// Where the equivalence of recoveries without the DSPs is shown, if a cut has one: one word.
// TRLC-LINKS: REQ-SDK-052
fn no_dsp_evidence(a: &SweepAttestation<'_>, cuts: &[&SweepCut]) -> Result<Option<String>, String> {
    if !cuts.iter().any(|c| c.no_dsp) {
        return Ok(None);
    }
    let named = a
        .no_dsp_evidence
        .filter(|e| !e.is_empty() && !e.contains(char::is_whitespace));
    let evidence = named.ok_or(
        "recoveries ran without the DSPs: name the equivalence evidence (--no-dsp-evidence PATH, \
         one token)",
    )?;
    Ok(Some(evidence.to_string()))
}

/// What [`record_firmware_sweep`] records: the run's key and target, the plan's kind
/// ([`PLAN_FULL`] or [`PLAN_VENDOR`]), the plan and the cuts the harness reports.
#[derive(Clone, Copy, Debug)]
pub struct SweepAttestation<'a> {
    pub key: &'a str,
    pub target: &'a str,
    pub kind: &'a str,
    pub plan: &'a [String],
    pub cuts: &'a [SweepCut],
    /// Where the equivalence of DSP-less recoveries is shown; required when a cut has one.
    pub no_dsp_evidence: Option<&'a str>,
    /// The SHA-256 of the allow-list the whole-card compare used, if any (recorded).
    pub allowed: Option<&'a str>,
    /// The records the sweep's update writes, if the target needs them named.
    pub records: Option<&'a [u32]>,
    /// The host image that did the writing ([`RUN_INSTALL_SWEEP`], [`RUN_WAY_BACK_SWEEP`]).
    pub host: Option<&'a str>,
    /// The CRC-32 of the image that every run which was cut has to have run ([`HostImage`]).
    pub crc32: Option<u32>,
    /// The build of the image of ours that wrote ([`SimRun::programs`]).
    pub programs: Option<[u8; 32]>,
}

// TRLC-LINKS: REQ-SDK-556
fn hex(b: [u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// What the owner should know before the way back with archive `sha256` through the rescue image that
/// reports the build `unit`: no way-back sweep that counts was written by that build, or nobody can tell.
/// `None`: one was. A warning only: it must never keep a unit from its maker's firmware.
// TRLC-LINKS: REQ-SDK-556
pub fn other_build_swept(
    ev: &Evidence<'_>,
    sha256: &str,
    unit: &Result<Option<[u8; 32]>, String>,
) -> Option<String> {
    let runs = ev.runs();
    let counts = |r: &&SimRun| {
        let same_client = crate::identity::same_wire(r.client.as_deref());
        r.key == sha256 && same_client && way_back_sweep_of(r, None, ev.known)
    };
    let swept: Vec<Option<&str>> = runs
        .iter()
        .filter(counts)
        .map(|r| r.programs.as_deref())
        .collect();
    let build = match unit {
        Ok(Some(h)) => hex(*h),
        Ok(None) => {
            return Some(
                "the rescue image on the unit does not name its build, so it is \
             not known whether the power-cut sweep of the way back was made with it"
                    .into(),
            )
        }
        Err(why) => {
            return Some(format!(
            "the unit did not say which build of the rescue image it runs ({why}), so it is not \
                 known whether the power-cut sweep of the way back was made with it"
        ))
        }
    };
    if swept.contains(&Some(build.as_str())) {
        return None;
    }
    let of: Vec<&str> = swept
        .iter()
        .map(|p| p.unwrap_or("a build that it does not name"))
        .collect();
    Some(format!(
        "the unit runs build {build} of the rescue image, and the power-cut sweep of the way back was made \
         with another: {}",
        of.join(", ")
    ))
}

impl<'a> SweepAttestation<'a> {
    /// The same sweep as a [`RUN_WAY_BACK_SWEEP`] of the archive `sha256`; `written`: the host image that
    /// did the parent's update, and the records it wrote ([`crate::logcut::Verifier::written_by`]).
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-525, REQ-SDK-550
    pub fn way_back(&self, sha256: &'a str, written: Option<(&'a str, &'a [u32])>) -> Option<Self> {
        let (host, records) = written?;
        Some(Self {
            key: sha256,
            target: RUN_WAY_BACK_SWEEP,
            records: Some(records),
            host: Some(host),
            ..*self
        })
    }
}

/// The cut of each plan item, in plan order; refused unless every item has exactly one row with
/// its untouched-partition check and at least the cut-run and restart logs, and no row names a
/// cut outside the plan.
// TRLC-LINKS: REQ-SDK-052
fn covered_cuts<'c>(plan: &[String], cuts: &'c [SweepCut]) -> Result<Vec<&'c SweepCut>, String> {
    if plan.is_empty() {
        return Err("empty cut plan".into());
    }
    only_planned(plan, cuts)?;
    let of = |d: &String| cuts.iter().find(|c| &c.desc == d);
    let missing: Vec<&str> = plan
        .iter()
        .filter(|d| of(d).is_none())
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        let first: Vec<&str> = missing.iter().take(10).copied().collect();
        return Err(format!(
            "the sweep does not cover the cut plan: {} of {} cuts missing: {}",
            missing.len(),
            plan.len(),
            first.join(", ")
        ));
    }
    let covered: Vec<&SweepCut> = plan.iter().filter_map(of).collect();
    if let Some(c) = covered.iter().find(|c| c.untouched.is_none()) {
        return Err(format!(
            "cut {}: no untouched-partition check (untouched= in the results line)",
            c.desc
        ));
    }
    if let Some(c) = covered.iter().find(|c| c.logs.len() < 2) {
        return Err(format!(
            "cut {}: needs the cut-run and the restart simulator logs",
            c.desc
        ));
    }
    Ok(covered)
}

/// At most one row per planned cut, and no other: a second row could hide a failure behind the
/// first, and a row for a cut the plan does not hold is not evidence of what it claims.
// TRLC-LINKS: REQ-SDK-052
fn only_planned(plan: &[String], cuts: &[SweepCut]) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for c in cuts {
        if !seen.insert(c.desc.as_str()) {
            return Err(format!("cut {}: more than one results row", c.desc));
        }
        if !plan.contains(&c.desc) {
            return Err(format!(
                "cut {}: a results row for no cut of the plan",
                c.desc
            ));
        }
    }
    Ok(())
}

/// Timing of a sweep's logs: verified snapshot origins, all exact, summed late deliveries
/// (`None` if a log is unfinished).
struct SweepTiming {
    snaps: Vec<String>,
    exact: bool,
    late: Option<u64>,
}

// TRLC-LINKS: REQ-SDK-052
fn sweep_timing(covered: &[&SweepCut], known: &Known) -> Result<SweepTiming, String> {
    let mut t = SweepTiming {
        snaps: Vec::new(),
        exact: true,
        late: Some(0),
    };
    for c in covered {
        let verified = cut_origin_verified(c, &mut t.snaps, known)?;
        for (k, l) in c.logs.iter().enumerate() {
            let (mode, n) = parse_sim_log_with(l, verified && k == 0);
            t.exact &= mode.as_deref() == Some(TIMING_EXACT);
            t.late = t.late.zip(n).and_then(|(a, b)| a.checked_add(b));
        }
    }
    Ok(t)
}

/// Whether the cut run started from a snapshot whose origin is verified (added to `snaps`
/// once); an origin that does not verify refuses the sweep.
// TRLC-LINKS: REQ-SDK-052
fn cut_origin_verified(
    c: &SweepCut,
    snaps: &mut Vec<String>,
    known: &Known,
) -> Result<bool, String> {
    let Some(o) = &c.origin else {
        return Ok(false);
    };
    let first = c.logs.first().map(String::as_str).unwrap_or_default();
    let t = check_snapshot_origin(first, o, known).map_err(|e| format!("cut {}: {e}", c.desc))?;
    if !snaps.contains(&t) {
        snaps.push(t);
    }
    Ok(true)
}

/// What `sweep` asks for and no run shows, as text: `runs` are those of archive `sha256`, `all`
/// those of every archive.
// TRLC-LINKS: REQ-SDK-052
fn missing_sweep(
    (runs, all): (&[&SimRun], &[SimRun]),
    (sha256, sweep): (&str, &SweepRule),
    ev: &Evidence<'_>,
) -> Option<String> {
    let path = ev.path.display();
    match sweep {
        SweepRule::Full(plan) => missing_full_sweep(runs, plan, ev.known).then(|| {
            format!(
                "no power-cut sweep of archive {sha256} on its full cut plan against the \
                 firmware simulator in {} (`--exact`, 0 late; `hxupdate cut-plan`, \
                 `attest-sweep`)",
                path
            )
        }),
        SweepRule::WayBack(host) => {
            let swept = |r: &&SimRun| way_back_sweep_of(r, host.as_deref(), ev.known);
            (!runs.iter().any(swept)).then(|| {
                let of = host.as_deref().map_or(String::new(), |h| format!(" ({h})"));
                format!(
                    "no power-cut sweep of archive {sha256} that an image of this project wrote{of}, \
                     records 0/1 last, in {path} (`hxupdate attest-sweep PACKAGE --plan logcut \
                     --service-under-test RESCUE_PACKAGE`, --exact, 0 late)"
                )
            })
        }
        SweepRule::Vendor(host) => {
            (!all.iter().any(|r| vendor_sweep_of(r, host, ev.known))).then(|| {
                format!(
                    "no representative power-cut sweep of the vendor update mode of host image \
                 {host} in {} (`hxupdate attest-sweep SUBSET --plan vendor-representative \
                 --vendor-host PKG`, --exact, 0 late)",
                    path
                )
            })
        }
    }
}

/// Why runs that passed were not counted: they are another client's.
// TRLC-LINKS: REQ-SDK-052
fn other_client(others: &[SimRun], path: &Path) -> Option<String> {
    let last = others.last()?;
    Some(format!(
        "{} runs in {} do not count: made by a client that may send something else than this one \
         (the last: client {}; this client: {})",
        others.len(),
        path.display(),
        last.client.as_deref().unwrap_or("not named"),
        crate::identity::token()
    ))
}

/// A power-cut sweep through USB/IP against the reference unit with no brick.
// TRLC-LINKS: REQ-SDK-052
fn reference_sweep(r: &SimRun) -> bool {
    r.target == RUN_USBIP_REFERENCE && no_brick(r)
}

/// A firmware-simulator run that counts: the simulator's reference timing mode with no late
/// cross-chip call (simulator user guide §3), on a verified simulator, with the full
/// 16-partition inspection before cmd 2 (only vendor-representative sweeps may use the reduced
/// one) and no link anomaly.
// TRLC-LINKS: REQ-SDK-052
fn exact_evidence(r: &SimRun, known: &Known) -> bool {
    let timing_ok = r.timing == TIMING_EXACT && r.late_calls == Some(0);
    let clean = !r.reduced_inspect && r.anomalies == Some(0);
    timing_ok && sim_ok(r, known) && clean
}

/// A sweep of the way back that counts, without a brick: written by the host image `host` of ours,
/// or by any one of ours if none is given.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-525, REQ-SDK-550
fn way_back_sweep_of(r: &SimRun, host: Option<&str>, known: &Known) -> bool {
    let by = r.host.as_deref();
    let by_ours =
        by.is_some_and(|h| known.vendor_host(h).is_none()) && (host.is_none() || by == host);
    let in_order = r.records.as_deref() == Some(&WAY_BACK_ORDER[..]);
    let sweep = r.target == RUN_WAY_BACK_SWEEP && logcut_plan(r) && no_brick(r);
    sweep && by_ours && in_order && exact_evidence(r, known)
}

/// The run names every record 0/1 that the full cut `plan` writes. A log-cut plan names no records by
/// itself: one of the data records alone looks the same.
// TRLC-LINKS: REQ-SDK-052
fn names_host_records(r: &SimRun, plan: &[String]) -> bool {
    let named = |i| r.records.as_ref().is_some_and(|v| v.contains(&i));
    let writes = |i: u32| plan.iter().any(|d| d.starts_with(&format!("inside:{i}:")));
    (0..2).all(|i| !writes(i) || named(i))
}

/// No counting firmware sweep covers the archive's full cut `plan`, or its log-cut plan
/// (checked against the parent run's write log when attested), without a brick.
// TRLC-LINKS: REQ-SDK-052
fn missing_full_sweep(runs: &[&SimRun], plan: &[String], known: &Known) -> bool {
    let want = format!("{PLAN_FULL}:{}", plan_digest(plan));
    !runs.iter().any(|r| {
        let full = r.plan.as_deref() == Some(want.as_str()) && r.cuts == plan.len();
        let covers = full || (logcut_plan(r) && r.cuts > 0 && names_host_records(r, plan));
        let sweep = r.target == RUN_FIRMWARE_SWEEP && covers && r.bricks == 0;
        exact_evidence(r, known) && sweep
    })
}

/// A representative sweep of the vendor update mode of host image `host`, exact, on a
/// verified simulator, without anomalies or bricks (the reduced inspection allowed).
// TRLC-LINKS: REQ-SDK-052
fn vendor_sweep_of(r: &SimRun, host: &str, known: &Known) -> bool {
    let kind = format!("{PLAN_VENDOR}:");
    let of_host = r.key == *host && r.target == RUN_VENDOR_SWEEP;
    let representative = r.plan.as_deref().is_some_and(|p| p.starts_with(&kind)) || logcut_plan(r);
    of_host && representative && vendor_evidence(r, known)
}

/// Exact with no late call on a verified simulator, no anomaly, no brick.
// TRLC-LINKS: REQ-SDK-052
fn vendor_evidence(r: &SimRun, known: &Known) -> bool {
    let timing_ok = r.timing == TIMING_EXACT && r.late_calls == Some(0);
    let clean = sim_ok(r, known) && r.anomalies == Some(0);
    timing_ok && clean && no_brick(r)
}

/// Which firmware-simulator sweep a device write needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SweepRule {
    /// Our own update service (the host image declares it): the archive's full [`cut_plan`].
    Full(Vec<String>),
    /// The vendor's update mode in this host image (SHA-256): a [`vendor_plan`] sweep.
    Vendor(String),
    /// The unit runs an image of ours: a [`RUN_WAY_BACK_SWEEP`] written by this one (SHA-256), or by
    /// any of ours (the rescue image, of which nothing shows the build for sure before the session).
    WayBack(Option<String>),
}

/// The host image whose update mode does the write: the unit's (the baseline's record 0), or
/// the package's when no baseline is given.
// TRLC-LINKS: REQ-SDK-052
pub fn service_host<'a>(pkg: &'a Package, baseline: Option<&'a Package>) -> Option<&'a [u8]> {
    baseline
        .and_then(|b| b.archive.record(0))
        .or(pkg.archive.record(0))
        .map(|r| r.image.as_slice())
}

/// The sweep rule for writing `pkg` over `baseline`.
// TRLC-LINKS: REQ-SDK-052
pub fn sweep_rule(pkg: &Package, baseline: Option<&Package>) -> SweepRule {
    // a host image of ours that forgot to declare its service must not count as the maker's
    let ours =
        |h: &[u8]| hxpkg::images::declares_update_service(h) || hxpkg::images::has_own_mark(h);
    match service_host(pkg, baseline) {
        Some(h) if !ours(h) => SweepRule::Vendor(host_sha256(h)),
        _ => SweepRule::Full(cut_plan(pkg, host_changes(pkg, baseline))),
    }
}

/// Inputs to the device gate.
#[derive(Debug)]
pub struct Request<'a> {
    pub pkg: &'a Package,
    pub baseline: Option<&'a Package>,
    pub unit_panel_version: Option<u32>,
    pub force_record3: bool,
    pub risk_flag: bool,
    pub log_file: bool,
    /// The recorded runs and the known-sites file ([`Known::default`], which refuses, if none
    /// is given).
    pub evidence: Evidence<'a>,
    pub unit: Identity,
    /// The owner's explicit decision to install a package that replaces records 0/1.
    pub owner_host_install: bool,
}

/// Evidence that a host image runs a working spec 08 §7 update service: in the simulator, that
/// image in update mode accepted a full vendor package from hxupdate, and a power-cut sweep
/// of that write, both `--exact` with 0 late calls. Keyed by the SHA-256 of the host image.
pub const RUN_SERVICE_FULL: &str = "service-full";
pub const RUN_SERVICE_SWEEP: &str = "service-sweep";

/// SHA-256 (hex) of a host image, the key of the service evidence.
// TRLC-LINKS: REQ-SDK-052
pub fn host_sha256(img: &[u8]) -> String {
    hxpkg::checksum::sha256_hex(img)
}

/// The package replaces records 0/1 (present and not identical to the baseline's, or no
/// baseline to compare with).
// TRLC-LINKS: REQ-SDK-052
pub fn host_changes(pkg: &Package, baseline: Option<&Package>) -> bool {
    (0..2u32).any(|i| match pkg.archive.record(i) {
        None => false,
        Some(r) => !baseline
            .and_then(|b| b.archive.record(i))
            .is_some_and(|b| hxpkg::images::same_partition(r, b)),
    })
}

/// What writing `r.pkg` does with records 0/1: both when they change; else, with the owner's
/// decision, only a copy that the unit reports damaged.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-521
fn host_records(r: &Request) -> HostRecords {
    // record 0 of such a unit is ours, whatever the baseline says
    if r.unit.own_service() {
        return HostRecords::Write;
    }
    match (host_changes(r.pkg, r.baseline), r.owner_host_install) {
        (true, _) => HostRecords::Write,
        (false, true) => HostRecords::Repair,
        (false, false) => HostRecords::Keep,
    }
}

/// Number of extra random chunk cuts in a firmware-simulator sweep plan.
pub const RANDOM_CUTS: usize = 20;

/// Chunk size the plans count in: the client's (its default, as large as a unit's select reply
/// allows: 4096 words).
// TRLC-LINKS: REQ-SDK-052
fn plan_chunk_words() -> usize {
    crate::proto::Guesses::default()
        .chunk_words
        .min(crate::proto::MAX_WORDS as usize)
}

/// The cut plan a firmware-simulator power-cut sweep must cover for `pkg` (records 0/1 only
/// when `with_host`), one descriptor per cut:
/// - `before-cmd:N` for each of cmds 2, 4, 5, 6, 7, 9, 10 (the first of each in the write phase);
/// - `abort:R:0` on the first record written: chunk 0 fails its checksum three times, the client
///   sends cmd 8, and power is cut before that cmd 8 (the only way cmd 8 occurs);
/// - `inside:R:K` for the first and the last chunk of every record written (so every record type);
/// - `inside:R:K` for [`RANDOM_CUTS`] further chunks, chosen deterministically from the archive
///   SHA-256 (all remaining chunks if there are fewer).
///
/// `inside` = power is cut part-way through that chunk's transfer.
// TRLC-LINKS: REQ-SDK-052
pub fn cut_plan(pkg: &Package, with_host: bool) -> Vec<String> {
    let mut plan: Vec<String> = [2, 4, 5, 6, 7, 9, 10]
        .iter()
        .map(|c| format!("before-cmd:{c}"))
        .collect();
    let order: Vec<u32> = crate::client::write_order(pkg, None)
        .into_iter()
        .filter(|i| with_host || *i > 1)
        .collect();
    let Some(first) = order.first() else {
        return plan;
    };
    plan.push(format!("abort:{first}:0"));
    let mut rest = Vec::new();
    for i in &order {
        let n = crate::proto::chunks(pkg.archive.record(*i).unwrap(), plan_chunk_words()).len();
        plan.push(format!("inside:{i}:0"));
        if n > 1 {
            plan.push(format!("inside:{i}:{}", n.saturating_sub(1)));
        }
        rest.extend((1..n.saturating_sub(1)).map(|k| (*i, k)));
    }
    // deterministic choice from the archive SHA-256 (xorshift seeded by its first 8 bytes)
    let h = pkg.sha256_hex();
    let mut x = u64::from_str_radix(&h[..16], 16).expect("hex") | 1;
    for _ in 0..RANDOM_CUTS.min(rest.len()) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let pick = x.checked_rem(rest.len() as u64).unwrap_or(0) as usize;
        let (i, k) = rest.swap_remove(pick);
        plan.push(format!("inside:{i}:{k}"));
    }
    plan
}

/// Extra middle-chunk cuts in the large record of a [`vendor_plan`].
pub const VENDOR_RANDOM_CUTS: usize = 3;

/// The representative cut plan for a sweep of the vendor's update mode (about 15 cuts):
/// - `before-cmd:N` for each of cmds 2, 4, 5, 6, 7, 9, 10, and `abort:R:0` (cmd 8) on the first
///   record written;
/// - `inside:R:0` and `inside:R:last` in two records: the largest one, and the smallest one with
///   at least two chunks (of another kind than the largest if the package has one);
/// - `inside:R:K` for [`VENDOR_RANDOM_CUTS`] middle chunks of the large record, chosen from the
///   archive SHA-256.
///
/// Records 0/1 are not part of it. Refused if the package does not have two such records (use a
/// subset package with a small and a large record).
// TRLC-LINKS: REQ-SDK-052
pub fn vendor_plan(pkg: &Package) -> Result<Vec<String>, String> {
    let mut plan: Vec<String> = [2, 4, 5, 6, 7, 9, 10]
        .iter()
        .map(|c| format!("before-cmd:{c}"))
        .collect();
    let order: Vec<u32> = crate::client::write_order(pkg, None)
        .into_iter()
        .filter(|i| *i > 1)
        .collect();
    let first = *order
        .first()
        .ok_or("the package has no application record")?;
    plan.push(format!("abort:{first}:0"));
    let info = |i: u32| {
        let r = pkg.archive.record(i).expect("record in write order");
        (i, r.kind, crate::proto::chunks(r, plan_chunk_words()).len())
    };
    let recs: Vec<(u32, u32, usize)> = order.iter().map(|i| info(*i)).collect();
    let large = *recs
        .iter()
        .max_by_key(|r| (r.2, std::cmp::Reverse(r.0)))
        .expect("non-empty");
    let smallest = |same_kind_ok: bool| {
        recs.iter()
            .filter(|r| {
                let kind_ok = same_kind_ok || r.1 != large.1;
                r.0 != large.0 && r.2 >= 2 && kind_ok
            })
            .min_by_key(|r| (r.2, r.0))
            .copied()
    };
    let small = smallest(false)
        .or_else(|| smallest(true))
        .ok_or("the package needs a second record with at least 2 chunks")?;
    if large.2 < 2 + VENDOR_RANDOM_CUTS {
        return Err(format!(
            "the largest record ({}) has {} chunks; need at least {}",
            large.0,
            large.2,
            2 + VENDOR_RANDOM_CUTS
        ));
    }
    for (i, _, n) in [small, large] {
        plan.push(format!("inside:{i}:0"));
        plan.push(format!("inside:{i}:{}", n.saturating_sub(1)));
    }
    let mut rest: Vec<usize> = (1..large.2.saturating_sub(1)).collect();
    let h = pkg.sha256_hex();
    let mut x = u64::from_str_radix(&h[..16], 16).expect("hex") | 1;
    for _ in 0..VENDOR_RANDOM_CUTS {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let pick = x.checked_rem(rest.len() as u64).unwrap_or(0) as usize;
        let k = rest.swap_remove(pick);
        plan.push(format!("inside:{}:{k}", large.0));
    }
    Ok(plan)
}

/// Digest of a cut plan (recorded with a sweep attestation; the gate recomputes it).
// TRLC-LINKS: REQ-SDK-052
pub fn plan_digest(plan: &[String]) -> String {
    host_sha256(plan.join("\n").as_bytes())
}

/// The record file of evidence runs, and the known-sites file they are judged with.
#[derive(Clone, Copy, Debug)]
pub struct Evidence<'a> {
    pub path: &'a Path,
    pub known: &'a Known,
}

// TRLC-LINKS: REQ-SDK-052
fn owner_needed() -> String {
    "replacing records 0/1 needs the owner's explicit decision \
     (--owner-decides-host-install)"
        .to_string()
}

impl Evidence<'_> {
    // TRLC-LINKS: REQ-SDK-052
    fn runs(&self) -> Vec<SimRun> {
        fs::read_to_string(self.path)
            .unwrap_or_default()
            .lines()
            .filter_map(SimRun::parse)
            .collect()
    }

    /// Runs that qualify a package for a device write: the same archive must have passed
    /// (1) a power-cut sweep through USB/IP against the reference unit with no brick,
    /// (2) a complete update against an external simulator running the unit's firmware, and
    /// (3) a power-cut sweep against that firmware simulator with no brick.
    /// Runs count only if the known-sites file given now judged them. Returns what is missing
    /// (empty = qualified).
    // ENGMODEL-LINKS: EVT-SDK-UPD-SIM-EVIDENCE, TR-SDK-UPD-GATE-SIM-EVIDENCE
    // TRLC-LINKS: REQ-SDK-052
    pub fn missing_runs(&self, sha256: &str, sweep: &SweepRule) -> Vec<String> {
        self.missing_runs_with(sha256, Some(sweep))
    }

    /// [`Self::missing_runs`]; without `sweep` the firmware-simulator sweep is not asked for.
    // TRLC-LINKS: REQ-SDK-052
    fn missing_runs_with(&self, sha256: &str, sweep: Option<&SweepRule>) -> Vec<String> {
        let path = self.path;
        let all: Vec<SimRun> = self
            .runs()
            .into_iter()
            .filter(|r| r.ok && !r.sim_fast)
            .collect();
        // evidence of another client says nothing about what this one sends
        let (all, others): (Vec<SimRun>, Vec<SimRun>) = all
            .into_iter()
            .partition(|r| crate::identity::same_wire(r.client.as_deref()));
        let runs: Vec<&SimRun> = all.iter().filter(|r| r.key == sha256).collect();
        let mut miss = Vec::from_iter(self.known.sha256().err());
        if !runs.iter().any(|r| reference_sweep(r)) {
            miss.push(format!(
                "no power-cut sweep over USB/IP for archive {sha256} in {} (`hxupdate update --simulator \
                 --sweep PACKAGE`)",
                path.display()
            ));
        }
        if !runs
            .iter()
            .any(|r| exact_evidence(r, self.known) && r.target == RUN_USBIP_EXTERNAL)
        {
            miss.push(format!(
                "no complete update of archive {sha256} against the firmware simulator in {} \
                 (`--exact`, then `hxupdate update --usbip ADDR --sim-log LOG PACKAGE` and \
                 `hxupdate attest-timing`, 0 late calls)",
                path.display()
            ));
        }
        miss.extend(sweep.and_then(|w| missing_sweep((&runs, &all), (sha256, w), self)));
        if !miss.is_empty() {
            miss.extend(other_client(&others, path));
        }
        miss
    }

    /// The owner's recorded decision for exactly this archive and this client's wire digest: the
    /// line names how many cuts were judged (`cuts=`, none a brick) and the unfinished plan
    /// (`plan=partial-logcut:DONE/ALL`). It counts only for a subset of a known vendor package with
    /// every record byte-identical, and only in place of the finished firmware-simulator sweep; the
    /// other runs are still needed.
    // TRLC-LINKS: REQ-SDK-051, REQ-SDK-052
    fn owner_acceptance(&self, sha256: &str) -> Option<SimRun> {
        self.runs().into_iter().rfind(|r| {
            let of_archive = r.key == sha256 && r.target == OWNER_ACCEPTS_PARTIAL;
            let plan = r.plan.as_deref().unwrap_or_default();
            let judged = full_pass(r) && no_brick(r) && plan.starts_with("partial-logcut:");
            of_archive && judged && crate::identity::same_wire(r.client.as_deref())
        })
    }

    /// What is missing for records 0/1 to be installable: the declaration, the service evidence
    /// for that host image, and the owner's decision.
    // TRLC-LINKS: REQ-SDK-052
    pub fn missing_host(&self, pkg: &Package, owner: bool) -> Vec<String> {
        let Some(r0) = pkg.archive.record(0).or(pkg.archive.record(1)) else {
            return Vec::new();
        };
        let mut miss = if hxpkg::images::declares_update_service(&r0.image) {
            self.missing_service(&host_sha256(&r0.image))
        } else {
            match self.missing_vendor_field(&r0.image) {
                Ok(m) => m,
                Err(m) => return vec![m],
            }
        };
        if !owner {
            miss.push(owner_needed());
        }
        miss
    }

    /// The way back to the unit's own firmware: a known vendor host image, whose update
    /// service counts only with a recorded update on a unit (field evidence, not simulator runs).
    /// `Err`: not a known vendor host image, not installable at all.
    // TRLC-LINKS: REQ-SDK-052
    fn missing_vendor_field(&self, image: &[u8]) -> Result<Vec<String>, String> {
        let key = host_sha256(image);
        let Some(name) = self.known.vendor_host(&key) else {
            return Err(
                "the host image does not declare a spec 08 §7 update service and is not a \
                 vendor host image of the known-sites file: not installable"
                    .into(),
            );
        };
        let field = self
            .runs()
            .iter()
            .any(|r| r.key == key && r.target == RUN_VENDOR_FIELD && r.ok);
        if field {
            return Ok(Vec::new());
        }
        Ok(vec![format!(
            "known vendor host image {name} ({key}): no field evidence of its update service \
             recorded (`hxupdate attest-field-update PKG --source WHERE`)"
        )])
    }

    /// Simulator evidence that host image `key` runs a working update service.
    // TRLC-LINKS: REQ-SDK-052
    fn missing_service(&self, key: &str) -> Vec<String> {
        let runs: Vec<SimRun> = self
            .runs()
            .into_iter()
            .filter(|r| service_evidence(r, key, self.known))
            .collect();
        let mut miss = Vec::new();
        if !runs.iter().any(|r| r.target == RUN_SERVICE_FULL) {
            miss.push(format!(
                "no evidence that host image {key} accepts a full vendor package in update mode \
                 (simulator, --exact; `hxupdate update --usbip … --service-under-test PKG`)"
            ));
        }
        if !runs.iter().any(service_sweep) {
            miss.push(format!(
                "no power-cut sweep evidence for host image {key}'s update service (`hxupdate \
                 attest-sweep … --service-under-test PKG`)"
            ));
        }
        miss
    }

    /// Record field evidence for a known vendor host image (`source`: where it is documented, one
    /// token, e.g. a notes file and capture name). Refused for any other image.
    // TRLC-LINKS: REQ-SDK-052
    pub fn record_field_update(&self, host_image: &[u8], source: &str) -> Result<SimRun, String> {
        let key = host_sha256(host_image);
        let name = self
            .known
            .vendor_host(&key)
            .ok_or("not a vendor host image of the known-sites file: no field evidence possible")?;
        if source.is_empty() || source.contains(char::is_whitespace) {
            return Err("--source: one token naming where the update is documented".into());
        }
        let run = SimRun {
            key,
            target: RUN_VENDOR_FIELD.into(),
            cuts: 0,
            bricks: 0,
            ok: true,
            timing: "n/a".into(),
            late_calls: None,
            sim_fast: false,
            plan: Some(format!("field:{name}:{source}")),
            sim: None,
            reduced_inspect: false,
            snap: None,
            anomalies: None,
            nodsp: None,
            allowed: None,
            keys_ignored: 0,
            client: Some(crate::identity::token()),
            records: None,
            host: None,
            options: None,
            programs: None,
        };
        record_run(self.path, &run).map_err(|e| e.to_string())?;
        Ok(run)
    }
}

/// A run of host image `key` that counts as service evidence: passed, the full client
/// sequence, exact with no late call on a verified simulator, full inspection, no anomaly.
// TRLC-LINKS: REQ-SDK-052
fn service_evidence(r: &SimRun, key: &str, known: &Known) -> bool {
    let same_client = crate::identity::same_wire(r.client.as_deref());
    let counts = same_client && exact_evidence(r, known);
    r.key == key && full_pass(r) && counts
}

/// A power-cut sweep of the service's full plan without a brick.
// TRLC-LINKS: REQ-SDK-052
fn service_sweep(r: &SimRun) -> bool {
    let full_plan = r.plan.as_deref().is_some_and(|p| p.starts_with("full:")) || logcut_plan(r);
    r.target == RUN_SERVICE_SWEEP && no_brick(r) && full_plan
}

/// Field evidence: a real update on a unit showed the host image's update service working.
pub const RUN_VENDOR_FIELD: &str = "vendor-field";

/// Panel version to lint against: given, or that of the baseline's record 3 (after a normal
/// start the panel runs the version stored on the unit, spec 06 §2).
// TRLC-LINKS: REQ-SDK-053
pub fn panel_version(given: Option<u32>, baseline: Option<&Package>) -> Option<u32> {
    given.or_else(|| {
        baseline
            .and_then(|b| b.archive.record(3))
            .and_then(|r| hxpkg::images::panel_header(&r.image))
            .map(|h| h.version)
    })
}

/// What a package without all 16 records lacks to be written to a unit; `None`: not a subset.
/// These conditions come on top of every other check of the gate. The partitions the package
/// leaves alone are checked on the unit against the baseline ([`crate::client::kept_partitions`],
/// `client::update_prepared`).
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-507
fn missing_subset(r: &Request) -> Option<Vec<String>> {
    let recs = &r.pkg.archive.records;
    if (0..16).all(|i| r.pkg.archive.record(i).is_some()) {
        return None;
    }
    let mut miss = Vec::new();
    miss.extend(crate::client::kept_partitions(r.pkg, r.baseline).err());
    let base = r.baseline.filter(|b| {
        crate::client::is_complete(b) && r.evidence.known.vendor_package(&b.sha256_hex()).is_some()
    });
    if base.is_none() {
        miss.push(
            "subset package: --baseline is not a complete vendor package of the \
             known-sites file"
                .into(),
        );
    }
    let differ: Vec<u32> = recs
        .iter()
        .filter(|x| r.baseline.and_then(|b| b.archive.record(x.index)) != Some(*x))
        .map(|x| x.index)
        .collect();
    if !differ.is_empty() {
        miss.push(format!(
            "subset package: records {differ:?} are not byte-identical to the baseline's"
        ));
    }
    if !recs.is_sorted_by(|a, b| a.index < b.index) {
        miss.push("subset package: the record indices do not ascend".into());
    }
    let sha = r.pkg.sha256_hex();
    if !r
        .evidence
        .runs()
        .iter()
        .any(|x| logcut_sweep_of(x, &sha, r.evidence.known))
        && r.evidence.owner_acceptance(&sha).is_none()
    {
        miss.push(format!(
            "subset package: no accepted log-cut sweep of exactly this archive {sha} in {} \
             (`hxupdate attest-sweep PACKAGE --plan logcut`, without --vendor-host); a \
             representative sweep does not count here",
            r.evidence.path.display()
        ));
    }
    Some(miss)
}

/// A firmware sweep of archive `sha256` on its log-cut plan that counts, without a brick.
// TRLC-LINKS: REQ-SDK-052
fn logcut_sweep_of(r: &SimRun, sha256: &str, known: &Known) -> bool {
    let same_client = crate::identity::same_wire(r.client.as_deref());
    let passed = full_pass(r) && no_brick(r);
    let counts = same_client && exact_evidence(r, known);
    let of_archive = r.key == sha256 && r.target == RUN_FIRMWARE_SWEEP;
    [of_archive, passed, counts, logcut_plan(r)] == [true; 4]
}

/// The run passed with the client's whole sequence.
// TRLC-LINKS: REQ-SDK-052
fn full_pass(r: &SimRun) -> bool {
    r.ok && !r.sim_fast
}

/// The run made cuts, and none left a brick.
// TRLC-LINKS: REQ-SDK-052
fn no_brick(r: &SimRun) -> bool {
    r.cuts > 0 && r.bricks == 0
}

/// The archive is a package that the known-sites file names as the maker's, by its SHA-256.
// TRLC-LINKS: REQ-SDK-517
fn is_the_makers(pkg: &Package, known: &Known) -> bool {
    known.vendor_package(&pkg.sha256_hex()).is_some()
}

/// A unit that takes `pkg` is back on the maker's firmware: the package is whole, valid and the
/// maker's own. Only such a write is evidence for the update service of a host image of this project,
/// because that service is the only way back from it. `Err`: why it is none.
// TRLC-LINKS: REQ-SDK-527
pub fn leads_home(pkg: &Package, known: &Known) -> Result<(), String> {
    if !crate::client::is_complete(pkg) || !pkg.verify().is_empty() {
        return Err("the package written is not a valid one with all 16 records".into());
    }
    if !is_the_makers(pkg, known)
        || !records_with(pkg, |x| hxpkg::images::has_own_mark(&x.image)).is_empty()
    {
        return Err(format!(
            "the package written ({}) is not a package of the unit's maker in the known-sites file, so \
             the run shows no way back to the maker's firmware",
            pkg.sha256_hex()
        ));
    }
    Ok(())
}

/// The records of `pkg` for which `f` holds.
// TRLC-LINKS: REQ-SDK-517
fn records_with(pkg: &Package, f: impl Fn(&hxpkg::Record) -> bool) -> Vec<u32> {
    let recs = pkg.archive.records.iter();
    recs.filter(|x| f(x)).map(|x| x.index).collect()
}

/// Why `r.pkg` is refused as a package that is not the maker's own, unchanged; `None`: it is.
/// A record with our mark refuses it whatever the known-sites file says. Else its archive has to be
/// known, or every record of it is byte for byte a record of a known baseline. All records count,
/// not only the DSP programs (record 2): the host and the panel firmware drive pins as well.
/// No option passes over this.
// TRLC-LINKS: REQ-SDK-517
fn not_the_makers(r: &Request) -> Option<String> {
    let known = r.evidence.known;
    let marked = records_with(r.pkg, |x| hxpkg::images::has_own_mark(&x.image));
    let why = if !marked.is_empty() {
        format!("records {marked:?} carry the mark of this project's own programs")
    } else if is_the_makers(r.pkg, known) {
        return None;
    } else if let Some(b) = r.baseline.filter(|b| is_the_makers(b, known)) {
        let differ = records_with(r.pkg, |x| b.archive.record(x.index) != Some(x));
        if differ.is_empty() && !r.pkg.archive.records.is_empty() {
            return None;
        }
        format!("records {differ:?} differ from the maker's package given as --baseline")
    } else {
        format!(
            "the known-sites file does not name archive {} or a --baseline as a package of the \
             unit's maker; a damaged download is refused here too",
            r.pkg.sha256_hex()
        )
    };
    Some(format!("{why}. {}", crate::recovery::ONLY_THE_MAKERS))
}

/// Every check that does not need the user. Returns the reasons for refusal (empty = pass).
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-052, REQ-SDK-517, REQ-SDK-522
pub fn check(r: &Request) -> Vec<String> {
    let r = &told_by_the_unit(r);
    let mut no = Vec::from_iter(not_the_makers(r));
    no.extend(qualifies(r));
    no.extend(missing_way_back(r));
    no.extend(host_rules(r));
    no
}

/// More refusals about records 0/1. They come on top of the others and never replace one: a
/// package for the rescue image is refused by [`not_the_makers`] all the same.
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-052, REQ-SDK-507
fn host_rules(r: &Request) -> Vec<String> {
    let mut no = Vec::from_iter(nothing_sent(r));
    no.extend(foreign_record1(r));
    no.extend(missing_install(r));
    if r.unit.own_service() {
        no.extend(missing_for_own_unit(r));
    }
    no
}

/// The package that a recovery installs after an update with `pkg` went wrong: `pkg` itself, or
/// the complete baseline when `pkg` lacks records ([`crate::recovery::command`]).
// TRLC-LINKS: REQ-SDK-522
pub fn recovery_is_baseline(pkg: &Package) -> bool {
    (0..16).any(|i| pkg.archive.record(i).is_none())
}

/// Why the gate would refuse the recovery of the write `r`. A whole package is its own way back,
/// and [`check`] has judged it; a package without all records needs its baseline for that.
// TRLC-LINKS: REQ-SDK-522
fn missing_way_back(r: &Request) -> Vec<String> {
    let Some(base) = r.baseline.filter(|_| recovery_is_baseline(r.pkg)) else {
        return Vec::new();
    };
    let back = Request {
        pkg: base,
        owner_host_install: false,
        force_record3: false,
        ..*r
    };
    let why = Vec::from_iter(not_the_makers(&back));
    why.into_iter()
        .chain(qualifies(&back))
        .map(|m| format!("the way back, the whole baseline, would be refused: {m}"))
        .collect()
}

/// A unit with the rescue image needs no `--baseline`: its USB identity says that record 0 is ours,
/// and the client judges the versions that the unit reports before the first write
/// ([`crate::client::Prepared::baseline_from_unit`]). For the checks here the package, which has to
/// be the maker's whole one, then stands for what the unit holds besides.
// TRLC-LINKS: REQ-SDK-525
fn told_by_the_unit<'a>(r: &Request<'a>) -> Request<'a> {
    let told = r.unit == Identity::Rescue;
    Request {
        baseline: r.baseline.or(told.then_some(r.pkg)),
        ..*r
    }
}

/// The baseline does not go with the firmware that the unit shows. This project's whole firmware in
/// its update mode: the baseline has to be the package that holds it. The rescue image sits in
/// record 0 beside the maker's other records: a package of the maker says enough.
// TRLC-LINKS: REQ-SDK-525
fn other_host_than_shown(r: &Request) -> Option<String> {
    let host = r.baseline.and_then(|b| b.archive.record(0));
    let own = host.is_some_and(|h| hxpkg::images::declares_update_service(&h.image));
    let makers = r
        .baseline
        .is_some_and(|b| is_the_makers(b, r.evidence.known));
    match r.unit {
        Identity::OwnUpdate if !own => Some(
            "the unit is in the update mode of this project's own firmware: --baseline has to be the \
             package of this project that it runs"
                .into(),
        ),
        Identity::Rescue if !own && !makers => Some(
            "the unit runs the rescue image: leave --baseline out, or give the maker's package that \
             the unit had before"
                .into(),
        ),
        _ => None,
    }
}

/// The checks of [`check`] that a package of any origin has to pass.
// ENGMODEL-LINKS: STATE-SDK-UPD-GATE-DRY-RUN, TR-SDK-UPD-GATE-PASS, TR-SDK-UPD-GATE-FAIL, EVT-SDK-UPD-GATE-CHECK, EVT-SDK-UPD-RISK-FLAG, EVT-SDK-UPD-LOG-FILE, EVT-SDK-UPD-PANEL-MATCH, EVT-SDK-UPD-RECORD3-ALLOWED, TR-SDK-UPD-GATE-RISK-FLAG, TR-SDK-UPD-GATE-LOG-FILE, TR-SDK-UPD-GATE-PANEL-MATCH, TR-SDK-UPD-GATE-RECORD3
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-052, REQ-SDK-053, REQ-SDK-054, REQ-SDK-055, REQ-SDK-514
fn qualifies(r: &Request) -> Vec<String> {
    let mut no = Vec::new();
    if !r.risk_flag {
        no.push("--i-understand-the-risks not given".into());
    }
    if !r.log_file {
        no.push("no log file (--log)".into());
    }
    no.extend(r.unit.refusal());
    no.extend(other_host_than_shown(r));
    let host_miss = if host_records(r) == HostRecords::Keep {
        Vec::new()
    } else {
        r.evidence.missing_host(r.pkg, r.owner_host_install)
    };
    no.extend(host_miss.iter().cloned());
    let subset_miss = missing_subset(r);
    no.extend(subset_miss.iter().flatten().cloned());
    // every condition on a subset holds: vendor content only, over the same vendor content
    let subset_ok = subset_miss.as_ref().is_some_and(Vec::is_empty);
    let ctx = Context {
        unit_panel_version: panel_version(r.unit_panel_version, r.baseline),
        baseline: r.baseline,
        force_record3: r.force_record3,
        for_device: true,
        host_install_ok: host_miss.is_empty(),
        subset_ok,
    };
    let rep = lint::lint(r.pkg, &ctx);
    no.extend(
        rep.findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .map(|f| format!("lint: {f}")),
    );
    let sha = r.pkg.sha256_hex();
    // this project's service does the write, whatever the baseline holds in record 0
    let rule = if r.unit.own_service() {
        // the baseline may name another build of the rescue image than the unit runs: that must not
        // block its only way back
        let host = r.baseline.and_then(|b| b.archive.record(0));
        let ours = host.filter(|_| r.unit != Identity::Rescue);
        SweepRule::WayBack(ours.map(|h| host_sha256(&h.image)))
    } else {
        sweep_rule(r.pkg, r.baseline)
    };
    let vendor_service = matches!(rule, SweepRule::Vendor(_));
    let accepted = vendor_service && subset_ok && r.evidence.owner_acceptance(&sha).is_some();
    no.extend(
        r.evidence
            .missing_runs_with(&sha, (!accepted).then_some(&rule)),
    );
    no
}

/// The records a device update sends, as far as the gate can tell: with [`HostRecords::Repair`] a
/// host copy that the unit reports damaged comes on top.
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-507
fn sent_records(r: &Request) -> Vec<u32> {
    let host = host_records(r) == HostRecords::Write;
    records_with(r.pkg, |x| host || x.index > 1)
}

/// Nothing would be written: never a success, so refused before the session.
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-507
fn nothing_sent(r: &Request) -> Option<String> {
    let nothing = sent_records(r).is_empty() && host_records(r) != HostRecords::Repair;
    nothing.then(|| {
        "nothing would be written: every record of the package is a host record (0/1) that equals \
         the baseline's"
            .into()
    })
}

/// Record 1 of a unit keeps a vendor host image: the copy the unit falls back to.
// TRLC-LINKS: REQ-SDK-052
fn foreign_record1(r: &Request) -> Option<String> {
    let r1 = r.pkg.archive.record(1)?;
    let known = r.evidence.known.vendor_host(&host_sha256(&r1.image));
    known.is_none().then(|| {
        "record 1 is not a vendor host image of the known-sites file: record 1 of a unit keeps the \
         vendor's, the way back"
            .into()
    })
}

/// What the install of an image of ours in record 0 alone lacks, besides the evidence for the image
/// and the archive ([`qualifies`]): runs that show record 0 written, and a power-cut sweep of that
/// write by the firmware that will do it, the baseline's.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-507, REQ-SDK-552
fn missing_install(r: &Request) -> Vec<String> {
    let ours = |x: &hxpkg::Record| hxpkg::images::declares_update_service(&x.image);
    let [r0] = r.pkg.archive.records.as_slice() else {
        return Vec::new();
    };
    if r0.index != 0 || !ours(r0) {
        return Vec::new();
    }
    let (sha, known) = (r.pkg.sha256_hex(), r.evidence.known);
    let runs = r.evidence.runs();
    let writer = r.baseline.and_then(|b| b.archive.record(0));
    let writer = writer.map(|h| host_sha256(&h.image));
    let counts = |x: &SimRun| {
        let same_client = crate::identity::same_wire(x.client.as_deref());
        let install = x.key == sha && x.records.as_deref() == Some(&[0]);
        install && full_pass(x) && same_client && exact_evidence(x, known)
    };
    let swept = |x: &SimRun, target: &str| {
        let by_writer = writer.is_some() && x.host == writer;
        x.target == target && by_writer && logcut_plan(x) && no_brick(x)
    };
    let mut miss = Vec::new();
    let sweeps = [
        (RUN_INSTALL_SWEEP, "", ""),
        (RUN_INSTALL_UNDO_SWEEP, ", each cut undone,", " --undone"),
    ];
    for (target, how, option) in sweeps {
        if runs.iter().any(|x| counts(x) && swept(x, target)) {
            continue;
        }
        miss.push(format!(
            "no power-cut sweep of record 0 of archive {sha} written by the baseline's own firmware{how} \
             in {} (`hxupdate attest-sweep PACKAGE --install-by VENDOR{option} --plan logcut`, --exact, 0 \
             late)",
            r.evidence.path.display()
        ));
    }
    let complete = |x: &SimRun| counts(x) && x.target == RUN_USBIP_EXTERNAL;
    if !runs.iter().any(complete) {
        miss.push(format!(
            "no complete run of archive {sha} that names record 0 as written (`records=0`; `hxupdate \
             update --usbip ADDR --send-host-records PACKAGE`)"
        ));
    }
    miss
}

/// What a unit in our update mode needs besides: it takes the maker's whole package only, and the
/// runs show that package written in the order for such a unit ([`crate::client::Options`]).
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-052, REQ-SDK-525
fn missing_for_own_unit(r: &Request) -> Vec<String> {
    let mut no = Vec::new();
    if !crate::client::is_complete(r.pkg) || !is_the_makers(r.pkg, r.evidence.known) {
        no.push(
            "the unit runs this project's own host firmware: it takes only the maker's whole \
             package, the way back"
                .into(),
        );
    }
    let sha = r.pkg.sha256_hex();
    let runs = r.evidence.runs();
    let ordered = |x: &&SimRun| {
        let same_client = crate::identity::same_wire(x.client.as_deref());
        x.key == sha
            && full_pass(x)
            && same_client
            && x.records.as_deref() == Some(&WAY_BACK_ORDER[..])
    };
    let mut ordered = runs.iter().filter(ordered);
    if !ordered
        .clone()
        .any(|x| x.target == RUN_RESCUE_REFERENCE && no_brick(x))
    {
        no.push(format!(
            "no power-cut sweep of archive {sha} under the rescue image's rules in {} (`hxupdate \
             update --simulator --rescue-unit --sweep PACKAGE`)",
            r.evidence.path.display()
        ));
    }
    if !ordered.any(|x| x.target == RUN_USBIP_EXTERNAL && exact_evidence(x, r.evidence.known)) {
        no.push(format!(
            "no complete update of archive {sha} in the order for such a unit against the firmware \
             simulator in {} (`hxupdate update --usbip ADDR --rescue-unit PACKAGE`)",
            r.evidence.path.display()
        ));
    }
    no
}

/// What the write will and will not do, shown before the confirmation.
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-507
fn write_plan(r: &Request) -> Vec<String> {
    let sent = sent_records(r);
    let kept: Vec<u32> = (0..16).filter(|i| !sent.contains(i)).collect();
    let mut v = vec![format!("This will write records {sent:?}.")];
    if !kept.is_empty() {
        v.push(format!("It will NOT write partitions {kept:?}."));
    }
    if host_records(r) == HostRecords::Repair {
        v.push("One damaged host copy (0 or 1) is written too, if the unit reports one.".into());
    }
    if !records_with(r.pkg, |x| kept.contains(&x.index)).is_empty() {
        v.push(
            "Records 0/1 of the package equal the baseline's and are left out. The unit does not \
             report their contents: if it holds an image of this project in record 0, that image \
             STAYS. To remove the rescue image, run this command with --wait-for-rescue 120 and \
             switch the unit off and on when asked."
                .into(),
        );
    }
    if r.unit.own_service() {
        v.push(OWN_UNIT_NOTE.into());
    }
    v
}

/// Shown before a write to a unit in our update mode.
const OWN_UNIT_NOTE: &str = "\
The unit runs this project's own host firmware, so record 0 is written whatever it holds. Records 0/1
are written last, in the order the unit allows: record 0, then record 1; or an invalid record 1
first.";

/// Shown before the confirmation when the write rests on the owner's decision.
// TRLC-LINKS: REQ-SDK-051
fn acceptance_note(r: &Request) -> Option<String> {
    let sha = r.pkg.sha256_hex();
    let swept = |x: &SimRun| logcut_sweep_of(x, &sha, r.evidence.known);
    if r.evidence.runs().iter().any(swept) {
        return None;
    }
    r.evidence.owner_acceptance(&sha).map(|a| {
        format!(
            "NOTE: the power-cut sweep of this package against the firmware simulator is NOT \
             finished ({} cuts judged, {}). This write rests on the owner's recorded decision.",
            a.cuts,
            a.plan.as_deref().unwrap_or("-")
        )
    })
}

/// The phrase the user must type.
// TRLC-LINKS: REQ-SDK-051
pub fn phrase(pkg: &Package) -> String {
    format!("WRITE {}", &pkg.sha256_hex()[..8])
}

/// Show the full warning and ask on the terminal; true only if the warning could be shown and
/// the exact phrase is typed.
// ENGMODEL-LINKS: EVT-SDK-UPD-CONFIRMED, EVT-SDK-UPD-NOT-CONFIRMED, STATE-SDK-UPD-GATE-CHECKED
// TRLC-LINKS: REQ-SDK-051
pub fn confirm(pkg: &Package, mut input: impl BufRead, mut out: impl Write) -> bool {
    let p = phrase(pkg);
    let shown = write!(
        out,
        "{}\n\n{}\nType `{p}` to write this package to the unit: ",
        crate::recovery::WARNING,
        crate::recovery::BEFORE_WRITE
    )
    .and_then(|()| out.flush());
    if shown.is_err() {
        return false;
    }
    let mut line = String::new();
    input.read_line(&mut line).is_ok() && line.trim_end_matches(['\r', '\n']) == p
}

/// Run the checks and the confirmation; hand out a write authorization only if all pass.
// ENGMODEL-LINKS: SM-SDK-UPD-WRITE-GATE, TR-SDK-UPD-GATE-CONFIRM, TR-SDK-UPD-GATE-NO-CONFIRM, STATE-SDK-UPD-GATE-AUTHORIZED, STATE-SDK-UPD-GATE-REFUSED
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-052, REQ-SDK-053, REQ-SDK-054, REQ-SDK-055
pub fn authorize(
    r: &Request,
    input: impl BufRead,
    mut out: impl Write,
) -> Result<Authorization, Vec<String>> {
    let r = &told_by_the_unit(r);
    let no = check(r);
    if !no.is_empty() {
        return Err(no);
    }
    for l in write_plan(r).into_iter().chain(acceptance_note(r)) {
        writeln!(out, "{l}").map_err(|e| vec![format!("the terminal cannot be written: {e}")])?;
    }
    if !confirm(r.pkg, input, out) {
        return Err(vec!["confirmation not given".into()]);
    }
    Ok(Authorization {
        write: true,
        host: host_records(r),
        unit: Some(r.unit),
        archive_sha256: Some(r.pkg.sha256_hex()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::known;
    use crate::testpkg::synth_package;

    fn tmp(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("hxupdate-gate-{}-{name}", std::process::id()));
        let _ = fs::remove_file(&p);
        p
    }

    /// The example known-sites file.
    fn known() -> &'static Known {
        static KNOWN: std::sync::OnceLock<Known> = std::sync::OnceLock::new();
        KNOWN.get_or_init(|| Known::parse(known::EXAMPLE).unwrap())
    }

    /// The example with `sha` as its vendor host image (`kind` 1) or vendor package (`kind` 2).
    fn known_image(kind: u8, sha: &str) -> Known {
        Known::parse(&known::EXAMPLE.replace(&kind.to_string().repeat(64), sha)).unwrap()
    }

    /// Runs file `path`, judged with the example known-sites file.
    fn ev(path: &Path) -> Evidence<'_> {
        Evidence {
            path,
            known: known(),
        }
    }

    fn req<'a>(pkg: &'a Package, base: &'a Package, runs: &'a Path) -> Request<'a> {
        Request {
            pkg,
            baseline: Some(base),
            unit_panel_version: None,
            force_record3: false,
            risk_flag: true,
            log_file: true,
            evidence: ev(runs),
            unit: Identity::Maker,
            owner_host_install: false,
        }
    }

    /// [`req`], judged with another known-sites file.
    fn req_with<'a>(
        pkg: &'a Package,
        base: &'a Package,
        (path, known): (&'a Path, &'a Known),
    ) -> Request<'a> {
        Request {
            evidence: Evidence { path, known },
            ..req(pkg, base, path)
        }
    }

    /// Attest timing of archive `sha256` from `sim_log` (no snapshot).
    fn timing<'a>(sha256: &'a str, sim_log: &'a str) -> TimingAttestation<'a> {
        TimingAttestation {
            sha256,
            sim_log,
            origin: None,
        }
    }

    /// Record a firmware sweep of `key` on its full plan, any simulator commit accepted.
    fn full_sweep(
        runs: &Path,
        key: &str,
        (plan, cuts): (&[String], &[SweepCut]),
    ) -> Result<SimRun, String> {
        record_firmware_sweep(
            &ev(runs),
            &SweepAttestation {
                key,
                target: RUN_FIRMWARE_SWEEP,
                kind: PLAN_FULL,
                plan,
                cuts,
                no_dsp_evidence: None,
                allowed: None,
                records: None,
                host: None,
                crc32: None,
                programs: None,
            },
            &any_sim,
        )
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn refuses_without_simulator_runs() {
        let p = synth_package(0x0381_0000, 7);
        let b = p.clone();
        let runs = tmp("none");
        let no = qualifies(&req(&p, &b, &runs));
        assert_eq!(no.len(), 3, "{no:?}");
        for (run, want, why) in qualify_steps(&p, &b) {
            record_run(&runs, &run).unwrap();
            assert_eq!(qualifies(&req(&p, &b, &runs)).len(), want, "{why}");
        }
        let _ = fs::remove_file(&runs);
    }

    /// Runs recorded one after the other for writing `p` over `b`, each with the number of
    /// reasons the gate still gives afterwards.
    // TRLC-LINKS: REQ-SDK-052
    fn qualify_steps(p: &Package, b: &Package) -> Vec<(SimRun, usize, &'static str)> {
        let model = SimRun {
            cuts: 10,
            timing: "n/a".into(),
            late_calls: None,
            ..run_of(&p.sha256_hex(), RUN_MODEL)
        };
        let reference = SimRun {
            target: RUN_USBIP_REFERENCE.into(),
            ..model.clone()
        };
        let other = SimRun {
            timing: "n/a".into(),
            late_calls: None,
            ..run_of(&b.sha256_hex(), RUN_USBIP_EXTERNAL)
        };
        // the same archive, but not in exact timing / not attested: does not count
        let fw = SimRun {
            key: p.sha256_hex(),
            timing: "default".into(),
            late_calls: Some(0),
            ..other.clone()
        };
        let exact = |late_calls| SimRun {
            timing: TIMING_EXACT.into(),
            late_calls,
            ..fw.clone()
        };
        vec![
            (model, 3, "a model run does not qualify"),
            (
                SimRun {
                    bricks: 1,
                    ..reference.clone()
                },
                3,
                "a sweep with a brick does not qualify",
            ),
            (reference, 2, "the reference sweep"),
            (other, 2, "a run of another archive does not count"),
            (fw.clone(), 2, "default timing does not count"),
            (exact(None), 2, "late calls not attested"),
            (exact(Some(3)), 2, "late calls present"),
            (exact(Some(0)), 1, "still needs a firmware sweep"),
            // the unit's (vendor) host does the write: a representative sweep of its update mode
            (vendor_sweep(b), 0, "qualified"),
        ]
    }

    /// The boot-ROM and identity-device reports of a qualifying simulator log.
    const SIM_REPORTS: &str = "rom: host boot ROM (not modelled) reads=1 writes=0 first_read=0.020000:M4:0x10400000 first_write=- last_read=0.020000:M4:0x10400000\nrom_read: master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 count=1 first=0.020000 last=0.020000\nrom_sites=1 end\nident: reads=0 unsupported=0 first_unsupported=-\nident_sites=0 end\n";

    /// The head of a simulator log on commit `c`: its commit line and the reports.
    fn sim_head(c: &str) -> String {
        format!("simulator commit: {c}\n{SIM_REPORTS}")
    }

    /// A passed run of archive `key` on `target`: exact, no late call, a verified simulator.
    fn run_of(key: &str, target: &str) -> SimRun {
        SimRun {
            key: key.into(),
            target: target.into(),
            cuts: 0,
            bricks: 0,
            ok: true,
            timing: TIMING_EXACT.into(),
            late_calls: Some(0),
            sim_fast: false,
            plan: None,
            sim: test_sim(),
            reduced_inspect: false,
            snap: None,
            anomalies: Some(0),
            nodsp: None,
            allowed: None,
            keys_ignored: 0,
            records: None,
            host: None,
            options: None,
            programs: None,
            client: Some(crate::identity::token()),
        }
    }

    /// A firmware run of archive `k` waiting for its timing attestation.
    fn pending_run() -> SimRun {
        SimRun {
            late_calls: None,
            sim: None,
            ..run_of("k", RUN_USBIP_EXTERNAL)
        }
    }

    /// A recovered cut of a sweep with its simulator logs.
    fn sweep_cut(desc: &str, logs: Vec<String>) -> SweepCut {
        SweepCut {
            desc: desc.into(),
            recovered: true,
            logs,
            sim_fast: false,
            reduced_inspect: false,
            origin: None,
            anomalies: Some(0),
            untouched: Some(0),
            no_dsp: false,
            keys_ignored: false,
            client: Some(crate::identity::token()),
        }
    }

    /// `p` with host image `img` in records 0/1 (version 3.80).
    fn with_host_image(p: &Package, img: &[u8]) -> Package {
        let mut q = p.clone();
        for i in 0..2 {
            let k = q.archive.records[i].kind;
            q.archive.records[i] = hxpkg::Record::new(
                hxpkg::RecordHead {
                    index: i as u32,
                    version: 0x0380_0000,
                    kind: k,
                },
                img.to_vec(),
            )
            .unwrap();
        }
        q.commit();
        q
    }

    // TRLC-LINKS: REQ-SDK-527
    #[test]
    fn only_a_whole_package_of_the_maker_leads_home() {
        let p = synth_package(0x0380_0000, 7);
        let naming = |p: &Package| {
            let text = format!("package sha256={} name=1.0\n", p.sha256_hex());
            Known::parse(&format!(
                "{}{text}",
                include_str!("../tests/data/known-sites.txt")
            ))
            .unwrap()
        };
        assert_eq!(leads_home(&p, &naming(&p)), Ok(()));
        let why = |p: &Package, known: &Known| leads_home(p, known).unwrap_err();
        // named by nobody; without its last record; with a host image of ours, whatever the file says
        assert!(why(&p, &Known::default()).contains("no way back"));
        let short = part(&p, ..15);
        assert!(why(&short, &naming(&short)).contains("all 16 records"));
        let (ours, _) = with_our_service(&p);
        assert!(why(&ours, &naming(&ours)).contains("no way back"));
        // a record that its checksum does not fit
        let mut bad = p.clone();
        bad.archive.records[5].image[0] ^= 1;
        assert!(why(&bad, &naming(&bad)).contains("not a valid one"));
    }

    /// `b` with a host image that declares our update service (same version), and that image.
    fn with_our_service(b: &Package) -> (Package, Vec<u8>) {
        let mut img = b.archive.records[0].image.clone();
        let tag = hxpkg::images::HOST_SERVICE_TAG;
        img[0x100..][..tag.len()].copy_from_slice(tag);
        hxpkg::images::fix_host(&mut img);
        (with_host_image(b, &img), img)
    }

    /// A qualifying run on the full plan of `p` with records 0/1, keyed `key`.
    fn host_plan_run(p: &Package, target: &str, key: &str) -> SimRun {
        let plan = cut_plan(p, true);
        SimRun {
            plan: Some(format!("{PLAN_FULL}:{}", plan_digest(&plan))),
            ..run_of(key, target)
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn host_install_needs_declaration_evidence_and_owner() {
        // our host image: declared update service, same version as the unit
        let (b, _, known) = rescue_fixture();
        let runs = tmp("host");
        let (p, img) = with_our_service(&b);
        let named = |r: SimRun| SimRun {
            sim: sim_with(&known),
            ..r
        };
        assert!(host_changes(&p, Some(&b)) && !host_changes(&b, Some(&b)));
        // the package's own runs, all qualifying
        let n = cut_plan(&p, true).len();
        for (t, c) in [
            (RUN_USBIP_REFERENCE, 5),
            (RUN_USBIP_EXTERNAL, 0),
            (RUN_FIRMWARE_SWEEP, n),
        ] {
            let run = SimRun {
                cuts: c,
                ..host_plan_run(&p, t, &p.sha256_hex())
            };
            record_run(&runs, &named(run)).unwrap();
        }
        record_run(&runs, &named(vendor_sweep(&b))).unwrap();
        let mut r = req_with(&p, &b, (&runs, &known));
        let no = qualifies(&r).join("\n");
        let service =
            no.contains("accepts a full vendor package") && no.contains("power-cut sweep evidence");
        assert!(service && no.contains("owner"), "{no}");
        let key = host_sha256(&img);
        record_run(&runs, &named(host_plan_run(&p, RUN_SERVICE_FULL, &key))).unwrap();
        let sweep = SimRun {
            cuts: 50,
            ..host_plan_run(&p, RUN_SERVICE_SWEEP, &key)
        };
        record_run(&runs, &named(sweep)).unwrap();
        // that record 1 would not stay the vendor's is refused whatever there is
        let record1 = |m: &String| m.contains("error[twin] record 1");
        let no = qualifies(&r);
        assert!(
            no.len() > 1 && no.iter().all(|m| m.contains("owner") || record1(m)),
            "{no:?}"
        );
        r.owner_host_install = true;
        check_host_install_authorized(&r, &p, &b);
        // without the declaration nothing helps
        let mut img2 = b.archive.records[0].image.clone();
        img2[0x70] ^= 1;
        hxpkg::images::fix_host(&mut img2);
        let q = with_host_image(&p, &img2);
        let mut rq = req_with(&q, &b, (&runs, &known));
        rq.owner_host_install = true;
        assert!(qualifies(&rq)
            .iter()
            .any(|m| m.contains("does not declare")));
        let _ = fs::remove_file(&runs);
    }

    /// `p` with image `img` in record `i`, all checksums valid.
    fn with_record(p: &Package, i: usize, img: Vec<u8>) -> Package {
        let mut q = p.clone();
        let old = &p.archive.records[i];
        let head = hxpkg::RecordHead {
            index: old.index,
            version: old.version,
            kind: old.kind,
        };
        q.archive.records[i] = hxpkg::Record::new(head, img).unwrap();
        q.commit();
        q
    }

    /// `p` with only its records `keep`.
    fn part(
        p: &Package,
        keep: impl std::slice::SliceIndex<[hxpkg::Record], Output = [hxpkg::Record]>,
    ) -> Package {
        let mut q = p.clone();
        q.archive.records = p.archive.records[keep].to_vec();
        q.commit();
        q
    }

    /// The refusal of `pkg` over `base` as not the maker's, `None` if it passes that check. Every
    /// option that lets more through is set, and [`check`] gives the same answer first.
    fn origin(pkg: &Package, base: &Package, known: &Known) -> Option<String> {
        let runs = tmp("origin");
        let r = Request {
            force_record3: true,
            owner_host_install: true,
            ..req_with(pkg, base, (&runs, known))
        };
        let why = not_the_makers(&r);
        let mut all = Vec::from_iter(why.clone());
        all.extend(qualifies(&r));
        all.extend(missing_way_back(&r));
        all.extend(host_rules(&r));
        assert_eq!(check(&r), all);
        why
    }

    /// A synthetic package stands in for the maker's: only it, unchanged, passes, whole or in part.
    // TRLC-LINKS: REQ-SDK-517
    #[test]
    fn only_the_makers_unchanged_package_passes() {
        let maker = synth_package(0x0380_0000, 7);
        let listed = known_image(2, &maker.sha256_hex());
        assert_eq!(origin(&maker, &maker, &listed), None);
        assert_eq!(origin(&part(&maker, 0..3), &maker, &listed), None);
        for i in 0..maker.archive.records.len() {
            let mut img = maker.archive.records[i].image.clone();
            *img.last_mut().unwrap() ^= 1;
            let q = with_record(&maker, i, img);
            let why = origin(&q, &maker, &listed).unwrap();
            assert!(why.starts_with(&format!("records [{i}] differ")), "{why}");
            assert!(origin(&q, &q, &listed).is_some(), "itself as the baseline");
        }
        assert!(
            origin(&part(&maker, 0..0), &maker, &listed).is_some(),
            "no record"
        );
        // a file that does not name it, and no file
        for known in [known(), &Known::default()] {
            let why = origin(&maker, &maker, known).unwrap();
            assert!(why.contains("damaged download"), "{why}");
            assert!(why.contains("maker's own update program"), "{why}");
        }
    }

    // TRLC-LINKS: REQ-SDK-517
    #[test]
    fn a_package_with_our_mark_is_refused_even_if_listed() {
        let maker = synth_package(0x0380_0000, 7);
        let listed = |p: &Package| known_image(2, &p.sha256_hex());
        let marked = |swap: bool, i: usize| {
            let mut img = maker.archive.records[i].image.clone();
            let mark = hxpkg::images::OWN_MARK;
            img[0x100..][..mark.len()].copy_from_slice(mark);
            if swap {
                img = hxpkg::checksum::swap_words(&img);
            }
            with_record(&maker, i, img)
        };
        for (i, swap) in [(0, false), (2, false), (2, true), (3, false)] {
            let ours = marked(swap, i);
            for (pkg, base) in [
                (&ours, &ours),
                (&ours, &maker),
                (&part(&ours, i..=i), &ours),
            ] {
                let why = origin(pkg, base, &listed(&ours)).unwrap();
                assert!(why.starts_with(&format!("records [{i}] carry")), "{why}");
            }
        }
        // a host image that declares our update service counts as marked
        let (ours, _) = with_our_service(&maker);
        assert!(origin(&ours, &ours, &listed(&ours)).is_some());
    }

    /// What [`authorize`] would hand out for `r` if the package were the maker's.
    fn authorized(r: &Request) -> Authorization {
        Authorization {
            write: true,
            host: host_records(r),
            unit: Some(r.unit),
            archive_sha256: Some(r.pkg.sha256_hex()),
        }
    }

    /// `r` passes all but the check for the maker's package; an authorization for it covers
    /// records 0/1 of `p` (not of `b`).
    // TRLC-LINKS: REQ-SDK-052
    fn check_host_install_authorized(r: &Request, p: &Package, b: &Package) {
        let no = qualifies(r);
        assert!(
            no.len() == 1 && no[0].contains("error[twin] record 1"),
            "{no:?}"
        );
        // for now it is refused all the same, as our own
        let typed = format!("{}\n", phrase(p));
        let no = authorize(r, typed.as_bytes(), Vec::new()).unwrap_err();
        assert!(no[0].contains("mark"), "{no:?}");
        let a = authorized(r);
        assert_eq!(a.host_records(), HostRecords::Write);
        assert!(
            a.covers(p) && !a.covers(b),
            "bound to this archive's SHA-256"
        );
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn gate_requires_a_sweep_of_this_plan() {
        let p = synth_package(0x0381_0000, 7);
        let plan = cut_plan(&p, false);
        let runs = tmp("plan");
        let mk = |cuts, plan_d: Option<String>| SimRun {
            key: p.sha256_hex(),
            target: RUN_FIRMWARE_SWEEP.into(),
            cuts,
            bricks: 0,
            ok: true,
            timing: TIMING_EXACT.into(),
            late_calls: Some(0),
            sim_fast: false,
            plan: plan_d,
            sim: test_sim(),
            reduced_inspect: false,
            snap: None,
            anomalies: Some(0),
            nodsp: None,
            allowed: None,
            keys_ignored: 0,
            records: None,
            host: None,
            options: None,
            programs: None,
            client: Some(crate::identity::token()),
        };
        let has_gap = |runs: &Path| {
            ev(runs)
                .missing_runs(&p.sha256_hex(), &SweepRule::Full(plan.clone()))
                .iter()
                .any(|m| m.contains("power-cut sweep of archive"))
        };
        record_run(&runs, &mk(1000, None)).unwrap();
        assert!(has_gap(&runs), "no plan digest");
        let full = |pl: &[String]| Some(format!("{PLAN_FULL}:{}", plan_digest(pl)));
        record_run(&runs, &mk(plan.len(), full(&plan[1..]))).unwrap();
        assert!(has_gap(&runs), "another plan");
        record_run(&runs, &mk(plan.len() - 1, full(&plan))).unwrap();
        assert!(has_gap(&runs), "fewer cuts than the plan");
        let vend = Some(format!("{PLAN_VENDOR}:{}", plan_digest(&plan)));
        record_run(&runs, &mk(plan.len(), vend)).unwrap();
        assert!(has_gap(&runs), "a representative plan is not the full plan");
        record_run(&runs, &mk(plan.len(), full(&plan))).unwrap();
        assert!(!has_gap(&runs));
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn sim_fast_runs_never_qualify() {
        let p = synth_package(0x0381_0000, 7);
        let b = p.clone();
        let runs = tmp("fast");
        let mk = |target: &str, cuts| SimRun {
            key: p.sha256_hex(),
            target: target.into(),
            cuts,
            bricks: 0,
            ok: true,
            timing: TIMING_EXACT.into(),
            late_calls: Some(0),
            sim_fast: true,
            plan: Some(plan_digest(&cut_plan(&p, false))),
            sim: test_sim(),
            reduced_inspect: false,
            snap: None,
            anomalies: Some(0),
            nodsp: None,
            allowed: None,
            keys_ignored: 0,
            records: None,
            host: None,
            options: None,
            programs: None,
            client: Some(crate::identity::token()),
        };
        for r in [
            mk(RUN_USBIP_REFERENCE, 5),
            mk(RUN_USBIP_EXTERNAL, 0),
            SimRun {
                sim_fast: true,
                ..vendor_sweep(&b)
            },
        ] {
            record_run(&runs, &r).unwrap();
        }
        assert_eq!(
            qualifies(&req(&p, &b, &runs)).len(),
            3,
            "fast runs count for nothing"
        );
        for r in [
            mk(RUN_USBIP_REFERENCE, 5),
            mk(RUN_USBIP_EXTERNAL, 0),
            SimRun {
                sim_fast: true,
                ..vendor_sweep(&b)
            },
        ] {
            record_run(
                &runs,
                &SimRun {
                    sim_fast: false,
                    ..r
                },
            )
            .unwrap();
        }
        assert!(qualifies(&req(&p, &b, &runs)).is_empty());
        assert!(SimRun::parse(&mk(RUN_MODEL, 1).line()).unwrap().sim_fast);
        // a run line with an older client sequence never qualifies
        let old = SimRun {
            sim_fast: false,
            ..mk(RUN_MODEL, 1)
        }
        .line()
        .replace(&format!("seq={SEQUENCE}"), "seq=spec");
        assert!(SimRun::parse(&old).unwrap().sim_fast, "{old}");
        let _ = fs::remove_file(&runs);
    }

    /// A finished exact simulator log.
    fn exact_log() -> String {
        format!(
            "{}timing mode: exact (DSP link lockstep 1 word)\n...\n\
             timing: 1234 synchronous calls, 0 late (max 0.0 ns); 99 signals, 0 late (max 0.0 ns)\n",
            sim_head(&"c".repeat(40))
        )
    }

    /// A finished log with speculative spans.
    fn speculative_log() -> String {
        format!(
            "{}timing mode: exact (DSP link lockstep 1 word, 100 ns steps; speculative longer \
             steps where nothing is late)\n\
             timing: 5 synchronous calls, 0 late (max 0.0 ns); 1 signals, 0 late (max 0.0 ns)\n\
             speculation: 9 spans kept, 1 run again at 100 ns (0.1 s wall in snapshots)\n",
            sim_head(&"c".repeat(40))
        )
    }

    /// A finished log in the default timing mode, with late calls.
    fn default_log() -> String {
        format!(
            "{}timing mode: default (DSP link lockstep 4 words; --exact for the reference mode)\n\
             timing: 10 synchronous calls, 4 late (max 90.0 ns); 1 signals, 0 late (max 0.0 ns)",
            sim_head(&"c".repeat(40))
        )
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn sim_log_timing_modes() {
        let log = exact_log();
        assert_eq!(parse_sim_log(&log), (Some("exact".into()), Some(0)));
        // late signals count too
        let sig = log.replace("99 signals, 0 late", "99 signals, 2 late");
        assert_eq!(parse_sim_log(&sig), (Some("exact".into()), Some(2)));
        // speculative spans are their own mode (not byte-identical to plain --exact)
        assert_eq!(
            parse_sim_log(&speculative_log()),
            (Some("exact-speculative".into()), Some(0))
        );
        assert_eq!(
            parse_sim_log(&default_log()),
            (Some("default".into()), Some(4))
        );
        let nothing = parse_sim_log("nothing");
        assert_eq!(nothing, (None, None));
        // a run that loaded a snapshot is its own mode; saving one is fine
        let loaded = format!("loaded snapshot s.snap at 1.400000 s\n{log}");
        assert_eq!(
            parse_sim_log(&loaded).0.as_deref(),
            Some("exact-from-snapshot")
        );
        let saved = format!("{log}saved snapshot s.snap at 1.400000 s (9 bytes)\n");
        assert_eq!(parse_sim_log(&saved).0.as_deref(), Some("exact"));
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn sim_log_attestation() {
        let runs = tmp("attest");
        let r = SimRun {
            late_calls: None,
            ..run_of("abc", RUN_USBIP_EXTERNAL)
        };
        record_run(&runs, &r).unwrap();
        let log = exact_log();
        let loaded = format!("loaded snapshot s.snap at 1.400000 s\n{log}");
        let refused = [
            (default_log(), "mode differs"),
            ("timing mode: exact x".to_string(), "unfinished log"),
            (speculative_log(), "speculative is not exact"),
            (loaded, "loaded a snapshot"),
        ];
        for (l, why) in refused {
            assert!(
                attest_timing(&ev(&runs), &timing("abc", &l), &any_sim).is_err(),
                "{why}"
            );
        }
        let a = attest_timing(&ev(&runs), &timing("abc", &log), &any_sim).unwrap();
        assert_eq!(a.late_calls, Some(0));
        // counts as the complete update unless the minimum is provisional
        let counted = ev(&runs)
            .missing_runs("abc", &SweepRule::Full(vec!["x".to_string()]))
            .iter()
            .all(|m| !m.contains("complete update"));
        assert_eq!(counted, !SIM_MIN_PROVISIONAL);
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn firmware_sweep_must_cover_every_plan_item() {
        let runs = tmp("fwsweep");
        let ok = "simulator commit: cccccccccccccccccccccccccccccccccccccccc\nrom: host boot ROM (not modelled) reads=1 writes=0 first_read=0.020000:M4:0x10400000 first_write=- last_read=0.020000:M4:0x10400000\nrom_read: master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 count=1 first=0.020000 last=0.020000\nrom_sites=1 end\nident: reads=0 unsupported=0 first_unsupported=-\nident_sites=0 end\ntiming mode: exact (x)\ntiming: 9 synchronous calls, 0 late (max 0.0 ns); 1 signals, 0 late (max 0.0 ns)".to_string();
        let plan = vec![
            "before-cmd:2".to_string(),
            "inside:4:0".into(),
            "abort:2:0".into(),
        ];
        let cut = |d: &str, logs: Vec<String>| SweepCut {
            desc: d.into(),
            recovered: true,
            logs,
            sim_fast: false,
            reduced_inspect: false,
            origin: None,
            anomalies: Some(0),
            untouched: Some(0),
            no_dsp: false,
            keys_ignored: false,
            client: Some(crate::identity::token()),
        };
        let all: Vec<SweepCut> = plan
            .iter()
            .map(|d| cut(d, vec![ok.clone(), ok.clone()]))
            .collect();
        // under-covered: one plan item missing -> refused, nothing recorded
        let e = full_sweep(&runs, "m", (&plan, &all[..2])).unwrap_err();
        assert!(
            e.contains("does not cover") && e.contains("abort:2:0"),
            "{e}"
        );
        assert!(!runs.exists() || fs::read_to_string(&runs).unwrap().is_empty());
        // a single log per cut -> refused
        let one_log: Vec<SweepCut> = plan.iter().map(|d| cut(d, vec![ok.clone()])).collect();
        assert!(full_sweep(&runs, "m", (&plan, &one_log)).is_err());
        // complete: recorded with the plan digest
        let r = full_sweep(&runs, "m", (&plan, &all)).unwrap();
        assert_eq!(
            (r.cuts, r.bricks, r.ok, r.timing.as_str(), r.late_calls),
            (3, 0, true, "exact", Some(0))
        );
        assert_eq!(r.plan, Some(format!("{PLAN_FULL}:{}", plan_digest(&plan))));
        // an unfinished log or a default-mode log never makes it exact and 0-late
        let mut bad = all.clone();
        bad[0].logs[1] =
            "simulator commit: cccccccccccccccccccccccccccccccccccccccc\nrom: host boot ROM (not modelled) reads=1 writes=0 first_read=0.020000:M4:0x10400000 first_write=- last_read=0.020000:M4:0x10400000\nrom_read: master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 count=1 first=0.020000 last=0.020000\nrom_sites=1 end\nident: reads=0 unsupported=0 first_unsupported=-\nident_sites=0 end\ntiming mode: exact (x)"
                .into();
        let r = full_sweep(&runs, "m", (&plan, &bad)).unwrap();
        assert!(!r.ok && r.late_calls.is_none());
        let mut def = all.clone();
        def[1].logs[0] = ok.replace("exact", "default");
        assert_eq!(
            full_sweep(&runs, "m", (&plan, &def)).unwrap().timing,
            "mixed"
        );
        let _ = fs::remove_file(&runs);
    }

    fn test_sim() -> Option<String> {
        sim_with(known())
    }

    /// A verified simulator, the logs judged with `known`.
    fn sim_with(known: &Known) -> Option<String> {
        let sha = known.sha256().unwrap();
        Some(format!("{}@{MIN_SIM_COMMIT}/{sha}", "c".repeat(40)))
    }

    fn any_sim(_: &str) -> Result<(), String> {
        Ok(())
    }

    /// A qualifying representative sweep of `unit`'s (vendor) host update mode.
    fn vendor_sweep(unit: &Package) -> SimRun {
        SimRun {
            key: host_sha256(&unit.archive.record(0).unwrap().image),
            target: RUN_VENDOR_SWEEP.into(),
            cuts: 15,
            bricks: 0,
            ok: true,
            timing: TIMING_EXACT.into(),
            late_calls: Some(0),
            sim_fast: false,
            plan: Some(format!("{PLAN_VENDOR}:d")),
            sim: test_sim(),
            reduced_inspect: false,
            snap: None,
            anomalies: Some(0),
            nodsp: None,
            allowed: None,
            keys_ignored: 0,
            records: None,
            host: None,
            options: None,
            programs: None,
            client: Some(crate::identity::token()),
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn sweep_rule_by_the_writing_service() {
        let b = synth_package(0x0380_0000, 7);
        let p = synth_package(0x0381_0000, 7);
        // vendor host on the unit: a representative sweep of that host's update mode
        let vend = SweepRule::Vendor(host_sha256(&b.archive.record(0).unwrap().image));
        assert_eq!(sweep_rule(&p, Some(&b)), vend);
        // our service on the unit: the package's full plan
        let (ours, _) = with_our_service(&b);
        assert_eq!(
            sweep_rule(&p, Some(&ours)),
            SweepRule::Full(cut_plan(&p, true))
        );
        // our mark without the declaration
        let mut img = b.archive.records[0].image.clone();
        img[0x100..][..hxpkg::images::OWN_MARK.len()].copy_from_slice(hxpkg::images::OWN_MARK);
        assert!(!hxpkg::images::declares_update_service(&img));
        let marked = with_host_image(&b, &img);
        assert_eq!(
            sweep_rule(&p, Some(&marked)),
            SweepRule::Full(cut_plan(&p, true))
        );
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn vendor_sweep_counts_only_under_its_host_key() {
        let b = synth_package(0x0380_0000, 7);
        let p = synth_package(0x0381_0000, 7);
        let vend = SweepRule::Vendor(host_sha256(&b.archive.record(0).unwrap().image));
        // a vendor sweep counts only under that host's key, of the vendor kind, exact, 0 late
        let runs = tmp("vendrule");
        let gap = |runs: &Path| {
            ev(runs)
                .missing_runs(&p.sha256_hex(), &vend)
                .iter()
                .any(|m| m.contains("representative power-cut sweep"))
        };
        assert!(gap(&runs));
        let v = vendor_sweep(&b);
        for bad in [
            SimRun {
                key: p.sha256_hex(),
                ..v.clone()
            },
            SimRun {
                plan: Some(format!("{PLAN_FULL}:d")),
                ..v.clone()
            },
            SimRun {
                late_calls: Some(1),
                ..v.clone()
            },
            SimRun {
                timing: "exact-speculative".into(),
                ..v.clone()
            },
            SimRun {
                bricks: 1,
                ..v.clone()
            },
        ] {
            record_run(&runs, &bad).unwrap();
            assert!(gap(&runs), "{}", bad.line());
        }
        // a vendor-representative sweep may use the reduced inspection
        let reduced = SimRun {
            reduced_inspect: true,
            ..v.clone()
        };
        record_run(&runs, &reduced).unwrap();
        assert!(!gap(&runs));
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn reduced_inspection_never_qualifies_full_runs() {
        let p = synth_package(0x0381_0000, 7);
        let plan = cut_plan(&p, false);
        let runs = tmp("reduced");
        let mk = |target: &str, cuts, reduced| SimRun {
            key: p.sha256_hex(),
            target: target.into(),
            cuts,
            bricks: 0,
            ok: true,
            timing: TIMING_EXACT.into(),
            late_calls: Some(0),
            sim_fast: false,
            plan: Some(format!("{PLAN_FULL}:{}", plan_digest(&plan))),
            sim: test_sim(),
            reduced_inspect: reduced,
            snap: None,
            anomalies: Some(0),
            nodsp: None,
            allowed: None,
            keys_ignored: 0,
            records: None,
            host: None,
            options: None,
            programs: None,
            client: Some(crate::identity::token()),
        };
        let rule = SweepRule::Full(plan.clone());
        for r in [
            mk(RUN_USBIP_REFERENCE, 5, false),
            mk(RUN_USBIP_EXTERNAL, 0, true),
            mk(RUN_FIRMWARE_SWEEP, plan.len(), true),
        ] {
            record_run(&runs, &r).unwrap();
        }
        assert_eq!(ev(&runs).missing_runs(&p.sha256_hex(), &rule).len(), 2);
        assert!(
            SimRun::parse(&mk(RUN_MODEL, 0, true).line())
                .unwrap()
                .reduced_inspect
        );
        for r in [
            mk(RUN_USBIP_EXTERNAL, 0, false),
            mk(RUN_FIRMWARE_SWEEP, plan.len(), false),
        ] {
            record_run(&runs, &r).unwrap();
        }
        assert!(ev(&runs).missing_runs(&p.sha256_hex(), &rule).is_empty());
        // the same runs by a client that sends something else, or by one not named
        let good = fs::read_to_string(&runs).unwrap();
        let own = format!(" client={}", crate::identity::token());
        for other in [
            format!(" client=c0ffee/ab12/{}", "0".repeat(64)),
            String::new(),
        ] {
            fs::write(&runs, good.replace(&own, &other)).unwrap();
            let miss = ev(&runs).missing_runs(&p.sha256_hex(), &rule);
            assert_eq!(miss.len(), 4, "{miss:?}");
            assert!(miss[3].contains("do not count"), "{miss:?}");
        }
        // another binary of the same wire sources sends the same
        let twin = format!(" client=c0ffee/ab12/{}", crate::identity::WIRE);
        fs::write(&runs, good.replace(&own, &twin)).unwrap();
        assert!(ev(&runs).missing_runs(&p.sha256_hex(), &rule).is_empty());
        // a line from before the field: full
        assert!(
            !SimRun::parse("k target=model ok=true")
                .unwrap()
                .reduced_inspect
        );
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn vendor_plan_contents() {
        let p = crate::testpkg::synth_package_sized(0x0381_0000, 7, 0x40000);
        let plan = vendor_plan(&p).unwrap();
        assert_eq!(plan.len(), 7 + 1 + 4 + VENDOR_RANDOM_CUTS, "{plan:?}");
        for c in [2, 4, 5, 6, 7, 9, 10] {
            assert!(plan.contains(&format!("before-cmd:{c}")));
        }
        assert!(plan.iter().any(|d| d.starts_with("abort:")));
        let recs: std::collections::BTreeSet<&str> = plan
            .iter()
            .filter_map(|d| d.strip_prefix("inside:"))
            .map(|d| d.split(':').next().unwrap())
            .collect();
        assert_eq!(recs.len(), 2, "two records: {recs:?}");
        assert!(!recs.contains("0") && !recs.contains("1"));
        assert_eq!(plan, vendor_plan(&p).unwrap(), "deterministic");
        let mut d = plan.clone();
        d.sort();
        d.dedup();
        assert_eq!(d.len(), plan.len(), "no duplicate cuts");
        // too small a package is refused (largest record has 2 chunks)
        assert!(vendor_plan(&synth_package(0x0381_0000, 7)).is_err());
    }

    /// The head of a log of the real simulator with `--loader`, of a synthetic host image: it names the
    /// image by its SHA-256 before the start event with the CRC-32. The commit id is replaced for the public copy.
    const REAL_LOADER_LOG: &str = "\
simulator commit: 9f447bf1cd12e18cbc6962b4c9bc9b4cf96e7543
emmc-image: c.img sha256=96c90355da91a6162a1cbf4f1c6e47206ad8097d7815258667da3d41438418b5
run-config: dsp=off inputs=- script=- window=off usbip=off switches=- verdict=- loader=check=crc,fallback=on
timing mode: exact (DSP link lockstep 1 word, 100 ns steps)
host-image: record 0 sha256=8f32512dfdc2ae703425cd60ce95fb4850f875e0d79f4784acf50b32908e4b4b
event: 0.000910000 s start 1: copy 0 crc32=0xd6c01464 pc=0x10000000 sp=0xe7fee7fe wdtof=0
emmc: 0 blocks written
";

    // TRLC-LINKS: REQ-SDK-526, REQ-SDK-555
    #[test]
    fn a_real_log_with_a_loader_names_its_image() {
        let sha = "8f32512dfdc2ae703425cd60ce95fb4850f875e0d79f4784acf50b32908e4b4b";
        let key = |crc| HostImage {
            sha256: sha.into(),
            crc32: Some(crc),
        };
        let log = REAL_LOADER_LOG;
        assert_eq!(sim_host_image(log), Some(sha));
        assert_eq!(ran_host_image(log, &key(0xd6c0_1464)), Ok(()));
        assert!(ran_host_image(log, &key(0xd6c0_1465)).is_err());
        assert!(ran_host_image(log, &HostImage::of(b"another")).is_err());
        assert_eq!(sim_options(log), "loader=check=crc,fallback=on");
        // record 0 was refused, and the other copy of the same image started
        let twin = log.replace("copy 0 crc", "copy 1 crc");
        assert!(ran_host_image(&twin, &key(0xd6c0_1464)).is_err());
        let none = "host-image: none, the loader started no image\n";
        assert_eq!(sim_host_image(none), None);
        assert!(ran_host_image(none, &key(0xd6c0_1464)).is_err());
    }

    // TRLC-LINKS: REQ-SDK-526
    #[test]
    fn a_log_names_the_one_host_image_that_ran() {
        let (ours, other) = ("ab".repeat(32), "cd".repeat(32));
        let line = |sha: &str| format!("host-image: record 0 sha256={sha}\n");
        let head = "timing mode: exact (x)\n";
        let one = format!("{}{head}", line(&ours));
        assert_eq!(sim_host_image(&one), Some(ours.as_str()));
        let named = |sha: &str| HostImage::from(sha);
        assert_eq!(ran_host_image(&one, &named(&ours.to_uppercase())), Ok(()));
        let e = ran_host_image(&one, &named(&other)).unwrap_err();
        assert!(e.contains("not the named one"), "{e}");
        for log in [
            head.to_string(),
            "host-image: not known\n".into(),
            "host-image: record 0 sha256=ab\n".into(),
            line(&"xy".repeat(32)),
            line(&ours) + &line(&ours),
            line(&ours) + &line(&other),
            line(&ours) + "loaded snapshot a.snap at 1.5 s\n",
        ] {
            assert_eq!(sim_host_image(&log), None, "{log}");
            assert!(ran_host_image(&log, &named(&ours)).is_err(), "{log}");
        }
    }

    /// What a run line says about the simulator's model of the unit, and that all runs of a sweep had the same.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-555, REQ-SDK-559
    #[test]
    fn the_options_for_the_unit_are_named() {
        let line = "run-config: dsp=on inputs=- script=- window=off usbip=on switches=- verdict=-";
        assert_eq!(sim_options(line), "");
        assert_eq!(sim_options(""), "");
        let with = format!(
            "{line} emmc-read-error=0x1+1:stay:crc loader=check=crc,fallback=on chip-restarts=1 new=x"
        );
        let want = "chip-restarts=1|loader=check=crc,fallback=on|new=x";
        assert_eq!(sim_options(&with), want);
        assert_eq!(one_set_of_options(&[line, line]), Ok(None));
        assert_eq!(one_set_of_options(&[&with, &with]), Ok(Some(want.into())));
        let e = one_set_of_options(&[&with, line]).unwrap_err();
        assert!(e.contains("different options"), "{e}");
        let r = SimRun {
            options: Some(want.into()),
            ..run_of("k", RUN_WAY_BACK_SWEEP)
        };
        assert_eq!(SimRun::parse(&r.line()).unwrap().options, r.options);
    }

    /// A run whose loader model chooses the image names it by the CRC-32 of each start.
    // TRLC-LINKS: REQ-SDK-526
    #[test]
    fn the_starts_of_a_chosen_loader_name_the_image() {
        let img = HostImage::of(b"abc");
        assert_eq!(img.crc32, Some(0x3524_41c2));
        let start = |n: u32, what: &str| {
            format!(
                "event: {n}.001812000 s start {n}: {what} pc=0x10001000 sp=0x10080000 wdtof=0\n"
            )
        };
        let ours = |n| start(n, "copy 0 crc32=0x352441c2");
        let head = "host-image: the loader chooses it (event: start)\n";
        let one = format!("{head}{}", ours(1));
        assert_eq!(ran_host_image(&one, &img), Ok(()));
        assert!(ran_host_image(&one, &HostImage::from(img.sha256.as_str())).is_err());
        assert!(ran_host_image(&one, &HostImage::of(b"abd")).is_err());
        for bad in [
            head.to_string(),
            format!("{head}{}", start(1, "copy 1 crc32=0x352441c2")),
            format!("{head}{}", start(1, "given image")),
            format!("{head}{head}{}", ours(1)),
            format!("{one}loaded snapshot a.snap at 1.5 s\n"),
        ] {
            assert!(ran_host_image(&bad, &img).is_err(), "{bad}");
        }
        // a second start: the image may have started the maker's firmware, which then wrote
        let two = format!("{one}{}", ours(2));
        let e = ran_host_image(&two, &img).unwrap_err();
        assert!(e.contains("more than once"), "{e}");
        assert_eq!(started_host_image(&two, &img), Ok(()));
        let fell_back = format!("{one}{}", start(2, "copy 1 crc32=0x352441c2"));
        assert!(started_host_image(&fell_back, &img).is_err());
        // the same with the image named by its SHA-256, as with the restart options alone
        let named = two.replace(
            head,
            &format!("host-image: record 0 sha256={}\n", img.sha256),
        );
        assert!(ran_host_image(&named, &img).is_err());
        assert_eq!(started_host_image(&named, &img), Ok(()));
        // a simulator that names each image that its loader starts, with or without the general line
        let record = |sha: &str| format!("host-image: record 0 sha256={sha}\n");
        let sha = record(&img.sha256);
        for first in ["", head] {
            let once = format!("{first}{sha}{}", ours(1));
            assert_eq!(ran_host_image(&once, &img), Ok(()), "{once}");
            let twice = format!("{once}{sha}{}", ours(2));
            assert_eq!(started_host_image(&twice, &img), Ok(()), "{twice}");
            assert!(ran_host_image(&twice, &img).is_err());
            for (bad, why) in [
                (
                    once.replace(&sha, &record(&"ab".repeat(32))),
                    "another image",
                ),
                (format!("{once}{sha}"), "named more often than started"),
                (
                    format!("{once}{}{}", record(&"ab".repeat(32)), ours(2)),
                    "two images",
                ),
                (once.replace("copy 0", "copy 1"), "record 1 started"),
                (once.replace("crc32=0x35", "crc32=0x36"), "another CRC"),
            ] {
                assert!(started_host_image(&bad, &img).is_err(), "{why}: {bad}");
            }
        }
        let over = format!("{two}62.500000 s milestone maker-image\n");
        assert_eq!((handed_over(&two), handed_over(&over)), (None, Some(62.5)));
        assert_eq!(image_starts(&over).len(), 2);
    }

    // TRLC-LINKS: REQ-SDK-526
    #[test]
    fn a_sweep_of_an_update_service_shows_that_the_image_ran() {
        let key = "ab".repeat(32);
        let log = |image: &str| {
            format!(
                "{}host-image: record 0 sha256={image}\ntiming mode: exact (x)\ntiming: 1 synchronous \
                 calls, 0 late (max 0.0 ns); 1 signals, 0 late (max 0.0 ns)",
                sim_head(&"c".repeat(40))
            )
        };
        let plan = ["a".to_string(), "b".to_string()];
        let sweep = |target, cut_run: &str| {
            let runs = tmp("ran");
            // these name the archive as their key and the image that wrote as `host=`
            let of_a_package = [RUN_INSTALL_SWEEP, RUN_INSTALL_UNDO_SWEEP].contains(&target);
            // the start after the cut may find another image: it is not judged
            let after = log(&"cd".repeat(32));
            let cuts = [
                sweep_cut("a", vec![log(&key), after.clone()]),
                sweep_cut("b", vec![log(cut_run), after]),
            ];
            let a = SweepAttestation {
                key: &key,
                target,
                kind: PLAN_FULL,
                plan: &plan,
                cuts: &cuts,
                no_dsp_evidence: None,
                allowed: None,
                records: None,
                host: of_a_package.then_some(key.as_str()),
                crc32: None,
                programs: None,
            };
            let r = record_firmware_sweep(&ev(&runs), &a, &any_sim);
            let recorded = fs::remove_file(&runs).is_ok();
            assert_eq!(recorded, r.is_ok());
            r
        };
        for target in [RUN_SERVICE_SWEEP, RUN_VENDOR_SWEEP] {
            assert!(sweep(target, &key).unwrap().ok);
            let e = sweep(target, &"cd".repeat(32)).unwrap_err();
            assert!(
                e.starts_with("b: ") && e.contains("not the named one"),
                "{e}"
            );
        }
        // here the key is that of a package
        assert!(sweep(RUN_FIRMWARE_SWEEP, &"cd".repeat(32)).unwrap().ok);
        for install in [RUN_INSTALL_SWEEP, RUN_INSTALL_UNDO_SWEEP] {
            assert!(sweep(install, &key).unwrap().ok);
            let e = sweep(install, &"cd".repeat(32)).unwrap_err();
            assert!(e.contains("not the named one"), "{e}");
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn vendor_plan_coverage() {
        let p = crate::testpkg::synth_package_sized(0x0381_0000, 7, 0x40000);
        let plan = vendor_plan(&p).unwrap();
        // an under-covered vendor sweep is refused
        let ok = format!(
            "{}timing mode: exact (x)\ntiming: 1 synchronous calls, 0 late (max 0.0 ns); 1 signals, 0 late (max 0.0 ns)",
            sim_head(&"c".repeat(40))
        );
        let cuts: Vec<SweepCut> = plan[1..]
            .iter()
            .map(|d| sweep_cut(d, vec![ok.clone(), ok.clone()]))
            .collect();
        let runs = tmp("vendplan");
        let e = record_firmware_sweep(
            &ev(&runs),
            &SweepAttestation {
                key: "h",
                target: RUN_VENDOR_SWEEP,
                kind: PLAN_VENDOR,
                plan: &plan,
                cuts: &cuts,
                no_dsp_evidence: None,
                allowed: None,
                records: None,
                host: None,
                crc32: None,
                programs: None,
            },
            &any_sim,
        )
        .unwrap_err();
        assert!(
            e.contains("does not cover") && e.contains("before-cmd:2"),
            "{e}"
        );
        let _ = fs::remove_file(&runs);
    }

    /// The form of the simulator's identity report from a fresh normal boot. The command bytes are
    /// those seen in runs of the maker's firmware in the simulator; the places, counts and times
    /// are invented.
    const IDENT_SAMPLE: &str = "ident: reads=5 unsupported=6 first_unsupported=3.100000:bd:0040
ident_site: master=M4 pc=0x10001234 cmd=0xbd addr=0x40 len=0 outcome=addr_refused count=1 first=3.100000 last=3.100000
ident_site: master=M4 pc=0x10001234 cmd=0xb5 addr=- len=0 outcome=cmd_refused count=3 first=3.200000 last=3.400000
ident_site: master=M4 pc=0x10001234 cmd=0xb9 addr=- len=0 outcome=cmd_refused count=2 first=3.500000 last=3.600000
ident_site: master=M4 pc=0x10001234 cmd=0xbe addr=- len=1 outcome=ok count=1 first=3.700000 last=3.700000
ident_site: master=M4 pc=0x10001234 cmd=0xbd addr=0x10 len=4 outcome=ok count=1 first=3.800000 last=3.800000
ident_sites=5 end
";

    /// An identity report without transactions.
    const IDENT_NONE: &str =
        "ident: reads=0 unsupported=0 first_unsupported=-\nident_sites=0 end\n";

    /// The b5 probe site of [`IDENT_SAMPLE`].
    const IDENT_B5: &str =
        "cmd=0xb5 addr=- len=0 outcome=cmd_refused count=3 first=3.200000 last=3.400000";

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn ident_report_of_a_normal_boot() {
        assert_eq!(ident_ok(IDENT_SAMPLE, known()), Ok(()));
        let v = parse_ident_sites(IDENT_SAMPLE).unwrap();
        assert_eq!(v.len(), 5);
        assert_eq!(
            v.first(),
            Some(&IdentSite {
                cmd: Some(0xBD),
                addr: Some(0x40),
                len: 0,
                outcome: "addr_refused".into(),
                count: 1,
                first: 3.1,
                last: 3.1,
            })
        );
        let r = parse_ident(IDENT_SAMPLE).map(|r| (r.reads, r.unsupported));
        assert_eq!(r, Some((5, 6)));
        assert_eq!(ident_ok(IDENT_NONE, known()), Ok(()), "no transactions");
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn ident_report_without_probes() {
        // the simulator's reports from a boot into update mode (FS6+FS12
        // held, fast mode, to 9 s): only the start-up ROM read, no identity transactions
        let update_mode = "rom: host boot ROM (not modelled) reads=1 writes=0 first_read=0.020000:M4:0x10400000 first_write=- last_read=0.020000:M4:0x10400000
rom_read: master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 count=1 first=0.020000 last=0.020000
rom_sites=1 end
ident: reads=0 unsupported=0 first_unsupported=-
ident_sites=0 end
";
        assert_eq!(ident_ok(update_mode, known()), Ok(()));
        assert_eq!(rom_ok(update_mode, known()), Ok(()));
        // only the modelled reads (no probes)
        let reads_only = "ident: reads=5 unsupported=0 first_unsupported=-
ident_site: master=M4 pc=0x10001234 cmd=0xbe addr=- len=1 outcome=ok count=1 first=5.3 last=5.3
ident_site: master=M4 pc=0x10001234 cmd=0xbd addr=0x10 len=4 outcome=ok count=1 first=5.31 last=5.31
ident_sites=2 end
";
        assert_eq!(ident_ok(reads_only, known()), Ok(()));
    }

    /// Identity reports refused for their lines or totals.
    fn ident_report_breaks() -> Vec<(String, &'static str)> {
        let s = IDENT_SAMPLE;
        vec![
            ("timing mode: exact".to_string(), "no ident line"),
            (s.replace("ident_sites=5 end\n", ""), "cut-off report"),
            (
                s.replace("ident_sites=5 end", "ident_sites=6 end"),
                "site count mismatch",
            ),
            (
                s.replace("ident_sites=5 end", "ident_sites=5 dropped=3 end"),
                "dropped transactions",
            ),
            (
                s.replace("reads=5 unsupported=6", "reads=5 unsupported=7"),
                "refused sum",
            ),
            (
                s.replace("reads=5 unsupported=6", "reads=6 unsupported=6"),
                "byte sum",
            ),
            (
                "ident: reads=5\nident_sites=0 end\n".to_string(),
                "incomplete ident line",
            ),
        ]
    }

    /// Identity reports refused for a probe's count or time.
    fn ident_probe_breaks() -> Vec<(String, &'static str)> {
        let s = IDENT_SAMPLE;
        let b5 = IDENT_B5;
        vec![
            (
                s.replace(b5, &b5.replace("count=3", "count=2"))
                    .replace("unsupported=6", "unsupported=5"),
                "2 b5 probes, not 3",
            ),
            (
                s.replace(b5, &b5.replace("count=3", "count=4"))
                    .replace("unsupported=6", "unsupported=7"),
                "4 b5 probes",
            ),
            (
                s.replace("first=3.500000 last=3.600000", "first=3.500000 last=8.5"),
                "b9 probe after 8 s",
            ),
        ]
    }

    /// Identity reports refused for a transaction the gate does not know.
    fn ident_site_breaks() -> Vec<(String, &'static str)> {
        let s = IDENT_SAMPLE;
        let b9 = "cmd=0xb9 addr=- len=0 outcome=cmd_refused";
        vec![
            (
                s.replace(b9, "cmd=0x4e addr=- len=0 outcome=cmd_refused"),
                "a command byte that is not a read (write/verify type)",
            ),
            (
                s.replace(b9, "cmd=- addr=- len=0 outcome=empty"),
                "a transaction without a command byte",
            ),
            (
                s.replace(
                    "cmd=0xbd addr=0x10 len=4 outcome=ok",
                    "cmd=0xbd addr=0x10 len=5 outcome=overrun",
                )
                .replace("unsupported=6", "unsupported=7"),
                "read past the modelled field",
            ),
            (
                s.replace("cmd=0xbd addr=0x40 len=0", "cmd=0xbd addr=0x20 len=0"),
                "a probe at another address",
            ),
            (
                s.replace(
                    "cmd=0xbe addr=- len=1 outcome=ok",
                    "cmd=0xb5 addr=- len=1 outcome=ok",
                ),
                "a read command answered at an unknown site",
            ),
        ]
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn ident_report_refusals() {
        let all = [
            ident_report_breaks(),
            ident_probe_breaks(),
            ident_site_breaks(),
        ]
        .concat();
        for (bad, why) in all {
            assert!(ident_ok(&bad, known()).is_err(), "{why}");
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn ident_report_needed_for_attestation() {
        // an attested log without the lines is refused like one without `rom:`
        let rom = "simulator commit: cccccccccccccccccccccccccccccccccccccccc\nrom: host boot \
                   ROM (not modelled) reads=0 writes=0 first_read=- first_write=- last_read=-\nrom_sites=0 end\n";
        let pass: SimVerifier = &|_| Ok(());
        assert!(verified_sim(&[rom], known(), pass).is_err());
        assert!(verified_sim(&[&format!("{rom}{IDENT_SAMPLE}")], known(), pass).is_ok());
        assert!(verified_sim(&[&format!("{rom}{IDENT_NONE}")], known(), pass).is_ok());
        let old = "ident: reads=5 unsupported=0 first_unsupported=-\n";
        assert!(
            verified_sim(&[&format!("{rom}{old}")], known(), pass).is_err(),
            "no per-site report"
        );
    }

    /// A `rom:` line with `reads` and the per-site report of `sites`.
    fn rom_report(reads: u64, sites: &[String]) -> String {
        let mut l = format!(
            "rom: host boot ROM (not modelled) reads={reads} writes=0 first_read=- \
             first_write=- last_read=-\n"
        );
        for x in sites {
            l.push_str(x);
            l.push('\n');
        }
        l.push_str(&format!("rom_sites={} end\n", sites.len()));
        l
    }

    /// A `rom_read:` line of master M4 at `pc` and `addr`: `(count, first, last)`.
    fn rom_site(pc: u64, addr: u64, (count, first, last): (u64, &str, &str)) -> String {
        format!(
            "rom_read: master=M4 pc={pc:#010x} addr={addr:#010x} phys=0x10400000 \
             count={count} first={first} last={last}"
        )
    }

    /// The start-up read and the table checks of a normal boot.
    fn rom_start_and_table() -> (String, String) {
        (
            rom_site(0x2800_1000, 0, (1, "0.020000", "0.020000")),
            rom_site(0x2800_2000, 0, (12, "4.500000", "4.609000")),
        )
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn rom_report_known_reads() {
        let (start, table) = rom_start_and_table();
        assert!(rom_ok(&rom_report(0, &[]), known()).is_ok(), "no reads");
        let one = rom_report(1, std::slice::from_ref(&start));
        assert!(rom_ok(&one, known()).is_ok(), "the start-up read");
        assert!(
            rom_ok(&rom_report(13, &[start.clone(), table.clone()]), known()).is_ok(),
            "start-up read and the table checks"
        );
        assert!(
            rom_ok("timing mode: exact", known()).is_err(),
            "no rom line: refused"
        );
        let no_end = one.replace("rom_sites=1 end\n", "");
        assert!(rom_ok(&no_end, known()).is_err(), "cut-off report: refused");
        let wrong_n = one.replace("rom_sites=1 end", "rom_sites=2 end");
        assert!(
            rom_ok(&wrong_n, known()).is_err(),
            "site count mismatch: refused"
        );
        let wrote = one.replace("writes=0", "writes=1");
        assert!(rom_ok(&wrote, known()).is_err(), "a write: refused");
    }

    /// Reports whose counts or times are outside the known sites' bounds.
    fn rom_bound_breaks() -> Vec<(u64, Vec<String>, &'static str)> {
        let (start, table) = rom_start_and_table();
        let site = rom_site;
        vec![
            (14, vec![start.clone(), table], "sum differs from reads="),
            (
                2,
                vec![site(0x2800_1000, 0, (2, "0.02", "0.03"))],
                "2 start-up reads",
            ),
            (
                1,
                vec![site(0x2800_1000, 0, (1, "0.5", "0.5"))],
                "late start-up read",
            ),
            (
                14,
                vec![start, site(0x2800_2000, 0, (13, "4.5", "4.6"))],
                "13 table checks",
            ),
            (
                12,
                vec![site(0x2800_2000, 0, (12, "4.5", "8.5"))],
                "table checks after 8 s",
            ),
            (
                1,
                vec![site(0x2800_2000, 0, (1, "4.6", "4.5"))],
                "first after last",
            ),
        ]
    }

    /// Reports with a read at a site that is not a known one.
    fn rom_site_breaks() -> Vec<(u64, Vec<String>, &'static str)> {
        let site = rom_site;
        let table_1 = site(0x2800_2000, 0, (1, "4.5", "4.5"));
        vec![
            (
                1,
                vec![site(0, 0, (1, "1.0", "1.0"))],
                "pc 0 (not an instruction)",
            ),
            (
                1,
                vec![site(0x2800_2006, 0, (1, "4.5", "4.5"))],
                "another pc",
            ),
            (
                1,
                vec![site(0x2800_2000, 4, (1, "4.5", "4.5"))],
                "another address",
            ),
            (
                1,
                vec![site(0x2800_1000, 0x1040_0000, (1, "0.02", "0.02"))],
                "start-up pc, other address",
            ),
            (1, vec![table_1.replace("M4", "M0")], "another master"),
            (
                1,
                vec![table_1.replace("phys=0x10400000", "phys=0x10400004")],
                "another ROM address",
            ),
        ]
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn rom_report_refusals() {
        for (reads, sites, why) in [rom_bound_breaks(), rom_site_breaks()].concat() {
            assert!(
                rom_ok(&rom_report(reads, &sites), known()).is_err(),
                "{why}"
            );
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn rom_report_of_a_normal_boot() {
        // the form of the simulator's report from a fresh normal boot
        let sample = "rom: host boot ROM (not modelled) reads=13 writes=0 first_read=0.020000:M4:0x10400000 first_write=- last_read=4.608919:M4:0x10400000
rom_read: master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 count=1 first=0.020000 last=0.020000
rom_read: master=M4 pc=0x28002000 addr=0x00000000 phys=0x10400000 count=12 first=4.608717 last=4.608919
rom_sites=2 end
";
        assert_eq!(rom_ok(sample, known()), Ok(()));
        let (start, table) = rom_start_and_table();
        let v = parse_rom_sites(&rom_report(13, &[start, table])).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(
            v.get(1),
            Some(&RomSite {
                master: "M4".into(),
                pc: 0x2800_2000,
                addr: 0,
                phys: 0x1040_0000,
                count: 12,
                first: 4.5,
                last: 4.609,
            })
        );
        let r = parse_rom(&rom_report(13, &[])).unwrap();
        assert_eq!((r.reads, r.writes), (13, 0));
    }

    /// A finished exact log on simulator commit `c`.
    fn commit_log(c: &str) -> String {
        format!(
            "{}timing mode: exact (x)\n\
             timing: 1 synchronous calls, 0 late (max 0.0 ns); 1 signals, 0 late (max 0.0 ns)\n",
            sim_head(c)
        )
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn without_a_known_sites_file_nothing_counts() {
        let runs = tmp("nofile");
        record_run(&runs, &pending_run()).unwrap();
        let none = Evidence {
            path: &runs,
            known: &Known::default(),
        };
        // also a log without a single access to the unmodelled parts is not attested
        let quiet = format!(
            "simulator commit: {}\nrom: host boot ROM (not modelled) reads=0 writes=0 \
             first_read=- first_write=- last_read=-\nrom_sites=0 end\n{IDENT_NONE}",
            "a".repeat(40)
        );
        for log in [quiet, commit_log(&"a".repeat(40))] {
            assert!(attest_timing(&none, &timing("k", &log), &any_sim).is_err());
        }
        let m = none.missing_runs("k", &SweepRule::Full(Vec::new()));
        assert!(m[0].contains("no known-sites file"), "{m:?}");
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn simulator_commit_line() {
        let c = "a".repeat(40);
        let log = commit_log(&c);
        assert_eq!(sim_commit(&log), Some(c.clone()));
        assert_eq!(sim_commit(&log.replace(&c, &format!("{c}-dirty"))), None);
        assert_eq!(sim_commit("timing mode: exact"), None);
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn simulator_commit_is_recorded_and_required() {
        let c = "a".repeat(40);
        let log = commit_log(&c);
        let runs = tmp("simcommit");
        record_run(&runs, &pending_run()).unwrap();
        // no commit line, or a simulator older than the minimum: refused
        let no_commit = log.lines().skip(1).collect::<Vec<_>>().join("\n");
        assert!(attest_timing(&ev(&runs), &timing("k", &no_commit), &any_sim).is_err());
        let old = |_: &str| Err("older".to_string());
        assert!(attest_timing(&ev(&runs), &timing("k", &log), &old).is_err());
        let a = attest_timing(&ev(&runs), &timing("k", &log), &any_sim).unwrap();
        let suffix = if SIM_MIN_PROVISIONAL {
            "~provisional"
        } else {
            ""
        };
        let list = known().sha256().unwrap();
        assert_eq!(a.sim, Some(format!("{c}@{MIN_SIM_COMMIT}{suffix}/{list}")));
        assert_eq!(
            sim_ok(&a, known()),
            !SIM_MIN_PROVISIONAL,
            "provisional runs never qualify"
        );
        assert_eq!(SimRun::parse(&a.line()).unwrap(), a, "round trip");
        check_sim_ok_by_minimum(&a, &c);
        let _ = fs::remove_file(&runs);
    }

    /// `sim_ok` of run `a` attested with commit `c` against various minimums.
    // TRLC-LINKS: REQ-SDK-052
    fn check_sim_ok_by_minimum(a: &SimRun, c: &str) {
        let list = known().sha256().unwrap();
        let cases = [
            (
                Some(format!("{c}@{MIN_SIM_COMMIT}~provisional/{list}")),
                false,
                "provisional",
            ),
            (
                Some(format!("{c}@{MIN_SIM_COMMIT}/{list}")),
                true,
                "the current minimum",
            ),
            (
                Some(format!("{c}@{MIN_SIM_COMMIT}/{}", "0".repeat(64))),
                false,
                "another known-sites file",
            ),
            (
                Some(format!("{c}@{MIN_SIM_COMMIT}")),
                false,
                "no known-sites file",
            ),
            // attested against an older minimum, or not at all: does not count
            (
                Some(format!("{c}@{}/{list}", "b".repeat(40))),
                false,
                "an older minimum",
            ),
            (None, false, "not attested"),
        ];
        for (sim, want, why) in cases {
            let r = SimRun {
                sim,
                reduced_inspect: false,
                snap: None,
                anomalies: Some(0),
                ..a.clone()
            };
            assert_eq!(sim_ok(&r, known()), want, "{why}");
            assert!(!sim_ok(&r, &Known::default()), "no file now: {why}");
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn sweep_logs_naming_two_simulators_are_refused() {
        let c = "a".repeat(40);
        let log = commit_log(&c);
        let runs = tmp("twosims");
        let other = log.replace(&c, &"d".repeat(40));
        let plan = vec!["before-cmd:2".to_string()];
        let cut = sweep_cut(&plan[0], vec![log.clone(), other]);
        let e = full_sweep(&runs, "k", (&plan, &[cut])).unwrap_err();
        assert!(e.contains("several simulator commits"), "{e}");
        let _ = fs::remove_file(&runs);
    }

    /// The final timing line of the snapshot runs.
    const SNAP_FIN: &str =
        "timing: 9 synchronous calls, 0 late (max 0.0 ns); 3 signals, 0 late (max 0.0 ns)\n";

    /// A parent run that saved a snapshot and a child run that loaded it, and the origin.
    fn snapshot_runs() -> (String, String, SnapshotOrigin) {
        let head = format!(
            "{}timing mode: exact (DSP link lockstep 1 word, 100 ns steps)\n",
            sim_head(&"a".repeat(40))
        );
        let parent =
            format!("{head}saved snapshot out/u.snap at 1.400000 s (1234 bytes)\n{SNAP_FIN}");
        let child = format!("{head}loaded snapshot /x/u.snap at 1.400000 s\n{SNAP_FIN}");
        let o = SnapshotOrigin {
            snapshot_sha256: "f".repeat(64),
            snapshot_len: 1234,
            parent_log: parent.clone(),
        };
        (parent, child, o)
    }

    /// Origins that must not verify, with why.
    fn bad_origins(parent: &str, o: &SnapshotOrigin) -> Vec<(&'static str, SnapshotOrigin)> {
        let bad = |p: String| SnapshotOrigin {
            parent_log: p,
            ..o.clone()
        };
        vec![
            (
                "parent from a snapshot",
                bad(format!("loaded snapshot q at 0.5 s\n{parent}")),
            ),
            (
                "parent speculative",
                bad(parent.replace("100 ns steps)", "100 ns steps; speculative)")),
            ),
            (
                "parent late",
                bad(parent.replace("3 signals, 0 late", "3 signals, 1 late")),
            ),
            ("parent unfinished", bad(parent.replace(SNAP_FIN, ""))),
            (
                "other simulator",
                bad(parent.replace(&"a".repeat(40), &"b".repeat(40))),
            ),
            (
                "other time",
                bad(parent.replace("at 1.400000 s", "at 1.300000 s")),
            ),
            (
                "other size",
                SnapshotOrigin {
                    snapshot_len: 1235,
                    ..o.clone()
                },
            ),
        ]
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn snapshot_runs_count_only_with_a_verified_origin() {
        let (parent, child, o) = snapshot_runs();
        let tok = check_snapshot_origin(&child, &o, known()).unwrap();
        assert!(tok.starts_with(&"f".repeat(64)));
        assert_eq!(
            parse_sim_log(&child).0.as_deref(),
            Some("exact-from-snapshot")
        );
        assert_eq!(parse_sim_log_with(&child, true).0.as_deref(), Some("exact"));
        for (why, b) in bad_origins(&parent, &o) {
            assert!(check_snapshot_origin(&child, &b, known()).is_err(), "{why}");
        }
        assert!(
            check_snapshot_origin(&parent, &o, known()).is_err(),
            "not a snapshot run"
        );
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn snapshot_origin_is_recorded_by_the_attestation() {
        let (_, child, o) = snapshot_runs();
        let tok = check_snapshot_origin(&child, &o, known()).unwrap();
        // attest-timing records the origin
        let runs = tmp("snaporigin");
        record_run(&runs, &pending_run()).unwrap();
        assert!(
            attest_timing(&ev(&runs), &timing("k", &child), &any_sim).is_err(),
            "no origin"
        );
        record_run(&runs, &pending_run()).unwrap();
        let a = attest_timing(
            &ev(&runs),
            &TimingAttestation {
                origin: Some(&o),
                ..timing("k", &child)
            },
            &any_sim,
        )
        .unwrap();
        assert_eq!(
            (a.late_calls, a.snap.as_deref()),
            (Some(0), Some(tok.as_str()))
        );
        assert_eq!(SimRun::parse(&a.line()).unwrap(), a);
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn sweep_cut_from_a_verified_snapshot() {
        let (parent, child, o) = snapshot_runs();
        let tok = check_snapshot_origin(&child, &o, known()).unwrap();
        let runs = tmp("snapsweep");
        let plan = vec!["before-cmd:2".to_string()];
        let cut = |origin| SweepCut {
            origin,
            ..sweep_cut(&plan[0], vec![child.clone(), parent.clone()])
        };
        let r = full_sweep(&runs, "k", (&plan, &[cut(Some(o.clone()))])).unwrap();
        assert_eq!(
            (r.timing.as_str(), r.snap.as_deref()),
            ("exact", Some(tok.as_str()))
        );
        let r = full_sweep(&runs, "k", (&plan, &[cut(None)])).unwrap();
        assert_eq!(r.timing, "mixed", "a snapshot without origin is not exact");
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn absorbed_link_anomalies_fail_evidence() {
        let p = synth_package(0x0381_0000, 7);
        let plan = cut_plan(&p, false);
        let runs = tmp("anom");
        let mk = |target: &str, cuts, anomalies| SimRun {
            key: p.sha256_hex(),
            target: target.into(),
            cuts,
            bricks: 0,
            ok: true,
            timing: TIMING_EXACT.into(),
            late_calls: Some(0),
            sim_fast: false,
            plan: Some(format!("{PLAN_FULL}:{}", plan_digest(&plan))),
            sim: test_sim(),
            reduced_inspect: false,
            snap: None,
            anomalies,
            nodsp: None,
            allowed: None,
            keys_ignored: 0,
            records: None,
            host: None,
            options: None,
            programs: None,
            client: Some(crate::identity::token()),
        };
        let rule = SweepRule::Full(plan.clone());
        record_run(&runs, &mk(RUN_USBIP_REFERENCE, 5, None)).unwrap();
        for a in [Some(1), None] {
            record_run(&runs, &mk(RUN_USBIP_EXTERNAL, 0, a)).unwrap();
            record_run(&runs, &mk(RUN_FIRMWARE_SWEEP, plan.len(), a)).unwrap();
            assert_eq!(
                ev(&runs).missing_runs(&p.sha256_hex(), &rule).len(),
                2,
                "{a:?}"
            );
        }
        record_run(&runs, &mk(RUN_USBIP_EXTERNAL, 0, Some(0))).unwrap();
        record_run(&runs, &mk(RUN_FIRMWARE_SWEEP, plan.len(), Some(0))).unwrap();
        assert!(ev(&runs).missing_runs(&p.sha256_hex(), &rule).is_empty());
        // a sweep sums its cuts; one cut without a count makes it unknown
        let log = format!(
            "simulator commit: {}\nrom: host boot ROM (not modelled) reads=1 writes=0 first_read=0.020000:M4:0x10400000 first_write=- last_read=0.020000:M4:0x10400000\nrom_read: master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 count=1 first=0.020000 last=0.020000\nrom_sites=1 end\nident: reads=0 unsupported=0 first_unsupported=-\nident_sites=0 end\ntiming mode: exact (x)\ntiming: 1 synchronous calls, 0 late \
             (max 0.0 ns); 1 signals, 0 late (max 0.0 ns)\n",
            "c".repeat(40)
        );
        let small = vec!["before-cmd:2".to_string(), "before-cmd:4".to_string()];
        let cut = |d: &str, anomalies| SweepCut {
            desc: d.into(),
            recovered: true,
            logs: vec![log.clone(), log.clone()],
            sim_fast: false,
            reduced_inspect: false,
            origin: None,
            anomalies,
            untouched: Some(0),
            no_dsp: false,
            keys_ignored: false,
            client: Some(crate::identity::token()),
        };
        let sw = |a, b| {
            full_sweep(
                &runs,
                "k",
                (&small, &[cut(&small[0], a), cut(&small[1], b)]),
            )
            .unwrap()
            .anomalies
        };
        assert_eq!(sw(Some(1), Some(2)), Some(3));
        assert_eq!(sw(Some(0), None), None);
        // the untouched-partition check is required; a stray write fails the cut
        let with_u = |u| SweepCut {
            untouched: u,
            ..cut(&small[0], Some(0))
        };
        let att = |u| full_sweep(&runs, "k", (&small[..1], &[with_u(u)]));
        assert!(att(None).unwrap_err().contains("untouched"));
        let r = att(Some(1)).unwrap();
        assert!(!r.ok && r.bricks == 1, "{}", r.line());
        assert!(att(Some(0)).unwrap().ok);
        let _ = fs::remove_file(&runs);
    }

    /// Our firmware on the unit (baseline), the vendor's host image in the package: a synthetic
    /// stand-in, named in the known-sites file (returned).
    fn vendor_host_fixture() -> (Package, Package, Known) {
        let ours = synth_package(0x0380_0000, 7);
        let vendor = synth_package(0x0381_0000, 7);
        let img = &vendor.archive.record(0).unwrap().image;
        let known = known_image(1, &host_sha256(img));
        (ours, vendor, known)
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn unknown_vendor_host_is_not_installable() {
        let (_, vendor, _) = vendor_host_fixture();
        let runs = tmp("field-unlisted");
        // another image in the file, and no file at all
        for known in [known(), &Known::default()] {
            let unlisted = Evidence { path: &runs, known };
            let m = unlisted.missing_host(&vendor, true);
            assert!(
                m.iter()
                    .any(|x| x.contains("not a vendor host image of the known-sites file")),
                "{m:?}"
            );
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn known_vendor_host_needs_field_evidence_and_owner() {
        let (ours, vendor, known) = vendor_host_fixture();
        let img = &vendor.archive.record(0).unwrap().image;
        let runs = tmp("field");
        // on the list, no field evidence yet, no owner decision
        let listed = Evidence {
            path: &runs,
            known: &known,
        };
        let m = listed.missing_host(&vendor, false);
        assert!(m.iter().any(|x| x.contains("no field evidence")), "{m:?}");
        assert!(m.iter().any(|x| x.contains("owner")), "{m:?}");
        // field evidence: only for listed images, one-token source
        let our_img = &ours.archive.record(0).unwrap().image;
        assert!(listed.record_field_update(our_img, "x").is_err());
        assert!(listed.record_field_update(img, "two words").is_err());
        let r = listed
            .record_field_update(img, "notes/update.md#capture-1")
            .unwrap();
        assert_eq!(
            (r.target.as_str(), r.key.as_str()),
            (RUN_VENDOR_FIELD, host_sha256(img).as_str())
        );
        assert_eq!(SimRun::parse(&r.line()).unwrap(), r);
        // with it, only the owner's decision is missing; with that, nothing
        let m = listed.missing_host(&vendor, false);
        assert!(
            !m.is_empty() && m.iter().all(|x| x.contains("owner")),
            "{m:?}"
        );
        assert!(listed.missing_host(&vendor, true).is_empty());
        let _ = fs::remove_file(&runs);
    }

    /// A subset of a stand-in vendor package, the package, and a known-sites file that
    /// names the package.
    fn subset_fixture() -> (Package, Package, Known) {
        let b = synth_package(0x0380_0000, 7);
        let p = keep(&b, &[2, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15]);
        let known = known_image(2, &b.sha256_hex());
        (p, b, known)
    }

    fn keep(b: &Package, idx: &[u32]) -> Package {
        let recs = idx.iter().map(|i| b.archive.record(*i).unwrap().clone());
        Package::new(hxpkg::Archive::new(recs.collect()))
    }

    /// Every run a subset needs: the reference sweep, the exact full run, the 15-cut sweep of
    /// the vendor's update mode, and (last) the log-cut sweep of the subset itself.
    fn subset_runs(p: &Package, b: &Package, known: &Known) -> [SimRun; 4] {
        let vend = SimRun {
            sim: sim_with(known),
            ..vendor_sweep(b)
        };
        let own = |target: &str, cuts, plan: Option<String>| SimRun {
            key: p.sha256_hex(),
            target: target.into(),
            cuts,
            plan,
            ..vend.clone()
        };
        [
            own(RUN_USBIP_REFERENCE, 9, None),
            own(RUN_USBIP_EXTERNAL, 0, None),
            vend.clone(),
            own(RUN_FIRMWARE_SWEEP, 1700, Some(format!("{PLAN_LOGCUT}:d"))),
        ]
    }

    fn write_runs(path: &Path, runs: &[SimRun]) {
        let _ = fs::remove_file(path);
        for r in runs {
            record_run(path, r).unwrap();
        }
    }

    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-507
    #[test]
    fn a_subset_with_every_condition_is_accepted() {
        let (p, b, known) = subset_fixture();
        let runs = tmp("subset-ok");
        write_runs(&runs, &subset_runs(&p, &b, &known));
        let r = req_with(&p, &b, (&runs, &known));
        assert_eq!(qualifies(&r), Vec::<String>::new());
        // complete packages have no subset conditions
        assert!(missing_subset(&req_with(&b, &b, (&runs, &known))).is_none());
        // a file that does not name the package, or no file
        for other in [known_image(2, &"3".repeat(64)), Known::default()] {
            let no = qualifies(&req_with(&p, &b, (&runs, &other))).join("\n");
            assert!(no.contains("not a complete vendor package"), "{no}");
            assert!(no.contains("simulator only"), "{no}");
        }
        let _ = fs::remove_file(&runs);
    }

    /// Each run removed or weakened on its own: still the hard error.
    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn a_subset_needs_its_own_logcut_sweep() {
        let (p, b, known) = subset_fixture();
        let runs = tmp("subset-sweep");
        let good = subset_runs(&p, &b, &known);
        let [reference, full, vend, own] = &good;
        let base = [reference.clone(), full.clone(), vend.clone()];
        let refused = |own: Option<SimRun>, why: &str| {
            write_runs(&runs, &[&base[..], own.as_slice()].concat());
            let no = qualifies(&req_with(&p, &b, (&runs, &known))).join("\n");
            assert!(no.contains("no accepted log-cut sweep"), "{why}: {no}");
            assert!(no.contains("subset package: simulator only"), "{why}: {no}");
        };
        // only the older 15-cut sweep, under its own key and under the subset's
        refused(None, "none");
        let with = |f: &dyn Fn(&mut SimRun)| {
            let mut r = own.clone();
            f(&mut r);
            Some(r)
        };
        let rep = Some(format!("{PLAN_VENDOR}:d"));
        refused(with(&|r| r.plan.clone_from(&rep)), "15-cut plan");
        refused(with(&|r| r.key = b.sha256_hex()), "another archive");
        refused(with(&|r| r.key.clone_from(&vend.key)), "host key");
        refused(with(&|r| r.target = RUN_VENDOR_SWEEP.into()), "vendor kind");
        refused(with(&|r| r.bricks = 1), "a brick");
        refused(with(&|r| r.ok = false), "failed");
        refused(with(&|r| r.cuts = 0), "no cuts");
        refused(with(&|r| r.late_calls = Some(1)), "late calls");
        refused(with(&|r| r.timing = "unknown".into()), "timing");
        refused(with(&|r| r.sim = None), "simulator");
        refused(with(&|r| r.anomalies = Some(1)), "anomalies");
        refused(with(&|r| r.client = None), "client not named");
        let other = Some(format!("c0ffee/ab12/{}", "0".repeat(64)));
        refused(with(&|r| r.client.clone_from(&other)), "another client");
        // the other runs stay necessary
        for i in 0..3 {
            let mut some = good.to_vec();
            some.remove(i);
            write_runs(&runs, &some);
            let no = qualifies(&req_with(&p, &b, (&runs, &known)));
            assert_eq!(no.len(), 1, "{i}: {no:?}");
        }
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-507
    #[test]
    fn a_subset_needs_the_vendor_baseline() {
        let (p, b, known) = subset_fixture();
        let runs = tmp("subset-base");
        write_runs(&runs, &subset_runs(&p, &b, &known));
        // no baseline
        let none = Request {
            baseline: None,
            unit_panel_version: Some(7),
            ..req_with(&p, &b, (&runs, &known))
        };
        let no = qualifies(&none).join("\n");
        assert!(no.contains("not a complete vendor package"), "{no}");
        assert!(no.contains("simulator only"), "{no}");
        // an incomplete one, even if listed
        let part = keep(&b, &(0..15).collect::<Vec<_>>());
        let sha = part.sha256_hex();
        let listed = known_image(2, &sha);
        let no = qualifies(&req_with(&p, &part, (&runs, &listed))).join("\n");
        assert!(no.contains("complete, valid 16-record package"), "{no}");
        assert!(no.contains("simulator only"), "{no}");
        // complete, the same records in the subset, but not the vendor's package
        let mut other = b.clone();
        let r9 = other.archive.record_mut(9).unwrap();
        r9.image[0] ^= 1;
        r9.refresh().unwrap();
        other.commit();
        let no = qualifies(&req_with(&p, &other, (&runs, &known)));
        assert!(no[0].contains("not a complete vendor package"), "{no:?}");
        assert!(
            no[1..].iter().all(|m| m.contains("simulator only")),
            "{no:?}"
        );
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-507
    #[test]
    fn a_subset_needs_the_baselines_records_in_order() {
        let (p, b, known) = subset_fixture();
        let runs = tmp("subset-recs");
        // one byte of one record differs
        let mut q = p.clone();
        let r7 = q.archive.record_mut(7).unwrap();
        r7.image[0] ^= 1;
        r7.refresh().unwrap();
        q.commit();
        write_runs(&runs, &subset_runs(&q, &b, &known));
        let no = qualifies(&req_with(&q, &b, (&runs, &known)));
        assert!(
            no[0].contains("records [7] are not byte-identical"),
            "{no:?}"
        );
        assert!(
            no[1..].iter().all(|m| m.contains("simulator only")),
            "{no:?}"
        );
        // not ascending, and a record twice
        for idx in [&[4, 2, 5][..], &[2, 4, 4]] {
            let q = keep(&b, idx);
            write_runs(&runs, &subset_runs(&q, &b, &known));
            let no = qualifies(&req_with(&q, &b, (&runs, &known))).join("\n");
            assert!(no.contains("indices do not ascend"), "{no}");
            assert!(no.contains("lint: error[structure]"), "{no}");
        }
        // another version than the partitions it leaves alone
        let newer = synth_package(0x0381_0000, 7);
        let q = keep(&newer, &[2, 4]);
        write_runs(&runs, &subset_runs(&q, &b, &known));
        let no = qualifies(&req_with(&q, &b, (&runs, &known))).join("\n");
        assert!(no.contains("mixed versions"), "{no}");
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn cut_plan_contents() {
        let p = synth_package(0x0381_0000, 7);
        let plan = cut_plan(&p, false);
        for c in [2, 4, 5, 6, 7, 9, 10] {
            assert!(plan.contains(&format!("before-cmd:{c}")), "cmd {c}");
        }
        assert!(plan.contains(&"abort:2:0".to_string()));
        for i in 2..16 {
            assert!(plan.contains(&format!("inside:{i}:0")), "record {i}");
            assert!(!plan
                .iter()
                .any(|d| d.starts_with("inside:0:") || d.starts_with("inside:1:")));
        }
        // size: 7 command cuts, the abort, first and last chunk of every record written (2..15),
        // and up to RANDOM_CUTS middle chunks, counted at the client's chunk size
        let expect = |p: &Package| {
            let n: Vec<usize> = (2..16)
                .map(|i| {
                    crate::proto::chunks(p.archive.record(i).unwrap(), plan_chunk_words()).len()
                })
                .collect();
            let firsts_lasts: usize = n.iter().map(|&c| if c > 1 { 2 } else { 1 }).sum();
            let middles: usize = n.iter().map(|&c| c.saturating_sub(2)).sum();
            7 + 1 + firsts_lasts + middles.min(RANDOM_CUTS)
        };
        assert_eq!(plan.len(), expect(&p));
        assert_eq!(plan, cut_plan(&p, false), "deterministic");
        let with_host = cut_plan(&p, true);
        assert!(with_host.contains(&"inside:0:0".to_string()));
        // a big package gets RANDOM_CUTS extra chunk cuts
        let big = crate::testpkg::synth_package_sized(0x0381_0000, 7, 0x80000);
        let bp = cut_plan(&big, false);
        assert_eq!(bp.len(), expect(&big));
        // 13 large records with a first and a last chunk, the small panel record 3 with one
        assert_eq!(bp.len(), 7 + 1 + 13 * 2 + 1 + RANDOM_CUTS);
        let mut d = bp.clone();
        d.sort();
        d.dedup();
        assert_eq!(d.len(), bp.len(), "no duplicate cuts");
    }

    // TRLC-LINKS: REQ-SDK-051, REQ-SDK-053, REQ-SDK-054, REQ-SDK-514
    #[test]
    fn flags_pid_panel_record3() {
        let p = synth_package(0x0381_0000, 8);
        let b = synth_package(0x0380_0000, 7);
        let runs = tmp("flags");
        let mut r = req(&p, &b, &runs);
        r.risk_flag = false;
        r.log_file = false;
        r.unit = Identity::MakerOld;
        let no = qualifies(&r).join("\n");
        for want in [
            "risks",
            "log file",
            "before 2.82",
            "panel-version",
            "record3",
        ] {
            assert!(no.contains(want), "{want} missing in {no}");
        }
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-051
    #[test]
    fn confirmation_phrase_exact() {
        let p = synth_package(0x0380_0000, 7);
        let ph = phrase(&p);
        assert!(confirm(&p, format!("{ph}\n").as_bytes(), Vec::new()));
        assert!(!confirm(&p, b"yes\n".as_slice(), Vec::new()));
        assert!(!confirm(
            &p,
            format!("{} \n", ph.to_lowercase()).as_bytes(),
            Vec::new()
        ));
        assert!(!confirm(&p, b"".as_slice(), Vec::new()));
    }

    // TRLC-LINKS: REQ-SDK-051
    #[test]
    fn no_confirmation_without_the_full_warning() {
        let p = synth_package(0x0380_0000, 7);
        let typed = format!("{}\n", phrase(&p));
        let mut out = Vec::new();
        assert!(confirm(&p, typed.as_bytes(), &mut out));
        let out = String::from_utf8(out).unwrap();
        let (before, _) = out.split_once("Type `WRITE").unwrap();
        assert!(before.starts_with(crate::recovery::WARNING), "{before}");
        // a terminal that takes all but the last byte of the question: not shown, not confirmed
        let mut short = vec![0u8; out.len() - 1];
        assert!(!confirm(&p, typed.as_bytes(), short.as_mut_slice()));
        // the only other authorization cannot write
        assert!(!Authorization::read_only().can_write());
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn run_line_roundtrip() {
        let r = SimRun {
            key: "ab".into(),
            target: "simulator".into(),
            cuts: 3,
            bricks: 0,
            ok: true,
            timing: "n/a".into(),
            late_calls: None,
            sim_fast: false,
            plan: None,
            sim: test_sim(),
            reduced_inspect: false,
            snap: None,
            anomalies: Some(0),
            nodsp: None,
            allowed: None,
            keys_ignored: 0,
            records: None,
            host: None,
            options: None,
            programs: None,
            client: Some("c0ffee/ab12".into()),
        };
        assert!(r.line().ends_with(" client=c0ffee/ab12"));
        assert_eq!(SimRun::parse(&r.line()), Some(r));
    }

    /// The example known-sites file with `b` and its host image as the maker's.
    fn known_of(b: &Package) -> Known {
        let host = host_sha256(&b.archive.records[0].image);
        let text = known::EXAMPLE
            .replace(&"1".repeat(64), &host)
            .replace(&"2".repeat(64), &b.sha256_hex());
        Known::parse(&text).unwrap()
    }

    /// The maker's package `b`, the image of ours for its record 0, and a known-sites file that names
    /// the package and its host image.
    fn rescue_fixture() -> (Package, Vec<u8>, Known) {
        let b = synth_package(0x0380_0000, 7);
        let mut img = b.archive.records[0].image.clone();
        img[0x18..0x1c].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        hxpkg::images::fix_host(&mut img);
        let b = with_host_image(&b, &img);
        let ours = crate::testpkg::with_rescue_stand_in(&b);
        let known = known_of(&b);
        (b, ours.archive.records[0].image.clone(), known)
    }

    /// `b` with `img` in record 0 only: what the unit holds after the install.
    fn with_record0(b: &Package, img: &[u8]) -> Package {
        with_record(b, 0, img.to_vec())
    }

    fn owned<'a>(p: &'a Package, b: &'a Package, at: (&'a Path, &'a Known)) -> Request<'a> {
        Request {
            owner_host_install: true,
            ..req_with(p, b, at)
        }
    }

    fn named(key: &str, target: &str, records: &[u32], cuts: usize) -> SimRun {
        SimRun {
            records: Some(records.to_vec()),
            cuts,
            ..run_of(key, target)
        }
    }

    /// Every run that can be recorded for the install of `p` (record 0 alone) over `b`; the sweep of the
    /// install first, the one with the cuts undone second.
    fn install_runs(p: &Package, b: &Package, known: &Known) -> Vec<SimRun> {
        let sha = p.sha256_hex();
        let key = host_sha256(&p.archive.records[0].image);
        let plan = Some(format!("{PLAN_LOGCUT}:d"));
        let sweep = |key: &str, target| SimRun {
            plan: plan.clone(),
            ..named(key, target, &[0], 40)
        };
        [
            SimRun {
                host: Some(host_sha256(&b.archive.records[0].image)),
                ..sweep(&sha, RUN_INSTALL_SWEEP)
            },
            SimRun {
                host: Some(host_sha256(&b.archive.records[0].image)),
                ..sweep(&sha, RUN_INSTALL_UNDO_SWEEP)
            },
            named(&sha, RUN_USBIP_EXTERNAL, &[0], 0),
            named(&sha, RUN_USBIP_REFERENCE, &[0], 5),
            sweep(&sha, RUN_FIRMWARE_SWEEP),
            sweep(&key, RUN_SERVICE_SWEEP),
            named(&key, RUN_SERVICE_FULL, &[0], 0),
            vendor_sweep(b),
        ]
        .map(|r| SimRun {
            sim: sim_with(known),
            ..r
        })
        .to_vec()
    }

    /// The rescue package stays refused for a unit with every run, option and entry there is.
    // TRLC-LINKS: REQ-SDK-517, REQ-SDK-052
    #[test]
    fn the_rescue_package_is_refused_whatever_there_is() {
        let (b, img, known) = rescue_fixture();
        let p = part(&with_record0(&b, &img), 0..1);
        let runs = tmp("rescue-install");
        let listed = known_image(2, &p.sha256_hex());
        write_runs(&runs, &install_runs(&p, &b, &known));
        for known in [&known, &listed] {
            for unit in [Identity::Maker, Identity::OwnUpdate, Identity::Rescue] {
                let r = Request {
                    unit,
                    force_record3: true,
                    ..owned(&p, &b, (&runs, known))
                };
                let no = check(&r);
                assert!(no[0].contains("records [0] carry the mark"), "{no:?}");
                let typed = format!("{}\n", phrase(&p));
                assert!(authorize(&r, typed.as_bytes(), Vec::new()).is_err());
            }
        }
        // ours in all but the mark is not the maker's either
        let mut odd = b.archive.records[0].image.clone();
        odd[0x70] ^= 1;
        hxpkg::images::fix_host(&mut odd);
        let q = part(&with_record0(&b, &odd), 0..1);
        let no = check(&owned(&q, &b, (&runs, &known)));
        assert!(no[0].contains("records [0] differ"), "{no:?}");
        let _ = fs::remove_file(&runs);
    }

    /// The install's own evidence: a sweep by the firmware that the baseline has, of record 0.
    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn the_install_needs_a_sweep_written_by_the_vendor_firmware() {
        let (b, img, known) = rescue_fixture();
        let p = part(&with_record0(&b, &img), 0..1);
        let runs = tmp("install-sweep");
        let all = install_runs(&p, &b, &known);
        let at = |v: &[SimRun]| {
            write_runs(&runs, v);
            missing_install(&owned(&p, &b, (&runs, &known)))
        };
        assert_eq!(at(&all), Vec::<String>::new());
        type Change = fn(&mut SimRun);
        let sweep: [(&str, Change); 12] = [
            ("other writer", |x| x.host = Some("ab".into())),
            ("no writer", |x| x.host = None),
            ("records not named", |x| x.records = None),
            ("other records", |x| x.records = Some(vec![0, 1])),
            ("other archive", |x| x.key = "ab".into()),
            ("other target", |x| x.target = RUN_FIRMWARE_SWEEP.into()),
            ("a self-update", |x| x.target = RUN_SELF_UPDATE_SWEEP.into()),
            ("a brick", |x| x.bricks = 1),
            ("no cuts", |x| x.cuts = 0),
            ("not the log-cut plan", |x| x.plan = Some("full:ab".into())),
            ("late calls", |x| x.late_calls = Some(1)),
            ("other client", |x| x.client = Some("a/b/c".into())),
        ];
        for (what, f) in sweep {
            for (k, option) in [(0, "VENDOR --plan"), (1, "VENDOR --undone --plan")] {
                let mut v = all.clone();
                f(&mut v[k]);
                let no = at(&v);
                let one = no.len() == 1 && no[0].contains(option);
                assert!(one, "{what}: {no:?}");
            }
        }
        for records in [None, Some(vec![2])] {
            let mut v = all.clone();
            v[2].records = records;
            let no = at(&v);
            assert!(
                no.len() == 1 && no[0].contains("names record 0 as written"),
                "{no:?}"
            );
        }
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn record_1_must_be_the_vendors() {
        let (b, img, known) = rescue_fixture();
        let runs = tmp("rescue-r1");
        let _ = fs::remove_file(&runs);
        let rule = |p: &Package| foreign_record1(&owned(p, &b, (&runs, &known)));
        assert_eq!(rule(&b), None);
        assert_eq!(rule(&part(&b, 2..4)), None);
        assert!(rule(&with_record(&b, 1, img)).is_some());
        let mut odd = b.archive.records[1].image.clone();
        odd[0x70] ^= 1;
        hxpkg::images::fix_host(&mut odd);
        assert!(rule(&with_record(&b, 1, odd)).is_some());
    }

    // TRLC-LINKS: REQ-SDK-051, REQ-SDK-507
    #[test]
    fn a_write_of_nothing_is_refused() {
        let (b, _, known) = rescue_fixture();
        let runs = tmp("rescue-nothing");
        let _ = fs::remove_file(&runs);
        for idx in [0..1, 1..2, 0..2, 0..0] {
            let p = part(&b, idx);
            let no = check(&req_with(&p, &b, (&runs, &known))).join("\n");
            assert!(no.contains("nothing would be written"), "{no}");
        }
        // the whole package leaves the host copies out, and says so
        let plan = write_plan(&req_with(&b, &b, (&runs, &known))).join("\n");
        assert!(plan.contains("NOT write partitions [0, 1]"), "{plan}");
        assert!(plan.contains("that image STAYS"), "{plan}");
        let plan = write_plan(&owned(&b, &b, (&runs, &known))).join("\n");
        assert!(plan.contains("damaged host copy"), "{plan}");
    }

    /// The runs behind the way back of a unit that runs `img`, a host image of ours, to `b`.
    fn way_back_runs(b: &Package, img: &[u8], known: &Known) -> Vec<SimRun> {
        let sha = b.sha256_hex();
        let order: Vec<u32> = (2..16).chain([0, 1]).collect();
        [
            run_of(&host_sha256(&b.archive.records[0].image), RUN_VENDOR_FIELD),
            named(&sha, RUN_RESCUE_REFERENCE, &order, 5),
            named(&sha, RUN_USBIP_REFERENCE, &order, 5),
            named(&sha, RUN_USBIP_EXTERNAL, &order, 0),
            SimRun {
                plan: Some(format!("{PLAN_LOGCUT}:d")),
                host: Some(host_sha256(img)),
                ..named(&sha, RUN_WAY_BACK_SWEEP, &order, 40)
            },
        ]
        .map(|r| SimRun {
            sim: sim_with(known),
            ..r
        })
        .to_vec()
    }

    /// Cuts of the data records while the maker's firmware wrote them say nothing about what an
    /// image of ours writes, nor about records 0/1.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-525, REQ-SDK-550
    #[test]
    fn a_sweep_by_the_makers_firmware_shows_no_way_back() {
        let (b, img, known) = rescue_fixture();
        let holds = with_record0(&b, &img);
        let runs = tmp("way-back-by-maker");
        let whole = way_back_runs(&b, &img, &known);
        let (sweep, others) = whole.split_last().unwrap();
        // the other sweeps of our images: with the same archive, writer and records none stands for it
        let as_target = |target: &str| SimRun {
            target: target.into(),
            ..sweep.clone()
        };
        let by_maker = SimRun {
            records: None,
            host: None,
            ..as_target(RUN_FIRMWARE_SWEEP)
        };
        let ours = [
            RUN_MAKER_WAY_BACK_SWEEP,
            RUN_SELF_UPDATE_SWEEP,
            RUN_INSTALL_SWEEP,
            RUN_INSTALL_UNDO_SWEEP,
        ];
        let not_it: Vec<SimRun> = ours.map(as_target).into_iter().chain([by_maker]).collect();
        write_runs(&runs, &[others, &not_it].concat());
        for (unit, base) in [
            (Identity::Rescue, None),
            (Identity::Rescue, Some(&b)),
            (Identity::OwnUpdate, Some(&holds)),
        ] {
            let r = Request {
                unit,
                baseline: base,
                ..owned(&b, &b, (&runs, &known))
            };
            let no = check(&r);
            assert!(
                no.len() == 1 && no[0].contains("image of this project wrote"),
                "{unit:?}: {no:?}"
            );
        }
        let _ = fs::remove_file(&runs);
    }

    /// A way back whose writer the known-sites file names as the maker's image shows nothing about ours, whatever
    /// the line claims.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-525, REQ-SDK-550
    #[test]
    fn a_way_back_written_by_the_makers_image_does_not_count() {
        let (b, img, known) = rescue_fixture();
        let runs = tmp("way-back-host");
        let whole = way_back_runs(&b, &img, &known);
        let r = Request {
            unit: Identity::Rescue,
            baseline: None,
            ..owned(&b, &b, (&runs, &known))
        };
        write_runs(&runs, &whole);
        assert_eq!(check(&r), Vec::<String>::new());
        let maker = host_sha256(&b.archive.records[0].image);
        assert!(known.vendor_host(&maker).is_some());
        let mut v = whole;
        v.last_mut().unwrap().host = Some(maker);
        write_runs(&runs, &v);
        let no = check(&r);
        assert!(
            no.len() == 1 && no[0].contains("image of this project wrote"),
            "{no:?}"
        );
        let _ = fs::remove_file(&runs);
    }

    /// A unit in our update mode: the maker's whole package, with the package it runs as the
    /// baseline, and runs in the order for such a unit. Each condition is necessary.
    // TRLC-LINKS: REQ-SDK-051, REQ-SDK-052, REQ-SDK-525
    #[test]
    fn our_unit_takes_the_makers_whole_package_only() {
        let (b, img, known) = rescue_fixture();
        let holds = with_record0(&b, &img);
        let runs = tmp("own-unit");
        let all = way_back_runs(&b, &img, &known);
        let own = |p, base| Request {
            unit: Identity::OwnUpdate,
            ..owned(p, base, (&runs, &known))
        };
        write_runs(&runs, &all);
        let r = own(&b, &holds);
        assert_eq!(check(&r), Vec::<String>::new());
        let mut shown = Vec::new();
        let typed = format!("{}\n", phrase(&b));
        let a = authorize(&r, typed.as_bytes(), &mut shown).unwrap();
        assert_eq!(a.host_records(), HostRecords::Write);
        assert!(a.for_unit(Identity::OwnUpdate) && !a.for_unit(Identity::Maker));
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains("will write records [0, 1, 2,"), "{shown}");
        assert!(
            shown.contains("this project's own host firmware"),
            "{shown}"
        );
        for i in 0..all.len() {
            let mut some = all.clone();
            some.remove(i);
            write_runs(&runs, &some);
            assert!(!check(&r).is_empty(), "without run {i}");
        }
        // the maker's order does not count for it
        for i in [1, 3] {
            let mut v = all.clone();
            v[i].records = Some((2..16).chain([1, 0]).collect());
            write_runs(&runs, &v);
            assert_eq!(check(&r).len(), 1, "run {i}");
        }
        write_runs(&runs, &all);
        let refused = |r: Request, want: &str| {
            let no = check(&r).join("\n");
            assert!(no.contains(want), "{want}: {no}");
        };
        refused(
            own(&b, &b),
            "--baseline has to be the package of this project",
        );
        // the sweep of the way back: all of it, written by the image that the unit runs
        type Change = fn(&mut SimRun);
        let sweep: [(&str, Change); 9] = [
            ("another image of ours", |x| x.host = Some("ab".into())),
            ("no writer", |x| x.host = None),
            ("records not named", |x| x.records = None),
            ("data records alone", |x| {
                x.records = Some((2..16).collect());
            }),
            ("another order", |x| {
                x.records = Some((2..16).chain([1, 0]).collect());
            }),
            ("a brick", |x| x.bricks = 1),
            ("no cuts", |x| x.cuts = 0),
            ("not the log-cut plan", |x| x.plan = Some("full:ab".into())),
            ("late calls", |x| x.late_calls = Some(1)),
        ];
        for (k, (what, f)) in sweep.into_iter().enumerate() {
            let mut v = all.clone();
            f(v.last_mut().unwrap());
            write_runs(&runs, &v);
            assert_eq!(check(&r).len(), 1, "{what}");
            // the rescue image: any one of ours, whatever the baseline names
            for baseline in [None, Some(&b), Some(&holds)] {
                let r = Request {
                    unit: Identity::Rescue,
                    baseline,
                    ..r
                };
                assert_eq!(check(&r).len(), usize::from(k != 0), "{what}");
            }
        }
        write_runs(&runs, &all);
        // the rescue image: the maker's package alone, as its own baseline, or the package it is in
        let alone = Request {
            unit: Identity::Rescue,
            baseline: None,
            ..own(&b, &b)
        };
        for baseline in [None, Some(&b), Some(&holds)] {
            let r = Request { baseline, ..alone };
            assert_eq!(check(&r), Vec::<String>::new());
            let typed = format!("{}\n", phrase(&b));
            let a = authorize(&r, typed.as_bytes(), Vec::new()).unwrap();
            assert_eq!(a.host_records(), HostRecords::Write);
            assert!(a.for_unit(Identity::Rescue) && !a.for_unit(Identity::OwnUpdate));
        }
        for i in 0..all.len() {
            let mut some = all.clone();
            some.remove(i);
            write_runs(&runs, &some);
            assert!(!check(&alone).is_empty(), "without run {i}");
        }
        write_runs(&runs, &all);
        let stranger = synth_package(0x0390_0000, 7);
        refused(
            Request {
                baseline: Some(&stranger),
                ..alone
            },
            "leave --baseline out",
        );
        for pkg in [&stranger, &holds, &part(&b, 2..4)] {
            refused(Request { pkg, ..alone }, "only the maker's whole package");
        }
        let undecided = Request {
            owner_host_install: false,
            ..alone
        };
        refused(undecided, "owner's explicit decision");
        let undecided = Request {
            owner_host_install: false,
            ..own(&b, &holds)
        };
        refused(undecided, "owner's explicit decision");
        let others = [
            holds.clone(),
            part(&b, 0..1),
            part(&b, 1..2),
            part(&b, 2..4),
        ];
        for p in &others {
            refused(own(p, &holds), "only the maker's whole package");
        }
        let _ = fs::remove_file(&runs);
    }

    // TRLC-LINKS: REQ-SDK-051, REQ-SDK-514
    #[test]
    fn a_read_only_authorization_opens_the_known_kinds() {
        let a = Authorization::read_only();
        for known in [Identity::Maker, Identity::OwnUpdate, Identity::Rescue] {
            assert!(a.for_unit(known), "{known:?}");
        }
        for other in [Identity::MakerOld, Identity::Own, Identity::Unclear] {
            assert!(!a.for_unit(other), "{other:?}");
        }
    }

    /// Lines of older clients have neither word; a broken list refuses the whole line.
    // TRLC-LINKS: REQ-SDK-052
    #[test]
    fn a_run_line_without_records_names_none() {
        let r = run_of("k", RUN_USBIP_EXTERNAL);
        assert!(!r.line().contains("records=") && !r.line().contains("host="));
        assert_eq!(SimRun::parse(&r.line()), Some(r.clone()));
        let named = SimRun {
            records: Some(vec![0]),
            ..r
        };
        assert!(named.line().contains(" records=0 "));
        for broken in ["records=0,x", "records="] {
            let l = named.line().replace("records=0", broken);
            assert_eq!(SimRun::parse(&l), None);
        }
    }

    // TRLC-LINKS: REQ-SDK-051, REQ-SDK-052
    #[test]
    fn the_owner_can_accept_an_unfinished_sweep_of_a_vendor_subset() {
        let (p, b, known) = subset_fixture();
        let runs = tmp("subset-owner");
        let [reference, full, _, own] = subset_runs(&p, &b, &known);
        let base = [reference, full];
        let accept = SimRun {
            target: OWNER_ACCEPTS_PARTIAL.into(),
            cuts: 5,
            plan: Some("partial-logcut:5/9".into()),
            timing: "n/a".into(),
            late_calls: None,
            sim: None,
            ..own.clone()
        };
        let refusals = |lines: &[SimRun]| {
            write_runs(&runs, lines);
            qualifies(&req_with(&p, &b, (&runs, &known)))
        };
        assert!(refusals(&[&base[..], std::slice::from_ref(&accept)].concat()).is_empty());
        let note = acceptance_note(&req_with(&p, &b, (&runs, &known))).unwrap();
        assert!(
            note.contains("NOT finished (5 cuts judged, partial-logcut:5/9)"),
            "{note}"
        );
        // the other runs stay necessary
        for (i, one) in base.iter().enumerate() {
            let no = refusals(&[one.clone(), accept.clone()]);
            assert_eq!(no.len(), 1, "{i}: {no:?}");
        }
        let refused = |f: &dyn Fn(&mut SimRun), why: &str| {
            let mut a = accept.clone();
            f(&mut a);
            let no = refusals(&[&base[..], &[a]].concat()).join("\n");
            assert!(no.contains("no accepted log-cut sweep"), "{why}: {no}");
            assert!(no.contains("no representative"), "{why}: {no}");
        };
        refused(&|a| a.key = b.sha256_hex(), "another archive");
        refused(&|a| a.client = None, "client not named");
        let other = Some(format!("c0ffee/ab12/{}", "0".repeat(64)));
        refused(&|a| a.client.clone_from(&other), "another client");
        refused(&|a| a.bricks = 1, "a brick");
        refused(&|a| a.cuts = 0, "nothing judged");
        refused(&|a| a.ok = false, "not accepted");
        refused(&|a| a.plan = Some(format!("{PLAN_LOGCUT}:d")), "plan");
        // a finished sweep needs no decision, and none is mentioned
        write_runs(&runs, &[own, accept.clone()]);
        assert!(acceptance_note(&req_with(&p, &b, (&runs, &known))).is_none());
        // no help for a complete package, or one that is not the vendor's content
        let whole = SimRun {
            key: b.sha256_hex(),
            ..accept.clone()
        };
        write_runs(&runs, &[whole]);
        let no = qualifies(&req_with(&b, &b, (&runs, &known))).join("\n");
        assert!(no.contains("no representative"), "{no}");
        write_runs(&runs, &[&base[..], &[accept]].concat());
        let no = qualifies(&req(&p, &b, &runs)).join("\n");
        assert!(no.contains("not a complete vendor package"), "{no}");
        assert!(no.contains("no representative"), "{no}");
        let _ = fs::remove_file(&runs);
    }
}
