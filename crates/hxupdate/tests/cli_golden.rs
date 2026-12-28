// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Characterization of the command line: exit status, standard output and error, and the
//! files a command writes (run records, message logs) must equal the recorded file in
//! `tests/data/golden/cli/` (temporary paths and server addresses normalised). A deliberate change
//! re-records them with `HXUPDATE_BLESS=1 cargo test -p hxupdate --test cli_golden` and the
//! diff is reviewed. Device-mode cases here only reach refusals before any USB access; nothing
//! in this file opens or lists a USB device (standard input is not a terminal).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hxpkg::partition::{MAP, SECTOR};
use hxupdate::gate::MIN_SIM_COMMIT;
use hxupdate::simdev::SimDevice;
use hxupdate::simserve::RefServer;
use hxupdate::testpkg::synth_package;
use hxupdate::unit::{LoaderPolicy, Unit};

const OLD: u32 = 0x0380_0000;
const NEW: u32 = 0x0381_0000;

fn golden(name: &str, text: &str) {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/golden/cli")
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

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("hxupdate-golden-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `old.hxf` (version 3.80) and `new.hxf` (3.81) in `d`.
fn write_pkgs(d: &Path) {
    for (name, v) in [("old.hxf", OLD), ("new.hxf", NEW)] {
        let b = synth_package(v, 7).to_bytes(None).unwrap();
        std::fs::write(d.join(name), b).unwrap();
    }
}

/// A known-sites file in `d` that names `new.hxf` as a package of the maker.
fn sites_of_the_maker(d: &Path) -> String {
    let sites = std::fs::read_to_string(KNOWN_SITES).unwrap();
    let sha = synth_package(NEW, 7).sha256_hex();
    let p = d.join("sites.txt");
    std::fs::write(&p, format!("{sites}package sha256={sha} name=new\n")).unwrap();
    p.display().to_string()
}

/// Run the command line in `d` (`D/` in an argument is the directory) and describe its exit
/// status and output, with `d` and `addr` replaced by `<D>` and `<ADDR>`.
fn cli(d: &Path, args: &[&str], addr: &str) -> String {
    let ds = d.display().to_string();
    let o = Command::new(env!("CARGO_BIN_EXE_hxupdate"))
        .args(args.iter().map(|a| a.replace("D/", &format!("{ds}/"))))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "exit {:?}\n--- stdout\n{}--- stderr\n{}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    normalise(&text, &ds, addr)
}

/// The paths, the address, the simulator commit the gate asks for and the client's identity (it changes with every build; checked in
/// [`the_client_names_itself`]) taken out.
fn normalise(text: &str, ds: &str, addr: &str) -> String {
    let t: String = text
        .replace(ds, "<D>")
        .replace(MIN_SIM_COMMIT, "<SIM>")
        .replace(&format!(" client={}", token()), "")
        .split_inclusive('\n')
        .filter(|l| !l.starts_with("client: hxupdate "))
        .collect();
    if addr.is_empty() {
        return t;
    }
    t.replace(addr, "<ADDR>")
}

/// The identity of the program under test, as an evidence line names it.
fn token() -> String {
    let b = std::fs::read(env!("CARGO_BIN_EXE_hxupdate")).unwrap();
    let sha = hxpkg::checksum::sha256_hex(&b);
    format!(
        "{}/{sha}/{}",
        hxupdate::identity::COMMIT,
        hxupdate::identity::WIRE
    )
}

/// An update log and a run line name the client's commit, binary and wire digest.
// TRLC-LINKS: REQ-SDK-055, REQ-SDK-052
#[test]
fn the_client_names_itself() {
    let d = dir("identity");
    write_pkgs(&d);
    let _ = usbip_update(&d, &["--send-host-records"]);
    let (commit, sha) = (hxupdate::identity::COMMIT, token());
    let sha = sha.split('/').nth(1).unwrap();
    let log = std::fs::read_to_string(d.join("u.log")).unwrap();
    let wire = hxupdate::identity::WIRE;
    let want = format!("client: hxupdate 0.1.0 commit={commit} binary-sha256={sha} wire={wire}");
    assert_eq!(log.lines().next(), Some(want.as_str()));
    let runs = std::fs::read_to_string(d.join("runs.txt")).unwrap();
    assert!(
        runs.trim_end().ends_with(&format!(" client={}", token())),
        "{runs}"
    );
    let r = hxupdate::gate::SimRun::parse(runs.trim_end()).unwrap();
    assert_eq!(r.client, Some(token()));
}

/// `out` and the contents of the files `names` in `d` afterwards.
fn with_files(out: String, d: &Path, names: &[&str]) -> String {
    let ds = d.display().to_string();
    let mut s = out;
    for n in names {
        let c = std::fs::read_to_string(d.join(n)).unwrap_or_else(|_| "(none)\n".into());
        s.push_str(&format!("--- file {n}\n{}", normalise(&c, &ds, "")));
    }
    s
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn cut_plans() {
    let d = dir("plan");
    write_pkgs(&d);
    let plan = |args: &[&str]| cli(&d, &[&["cut-plan", "D/new.hxf"], args].concat(), "");
    golden("cut_plan_full", &plan(&[]));
    golden("cut_plan_host", &plan(&["--with-host"]));
    golden(
        "cut_plan_vendor",
        &plan(&["--kind", "vendor-representative"]),
    );
    golden(
        "cut_plan_bad",
        &plan(&["--kind", "vendor-representative", "--with-host"]),
    );
}

/// A sparse raw eMMC image covering the partition map, with `edits` (byte offset, value).
fn image(p: &Path, edits: &[(u64, u8)]) {
    use std::io::{Seek, SeekFrom, Write};
    let end = MAP
        .iter()
        .map(|m| m.data_lba.saturating_add(m.extent()).saturating_mul(SECTOR))
        .max();
    let mut f = std::fs::File::create(p).unwrap();
    f.set_len(end.unwrap()).unwrap();
    for (off, v) in edits {
        f.seek(SeekFrom::Start(*off)).unwrap();
        f.write_all(&[*v]).unwrap();
    }
}

// TRLC-LINKS: REQ-SDK-515, REQ-SDK-516, REQ-SDK-052
#[test]
fn emmc_compare_and_image_check() {
    let d = dir("emmc");
    write_pkgs(&d);
    let p5 = hxpkg::partition::for_record(5).unwrap();
    image(&d.join("a.img"), &[]);
    image(&d.join("b.img"), &[(p5.data_lba * SECTOR + 3, 1)]);
    let cmp = |b: &str| cli(&d, &["emmc-compare", "D/a.img", b, "--written", "2,6"], "");
    golden("emmc_same", &cmp("D/a.img"));
    golden("emmc_differs", &cmp("D/b.img"));
    golden("emmc_missing", &cmp("D/none.img"));
    golden(
        "image_check_empty",
        &cli(&d, &["image-check", "D/a.img", "D/new.hxf"], ""),
    );
    let pkg = synth_package(NEW, 7);
    let edits: Vec<(u64, u8)> = pkg
        .archive
        .records
        .iter()
        .flat_map(|r| {
            let at = hxpkg::partition::for_record(r.index).unwrap().header_lba * SECTOR;
            (at..).zip(r.partition_bytes())
        })
        .collect();
    image(&d.join("c.img"), &edits);
    golden(
        "image_check_ok",
        &cli(&d, &["image-check", "D/c.img", "D/new.hxf"], ""),
    );
}

/// The example known-sites file, whose invented sites the logs of these tests name.
const KNOWN_SITES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/known-sites.txt");

/// A finished simulator log on the minimum simulator commit, exact, without late calls.
fn sim_log() -> String {
    format!(
        "simulator commit: {MIN_SIM_COMMIT}\nrom: host boot ROM (not modelled) reads=1 writes=0 \
         first_read=0.020000:M4:0x10400000 first_write=- last_read=0.020000:M4:0x10400000\n\
         rom_read: master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 count=1 \
         first=0.020000 last=0.020000\nrom_sites=1 end\nident: reads=0 unsupported=0 \
         first_unsupported=-\nident_sites=0 end\ntiming mode: exact (x)\ntiming: 9 synchronous \
         calls, 0 late (max 0.0 ns); 1 signals, 0 late (max 0.0 ns)\n"
    )
}

fn sim_repo() -> String {
    let r = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../open-helixlt-sim");
    r.display().to_string()
}

/// A results line for each plan item of `new.hxf`, with some cuts not recovered, a stray
/// write, a reduced inspection and link anomalies.
fn results(d: &Path) -> String {
    std::fs::write(d.join("sim.log"), sim_log()).unwrap();
    let upd = "sequence: spec3\ninspect: reduced\npipe: repeats=1 trailing=2 foreign=0\n";
    std::fs::write(d.join("upd.log"), upd).unwrap();
    let plan = hxupdate::gate::cut_plan(&synth_package(NEW, 7), false);
    let logs = "sim-log=D/sim.log sim-log=D/sim.log";
    let line = |(i, p): (usize, &String)| match i {
        0 => format!("{p} recovered=false untouched=OK {logs}"),
        1 => format!("{p} recovered=true untouched=2 {logs} update-log=D/upd.log"),
        _ => format!("{p} recovered=true untouched=OK {logs}"),
    };
    let text: Vec<String> = plan.iter().enumerate().map(line).collect();
    text.join("\n").replace("D/", &format!("{}/", d.display()))
}

fn attest_sweep(d: &Path, results: &str, extra: &[&str]) -> String {
    attest_sweep_of(d, results, (extra, KNOWN_SITES))
}

/// [`attest_sweep`] with the known-sites file `known`.
fn attest_sweep_of(d: &Path, results: &str, (extra, known): (&[&str], &str)) -> String {
    std::fs::write(d.join("results.txt"), results).unwrap();
    let _ = std::fs::remove_file(d.join("runs.txt"));
    let repo = sim_repo();
    let base = [
        "attest-sweep",
        "D/new.hxf",
        "--results",
        "D/results.txt",
        "--runs",
        "D/runs.txt",
        "--sim-repo",
        repo.as_str(),
        "--known-sites",
        known,
    ];
    with_files(cli(d, &[&base[..], extra].concat(), ""), d, &["runs.txt"])
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn attest_sweep_results() {
    let d = dir("sweep");
    write_pkgs(&d);
    let all = results(&d);
    golden("sweep_recorded", &attest_sweep(&d, &all, &[]));
    let first = all.lines().next().unwrap().to_string();
    golden("sweep_partial", &attest_sweep(&d, &first, &[]));
    let bad = [
        ("sweep_unknown_key", " foo=1"),
        ("sweep_no_eq", " foo"),
        ("sweep_bad_untouched", " untouched=x"),
        ("sweep_snapshot_alone", " snapshot=D/x"),
    ];
    for (name, add) in bad {
        let r = format!("{first}{add}").replace("D/", &format!("{}/", d.display()));
        golden(name, &attest_sweep(&d, &r, &[]));
    }
    golden(
        "sweep_no_recovered",
        &attest_sweep(&d, "before-cmd:2 x=1", &[]),
    );
    golden(
        "sweep_bad_plan",
        &attest_sweep(&d, &first, &["--plan", "x"]),
    );
    let vendor = [
        "--plan",
        "vendor-representative",
        "--vendor-host",
        "D/old.hxf",
    ];
    golden("sweep_vendor", &attest_sweep(&d, &first, &vendor));
    let sut = ["--service-under-test", "D/old.hxf"];
    golden("sweep_service_not_ours", &attest_sweep(&d, &first, &sut));
    let ours = hxupdate::testpkg::with_rescue_stand_in(&synth_package(OLD, 7));
    std::fs::write(d.join("ours.hxf"), ours.to_bytes(None).unwrap()).unwrap();
    let sut = ["--service-under-test", "D/ours.hxf"];
    let as_makers = sites_of_the_maker(&d);
    let service = attest_sweep_of(&d, &first, (&sut, &as_makers));
    golden("sweep_service", &service);
    // the same sweep of a package that nobody names as the maker's
    golden("sweep_service_not_home", &attest_sweep(&d, &all, &sut));
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn attest_timing_and_field_update() {
    let d = dir("timing");
    write_pkgs(&d);
    let sha = synth_package(NEW, 7).sha256_hex();
    let pending = format!("{sha} target=usbip-external cuts=0 bricks=0 ok=true timing=exact\n");
    std::fs::write(d.join("runs.txt"), pending).unwrap();
    std::fs::write(d.join("sim.log"), sim_log()).unwrap();
    let repo = sim_repo();
    let args = [
        "attest-timing",
        "D/new.hxf",
        "--sim-log",
        "D/sim.log",
        "--runs",
        "D/runs.txt",
        "--sim-repo",
        repo.as_str(),
        "--known-sites",
        KNOWN_SITES,
    ];
    golden(
        "timing_ok",
        &with_files(cli(&d, &args, ""), &d, &["runs.txt"]),
    );
    golden("timing_none_waiting", &cli(&d, &args, ""));
    let field = [
        "attest-field-update",
        "D/new.hxf",
        "--source",
        "x",
        "--known-sites",
        KNOWN_SITES,
        "--runs",
        "D/f.txt",
    ];
    golden(
        "field_unknown",
        &with_files(cli(&d, &field, ""), &d, &["f.txt"]),
    );
}

// TRLC-LINKS: REQ-SDK-051, REQ-SDK-055
#[test]
fn device_refusals_before_usb() {
    let d = dir("device");
    write_pkgs(&d);
    let dev = ["update", "--device", "--baseline", "D/old.hxf", "D/new.hxf"];
    let flags: [&[&str]; 6] = [
        &["--sim-fast"],
        &["--send-host-records"],
        &["--reduced-inspect"],
        &["--sim-cut", "before-cmd:2"],
        &["--service-under-test", "D/old.hxf"],
        &["--i-understand-the-risks", "--log", "D/u.log"],
    ];
    let out: Vec<String> = flags
        .iter()
        .map(|f| cli(&d, &[&dev[..], f].concat(), ""))
        .collect();
    golden("device_refusals", &out.join("=====\n"));
    golden("inspect_device", &cli(&d, &["inspect", "--device"], ""));
}

/// A reference server with a unit holding the old package.
fn server() -> RefServer {
    let mut u = Unit::new(LoaderPolicy::FallbackHeader);
    u.install(&synth_package(OLD, 7));
    RefServer::start(SimDevice::new(u), 0x1209, 0x0001).unwrap()
}

/// `update --usbip` against a fresh reference server, with the runs file and the log after.
fn usbip_update(d: &Path, extra: &[&str]) -> String {
    let srv = server();
    for f in ["runs.txt", "u.log"] {
        let _ = std::fs::remove_file(d.join(f));
    }
    let base = [
        "update",
        "--usbip",
        srv.addr.as_str(),
        "--runs",
        "D/runs.txt",
    ];
    let tail = ["--log", "D/u.log", "--client-port", "0x1001", "D/new.hxf"];
    let out = cli(d, &[&base[..], extra, &tail[..]].concat(), &srv.addr);
    with_files(out, d, &["runs.txt", "u.log"])
}

// TRLC-LINKS: REQ-SDK-050, REQ-SDK-052, REQ-SDK-055
#[test]
fn update_over_usbip() {
    let d = dir("usbip");
    write_pkgs(&d);
    std::fs::write(d.join("sim.log"), sim_log()).unwrap();
    golden("usbip_host", &usbip_update(&d, &["--send-host-records"]));
    golden(
        "usbip_default",
        &usbip_update(&d, &["--baseline", "D/old.hxf"]),
    );
    let sites = sites_of_the_maker(&d);
    let sut = [
        "--send-host-records",
        "--service-under-test",
        "D/new.hxf",
        "--known-sites",
        &sites,
    ];
    golden(
        "usbip_service",
        &usbip_update(&d, &[&sut[..], &["--sim-log", "D/sim.log"]].concat()),
    );
    // the same with a simulator that says which host image it runs
    let host = synth_package(NEW, 7)
        .archive
        .record(0)
        .unwrap()
        .image
        .clone();
    let host = hxpkg::checksum::sha256_hex(&host);
    let recorded = |image: &str| {
        let log = format!("{}host-image: record 0 sha256={image}\n", sim_log());
        std::fs::write(d.join("sim.log"), log).unwrap();
        let out = usbip_update(&d, &[&sut[..], &["--sim-log", "D/sim.log"]].concat());
        let run = out.lines().find(|l| l.contains("target=service-full"));
        run.unwrap().contains(" ok=true ")
    };
    assert!(recorded(&host));
    assert!(!recorded(&"0".repeat(64)));
    std::fs::copy(KNOWN_SITES, &sites).unwrap();
    assert!(!recorded(&host), "a package that is not the maker's");
    let fast = [
        "--send-host-records",
        "--sim-fast",
        "--reduced-inspect",
        "--no-reset",
    ];
    golden("usbip_fast", &usbip_update(&d, &fast));
    let cut = ["--send-host-records", "--sim-cut", "before-cmd:7"];
    golden("usbip_cut", &usbip_update(&d, &cut));
    let inside = ["--send-host-records", "--sim-cut", "inside:2:0"];
    golden("usbip_cut_inside", &usbip_update(&d, &inside));
    golden("usbip_bad_cut", &usbip_update(&d, &["--sim-cut", "x"]));
    golden("usbip_sweep", &usbip_update(&d, &["--sweep"]));
}

// TRLC-LINKS: REQ-SDK-050, REQ-SDK-051, REQ-SDK-505
#[test]
fn built_in_simulator_update_and_inspect() {
    let d = dir("sim");
    write_pkgs(&d);
    let upd = |extra: &[&str]| {
        let _ = std::fs::remove_file(d.join("u.log"));
        let base = [
            "update",
            "--simulator",
            "--log",
            "D/u.log",
            "--client-port",
            "0x1001",
        ];
        let out = cli(&d, &[&base[..], extra, &["D/new.hxf"]].concat(), "");
        with_files(out, &d, &["u.log"])
    };
    golden(
        "sim_update",
        &upd(&["--baseline", "D/old.hxf", "--send-host-records"]),
    );
    golden(
        "sim_update_crc_loader",
        &upd(&["--loader", "fallback-crc", "--no-reset"]),
    );
    let srv = server();
    let insp = [
        "inspect",
        "--usbip",
        srv.addr.as_str(),
        "--client-port",
        "0x1002",
    ];
    golden("inspect_usbip", &cli(&d, &insp, &srv.addr));
    golden("inspect_sim", &cli(&d, &["inspect", "--simulator"], ""));
}

// TRLC-LINKS: REQ-SDK-056
#[test]
fn help_and_usage_errors() {
    let d = dir("help");
    let subs = [
        "",
        "recovery",
        "inspect",
        "update",
        "emmc-compare",
        "image-check",
        "cut-plan",
        "attest-sweep",
        "attest-field-update",
        "attest-timing",
    ];
    let help: Vec<String> = subs
        .iter()
        .map(|sub| {
            let args: Vec<&str> = [*sub, "--help"]
                .into_iter()
                .filter(|w| !w.is_empty())
                .collect();
            cli(&d, &args, "")
        })
        .collect();
    golden("help", &help.join("=====\n"));
    let usage = [
        cli(&d, &["update"], ""),
        cli(&d, &["frobnicate"], ""),
        cli(&d, &["recovery"], ""),
        cli(&d, &["update", "--simulator", "--device", "x"], ""),
    ];
    golden("usage", &usage.join("=====\n"));
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn stage_recoveries_may_use_the_reduced_inspection() {
    let d = dir("reduced-recovery");
    write_pkgs(&d);
    std::fs::write(d.join("sim.log"), sim_log()).unwrap();
    let pipe = "pipe: repeats=0 trailing=0 foreign=0\n";
    let full = format!("sequence: spec3\ninspect: full\n{pipe}");
    let reduced = format!("sequence: spec3\ninspect: reduced\n{pipe}");
    std::fs::write(d.join("full.log"), full).unwrap();
    std::fs::write(d.join("reduced.log"), reduced).unwrap();
    let plan = hxupdate::gate::cut_plan(&synth_package(NEW, 7), false);
    let lines = |first: &str, second: &str| {
        let l: Vec<String> = plan
            .iter()
            .map(|p| {
                format!(
                    "{p} recovered=true untouched=OK sim-log=D/sim.log sim-log=D/sim.log \
                     update-log=D/{first} update-log=D/{second}"
                )
            })
            .collect();
        l.join("\n").replace("D/", &format!("{}/", d.display()))
    };
    // the recovery after the cut run may be reduced; the cut run may not
    let ok = attest_sweep(&d, &lines("full.log", "reduced.log"), &[]);
    assert!(ok.contains(" inspect=full "), "{ok}");
    let bad = attest_sweep(&d, &lines("reduced.log", "full.log"), &[]);
    assert!(bad.contains(" inspect=reduced "), "{bad}");
}
