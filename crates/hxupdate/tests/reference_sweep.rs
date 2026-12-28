// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The parallel, resumable reference sweep (`sweep-run`, `kind = reference`) against the serial
//! one it stands for (`sweep::sweep_usbip`), on a small synthetic subset package.

// Test code over small synthetic data: a panic is a test failure.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use hxpkg::{Archive, Package};
use hxupdate::client::Log;
use hxupdate::gate::{self, SimRun};
use hxupdate::proto::Guesses;
use hxupdate::simdev::SimDevice;
use hxupdate::simserve::RefServer;
use hxupdate::sweep::{self, Client, Sweep};
use hxupdate::sweeprun::{self, reference, Config, Kind};
use hxupdate::testpkg::synth_package;
use hxupdate::unit::{Cut, LoaderPolicy, Unit};

struct World {
    dir: PathBuf,
    c: Config,
    pkg: Package,
    base: Package,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn world(name: &str) -> World {
    let dir = std::env::temp_dir().join(format!("hxu-refsweep-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let base = synth_package(0x0380_0000, 7);
    let recs = base.archive.records.iter();
    let recs = recs.filter(|r| [2, 4, 7].contains(&r.index)).cloned();
    let pkg = Package::new(Archive::new(recs.collect()));
    fs::write(dir.join("base.hxf"), base.to_bytes(None).unwrap()).unwrap();
    fs::write(dir.join("pkg.hxf"), pkg.to_bytes(None).unwrap()).unwrap();
    let text = "kind = reference\nout = out\npackage = pkg.hxf\nbaseline = base.hxf\n\
                runs = runs.txt\njobs = 3\n";
    let c = Config::parse(text, &dir).unwrap();
    assert_eq!(c.kind, Kind::Reference);
    World { dir, c, pkg, base }
}

fn lines(p: &Path) -> Vec<String> {
    let t = fs::read_to_string(p).unwrap_or_default();
    t.lines().map(String::from).collect()
}

/// What one cut left: boot state, recovered, requests and chunks the unit had seen when the power
/// went, violations.
type Left = (String, bool, u64, u64, Vec<String>);

/// Per cut, from the result files.
fn outcomes(w: &World) -> BTreeMap<String, Left> {
    let words = |l: &[String], k: &str| -> Vec<String> {
        let v = l.iter().filter_map(|x| x.strip_prefix(k));
        v.map(String::from).collect()
    };
    fs::read_dir(w.c.out.join("cuts"))
        .unwrap()
        .map(|e| {
            let l = lines(&e.unwrap().path());
            let one = |k: &str| words(&l, k)[0].clone();
            let n = |k: &str| one(k).parse::<u64>().unwrap();
            let left = (
                one("boot="),
                one("recovered=") == "true",
                n("requests="),
                n("chunks="),
                words(&l, "violation="),
            );
            (one("cut="), left)
        })
        .collect()
}

/// One cut on the server of `update --simulator --sweep`: the counts the serial sweep does not
/// report, and its violations.
fn counted(srv: &RefServer, plan: &Sweep<'_>, cut: Cut) -> (u64, u64, Vec<String>) {
    let update = || sweep::update_usbip(srv, plan.pkg, (plan.client.g, Log::default()));
    let mut u = Unit::new(plan.loader);
    u.install(plan.baseline);
    u.cut = Some(cut);
    srv.replace(u).unwrap();
    // no error for a cut before the last request: it has no reply
    let _ = update();
    let (requests, chunks) = {
        let d = srv.dev.lock().unwrap();
        assert!(d.unit.powered_off, "{cut:?}: the power was not cut");
        (d.unit.requests, d.unit.chunks_accepted)
    };
    srv.reboot().unwrap();
    update().unwrap();
    let v = srv.dev.lock().unwrap().unit.violations.clone();
    (requests, chunks, v)
}

/// The serial sweep of `w` over one server, and what each of its cuts left.
fn serial(w: &World) -> (sweep::Report, BTreeMap<String, Left>) {
    let g = Guesses::default();
    let mut u = Unit::new(LoaderPolicy::FallbackHeader);
    u.install(&w.base);
    let srv = RefServer::start(SimDevice::new(u), 0x1209, 0x0001).unwrap();
    let plan = Sweep {
        baseline: &w.base,
        pkg: &w.pkg,
        loader: LoaderPolicy::FallbackHeader,
        client: Client {
            g: &g,
            send_host: true,
        },
        rescue: false,
        inside: reference::INSIDE,
    };
    let report = sweep::sweep_usbip(&srv, &plan, |_, _| {});
    assert!(report.ok() && report.chunks > 2, "{report:?}");
    let left = report
        .results
        .iter()
        .map(|r| {
            let (requests, chunks, v) = counted(&srv, &plan, r.cut);
            let boot = format!("{:?}", r.boot);
            (name(r.cut), (boot, r.recovered, requests, chunks, v))
        })
        .collect();
    (report, left)
}

/// A cut's name in the result files.
fn name(cut: Cut) -> String {
    match cut {
        Cut::BeforeRequest(n) => format!("request:{n}"),
        Cut::InsideChunk(n, b) => {
            assert_eq!(b, reference::INSIDE);
            format!("chunk:{n}")
        }
    }
}

impl World {
    /// The result file of a cut.
    fn cut(&self, file: &str) -> PathBuf {
        self.c.out.join("cuts").join(file)
    }

    /// The lines recorded so far.
    fn runs(&self) -> Vec<String> {
        lines(&self.dir.join("runs.txt"))
    }

    /// The whole sweep, recorded.
    fn swept(name: &str) -> Self {
        let w = world(name);
        let s = sweeprun::run(&w.c).unwrap();
        assert!(s.passed(), "{s:?}");
        w
    }
}

/// The same cuts with the same outcome as the serial sweep, and the line it records.
// TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
#[test]
fn the_parallel_reference_sweep_is_the_serial_one() {
    let w = World::swept("serial");
    let (serial, want) = serial(&w);
    assert_eq!(outcomes(&w), want);
    let uncut = lines(&w.c.out.join("uncut.txt"));
    assert!(uncut.contains(&format!("requests={}", serial.requests)));
    assert!(uncut.contains(&format!("chunks={}", serial.chunks)));
    assert!(!uncut.iter().any(|l| l.starts_with("violation=")));
    let l = w.runs();
    assert_eq!(l.len(), 1);
    let r = SimRun::parse(&l[0]).unwrap();
    assert!(r.ok && r.bricks == 0, "{r:?}");
    assert_eq!(
        (r.key, r.target.as_str(), r.cuts),
        (
            w.pkg.sha256_hex(),
            gate::RUN_USBIP_REFERENCE,
            serial.results.len()
        )
    );
    assert_eq!(r.client, Some(hxupdate::identity::token()));
}

/// Nothing is recorded before every cut has its result; a second run does only what is missing.
// TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
#[test]
fn a_reference_sweep_resumes() {
    let w = world("resume");
    // a trial of two cuts: results, but no line
    let mut trial = w.c.clone();
    trial.only = vec!["request:3".into(), "chunk:1".into()];
    let s = sweeprun::run(&trial).unwrap();
    assert_eq!((s.items, s.lines, s.recovered), (2, 2, 2));
    let e = s.check.clone().unwrap_err();
    assert!(e.contains("have no result") && !s.passed(), "{e}");
    assert!(w.runs().is_empty());
    let kept = lines(&w.cut("chunk-1.txt"));
    // the whole sweep goes on from there; again: nothing runs, no second line
    for _ in 0..2 {
        assert!(sweeprun::run(&w.c).unwrap().passed());
        assert_eq!(lines(&w.cut("chunk-1.txt")), kept, "ran again");
        assert_eq!(w.runs().len(), 1);
    }
}

/// A stray, foreign or damaged result file is refused.
// TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
#[test]
fn a_wrong_reference_result_is_refused() {
    let w = World::swept("wrong");
    // a result file no planned cut has
    let stray = w.cut("chunk-999.txt");
    fs::copy(w.cut("chunk-1.txt"), &stray).unwrap();
    let e = sweeprun::run(&w.c).unwrap().check.unwrap_err();
    assert!(e.contains("not a cut of this sweep"), "{e}");
    fs::remove_file(stray).unwrap();
    // one result twice, under another cut's name; cut off; of another program file
    let good = fs::read_to_string(w.cut("chunk-0.txt")).unwrap();
    for (t, why) in [
        (good.replace("cut=chunk:0", "cut=chunk:1"), "another cut"),
        (good.replace("end=\n", ""), "incomplete"),
        (good.replacen("client=", "client=0", 1), "another program"),
        (good.replacen("package=", "package=0", 1), "other inputs"),
        (good.replace("recovered=true\n", ""), "needs one recovered="),
    ] {
        fs::write(w.cut("chunk-0.txt"), t).unwrap();
        let e = sweeprun::run(&w.c).unwrap_err();
        assert!(e.contains(why), "{why}: {e}");
    }
}

/// A failed cut is a result: the line says so, and the gate does not take it.
// TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
#[test]
fn a_failed_reference_cut_makes_a_failed_line() {
    let w = World::swept("failed");
    let good = fs::read_to_string(w.cut("chunk-0.txt")).unwrap();
    for bad in [
        good.replace("recovered=true", "recovered=false"),
        good.replace("end=", "violation=x\nend="),
    ] {
        fs::remove_file(w.dir.join("runs.txt")).unwrap();
        fs::write(w.cut("chunk-0.txt"), bad).unwrap();
        let s = sweeprun::run(&w.c).unwrap();
        assert!(!s.passed() && s.not_recovered.len() == 1, "{s:?}");
        assert!(!SimRun::parse(&w.runs()[0]).unwrap().ok);
    }
}
