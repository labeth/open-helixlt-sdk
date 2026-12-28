// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! `hxupdate sweep-run`: drives a log-cut power-cut sweep (`PROTOCOL.md` §4) against the
//! firmware simulator and writes the results file `attest-sweep --plan logcut` reads.
//!
//! From one parent run (the write log, its simulator and update logs, the image it started
//! from) the driver
//! 1. takes the plan ([`logcut::plan`], the same as `cut-plan --from-write-log`);
//! 2. builds every log cut (`helixlt-sim emmc-cut`) and keeps one image per distinct content;
//! 3. groups the cuts by cut image and the record the cut damaged, and runs one recovery per
//!    group: the simulator from the cut image with the recovery keys held, without the DSPs,
//!    with the verdict rules, exported over USB/IP, and the client writing a sub-package that
//!    holds only that record with the reduced inspection;
//! 4. runs the stage items (`update PKG --sim-cut ITEM` from the parent's input image, DSPs
//!    on), then their recoveries the same way;
//! 5. boots every distinct final image twice (DSPs on, no inputs, the verdict rules held
//!    open with `--verdict-hold`): once the boot log shows the normal start, a read-only
//!    `inspect` session bound to that log ([`logcut::sim_log_prefix`]) must succeed, then the
//!    driver stops the run; the second boot starts from the image the first one saved. A start
//!    whose input image holds the same card as one that already ran is not made again; the
//!    results line names it (`boot-shared-from=`, checked again by the gate);
//! 6. writes `results.txt`, checks every line with the gate's own [`Verifier`] and moves the
//!    lines the gate would refuse to `failed.txt` with the reason.
//!
//! Jobs run in parallel on a pool of USB/IP ports, longest first; every finished step leaves
//! a `done` file, so a second run resumes. Disk: a cut image is deleted once every recovery
//! that needs it is done (the gate reads only the provenance line, and `emmc-cut` can build the
//! image again), and identical recovery outputs are kept once, under their SHA-256.
//!
//! When the simulator offers them, cuts are built in batches (`emmc-cut --plan`) and every
//! image is kept as a delta against the parent's input image (`--emmc-delta`,
//! `--emmc-out-delta`, `--out-delta`); the hash lines and the results are the same.
//!
//! With `kind = reference` it drives the reference unit's sweep instead ([`reference`]).
//!
//! Everything firmware-specific (verdict rules, the key presses of the recovery entry, the
//! client's USB ports) comes in through the configuration; see `docs/sweep-run.md`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hxpkg::{Archive, Package};

use crate::client::SimCut;
use crate::gate;
use crate::image::Image;
use crate::known::Known;
use crate::logcut::{self, Desc, Verifier};
use crate::untouched::{changed_sectors, missing_records, missing_records_image};

/// How the driver hands eMMC images to the simulator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageMode {
    /// Delta images when the simulator offers them, else full images.
    Auto,
    /// Whole image files.
    Full,
    /// The parent's input image plus a file of changed sectors (`emmc-cut --out-delta`,
    /// `run --emmc-delta`, `run --emmc-out-delta`).
    Delta,
}

/// Which sweep the driver runs (`kind =`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Log cuts and stage items against the firmware simulator.
    Logcut,
    /// Every request and chunk against the built-in reference unit ([`reference`]).
    Reference,
}

/// The driver's configuration (`key = value` lines, see [`Config::parse`]).
#[derive(Clone, Debug)]
pub struct Config {
    pub kind: Kind,
    pub out: PathBuf,
    /// Reference sweep: the complete package on the unit before the update, and the runs file
    /// its line goes to.
    pub baseline: PathBuf,
    pub runs: PathBuf,
    pub package: PathBuf,
    pub base_image: PathBuf,
    pub write_log: PathBuf,
    pub parent_log: PathBuf,
    pub parent_update_log: PathBuf,
    /// The simulator's verdict rules (`run --verdict`).
    pub rules: PathBuf,
    /// The inputs file that holds the recovery keys at power-on (`run --inputs`).
    pub keys: PathBuf,
    /// The simulator command (program and leading words, e.g. `nice -n 19 helixlt-sim`).
    pub sim: Vec<String>,
    /// The client command (default: this program).
    pub client: Vec<String>,
    /// Words added to every client call (`update`, `inspect`), e.g. the USB ports.
    pub client_args: Vec<String>,
    pub jobs: usize,
    pub port_base: u16,
    pub export_timeout: Duration,
    pub boot_timeout: Duration,
    /// How long a simulator may take to stop after SIGTERM before it is killed.
    pub stop_timeout: Duration,
    /// How often the driver looks for the USB/IP export and finished processes.
    pub poll: Duration,
    pub with_host: bool,
    pub density: logcut::Density,
    /// Tear modes per cut write (`tears = old,new,...` or `rescue`). Default: the gate's for this
    /// sweep, [`logcut::DEFAULT_TEARS`] or [`logcut::TearSet::Rescue`].
    pub tears: Option<logcut::TearSet>,
    /// The record a recovery writes when the cut damaged none (default: the smallest).
    pub any_record: Option<u32>,
    /// Only plan items starting with one of these (all when empty).
    pub only: Vec<String>,
    pub stages: bool,
    pub keep_cut_images: bool,
    /// A recovery without the DSPs that does not end `recovered` runs again with them (the
    /// gate refuses a DSP-less recovery that does not end recovered, a run with the DSPs may
    /// end any way). Off by default: such a run is a brick or a gap in the evidence that the
    /// DSPs do not matter to recovery, and a sweep must stop on it rather than hide it.
    pub dsp_fallback: bool,
    pub images: ImageMode,
    /// The known-sites file the sweep will be recorded with (`attest-sweep --known-sites`).
    pub known_sites: PathBuf,
    /// Sector ranges a final image may change besides the records and the parent's own changes
    /// (`attest-sweep --allow-changed`).
    pub allow_changed: Option<PathBuf>,
    /// Words added to every simulator run, e.g. the loader's choices.
    pub run_args: Vec<String>,
    /// The package with the rescue image that did the parent's update, in record 0 of the card. As
    /// long as a cut card holds it there, it does the recovery ([`Service::Rescue`]).
    pub rescue: Option<PathBuf>,
    /// The maker's whole package on the card before an image of ours was written: what `undo` writes
    /// back, and whose record 1 a unit has to refuse after a self-update.
    pub maker: Option<PathBuf>,
    /// The recoveries of an install write [`Config::maker`] back instead of completing it.
    pub undo: bool,
    /// The maker's firmware did the parent's update, started by the image of [`Config::rescue`]: way back (b).
    pub by_maker: bool,
}

/// What serves a recovery, and so how the unit is started and the client called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Service {
    /// Update mode with the recovery keys held; without the DSPs or with them.
    Keys { dsp: bool },
    /// The rescue image, which serves by itself; held keys would make it start the maker's firmware.
    Rescue,
    /// The same after its time, when the start of the maker's firmware has failed ([`logcut::Way::Late`]).
    Late,
    /// The maker's firmware, which the rescue image starts after its time ([`logcut::Way::Maker`]).
    Maker,
}

/// What a sweep is of, besides the update of [`Sweep::pkg`].
#[derive(Clone, Debug)]
enum Job {
    /// The maker's firmware, or the rescue image, writes it.
    Plain,
    /// The maker's firmware installs an image of ours; each recovery completes that.
    Install,
    /// The same, and each recovery writes this package back.
    Undo(Package),
    /// The maker's firmware writes it, started by the rescue image.
    ByMaker,
    /// The rescue image replaces itself. The package: the maker's record 1 alone, which the new image has to
    /// refuse.
    SelfUpdate(Package),
}

/// A card image: its SHA-256, and the read fault of the card.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct CardId {
    sha: String,
    fault: Option<String>,
}

impl CardId {
    /// Its name in the messages, and that of its directory.
    // TRLC-LINKS: REQ-SDK-052
    fn name(&self) -> String {
        match &self.fault {
            None => short(&self.sha).to_string(),
            Some(_) => format!("{}-unreadable", short(&self.sha)),
        }
    }

    /// As one word of a file.
    // TRLC-LINKS: REQ-SDK-052
    fn word(&self) -> String {
        format!("{} {}", self.sha, self.fault.as_deref().unwrap_or("-"))
    }
}

/// A card image, and the read fault of the card.
type FaultyCard<'a> = (&'a Path, Option<&'a str>);

/// Whether the verdict rules watch a simulator run with a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Watch {
    No,
    /// They may end it.
    ToTheEnd,
    /// The run goes on until the client is done and the driver stops it (`--verdict-hold`).
    Held,
}

/// How a simulator run with a client starts: the card, the inputs file, the DSPs, the verdict rules.
#[derive(Clone, Copy, Debug)]
struct SimStart<'a> {
    img: &'a Path,
    inputs: &'a Path,
    dsp: bool,
    verdict: Watch,
    /// The read fault of the card ([`logcut::read_error`]).
    fault: Option<&'a str>,
    /// What serves the client: it is called when that does.
    service: Service,
}

/// Full cut images built per `emmc-cut --plan` call (deltas: all in one call).
pub const CUT_BATCH: usize = 64;

/// The value of a configuration line, its key, and the directory relative paths start from.
struct Value<'a> {
    key: &'a str,
    text: &'a str,
    dir: &'a Path,
}

impl Value<'_> {
    // TRLC-LINKS: REQ-SDK-052
    fn refused(&self, want: &str) -> String {
        format!("{} = {}{want}", self.key, self.text)
    }

    // TRLC-LINKS: REQ-SDK-052
    fn path(&self) -> PathBuf {
        self.dir.join(self.text)
    }

    // TRLC-LINKS: REQ-SDK-052
    fn words(&self) -> Vec<String> {
        self.text.split_whitespace().map(String::from).collect()
    }

    // TRLC-LINKS: REQ-SDK-052
    fn number<N: std::str::FromStr>(&self) -> Result<N, String> {
        self.text.parse().map_err(|_| self.refused(""))
    }

    // TRLC-LINKS: REQ-SDK-052
    fn secs(&self) -> Result<Duration, String> {
        let s = self.text.parse::<f64>().ok();
        s.filter(|s| s.is_finite() && *s >= 0.0)
            .map(Duration::from_secs_f64)
            .ok_or_else(|| self.refused(": seconds"))
    }

    // TRLC-LINKS: REQ-SDK-052
    fn boolean(&self) -> Result<bool, String> {
        match self.text {
            "true" | "yes" | "1" => Ok(true),
            "false" | "no" | "0" => Ok(false),
            _ => Err(self.refused(": true or false")),
        }
    }

    /// The choice the text names; `want` lists them for the refusal.
    // TRLC-LINKS: REQ-SDK-052
    fn one_of<C: Copy>(&self, choices: &[(&str, C)], want: &str) -> Result<C, String> {
        let named = choices.iter().find(|(n, _)| *n == self.text);
        named
            .map(|(_, c)| *c)
            .ok_or_else(|| self.refused(&format!(": {want}")))
    }
}

/// Takes the value of one key.
type Setter = fn(&mut Config, &Value<'_>) -> Result<(), String>;

/// The keys of a configuration file.
const KEYS: [(&str, Setter); 36] = [
    ("kind", |c, v| {
        let kinds = [("logcut", Kind::Logcut), ("reference", Kind::Reference)];
        set(&mut c.kind, v.one_of(&kinds, "logcut or reference")?)
    }),
    ("out", |c, v| set(&mut c.out, v.path())),
    ("baseline", |c, v| set(&mut c.baseline, v.path())),
    ("runs", |c, v| set(&mut c.runs, v.path())),
    ("package", |c, v| set(&mut c.package, v.path())),
    ("base-image", |c, v| set(&mut c.base_image, v.path())),
    ("write-log", |c, v| set(&mut c.write_log, v.path())),
    ("parent-log", |c, v| set(&mut c.parent_log, v.path())),
    ("parent-update-log", |c, v| {
        set(&mut c.parent_update_log, v.path())
    }),
    ("rules", |c, v| set(&mut c.rules, v.path())),
    ("keys", |c, v| set(&mut c.keys, v.path())),
    ("known-sites", |c, v| set(&mut c.known_sites, v.path())),
    ("sim", |c, v| set(&mut c.sim, v.words())),
    ("client", |c, v| set(&mut c.client, v.words())),
    ("client-args", |c, v| set(&mut c.client_args, v.words())),
    ("jobs", |c, v| set(&mut c.jobs, v.number()?)),
    ("port-base", |c, v| set(&mut c.port_base, v.number()?)),
    ("export-timeout", |c, v| {
        set(&mut c.export_timeout, v.secs()?)
    }),
    ("boot-timeout", |c, v| set(&mut c.boot_timeout, v.secs()?)),
    ("stop-timeout", |c, v| set(&mut c.stop_timeout, v.secs()?)),
    ("poll", |c, v| set(&mut c.poll, v.secs()?)),
    ("with-host", |c, v| set(&mut c.with_host, v.boolean()?)),
    ("density", |c, v| {
        set(&mut c.density, logcut::Density::parse(v.text)?)
    }),
    ("tears", |c, v| {
        set(&mut c.tears, Some(logcut::TearSet::parse(v.text)?))
    }),
    ("any-record", |c, v| {
        set(&mut c.any_record, Some(v.number()?))
    }),
    ("only", |c, v| set(&mut c.only, v.words())),
    ("stages", |c, v| set(&mut c.stages, v.boolean()?)),
    ("keep-cut-images", |c, v| {
        set(&mut c.keep_cut_images, v.boolean()?)
    }),
    ("dsp-fallback", |c, v| {
        set(&mut c.dsp_fallback, v.boolean()?)
    }),
    ("allow-changed", |c, v| {
        set(&mut c.allow_changed, Some(v.path()))
    }),
    ("run-args", |c, v| set(&mut c.run_args, v.words())),
    ("rescue", |c, v| set(&mut c.rescue, Some(v.path()))),
    ("maker", |c, v| set(&mut c.maker, Some(v.path()))),
    ("undo", |c, v| set(&mut c.undo, v.boolean()?)),
    ("by-maker", |c, v| set(&mut c.by_maker, v.boolean()?)),
    ("images", |c, v| {
        let modes = [
            ("auto", ImageMode::Auto),
            ("full", ImageMode::Full),
            ("delta", ImageMode::Delta),
        ];
        set(&mut c.images, v.one_of(&modes, "auto, full or delta")?)
    }),
];

// TRLC-LINKS: REQ-SDK-052
fn set<V>(field: &mut V, value: V) -> Result<(), String> {
    *field = value;
    Ok(())
}

impl Config {
    /// A configuration with the required paths and the defaults.
    // TRLC-LINKS: REQ-SDK-052
    pub fn new(out: PathBuf) -> Self {
        Self {
            kind: Kind::Logcut,
            out,
            baseline: PathBuf::new(),
            runs: PathBuf::new(),
            package: PathBuf::new(),
            base_image: PathBuf::new(),
            write_log: PathBuf::new(),
            parent_log: PathBuf::new(),
            parent_update_log: PathBuf::new(),
            rules: PathBuf::new(),
            keys: PathBuf::new(),
            known_sites: PathBuf::new(),
            sim: Vec::new(),
            client: Vec::new(),
            client_args: Vec::new(),
            jobs: 2,
            port_base: 3240,
            export_timeout: Duration::from_secs(3 * 3600),
            boot_timeout: Duration::from_secs(6 * 3600),
            stop_timeout: Duration::from_secs(600),
            poll: Duration::from_secs(2),
            with_host: false,
            density: logcut::Density::Sample,
            tears: None,
            any_record: None,
            only: Vec::new(),
            stages: true,
            keep_cut_images: false,
            dsp_fallback: false,
            images: ImageMode::Auto,
            allow_changed: None,
            run_args: Vec::new(),
            rescue: None,
            maker: None,
            undo: false,
            by_maker: false,
        }
    }

    /// Parse a configuration file's text: `key = value` lines, `#` comments. Relative paths
    /// are taken from `dir` (the file's directory). Paths may not contain white space (the
    /// results file separates words by it).
    // TRLC-LINKS: REQ-SDK-052
    pub fn parse(text: &str, dir: &Path) -> Result<Self, String> {
        let mut c = Self::new(PathBuf::new());
        for (ln, raw) in (1usize..).zip(text.lines()) {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (key, text) = line
                .split_once('=')
                .map(|(k, v)| (k.trim(), v.trim()))
                .ok_or(format!("line {ln}: not `key = value`"))?;
            let (_, setter) = KEYS
                .iter()
                .find(|(k, _)| *k == key)
                .ok_or(format!("line {ln}: unknown key {key}"))?;
            setter(&mut c, &Value { key, text, dir })?;
        }
        Ok(c)
    }

    /// Refused unless every required path is given and none holds white space, and the
    /// simulator command and job count are set.
    // TRLC-LINKS: REQ-SDK-052
    pub fn check(&self) -> Result<(), String> {
        let paths = [
            ("out", &self.out),
            ("package", &self.package),
            ("base-image", &self.base_image),
            ("write-log", &self.write_log),
            ("parent-log", &self.parent_log),
            ("parent-update-log", &self.parent_update_log),
            ("rules", &self.rules),
            ("keys", &self.keys),
            ("known-sites", &self.known_sites),
        ];
        for (k, p) in paths {
            if p.as_os_str().is_empty() {
                return Err(format!("no {k} ="));
            }
            if p.to_string_lossy().contains(char::is_whitespace) {
                return Err(format!("{k} = {}: no white space in paths", p.display()));
            }
        }
        if self.rescue.is_some() && !self.with_host {
            return Err(
                "rescue = needs with-host = true: the rescue image writes records 0/1".into(),
            );
        }
        if self.by_maker && self.rescue.is_none() {
            return Err(
                "by-maker = true needs rescue = (the image that starts the maker's firmware)"
                    .into(),
            );
        }
        if self.by_maker && !self.run_args.iter().any(|a| a == "--chip-restarts") {
            return Err(
                "by-maker = true needs run-args = --chip-restarts N: the rescue image starts the maker's \
                 firmware through a reset"
                    .into(),
            );
        }
        if self.undo && self.maker.is_none() {
            return Err("undo = true needs maker = (the package to write back)".into());
        }
        if self.sim.is_empty() {
            return Err("no sim = (the simulator command)".into());
        }
        if self.jobs == 0 {
            return Err("jobs = 0".into());
        }
        Ok(())
    }
}

/// What a sweep run produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// Plan items the run covered (after `only`).
    pub items: usize,
    /// Lines written to `results.txt`.
    pub lines: usize,
    /// Items the gate counts as recovered.
    pub recovered: usize,
    /// Items with a line that the gate counts as not recovered (or with a stray write).
    pub not_recovered: Vec<String>,
    /// Items without a line, and why (`failed.txt`).
    pub failed: Vec<(String, String)>,
    /// The `runs.txt` lines `attest-sweep` would record (without the simulator commit check),
    /// or why it would refuse the results.
    pub check: Result<String, String>,
    /// Distinct cut images and recoveries and boots (for the log).
    pub images: usize,
    pub recoveries: usize,
    pub boots: usize,
}

impl Summary {
    /// Every item has a line and the gate would record the sweep as passed.
    // TRLC-LINKS: REQ-SDK-052
    pub fn passed(&self) -> bool {
        self.failed.is_empty()
            && self.not_recovered.is_empty()
            && self.check.as_ref().is_ok_and(|l| l.contains(" ok=true "))
    }
}

/// `key=value` lines of a `done` file.
// TRLC-LINKS: REQ-SDK-052
fn read_done(d: &Path) -> Option<BTreeMap<String, String>> {
    let t = fs::read_to_string(d.join("done")).ok()?;
    Some(
        t.lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

/// Write a `done` file atomically.
// TRLC-LINKS: REQ-SDK-052
fn write_done(d: &Path, kv: &[(&str, String)]) -> Result<(), String> {
    let text: String = kv.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
    write_atomic(&d.join("done"), text.as_bytes())
}

// TRLC-LINKS: REQ-SDK-052
fn write_atomic(p: &Path, b: &[u8]) -> Result<(), String> {
    let mut tmp = p.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, b).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, p).map_err(|e| format!("{}: {e}", p.display()))
}

/// The run of the simulator with this `log` went to its end: it says which image it saved. One that did
/// not (it never started, crashed, or was killed) shows nothing about the unit: an error of the job,
/// which runs again, never the result of a cut.
// TRLC-LINKS: REQ-SDK-549
fn finished(log: &Path, status: Option<ExitStatus>) -> Result<(), String> {
    let text = read_text(log);
    if logcut::emmc_out(&text).is_some() {
        return Ok(());
    }
    let mut last: Vec<&str> = text.lines().rev().take(6).collect();
    last.reverse();
    Err(format!(
        "the simulator did not finish its run ({}), which says nothing about the unit; run the sweep \
         again. The end of {}: {}",
        status.map_or("no exit status".into(), |s| s.to_string()),
        log.display(),
        last.join(" | ")
    ))
}

// TRLC-LINKS: REQ-SDK-052
fn mkdir(p: &Path) -> Result<(), String> {
    fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))
}

// TRLC-LINKS: REQ-SDK-052
fn read_text(p: &Path) -> String {
    fs::read(p)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

/// The first 16 hex digits of a SHA-256 (directory names).
// TRLC-LINKS: REQ-SDK-052
fn short(sha: &str) -> &str {
    sha.get(..16).unwrap_or(sha)
}

/// A plan item as a directory name.
// TRLC-LINKS: REQ-SDK-052
fn stem(item: &str) -> String {
    item.replace(':', "_").replace('=', "")
}

/// The device is exported: a USB/IP `OP_REQ_DEVLIST` request on `port` lists a device.
// TRLC-LINKS: REQ-SDK-052
pub fn exported(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    // USB/IP: version 0x0111, OP_REQ_DEVLIST 0x8005, status 0
    if s.write_all(&[0x01, 0x11, 0x80, 0x05, 0, 0, 0, 0]).is_err() {
        return false;
    }
    let mut h = [0u8; 12];
    if s.read_exact(&mut h).is_err() {
        return false;
    }
    h.get(8..12)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .is_some_and(|n| u32::from_be_bytes(n) > 0)
}

/// USB/IP ports handed to one job at a time.
#[derive(Debug)]
struct Ports {
    free: Mutex<Vec<u16>>,
    cv: Condvar,
}

impl Ports {
    // TRLC-LINKS: REQ-SDK-052
    fn new(base: u16, n: usize) -> Self {
        let free = (0..n)
            .filter_map(|k| u16::try_from(k).ok().and_then(|k| base.checked_add(k)))
            .collect();
        Self {
            free: Mutex::new(free),
            cv: Condvar::new(),
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    fn take(&self) -> Port<'_> {
        let mut f = lock(&self.free);
        loop {
            if let Some(p) = f.pop() {
                return Port {
                    pool: self,
                    port: p,
                };
            }
            f = self
                .cv
                .wait(f)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// A port taken from [`Ports`]; given back when dropped.
struct Port<'a> {
    pool: &'a Ports,
    port: u16,
}

impl Drop for Port<'_> {
    // TRLC-LINKS: REQ-SDK-052
    fn drop(&mut self) {
        lock(&self.pool.free).push(self.port);
        self.pool.cv.notify_one();
    }
}

// TRLC-LINKS: REQ-SDK-052
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A unit of work, with its priority (larger first).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Task {
    /// A stage item's cut run.
    Stage(String),
    /// A recovery (cut image SHA-256, record its sub-package holds).
    Recovery(RecKey),
    /// The normal boot of a final image.
    Boot(CardId),
}

/// One recovery: the cut image's SHA-256 and the record its sub-package holds.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct RecKey {
    image: String,
    record: u32,
}

impl RecKey {
    /// Its name in the messages.
    // TRLC-LINKS: REQ-SDK-052
    fn name(&self) -> String {
        format!("recovery {} r{}", short(&self.image), self.record)
    }
}

/// The name of a final image's normal starts in the messages.
// TRLC-LINKS: REQ-SDK-052
fn boot_name(card: &CardId) -> String {
    format!("boot {}", card.name())
}

/// A work queue the tasks of which may add tasks; workers stop when it is empty and idle.
#[derive(Debug)]
struct Pool {
    st: Mutex<(Vec<(u64, Task)>, usize)>,
    cv: Condvar,
}

impl Pool {
    // TRLC-LINKS: REQ-SDK-052
    fn new(tasks: Vec<(u64, Task)>) -> Self {
        Self {
            st: Mutex::new((tasks, 0)),
            cv: Condvar::new(),
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    fn push(&self, prio: u64, t: Task) {
        lock(&self.st).0.push((prio, t));
        self.cv.notify_one();
    }

    /// The next task (highest priority, first queued among equals), or `None` once the queue
    /// is empty and no task runs.
    // TRLC-LINKS: REQ-SDK-052
    fn next(&self) -> Option<Task> {
        let mut g = lock(&self.st);
        loop {
            let best =
                g.0.iter()
                    .enumerate()
                    .max_by(|(i, a), (j, b)| a.0.cmp(&b.0).then(j.cmp(i)))
                    .map(|(i, _)| i);
            if let Some(i) = best {
                let (_, t) = g.0.remove(i);
                g.1 = g.1.saturating_add(1);
                return Some(t);
            }
            if g.1 == 0 {
                self.cv.notify_all();
                return None;
            }
            g = self
                .cv
                .wait(g)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    fn finished(&self) {
        let mut g = lock(&self.st);
        g.1 = g.1.saturating_sub(1);
        drop(g);
        self.cv.notify_all();
    }
}

/// A log cut as built: its item, the record it damaged (`None`: any), the provenance file and
/// the cut image's SHA-256.
#[derive(Clone, Debug)]
struct CutInfo {
    item: String,
    desc: Desc,
    record: Option<u32>,
    prov: PathBuf,
    image: String,
}

/// Where a recovery's input image comes from.
#[derive(Clone, Debug)]
enum Source {
    /// The stored log-cut image `images/SHA.img` (built again from `desc` if reclaimed).
    Cut(Desc),
    /// A stage cut run's saved image.
    Stage(PathBuf),
}

/// A recovery's state.
#[derive(Clone, Debug)]
struct RecJob {
    source: Source,
    dir: PathBuf,
    done: bool,
}

/// A stage item after its cut run.
#[derive(Clone, Debug)]
enum StageOutcome {
    Recover(RecKey),
    Failed(String),
}

/// One finished normal start.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StartRun {
    dir: PathBuf,
    /// The image file it started from.
    from: PathBuf,
}

/// The normal starts by their input card: `None` while one runs.
#[derive(Debug, Default)]
struct Starts {
    by_image: Mutex<HashMap<CardId, Option<StartRun>>>,
    cv: Condvar,
}

/// The claim of a worker on an input image's start: withdrawn when dropped unless it was
/// finished, so that a start that fails is made again by whoever waits for it.
struct Claim<'a> {
    starts: &'a Starts,
    image: CardId,
}

impl Starts {
    /// The start that ran from an image with this hash, or the claim to run it. Waits while
    /// another worker runs it.
    // TRLC-LINKS: REQ-SDK-052
    fn claim(&self, image: &CardId) -> Result<StartRun, Claim<'_>> {
        let mut m = lock(&self.by_image);
        loop {
            match m.get(image) {
                Some(Some(r)) => return Ok(r.clone()),
                Some(None) => {
                    m = self
                        .cv
                        .wait(m)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                None => {
                    m.insert(image.clone(), None);
                    return Err(Claim {
                        starts: self,
                        image: image.clone(),
                    });
                }
            }
        }
    }
}

impl Claim<'_> {
    // TRLC-LINKS: REQ-SDK-052
    fn finish(self, r: StartRun) {
        lock(&self.starts.by_image).insert(self.image.clone(), Some(r));
    }
}

impl Drop for Claim<'_> {
    // TRLC-LINKS: REQ-SDK-052
    fn drop(&mut self) {
        let mut m = lock(&self.starts.by_image);
        if m.get(&self.image) == Some(&None) {
            m.remove(&self.image);
        }
        drop(m);
        self.starts.cv.notify_all();
    }
}

/// Shared state of a running sweep.
#[derive(Debug, Default)]
struct State {
    recs: BTreeMap<RecKey, RecJob>,
    /// Pending recoveries per stored input image.
    refs: HashMap<PathBuf, usize>,
    boots: BTreeSet<CardId>,
    /// The cut images whose recovery goes through the failed start of the maker's firmware.
    late: BTreeSet<String>,
    stages: BTreeMap<String, StageOutcome>,
    /// Errors of single jobs (the items depending on them get no line).
    errors: BTreeMap<String, String>,
}

/// One sweep run.
#[derive(Debug)]
struct Sweep<'a> {
    c: &'a Config,
    known: Known,
    pkg: Package,
    /// The rescue image alone, as a package ([`Config::rescue`]).
    rescue: Option<Package>,
    job: Job,
    /// The parent wrote record 1 before record 0.
    twin_first: bool,
    /// The images of ours, each alone as a package, that serve a recovery once record 0 of the card
    /// holds one of them whole: the rescue image, and the one that the update installs.
    ours: Vec<Package>,
    out: PathBuf,
    empty: PathBuf,
    /// SHA-256 of the parent's input image, which every delta names.
    base_sha: String,
    any_record: u32,
    sizes: BTreeMap<u32, u64>,
    ports: Ports,
    st: Mutex<State>,
    sub_lock: Mutex<()>,
    starts: Starts,
    images: ImageMode,
    /// The simulator builds many cuts in one pass (`emmc-cut --plan`).
    batch: bool,
    /// The simulator's card can refuse to read a sector (`run --emmc-read-error`).
    can_fail_reads: bool,
}

/// The rescue image of the package `p`, alone, after the check that it did the parent's update: the
/// card held it in record 0, and the parent's log names it.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-525
fn rescue_image(c: &Config, p: &Path) -> Result<Package, String> {
    let e = |m: String| format!("rescue = {}: {m}", p.display());
    let pkg = Package::parse(&fs::read(p).map_err(|x| e(x.to_string()))?);
    let pkg = pkg.map_err(|x| e(x.to_string()))?;
    let ours = |r: &&hxpkg::Record| hxpkg::images::declares_update_service(&r.image);
    let r = pkg.archive.record(0).filter(ours);
    let r = r.ok_or_else(|| e("no image of ours in record 0".into()))?;
    let alone = Package::new(Archive::new(vec![r.clone()]));
    if !missing_records(&c.base_image, &alone)?.is_empty() {
        return Err(e(format!(
            "{} does not hold its record 0",
            c.base_image.display()
        )));
    }
    let log = read_text(&c.parent_log);
    // by-maker: the gate's reader checks that the maker's firmware came after it
    let ran = if c.by_maker {
        gate::started_host_image
    } else {
        gate::ran_host_image
    };
    ran(&log, &gate::HostImage::of(&r.image))
        .map_err(|m| format!("parent-log {}: {m}", c.parent_log.display()))?;
    Ok(alone)
}

/// The gate's reader for results of this sweep.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
fn verifier<'p>(
    pkg: &'p Package,
    with_host: bool,
    (ours, job): (&[Package], &'p Job),
) -> Verifier<'p> {
    let mut v = Verifier::new(pkg, with_host);
    for host in ours.iter().filter_map(record0) {
        v.served_by(host);
    }
    match job {
        Job::Plain | Job::Install => {}
        Job::Undo(maker) => v.undone_with(maker),
        Job::ByMaker => v.written_by_maker(),
        Job::SelfUpdate(_) => v.updates_itself(),
    }
    v
}

/// The package in the file `p`, the value of the key `key`.
// TRLC-LINKS: REQ-SDK-052
fn package_of(key: &str, p: &Path) -> Result<Package, String> {
    let e = |m: String| format!("{key} = {}: {m}", p.display());
    let bytes = fs::read(p).map_err(|x| e(x.to_string()))?;
    Package::parse(&bytes).map_err(|x| e(x.to_string()))
}

/// The records of `pkg` for which `f` holds, as a package.
// TRLC-LINKS: REQ-SDK-052
fn part_of(pkg: &Package, f: impl Fn(u32) -> bool) -> Package {
    let recs = pkg.archive.records.iter().filter(|r| f(r.index));
    Package::new(Archive::new(recs.cloned().collect()))
}

/// What the sweep of `pkg` is of. The maker's package has to be whole, without anything of ours, and its host
/// copies those of the card, as far as the card is said to hold them.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
fn job_of(c: &Config, pkg: &Package) -> Result<Job, String> {
    let maker = c
        .maker
        .as_deref()
        .map(|p| package_of("maker", p))
        .transpose()?;
    if let Some(m) = &maker {
        let ours = |r: &hxpkg::Record| {
            hxpkg::images::declares_update_service(&r.image)
                || hxpkg::images::has_own_mark(&r.image)
        };
        if !crate::client::is_complete(m) || m.archive.records.iter().any(ours) {
            return Err("maker = is not a whole package of the maker".into());
        }
        let on_card = part_of(m, |i| i == 1 || i == 0 && c.rescue.is_none());
        let missing = missing_records(&c.base_image, &on_card)?;
        if !missing.is_empty() {
            return Err(format!(
                "maker = records {missing:?} are not those of {}",
                c.base_image.display()
            ));
        }
    }
    let job = match (c.rescue.is_some(), install_of_ours(pkg), maker) {
        (true, true, Some(m)) if !c.by_maker => Job::SelfUpdate(part_of(&m, |i| i == 1)),
        (true, true, _) => return Err(
            "the package replaces the rescue image with another one of ours: that needs maker =, \
                 whose record 1 the new one has to refuse, and no by-maker ="
                .into(),
        ),
        (false, true, Some(m)) if c.undo => Job::Undo(m),
        (false, true, _) => Job::Install,
        _ if c.by_maker => Job::ByMaker,
        _ => Job::Plain,
    };
    if c.undo && !matches!(job, Job::Undo(_)) {
        return Err("undo = true: the package is not one image of ours in record 0 alone".into());
    }
    Ok(job)
}

/// The ports of a sweep lie outside `range`, from which the system gives any program ports for its
/// connections (`low high`): such a connection keeps a simulator from listening.
// TRLC-LINKS: REQ-SDK-549
fn check_ports((base, n): (u16, usize), range: &str) -> Result<(), String> {
    let mut w = range.split_whitespace().map(str::parse::<usize>);
    let (Some(Ok(low)), Some(Ok(high))) = (w.next(), w.next()) else {
        return Ok(());
    };
    let first = usize::from(base);
    let end = first.saturating_add(n);
    if first <= high && end > low {
        return Err(format!(
            "port-base = {base} with {n} jobs: the system gives the ports {low} to {high} to any \
             program's connections; choose ports outside"
        ));
    }
    Ok(())
}

/// The records the update writes, with the bytes each takes on the card.
// TRLC-LINKS: REQ-SDK-052
fn written_sizes(pkg: &Package, with_host: bool) -> BTreeMap<u32, u64> {
    let scope = logcut::scope(pkg, with_host);
    let records = pkg.archive.records.iter();
    records
        .filter(|r| scope.contains(&r.index))
        .map(|r| (r.index, r.partition_bytes().len() as u64))
        .collect()
}

/// The record a recovery writes when the cut damaged none: `want`, or the smallest.
// TRLC-LINKS: REQ-SDK-052
fn any_record(want: Option<u32>, sizes: &BTreeMap<u32, u64>) -> Result<u32, String> {
    match want {
        Some(r) if sizes.contains_key(&r) => Ok(r),
        Some(r) => Err(format!("any-record = {r}: not a record the update writes")),
        None => sizes
            .iter()
            .min_by_key(|(_, n)| **n)
            .map(|(r, _)| *r)
            .ok_or("the package has no record the update writes".into()),
    }
}

/// Run the sweep described by `c` (see the module documentation).
// TRLC-LINKS: REQ-SDK-052
pub fn run(c: &Config) -> Result<Summary, String> {
    if c.kind == Kind::Reference {
        return reference::run(c);
    }
    c.check()?;
    let range = read_text(Path::new("/proc/sys/net/ipv4/ip_local_port_range"));
    check_ports((c.port_base, c.jobs), &range)?;
    mkdir(&c.out)?;
    let out = fs::canonicalize(&c.out).map_err(|e| format!("{}: {e}", c.out.display()))?;
    if out.to_string_lossy().contains(char::is_whitespace) {
        return Err(format!("out = {}: no white space in paths", out.display()));
    }
    let bytes = fs::read(&c.package).map_err(|e| format!("{}: {e}", c.package.display()))?;
    let pkg = Package::parse(&bytes).map_err(|e| format!("{}: {e}", c.package.display()))?;
    let known = Known::load(&c.known_sites)?;
    let sizes = written_sizes(&pkg, c.with_host);
    let rescue = c
        .rescue
        .as_deref()
        .map(|p| rescue_image(c, p))
        .transpose()?;
    let installed = install_of_ours(&pkg).then(|| pkg.clone());
    let ours: Vec<Package> = rescue.iter().cloned().chain(installed).collect();
    let job = job_of(c, &pkg)?;
    // a parent run the gate would refuse makes every later step worthless
    verifier(&pkg, c.with_host, (&ours, &job)).check_parent_run([
        &c.parent_log,
        &c.parent_update_log,
        &c.write_log,
        &c.base_image,
    ])?;
    parent_options(&c.run_args, &gate::sim_options(&read_text(&c.parent_log)))?;
    same_settings(&out, &c.run_args)?;
    let written = logcut::update_facts(&read_text(&c.parent_update_log)).complete;
    let any_record = any_record(c.any_record, &sizes)?;
    let empty = out.join("empty-inputs");
    if !empty.exists() {
        write_atomic(&empty, b"")?;
    }
    let s = Sweep {
        c,
        known,
        pkg,
        rescue,
        job,
        twin_first: written.is_some_and(|r| logcut::twin_first(&r)),
        ours,
        out,
        empty,
        base_sha: logcut::sha256_file(&c.base_image)?,
        any_record,
        sizes,
        ports: Ports::new(c.port_base, c.jobs),
        st: Mutex::new(State::default()),
        sub_lock: Mutex::new(()),
        starts: Starts::default(),
        images: ImageMode::Full,
        batch: false,
        can_fail_reads: false,
    };
    let (images, batch, can_fail_reads) = s.capabilities()?;
    let s = Sweep {
        images,
        batch,
        can_fail_reads,
        ..s
    };
    s.sweep()
}

/// Options of `run` that the simulator names in its `run-config:` line because they model the unit.
const UNIT_OPTIONS: [&str; 11] = [
    "chip-restarts",
    "reset-loses",
    "reset-rules",
    "host-word",
    "loader",
    "ram-at-power-on",
    "boot-overwrites",
    "unclocked",
    "lockup",
    "sdram-size",
    "emmc-addressing",
];

/// The parent's options for the unit (`parent`, [`gate::sim_options`]) are those that `run-args` give every run
/// of the sweep: another loader or another card would make its cuts those of another unit.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-555
fn parent_options(run_args: &[String], parent: &str) -> Result<(), String> {
    let mut given: BTreeMap<String, String> = BTreeMap::new();
    let mut words = run_args.iter();
    let named = |k: &str| {
        let word = |w: &str| w.split('=').next() == Some(k);
        UNIT_OPTIONS.contains(&k) || parent.split('|').any(word)
    };
    while let Some(w) = words.next() {
        let Some(o) = w.strip_prefix("--") else {
            continue;
        };
        let (k, v) = match o.split_once('=') {
            Some((k, v)) => (k, v.to_string()),
            None if named(o) => (o, words.next().cloned().unwrap_or_default()),
            None => continue,
        };
        if named(k) {
            // an option given more than once is a list
            let all = given.entry(k.to_string()).or_default();
            if !all.is_empty() {
                all.push(';');
            }
            all.push_str(&v);
        }
    }
    let mut want: Vec<String> = given.iter().map(|(k, v)| format!("{k}={v}")).collect();
    want.sort_unstable();
    let want = want.join("|");
    if want == parent {
        return Ok(());
    }
    Err(format!(
        "the parent run had other options for the unit than run-args give the sweep's runs: [{parent}], there \
         [{want}]. Run the parent again with the same"
    ))
}

/// Steps are taken from the `done` files of `out` only if they were made with the same `run-args` (file
/// `run-args.txt`; a directory of an older client has none, and no word of them in its runs is known).
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-555
fn same_settings(out: &Path, run_args: &[String]) -> Result<(), String> {
    let f = out.join("run-args.txt");
    let now = run_args.join(" ");
    let before = fs::read_to_string(&f).ok();
    let started = out.join("plan.txt").exists();
    let before = match before {
        Some(b) => b.trim_end().to_string(),
        None if started => String::new(),
        None => now.clone(),
    };
    if before != now {
        return Err(format!(
            "{} has steps of a sweep with run-args = {before}, not {now}: give this one an out of its own",
            out.display()
        ));
    }
    write_atomic(&f, format!("{now}\n").as_bytes())
}

impl Sweep<'_> {
    /// The image mode (the configured one, `auto` resolved), whether the simulator builds cuts in
    /// batches, and whether its card can have unreadable sectors, from its `--help` texts.
    // TRLC-LINKS: REQ-SDK-052
    fn capabilities(&self) -> Result<(ImageMode, bool, bool), String> {
        let help = |sub: &str| {
            self.sim_cmd(&[sub, "--help"])
                .stdin(Stdio::null())
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default()
        };
        let (run, cut) = (help("run"), help("emmc-cut"));
        let needed = [
            (
                "--verdict-hold",
                "the boots need it (the run must stay up for the client session after the normal \
                 start)",
            ),
            ("--emmc-write-log", "what a boot writes must be known"),
        ];
        let late = (
            "--time-file",
            "a recovery after the rescue image's time has to wait for it",
        );
        let needed = needed
            .iter()
            .chain(matches!(self.job, Job::ByMaker).then_some(&late));
        if let Some((option, why)) = needed.into_iter().find(|(o, _)| !run.contains(o)) {
            return Err(format!("the simulator has no `run {option}`: {why}"));
        }
        let delta = ["--emmc-delta", "--emmc-out-delta"].map(|o| run.contains(o)) == [true; 2]
            && cut.contains("--out-delta");
        let batch = cut.contains("--plan");
        let mode = match self.c.images {
            ImageMode::Auto if delta => ImageMode::Delta,
            ImageMode::Auto | ImageMode::Full => ImageMode::Full,
            ImageMode::Delta if delta => ImageMode::Delta,
            ImageMode::Delta => {
                return Err("images = delta: the simulator has no --emmc-delta/--out-delta".into())
            }
        };
        Ok((mode, batch, run.contains("--emmc-read-error")))
    }

    /// The file name extension of stored images: `.delta` (against the parent's input image)
    /// or `.img`.
    // TRLC-LINKS: REQ-SDK-052
    fn ext(&self) -> &'static str {
        if self.images == ImageMode::Delta {
            "delta"
        } else {
            "img"
        }
    }

    /// The simulator command with `args`.
    // TRLC-LINKS: REQ-SDK-052
    fn sim_cmd(&self, args: &[&str]) -> Command {
        let mut w = self.c.sim.iter();
        let mut cmd = Command::new(w.next().map_or("helixlt-sim", String::as_str));
        cmd.args(w).args(args);
        cmd
    }

    /// The client command with `args`.
    // TRLC-LINKS: REQ-SDK-052
    fn client_cmd(&self, args: &[String]) -> Result<Command, String> {
        let mut w = self.c.client.iter();
        let mut cmd = match w.next() {
            Some(p) => Command::new(p),
            None => Command::new(std::env::current_exe().map_err(|e| e.to_string())?),
        };
        cmd.args(w).args(args);
        Ok(cmd)
    }

    // TRLC-LINKS: REQ-SDK-052
    fn log(&self, msg: &str) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() % 86400)
            .unwrap_or(0);
        println!("{:02}:{:02}:{:02} {msg}", t / 3600, (t / 60) % 60, t % 60);
    }

    // ---- the plan, sub-packages and cuts -----------------------------------------------

    /// The plan (as `cut-plan --from-write-log`), written to `plan.txt` with a `# dropped`
    /// comment per tear left out as a duplicate image.
    // TRLC-LINKS: REQ-SDK-052
    fn plan(&self) -> Result<Vec<String>, String> {
        let wl = logcut::WriteLog::read(&self.c.write_log)?;
        let base = &self.base_sha;
        if *base != wl.base_sha256 {
            return Err(format!(
                "base-image {} is {base}; the write log started from {}",
                self.c.base_image.display(),
                wl.base_sha256
            ));
        }
        let src = logcut::Source {
            log: &wl,
            log_path: &self.c.write_log,
            base: &self.c.base_image,
        };
        let update = logcut::Update {
            pkg: &self.pkg,
            with_host: self.c.with_host,
        };
        let tears = match &self.c.tears {
            Some(t) => t.clone(),
            None if self.ours.is_empty() => logcut::TearSet::vendor()?,
            None => logcut::TearSet::Rescue,
        };
        let plan = match (&self.job, &self.c.tears, self.c.density) {
            // no other choice is a sweep of way back (b)
            (Job::ByMaker, None, logcut::Density::Sample) => {
                logcut::maker_way_back_plan(update, &src)?
            }
            (Job::ByMaker, ..) => return Err("by-maker = takes no tears = or density =".into()),
            _ => logcut::plan(update, &src, (self.c.density, &tears))?,
        };
        let faults = plan.items.iter().filter_map(|d| Desc::parse(d));
        if faults.into_iter().any(|d| d.unreadable()) && !self.can_fail_reads {
            return Err(
                "the simulator has no `run --emmc-read-error`: cuts that leave a sector \
                        unreadable need it"
                    .into(),
            );
        }
        let text: String = plan
            .items
            .iter()
            .map(|d| format!("{d}\n"))
            .chain(plan.dropped.iter().map(|d| format!("{}\n", d.comment())))
            .collect();
        write_atomic(&self.out.join("plan.txt"), text.as_bytes())?;
        self.log(&format!(
            "plan: {} items, {} tears dropped as duplicate images",
            plan.items.len(),
            plan.dropped.len()
        ));
        Ok(plan.items)
    }

    /// The recovery sub-package holding only record `r`, built once (`sub/recR.hxf`).
    // TRLC-LINKS: REQ-SDK-052
    fn subpkg(&self, r: u32) -> Result<PathBuf, String> {
        let _g = lock(&self.sub_lock);
        let dir = self.out.join("sub");
        let p = dir.join(format!("rec{r}.hxf"));
        if p.exists() {
            return Ok(p);
        }
        mkdir(&dir)?;
        let recs: Vec<hxpkg::Record> = self
            .pkg
            .archive
            .records
            .iter()
            .filter(|x| x.index == r)
            .cloned()
            .collect();
        if recs.is_empty() {
            return Err(format!("record {r}: not in the package"));
        }
        let sub = Package::new(Archive::new(recs));
        let b = sub
            .to_bytes(None)
            .map_err(|e| format!("sub-package {r}: {e}"))?;
        write_atomic(&p, &b)?;
        Ok(p)
    }

    /// The stored image of a log-cut image SHA-256.
    // TRLC-LINKS: REQ-SDK-052
    fn image_path(&self, sha: &str) -> PathBuf {
        self.out
            .join("images")
            .join(format!("{sha}.{}", self.ext()))
    }

    /// Run `emmc-cut` for `d` into `out`; returns its provenance line.
    // TRLC-LINKS: REQ-SDK-052
    fn emmc_cut(&self, d: &Desc, out: &Path) -> Result<String, String> {
        let at = d.at.to_string();
        let (tear, erased) = d.made_as();
        let erased = format!("{erased:#04x}");
        let base = self.c.base_image.to_string_lossy().into_owned();
        let log = self.c.write_log.to_string_lossy().into_owned();
        let o = out.to_string_lossy().into_owned();
        let mut args = vec![
            "emmc-cut",
            "--base",
            &base,
            "--log",
            &log,
            "--at",
            &at,
            "--tear",
            tear,
            // the plan's duplicate tears assume this erased value
            "--erased-byte",
            &erased,
        ];
        let seed = d.seed.map(|s| s.to_string());
        if let Some(s) = &seed {
            args.extend(["--seed", s.as_str()]);
        }
        args.extend([
            if self.images == ImageMode::Delta {
                "--out-delta"
            } else {
                "--out"
            },
            &o,
        ]);
        let (r, mut lines) = self.provenance_lines(&args, "emmc-cut")?;
        if !r.status.success() {
            return Err(format!(
                "emmc-cut {}: {} {}",
                d.text(),
                r.status,
                String::from_utf8_lossy(&r.stderr).trim()
            ));
        }
        lines
            .pop()
            .ok_or(format!("emmc-cut {}: no provenance line", d.text()))
    }

    /// Run the simulator's `emmc-cut` with `args`: how it ended, and its provenance lines.
    // TRLC-LINKS: REQ-SDK-052
    fn provenance_lines(&self, args: &[&str], what: &str) -> Result<(Output, Vec<String>), String> {
        let r = self
            .sim_cmd(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("{what}: {e}"))?;
        let lines = String::from_utf8_lossy(&r.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("emmc-cut "))
            .map(String::from)
            .collect();
        Ok((r, lines))
    }

    /// Build one log cut (kept: `cuts/ITEM/cut.prov`; the image goes to `images/SHA.img` if
    /// no cut made that image yet).
    // TRLC-LINKS: REQ-SDK-052
    fn make_cut(&self, item: &str) -> Result<CutInfo, String> {
        let desc = Desc::parse(item).ok_or(format!("{item}: not a log-cut item"))?;
        let dir = self.out.join("cuts").join(stem(item));
        let prov = dir.join("cut.prov");
        if !prov.exists() {
            mkdir(&dir)?;
            let tmp = dir.join(format!("cut.{}", self.ext()));
            let line = self.emmc_cut(&desc, &tmp)?;
            let p = logcut::provenance(&line)?;
            self.keep_image(&tmp, &p.out)?;
            write_atomic(&prov, format!("{line}\n").as_bytes())?;
        }
        let p = logcut::provenance(&read_text(&prov))
            .map_err(|e| format!("{}: {e}", prov.display()))?;
        Ok(CutInfo {
            item: item.to_string(),
            record: desc.record.parse().ok(),
            desc,
            prov,
            image: p.out,
        })
    }

    /// Store a freshly built cut image under its SHA-256, or drop it if one is stored.
    // TRLC-LINKS: REQ-SDK-052
    fn keep_image(&self, tmp: &Path, sha: &str) -> Result<(), String> {
        let dst = self.image_path(sha);
        let _g = lock(&self.sub_lock);
        if dst.exists() {
            fs::remove_file(tmp).map_err(|e| format!("{}: {e}", tmp.display()))
        } else {
            mkdir(&self.out.join("images"))?;
            fs::rename(tmp, &dst).map_err(|e| format!("{}: {e}", dst.display()))
        }
    }

    /// The input image of a recovery, built again from the write log if it was reclaimed.
    // TRLC-LINKS: REQ-SDK-052
    fn source_image(&self, key: &RecKey, src: &Source) -> Result<PathBuf, String> {
        match src {
            Source::Stage(p) if p.exists() => Ok(p.clone()),
            Source::Stage(p) => Err(format!(
                "the stage cut image {} is gone: delete its `done` file to cut again",
                p.display()
            )),
            Source::Cut(d) => {
                let p = self.image_path(&key.image);
                if p.exists() {
                    return Ok(p);
                }
                let dir = self.out.join("images");
                mkdir(&dir)?;
                let tmp = dir.join(format!("{}.rebuild", short(&key.image)));
                let line = self.emmc_cut(d, &tmp)?;
                let got = logcut::provenance(&line)?.out;
                if got != key.image {
                    let _ = fs::remove_file(&tmp);
                    return Err(format!(
                        "emmc-cut {} built image {got} again, it was {}",
                        d.text(),
                        key.image
                    ));
                }
                self.keep_image(&tmp, &got)?;
                Ok(p)
            }
        }
    }

    // ---- simulator runs ----------------------------------------------------------------

    /// The image arguments of `run` for input image `img`.
    // TRLC-LINKS: REQ-SDK-052
    fn image_args(&self, img: &Path) -> Vec<String> {
        let img = img.to_string_lossy().into_owned();
        if self.images == ImageMode::Delta && img.ends_with(".delta") {
            let base = self.c.base_image.to_string_lossy().into_owned();
            vec!["--emmc".into(), base, "--emmc-delta".into(), img]
        } else {
            vec!["--emmc".into(), img]
        }
    }

    /// The first words of every simulator run on `img`.
    // TRLC-LINKS: REQ-SDK-052
    fn run_start_args(&self, img: &Path) -> Vec<String> {
        let mut args = vec!["run".to_string(), "--exact".into()];
        args.extend(self.c.run_args.iter().cloned());
        args.extend(self.image_args(img));
        args
    }

    /// What serves a recovery of the card `img`: an image of ours as long as record 0 holds it whole.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-525
    fn service_of(&self, img: &Path) -> Result<Service, String> {
        let keys = Service::Keys { dsp: false };
        if self.ours.is_empty() {
            return Ok(keys);
        }
        let img = Image::open(img, (self.c.base_image.as_path(), self.base_sha.as_str()))?;
        let holds = |r: &Package| Ok::<_, String>(missing_records_image(&img, r)?.is_empty());
        for r in &self.ours {
            if holds(r)? {
                let maker =
                    matches!(self.job, Job::ByMaker) && holds(&part_of(&self.pkg, |i| i == 1))?;
                return Ok(if maker {
                    Service::Maker
                } else {
                    Service::Rescue
                });
            }
        }
        Ok(keys)
    }

    /// The option with which the client writes records 0/1, if the update has them.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-525
    fn host_option(&self, service: Service) -> Option<String> {
        let vendor = self.c.with_host.then_some("--send-host-records");
        let word = match service {
            Service::Rescue | Service::Late => Some("--rescue-unit"),
            Service::Keys { .. } | Service::Maker => vendor,
        };
        word.map(str::to_string)
    }

    /// Where a run saves its image, and the `run` arguments for it.
    // TRLC-LINKS: REQ-SDK-052
    fn out_args(&self, d: &Path) -> (PathBuf, Vec<String>) {
        if self.images == ImageMode::Delta {
            let p = d.join("out.delta");
            let s = p.to_string_lossy().into_owned();
            (p, vec!["--emmc-out-delta".into(), s])
        } else {
            let p = d.join("out.img");
            let s = p.to_string_lossy().into_owned();
            (p, vec!["--emmc-out".into(), s])
        }
    }

    /// Start the simulator with `args`, its output to `d/sim.log`, exporting on `port`.
    /// Refused if something already listens there: the client could reach another program's
    /// device.
    // TRLC-LINKS: REQ-SDK-052
    fn spawn_sim(&self, d: &Path, args: &[String], port: u16) -> Result<Child, String> {
        // a listener, or a connection that another program made from this port
        if let Err(e) = TcpListener::bind(("127.0.0.1", port)) {
            return Err(format!(
                "USB/IP port {port} is in use by another program (choose another port-base): {e}"
            ));
        }
        let log = d.join("sim.log");
        let f = fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
        let f2 = f.try_clone().map_err(|e| e.to_string())?;
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        self.sim_cmd(&a)
            .stdin(Stdio::null())
            .stdout(f)
            .stderr(f2)
            .spawn()
            .map_err(|e| format!("simulator: {e}"))
    }

    /// Stop a simulator: SIGTERM (it ends the run normally, writing its outputs), then kill it
    /// if it has not stopped within `stop-timeout`.
    // TRLC-LINKS: REQ-SDK-052
    fn stop(&self, ch: &mut Child) -> Option<ExitStatus> {
        if let Ok(Some(s)) = ch.try_wait() {
            return Some(s);
        }
        let _ = Command::new("kill")
            .args(["-TERM", &ch.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        self.wait(ch, self.c.stop_timeout).or_else(|| {
            let _ = ch.kill();
            ch.wait().ok()
        })
    }

    /// Wait up to `t` for a process to end.
    // TRLC-LINKS: REQ-SDK-052
    fn wait(&self, ch: &mut Child, t: Duration) -> Option<ExitStatus> {
        let t0 = Instant::now();
        loop {
            match ch.try_wait() {
                Ok(Some(s)) => return Some(s),
                Ok(None) if t0.elapsed() < t => std::thread::sleep(self.c.poll.min(t)),
                _ => return None,
            }
        }
    }

    /// Wait for the device export on `port`; `false` if the simulator ended or the export
    /// timeout passed first.
    // TRLC-LINKS: REQ-SDK-052
    fn wait_export(&self, ch: &mut Child, port: u16) -> bool {
        let t0 = Instant::now();
        loop {
            if exported(port) {
                return true;
            }
            if !matches!(ch.try_wait(), Ok(None)) || t0.elapsed() > self.c.export_timeout {
                return false;
            }
            std::thread::sleep(self.c.poll);
        }
    }

    /// Wait until `service` is the one that a client finds, from the simulator's log and the file with its
    /// simulated time; `false` as for [`Sweep::wait_export`]. What serves from power-on needs no wait.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
    fn wait_service(&self, ch: &mut Child, service: Service, (log, clock): (&Path, &Path)) -> bool {
        let there = |t: &str| match service {
            Service::Keys { .. } | Service::Rescue => true,
            Service::Maker => logcut::maker_serves(t),
            Service::Late => {
                let last = gate::image_starts(t).into_iter().nth(1);
                let now = read_text(clock).trim().parse::<f64>().ok();
                let past = |at: f64| now.is_some_and(|n| n > at + logcut::RESCUE_TIME);
                last.is_some_and(|s| past(s.at))
            }
        };
        let t0 = Instant::now();
        loop {
            if there(&read_text(log)) {
                return true;
            }
            if !matches!(ch.try_wait(), Ok(None)) || t0.elapsed() > self.c.export_timeout {
                return false;
            }
            std::thread::sleep(self.c.poll);
        }
    }

    /// One simulator run on `img` with a client update (`client`: the package and its
    /// options): the simulator starts, the client runs once the device is exported, then the
    /// simulator is stopped. Returns the client's exit status (`None`: the client never ran;
    /// its update log is then empty, an update that did not happen).
    // TRLC-LINKS: REQ-SDK-052
    fn run_with_client(
        &self,
        d: &Path,
        sim: SimStart<'_>,
        client: &[String],
    ) -> Result<Option<i32>, String> {
        let SimStart {
            img,
            inputs,
            dsp,
            verdict,
            fault,
            service,
        } = sim;
        let port = self.ports.take();
        let addr = format!("127.0.0.1:{}", port.port);
        let mut args = self.run_start_args(img);
        args.extend([
            "--inputs".into(),
            inputs.to_string_lossy().into_owned(),
            "--usbip".into(),
            addr.clone(),
        ]);
        args.extend(self.out_args(d).1);
        args.push("--forever".into());
        if verdict != Watch::No {
            args.extend([
                "--verdict".into(),
                self.c.rules.to_string_lossy().into_owned(),
            ]);
        }
        if let Some(f) = fault {
            args.extend(["--emmc-read-error".into(), f.into()]);
        }
        if verdict == Watch::Held {
            args.push("--verdict-hold".into());
        }
        let clock = d.join("time");
        if service == Service::Late {
            args.extend(["--time-file".into(), clock.to_string_lossy().into_owned()]);
        }
        if !dsp {
            args.push("--no-dsp".into());
        }
        let _ = fs::remove_file(d.join("upd.log"));
        let mut ch = self.spawn_sim(d, &args, port.port)?;
        let sim_log = d.join("sim.log");
        let up = self.wait_service(&mut ch, service, (&sim_log, &clock))
            && self.wait_export(&mut ch, port.port);
        if !up {
            let status = self.stop(&mut ch);
            finished(&d.join("sim.log"), status)?;
            write_atomic(&d.join("upd.log"), b"")?;
            return Ok(None);
        }
        let a = self.update_args(d, client, addr);
        let rc = self.client_status(&a, &d.join("upd.out"));
        let status = self.stop(&mut ch);
        finished(&d.join("sim.log"), status)?;
        if !d.join("upd.log").exists() {
            write_atomic(&d.join("upd.log"), b"")?;
        }
        Ok(Some(rc?.code().unwrap_or(-1)))
    }

    /// The words of a client update (`client`: the package and its options) of the device at
    /// `addr`, with its files in `d`.
    // TRLC-LINKS: REQ-SDK-052
    fn update_args(&self, d: &Path, client: &[String], addr: String) -> Vec<String> {
        let mut a = vec!["update".to_string()];
        a.extend(client.iter().cloned());
        a.extend(["--usbip".into(), addr]);
        a.extend(self.c.client_args.iter().cloned());
        for (k, f) in [
            ("--sim-log", "sim.log"),
            ("--log", "upd.log"),
            ("--runs", "runs.txt"),
        ] {
            a.extend([k.to_string(), d.join(f).to_string_lossy().into_owned()]);
        }
        a
    }

    /// Run the client with `args`, its output into the file `out`.
    // TRLC-LINKS: REQ-SDK-052
    fn client_status(&self, args: &[String], out: &Path) -> Result<ExitStatus, String> {
        let f = fs::File::create(out).map_err(|e| format!("{}: {e}", out.display()))?;
        let f2 = f.try_clone().map_err(|e| e.to_string())?;
        self.client_cmd(args)?
            .stdin(Stdio::null())
            .stdout(f)
            .stderr(f2)
            .status()
            .map_err(|e| format!("client: {e}"))
    }

    /// A stage item's cut run (`update PKG --sim-cut ITEM` from the parent's input image, the
    /// DSPs on, no inputs), then what its recovery needs.
    // TRLC-LINKS: REQ-SDK-052
    fn stage(&self, item: &str, pool: &Pool) -> Result<(), String> {
        let d = self.out.join("stage").join(stem(item));
        mkdir(&d)?;
        if read_done(&d).is_none() {
            self.cut_stage(item, &d)?;
        }
        let outcome = match self.stage_recovery(item, &d) {
            Ok(key) => {
                self.recover_stage(&key, &d, pool)?;
                StageOutcome::Recover(key)
            }
            Err(e) => StageOutcome::Failed(e),
        };
        lock(&self.st).stages.insert(item.to_string(), outcome);
        Ok(())
    }

    /// The cut run of a stage item, in `d`.
    // TRLC-LINKS: REQ-SDK-052
    fn cut_stage(&self, item: &str, d: &Path) -> Result<(), String> {
        let t0 = Instant::now();
        let pkg = self.c.package.to_string_lossy().into_owned();
        let mut client = vec![pkg, "--sim-cut".into(), item.into()];
        let service = self.service_of(&self.c.base_image)?;
        client.extend(self.host_option(service));
        if service == Service::Maker && !self.twin_first {
            client.push("--record0-first".into());
        }
        let from = SimStart {
            img: &self.c.base_image,
            inputs: &self.empty,
            dsp: true,
            // the start of the maker's firmware shows in a milestone of the rules
            verdict: match service {
                Service::Maker => Watch::Held,
                _ => Watch::No,
            },
            fault: None,
            service,
        };
        let rc = self.run_with_client(d, from, &client)?;
        write_done(
            d,
            &[
                ("rc", rc.map_or("-".into(), |r| r.to_string())),
                ("wall", t0.elapsed().as_secs().to_string()),
            ],
        )?;
        self.log(&format!("stage cut {item} rc={rc:?}"));
        Ok(())
    }

    /// Queue the recovery `key` of the stage cut in `d`, unless one of the same image and record
    /// runs or ran.
    // TRLC-LINKS: REQ-SDK-052
    fn recover_stage(&self, key: &RecKey, d: &Path, pool: &Pool) -> Result<(), String> {
        let (img, _) = self.out_args(d);
        let mut st = lock(&self.st);
        if st.recs.contains_key(key) {
            if !self.c.keep_cut_images {
                let _ = fs::remove_file(&img);
            }
            return Ok(());
        }
        let dir = self.rec_dir(key);
        let done = read_done(&dir).is_some();
        let source = Source::Stage(img.clone());
        st.recs.insert(key.clone(), RecJob { source, dir, done });
        if done {
            drop(st);
            return self.after_recovery(key, pool);
        }
        *st.refs.entry(img).or_default() = 1;
        pool.push(self.rec_prio(key), Task::Recovery(key.clone()));
        Ok(())
    }

    /// The recovery a stage cut run needs, from what the gate reads: it must have stopped at
    /// `SIM-CUT ITEM` without completing and saved an image; the record the recovery must hold is
    /// the one [`logcut::damaged_record`] names. `Err`: why there is none.
    // TRLC-LINKS: REQ-SDK-052
    fn stage_recovery(&self, item: &str, d: &Path) -> Result<RecKey, String> {
        let upd = read_text(&d.join("upd.log"));
        if !logcut::stopped_at(&upd, item) || logcut::update_facts(&upd).complete.is_some() {
            return Err(format!(
                "the cut run did not stop at SIM-CUT {item} (see {})",
                d.join("upd.out").display()
            ));
        }
        let sim = read_text(&d.join("sim.log"));
        let sha = logcut::emmc_out(&sim).ok_or(format!(
            "the cut run saved no image (see {})",
            d.join("sim.log").display()
        ))?;
        let record =
            SimCut::parse(item).and_then(|c| logcut::damaged_record(&c, &upd).trim().parse().ok());
        let st = lock(&self.st);
        // any record will do: join a recovery of the same image if there is one
        let record = record
            .or_else(|| st.recs.keys().find(|k| k.image == sha).map(|k| k.record))
            .filter(|_| !self.whole())
            .unwrap_or(self.any_record);
        let key = RecKey {
            image: sha.to_string(),
            record,
        };
        // the image is reclaimed once its recovery is done; without it only a done one will do
        let (img, _) = self.out_args(d);
        let known = st.recs.contains_key(&key) || read_done(&self.rec_dir(&key)).is_some();
        if !img.exists() && !known {
            return Err(format!(
                "the cut run's image {} is gone and its recovery not done: delete {} to cut again",
                img.display(),
                d.join("done").display()
            ));
        }
        Ok(key)
    }

    // TRLC-LINKS: REQ-SDK-052
    fn rec_dir(&self, key: &RecKey) -> PathBuf {
        self.out
            .join("rec")
            .join(format!("{}-r{}", short(&key.image), key.record))
    }

    /// Larger records first: a record's size decides its recovery's time.
    // TRLC-LINKS: REQ-SDK-052
    fn rec_prio(&self, key: &RecKey) -> u64 {
        self.sizes.get(&key.record).copied().unwrap_or(0)
    }

    /// One recovery: from the cut image, the recovery keys held, without the DSPs, the client
    /// writing the record's sub-package with the reduced inspection. With `dsp-fallback`, a
    /// run that does not end `recovered` runs again with the DSPs (in `DIR-dsp`).
    // TRLC-LINKS: REQ-SDK-052
    fn recovery(&self, key: &RecKey, pool: &Pool) -> Result<(), String> {
        let job = lock(&self.st)
            .recs
            .get(key)
            .cloned()
            .ok_or("no such recovery")?;
        if read_done(&job.dir).is_none() {
            self.recover(key, &job)?;
        }
        self.after_recovery(key, pool)
    }

    /// The recoveries write a whole package, whatever record the cut damaged.
    // TRLC-LINKS: REQ-SDK-052
    fn whole(&self) -> bool {
        self.rescue.is_some() || matches!(self.job, Job::Undo(_))
    }

    /// The runs of the recovery `key`, and what they left (`done`).
    // TRLC-LINKS: REQ-SDK-052
    fn recover(&self, key: &RecKey, job: &RecJob) -> Result<(), String> {
        let img = self.source_image(key, &job.source)?;
        // with the rescue image the whole package, as its user writes it
        let pkg = match (&self.job, &self.c.maker) {
            (Job::Undo(_), Some(maker)) => maker.clone(),
            _ if self.whole() => self.c.package.clone(),
            _ => self.subpkg(key.record)?,
        };
        let service = match self.service_of(&img)? {
            Service::Rescue if lock(&self.st).late.contains(&key.image) => Service::Late,
            s => s,
        };
        let fault = self.fault(&job.source)?;
        let from = (img.as_path(), fault.as_deref());

        mkdir(&job.dir)?;
        let t0 = Instant::now();
        let first = self.recover_once(&job.dir, (from, &pkg), service)?;
        let again = match service {
            Service::Rescue | Service::Late | Service::Maker => None,
            Service::Keys { .. } => self.recover_again(key, job, (from, &pkg))?,
        };
        let (run, rc) = again.map_or((None, first), |(run, rc)| (Some(run), rc));
        let mut done = vec![
            ("rc", rc.map_or("-".into(), |r| r.to_string())),
            ("pkg", pkg.to_string_lossy().into_owned()),
        ];
        done.extend(run.map(|r| ("run", r.to_string())));
        let fin = self.keep_final(&run_dir(&job.dir, run))?;
        done.push(("final", fin.unwrap_or_else(|| "-".into())));
        // the run with the DSPs starts from the cut card, the second power-on from what the first left
        let mut left = fault;
        for d in [
            (run == Some("second")).then(|| ignored_dir(&job.dir)),
            Some(run_dir(&job.dir, run)),
        ]
        .into_iter()
        .flatten()
        {
            left = self.fault_after(&d, left)?;
        }
        done.extend(left.map(|f| ("fault", f)));
        done.push(("wall", t0.elapsed().as_secs().to_string()));
        write_done(&job.dir, &done)?;
        self.log(&format!(
            "recovery {} r{} rc={first:?} {} s",
            short(&key.image),
            key.record,
            t0.elapsed().as_secs()
        ));
        Ok(())
    }

    /// The second run of a recovery whose first did not end `recovered`: from the image the unit
    /// left when it ignored the keys (`second`), or with `dsp-fallback` from the cut image `img`
    /// again, with the DSPs (`dsp`). Returns which ([`run_dir`]) and the client's exit code;
    /// `None`: no second run.
    // TRLC-LINKS: REQ-SDK-052
    fn recover_again(
        &self,
        key: &RecKey,
        job: &RecJob,
        ((img, fault), pkg): (FaultyCard<'_>, &Path),
    ) -> Result<Option<(&'static str, Option<i32>)>, String> {
        let first = logcut::verdict(&read_text(&job.dir.join("sim.log")));
        if first.is_some_and(|v| v.word == "recovered") {
            return Ok(None);
        }
        let (run, from, why) = if let Some(left) = self.keys_ignored(job, (img, fault))? {
            let why = ": the unit ignored the keys at the first power-on and started normally; \
                       second power-on";
            ("second", left, why)
        } else if self.c.dsp_fallback {
            let why = " without DSPs did not end recovered; with DSPs";
            ("dsp", img.to_path_buf(), why)
        } else {
            return Ok(None);
        };
        let d = run_dir(&job.dir, Some(run));
        mkdir(&d)?;
        let fault = match run {
            "dsp" => fault.map(String::from),
            _ => self.fault_after(&ignored_dir(&job.dir), fault.map(String::from))?,
        };
        let from = (from.as_path(), fault.as_deref());
        let rc = self.recover_once(&d, (from, pkg), Service::Keys { dsp: run == "dsp" })?;
        self.log(&format!(
            "recovery {} r{}{why} rc={rc:?}",
            short(&key.image),
            key.record
        ));
        if !self.c.keep_cut_images {
            let _ = fs::remove_file(self.out_args(&job.dir).0);
        }
        Ok(Some((run, rc)))
    }

    /// The first power-on after a cut of the parent's end phase, when the run without the DSPs
    /// ended undecided before any update mode: the parent's end mark makes the unit start
    /// normally whatever keys are held, once. This runs that start with the DSPs and the keys
    /// held, as the owner would see it (a normal boot with its session, [`Sweep::boot_once`]),
    /// into `DIR-ignored`. Returns the image it left if the keys were indeed ignored; the
    /// recovery then runs from it. The gate accepts this once per cut, named in the results line.
    // TRLC-LINKS: REQ-SDK-052
    fn keys_ignored(&self, job: &RecJob, card: FaultyCard<'_>) -> Result<Option<PathBuf>, String> {
        let end = matches!(&job.source, Source::Cut(d) if d.record == "end");
        let first = read_text(&job.dir.join("sim.log"));
        let open = logcut::verdict(&first).is_some_and(|v| v.word == "undecided");
        if !end || !open || logcut::entered(&first) {
            return Ok(None);
        }
        let d = ignored_dir(&job.dir);
        mkdir(&d)?;
        let (_, irc) = self.boot_once(&d, card, &self.c.keys)?;
        let log = read_text(&d.join("sim.log"));
        let normal = logcut::verdict(&log).is_some_and(|v| logcut::served(&v));
        let out = self.out_args(&d).0;
        let ignored = normal && !logcut::entered(&log);
        let ended = irc == Some(0) && out.exists();
        Ok((ignored && ended).then_some(out))
    }

    /// The read fault that the run in `d` left on a card that had `fault`.
    // TRLC-LINKS: REQ-SDK-052
    fn fault_after(&self, d: &Path, fault: Option<String>) -> Result<Option<String>, String> {
        let log = d.join("sim.log");
        logcut::fault_left(&read_text(&log), fault.as_deref())
            .map(|f| f.map(String::from))
            .map_err(|e| format!("{}: {e}", log.display()))
    }

    /// The read fault that the cut image of `src` stands for: the sector that the cut left unreadable.
    // TRLC-LINKS: REQ-SDK-052
    fn fault(&self, src: &Source) -> Result<Option<String>, String> {
        let Source::Cut(d) = src else {
            return Ok(None);
        };
        if !d.unreadable() {
            return Ok(None);
        }
        let prov = self.out.join("cuts").join(stem(&d.text())).join("cut.prov");
        let p = logcut::provenance(&read_text(&prov))
            .map_err(|e| format!("{}: {e}", prov.display()))?;
        Ok(Some(logcut::read_error(p.lba)))
    }

    /// One recovery run in `d`, from the image `img` (with this read fault) with the package `pkg`.
    // TRLC-LINKS: REQ-SDK-052
    fn recover_once(
        &self,
        d: &Path,
        ((img, fault), pkg): (FaultyCard<'_>, &Path),
        service: Service,
    ) -> Result<Option<i32>, String> {
        let (inputs, dsp) = match service {
            Service::Keys { dsp } => (&self.c.keys, dsp),
            Service::Rescue | Service::Late | Service::Maker => (&self.empty, true),
        };
        let mut client = vec![
            pkg.to_string_lossy().into_owned(),
            "--reduced-inspect".into(),
            // update mode: cmd 10 may overwrite the start of the card there
            "--no-reset".into(),
        ];
        client.extend(self.host_option(service));
        let start = SimStart {
            img,
            inputs,
            dsp,
            // the rules of an install end a run at the start of the rescue image's service
            verdict: match service {
                Service::Keys { .. } => Watch::ToTheEnd,
                Service::Rescue | Service::Late | Service::Maker => Watch::Held,
            },
            fault,
            service,
        };
        self.run_with_client(d, start, &client)
    }

    /// Keep a recovery's saved image once per content: `finals/SHA.img` (the first copy is
    /// moved there, later identical ones are deleted). Returns its SHA-256.
    // TRLC-LINKS: REQ-SDK-052
    fn keep_final(&self, d: &Path) -> Result<Option<String>, String> {
        let Some(sha) = logcut::emmc_out(&read_text(&d.join("sim.log"))).map(String::from) else {
            return Ok(None);
        };
        let (img, _) = self.out_args(d);
        if !img.exists() {
            return Ok(None);
        }
        let dst = self.final_path(&sha);
        let _g = lock(&self.sub_lock);
        if dst.exists() {
            fs::remove_file(&img).map_err(|e| format!("{}: {e}", img.display()))?;
        } else {
            mkdir(&self.out.join("finals"))?;
            fs::rename(&img, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        }
        Ok(Some(sha))
    }

    // TRLC-LINKS: REQ-SDK-052
    fn final_path(&self, sha: &str) -> PathBuf {
        self.out
            .join("finals")
            .join(format!("{sha}.{}", self.ext()))
    }

    /// After a recovery: free its input image once no recovery needs it, and boot its final
    /// image if no boot of it is queued.
    // TRLC-LINKS: REQ-SDK-052
    fn after_recovery(&self, key: &RecKey, pool: &Pool) -> Result<(), String> {
        let mut st = lock(&self.st);
        let Some(job) = st.recs.get_mut(key) else {
            return Ok(());
        };
        job.done = true;
        let src = match &job.source {
            Source::Cut(_) => self.image_path(&key.image),
            Source::Stage(p) => p.clone(),
        };
        let dir = job.dir.clone();
        self.release(&mut st, &src);
        if let Some(boot) = boot_task(&mut st, &dir) {
            pool.push(1, boot);
        }
        Ok(())
    }

    /// A recovery that started from the stored image `src` is done: the last one frees it.
    // TRLC-LINKS: REQ-SDK-052
    fn release(&self, st: &mut State, src: &Path) {
        let Some(n) = st.refs.get_mut(src) else {
            return;
        };
        *n = n.saturating_sub(1);
        if *n == 0 && !self.c.keep_cut_images {
            let _ = fs::remove_file(src);
        }
    }

    /// The two cold boots of a final image ([`Sweep::normal_start`]): the first from the final
    /// image, the second from the image the first one left.
    // TRLC-LINKS: REQ-SDK-052
    fn boot(&self, card: &CardId) -> Result<(), String> {
        let d = self.boot_dir(card);
        mkdir(&d)?;
        if read_done(&d).is_some() {
            return Ok(());
        }
        let t0 = Instant::now();
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let img = self.final_path(&card.sha);
        if let Job::SelfUpdate(twin) = &self.job {
            self.refused(&d.join(REFUSED), &img, twin)?;
        }
        let one = self.normal_start(&d, &img, card)?;
        let mut done = vec![("start", path(&one.dir)), ("from", path(&one.from))];
        let out = self.out_args(&one.dir).0;
        let left = logcut::emmc_out(&read_text(&one.dir.join("sim.log"))).map(String::from);
        if let Some(left) = left.filter(|_| out.exists()) {
            let card = CardId {
                sha: left,
                fault: self.fault_after(&one.dir, card.fault.clone())?,
            };
            let two = self.normal_start(&d.join("second"), &out, &card)?;
            done.extend([("start2", path(&two.dir)), ("from2", path(&two.from))]);
        }
        done.push(("wall", t0.elapsed().as_secs().to_string()));
        write_done(&d, &done)?;
        self.log(&format!("{} {} s", boot_name(card), t0.elapsed().as_secs()));
        Ok(())
    }

    /// After a self-update: the client tries to write `twin`, the maker's record 1 alone, to the unit with
    /// the card `img`, in `d`. The gate judges what the unit said; the card it left is not kept.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
    fn refused(&self, d: &Path, img: &Path, twin: &Package) -> Result<(), String> {
        mkdir(d)?;
        let pkg = d.join("record1.hxf");
        let bytes = twin.to_bytes(None).map_err(|e| format!("record 1: {e}"))?;
        write_atomic(&pkg, &bytes)?;
        let client = [
            pkg.to_string_lossy().into_owned(),
            "--reduced-inspect".into(),
            "--no-reset".into(),
            "--rescue-unit".into(),
        ];
        let start = SimStart {
            img,
            inputs: &self.empty,
            dsp: true,
            verdict: Watch::Held,
            fault: None,
            service: Service::Rescue,
        };
        let rc = self.run_with_client(d, start, &client)?;
        let _ = fs::remove_file(self.out_args(d).0);
        self.log(&format!("record 1 to {} rc={rc:?}", img.display()));
        Ok(())
    }

    /// The normal start from `img` (its content's SHA-256: `sha`), without inputs: run in `d`,
    /// or the one that already ran from an image holding the same card. The hash finds that
    /// one; the two images are then compared sector by sector. Only a start that counts (a
    /// client served after the normal start, its session successful) stands for another, and
    /// is kept when the driver runs again.
    // TRLC-LINKS: REQ-SDK-052
    fn normal_start(&self, d: &Path, img: &Path, card: &CardId) -> Result<StartRun, String> {
        let mine = StartRun {
            dir: d.to_path_buf(),
            from: img.to_path_buf(),
        };
        let claim = match self.starts.claim(card) {
            Ok(r) if self.same_card(img, &r.from)? => {
                self.log(&format!(
                    "start of {} shared from {}",
                    img.display(),
                    r.dir.display()
                ));
                return Ok(r);
            }
            // equal hashes, other content: a start of its own
            Ok(_) => None,
            Err(c) => Some(c),
        };
        self.run_start(d, img, card)?;
        if let Some(c) = claim.filter(|_| d.join(START).exists() && self.counts(d)) {
            c.finish(mine.clone());
        }
        Ok(mine)
    }

    /// The normal start from `img` in `d`, unless an earlier run of the driver finished it.
    // TRLC-LINKS: REQ-SDK-052
    fn run_start(&self, d: &Path, img: &Path, card: &CardId) -> Result<(), String> {
        mkdir(d)?;
        let marker = d.join(START);
        let was = format!("{} {}\n", img.display(), card.word());
        if read_text(&marker) == was && self.counts(d) {
            return Ok(());
        }
        let _ = fs::remove_file(&marker);
        let from = (img, card.fault.as_deref());
        let (rc, irc) = self.boot_once(d, from, &self.empty)?;
        self.log(&format!(
            "start of {} rc={rc:?} inspect={irc:?}",
            img.display()
        ));
        if irc == Some(0) {
            write_atomic(&marker, was.as_bytes())?;
        }
        Ok(())
    }

    /// The starts an earlier run of the driver finished, which later ones may share.
    // TRLC-LINKS: REQ-SDK-052
    fn known_starts(&self) {
        let boots = fs::read_dir(self.out.join("boot")).into_iter().flatten();
        let mut m = lock(&self.starts.by_image);
        let boots = boots.filter_map(|e| e.ok().map(|e| e.path()));
        for dir in boots.flat_map(|d| [d.join("second"), d]) {
            let t = read_text(&dir.join(START));
            let words: Vec<&str> = t.split_whitespace().collect();
            let [img, sha, fault] = words[..] else {
                continue;
            };
            if Path::new(img).exists() && self.counts(&dir) {
                let from = PathBuf::from(img);
                let card = CardId {
                    sha: sha.into(),
                    fault: Some(fault).filter(|f| *f != "-").map(String::from),
                };
                m.insert(card, Some(StartRun { dir, from }));
            }
        }
    }

    /// The start in `d` ended as one that counts, with its files in place.
    // TRLC-LINKS: REQ-SDK-052
    fn counts(&self, d: &Path) -> bool {
        let files = [self.out_args(d).0, d.join(WRITE_LOG), d.join("inspect.log")];
        logcut::verdict(&read_text(&d.join("sim.log"))).is_some_and(|v| logcut::served(&v))
            && files.iter().all(|f| f.exists())
    }

    /// The two image files hold the same card: length and every sector.
    // TRLC-LINKS: REQ-SDK-052
    fn same_card(&self, a: &Path, b: &Path) -> Result<bool, String> {
        if a == b {
            return Ok(true);
        }
        let base = (self.c.base_image.as_path(), self.base_sha.as_str());
        let (x, y) = (Image::open(a, base)?, Image::open(b, base)?);
        Ok(x.byte_len()? == y.byte_len()? && changed_sectors(&x, &y)?.is_empty())
    }

    /// One cold boot of `img` into `d`: the DSPs on, the `inputs` file, the verdict rules with
    /// `--verdict-hold`; once the device is exported and the log shows the normal start, a
    /// read-only `inspect` (its log `d/inspect.log` bound to `d/sim.log`), then the run is
    /// stopped. The run saves the image it leaves (`out_args`) and its writes. Returns the
    /// simulator's and the client's exit codes.
    // TRLC-LINKS: REQ-SDK-052
    fn boot_once(
        &self,
        d: &Path,
        (img, fault): FaultyCard<'_>,
        inputs: &Path,
    ) -> Result<(Option<i32>, Option<i32>), String> {
        let port = self.ports.take();
        let addr = format!("127.0.0.1:{}", port.port);
        let t0 = Instant::now();
        let mut args = self.run_start_args(img);
        args.extend([
            "--inputs".into(),
            inputs.to_string_lossy().into_owned(),
            "--usbip".into(),
            addr.clone(),
            "--verdict".into(),
            self.c.rules.to_string_lossy().into_owned(),
            "--verdict-hold".into(),
            "--forever".into(),
        ]);
        args.extend(self.out_args(d).1);
        args.extend([
            "--emmc-write-log".into(),
            d.join(WRITE_LOG).to_string_lossy().into_owned(),
        ]);
        if let Some(f) = fault {
            args.extend(["--emmc-read-error".into(), f.into()]);
        }
        let _ = fs::remove_file(d.join("inspect.log"));
        let mut ch = self.spawn_sim(d, &args, port.port)?;
        let log = d.join("sim.log");
        let mut irc = None;
        if self.wait_export(&mut ch, port.port) && self.wait_normal_boot(&mut ch, &log, t0) {
            irc = self.inspect(d, addr, log)?;
        }
        // the session is over (or never started): end the run, which writes the verdict
        let status = self.stop(&mut ch);
        finished(&d.join("sim.log"), status)?;
        Ok((status.and_then(|s| s.code()), irc))
    }

    /// The read-only session with a started unit at `addr`, bound to the simulator log `log`;
    /// returns the client's exit code.
    // TRLC-LINKS: REQ-SDK-052
    fn inspect(&self, d: &Path, addr: String, log: PathBuf) -> Result<Option<i32>, String> {
        let mut a = vec!["inspect".to_string(), "--usbip".into(), addr];
        a.extend(self.c.client_args.iter().cloned());
        for (k, p) in [("--log", d.join("inspect.log")), ("--sim-log", log)] {
            a.extend([k.to_string(), p.to_string_lossy().into_owned()]);
        }
        let status = self.client_status(&a, &d.join("inspect.out"))?;
        Ok(status.code())
    }

    /// Wait until the boot log shows the normal start (`T s milestone normal-boot`); `false` if
    /// the simulator ended or the boot timeout passed first.
    // TRLC-LINKS: REQ-SDK-052
    fn wait_normal_boot(&self, ch: &mut Child, log: &Path, t0: Instant) -> bool {
        let m = format!(" milestone {}", logcut::NORMAL_BOOT);
        loop {
            if read_text(log).lines().any(|l| l.trim().ends_with(&m)) {
                return true;
            }
            if !matches!(ch.try_wait(), Ok(None)) || t0.elapsed() > self.c.boot_timeout {
                return false;
            }
            std::thread::sleep(self.c.poll);
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    fn boot_dir(&self, card: &CardId) -> PathBuf {
        self.out.join("boot").join(card.name())
    }

    // ---- the whole sweep ---------------------------------------------------------------

    // TRLC-LINKS: REQ-SDK-052
    fn sweep(&self) -> Result<Summary, String> {
        let plan = self.plan()?;
        let keep = |d: &&String| {
            self.c.only.is_empty() || self.c.only.iter().any(|p| d.starts_with(p.as_str()))
        };
        let items: Vec<String> = plan.iter().filter(keep).cloned().collect();
        let (cuts, stages): (Vec<String>, Vec<String>) = items
            .iter()
            .cloned()
            .partition(|d| d.starts_with("logcut:"));
        let stages = if self.c.stages { stages } else { Vec::new() };
        self.log(&format!(
            "plan: {} items; {} stage items, {} log cuts; images {:?}",
            plan.len(),
            stages.len(),
            cuts.len(),
            self.images
        ));
        self.known_starts();
        let made = self.make_cuts(&cuts);
        let tasks = self.group(&made);
        let images: BTreeSet<&str> = made.iter().map(|m| m.image.as_str()).collect();
        self.log(&format!(
            "{} cuts -> {} distinct images, {} recoveries",
            made.len(),
            images.len(),
            lock(&self.st).recs.len()
        ));
        let mut init: Vec<(u64, Task)> = stages
            .iter()
            .map(|s| (u64::MAX, Task::Stage(s.clone())))
            .collect();
        init.extend(tasks);
        let pool = Pool::new(init);
        std::thread::scope(|sc| {
            for _ in 0..self.c.jobs {
                sc.spawn(|| self.work(&pool));
            }
        });
        let mut sum = self.results(&made, &stages)?;
        sum.items = items.len();
        sum.images = images.len();
        let st = lock(&self.st);
        sum.recoveries = st.recs.len();
        sum.boots = st.boots.len();
        Ok(sum)
    }

    /// Do the tasks of `pool` until none is left; a task that fails is logged.
    // TRLC-LINKS: REQ-SDK-052
    fn work(&self, pool: &Pool) {
        while let Some(t) = pool.next() {
            let (what, r) = match &t {
                Task::Stage(i) => (i.clone(), self.stage(i, pool)),
                Task::Recovery(k) => (k.name(), self.recovery(k, pool)),
                Task::Boot(c) => (boot_name(c), self.boot(c)),
            };
            if let Err(e) = r {
                self.failed(what, e);
            }
            pool.finished();
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    fn failed(&self, what: String, e: String) {
        self.log(&format!("FAILED {what}: {e}"));
        lock(&self.st).errors.insert(what, e);
    }

    /// Build every log cut (in parallel); a cut that fails is logged and has no line.
    // TRLC-LINKS: REQ-SDK-052
    fn make_cuts(&self, cuts: &[String]) -> Vec<CutInfo> {
        if self.batch {
            self.batch_cuts(cuts);
        }
        let next = Mutex::new(cuts.iter());
        let made = Mutex::new(Vec::new());
        std::thread::scope(|sc| {
            for _ in 0..self.c.jobs {
                sc.spawn(|| self.cut_all(&next, &made));
            }
        });
        let mut v = made
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        v.sort_by(|a, b| a.item.cmp(&b.item));
        v
    }

    /// Build the cuts `next` hands out into `made`.
    // TRLC-LINKS: REQ-SDK-052
    fn cut_all(&self, next: &Mutex<std::slice::Iter<'_, String>>, made: &Mutex<Vec<CutInfo>>) {
        loop {
            let Some(item) = lock(next).next() else {
                return;
            };
            match self.make_cut(item) {
                Ok(m) => lock(made).push(m),
                Err(e) => {
                    self.log(&format!("FAILED cut {item}: {e}"));
                    lock(&self.st).errors.insert(item.clone(), e);
                }
            }
        }
    }

    /// Build the cuts not built yet with `emmc-cut --plan` (many cuts in one pass over the
    /// write log; each provenance line and image as the single command makes them), in
    /// batches of [`CUT_BATCH`] full images or all deltas at once. A batch that fails is left
    /// to the single command, cut by cut.
    // TRLC-LINKS: REQ-SDK-052
    fn batch_cuts(&self, cuts: &[String]) {
        let todo: Vec<(&String, Desc, PathBuf)> = cuts
            .iter()
            .filter_map(|item| {
                let dir = self.out.join("cuts").join(stem(item));
                let d = Desc::parse(item)?;
                (!dir.join("cut.prov").exists())
                    .then(|| (item, d, dir.join(format!("cut.{}", self.ext()))))
            })
            .collect();
        let size = if self.images == ImageMode::Delta {
            todo.len().max(1)
        } else {
            CUT_BATCH
        };
        // one call has one value for its erased sectors
        let (ff, zero): (Vec<_>, Vec<_>) =
            (todo.into_iter()).partition(|(_, d, _)| d.made_as().1 == logcut::ERASED_FF);
        let chunks = zero.chunks(size).chain(ff.chunks(size));
        for (k, chunk) in chunks.enumerate() {
            if let Err(e) = self.batch(k, chunk) {
                self.log(&format!("cut batch {k} failed, cutting one by one: {e}"));
            }
        }
    }

    /// One `emmc-cut --plan` batch.
    // TRLC-LINKS: REQ-SDK-052
    fn batch(&self, k: usize, chunk: &[(&String, Desc, PathBuf)]) -> Result<(), String> {
        for dir in chunk.iter().filter_map(|(_, _, out)| out.parent()) {
            mkdir(dir)?;
        }
        let line = |d: &Desc, out: &Path| {
            let seed = d.seed.map_or("-".into(), |s| s.to_string());
            format!("{} {} {seed} {}\n", d.at, d.made_as().0, out.display())
        };
        let plan: String = chunk.iter().map(|(_, d, out)| line(d, out)).collect();
        let erased = chunk.first().map_or(logcut::ERASED, |c| c.1.made_as().1);
        let erased = format!("{erased:#04x}");
        let pf = self.out.join("cuts").join(format!("batch-{k}.txt"));
        write_atomic(&pf, plan.as_bytes())?;
        let (base, log, pfs, jobs) = (
            self.c.base_image.to_string_lossy().into_owned(),
            self.c.write_log.to_string_lossy().into_owned(),
            pf.to_string_lossy().into_owned(),
            self.c.jobs.to_string(),
        );
        let mut args = vec![
            "emmc-cut",
            "--base",
            &base,
            "--log",
            &log,
            "--plan",
            &pfs,
            "--jobs",
            &jobs,
            "--erased-byte",
            &erased,
        ];
        if self.images == ImageMode::Delta {
            args.push("--delta");
        }
        let (r, lines) = self.provenance_lines(&args, "emmc-cut --plan")?;
        if !r.status.success() || lines.len() != chunk.len() {
            return Err(format!(
                "{}, {} provenance lines for {} cuts: {}",
                r.status,
                lines.len(),
                chunk.len(),
                String::from_utf8_lossy(&r.stderr).trim()
            ));
        }
        for (cut, line) in chunk.iter().zip(&lines) {
            self.keep_cut(cut, line)?;
        }
        self.log(&format!("cut batch {k}: {} cuts", chunk.len()));
        Ok(())
    }

    /// Keep the image of a cut made in a batch, and its provenance `line`.
    // TRLC-LINKS: REQ-SDK-052
    fn keep_cut(
        &self,
        (item, d, out): &(&String, Desc, PathBuf),
        line: &str,
    ) -> Result<(), String> {
        let p = logcut::provenance(line)?;
        if p.at != d.at || !logcut::same_tear(&p.tear, d.made_as().0) || p.seed != d.seed {
            return Err(format!("{item}: provenance {line} is another cut's"));
        }
        self.keep_image(out, &p.out)?;
        let prov = self.out.join("cuts").join(stem(item)).join("cut.prov");
        write_atomic(&prov, format!("{line}\n").as_bytes())
    }

    /// One recovery per cut image and damaged record; a cut that damaged no record (an
    /// end-store cut) joins a recovery of its image, or the [`Config::any_record`] one.
    /// Registers the recoveries and returns those still to run.
    // TRLC-LINKS: REQ-SDK-052
    fn group(&self, made: &[CutInfo]) -> Vec<(u64, Task)> {
        let mut tasks = Vec::new();
        let mut st = lock(&self.st);
        st.late = self.late(made);
        for (key, desc) in self.needed(made) {
            let dir = self.rec_dir(&key);
            let done = read_done(&dir).is_some();
            if !done {
                let n = st.refs.entry(self.image_path(&key.image)).or_default();
                *n = n.saturating_add(1);
                tasks.push((self.rec_prio(&key), Task::Recovery(key.clone())));
            }
            let source = Source::Cut(desc);
            st.recs.insert(key, RecJob { source, dir, done });
        }
        // finished recoveries: boot their images; images no recovery needs are reclaimed
        let done: Vec<RecKey> = st
            .recs
            .iter()
            .filter(|(_, j)| j.done)
            .map(|(k, _)| k.clone())
            .collect();
        for k in done {
            tasks.extend(boot_task(&mut st, &self.rec_dir(&k)).map(|t| (1, t)));
            self.reclaim(&st, &self.image_path(&k.image));
        }
        tasks
    }

    /// Way back (b) with record 1 written first: one cut image per kind of damage of its header, whose
    /// recovery waits for the failed start of the maker's firmware. A torn size first among the mixed ones.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
    fn late(&self, made: &[CutInfo]) -> BTreeSet<String> {
        if !matches!(self.job, Job::ByMaker) || !self.twin_first {
            return BTreeSet::new();
        }
        let torn_size = |d: &Desc| matches!(logcut::Tear::parse(&d.tear), Some(logcut::Tear::Partial(n)) if (13..16).contains(&n));
        let mut cuts: Vec<&CutInfo> = made.iter().collect();
        cuts.sort_by_key(|m| (!torn_size(&m.desc), m.desc.at));
        let mut by_kind = BTreeMap::new();
        for m in cuts {
            if let Some(k) = logcut::damage(&m.desc) {
                by_kind.entry(k).or_insert_with(|| m.image.clone());
            }
        }
        by_kind.into_values().collect()
    }

    /// Remove the stored image `img` if no recovery needs it.
    // TRLC-LINKS: REQ-SDK-052
    fn reclaim(&self, st: &State, img: &Path) {
        if !st.refs.contains_key(img) && !self.c.keep_cut_images {
            let _ = fs::remove_file(img);
        }
    }

    /// The recoveries the cuts `made` need, each with the cut whose image it starts from.
    // TRLC-LINKS: REQ-SDK-052
    fn needed(&self, made: &[CutInfo]) -> Vec<(RecKey, Desc)> {
        let mut by_image: BTreeMap<&str, Vec<&CutInfo>> = BTreeMap::new();
        for m in made {
            by_image.entry(&m.image).or_default().push(m);
        }
        let mut v = Vec::new();
        for (img, ms) in by_image {
            let mut recs: BTreeSet<u32> = ms.iter().filter_map(|m| m.record).collect();
            if recs.is_empty() || self.whole() {
                recs = BTreeSet::from([self.any_record]);
            }
            v.extend(recs.into_iter().filter_map(|record| {
                let cut = ms
                    .iter()
                    .find(|m| m.record.is_none_or(|x| x == record))
                    .or(ms.first())?;
                let image = img.to_string();
                Some((RecKey { image, record }, cut.desc.clone()))
            }));
        }
        v
    }

    /// The recovery a log cut's line names: its image's recovery of its record, or for a cut
    /// that damaged none, the first recovery of its image.
    // TRLC-LINKS: REQ-SDK-052
    fn rec_of(&self, st: &State, m: &CutInfo) -> Option<RecKey> {
        st.recs
            .keys()
            .find(|k| {
                let whole = self.whole();
                k.image == m.image && m.record.is_none_or(|r| whole || r == k.record)
            })
            .cloned()
    }

    /// The recovery part of a results line and the driver's own verdict (`recovered=`): the
    /// client finished (exit 0) and both boots of the final image ended `recovered` with a
    /// client served after the normal start, and both sessions succeeded. The boot words name
    /// the files that exist (the gate refuses a line without them).
    // TRLC-LINKS: REQ-SDK-052
    fn recovery_words(&self, st: &State, key: &RecKey) -> Result<(Vec<String>, bool), String> {
        let dir = self.rec_dir(key);
        let why = |name: &str| st.errors.get(name).map_or("", String::as_str).to_string();
        let done = read_done(&dir)
            .ok_or_else(|| format!("the recovery did not finish: {}", why(&key.name())))?;
        let how = done.get("run").map(String::as_str);
        let run = run_dir(&dir, how);
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let mut w = vec![
            format!("sim-log={}", path(&run.join("sim.log"))),
            format!("update-log={}", path(&run.join("upd.log"))),
        ];
        if how == Some("second") {
            let d = ignored_dir(&dir);
            for (k, p) in [
                ("ignored-log", d.join("sim.log")),
                ("ignored-inspect", d.join("inspect.log")),
                ("ignored-image", self.out_args(&d).0),
                ("ignored-write-log", d.join(WRITE_LOG)),
            ] {
                w.push(format!("{k}={}", path(&p)));
            }
        }
        let fin = done.get("final").filter(|s| *s != "-");
        if let Some(sha) = fin {
            w.push(format!("final-image={}", path(&self.final_path(sha))));
        }
        if let Some(p) = done.get("pkg") {
            w.push(format!("recovery-pkg={p}"));
        }
        let mut boot_ok = false;
        if let Some(sha) = fin {
            let card = CardId {
                sha: sha.clone(),
                fault: done.get("fault").cloned(),
            };
            let failed = why(&boot_name(&card));
            if !failed.is_empty() {
                return Err(format!("a normal start did not finish: {failed}"));
            }
            if matches!(self.job, Job::SelfUpdate(_)) {
                let d = self.boot_dir(&card).join(REFUSED);
                for (k, f) in [
                    ("log", "sim.log"),
                    ("update-log", "upd.log"),
                    ("pkg", "record1.hxf"),
                ] {
                    w.push(format!("refused-{k}={}", path(&d.join(f))));
                }
            }
            boot_ok = self.boot_words(&card, &mut w);
        }
        let rc_ok = done.get("rc").map(String::as_str) == Some("0");
        Ok((w, rc_ok && boot_ok))
    }

    /// The boot words of a results line for final image `sha`, for the files that exist, and
    /// whether both starts counted. A start shared from another image names that image.
    // TRLC-LINKS: REQ-SDK-052
    fn boot_words(&self, card: &CardId, w: &mut Vec<String>) -> bool {
        let done = read_done(&self.boot_dir(card)).unwrap_or_default();
        let mut own = self.final_path(&card.sha);
        let mut ok = true;
        for (n, k, from) in [("boot", "start", "from"), ("boot2", "start2", "from2")] {
            let (Some(d), Some(from)) = (done.get(k).map(PathBuf::from), done.get(from)) else {
                return false;
            };
            let img = self.out_args(&d).0;
            let files = [
                ("log", d.join("sim.log")),
                ("inspect", d.join("inspect.log")),
                ("image", img.clone()),
                ("write-log", d.join(WRITE_LOG)),
            ];
            let there = files.iter().filter(|(_, p)| p.exists());
            w.extend(there.map(|(word, p)| format!("{n}-{word}={}", p.display())));
            if Path::new(from) != own {
                w.push(format!("{n}-shared-from={from}"));
            }
            ok &= d.join(START).exists() && self.counts(&d);
            own = img;
        }
        ok
    }

    /// Write `results.txt` (the lines the gate accepts) and `failed.txt` (items without a
    /// line, and why), checking every line with the gate's [`Verifier`].
    // TRLC-LINKS: REQ-SDK-052
    fn results(&self, made: &[CutInfo], stages: &[String]) -> Result<Summary, String> {
        let (lines, mut failed) = self.lines(made, stages);
        // the gate's own checks: a line it would refuse goes to failed.txt
        let mut v = verifier(&self.pkg, self.c.with_host, (&self.ours, &self.job));
        if let Some(p) = &self.c.allow_changed {
            v.allow(p)?;
        }
        let (kept, cuts) = accepted(&mut v, lines, &mut failed);
        let text: String = kept.iter().map(|l| format!("{l}\n")).collect();
        write_atomic(&self.out.join("results.txt"), text.as_bytes())?;
        let ftext: String = failed.iter().map(|(k, e)| format!("{k} {e}\n")).collect();
        write_atomic(&self.out.join("failed.txt"), ftext.as_bytes())?;
        let not_recovered: Vec<String> = cuts
            .iter()
            .filter(|c| !c.recovered || c.untouched != Some(0))
            .map(|c| c.desc.clone())
            .collect();
        let check = self.check(&mut v, &cuts);
        self.log_cards(&v);
        self.log(&format!(
            "results: {} lines -> {}; {} not recovered; {} items without a line -> {}",
            kept.len(),
            self.out.join("results.txt").display(),
            not_recovered.len(),
            failed.len(),
            self.out.join("failed.txt").display()
        ));
        Ok(Summary {
            lines: kept.len(),
            recovered: cuts.len().saturating_sub(not_recovered.len()),
            not_recovered,
            failed: failed.into_iter().collect(),
            check,
            items: 0,
            images: 0,
            recoveries: 0,
            boots: 0,
        })
    }

    /// What the final images and their first boots changed outside the records.
    // TRLC-LINKS: REQ-SDK-052
    fn log_cards(&self, v: &Verifier<'_>) {
        for (sha, d) in &v.cards {
            self.log(&format!(
                "final {} outside the records: {}",
                short(sha),
                d.describe()
            ));
        }
        for (sha, d) in &v.first_boot_cards {
            self.log(&format!(
                "final {} after its first boot: {}",
                short(sha),
                d.describe()
            ));
        }
    }

    /// The results lines of the cuts `made` and of `stages`, each with its item, and the items
    /// without one, each with the reason. Log cuts first: a stage line's final image is compared
    /// with the parent's changes.
    // TRLC-LINKS: REQ-SDK-052
    fn lines(&self, made: &[CutInfo], stages: &[String]) -> (Vec<Line>, Failed) {
        let st = lock(&self.st);
        let of_item = |k: &str| !k.starts_with("recovery ") && !k.starts_with("boot ");
        let mut failed = st.errors.clone();
        failed.retain(|k, _| of_item(k));
        let cuts = made.iter().map(|m| (&m.item, self.cut_line(&st, m)));
        let stages = stages.iter().map(|s| (s, self.stage_line(&st, s)));
        let mut lines = Vec::new();
        for (item, line) in cuts.chain(stages) {
            match line {
                Ok(l) => lines.push((item.clone(), l)),
                // the error of the task itself says more
                Err(e) => drop(failed.entry(item.clone()).or_insert(e)),
            }
        }
        lines.sort_by_key(|(item, _)| (!item.starts_with("logcut:"), item.clone()));
        (lines, failed)
    }

    // TRLC-LINKS: REQ-SDK-052
    fn cut_line(&self, st: &State, m: &CutInfo) -> Result<String, String> {
        let c = self.c;
        let key = self.rec_of(st, m).ok_or("no recovery")?;
        let (w, ok) = self.recovery_words(st, &key)?;
        Ok(format!(
            "{} kind=logcut parent-log={} parent-update-log={} write-log={} base-image={} cut={} \
             {} recovered={ok}",
            m.item,
            abs(&c.parent_log).display(),
            abs(&c.parent_update_log).display(),
            abs(&c.write_log).display(),
            abs(&c.base_image).display(),
            m.prov.display(),
            w.join(" ")
        ))
    }

    // TRLC-LINKS: REQ-SDK-052
    fn stage_line(&self, st: &State, item: &str) -> Result<String, String> {
        let key = match st.stages.get(item) {
            Some(StageOutcome::Recover(k)) => k,
            Some(StageOutcome::Failed(e)) => return Err(e.clone()),
            None => return Err("the cut run did not run".into()),
        };
        let (w, ok) = self.recovery_words(st, key)?;
        let d = self.out.join("stage").join(stem(item));
        Ok(format!(
            "{item} kind=stage cut-log={} cut-update-log={} base-image={} {} recovered={ok}",
            d.join("sim.log").display(),
            d.join("upd.log").display(),
            abs(&self.c.base_image).display(),
            w.join(" ")
        ))
    }

    /// What `attest-sweep --plan logcut` would record (into `check-runs.txt`, the simulator
    /// commit not checked against a repository): with the rescue image `--service-under-test`, for its
    /// install `--install-by`, else neither.
    // TRLC-LINKS: REQ-SDK-052
    fn check(&self, v: &mut Verifier, cuts: &[gate::SweepCut]) -> Result<String, String> {
        let plan = v.plan()?;
        let runs = self.out.join("check-runs.txt");
        let _ = fs::remove_file(&runs);
        let sha = self.pkg.sha256_hex();
        let service = self.rescue.as_ref().and_then(record0);
        // `--install-by` compares the card with its package; here only what the parent's log names
        let parent = read_text(&self.c.parent_log);
        let installs = matches!(self.job, Job::Install | Job::Undo(_));
        let maker = self.c.maker.as_deref().filter(|_| installs);
        let maker = maker.map(|p| package_of("maker", p)).transpose()?;
        let maker = maker.as_ref().and_then(record0);
        let writer = maker
            .as_ref()
            .map(|i| i.sha256.as_str())
            .or_else(|| gate::sim_host_image(&parent))
            .filter(|_| installs);
        let written = v.written_by();
        let (key, target) = match (&self.job, &service) {
            (Job::Install, _) => (&sha, gate::RUN_INSTALL_SWEEP),
            (Job::Undo(_), _) => (&sha, gate::RUN_INSTALL_UNDO_SWEEP),
            (Job::ByMaker, _) => (&sha, gate::RUN_MAKER_WAY_BACK_SWEEP),
            (Job::SelfUpdate(_), _) => (&sha, gate::RUN_SELF_UPDATE_SWEEP),
            (Job::Plain, Some(s)) => (&s.sha256, gate::RUN_SERVICE_SWEEP),
            (Job::Plain, None) => (&sha, gate::RUN_FIRMWARE_SWEEP),
        };
        let (host, records) = match &self.job {
            Job::Plain => (None, None),
            Job::Install | Job::Undo(_) => (writer, Some(&[0][..])),
            Job::ByMaker | Job::SelfUpdate(_) => written.unzip(),
        };
        let what = gate::SweepAttestation {
            key,
            target,
            kind: logcut::PLAN_LOGCUT,
            plan: &plan,
            cuts,
            no_dsp_evidence: Some("unchecked"),
            allowed: v.allowed_sha(),
            records,
            host,
            crc32: if installs { &maker } else { &service }
                .as_ref()
                .and_then(|i| i.crc32),
            programs: self
                .rescue
                .as_ref()
                .and_then(|p| hxpkg::images::rescue_programs(&p.archive.record(0)?.image)),
        };
        let back = written.filter(|_| target == gate::RUN_SERVICE_SWEEP);
        let back = what.way_back(&sha, back);
        let ev = gate::Evidence {
            path: &runs,
            known: &self.known,
        };
        let lines = std::iter::once(what)
            .chain(back)
            .map(|w| Ok(gate::record_firmware_sweep(&ev, &w, &|_| Ok(()))?.line()))
            .collect::<Result<Vec<_>, String>>()?;
        Ok(lines.join("\n"))
    }
}

/// What names the image in record 0 of `p`.
// TRLC-LINKS: REQ-SDK-052
fn record0(p: &Package) -> Option<gate::HostImage> {
    Some(gate::HostImage::of(&p.archive.record(0)?.image))
}

/// The package is one host image of ours in record 0 alone (`attest-sweep --install-by`).
// TRLC-LINKS: REQ-SDK-052
fn install_of_ours(pkg: &Package) -> bool {
    matches!(pkg.archive.records.as_slice(), [r]
        if r.index == 0 && hxpkg::images::declares_update_service(&r.image))
}

/// An item and its results line.
type Line = (String, String);

/// The items without a results line, each with the reason.
type Failed = BTreeMap<String, String>;

/// The `lines` the gate takes, and the cut it reads from each; the others go to `failed`.
// TRLC-LINKS: REQ-SDK-052
fn accepted(
    v: &mut Verifier<'_>,
    lines: Vec<Line>,
    failed: &mut Failed,
) -> (Vec<String>, Vec<gate::SweepCut>) {
    let (mut kept, mut cuts) = (Vec::new(), Vec::new());
    for (item, l) in lines {
        let r = if l.contains(" kind=stage ") {
            v.stage(1, &l)
        } else {
            v.line(1, &l)
        };
        match r {
            Ok(cut) => {
                kept.push(l);
                cuts.push(cut);
            }
            Err(e) => {
                failed.insert(item, format!("the gate would refuse the line: {e}"));
            }
        }
    }
    (kept, cuts)
}

/// The boots of the final image of the recovery in `dir`, if it left one and none are queued.
// TRLC-LINKS: REQ-SDK-052
fn boot_task(st: &mut State, dir: &Path) -> Option<Task> {
    let done = read_done(dir)?;
    let card = CardId {
        sha: done.get("final")?.clone(),
        fault: done.get("fault").cloned(),
    };
    let new = card.sha != "-" && st.boots.insert(card.clone());
    new.then_some(Task::Boot(card))
}

/// Marks a normal start that counts, in its directory: the image file it ran from and its hash.
const START: &str = "start";

/// The directory of the refused try to write record 1, in that of a final image's starts.
const REFUSED: &str = "refused";

/// The write log of a normal start, in its directory.
const WRITE_LOG: &str = "emmc.wlog";

/// `d` with `suffix` added to its name.
// TRLC-LINKS: REQ-SDK-052
fn beside(d: &Path, suffix: &str) -> PathBuf {
    let mut s = d.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// The directory of a recovery's run with the DSPs.
// TRLC-LINKS: REQ-SDK-052
fn dsp_dir(d: &Path) -> PathBuf {
    beside(d, "-dsp")
}

/// The directory of the power-on that ignored the keys ([`Sweep::keys_ignored`]).
// TRLC-LINKS: REQ-SDK-052
fn ignored_dir(d: &Path) -> PathBuf {
    beside(d, "-ignored")
}

/// The directory of the recovery at the second power-on.
// TRLC-LINKS: REQ-SDK-052
fn second_dir(d: &Path) -> PathBuf {
    beside(d, "-second")
}

/// The directory of the run a recovery's `done` file names (`run=`).
// TRLC-LINKS: REQ-SDK-052
fn run_dir(d: &Path, run: Option<&str>) -> PathBuf {
    match run {
        Some("dsp") => dsp_dir(d),
        Some("second") => second_dir(d),
        _ => d.to_path_buf(),
    }
}

/// An absolute path (the results file is read from anywhere).
// TRLC-LINKS: REQ-SDK-052
fn abs(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

mod pump;
pub mod reference;

#[cfg(test)]
mod tests;
