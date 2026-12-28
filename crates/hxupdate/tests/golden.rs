// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Characterization of the update client against the reference unit: for each scenario the
//! complete message log, every transfer on the wire (both directions, idle polls counted; kept
//! as a digest), the result and the unit's state afterwards must equal the recorded file in
//! `tests/data/golden/client/`.
//! The files pin the client's behaviour (bytes, ordering, retries, refusals, error texts); a
//! deliberate change re-records them with `HXUPDATE_BLESS=1 cargo test -p hxupdate --test
//! golden` and the diff is reviewed.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use hxpkg::partition::for_record;
use hxpkg::{Archive, Package};
use hxupdate::client::{
    self, Access, HostRecords, Log, Options, Prepared, Session, SessionOpts, SimCut,
};
use hxupdate::proto::{Guesses, CMD_CHUNK, CMD_INFO, CMD_SELECT};
use hxupdate::simdev::SimDevice;
use hxupdate::testpkg::synth_package;
use hxupdate::transport::{Loopback, Target, Transport, TransportError};
use hxupdate::unit::{Cut, LoaderPolicy, Unit};

const OLD: u32 = 0x0380_0000;
const NEW: u32 = 0x0381_0000;

/// Compare `text` with the recorded file `name` (or record it with `HXUPDATE_BLESS=1`).
pub fn golden(dir: &str, name: &str, text: &str) {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/golden")
        .join(dir)
        .join(format!("{name}.txt"));
    if std::env::var_os("HXUPDATE_BLESS").is_some() {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    assert!(
        want == text,
        "{name}: differs from {}:\n{text}",
        p.display()
    );
}

/// The model transport, recording every transfer and runs of idle polls.
struct Rec {
    t: Loopback,
    target: Target,
    wire: Vec<String>,
    idle: usize,
    /// The user asks to stop once the unit has handled command `0` for the `1`th time.
    stop_at: Option<(u8, usize)>,
    stop: &'static AtomicBool,
}

impl Rec {
    fn new(unit: Unit, target: Target) -> Self {
        Self {
            t: Loopback::new(SimDevice::new(unit)),
            target,
            wire: Vec::new(),
            idle: 0,
            stop_at: None,
            stop: Box::leak(Box::new(AtomicBool::new(false))),
        }
    }

    fn handled(&self, cmd: u8) -> usize {
        let all = &self.t.dev.unit.handled;
        all.iter().filter(|c| **c == cmd).count()
    }

    fn note(&mut self, line: String) {
        if self.idle > 0 {
            self.wire.push(format!("idle {}", self.idle));
            self.idle = 0;
        }
        self.wire.push(line);
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Transport for Rec {
    fn target(&self) -> Target {
        self.target
    }

    fn may_write(&self) -> bool {
        true
    }

    fn send(&mut self, transfer: &[u8]) -> Result<(), TransportError> {
        let r = self.t.send(transfer);
        self.note(format!("> {} {r:?}", hex(transfer)));
        if self.stop_at.is_some_and(|(cmd, n)| self.handled(cmd) >= n) {
            self.stop.store(true, Ordering::SeqCst);
        }
        r
    }

    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        let r = self.t.recv();
        match &r {
            Ok(None) => self.idle = self.idle.saturating_add(1),
            Ok(Some(b)) => self.note(format!("< {}", hex(b))),
            Err(e) => self.note(format!("< {e:?}")),
        }
        r
    }
}

/// How the unit starts and what the client does.
struct Case {
    pkg: Package,
    unit: Unit,
    opts: Options,
    sim_cut: Option<SimCut>,
    reduced_inspect: bool,
    /// The complete package the unit runs, for a package that lacks records.
    baseline: Option<Package>,
    target: Target,
    stop_at: Option<(u8, usize)>,
}

fn unit() -> Unit {
    let mut u = Unit::new(LoaderPolicy::FallbackHeader);
    u.install(&synth_package(OLD, 7));
    u
}

fn opts(host: HostRecords) -> Options {
    Options {
        end: true,
        progress: None,
        send_progress: false,
        sim_fast: false,
        host,
        rescue_unit: false,
        record0_first: false,
    }
}

/// Our own package: the unit's host records unchanged, our own application records.
fn own_package() -> Package {
    let mut p = synth_package(OLD, 7);
    for i in (2..16).filter(|i| *i != 3) {
        let r = p.archive.record_mut(i).unwrap();
        r.image.iter_mut().for_each(|b| *b ^= 0x5a);
        r.refresh().unwrap();
    }
    p.commit();
    p
}

fn case(pkg: Package, opts: Options) -> Case {
    Case {
        pkg,
        unit: unit(),
        opts,
        sim_cut: None,
        reduced_inspect: false,
        baseline: None,
        target: Target::Model,
        stop_at: None,
    }
}

/// Run `c` through a session and describe everything that happened.
fn run(c: Case) -> String {
    run_on(c).0
}

/// [`run`], and the unit as the client leaves it.
fn run_on(c: Case) -> (String, Unit) {
    let mut t = Rec::new(c.unit, c.target);
    t.stop_at = c.stop_at;
    let stop = t.stop;
    let g = Guesses {
        client_port: Some(0x1001),
        ..Guesses::default()
    };
    let mut log = Log::memory();
    let res = match Session::connect(
        &mut t,
        g,
        SessionOpts {
            access: Access::ReadWrite,
            log: Log::memory(),
        },
    ) {
        Ok(mut s) => {
            s.sim_cut = c.sim_cut;
            s.reduced_inspect = c.reduced_inspect;
            s.stop = Some(stop);
            let r = match &c.baseline {
                Some(b) => Prepared::new(&c.pkg, &Guesses::default())
                    .and_then(|p| p.with_baseline(b))
                    .and_then(|p| client::update_prepared(&mut s, &p, &c.opts)),
                None => client::update(&mut s, &c.pkg, &c.opts),
            };
            s.log_anomalies();
            log = s.into_log();
            format!("{r:?}")
        }
        Err(e) => format!("connect: {e:?}"),
    };
    t.note("end".into());
    (describe(&res, &log, &mut t), t.t.dev.unit)
}

fn describe(res: &str, log: &Log, t: &mut Rec) -> String {
    let mut s = format!("result: {res}\n--- log\n");
    log.lines.iter().for_each(|l| writeln!(s, "{l}").unwrap());
    // the wire transcript as its length and digest (the log above shows the requests)
    let wire = t.wire.join("\n");
    let digest = hxpkg::checksum::sha256_hex(wire.as_bytes());
    writeln!(s, "--- wire\n{} lines, sha256 {digest}", t.wire.len()).unwrap();
    let u = &mut t.t.dev.unit;
    writeln!(s, "--- unit\nhandled {:?}", u.handled).unwrap();
    writeln!(s, "violations {:?}", u.violations).unwrap();
    writeln!(s, "errors {:?}", t.t.dev.errors).unwrap();
    writeln!(s, "boot {:?}", t.t.dev.unit.boot()).unwrap();
    s
}

// TRLC-LINKS: REQ-SDK-502, REQ-SDK-503, REQ-SDK-508, REQ-SDK-510, REQ-SDK-055
#[test]
fn own_package_default_options() {
    golden(
        "client",
        "own_default",
        &run(case(own_package(), opts(HostRecords::Keep))),
    );
}

// TRLC-LINKS: REQ-SDK-057, REQ-SDK-508, REQ-SDK-055
#[test]
fn new_package_with_host_records() {
    golden(
        "client",
        "new_host_records",
        &run(case(synth_package(NEW, 7), opts(HostRecords::Write))),
    );
}

// TRLC-LINKS: REQ-SDK-507, REQ-SDK-511, REQ-SDK-055
#[test]
fn new_package_host_records_refused_after_cmd2() {
    golden(
        "client",
        "new_refused",
        &run(case(synth_package(NEW, 7), opts(HostRecords::Keep))),
    );
}

// TRLC-LINKS: REQ-SDK-510, REQ-SDK-055
#[test]
fn progress_no_reset_and_sim_fast() {
    let o = Options {
        end: false,
        send_progress: true,
        sim_fast: true,
        ..opts(HostRecords::Write)
    };
    golden(
        "client",
        "progress_noreset_fast",
        &run(case(own_package(), o)),
    );
}

// TRLC-LINKS: REQ-SDK-506, REQ-SDK-052
#[test]
fn reduced_inspection() {
    let c = Case {
        reduced_inspect: true,
        ..case(own_package(), opts(HostRecords::Keep))
    };
    golden("client", "reduced", &run(c));
}

// TRLC-LINKS: REQ-SDK-506, REQ-SDK-055
#[test]
fn unit_with_15_partitions_is_refused_before_cmd2() {
    let mut c = case(own_package(), opts(HostRecords::Keep));
    c.unit.info_override = Some(15);
    golden("client", "info15", &run(c));
}

fn cut_case(cut: SimCut) -> String {
    run(Case {
        sim_cut: Some(cut),
        ..case(synth_package(NEW, 7), opts(HostRecords::Write))
    })
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn simulator_cut_points() {
    golden("client", "cut_before2", &cut_case(SimCut::BeforeCmd(2)));
    golden("client", "cut_before7", &cut_case(SimCut::BeforeCmd(7)));
    golden("client", "cut_inside", &cut_case(SimCut::Inside(2, 1)));
    golden("client", "cut_abort", &cut_case(SimCut::Abort(4, 0)));
}

// TRLC-LINKS: REQ-SDK-512
#[test]
fn power_cut_inside_a_chunk_and_before_a_request() {
    let mut c = case(synth_package(NEW, 7), opts(HostRecords::Write));
    c.unit.cut = Some(Cut::InsideChunk(5, 100));
    golden("client", "unit_cut_chunk", &run(c));
    let mut c = case(synth_package(NEW, 7), opts(HostRecords::Write));
    c.unit.cut = Some(Cut::BeforeRequest(40));
    golden("client", "unit_cut_request", &run(c));
}

// TRLC-LINKS: REQ-SDK-505, REQ-SDK-051
#[test]
fn read_only_inspection() {
    let mut t = Rec::new(unit(), Target::Model);
    let g = Guesses {
        client_port: Some(0x1002),
        ..Guesses::default()
    };
    let mut s = Session::connect(
        &mut t,
        g,
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::memory(),
        },
    )
    .unwrap();
    let info = client::inspect(&mut s).map(|i| i.describe());
    let refused = s.call(&hxupdate::proto::Request::Begin);
    let closed = s.close_wait();
    let log = s.into_log();
    t.note("end".into());
    let res = format!("{info:?} {refused:?} closed {closed}");
    golden("client", "read_only", &describe(&res, &log, &mut t));
}

/// Zero the header of partition `i`, as a power cut while it is written leaves it.
fn damage(u: &mut Unit, i: u32) {
    let at = for_record(i).unwrap().header_lba.saturating_mul(512);
    u.emmc.write(at, &[0; 16]);
}

/// Our own package without the host copies, the panel and records 8 and 9.
fn subset() -> Package {
    let own = own_package();
    let recs = [2, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15].map(|i| own.archive.record(i).unwrap());
    Package::new(Archive::new(recs.into_iter().cloned().collect()))
}

/// The subset for a unit that runs `synth_package(OLD)`.
fn subset_case() -> Case {
    Case {
        baseline: Some(synth_package(OLD, 7)),
        ..case(subset(), opts(HostRecords::Keep))
    }
}

/// The partitions a package leaves alone: as the baseline, damaged, at another version, not
/// asked for, and without a baseline.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-511
#[test]
fn partitions_left_alone() {
    golden("client", "kept", &run(subset_case()));
    let mut c = subset_case();
    damage(&mut c.unit, 8);
    golden("client", "kept_damaged", &run(c));
    let mut c = subset_case();
    c.unit.install(&synth_package(NEW, 7));
    golden("client", "kept_other_version", &run(c));
    let c = Case {
        reduced_inspect: true,
        ..subset_case()
    };
    golden("client", "kept_not_asked", &run(c));
    let c = case(subset(), opts(HostRecords::Keep));
    golden("client", "kept_no_baseline", &run(c));
}

// TRLC-LINKS: REQ-SDK-507, REQ-SDK-506, REQ-SDK-511
#[test]
fn what_a_device_update_refuses() {
    let device = |c: Case| Case {
        target: Target::Device,
        ..c
    };
    let c = device(case(own_package(), opts(HostRecords::Keep)));
    golden("client", "device_unprepared", &run(c));
    let c = Case {
        reduced_inspect: true,
        ..device(subset_case())
    };
    golden("client", "device_reduced", &run(c));
    golden("client", "device_subset", &run(device(subset_case())));
}

// TRLC-LINKS: REQ-SDK-507, REQ-SDK-511
#[test]
fn a_damaged_host_copy_is_refused() {
    for i in [0, 1] {
        let mut c = case(own_package(), opts(HostRecords::Keep));
        damage(&mut c.unit, i);
        golden("client", &format!("host_damaged{i}"), &run(c));
    }
}

// TRLC-LINKS: REQ-SDK-508, REQ-SDK-511
#[test]
fn stop_requests() {
    let at = [
        ("stop_before_cmd2", (CMD_INFO, 1)),
        ("stop_in_record", (CMD_CHUNK, 3)),
        ("stop_after_records", (CMD_SELECT, 14)),
    ];
    for (name, stop_at) in at {
        let c = Case {
            stop_at: Some(stop_at),
            ..case(own_package(), opts(HostRecords::Keep))
        };
        golden("client", name, &run(c));
    }
}

/// The same package again after a power cut in the middle of the first try.
// TRLC-LINKS: REQ-SDK-512, REQ-SDK-508
#[test]
fn an_update_goes_on_after_a_power_cut() {
    let mut c = case(own_package(), opts(HostRecords::Keep));
    c.unit.cut = Some(Cut::InsideChunk(5, 100));
    let (_, mut unit) = run_on(c);
    unit.boot();
    unit.cut = None;
    let c = Case {
        unit,
        ..case(own_package(), opts(HostRecords::Keep))
    };
    golden("client", "after_a_cut", &run(c));
}
