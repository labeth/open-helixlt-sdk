// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! `hxupdate` command line: inspect, update (simulator or device), recovery.

use std::fs;
use std::io::{self, BufRead, IsTerminal, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};
use hxpkg::lint::{self, Context, Severity};
use hxpkg::Package;
use hxupdate::awake::{self, Awake};
use hxupdate::client::{self, Access, HostRecords, Log, Options, Prepared, Session, SessionOpts};
use hxupdate::gate::{self, SimRun, RUN_USBIP_EXTERNAL, RUN_USBIP_REFERENCE};
use hxupdate::known::Known;
use hxupdate::proto::Guesses;
use hxupdate::simdev::SimDevice;
use hxupdate::simserve::{RefServer, BUSID};
use hxupdate::sweep;
use hxupdate::transport::Transport;
use hxupdate::unit::{LoaderPolicy, Unit};
use hxupdate::units;
use hxupdate::usbip_transport::UsbIpTransport;
use hxupdate::{diag, identity, logcut, recovery, signals, sweeprun, usb};

#[derive(Parser)]
#[command(
    name = "hxupdate",
    version,
    about = "Helix LT USB update and recovery client"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print the recovery instructions.
    Recovery,
    /// Read-only queries (cmds 1, 3, 4): protocol id, partition states.
    Inspect(InspectArgs),
    /// Write a package (simulator by default).
    Update(UpdateArgs),
    /// Record the late-call count of a finished firmware-simulator run (its log's final
    /// `timing:` line) for that run's archive.
    /// Record a power-cut sweep against the firmware simulator from the logs of all its
    /// simulator runs (the sweep itself is driven by a script around `helixlt-sim
    /// --emmc-cut-after-writes` / `--emmc`).
    /// Compare two raw eMMC images (parent, after a power-cut run's recovery) outside the
    /// written partitions; prints `untouched=OK` or `untouched=N` and the differing partitions.
    EmmcCompare {
        parent: PathBuf,
        result: PathBuf,
        /// Partitions (record indices) the update wrote, comma-separated.
        #[arg(long, value_delimiter = ',')]
        written: Vec<u32>,
    },
    /// Check that a raw eMMC image holds every record of PACKAGE exactly as the unit stores it
    /// (host side; replaces a cmd 4 query, as hxupdate asks cmd 4 only once an update has begun).
    ImageCheck {
        image: PathBuf,
        package: PathBuf,
    },
    /// Print the cut plan a firmware-simulator power-cut sweep of PACKAGE must cover.
    CutPlan(CutPlanArgs),
    /// Record a power-cut sweep against the firmware simulator. It must cover every item of the
    /// package's cut plan (`cut-plan`); the harness writes one results line per cut:
    /// `DESC recovered=true|false sim-log=PATH sim-log=PATH [update-log=PATH ...]`; with
    /// `--plan logcut` also `LOGCUT-DESC kind=logcut parent-log=… parent-update-log=…
    /// write-log=… base-image=… cut=… sim-log=… update-log=… final-image=… recovered=…`
    /// (crates/hxupdate/PROTOCOL.md §4).
    AttestSweep(AttestSweepArgs),

    /// Record field evidence that a known vendor host image (records 0/1 of PACKAGE) runs a
    /// working update service: a real update on a unit, documented where --source says. Only
    /// for host images in the known-sites file; it lets this tool put the unit's own
    /// firmware back over ours (still with --owner-decides-host-install).
    AttestFieldUpdate {
        package: PathBuf,
        /// Where the update is documented, one token (e.g. notes/update.md#capture-1).
        #[arg(long)]
        source: String,
        /// The known-sites file (docs/known-sites.md), which names the host image.
        #[arg(long, value_name = "FILE")]
        known_sites: PathBuf,
        #[arg(long)]
        runs: Option<PathBuf>,
    },
    AttestTiming(AttestTimingArgs),
    /// Drive a log-cut power-cut sweep against the firmware simulator (docs/sweep-run.md).
    ///
    /// The cuts from the parent run's write log, one recovery per cut image and damaged
    /// record, the stage items, one boot per final image; writes OUT/results.txt for
    /// `attest-sweep --plan logcut` and OUT/failed.txt. Resumable: run it again to continue.
    SweepRun {
        /// The sweep's configuration (`key = value` lines).
        #[arg(long)]
        config: PathBuf,
        /// Parallel simulator runs (overrides `jobs =`).
        #[arg(long)]
        jobs: Option<usize>,
    },
}

// The arguments of `attest-sweep`.
#[derive(Args)]
struct AttestSweepArgs {
    package: PathBuf,
    #[arg(long)]
    results: PathBuf,
    /// The sweep tested the update service of the host image in this package (it wrote
    /// PACKAGE, records 0/1 included): recorded as that image's `service-sweep` evidence, and with
    /// `--plan logcut` as PACKAGE's `way-back-sweep` too, with the records in the order written.
    #[arg(long, value_name = "PKG")]
    service_under_test: Option<PathBuf>,
    /// The sweep installed PACKAGE (record 0 alone, a host image of ours) through the vendor
    /// firmware of the complete package PKG: recorded as PACKAGE's `install-sweep` evidence. Needs
    /// `--plan logcut`: records 0/1 of the image its runs started from must be PKG's.
    #[arg(long, value_name = "PKG", conflicts_with_all = ["service_under_test", "vendor_host"])]
    install_by: Option<PathBuf>,
    /// With --install-by: every recovery wrote PKG back instead of completing the install: recorded as
    /// PACKAGE's `install-undo-sweep`.
    #[arg(long, requires = "install_by")]
    undone: bool,
    /// The maker's firmware wrote PACKAGE after the rescue image in record 0 of this package had started it
    /// (way back b): recorded as PACKAGE's `maker-way-back-sweep`. Needs `--plan logcut`.
    #[arg(long, value_name = "PKG", conflicts_with_all = ["service_under_test", "vendor_host", "install_by"])]
    started_by: Option<PathBuf>,
    /// The rescue image in record 0 of this package wrote PACKAGE, another one, over itself: recorded as
    /// PACKAGE's `self-update-sweep`, which is no evidence for a unit with the maker's firmware. Needs
    /// `--plan logcut`.
    #[arg(long, value_name = "PKG", conflicts_with_all = ["service_under_test", "vendor_host", "install_by", "started_by"])]
    self_update_by: Option<PathBuf>,
    /// Plan kind: `full`, `vendor-representative` (needs --vendor-host) or `logcut` (cuts from
    /// a write log; with --service-under-test or --vendor-host as for the other two).
    #[arg(long, default_value = "full")]
    plan: String,
    /// With `--plan vendor-representative`: the package whose record 0 is the vendor host
    /// image whose update mode the simulated unit ran (the evidence is keyed by it).
    #[arg(long, value_name = "PKG")]
    vendor_host: Option<PathBuf>,
    /// The simulator's git repository: the commit its logs name must descend from the
    /// gate's minimum simulator commit.
    #[arg(long)]
    sim_repo: PathBuf,
    /// The known-sites file (docs/known-sites.md): what the gate has to know about the unit's
    /// firmware. The same file is needed to write to a unit.
    #[arg(long, value_name = "FILE")]
    known_sites: PathBuf,
    #[arg(long)]
    runs: Option<PathBuf>,
    /// Where the equivalence of recoveries without the DSPs (`run-config: dsp=off`, FS6+FS12
    /// held) is shown; required when a restart or recovery log ran without them, and recorded
    /// as `nodsp=PATH`.
    #[arg(long, value_name = "PATH")]
    no_dsp_evidence: Option<String>,
    /// With `--plan logcut`: sector ranges a final image may change besides the records and the
    /// parent run's own changes (one `0xFIRST[-0xLAST]` per line, `#` comments). Recorded as
    /// `allow=SHA256` of the file; every such change is printed.
    #[arg(long, value_name = "FILE")]
    allow_changed: Option<PathBuf>,
}

// The arguments of `attest-timing`.
#[derive(Args)]
struct AttestTimingArgs {
    package: PathBuf,
    /// The simulator's log (stderr) of the run.
    #[arg(long)]
    sim_log: PathBuf,
    /// The run started from this snapshot file (`--load-snapshot`); with --parent-log.
    #[arg(long, requires = "parent_log")]
    snapshot: Option<PathBuf>,
    /// The log of the run from power-on that saved --snapshot (same simulator, --exact).
    #[arg(long, requires = "snapshot")]
    parent_log: Option<PathBuf>,
    /// The simulator's git repository: the commit its logs name must descend from the
    /// gate's minimum simulator commit.
    #[arg(long)]
    sim_repo: PathBuf,
    /// The known-sites file (docs/known-sites.md): what the gate has to know about the unit's
    /// firmware. The same file is needed to write to a unit.
    #[arg(long, value_name = "FILE")]
    known_sites: PathBuf,
    #[arg(long)]
    runs: Option<PathBuf>,
}

#[derive(Args)]
struct Target {
    /// Built-in simulator (default): the reference unit behind the simulator's USB/IP stack.
    #[arg(long, conflicts_with_all = ["usbip", "device"])]
    simulator: bool,
    /// External simulator exported over USB/IP at this address (e.g. 127.0.0.1:3240).
    #[arg(long, value_name = "ADDR", conflicts_with = "device")]
    usbip: Option<String>,
    #[arg(long, default_value = BUSID)]
    busid: String,
    /// A physical unit. Needs --i-understand-the-risks.
    #[arg(long)]
    device: bool,
    #[arg(long)]
    i_understand_the_risks: bool,
    /// Message log file (required with --device for update).
    #[arg(long)]
    log: Option<PathBuf>,
    /// Unit stream port of the update service (default 0x03EF, spec 08 §6.1, §7.2).
    #[arg(long, value_parser = parse_u16)]
    service_port: Option<u16>,
    /// Host stream port (default: a fresh one per session).
    #[arg(long, value_parser = parse_u16)]
    client_port: Option<u16>,
    /// Seconds (wall clock) to wait for the unit's answer to a request before closing the
    /// stream and giving up (default: 30 for --device, 1800 for a simulator).
    #[arg(long, value_name = "SECS", value_parser = parse_secs)]
    reply_timeout: Option<std::time::Duration>,
    /// With --device: wait at most this long for the unit's rescue image, which offers its USB
    /// service for 60 s after power-on only. Start the command, then switch the unit off and on.
    #[arg(long, value_name = "SECS", value_parser = parse_secs, requires = "device")]
    wait_for_rescue: Option<std::time::Duration>,
}

impl Target {
    // TRLC-LINKS: REQ-SDK-502
    fn guesses(&self) -> Guesses {
        let mut g = Guesses::default();
        if let Some(p) = self.service_port {
            g.service_port = p;
        }
        if self.client_port.is_some() {
            g.client_port = self.client_port;
        }
        g
    }
}

// TRLC-LINKS: REQ-SDK-504
fn parse_secs(s: &str) -> Result<std::time::Duration, String> {
    let v: f64 = s.parse().map_err(|e| format!("{e}"))?;
    if !(v.is_finite() && v > 0.0 && v <= 86_400.0) {
        return Err("seconds must be > 0 and at most 86400".into());
    }
    Ok(std::time::Duration::from_secs_f64(v))
}

// TRLC-LINKS: REQ-SDK-502
fn parse_u16(s: &str) -> Result<u16, String> {
    parse_u32(s).and_then(|v| u16::try_from(v).map_err(|e| e.to_string()))
}

#[derive(Clone, Copy, ValueEnum)]
enum Loader {
    Fallback,
    FallbackCrc,
    Record0Only,
}

#[derive(Args)]
struct UpdateArgs {
    package: PathBuf,
    #[command(flatten)]
    target: Target,
    /// Package the unit runs now (record 3 comparison, panel version, simulator start state). Not
    /// needed for a unit with the rescue image, which reports itself what it runs.
    #[arg(long)]
    baseline: Option<PathBuf>,
    /// Panel version word the unit reports (default: from the baseline's record 3).
    #[arg(long, value_parser = parse_u32)]
    unit_panel_version: Option<u32>,
    /// Allow a changed record 3 (panel firmware).
    #[arg(long)]
    force_record3: bool,
    /// Built-in simulator: cut power before every request and inside every chunk.
    #[arg(long)]
    sweep: bool,
    /// Built-in simulator: how the unit's start-up loader picks a host copy.
    #[arg(long, value_enum, default_value = "fallback")]
    loader: Loader,
    /// Record of simulator runs (default: $XDG_STATE_HOME/hxupdate/runs.txt).
    #[arg(long)]
    runs: Option<PathBuf>,
    /// Device only, and required there: the known-sites file the simulator runs were recorded
    /// with (docs/known-sites.md).
    #[arg(long, value_name = "FILE")]
    known_sites: Option<PathBuf>,
    /// Do not send cmd 10 (the unit stays in update mode instead of resetting). With --device
    /// this is so without the option.
    #[arg(long)]
    no_reset: bool,
    /// Device only: the unit shows its normal screen, so end with cmd 10, which resets it.
    /// Without it you switch the unit off and on after the update. Never sent when the unit shows
    /// a sign of update mode: there it damaged a host copy in the simulator.
    #[arg(long, requires = "device", conflicts_with = "no_reset")]
    end_command: bool,
    /// Simulator only: skip the pre-select cmd 4 for data records (faster). Refused with
    /// --device; such runs never qualify a package for a unit.
    #[arg(long)]
    sim_fast: bool,
    /// Simulator only: also write records 0/1 (the host firmware). Off by default: they are
    /// not sent, and the unit's host copies must already carry the package's version.
    #[arg(long)]
    send_host_records: bool,
    /// Simulator only: the simulated unit runs the rescue image, which has its own order for
    /// records 0/1 (they are sent if the package has them). A physical unit says so itself, by its
    /// USB identity. With --sweep the run is recorded as `rescue-reference`.
    #[arg(long, conflicts_with = "device")]
    rescue_unit: bool,
    /// Simulator only, with --usbip and --send-host-records: record 0 before record 1, the order that the
    /// client does not choose for a unit with the maker's firmware. Such a run is not recorded.
    #[arg(long, conflicts_with_all = ["device", "rescue_unit", "service_under_test"], requires_all = ["usbip", "send_host_records"])]
    record0_first: bool,
    /// Device only: the owner's explicit decision to replace records 0/1 (the host firmware
    /// and with it update mode). The gate also requires the host image's service evidence. When the
    /// package has the same records 0/1 as the baseline, only a damaged copy is written.
    #[arg(long)]
    owner_decides_host_install: bool,
    /// With --usbip: this run tests the update service of the host image in package PKG
    /// (running in the simulator in update mode); on success it is recorded as that image's
    /// evidence (`service-full`).
    #[arg(long, value_name = "PKG")]
    service_under_test: Option<PathBuf>,
    /// Simulator only: before cmd 2 query cmd 4 only for partitions 0, 1 and the records
    /// written (recorded as `inspect=reduced`; such runs qualify only in vendor-representative
    /// sweeps). Device writes always query all 16.
    #[arg(long)]
    reduced_inspect: bool,
    /// Simulator power-cut harness: stop at this cut point (a `cut-plan` descriptor), print
    /// `SIM-CUT <desc>` and exit with status 3; the harness then cuts the simulator's power.
    #[arg(long, value_name = "DESC")]
    sim_cut: Option<String>,
    /// With --usbip: the simulator's log so far, for its timing mode. Only runs in the
    /// reference mode (`--exact`) can qualify a package for a unit.
    #[arg(long)]
    sim_log: Option<PathBuf>,
}

// TRLC-LINKS: REQ-SDK-502, REQ-SDK-053
fn parse_u32(s: &str) -> Result<u32, String> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16),
        None => s.parse(),
    }
    .map_err(|e| e.to_string())
}

// TRLC-LINKS: REQ-SDK-042
fn load(p: &Path) -> Result<Package, String> {
    let d = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Package::parse(&d).map_err(|e| format!("{}: {e}", p.display()))
}

// ENGMODEL-LINKS: IF-SDK-UPD-RUN-RECORDS
// TRLC-LINKS: REQ-SDK-052
fn runs_file(given: &Option<PathBuf>) -> PathBuf {
    given.clone().unwrap_or_else(|| {
        let base = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("hxupdate/runs.txt")
    })
}

// ENGMODEL-LINKS: IF-SDK-UPD-LOG
// TRLC-LINKS: REQ-SDK-055
fn open_log(p: &Option<PathBuf>) -> Result<Log, String> {
    match p {
        Some(p) => {
            let f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .map_err(|e| format!("{}: {e}", p.display()))?;
            Ok(Log::to_writer(Box::new(f)))
        }
        None => Ok(Log::default()),
    }
}

/// The log of an update; its first line names the client. An error if the file does not take it.
// TRLC-LINKS: REQ-SDK-055, REQ-SDK-520
fn update_log(p: &Option<PathBuf>) -> Result<Log, String> {
    let mut log = open_log(p)?;
    log.line(identity::line());
    match log.failure() {
        Some(e) => Err(format!("the log cannot be written: {e}")),
        None => Ok(log),
    }
}

// ENGMODEL-LINKS: IF-SDK-UPD-REF-USBIP
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-513
fn reference_server(baseline: &Package, loader: LoaderPolicy) -> Result<RefServer, String> {
    let mut u = Unit::new(loader);
    u.install(baseline);
    // Generic test ids: the built-in simulator never presents the unit's ids.
    RefServer::start(SimDevice::new(u), 0x1209, 0x0001).map_err(|e| e.to_string())
}

/// The one attached unit; with `--wait-for-rescue` the rescue image, once it appears.
// TRLC-LINKS: REQ-SDK-514
fn find_unit(wait: Option<std::time::Duration>) -> Result<usb::Found, String> {
    let Some(limit) = wait else {
        return units::only_unit(&usb::list()?);
    };
    println!(
        "waiting up to {} s for the rescue image: switch the unit off and on now, without holding \
         a footswitch",
        limit.as_secs()
    );
    units::wait_for_rescue(limit, usb::list, std::thread::sleep)
}

#[derive(clap::Args)]
struct CutPlanArgs {
    package: PathBuf,
    /// The sweep also writes records 0/1 (a host-service test; full plan only).
    #[arg(long)]
    with_host: bool,
    /// `full` (per archive, our own update service) or `vendor-representative` (the
    /// vendor's update mode; about 15 cuts on a subset package).
    #[arg(long, default_value = "full")]
    kind: String,
    /// Derive the log-cut plan from this eMMC write log of one complete update of PACKAGE
    /// (`helixlt-sim run --emmc-write-log`): the stage points, then one
    /// `logcut:RECORD:ROLE:TEAR:at=N[:seed=S]` line per cut for `helixlt-sim emmc-cut`,
    /// then one `# dropped ITEM: same cut image as ITEM` comment per tear left out because
    /// it gives the same image as an earlier tear of its write.
    #[arg(long, value_name = "LOG", requires = "base_image")]
    from_write_log: Option<PathBuf>,
    /// With --from-write-log (required): the image the logged run started from (its
    /// SHA-256 must be the log's base); the sectors' old contents come from it.
    #[arg(long, value_name = "IMG", requires = "from_write_log")]
    base_image: Option<PathBuf>,
    /// With --from-write-log: the tear modes per cut write, comma-separated (old, new,
    /// erased, erased-ff, partial@N, partial-old@N, garbage, unreadable). The gate's plan uses the
    /// default, or `rescue` for a sweep in which an image of ours writes or is installed.
    #[arg(long, default_value = hxupdate::logcut::DEFAULT_TEARS, requires = "from_write_log")]
    tears: String,
    /// With --from-write-log: `sample` (the gate's rule: first, middle, last data write
    /// per record; the end writes all up to 80, else five windows of 16 contiguous ones),
    /// `every` (every data write and end write), or `random:K` (the sample plus K seeded
    /// data writes per record and K seeded end writes).
    #[arg(long, default_value = "sample", requires = "from_write_log")]
    density: String,
}

#[derive(clap::Args)]
struct InspectArgs {
    #[command(flatten)]
    target: Target,
    /// With --usbip: the simulator's log of the booted unit. After the session the log (--log)
    /// gets `sim-log: bytes=N sha256=H` of that log as it was then, which binds the session to
    /// that boot for `attest-sweep` (`boot-inspect=`).
    #[arg(long, requires = "usbip")]
    sim_log: Option<PathBuf>,
    /// Say whether the unit runs, and holds in record 0, the rescue image of this package. The exit
    /// status is 1 if that is not shown. It is a check only: the way back never depends on it.
    #[arg(long, value_name = "PACKAGE")]
    build_of: Option<PathBuf>,
}

/// Ask a rescue image which build it is, and compare with the package given; whether nothing speaks
/// against that package.
// TRLC-LINKS: REQ-SDK-548
fn show_build<T: Transport>(t: &mut T, of: Option<&Package>) -> bool {
    let limit = t.reply_timeout();
    let build = match diag::build(t, limit) {
        Ok(b) => b,
        Err(why) => {
            println!("rescue image build: not known ({why})");
            return of.is_none();
        }
    };
    println!("{build}");
    let Some(p) = of else { return true };
    let said = diag::is_build_of(&build, p);
    let shown = said.is_ok();
    println!("{}", said.unwrap_or_else(|why| why));
    if !shown {
        println!("{}", recovery::OTHER_BUILD);
    }
    shown
}

/// What a session that ends without an update leaves on a unit.
const AFTER_INSPECT: &str = "note: a unit in normal operation keeps the update-service stream \
until it is powered off: power-cycle it before the next session. A unit in update mode shows \
that the update failed after a session without an update. Nothing was written, so it is expected to \
start normally after a power cycle (seen on one unit).";

/// The log of an inspection, and the simulator log it is bound to.
struct InspectLog<'a> {
    log: Log,
    sim: Option<&'a Path>,
    /// What to do after a session with a device.
    after: &'static str,
}

// TRLC-LINKS: REQ-SDK-505, REQ-SDK-524
fn run_inspect<T: Transport>(t: &mut T, logs: InspectLog, g: Guesses) -> Result<u8, String> {
    let device = t.target() == hxupdate::transport::Target::Device;
    let mut s = Session::connect(
        t,
        g,
        SessionOpts {
            access: Access::ReadOnly,
            log: logs.log,
        },
    )
    .map_err(|e| e.to_string())?;
    let r = client::inspect(&mut s);
    let closed = s.close_wait();
    let i = r.map_err(|e| e.to_string())?;
    // the session's result, and the boot it ran against (read by the gate, logcut::inspect_bound)
    let mut log = s.into_log();
    log.line(format!(
        "inspect: result={} protocol-id={:#010x} partitions={} closed={closed}",
        if i.mismatches().is_empty() {
            "ok"
        } else {
            "mismatch"
        },
        i.protocol_id,
        i.info.first().copied().unwrap_or(0)
    ));
    if let Some(p) = logs.sim {
        log.line(logcut::sim_log_prefix(p)?);
    }
    print!("{}", i.describe());
    println!("partitions: not queried (hxupdate asks for them only once an update has begun)");
    for m in i.mismatches() {
        println!("mismatch: {m}");
    }
    if !closed {
        println!("warning: the unit did not answer the close");
    }
    println!("{}", recovery::INSPECT_PROVES_LITTLE);
    if device {
        println!("{}", logs.after);
    }
    Ok(inspect_status(i.mismatches().is_empty(), device))
}

/// The exit status of an inspection of a unit that answered as expected: not 0, because the unit
/// answers the same in update mode after a failed update.
const NOTHING_PROVEN: u8 = 4;

/// The exit status of an inspection. A simulator's result is 0, as the gate reads it together with
/// the simulator's own log (`logcut::inspect_bound`).
// TRLC-LINKS: REQ-SDK-505, REQ-SDK-524
fn inspect_status(as_expected: bool, device: bool) -> u8 {
    match (as_expected, device) {
        (false, _) => 1,
        (true, true) => NOTHING_PROVEN,
        (true, false) => 0,
    }
}

// TRLC-LINKS: REQ-SDK-505, REQ-SDK-050
fn inspect(a: &InspectArgs) -> Result<u8, String> {
    let t = &a.target;
    let log = open_log(&t.log)?;
    let of = a.build_of.as_deref().map(load).transpose()?;
    if t.device {
        return inspect_device(t, log, of.as_ref());
    }
    if of.is_some() && t.usbip.is_none() {
        return Err("--build-of needs --device or --usbip".into());
    }
    if let Some(addr) = &t.usbip {
        let mut tr = usbip(addr, &t.busid, t.reply_timeout)?;
        let same = of.is_none() || show_build(&mut tr, of.as_ref());
        let sim = a.sim_log.as_deref();
        let status = run_inspect(
            &mut tr,
            InspectLog {
                log,
                sim,
                after: "",
            },
            t.guesses(),
        )?;
        return Ok(if same { status } else { 1 });
    }
    let base = hxupdate::testpkg::synth_package(0x0380_0000, 1);
    let srv = reference_server(&base, LoaderPolicy::FallbackHeader)?;
    let mut tr = usbip(&srv.addr, BUSID, t.reply_timeout)?;
    run_inspect(
        &mut tr,
        InspectLog {
            log,
            sim: None,
            after: "",
        },
        t.guesses(),
    )
}

/// Read-only queries on the one attached unit.
// TRLC-LINKS: REQ-SDK-505, REQ-SDK-051, REQ-SDK-514
fn inspect_device(t: &Target, log: Log, of: Option<&Package>) -> Result<u8, String> {
    if !t.i_understand_the_risks {
        return Err(
            "--device needs --i-understand-the-risks (the protocol is not yet verified on a unit)"
                .into(),
        );
    }
    let u = find_unit(t.wait_for_rescue)?;
    println!("found: {u}");
    if let Some(why) = u.identity.refusal() {
        return Err(why);
    }
    let after = match u.identity {
        usb::Identity::Rescue => recovery::AFTER_RESCUE_INSPECT,
        _ if of.is_some() => return Err(format!("--build-of: a {u} runs no rescue image")),
        _ => AFTER_INSPECT,
    };
    let auth = gate::Authorization::read_only();
    let mut tr = usb::open(&u, &auth)?;
    tr.reply_timeout = t.reply_timeout.unwrap_or(tr.reply_timeout);
    let same = u.identity != usb::Identity::Rescue || show_build(&mut tr, of);
    let status = run_inspect(
        &mut tr,
        InspectLog {
            log,
            sim: None,
            after,
        },
        t.guesses(),
    )?;
    Ok(if same { status } else { 1 })
}

/// A USB/IP transport to `addr`, with the reply timeout given (else its default).
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-504
fn usbip(
    addr: &str,
    busid: &str,
    reply_timeout: Option<std::time::Duration>,
) -> Result<UsbIpTransport, String> {
    let mut tr = UsbIpTransport::connect(addr, busid).map_err(|e| e.to_string())?;
    tr.reply_timeout = reply_timeout.unwrap_or(tr.reply_timeout);
    Ok(tr)
}

// TRLC-LINKS: REQ-SDK-042, REQ-SDK-053, REQ-SDK-054
fn lint_print(pkg: &Package, ctx: &Context) -> bool {
    let r = lint::lint(pkg, ctx);
    for f in r
        .findings
        .iter()
        .filter(|f| f.severity >= Severity::Warning)
    {
        println!("{f}");
    }
    !r.has_errors()
}

// TRLC-LINKS: REQ-SDK-508
fn progress(r: u32, n: usize, t: usize) {
    // not eprintln!, which panics when the terminal is gone: never between two records
    let _ = writeln!(io::stderr(), "  record {r:2} verified ({n}/{t})");
}

/// Print a line of a device update's result; a closed terminal or pipe does not matter (not
/// println!, which panics then).
// TRLC-LINKS: REQ-SDK-055
fn say(s: &str) {
    let _ = writeln!(io::stdout(), "{s}");
}

/// A package to write and what it is written over.
struct Job<'a> {
    a: &'a UpdateArgs,
    pkg: Package,
    base: Option<Package>,
    runs: PathBuf,
    known: Known,
    sha256: String,
}

impl Job<'_> {
    /// What the unit holds before the update: the baseline, else the package itself.
    // TRLC-LINKS: REQ-SDK-050
    fn start(&self) -> &Package {
        self.base.as_ref().unwrap_or(&self.pkg)
    }

    /// Lint for a simulator run; errors do not stop it, but the run is recorded as failed.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-053, REQ-SDK-054
    fn lint_for_simulator(&self) -> bool {
        let ctx = Context {
            unit_panel_version: gate::panel_version(self.a.unit_panel_version, self.base.as_ref()),
            baseline: self.base.as_ref(),
            force_record3: self.a.force_record3,
            for_device: false,
            ..Context::default()
        };
        let lint_ok = lint_print(&self.pkg, &ctx);
        if !lint_ok {
            println!("lint errors: the simulator run continues, but the run is recorded as failed");
        }
        lint_ok
    }

    /// The options of a write that ends with cmd 10 if `end`.
    // TRLC-LINKS: REQ-SDK-507, REQ-SDK-510
    fn options(&self, end: bool, host: HostRecords) -> Options {
        Options {
            end,
            progress: Some(progress),
            send_progress: false,
            sim_fast: self.a.sim_fast,
            host,
            rescue_unit: false,
            record0_first: false,
        }
    }
}

impl Loader {
    // TRLC-LINKS: REQ-SDK-513
    fn policy(self) -> LoaderPolicy {
        match self {
            Loader::Fallback => LoaderPolicy::FallbackHeader,
            Loader::FallbackCrc => LoaderPolicy::FallbackCrc,
            Loader::Record0Only => LoaderPolicy::Record0Only,
        }
    }
}

// ENGMODEL-LINKS: IF-SDK-UPDATE-CLI, FLOW-SDK-UPDATE-UNIT
// TRLC-LINKS: REQ-SDK-050
fn update(a: &UpdateArgs) -> Result<bool, String> {
    with_job(a, run_job)
}

/// Load the files that `a` names and do `f` with them.
// TRLC-LINKS: REQ-SDK-050
fn with_job<R>(a: &UpdateArgs, f: impl FnOnce(&Job<'_>) -> Result<R, String>) -> Result<R, String> {
    let pkg = load(&a.package)?;
    let base = a.baseline.as_deref().map(load).transpose()?;
    let runs = runs_file(&a.runs);
    let known = a.known_sites.as_deref().map(Known::load).transpose()?;
    let sha256 = pkg.sha256_hex();
    println!("package {}: archive SHA-256 {sha256}", a.package.display());
    let job = Job {
        a,
        pkg,
        base,
        runs,
        known: known.unwrap_or_default(),
        sha256,
    };
    f(&job)
}

/// The update on the target that the command line names.
// TRLC-LINKS: REQ-SDK-050
fn run_job(job: &Job<'_>) -> Result<bool, String> {
    let a = job.a;
    if a.target.device {
        return update_device(job);
    }
    let lint_ok = job.lint_for_simulator();
    if a.sim_fast {
        println!("--sim-fast: shortened sequence; this run cannot qualify the package for a unit");
    }
    match &a.target.usbip {
        Some(addr) => update_usbip(job, addr, lint_ok),
        None => update_reference(job, lint_ok),
    }
}

/// The timing mode of the simulator log given (`unknown` without one).
// ENGMODEL-LINKS: IF-SDK-UPD-SIM-LOG
// TRLC-LINKS: REQ-SDK-052
fn sim_timing(sim_log: &Option<PathBuf>) -> Result<String, String> {
    let Some(p) = sim_log else {
        return Ok("unknown".into());
    };
    let text = fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(gate::parse_sim_log(&text)
        .0
        .unwrap_or_else(|| "unknown".into()))
}

/// Whether the simulator whose log is `sim_log` ran the host image `key`.
// TRLC-LINKS: REQ-SDK-526
fn ran_in(sim_log: &Option<PathBuf>, key: &gate::HostImage) -> Result<(), String> {
    let p = sim_log
        .as_ref()
        .ok_or("no --sim-log, which names the host image that ran")?;
    let log = fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    gate::ran_host_image(&log, key)
}

/// How a session is set up for an update.
#[derive(Clone)]
struct SessionSetup {
    g: Guesses,
    sim_cut: Option<client::SimCut>,
    reduced_inspect: bool,
    /// The user's stop request ([`signals`]; device writes only).
    stop: Option<&'static std::sync::atomic::AtomicBool>,
}

/// What a session saw besides its result.
#[derive(Default)]
struct Seen {
    /// The link anomalies the client absorbed (repeats, trailing), if the session opened.
    absorbed: Option<(u32, u32)>,
    /// Why the log is not complete.
    log_failure: Option<String>,
}

/// Write the prepared package in a new session.
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-055
fn session_update<T: Transport>(
    tr: &mut T,
    (setup, log): (SessionSetup, Log),
    (ready, opts): (&Prepared<'_>, &Options),
) -> (Result<client::Written, client::Error>, Seen) {
    let mut seen = Seen::default();
    let r = Session::connect(
        tr,
        setup.g,
        SessionOpts {
            access: Access::ReadWrite,
            log,
        },
    )
    .and_then(|mut s| {
        s.sim_cut = setup.sim_cut;
        s.reduced_inspect = setup.reduced_inspect;
        s.stop = setup.stop;
        let r = client::update_prepared(&mut s, ready, opts);
        s.log_anomalies();
        seen.absorbed = Some(s.anomalies());
        seen.log_failure = s.log.failure().map(str::to_string);
        r
    });
    (r, seen)
}

/// The longest wait for one answer of the rescue image's diagnostics.
const DIAGNOSTICS_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// As [`session_update`]. If the rescue image can read neither host copy, the user is asked on `input`
/// whether to unlock record 0 ([`recovery::UNLOCK_QUESTION`]); after the typed phrase, and nothing else, the
/// unlock and one more session follow on the same connection. `log` opens the log of a session.
// TRLC-LINKS: REQ-SDK-557, REQ-SDK-508
fn update_or_unlock<T: Transport>(
    tr: &mut T,
    (setup, log): (SessionSetup, impl Fn() -> Result<Log, String>),
    what: (&Prepared<'_>, &Options),
    input: impl FnOnce(&mut String) -> io::Result<usize>,
) -> Result<(Result<client::Written, client::Error>, Seen), String> {
    let (r, seen) = session_update(tr, (setup.clone(), log()?), what);
    if !matches!(r, Err(client::Error::NeedsUnlock(_))) {
        return Ok((r, seen));
    }
    say(recovery::UNLOCK_QUESTION);
    say(&format!(
        "Type `{}` to do it, anything else to stop:",
        recovery::UNLOCK_PHRASE
    ));
    let mut typed = String::new();
    let read = input(&mut typed);
    if read.is_err() || typed.trim() != recovery::UNLOCK_PHRASE {
        say("not unlocked");
        return Ok((r, seen));
    }
    let mut second = log()?;
    second.line("unlock of record 0, confirmed by the user".into());
    if let Err(why) = diag::unlock(tr, DIAGNOSTICS_WAIT) {
        second.line(format!("the unlock failed: {why}"));
        let e = client::Error::Safety(format!(
            "the unlock failed: {why}. Nothing was written. {}",
            recovery::RESCUE_STAY_ON
        ));
        return Ok((Err(e), seen));
    }
    let (r, again) = session_update(tr, (setup, second), what);
    let sum = |(a, b): (u32, u32), (c, d): (u32, u32)| (a.saturating_add(c), b.saturating_add(d));
    let absorbed = match (seen.absorbed, again.absorbed) {
        (Some(a), Some(b)) => Some(sum(a, b)),
        _ => None,
    };
    let log_failure = seen.log_failure.or(again.log_failure);
    Ok((
        r,
        Seen {
            absorbed,
            log_failure,
        },
    ))
}

/// The package prepared for a simulator; the baseline counts if it is complete.
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-508
fn prepare_simulator<'a>(job: &'a Job, g: &Guesses) -> Result<Prepared<'a>, client::Error> {
    let ready = Prepared::new(&job.pkg, g)?;
    match job.base.as_ref().filter(|b| client::is_complete(b)) {
        Some(b) => ready.with_baseline(b),
        None => Ok(ready),
    }
}

/// Update against an external simulator over USB/IP, recorded as that archive's run (and, with
/// `--service-under-test`, as the host image's service evidence).
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-052
fn update_usbip(job: &Job, addr: &str, lint_ok: bool) -> Result<bool, String> {
    let a = job.a;
    let timing = usbip_preflight(a, addr)?;
    let g = a.target.guesses();
    // before the stream is opened, as for a device
    let ready = prepare_simulator(job, &g).map_err(|e| e.to_string())?;
    let mut tr = usbip(addr, &a.target.busid, a.target.reply_timeout)?;
    let sim_cut = a
        .sim_cut
        .as_ref()
        .map(|d| client::SimCut::parse(d).ok_or(format!("--sim-cut: bad descriptor {d}")))
        .transpose()?;
    let setup = SessionSetup {
        g,
        sim_cut,
        reduced_inspect: a.reduced_inspect,
        stop: None,
    };
    let host = if a.send_host_records || a.rescue_unit {
        HostRecords::Write
    } else {
        HostRecords::Keep
    };
    let opts = Options {
        rescue_unit: a.rescue_unit,
        record0_first: a.record0_first,
        ..job.options(!a.no_reset, host)
    };
    let log = || update_log(&a.target.log);
    let input = |typed: &mut String| io::stdin().lock().read_line(typed);
    let (r, seen) = update_or_unlock(&mut tr, (setup, log), (&ready, &opts), input)?;
    let anom = seen
        .absorbed
        .and_then(|(r, t)| u64::from(r).checked_add(u64::from(t)));
    if let Err(client::Error::SimCut(d)) = &r {
        println!("SIM-CUT {d}");
        std::process::exit(3);
    }
    let ok = r.is_ok() && lint_ok;
    let records = r.as_ref().ok().map(|w| w.records.clone());
    let run = usbip_run(a, &timing, (anom, records));
    // its order is that of a unit with the rescue image, which this run says nothing about
    if !a.record0_first {
        record_usbip_runs(job, &run, (r.is_ok(), lint_ok))?;
    }
    let w = r.map_err(|e| e.to_string())?;
    if let Some(n) = &w.host_note {
        println!("{n}");
    }
    let place = match a.record0_first {
        true => "not recorded (--record0-first)".into(),
        false => format!("recorded in {}", job.runs.display()),
    };
    println!(
        "written: records {:?}, {} chunks; {place}",
        w.records, w.chunks
    );
    Ok(ok)
}

/// Before an update over USB/IP: no sweep there (the harness drives it), and the simulator's
/// timing mode from its log (a run qualifies only in `--exact`).
// TRLC-LINKS: REQ-SDK-052
fn usbip_preflight(a: &UpdateArgs, addr: &str) -> Result<String, String> {
    if a.sweep {
        return Err(format!(
            "a power-cut sweep against the firmware simulator at {addr} restarts the \
             simulator for every cut: drive it with a script around `helixlt-sim --exact \
             --emmc-cut-after-writes N --emmc-out` / `--emmc`, and record it with \
             `hxupdate attest-sweep` (target `{}`)",
            gate::RUN_FIRMWARE_SWEEP
        ));
    }
    let timing = sim_timing(&a.sim_log)?;
    if timing != gate::TIMING_EXACT {
        println!(
            "simulator timing mode `{timing}`: this run cannot qualify the package for a unit \
             (needs `--exact` and --sim-log)"
        );
    }
    Ok(timing)
}

/// The run record of a USB/IP update (key, target and outcome filled in by the caller).
// TRLC-LINKS: REQ-SDK-052
fn usbip_run(
    a: &UpdateArgs,
    timing: &str,
    (anom, records): (Option<u64>, Option<Vec<u32>>),
) -> SimRun {
    SimRun {
        key: String::new(),
        target: String::new(),
        cuts: 0,
        bricks: 0,
        ok: false,
        timing: timing.into(),
        late_calls: None,
        sim_fast: a.sim_fast,
        plan: None,
        sim: None,
        reduced_inspect: a.reduced_inspect,
        snap: None,
        anomalies: anom,
        nodsp: None,
        allowed: None,
        keys_ignored: 0,
        client: Some(identity::token()),
        records,
        host: None,
        options: None,
        programs: None,
    }
}

/// The `service-full` run of the host image in the package `sut`. It passed only if the update was
/// `written`, the payload was a whole package of the maker, and the simulator says that it started this image.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-526, REQ-SDK-527
fn service_run(job: &Job, run: &SimRun, (sut, written): (&Path, bool)) -> Result<SimRun, String> {
    let host = load(sut)?;
    let img = host
        .archive
        .record(0)
        .ok_or("--service-under-test: package has no record 0")?;
    let home = gate::leads_home(&job.pkg, &job.known);
    if let Err(why) = &home {
        println!("--service-under-test: {why}; the run does not count for this image");
    }
    let image = gate::HostImage::of(&img.image);
    let ran = ran_in(&job.a.sim_log, &image);
    if let Err(why) = &ran {
        println!("--service-under-test: {why}; the run does not count for this image");
    }
    Ok(SimRun {
        key: image.sha256,
        target: gate::RUN_SERVICE_FULL.into(),
        ok: written && home.is_ok() && ran.is_ok(),
        ..run.clone()
    })
}

/// Record a USB/IP update: with `--service-under-test` as that host image's `service-full`
/// evidence (a full, valid package written through it), and as the archive's run.
// TRLC-LINKS: REQ-SDK-052
fn record_usbip_runs(
    job: &Job,
    run: &SimRun,
    (written, lint_ok): (bool, bool),
) -> Result<(), String> {
    if let Some(sut) = &job.a.service_under_test {
        let service = service_run(job, run, (sut, written))?;
        gate::record_run(&job.runs, &service).map_err(|e| e.to_string())?;
    }
    let external = SimRun {
        key: job.sha256.clone(),
        target: RUN_USBIP_EXTERNAL.into(),
        ok: written && lint_ok,
        ..run.clone()
    };
    gate::record_run(&job.runs, &external).map_err(|e| e.to_string())
}

/// Update (or with `--sweep`, power-cut sweep) the built-in reference unit.
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-513
fn update_reference(job: &Job, lint_ok: bool) -> Result<bool, String> {
    let a = job.a;
    let g = a.target.guesses();
    // a unit with the rescue image: the baseline says so, or the package's record 0 with our tag
    let holds = a
        .rescue_unit
        .then(|| hxupdate::testpkg::with_rescue_stand_in(job.start()));
    let plan = sweep::Sweep {
        baseline: holds.as_ref().unwrap_or(job.start()),
        pkg: &job.pkg,
        loader: a.loader.policy(),
        client: sweep::Client {
            g: &g,
            send_host: true,
        },
        rescue: a.rescue_unit,
        inside: 1500,
    };
    let srv = reference_server(plan.baseline, plan.loader)?;
    if a.sweep {
        return reference_sweep(job, &srv, (&plan, lint_ok));
    }
    if a.rescue_unit {
        srv.replace(sweep::start_unit(&plan))
            .map_err(|e| e.to_string())?;
    }
    let w = sweep::update_usbip(
        &srv,
        &job.pkg,
        (&a.target.guesses(), update_log(&a.target.log)?),
    )
    .map_err(|e| e.to_string())?;
    let b = srv.reboot().map_err(|e| e.to_string())?;
    println!(
        "written: records {:?}, {} chunks; unit starts: {b:?}",
        w.records, w.chunks
    );
    Ok(lint_ok)
}

// TRLC-LINKS: REQ-SDK-512
fn sweep_progress(n: usize, t: usize) {
    if n.is_multiple_of(20) {
        eprintln!("  cut {n}/{t}");
    }
}

/// Power-cut sweep through the simulator's USB stack, recorded as the archive's
/// `usbip-reference` run (`rescue-reference` with `--rescue-unit`).
// TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
fn reference_sweep(
    job: &Job,
    srv: &RefServer,
    (plan, lint_ok): (&sweep::Sweep<'_>, bool),
) -> Result<bool, String> {
    let rep = sweep::sweep_usbip(srv, plan, sweep_progress);
    print_sweep(&rep);
    // Only the documented loader behaviour qualifies; the others are what-if studies.
    let ok = rep.ok() && lint_ok && plan.loader == LoaderPolicy::FallbackHeader;
    let run = SimRun {
        key: job.sha256.clone(),
        target: match plan.rescue {
            true => gate::RUN_RESCUE_REFERENCE,
            false => RUN_USBIP_REFERENCE,
        }
        .into(),
        cuts: rep.results.len(),
        bricks: rep.bricks().len(),
        ok,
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
        records: (!rep.records.is_empty()).then(|| rep.records.clone()),
        host: None,
        options: None,
        programs: None,
    };
    gate::record_run(&job.runs, &run).map_err(|e| e.to_string())?;
    println!("recorded in {}", job.runs.display());
    Ok(ok)
}

// TRLC-LINKS: REQ-SDK-512
fn print_sweep(rep: &sweep::Report) {
    println!(
        "sweep: {} requests, {} chunks, {} cuts; unrecoverable {}, not recovered {}, violations {}",
        rep.requests,
        rep.chunks,
        rep.results.len(),
        rep.bricks().len(),
        rep.failures().len(),
        rep.violations.len()
    );
    for b in rep.bricks().iter().take(10) {
        println!("  unrecoverable: {:?} -> {:?}", b.cut, b.boot);
    }
    for v in rep.violations.iter().take(10) {
        println!("  violation: {v}");
    }
}

/// Refusals before any USB access: simulator-only options, the risk flag, the log file, an
/// interactive terminal for the confirmation.
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-055
fn device_preconditions(a: &UpdateArgs) -> Result<(), String> {
    if simulator_only_options(a) {
        return Err(
            "--sim-fast, --send-host-records and --service-under-test are for simulator runs only"
                .into(),
        );
    }
    if !a.target.i_understand_the_risks {
        return Err("--device needs --i-understand-the-risks".into());
    }
    if a.target.log.is_none() {
        return Err("--device needs --log FILE".into());
    }
    if !io::stdin().is_terminal() {
        return Err("--device needs an interactive terminal for the confirmation".into());
    }
    Ok(())
}

// TRLC-LINKS: REQ-SDK-051
fn simulator_only_options(a: &UpdateArgs) -> bool {
    let sim_flags = a.sim_fast || a.send_host_records || a.reduced_inspect || a.record0_first;
    let sim_inputs = a.service_under_test.is_some() || a.sim_cut.is_some();
    sim_flags || sim_inputs
}

/// The gate's checks and the user's confirmation; `None` (reasons printed) if refused.
// ENGMODEL-LINKS: SM-SDK-UPD-WRITE-GATE
// TRLC-LINKS: REQ-SDK-051
fn authorize_device(
    job: &Job,
    unit: usb::Identity,
    input: impl BufRead,
) -> Option<gate::Authorization> {
    let a = job.a;
    let req = gate::Request {
        pkg: &job.pkg,
        baseline: job.base.as_ref(),
        unit_panel_version: a.unit_panel_version,
        force_record3: a.force_record3,
        risk_flag: a.target.i_understand_the_risks,
        log_file: a.target.log.is_some(),
        evidence: gate::Evidence {
            path: &job.runs,
            known: &job.known,
        },
        unit,
        owner_host_install: a.owner_decides_host_install,
    };
    match gate::authorize(&req, input, io::stdout()) {
        Ok(auth) => Some(auth),
        Err(why) => {
            for w in why {
                println!("refused: {w}");
            }
            None
        }
    }
}

// TRLC-LINKS: REQ-SDK-051, REQ-SDK-055, REQ-SDK-514
fn update_device(job: &Job) -> Result<bool, String> {
    if !usb::WRITES_TO_A_UNIT {
        return Err(usb::NO_WRITES.into());
    }
    device_preconditions(job.a)?;
    write_device(job, &mut Real)
}

/// What a device write needs from outside: the unit, the link to it, the user and the computer. The
/// tests put the reference unit in its place.
trait Bench {
    type Link: Transport;
    /// The one attached unit; with `wait` the rescue image, once it appears.
    fn unit(&mut self, wait: Option<std::time::Duration>) -> Result<usb::Found, String>;
    /// What the user types.
    fn input(&mut self) -> Box<dyn BufRead + '_>;
    /// Hold off the computer's sleep.
    fn awake(&mut self) -> Result<Awake, String>;
    fn power(&self) -> awake::Power;
    fn open(
        &mut self,
        unit: &usb::Found,
        auth: &gate::Authorization,
        reply_timeout: Option<std::time::Duration>,
    ) -> Result<Self::Link, String>;
}

/// This computer and a unit on its USB bus.
struct Real;

impl Bench for Real {
    type Link = usb::UsbTransport;

    // TRLC-LINKS: REQ-SDK-514
    fn unit(&mut self, wait: Option<std::time::Duration>) -> Result<usb::Found, String> {
        find_unit(wait)
    }

    // TRLC-LINKS: REQ-SDK-051
    fn input(&mut self) -> Box<dyn BufRead + '_> {
        Box::new(io::stdin().lock())
    }

    // TRLC-LINKS: REQ-SDK-523
    fn awake(&mut self) -> Result<Awake, String> {
        Awake::hold(awake::tool())
    }

    // TRLC-LINKS: REQ-SDK-523
    fn power(&self) -> awake::Power {
        awake::power(Path::new(awake::SUPPLIES))
    }

    // TRLC-LINKS: REQ-SDK-051, REQ-SDK-504, REQ-SDK-508
    fn open(
        &mut self,
        unit: &usb::Found,
        auth: &gate::Authorization,
        reply_timeout: Option<std::time::Duration>,
    ) -> Result<usb::UsbTransport, String> {
        signals::install(STOP_NOTICE)?;
        let mut tr = usb::open(unit, auth)?;
        tr.reply_timeout = reply_timeout.unwrap_or(tr.reply_timeout);
        Ok(tr)
    }
}

/// The computer stays awake for the write: its sleep is held off, or the user has confirmed that
/// it is switched off. An error refuses the write.
// TRLC-LINKS: REQ-SDK-523
fn stay_awake(bench: &mut impl Bench) -> Result<Option<Awake>, String> {
    let why = match bench.awake() {
        Ok(held) => return Ok(Some(held)),
        Err(why) => why,
    };
    let power = bench.power();
    awake::without_hold(&why, power, (bench.input(), io::stdout())).map(|()| None)
}

/// The recovery of this write, with its own files and options.
// TRLC-LINKS: REQ-SDK-522
fn way_back(job: &Job, identity: usb::Identity) -> recovery::Way {
    let a = job.a;
    let rescue = identity == usb::Identity::Rescue;
    let file = |p: Option<&PathBuf>| p.map_or("BASELINE".into(), |p| p.display().to_string());
    // without one the maker's package stands for itself, which also holds in its own update mode
    let baseline = file(a.baseline.as_ref().or(rescue.then_some(&a.package)));
    let whole = !gate::recovery_is_baseline(&job.pkg);
    let mut options = Vec::new();
    if let Some(p) = &a.runs {
        options.extend(["--runs".to_string(), p.display().to_string()]);
    }
    if let Some(v) = a.unit_panel_version {
        options.extend(["--unit-panel-version".to_string(), format!("{v:#x}")]);
    }
    // a whole package is judged with what allowed it the first time
    let again = [
        ("--force-record3", a.force_record3),
        ("--owner-decides-host-install", a.owner_decides_host_install),
    ];
    let wait = a.target.wait_for_rescue;
    let wait = wait
        .map(|d| d.as_secs())
        .or(rescue.then_some(recovery::RESCUE_WAIT_S));
    options.extend(
        again
            .iter()
            .filter(|(_, given)| whole && *given)
            .map(|(o, _)| (*o).to_string()),
    );
    recovery::Way {
        log: file(a.target.log.as_ref()),
        known_sites: file(a.known_sites.as_ref()),
        package: if whole {
            a.package.display().to_string()
        } else {
            baseline.clone()
        },
        baseline,
        options,
        wait,
    }
}

/// A device write, on the unit and the computer that `bench` gives.
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-055, REQ-SDK-514, REQ-SDK-518, REQ-SDK-520, REQ-SDK-522, REQ-SDK-523
fn write_device<B: Bench>(job: &Job, bench: &mut B) -> Result<bool, String> {
    let a = job.a;
    // Waiting for the rescue image: checks and confirmation come first, its 60 s are for the write.
    let present = match a.target.wait_for_rescue {
        Some(_) => None,
        None => Some(bench.unit(None)?),
    };
    let identity = present
        .as_ref()
        .map_or(usb::Identity::Rescue, |u| u.identity);
    match &present {
        Some(u) => println!("found: {u}"),
        None => println!("for a unit that runs the rescue image"),
    }
    let g = a.target.guesses();
    // Everything that takes time (hashes, chunks) happens before the unit is opened. What a
    // package leaves unchecked is shown before the user confirms.
    let ready = prepare_device(job, &g, identity);
    let update_mode = present.as_ref().is_none_or(footswitch_update_mode);
    let way = show_before_consent(job, &ready, (identity, update_mode));
    let Some(auth) = authorize_device(job, identity, bench.input()) else {
        return Ok(false);
    };
    let ready = ready.map_err(|e| e.to_string())?;
    let _awake = stay_awake(bench)?;
    let unit = match present {
        Some(u) => u,
        None => bench.unit(a.target.wait_for_rescue)?,
    };
    let mut log = update_log(&a.target.log)?;
    log.line(format!(
        "device write of archive {} to {unit}: {unit:?}",
        job.sha256
    ));
    if !auth.covers(&job.pkg) {
        return Err("authorization does not cover this package (SHA-256 differs)".into());
    }
    // the session has a log of its own
    drop(log);
    let mut tr = bench.open(&unit, &auth, a.target.reply_timeout)?;
    if identity == usb::Identity::Rescue {
        warn_of_another_build(job, &mut tr);
    }
    // records 0/1 only with the gate's evidence and the owner's decision
    let opts = Options {
        sim_fast: false,
        rescue_unit: identity.own_service(),
        ..job.options(a.end_command && !update_mode, auth.host_records())
    };
    let setup = SessionSetup {
        g,
        sim_cut: None,
        reduced_inspect: false,
        stop: Some(&signals::STOP),
    };
    let log = || update_log(&a.target.log);
    let input = |typed: &mut String| bench.input().read_line(typed);
    let (r, seen) = update_or_unlock(&mut tr, (setup, log), (&ready, &opts), input)?;
    let after = After::of(&job.pkg, &opts);
    let (text, ok) = device_result(&r, &seen, (&way, after));
    say(&text);
    // the terminal may be gone (a hang-up is a stop request): the log says it too
    if let Ok(mut log) = open_log(&a.target.log) {
        log.line(format!("result: {text}"));
    }
    Ok(ok)
}

/// Say if the way back was not swept with the build of the rescue image that the unit on `tr` runs. The write
/// goes on whatever the unit answers: this must never keep it from its maker's firmware.
// TRLC-LINKS: REQ-SDK-556
fn warn_of_another_build<T: Transport>(job: &Job, tr: &mut T) {
    let build = diag::programs(tr, DIAGNOSTICS_WAIT);
    let ev = gate::Evidence {
        path: &job.runs,
        known: &job.known,
    };
    let Some(why) = gate::other_build_swept(&ev, &job.sha256, &build) else {
        return;
    };
    let text = format!("warning: {why}. The way back goes on");
    say(&text);
    if let Ok(mut log) = open_log(&job.a.target.log) {
        log.line(text);
    }
}

/// Show what the user has to know before the decision: what stays unchecked, and the way back.
// TRLC-LINKS: REQ-SDK-056, REQ-SDK-507, REQ-SDK-519
fn show_before_consent(
    job: &Job,
    ready: &Result<Prepared<'_>, client::Error>,
    (identity, update_mode): (usb::Identity, bool),
) -> recovery::Way {
    for n in ready.iter().flat_map(Prepared::unchecked) {
        println!("not checked: {n}");
    }
    if let Some(note) = no_end_note(identity, update_mode).filter(|_| job.a.end_command) {
        println!("{note}");
    }
    let way = way_back(job, identity);
    if identity == usb::Identity::Rescue {
        println!("{}", recovery::RESCUE_WAY);
    } else {
        println!(
            "If anything goes wrong, start the unit in update mode (footswitches 6 and 12) and use:"
        );
    }
    println!("       {}", recovery::command(&way));
    way
}

/// Why the end command is not sent although it was asked for.
// TRLC-LINKS: REQ-SDK-518, REQ-SDK-525
fn no_end_note(identity: usb::Identity, update_mode: bool) -> Option<&'static str> {
    update_mode.then_some(if identity.own_service() {
        recovery::OWN_SERVICE_NOTE
    } else {
        recovery::UPDATE_MODE_NOTE
    })
}

/// Shown at every stop signal during a device write.
const STOP_NOTICE: &str = "stop requested: the record in progress is finished first (a large one \
takes minutes), then the client stops. Do not unplug the unit or switch it off.";

/// The package prepared for a device, with the versions of what the unit runs.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-508, REQ-SDK-519
fn prepare_device<'a>(
    job: &'a Job,
    g: &Guesses,
    identity: usb::Identity,
) -> Result<Prepared<'a>, client::Error> {
    let ready = Prepared::new(&job.pkg, g)?;
    let own_word = |b: &Package| b.sha256_hex() == job.sha256;
    if identity == usb::Identity::Rescue && job.base.as_ref().is_none_or(own_word) {
        return ready.baseline_from_unit();
    }
    match &job.base {
        Some(b) => ready.with_baseline(b),
        // refused by the client on a device
        None => Ok(ready),
    }
}

/// The unit was started in update mode by footswitches: it then shows USB serial number `1`
/// (PROTOCOL.md §2b), or this project's own update mode. `false` says nothing: a unit in update mode
/// after a failed start shows its normal serial number.
// TRLC-LINKS: REQ-SDK-056, REQ-SDK-518, REQ-SDK-525
fn footswitch_update_mode(unit: &usb::Found) -> bool {
    unit.identity.own_service() || unit.shown.serial.as_deref().map(str::trim) == Some("1")
}

/// What a device update was, for the advice after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    /// Written by the vendor firmware.
    Update,
    /// The rescue image went into record 0.
    RescueInstall,
    /// Vendor records went to a unit that ran the rescue image.
    WayBack,
}

impl After {
    // TRLC-LINKS: REQ-SDK-056
    fn of(pkg: &Package, o: &Options) -> Self {
        let r0 = pkg
            .archive
            .record(0)
            .filter(|_| o.host != HostRecords::Keep);
        let ours = r0.is_some_and(|r| hxpkg::images::declares_update_service(&r.image));
        match (o.rescue_unit, ours) {
            (true, _) => After::WayBack,
            (false, true) => After::RescueInstall,
            (false, false) => After::Update,
        }
    }

    /// What to do after every record was written; `next`: about the end command.
    // TRLC-LINKS: REQ-SDK-056
    fn advice(self, next: &str) -> String {
        let more = match self {
            After::RescueInstall => recovery::AFTER_RESCUE_INSTALL,
            After::Update | After::WayBack => recovery::NO_INSPECT_AFTER,
        };
        format!("{next}\n{more}")
    }
}

/// What the owner is told after a device update (`way`: its recovery, `after`: what it was), and
/// whether every record is on the unit.
// TRLC-LINKS: REQ-SDK-055, REQ-SDK-056, REQ-SDK-510, REQ-SDK-520, REQ-SDK-522
fn device_result(
    r: &Result<client::Written, client::Error>,
    seen: &Seen,
    (way, after): (&recovery::Way, After),
) -> (String, bool) {
    let mut out = warnings(seen);
    let ok = match r {
        Ok(w) => {
            out.push(written(w, after));
            true
        }
        Err(e) => {
            let (text, ok) = device_error(e, (way, after));
            out.push(text);
            ok
        }
    };
    (out.join("\n"), ok)
}

/// What a session saw that does not change its result, but that the owner should know.
// TRLC-LINKS: REQ-SDK-055, REQ-SDK-520
fn warnings(seen: &Seen) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(e) = &seen.log_failure {
        out.push(format!("warning: the log is not complete: {e}"));
    }
    // On a unit, absorbed link anomalies are reported, never silent.
    if let Some((rep, tr)) = seen.absorbed.filter(|(a, b)| *a > 0 || *b > 0) {
        out.push(format!(
            "warning: the USB link needed handling: {rep} repeated messages dropped, {tr} \
             transfers with trailing bytes ignored (details in the log)"
        ));
    }
    out
}

/// The text after a complete update.
// TRLC-LINKS: REQ-SDK-056, REQ-SDK-518
fn written(w: &client::Written, after: After) -> String {
    let note = w.host_note.iter().map(|n| format!("{n}\n"));
    let next = if w.ended {
        recovery::AFTER_WRITE
    } else {
        recovery::AFTER_NO_RESET
    };
    let note: String = note.collect();
    let next = after.advice(next);
    format!("{note}written: records {:?}\n{next}", w.records)
}

/// The text after an update that ended with `e`, and whether every record is on the unit all the same.
// TRLC-LINKS: REQ-SDK-056, REQ-SDK-510
fn device_error(e: &client::Error, (way, after): (&recovery::Way, After)) -> (String, bool) {
    match e {
        client::Error::EndUnconfirmed(_) => {
            let next = after.advice(recovery::AFTER_WRITE);
            (
                format!("written and verified: every record. {e}\n{next}"),
                true,
            )
        }
        client::Error::EndNotSent(_) => (format!("{e}\n{}", recovery::AFTER_END_NOT_SENT), true),
        client::Error::Stopped(_) => (format!("{e}\n       {}", recovery::command(way)), false),
        // the rescue image still runs: first of all the unit stays on
        _ if after == After::WayBack => {
            let why = e.to_string();
            let said = why.contains(recovery::RESCUE_STAY_ON);
            let stay = if said { "" } else { recovery::RESCUE_STAY_ON };
            let more = recovery::text(way);
            let text = format!("update failed: {why}\n{stay}\nIf that does not help:\n\n{more}");
            (text, false)
        }
        _ => (
            format!("update failed: {e}\n\n{}", recovery::text(way)),
            false,
        ),
    }
}

/// The snapshot file's SHA-256 and length, and the parent run's log.
// TRLC-LINKS: REQ-SDK-052
fn snapshot_origin(snapshot: &Path, parent_log: &Path) -> Result<gate::SnapshotOrigin, String> {
    let b = fs::read(snapshot).map_err(|e| format!("{}: {e}", snapshot.display()))?;
    Ok(gate::SnapshotOrigin {
        snapshot_sha256: hxpkg::checksum::sha256_hex(&b),
        snapshot_len: b.len() as u64,
        parent_log: fs::read_to_string(parent_log)
            .map_err(|e| format!("{}: {e}", parent_log.display()))?,
    })
}

// ENGMODEL-LINKS: IF-SDK-UPDATE-CLI
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-051
fn main() -> ExitCode {
    let cli = Cli::parse();
    match status(&cli.cmd) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("hxupdate: {e}");
            ExitCode::from(2)
        }
    }
}

/// Run a command and return its exit status: 0 passed, 1 failed or refused, [`NOTHING_PROVEN`].
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-524
fn status(cmd: &Cmd) -> Result<u8, String> {
    match cmd {
        Cmd::Inspect(a) => inspect(a),
        _ => run(cmd).map(|passed| u8::from(!passed)),
    }
}

/// Run a command: `Ok(true)` passed, `Ok(false)` failed or refused.
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-056
fn run(cmd: &Cmd) -> Result<bool, String> {
    match cmd {
        Cmd::Recovery => {
            if !usb::WRITES_TO_A_UNIT {
                println!("{}\n", recovery::WITHOUT_WRITES);
            }
            println!("{}", recovery::text(&recovery::Way::in_words()));
            Ok(true)
        }
        Cmd::Update(a) => update(a),
        Cmd::ImageCheck { image, package } => image_check(image, package),
        Cmd::EmmcCompare {
            parent,
            result,
            written,
        } => emmc_compare(parent, result, written),
        _ => sweep_or_attest(cmd),
    }
}

/// `sweep-run`.
// TRLC-LINKS: REQ-SDK-052
fn sweep_run(config: &Path, jobs: Option<usize>) -> Result<bool, String> {
    let text = fs::read_to_string(config).map_err(|e| format!("{}: {e}", config.display()))?;
    let dir = config.parent().unwrap_or(Path::new("."));
    let mut c =
        sweeprun::Config::parse(&text, dir).map_err(|e| format!("{}: {e}", config.display()))?;
    if let Some(j) = jobs {
        c.jobs = j;
    }
    let s = sweeprun::run(&c)?;
    println!(
        "items {}: {} lines, {} recovered, {} not recovered, {} without a line; {} cut images, \
         {} recoveries, {} boots",
        s.items,
        s.lines,
        s.recovered,
        s.not_recovered.len(),
        s.failed.len(),
        s.images,
        s.recoveries,
        s.boots
    );
    for d in &s.not_recovered {
        println!("not recovered: {d}");
    }
    for (d, e) in &s.failed {
        println!("no line: {d}: {e}");
    }
    match &s.check {
        Ok(l) => {
            for l in l.lines() {
                println!("attest-sweep would record: {l}");
            }
        }
        Err(e) => println!("attest-sweep would refuse the results: {e}"),
    }
    Ok(s.passed())
}

/// The evidence commands.
// TRLC-LINKS: REQ-SDK-052
fn sweep_or_attest(cmd: &Cmd) -> Result<bool, String> {
    match cmd {
        Cmd::CutPlan(a) => any_cut_plan(a),
        Cmd::SweepRun { config, jobs } => sweep_run(config, *jobs),
        Cmd::AttestSweep(a) => attest_sweep(a),
        Cmd::AttestFieldUpdate {
            package,
            source,
            known_sites,
            runs,
        } => {
            let ev = gate::Evidence {
                path: &runs_file(runs),
                known: &Known::load(known_sites)?,
            };
            attest_field_update(package, source, &ev)
        }
        Cmd::AttestTiming(a) => attest_timing(a),
        _ => unreachable!("not an evidence command"),
    }
}

// ENGMODEL-LINKS: IF-SDK-UPD-EMMC-IMAGE
// TRLC-LINKS: REQ-SDK-516
fn image_check(image: &Path, package: &Path) -> Result<bool, String> {
    let pkg = load(package)?;
    let bad = hxupdate::untouched::missing_records(image, &pkg)?;
    if bad.is_empty() {
        println!("records=OK");
    } else {
        println!("records missing or different: {bad:?}");
    }
    Ok(bad.is_empty())
}

// ENGMODEL-LINKS: IF-SDK-UPD-EMMC-IMAGE
// TRLC-LINKS: REQ-SDK-515
fn emmc_compare(parent: &Path, result: &Path, written: &[u32]) -> Result<bool, String> {
    let d = hxupdate::untouched::changed(parent, result, written)?;
    if d.is_empty() {
        println!("untouched=OK");
    } else {
        println!("untouched={} partitions {d:?}", d.len());
    }
    Ok(d.is_empty())
}

/// `cut-plan`, from a write log or without one.
// TRLC-LINKS: REQ-SDK-052
fn any_cut_plan(a: &CutPlanArgs) -> Result<bool, String> {
    match (&a.from_write_log, &a.base_image) {
        (Some(log), Some(base)) => logcut_plan(a, log, base),
        _ => cut_plan(&a.package, a.with_host, &a.kind),
    }
}

// TRLC-LINKS: REQ-SDK-052
fn cut_plan(package: &Path, with_host: bool, kind: &str) -> Result<bool, String> {
    let pkg = load(package)?;
    let plan = match kind {
        gate::PLAN_FULL => gate::cut_plan(&pkg, with_host),
        gate::PLAN_VENDOR if !with_host => gate::vendor_plan(&pkg)?,
        k => {
            return Err(format!(
                "--kind {k}: full, or vendor-representative without --with-host"
            ))
        }
    };
    for d in plan {
        println!("{d}");
    }
    Ok(true)
}

/// `cut-plan --from-write-log`.
// TRLC-LINKS: REQ-SDK-052
fn logcut_plan(a: &CutPlanArgs, log: &Path, base: &Path) -> Result<bool, String> {
    if a.kind != gate::PLAN_FULL {
        return Err("--from-write-log makes the log-cut plan: leave out --kind".into());
    }
    let pkg = load(&a.package)?;
    let density = logcut::Density::parse(&a.density)?;
    let tears = logcut::TearSet::parse(&a.tears).map_err(|e| format!("--tears: {e}"))?;
    let wl = logcut::WriteLog::read(log)?;
    let sha = logcut::sha256_file(base)?;
    if sha != wl.base_sha256 {
        return Err(format!(
            "--base-image {} is {sha}; the write log started from {}",
            base.display(),
            wl.base_sha256
        ));
    }
    let bus_test = wl.check_areas()?;
    let src = logcut::Source {
        log: &wl,
        log_path: log,
        base,
    };
    let update = logcut::Update {
        pkg: &pkg,
        with_host: a.with_host,
    };
    let plan = logcut::plan(update, &src, (density, &tears))?;
    eprintln!(
        "write log: {} writes, {bus_test} bus-test, base {}; plan: {} items, {} tears dropped \
         as duplicate images",
        wl.lbas.len(),
        wl.base_sha256,
        plan.items.len(),
        plan.dropped.len()
    );
    for d in plan.items {
        println!("{d}");
    }
    for d in plan.dropped {
        println!("{}", d.comment());
    }
    Ok(true)
}

/// What one results line of `attest-sweep` says about its cut, as read so far.
struct ResultFields {
    recovered: Option<bool>,
    logs: Vec<String>,
    fast: bool,
    reduced: bool,
    snap: Option<PathBuf>,
    parent: Option<PathBuf>,
    anom: Option<u64>,
    untouched: Option<usize>,
    /// Update logs read so far (the first is the cut run's).
    updates: usize,
    /// The client each update log names.
    clients: Vec<Option<String>>,
    /// An update log after the first sent cmd 10.
    end_sent: bool,
}

impl ResultFields {
    // TRLC-LINKS: REQ-SDK-052
    fn new() -> Self {
        Self {
            recovered: None,
            logs: Vec::new(),
            fast: false,
            reduced: false,
            snap: None,
            parent: None,
            anom: Some(0),
            untouched: None,
            updates: 0,
            clients: Vec::new(),
            end_sent: false,
        }
    }

    /// One `key=value` word of results line `ln`.
    // TRLC-LINKS: REQ-SDK-052
    fn take(&mut self, ln: usize, kv: &str) -> Result<(), String> {
        let (k, v) = kv
            .split_once('=')
            .ok_or(format!("results line {}: {kv}", ln))?;
        match k {
            "recovered" => self.recovered = Some(v == "true"),
            "sim-log" => self
                .logs
                .push(fs::read_to_string(v).map_err(|e| format!("{v}: {e}"))?),
            "snapshot" => self.snap = Some(PathBuf::from(v)),
            "untouched" => self.untouched = Some(untouched_count(ln, v)?),
            "parent-log" => self.parent = Some(PathBuf::from(v)),
            "update-log" => self.take_update_log(v)?,
            _ => return Err(format!("results line {}: unknown key {k}", ln)),
        }
        Ok(())
    }

    // TRLC-LINKS: REQ-SDK-052
    fn take_update_log(&mut self, v: &str) -> Result<(), String> {
        let t = fs::read_to_string(v).map_err(|e| format!("{v}: {e}"))?;
        // a cut before cmd 2 has no sequence line yet
        self.fast |=
            t.contains("sequence: ") && !t.contains(&format!("sequence: {}", gate::SEQUENCE));
        // only the cut run (the first update log) must use the full inspection; the recoveries
        // after it may query only the partitions they write (`--reduced-inspect`)
        self.reduced |= self.updates == 0 && t.contains("inspect: reduced");
        self.clients.push(identity::from_log(&t));
        self.end_sent |= self.updates > 0 && logcut::update_facts(&t).end_sent;
        self.updates = self.updates.saturating_add(1);
        let found = logcut::pipe_anomalies(&t);
        self.anom = self.anom.zip(found).and_then(|(a, b)| a.checked_add(b));
        Ok(())
    }

    /// The snapshot the cut run started from (`snapshot=` and `parent-log=` go together).
    // TRLC-LINKS: REQ-SDK-052
    fn origin(&self, ln: usize) -> Result<Option<gate::SnapshotOrigin>, String> {
        match (&self.snap, &self.parent) {
            (Some(s), Some(p)) => Ok(Some(snapshot_origin(s, p)?)),
            (None, None) => Ok(None),
            _ => Err(format!(
                "results line {}: snapshot= and parent-log= go together",
                ln
            )),
        }
    }
}

/// `untouched=OK` (0) or the number of partitions changed.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
fn untouched_count(ln: usize, v: &str) -> Result<usize, String> {
    if v == "OK" {
        return Ok(0);
    }
    v.parse()
        .map_err(|_| format!("results line {ln}: untouched={v}"))
}

/// One results line (`ln`: its number): `DESC key=value ...`.
// TRLC-LINKS: REQ-SDK-052
fn sweep_cut(ln: usize, line: &str) -> Result<gate::SweepCut, String> {
    let mut it = line.split_whitespace();
    let desc = it.next().unwrap().to_string();
    let mut f = ResultFields::new();
    for kv in it {
        f.take(ln, kv)?;
    }
    let recovered = f
        .recovered
        .ok_or(format!("results line {}: no recovered=", ln))?;
    let origin = f.origin(ln)?;
    // the cut run (first log) need not end recovered; the restarts after it must
    let mut no_dsp = false;
    for (k, log) in f.logs.iter().enumerate() {
        no_dsp |= logcut::check_dsp(log, k > 0)
            .map_err(|e| format!("results line {ln}: sim-log {}: {e}", k.saturating_add(1)))?;
    }
    if f.end_sent && f.logs.iter().skip(1).any(|l| logcut::entered(l)) {
        return Err(format!("results line {ln}: {}", logcut::END_IN_UPDATE_MODE));
    }
    Ok(gate::SweepCut {
        desc,
        recovered,
        logs: f.logs,
        sim_fast: f.fast,
        reduced_inspect: f.reduced,
        anomalies: f.anom,
        untouched: f.untouched,
        origin,
        no_dsp,
        keys_ignored: false,
        client: gate::one_client(&f.clients).map_err(|e| format!("results line {ln}: {e}"))?,
    })
}

/// What names the host image (record 0) of package `p` (`flag`: the option naming it).
// TRLC-LINKS: REQ-SDK-052
fn host_key(p: &Path, flag: &str) -> Result<gate::HostImage, String> {
    let host = load(p)?;
    let img = host
        .archive
        .record(0)
        .ok_or(format!("{flag}: no record 0"))?;
    Ok(gate::HostImage::of(&img.image))
}

/// What an `attest-sweep` records: the evidence key and run target, and whether the sweep's
/// update writes records 0/1.
struct SweepTarget {
    key: String,
    target: &'static str,
    with_host: bool,
    /// Records 0/1 of the vendor package whose firmware did the writing (`--install-by`).
    writer: Option<Package>,
    /// The whole package that the recoveries wrote back (`--undone`).
    undone: Option<Package>,
    /// The host image that every run which was cut has to have run.
    ran: Option<gate::HostImage>,
}

/// `pkg` holds one image of ours, in record 0.
// TRLC-LINKS: REQ-SDK-052
fn one_of_ours(pkg: &Package, flag: &str) -> Result<(), String> {
    let ours = matches!(pkg.archive.records.as_slice(), [r]
        if r.index == 0 && hxpkg::images::declares_update_service(&r.image));
    if ours {
        return Ok(());
    }
    Err(format!(
        "{flag}: PACKAGE is not one host image of ours in record 0 alone"
    ))
}

/// `--started-by`, `--self-update-by`: the image of ours in record 0 of `p` started or did the writing of
/// `pkg`.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
fn target_by_ours(p: &Path, pkg: &Package, own: bool) -> Result<SweepTarget, String> {
    let flag = if own {
        "--self-update-by"
    } else {
        "--started-by"
    };
    let host = load(p)?;
    let image = host_key(p, flag)?;
    let r0 = host.archive.record(0).ok_or("no record 0")?;
    if !hxpkg::images::declares_update_service(&r0.image) {
        return Err(format!("{flag}: record 0 is not an image of ours"));
    }
    if own {
        one_of_ours(pkg, flag)?;
        if pkg.archive.record(0).map(|r| &r.image) == Some(&r0.image) {
            return Err(format!("{flag}: PACKAGE is the same image"));
        }
    }
    Ok(SweepTarget {
        key: pkg.sha256_hex(),
        target: if own {
            gate::RUN_SELF_UPDATE_SWEEP
        } else {
            gate::RUN_MAKER_WAY_BACK_SWEEP
        },
        with_host: true,
        writer: None,
        undone: None,
        ran: Some(image),
    })
}

/// The build of the image of ours that did the writing, if an option names a packaged one.
// TRLC-LINKS: REQ-SDK-556
fn by_ours_programs(a: &AttestSweepArgs) -> Result<Option<[u8; 32]>, String> {
    let by = [&a.service_under_test, &a.started_by, &a.self_update_by];
    let Some(p) = by.into_iter().flatten().next() else {
        return Ok(None);
    };
    let host = load(p)?;
    let image = host.archive.record(0).map(|r| r.image.as_slice());
    Ok(image.and_then(hxpkg::images::rescue_programs))
}

/// `--install-by`: `pkg` holds one image of ours in record 0, `p` is a complete vendor package.
// TRLC-LINKS: REQ-SDK-052
fn install_target(p: &Path, pkg: &Package, undone: bool) -> Result<SweepTarget, String> {
    one_of_ours(pkg, "--install-by")?;
    let v = load(p)?;
    let vendor = |i| {
        let r = v.archive.record(i);
        r.is_some_and(|r| !hxpkg::images::declares_update_service(&r.image))
    };
    if !client::is_complete(&v) || !vendor(0) || !vendor(1) {
        return Err("--install-by: not a complete, valid vendor package".into());
    }
    let hosts = v.archive.records.iter().filter(|r| r.index <= 1).cloned();
    let ran = v.archive.record(0).map(|r| gate::HostImage::of(&r.image));
    Ok(SweepTarget {
        key: pkg.sha256_hex(),
        target: if undone {
            gate::RUN_INSTALL_UNDO_SWEEP
        } else {
            gate::RUN_INSTALL_SWEEP
        },
        with_host: true,
        undone: undone.then(|| v.clone()),
        writer: Some(Package::new(hxpkg::Archive::new(hosts.collect()))),
        ran,
    })
}

/// The evidence key and run target of an `attest-sweep` (`--service-under-test`,
/// `--vendor-host` or neither).
// TRLC-LINKS: REQ-SDK-052
fn sweep_target(a: &AttestSweepArgs, pkg: &Package) -> Result<SweepTarget, String> {
    let logcut = a.plan == gate::PLAN_LOGCUT;
    let by = [
        ("--install-by", &a.install_by),
        ("--started-by", &a.started_by),
        ("--self-update-by", &a.self_update_by),
    ];
    if let Some((flag, _)) = by.iter().find(|(_, p)| p.is_some() && !logcut) {
        return Err(format!("{flag} needs --plan logcut"));
    }
    match (&a.install_by, &a.started_by, &a.self_update_by) {
        (Some(p), ..) => return install_target(p, pkg, a.undone),
        (_, Some(p), _) => return target_by_ours(p, pkg, false),
        (.., Some(p)) => return target_by_ours(p, pkg, true),
        _ => {}
    }
    match (a.plan.as_str(), &a.service_under_test, &a.vendor_host) {
        (gate::PLAN_FULL | gate::PLAN_LOGCUT, Some(p), None) => {
            let image = host_key(p, "--service-under-test")?;
            let host = load(p)?;
            let r0 = host.archive.record(0);
            if !r0.is_some_and(|r| hxpkg::images::declares_update_service(&r.image)) {
                return Err("--service-under-test: record 0 is not an image of ours".into());
            }
            Ok(SweepTarget {
                key: image.sha256.clone(),
                target: gate::RUN_SERVICE_SWEEP,
                with_host: true,
                writer: None,
                undone: None,
                ran: Some(image),
            })
        }
        (gate::PLAN_FULL | gate::PLAN_LOGCUT, None, None) => Ok(SweepTarget {
            key: pkg.sha256_hex(),
            target: gate::RUN_FIRMWARE_SWEEP,
            with_host: false,
            writer: None,
            undone: None,
            ran: None,
        }),
        (p, None, Some(v)) if p == gate::PLAN_VENDOR || logcut => {
            let image = host_key(v, "--vendor-host")?;
            let host = load(v)?;
            let img = &host.archive.record(0).expect("checked").image;
            if hxpkg::images::declares_update_service(img) {
                return Err("--vendor-host declares our update service: use the full plan".into());
            }
            Ok(SweepTarget {
                key: image.sha256.clone(),
                target: gate::RUN_VENDOR_SWEEP,
                with_host: false,
                writer: None,
                undone: None,
                ran: Some(image),
            })
        }
        _ => Err("--plan full|logcut [--service-under-test PKG], or --plan \
                  vendor-representative|logcut --vendor-host PKG"
            .into()),
    }
}

/// A sweep's cuts, the plan they must cover, and its kind.
type Sweep = (Vec<gate::SweepCut>, Vec<String>, &'static str);

/// A log-cut sweep, from its results `text`.
// TRLC-LINKS: REQ-SDK-052
fn logcut_sweep(v: &mut logcut::Verifier<'_>, text: &str) -> Result<Sweep, String> {
    let cuts = v.results(text)?;
    let p = v.full_plan()?;
    println!(
        "log-cut plan: {} items, {} tears left out as duplicate images",
        p.items.len(),
        p.dropped.len()
    );
    Ok((cuts, p.items, gate::PLAN_LOGCUT))
}

/// A classic (`full`, `vendor-representative`) sweep, from its results `text`.
// TRLC-LINKS: REQ-SDK-052
fn classic_sweep(pkg: &Package, t: &SweepTarget, text: &str) -> Result<Sweep, String> {
    let cuts = classic_cuts(text)?;
    if t.target == gate::RUN_VENDOR_SWEEP {
        Ok((cuts, gate::vendor_plan(pkg)?, gate::PLAN_VENDOR))
    } else {
        Ok((cuts, gate::cut_plan(pkg, t.with_host), gate::PLAN_FULL))
    }
}

/// The cuts of a classic sweep's results: one per line, none with a `kind=`.
// TRLC-LINKS: REQ-SDK-052
fn classic_cuts(text: &str) -> Result<Vec<gate::SweepCut>, String> {
    let kind = |line: &str| {
        let k = line
            .split_whitespace()
            .find_map(|w| w.strip_prefix("kind="));
        k.map(str::to_string)
    };
    (1usize..)
        .zip(text.lines())
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(ln, line)| match kind(line) {
            None => sweep_cut(ln, line),
            Some(k) => Err(format!(
                "results line {ln}: kind={k} needs --plan logcut (kinds: logcut, stage)"
            )),
        })
        .collect()
}

/// Tell the reader `v` of a sweep's results which images of ours take part in it, and what its recoveries
/// write.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-525, REQ-SDK-551
fn serve<'p>(
    v: &mut logcut::Verifier<'p>,
    t: &'p SweepTarget,
    pkg: &Package,
) -> Result<(), String> {
    let ran = || t.ran.clone().ok_or("no host image");
    // once record 0 is whole, the image just installed does the recovery
    let installed = || pkg.archive.record(0).map(|r| gate::HostImage::of(&r.image));
    match t.target {
        gate::RUN_SERVICE_SWEEP => v.served_by(ran()?),
        gate::RUN_INSTALL_SWEEP | gate::RUN_INSTALL_UNDO_SWEEP => {
            v.served_by(installed().ok_or("no record 0")?);
            if let Some(home) = &t.undone {
                v.undone_with(home);
            }
        }
        gate::RUN_MAKER_WAY_BACK_SWEEP => {
            v.served_by(ran()?);
            v.written_by_maker();
        }
        gate::RUN_SELF_UPDATE_SWEEP => {
            v.served_by(ran()?);
            v.served_by(installed().ok_or("no record 0")?);
            v.updates_itself();
        }
        _ => {}
    }
    Ok(())
}

// ENGMODEL-LINKS: FLOW-SDK-UPD-QUALIFY
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-527
fn attest_sweep(a: &AttestSweepArgs) -> Result<bool, String> {
    let pkg = load(&a.package)?;
    let text =
        fs::read_to_string(&a.results).map_err(|e| format!("{}: {e}", a.results.display()))?;
    let known = Known::load(&a.known_sites)?;
    let t = sweep_target(a, &pkg)?;
    let home = [
        (gate::RUN_SERVICE_SWEEP, "--service-under-test"),
        (gate::RUN_MAKER_WAY_BACK_SWEEP, "--started-by"),
    ];
    if let Some((_, flag)) = home.iter().find(|(target, _)| *target == t.target) {
        gate::leads_home(&pkg, &known).map_err(|e| format!("{flag}: {e}"))?;
    }
    let logcut = a.plan == gate::PLAN_LOGCUT;
    let mut v = logcut::Verifier::new(&pkg, t.with_host);
    serve(&mut v, &t, &pkg)?;
    match &a.allow_changed {
        Some(p) if logcut => v.allow(p)?,
        Some(_) => return Err("--allow-changed needs --plan logcut".into()),
        None => {}
    }
    let (cuts, plan, kind) = if logcut {
        logcut_sweep(&mut v, &text)?
    } else {
        classic_sweep(&pkg, &t, &text)?
    };
    // who wrote: the vendor's firmware, in both host copies of the card the runs started from
    if let Some(w) = &t.writer {
        let base = v.base_image().ok_or("no parent run")?;
        let bad = hxupdate::untouched::missing_records(base, w)?;
        if !bad.is_empty() {
            return Err(format!(
                "--install-by: records {bad:?} of {} are not that package's: the runs did not start \
                 from its firmware",
                base.display()
            ));
        }
    }
    let writer = t.writer.as_ref().and_then(|w| w.archive.record(0));
    let writer = writer.map(|r| gate::host_sha256(&r.image));
    // who wrote and in which order: from the package named, or from the parent's log
    let by_ours = [gate::RUN_MAKER_WAY_BACK_SWEEP, gate::RUN_SELF_UPDATE_SWEEP].contains(&t.target);
    let (host, records) = match writer.as_deref() {
        Some(w) => (Some(w), Some(&[0][..])),
        None => v.written_by().filter(|_| by_ours).unzip(),
    };
    let what = gate::SweepAttestation {
        key: &t.key,
        target: t.target,
        kind,
        plan: &plan,
        cuts: &cuts,
        no_dsp_evidence: a.no_dsp_evidence.as_deref(),
        allowed: v.allowed_sha(),
        records,
        host,
        crc32: t.ran.as_ref().and_then(|i| i.crc32),
        programs: by_ours_programs(a)?,
    };
    let runs = runs_file(&a.runs);
    let ev = gate::Evidence {
        path: &runs,
        known: &known,
    };
    let verify = gate::git_verifier(&a.sim_repo);
    let mut lines = vec![gate::record_firmware_sweep(&ev, &what, &verify)?];
    if t.target == gate::RUN_SERVICE_SWEEP {
        // the same cuts, as what they show about the package: the way back to it
        let sha = pkg.sha256_hex();
        if let Some(w) = what.way_back(&sha, v.written_by()) {
            lines.push(gate::record_firmware_sweep(&ev, &w, &verify)?);
        }
    }
    if logcut {
        print_cards(&v, &cuts);
    }
    for r in &lines {
        println!("{}", r.line());
    }
    Ok(lines.iter().all(qualifies))
}

/// The sweep passed, on the simulator's reference timing with no late call.
// TRLC-LINKS: REQ-SDK-052
fn qualifies(r: &SimRun) -> bool {
    let exact = r.timing == gate::TIMING_EXACT && r.late_calls == Some(0);
    r.ok && exact && !r.sim_fast
}

/// What the owner should see of a log-cut sweep besides its result.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-055
fn print_cards(v: &logcut::Verifier<'_>, cuts: &[gate::SweepCut]) {
    // which verdict rules decided each log cut
    for (d, rules) in &v.cut_rules {
        println!("{d} verdict-rules={rules}");
    }
    // what each final image changed outside the written partitions, and what its first boot
    // changed: the owner sees every such sector, excused or not
    for (sha, d) in &v.cards {
        println!("final {sha} outside the records: {}", d.describe());
    }
    for (sha, d) in &v.first_boot_cards {
        println!("final {sha} after its first boot: {}", d.describe());
    }
    // the keys did nothing at one power-on: neither a brick nor a silent pass
    for c in cuts.iter().filter(|c| c.keys_ignored) {
        println!(
            "{} keys ignored once: the unit started normally, the second power-on with the keys \
             reached update mode",
            c.desc
        );
    }
    for (sha, w) in &v.boot_writes {
        println!("final {sha} {w}");
    }
    println!(
        "log cuts: {} checked, {} distinct cut images recovered",
        v.cut_rules.len(),
        v.images.len()
    );
}

// TRLC-LINKS: REQ-SDK-052
fn attest_field_update(
    package: &Path,
    source: &str,
    ev: &gate::Evidence<'_>,
) -> Result<bool, String> {
    let pkg = load(package)?;
    let r0 = pkg.archive.record(0).ok_or("the package has no record 0")?;
    let r = ev.record_field_update(&r0.image, source)?;
    println!("{}", r.line());
    Ok(true)
}

// ENGMODEL-LINKS: IF-SDK-UPD-SIM-LOG
// TRLC-LINKS: REQ-SDK-052
fn attest_timing(a: &AttestTimingArgs) -> Result<bool, String> {
    let pkg = load(&a.package)?;
    let known = Known::load(&a.known_sites)?;
    let log =
        fs::read_to_string(&a.sim_log).map_err(|e| format!("{}: {e}", a.sim_log.display()))?;
    let origin = match (&a.snapshot, &a.parent_log) {
        (Some(s), Some(p)) => Some(snapshot_origin(s, p)?),
        _ => None,
    };
    let r = gate::attest_timing(
        &gate::Evidence {
            path: &runs_file(&a.runs),
            known: &known,
        },
        &gate::TimingAttestation {
            sha256: &pkg.sha256_hex(),
            sim_log: &log,
            origin: origin.as_ref(),
        },
        &gate::git_verifier(&a.sim_repo),
    )?;
    println!("{}", r.line());
    Ok(r.late_calls == Some(0) && r.timing == gate::TIMING_EXACT)
}

#[cfg(test)]
#[path = "hxupdate/device_tests.rs"]
mod device_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn result(e: client::Error) -> (String, bool) {
        device_result(
            &Err(e),
            &Seen::default(),
            (&recovery::Way::in_words(), After::Update),
        )
    }

    // TRLC-LINKS: REQ-SDK-510, REQ-SDK-055
    #[test]
    fn device_results_tell_a_missing_end_reply_from_a_failure() {
        let (t, ok) = result(client::Error::EndUnconfirmed("bus error".into()));
        assert!(ok && t.contains("end sent; the unit is resetting"));
        assert!(
            t.contains("Keep the power on") && !t.contains("update failed"),
            "{t}"
        );
        let (t, ok) = result(client::Error::EndNotSent("bus error".into()));
        assert!(ok && t.contains("every record is written") && t.contains("could not be sent"));
        assert!(
            t.contains("switch it off and on") && !t.contains("failed"),
            "{t}"
        );
        let (t, ok) = result(client::Error::Transport(
            hxupdate::transport::TransportError::Other("bus error".into()),
        ));
        assert!(!ok && t.starts_with("update failed: transport: bus error"));
        let (t, ok) = result(client::Error::Stopped("x".into()));
        assert!(!ok && t.starts_with("stopped: x\n") && t.contains("--known-sites SITES"));
    }

    // TRLC-LINKS: REQ-SDK-056
    #[test]
    fn serial_1_is_footswitch_update_mode() {
        let shown = |identity, s: Option<&str>| {
            footswitch_update_mode(&usb::Found {
                bus: "1".into(),
                address: 1,
                identity,
                shown: usb::Shown {
                    serial: s.map(str::to_string),
                    ..usb::Shown::default()
                },
            })
        };
        let mode = |s| shown(usb::Identity::Maker, s);
        assert!(shown(usb::Identity::OwnUpdate, Some("         0")));
        assert!(shown(usb::Identity::Rescue, Some("         0")));
        assert!(mode(Some("         1")) && mode(Some("1")));
        assert!(!mode(Some("   1234567")) && !mode(None));
    }

    // TRLC-LINKS: REQ-SDK-055
    #[test]
    fn a_done_device_update_says_to_keep_the_power_on() {
        let w = client::Written {
            records: vec![2],
            chunks: 1,
            host_note: None,
            ended: true,
        };
        let way = recovery::Way::in_words();
        let seen = Seen {
            absorbed: Some((1, 0)),
            log_failure: Some("no space".into()),
        };
        let (t, ok) = device_result(&Ok(w), &seen, (&way, After::Update));
        assert!(ok && t.starts_with("warning: the log is not complete: no space"));
        for part in [
            "warning: the USB link needed handling",
            "written: records [2]",
            "Keep the power on",
            "Do not unplug",
            "footswitches 6 and 12",
        ] {
            assert!(t.contains(part), "{part}: {t}");
        }
    }

    /// Without the end command it is a success too, and what is left to do is the power cycle.
    // TRLC-LINKS: REQ-SDK-055, REQ-SDK-518
    #[test]
    fn an_update_without_the_end_command_says_when_to_switch_off() {
        let w = client::Written {
            records: vec![2],
            chunks: 1,
            host_note: Some("a note".into()),
            ended: false,
        };
        let way = recovery::Way::in_words();
        let (t, ok) = device_result(&Ok(w), &Seen::default(), (&way, After::Update));
        assert!(ok && t.starts_with("a note\nwritten: records [2]\n"));
        assert!(t.contains("No end command\nwas sent") && t.contains("switch it off and on"));
        assert!(!t.contains("failed:"), "{t}");
    }

    /// After every one of them an inspect is no check; the rescue image needs a power cycle before
    /// any judgement.
    // TRLC-LINKS: REQ-SDK-056
    #[test]
    fn the_advice_after_a_write() {
        let way = recovery::Way::in_words();
        for ended in [true, false] {
            let w = client::Written {
                records: vec![2],
                chunks: 1,
                host_note: None,
                ended,
            };
            let told = |a| device_result(&Ok(w.clone()), &Seen::default(), (&way, a)).0;
            for a in [After::Update, After::WayBack] {
                assert!(told(a).contains("Do not run `hxupdate inspect`"));
            }
            let t = told(After::RescueInstall);
            assert!(t.contains("Do not judge it yet") && t.contains("power-cycle it"));
        }
    }

    /// A failed write through the rescue image: first of all the unit stays on.
    // TRLC-LINKS: REQ-SDK-056
    #[test]
    fn a_failure_on_a_rescue_unit_says_stay_on() {
        for e in [
            client::Error::Refused("x".into()),
            client::Error::Transport(hxupdate::transport::TransportError::Disconnected),
            client::Error::Safety(format!("x. {}", recovery::RESCUE_STAY_ON)),
        ] {
            let (t, ok) = device_result(
                &Err(e),
                &Seen::default(),
                (&recovery::Way::in_words(), After::WayBack),
            );
            let stay = t.find("Keep the unit switched on").unwrap();
            assert!(!ok && stay < t.find("Switch the unit off").unwrap(), "{t}");
            assert_eq!(t.matches(recovery::RESCUE_STAY_ON).count(), 1);
        }
    }

    // TRLC-LINKS: REQ-SDK-056
    #[test]
    fn the_advice_follows_what_was_written() {
        let b = hxupdate::testpkg::synth_package(0x0380_0000, 7);
        let ours = hxupdate::testpkg::with_rescue_stand_in(&b);
        let of = |p: &Package, host, rescue_unit| {
            let o = Options {
                host,
                rescue_unit,
                ..Options::default()
            };
            After::of(p, &o)
        };
        assert_eq!(of(&b, HostRecords::Write, false), After::Update);
        assert_eq!(of(&ours, HostRecords::Keep, false), After::Update);
        assert_eq!(of(&ours, HostRecords::Write, false), After::RescueInstall);
        assert_eq!(of(&b, HostRecords::Write, true), After::WayBack);
    }
}
