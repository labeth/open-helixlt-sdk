// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! `sweep-run` with `kind = reference`: the reference unit's power-cut sweep (`PROTOCOL.md` §4,
//! `usbip-reference`) in parallel and resumable.
//!
//! The same sweep as `update --simulator --sweep` ([`crate::sweep::sweep_usbip`]): the uncut
//! update gives the cut set, a cut before every request and inside every chunk; each cut runs on
//! a unit freshly loaded with the baseline, which is then started again, updated again and
//! compared with the package. Here every job has a reference unit and a USB/IP server of its
//! own, and every cut leaves a file, so that a stopped sweep goes on where it was. The run line
//! is written only when every planned cut has exactly one result, all from this program file and
//! these inputs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use hxpkg::lint::{self, Context, Severity};
use hxpkg::Package;

use super::pump::{self, Server};
use super::{lock, mkdir, read_text, write_atomic, Config, Summary};
use crate::gate::{self, SimRun, RUN_USBIP_REFERENCE};
use crate::identity;
use crate::proto::Guesses;
use crate::simdev::SimDevice;
use crate::sweep;
use crate::unit::{Boot, Cut, LoaderPolicy, Unit};

/// Bytes of a chunk that reach the eMMC before a cut inside it (as `--simulator --sweep`).
pub const INSIDE: usize = 1500;

/// The ids the built-in reference unit presents (generic test ids, never the unit's).
const IDS: (u16, u16) = (0x1209, 0x0001);

/// What one cut's result file says.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Outcome {
    /// [`Boot`] after the cut, as text, and whether that state is recoverable over USB.
    boot: String,
    recoverable: bool,
    recovered: bool,
    /// Requests the unit had seen and chunks it had taken when the power went.
    requests: u64,
    chunks: u64,
    violations: Vec<String>,
}

/// The name of a cut: `request:N` or `chunk:N`.
// TRLC-LINKS: REQ-SDK-512
fn name(c: Cut) -> String {
    match c {
        Cut::BeforeRequest(n) => format!("request:{n}"),
        Cut::InsideChunk(n, _) => format!("chunk:{n}"),
    }
}

/// Every cut of an update with `requests` requests and `chunks` chunks, in the order and with
/// the content of [`crate::sweep::sweep_usbip`]'s.
// TRLC-LINKS: REQ-SDK-512
fn cuts(requests: u64, chunks: u64) -> Vec<Cut> {
    (0..requests)
        .map(Cut::BeforeRequest)
        .chain((0..chunks).map(|c| Cut::InsideChunk(c, INSIDE)))
        .collect()
}

/// A result file: the sweep's identity, then `key=value` lines.
// TRLC-LINKS: REQ-SDK-052
fn text(id: &str, kv: &[(&str, String)]) -> String {
    let body: String = kv
        .iter()
        .map(|(k, v)| format!("{k}={}\n", v.replace(['\n', '\r'], " ")))
        .collect();
    format!("{id}\n{body}end=\n")
}

/// The `key=value` lines of a result file of the sweep `id`; `None` if there is no file. A file
/// of another sweep, or a cut-off one, is refused.
// TRLC-LINKS: REQ-SDK-052
fn read(p: &Path, id: &str) -> Result<Option<Vec<(String, String)>>, String> {
    if !p.exists() {
        return Ok(None);
    }
    let t = read_text(p);
    let mut l = t.lines();
    if l.next() != Some(id) {
        return Err(format!(
            "{}: made by another program file or from other inputs; use another `out`",
            p.display()
        ));
    }
    let kv: Vec<(String, String)> = l
        .filter_map(|x| x.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    if kv.last().map(|(k, _)| k.as_str()) != Some("end") {
        return Err(format!("{}: incomplete", p.display()));
    }
    Ok(Some(kv))
}

/// The one value of `key`.
// TRLC-LINKS: REQ-SDK-052
fn one<'a>(kv: &'a [(String, String)], key: &str) -> Result<&'a str, String> {
    let mut v = kv.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_str());
    match (v.next(), v.next()) {
        (Some(x), None) => Ok(x),
        _ => Err(format!("needs one {key}=")),
    }
}

// TRLC-LINKS: REQ-SDK-052
fn all(kv: &[(String, String)], key: &str) -> Vec<String> {
    let of = kv.iter().filter(|(k, _)| k == key);
    of.map(|(_, v)| v.clone()).collect()
}

/// The sweep: its inputs and the folder of its results.
struct Reference<'a> {
    c: &'a Config,
    out: PathBuf,
    pkg: Package,
    /// A unit loaded with the baseline; every cut starts from a copy.
    fresh: Unit,
    base: Package,
    /// The first line of every result file: program file, package, baseline, rules.
    id: String,
    g: Guesses,
}

/// Run the reference sweep `c` describes; records its line in `c.runs` when it is complete.
// ENGMODEL-LINKS: FLOW-SDK-UPD-QUALIFY
// TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
pub fn run(c: &Config) -> Result<Summary, String> {
    for (k, p) in [
        ("out", &c.out),
        ("package", &c.package),
        ("baseline", &c.baseline),
        ("runs", &c.runs),
    ] {
        if p.as_os_str().is_empty() {
            return Err(format!("no {k} ="));
        }
    }
    if c.jobs == 0 {
        return Err("jobs = 0".into());
    }
    let load = |p: &Path| {
        let b = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        Package::parse(&b).map_err(|e| format!("{}: {e}", p.display()))
    };
    let (pkg, base) = (load(&c.package)?, load(&c.baseline)?);
    // only the documented loader behaviour qualifies a package
    let mut fresh = Unit::new(LoaderPolicy::FallbackHeader);
    fresh.install(&base);
    let id = format!(
        "reference-sweep client={} package={} baseline={} loader=fallback-header inside={INSIDE}",
        identity::token(),
        pkg.sha256_hex(),
        base.sha256_hex()
    );
    mkdir(&c.out.join("cuts"))?;
    let r = Reference {
        c,
        out: c.out.clone(),
        pkg,
        fresh,
        base,
        id,
        g: Guesses::default(),
    };
    r.sweep()
}

impl Reference<'_> {
    // TRLC-LINKS: REQ-SDK-513
    fn server(&self) -> Result<Server, String> {
        Server::start(self.fresh.clone(), IDS).map_err(|e| format!("server: {e}"))
    }

    // TRLC-LINKS: REQ-SDK-512
    fn update(&self, srv: &Server) -> Result<(), String> {
        srv.update(&self.pkg, &self.g).map_err(|e| e.to_string())
    }

    /// The update without a cut: its request and chunk counts, which make the cut set, and the
    /// unit's violations. Run once and kept (`uncut.txt`). The same update on the in-process
    /// model must count the same, so that a short run cannot make a short plan.
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
    fn uncut(&self) -> Result<(u64, u64, Vec<String>), String> {
        let p = self.out.join("uncut.txt");
        let kv = match read(&p, &self.id)? {
            Some(kv) => kv,
            None => {
                let t0 = Instant::now();
                // on a thread of its own: the jobs choose their cores later
                let srv = std::thread::scope(|sc| {
                    let run = sc.spawn(|| {
                        let _ = pump::one_core(0);
                        let srv = self.server()?;
                        self.update(&srv).map(|()| srv)
                    });
                    run.join().unwrap_or(Err("the update panicked".into()))
                });
                let srv = srv.map_err(|e| format!("update without power cut failed: {e}"))?;
                let d = srv.dev();
                let mut kv = vec![
                    ("requests", d.unit.requests.to_string()),
                    ("chunks", d.unit.chunks_accepted.to_string()),
                    ("wall-ms", t0.elapsed().as_millis().to_string()),
                ];
                let v = d.unit.violations.iter().map(|v| ("violation", v.clone()));
                kv.extend(v);
                write_atomic(&p, text(&self.id, &kv).as_bytes())?;
                read(&p, &self.id)?.ok_or("uncut.txt")?
            }
        };
        let num = |k: &str| {
            one(&kv, k)?
                .parse::<u64>()
                .map_err(|e| format!("{}: {k}: {e}", p.display()))
        };
        let (requests, chunks) = (num("requests")?, num("chunks")?);
        let c = sweep::Client {
            g: &self.g,
            send_host: true,
        };
        let (dev, r) = sweep::run_update_with(SimDevice::new(self.fresh.clone()), &self.pkg, c);
        r.map_err(|e| format!("update on the in-process model failed: {e}"))?;
        let model = (dev.unit.requests, dev.unit.chunks_accepted);
        if model != (requests, chunks) || chunks == 0 {
            return Err(format!(
                "the uncut update made {requests} requests and {chunks} chunks, on the \
                 in-process model {} and {}",
                model.0, model.1
            ));
        }
        Ok((requests, chunks, all(&kv, "violation")))
    }

    /// One cut, as [`crate::sweep::sweep_usbip`] makes it. `Err`: the server could not take the
    /// fresh unit, so there was no cut and there is no result. Anything that goes wrong later is
    /// the cut's result: a violation, not a reason to try again.
    // ENGMODEL-LINKS: EVT-SDK-UPD-POWER-CUT
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
    fn cut(&self, srv: &Server, cut: Cut) -> Result<Outcome, String> {
        let mut u = self.fresh.clone();
        u.cut = Some(cut);
        srv.replace(u).map_err(|e| format!("server: {e}"))?;
        let _ = self.update(srv);
        let (requests, chunks, lost) = {
            let u = &srv.dev().unit;
            (u.requests, u.chunks_accepted, u.powered_off)
        };
        let mut o = Outcome {
            boot: "-".into(),
            recoverable: false,
            recovered: false,
            requests,
            chunks,
            violations: (!lost)
                .then(|| format!("{cut:?}: the power was not cut"))
                .into_iter()
                .collect(),
        };
        let boot = match srv.reboot() {
            Ok(b) => b,
            Err(e) => {
                o.violations.push(format!("{cut:?}: reboot: {e}"));
                return Ok(o);
            }
        };
        o.boot = format!("{boot:?}");
        o.recoverable = boot.recoverable_over_usb();
        if o.recoverable {
            let res = self.update(srv);
            let after = srv.reboot();
            let d = srv.dev();
            o.recovered = res.is_ok()
                && matches!(after, Ok(Boot::Normal { .. }))
                && sweep::holds(&d.unit, &self.pkg);
        }
        o.violations
            .extend(srv.dev().unit.violations.iter().cloned());
        Ok(o)
    }

    // TRLC-LINKS: REQ-SDK-052
    fn file(&self, cut: Cut) -> PathBuf {
        let n = name(cut).replace(':', "-");
        self.out.join("cuts").join(format!("{n}.txt"))
    }

    /// The kept result of `cut`, if there is one.
    // TRLC-LINKS: REQ-SDK-052
    fn result(&self, cut: Cut) -> Result<Option<Outcome>, String> {
        let p = self.file(cut);
        let Some(kv) = read(&p, &self.id)? else {
            return Ok(None);
        };
        let at = |e: String| format!("{}: {e}", p.display());
        let yes = |k: &str| match one(&kv, k).map_err(at)? {
            "true" => Ok(true),
            "false" => Ok(false),
            v => Err(at(format!("{k}={v}"))),
        };
        let num = |k: &str| {
            let v = one(&kv, k).map_err(at)?;
            v.parse::<u64>().map_err(|e| at(format!("{k}: {e}")))
        };
        if one(&kv, "cut").map_err(at)? != name(cut) {
            return Err(at("the result of another cut".into()));
        }
        Ok(Some(Outcome {
            boot: one(&kv, "boot").map_err(at)?.to_string(),
            recoverable: yes("recoverable")?,
            recovered: yes("recovered")?,
            requests: num("requests")?,
            chunks: num("chunks")?,
            violations: all(&kv, "violation"),
        }))
    }

    /// Run `todo` on `jobs` reference units; returns the cuts that got no result, and why.
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-513
    fn run_cuts(&self, todo: &[Cut]) -> BTreeMap<String, String> {
        let next = Mutex::new(todo.iter().enumerate());
        let failed = Mutex::new(BTreeMap::new());
        std::thread::scope(|sc| {
            for job in 0..self.c.jobs.min(todo.len()) {
                let (next, failed) = (&next, &failed);
                sc.spawn(move || {
                    if let Err(e) = pump::one_core(job) {
                        println!("job {job} is not kept on one core (slower): {e}");
                    }
                    self.work((next, todo.len()), failed);
                });
            }
        });
        failed
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Run the cuts `next` hands out (of `total`) on one reference unit after the other.
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-513
    fn work(
        &self,
        (next, total): (&Mutex<Numbered<'_>>, usize),
        failed: &Mutex<BTreeMap<String, String>>,
    ) {
        let mut srv: Option<Server> = None;
        loop {
            let Some((n, cut)) = lock(next).next() else {
                return;
            };
            let t0 = Instant::now();
            match self.run_cut(&mut srv, *cut, t0) {
                Ok(()) => println!(
                    "{} {} s ({}/{total})",
                    name(*cut),
                    t0.elapsed().as_secs(),
                    n.saturating_add(1)
                ),
                Err(e) => {
                    println!("FAILED {}: {e}", name(*cut));
                    lock(failed).insert(name(*cut), e);
                }
            }
        }
    }

    /// Run one cut on the unit `srv`, or on a new one, and keep its result.
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-513
    fn run_cut(&self, srv: &mut Option<Server>, cut: Cut, t0: Instant) -> Result<(), String> {
        let s = match srv.take() {
            Some(s) => s,
            None => self.server()?,
        };
        let o = self.cut(&s, cut)?;
        // after a lost power cycle the next cut gets a new server
        if o.boot != "-" {
            *srv = Some(s);
        }
        self.keep(cut, &o, t0)
    }

    // TRLC-LINKS: REQ-SDK-052
    fn keep(&self, cut: Cut, o: &Outcome, t0: Instant) -> Result<(), String> {
        let mut kv = vec![
            ("cut", name(cut)),
            ("boot", o.boot.clone()),
            ("recoverable", o.recoverable.to_string()),
            ("recovered", o.recovered.to_string()),
            ("requests", o.requests.to_string()),
            ("chunks", o.chunks.to_string()),
            ("wall-ms", t0.elapsed().as_millis().to_string()),
        ];
        kv.extend(o.violations.iter().map(|v| ("violation", v.clone())));
        write_atomic(&self.file(cut), text(&self.id, &kv).as_bytes())
    }

    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
    fn sweep(&self) -> Result<Summary, String> {
        let (requests, chunks, violations) = self.uncut()?;
        let plan = cuts(requests, chunks);
        let lines: String = plan.iter().map(|c| format!("{}\n", name(*c))).collect();
        write_atomic(&self.out.join("plan.txt"), lines.as_bytes())?;
        let only = &self.c.only;
        let picked: Vec<Cut> = plan
            .iter()
            .filter(|c| only.is_empty() || only.contains(&name(**c)))
            .copied()
            .collect();
        let results = |cuts: &[Cut]| -> Result<Vec<(Cut, Option<Outcome>)>, String> {
            cuts.iter().map(|c| Ok((*c, self.result(*c)?))).collect()
        };
        let mut todo = picked.clone();
        let kept = results(&picked)?;
        todo.retain(|c| kept.iter().any(|(k, o)| k == c && o.is_none()));
        println!(
            "reference sweep: {requests} requests, {chunks} chunks, {} cuts; {} to run on {} units",
            plan.len(),
            todo.len(),
            self.c.jobs
        );
        let mut failed = self.run_cuts(&todo);
        let mut done = Vec::new();
        for (c, o) in results(&picked)? {
            match o {
                Some(o) => done.push((c, o)),
                None => drop(failed.entry(name(c)).or_insert("no result".into())),
            }
        }
        let not = not_recovered(&done);
        Ok(Summary {
            items: picked.len(),
            lines: done.len(),
            recovered: done.len().saturating_sub(not.len()),
            not_recovered: not,
            failed: failed.into_iter().collect(),
            check: self.record(&plan, &violations),
            images: 0,
            recoveries: done.len(),
            boots: 0,
        })
    }

    /// Add up the results of `plan`; refused with a cut missing, or a result no planned cut has.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-512
    fn tally(&self, plan: &[Cut]) -> Result<Tally, String> {
        let dir = self.out.join("cuts");
        let entries = fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut files: std::collections::BTreeSet<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_none_or(|x| x != "tmp"))
            .collect();
        let mut missing = 0usize;
        let mut t = Tally {
            bricks: 0,
            clean: true,
        };
        for c in plan {
            files.remove(&self.file(*c));
            let Some(o) = self.result(*c)? else {
                missing = missing.saturating_add(1);
                continue;
            };
            t.bricks = t.bricks.saturating_add(usize::from(!o.recoverable));
            t.clean &= o.recovered && o.violations.is_empty();
        }
        if let Some(p) = files.first() {
            return Err(format!("{}: not a cut of this sweep", p.display()));
        }
        if missing > 0 {
            return Err(format!(
                "{missing} of {} cuts have no result: nothing recorded",
                plan.len()
            ));
        }
        Ok(t)
    }

    /// Record the sweep as `update --simulator --sweep` does, once every cut of `plan` has
    /// exactly one result; refused before that, and with a result no planned cut has.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-512
    fn record(&self, plan: &[Cut], violations: &[String]) -> Result<String, String> {
        let t = self.tally(plan)?;
        let ctx = Context {
            unit_panel_version: gate::panel_version(None, Some(&self.base)),
            baseline: Some(&self.base),
            for_device: false,
            ..Context::default()
        };
        let lint = lint::lint(&self.pkg, &ctx);
        let lint_ok = lint.findings.iter().all(|f| f.severity != Severity::Error);
        let clean = t.clean && violations.is_empty();
        let run = SimRun {
            key: self.pkg.sha256_hex(),
            target: RUN_USBIP_REFERENCE.into(),
            cuts: plan.len(),
            bricks: t.bricks,
            ok: t.bricks == 0 && clean && lint_ok,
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
            client: Some(identity::token()),
            records: None,
            host: None,
            options: None,
            programs: None,
        };
        let line = run.line();
        if !read_text(&self.c.runs).lines().any(|l| l.trim() == line) {
            gate::record_run(&self.c.runs, &run).map_err(|e| e.to_string())?;
        }
        println!("recorded in {}", self.c.runs.display());
        Ok(line)
    }
}

/// The results of a whole sweep, added up.
struct Tally {
    bricks: usize,
    /// Every cut recovered, and without a protocol violation.
    clean: bool,
}

/// Cuts to run, numbered.
type Numbered<'a> = std::iter::Enumerate<std::slice::Iter<'a, Cut>>;

/// The cuts that did not end recovered and without a violation.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-512
fn not_recovered(done: &[(Cut, Outcome)]) -> Vec<String> {
    let good = |o: &Outcome| o.recovered && o.recoverable && o.violations.is_empty();
    let text = |c: Cut, o: &Outcome| format!("{} boot {} {:?}", name(c), o.boot, o.violations);
    let bad = done.iter().filter(|(_, o)| !good(o));
    bad.map(|(c, o)| text(*c, o)).collect()
}
