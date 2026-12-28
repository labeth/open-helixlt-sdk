// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The command line. Device-mode tests here only exercise refusals that happen before any USB
//! access (flag, log, terminal checks); nothing in this file opens or lists a USB device.

use std::path::PathBuf;
use std::process::Command;

use hxupdate::testpkg::synth_package;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_hxupdate"))
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("hxupdate-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_pkgs(d: &std::path::Path) -> (PathBuf, PathBuf) {
    let old = d.join("old.hxf");
    let new = d.join("new.hxf");
    std::fs::write(&old, synth_package(0x0380_0000, 7).to_bytes(None).unwrap()).unwrap();
    std::fs::write(&new, synth_package(0x0381_0000, 7).to_bytes(None).unwrap()).unwrap();
    (old, new)
}

// TRLC-LINKS: REQ-SDK-056
#[test]
fn recovery_text() {
    let o = bin().arg("recovery").output().unwrap();
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains("footswitches 6 and 12"));
}

// TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
#[test]
fn simulator_sweep_records_a_run() {
    let d = dir("sweep");
    let (old, new) = write_pkgs(&d);
    let runs = d.join("runs.txt");
    let o = bin()
        .args(["update", "--simulator", "--sweep", "--baseline"])
        .arg(&old)
        .arg("--runs")
        .arg(&runs)
        .arg(&new)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        o.status.success(),
        "{out}\n{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let r = std::fs::read_to_string(&runs).unwrap();
    assert!(
        r.contains("target=usbip-reference") && r.contains("bricks=0 ok=true"),
        "{r}"
    );
    // inspect on the built-in simulator works and is read-only
    let o = bin().args(["inspect", "--simulator"]).output().unwrap();
    assert!(o.status.success());
    let out = String::from_utf8_lossy(&o.stdout);
    // cmds 1 and 3 only: no partitions (hxupdate asks cmd 4 only once an update has begun)
    assert!(
        out.contains("protocol id") && out.contains("partitions: not queried"),
        "{out}"
    );
    assert!(!out.contains("partition 15"), "{out}");
}

// TRLC-LINKS: REQ-SDK-051, REQ-SDK-055
#[test]
fn device_mode_refusals_before_usb() {
    let d = dir("device");
    let (old, new) = write_pkgs(&d);
    let run = |args: &[&str]| {
        let o = bin()
            .args(args)
            .arg("--baseline")
            .arg(&old)
            .arg(&new)
            .output()
            .unwrap();
        assert!(!o.status.success());
        String::from_utf8_lossy(&o.stderr).to_string()
    };
    let refused = |args: &[&str]| {
        let e = run(args);
        assert!(e.contains(hxupdate::usb::NO_WRITES), "{args:?}: {e}");
    };
    refused(&["update", "--device"]);
    refused(&["update", "--device", "--i-understand-the-risks"]);
    // an order that only a sweep in the simulator needs
    let e = run(&["update", "--device", "--record0-first"]);
    assert!(e.contains("cannot be used with"), "{e}");
    let e = run(&["update", "--record0-first"]);
    assert!(
        e.contains("--usbip") && e.contains("--send-host-records"),
        "{e}"
    );
    let log = d.join("u.log");
    // every option that a device write knows, one by one and together
    let whole = [
        "update",
        "--device",
        "--i-understand-the-risks",
        "--log",
        log.to_str().unwrap(),
    ];
    refused(&whole);
    let options: [&[&str]; 6] = [
        &["--force-record3"],
        &["--owner-decides-host-install"],
        &["--no-reset"],
        &["--wait-for-rescue", "120"],
        &["--unit-panel-version", "0x03800000"],
        &["--sweep"],
    ];
    for o in options {
        refused(&[&whole[..], o].concat());
    }
    refused(&[&whole[..], &options[..5].concat()].concat());
    assert!(!log.exists(), "a refused write leaves no log");
    let o = bin().args(["inspect", "--device"]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("--i-understand-the-risks"));
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn attest_timing_needs_a_verified_simulator() {
    let d = dir("attest");
    let (_old, new) = write_pkgs(&d);
    let sha256 = hxpkg::Package::parse(&std::fs::read(&new).unwrap())
        .unwrap()
        .sha256_hex();
    let runs = d.join("runs.txt");
    let pending = format!(
        "{sha256} target=usbip-external cuts=0 bricks=0 ok=true timing=exact late_calls=-\n"
    );
    std::fs::write(&runs, &pending).unwrap();
    // an empty git repository: it cannot show that any commit descends from the minimum
    let repo = d.join("simrepo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(&repo)
        .status();
    assert!(git.is_ok_and(|s| s.success()), "git init");
    let finished =
        "timing mode: exact (DSP link lockstep 1 word)\ntiming: 50 synchronous calls, 0 late \
                    (max 0.0 ns); 7 signals, 0 late (max 0.0 ns)\n";
    let sites = d.join("known-sites.txt");
    std::fs::write(&sites, "known-sites 1\n").unwrap();
    let attest = |log_text: &str, with_repo: bool| {
        let log = d.join("sim.log");
        std::fs::write(&log, log_text).unwrap();
        let mut c = bin();
        c.arg("attest-timing")
            .arg(&new)
            .arg("--sim-log")
            .arg(&log)
            .arg("--runs")
            .arg(&runs)
            .arg("--known-sites")
            .arg(&sites);
        if with_repo {
            c.arg("--sim-repo").arg(&repo);
        }
        let o = c.output().unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stderr).to_string(),
        )
    };
    // --sim-repo is required
    let (ok, e) = attest(finished, false);
    assert!(!ok && e.contains("--sim-repo"), "{e}");
    // a known-sites file that names no site
    let (ok, e) = attest(finished, true);
    assert!(!ok && e.contains("at least one `rom`"), "{e}");
    let example = include_str!("data/known-sites.txt");
    std::fs::write(&sites, example).unwrap();
    // no `simulator commit:` line
    let (ok, e) = attest(finished, true);
    assert!(!ok && e.contains("simulator commit"), "{e}");
    // a commit that does not descend from the minimum (here: unknown to the repository)
    let named = format!("simulator commit: {}\n{finished}", "e".repeat(40));
    let (ok, e) = attest(&named, true);
    assert!(!ok && e.contains("does not descend"), "{e}");
    // nothing was attested
    assert_eq!(std::fs::read_to_string(&runs).unwrap(), pending);
}

/// The quick evidence for record 0 alone, both ways: the built-in simulator's sweep writes the
/// record and is recorded as passed.
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-512
#[test]
fn simulator_sweep_of_record_0_alone() {
    let d = dir("record0");
    let vendor = synth_package(0x0380_0000, 7);
    let mut ours = vendor.clone();
    let r = ours.archive.record_mut(0).unwrap();
    let tag = hxpkg::images::HOST_SERVICE_TAG;
    r.image[0x100..][..tag.len()].copy_from_slice(tag);
    hxpkg::images::fix_host(&mut r.image);
    r.refresh().unwrap();
    ours.commit();
    let file = |name: &str, p: &hxpkg::Package| {
        let path = d.join(name);
        std::fs::write(&path, p.to_bytes(None).unwrap()).unwrap();
        path
    };
    let alone = |p: &hxpkg::Package| {
        let r = p.archive.record(0).unwrap().clone();
        hxpkg::Package::new(hxpkg::Archive::new(vec![r]))
    };
    let runs = d.join("runs.txt");
    for (from, to) in [(&vendor, &ours), (&ours, &vendor)] {
        let o = bin()
            .args(["update", "--simulator", "--sweep", "--baseline"])
            .arg(file("base.hxf", from))
            .arg("--runs")
            .arg(&runs)
            .arg(file("record0.hxf", &alone(to)))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&o.stdout);
        assert!(o.status.success(), "{text}");
        let runs = std::fs::read_to_string(&runs).unwrap();
        let last = hxupdate::gate::SimRun::parse(runs.lines().last().unwrap()).unwrap();
        assert_eq!(last.key, alone(to).sha256_hex());
        assert!(
            last.ok && last.cuts > 0 && last.bricks == 0,
            "{}",
            last.line()
        );
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// `--rescue-unit`: the built-in simulator with the rescue image's rules takes the plain vendor
/// package, and the sweep is recorded as evidence for a rescue unit only.
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-512, REQ-SDK-057
#[test]
fn simulator_sweep_of_a_rescue_unit() {
    let d = dir("rescue");
    let (old, _) = write_pkgs(&d);
    let runs = d.join("runs.txt");
    let run = |args: &[&str]| {
        let o = bin()
            .args(["update", "--simulator", "--rescue-unit"])
            .args(args)
            .arg("--runs")
            .arg(&runs)
            .arg(&old)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&o.stdout).to_string();
        assert!(o.status.success(), "{text}");
        text
    };
    let order = "[2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0, 1]";
    let text = run(&[]);
    assert!(text.contains(&format!("records {order}")), "{text}");
    assert!(!runs.exists());
    run(&["--sweep"]);
    let runs = std::fs::read_to_string(&runs).unwrap();
    let r = hxupdate::gate::SimRun::parse(runs.trim_end()).unwrap();
    assert_eq!(r.target, hxupdate::gate::RUN_RESCUE_REFERENCE);
    assert!(r.ok && r.cuts > 0 && r.bricks == 0);
    assert_eq!(format!("{:?}", r.records.unwrap()), order);
    let _ = std::fs::remove_dir_all(&d);
}

/// Over USB/IP a package with host records only, not sent, is an error, and its line a failure.
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-507
#[test]
fn a_simulator_run_that_writes_nothing_fails() {
    use hxupdate::unit::{LoaderPolicy, Unit};
    let d = dir("nothing");
    let vendor = synth_package(0x0380_0000, 7);
    let r0 = vendor.archive.record(0).unwrap().clone();
    let r0 = hxpkg::Package::new(hxpkg::Archive::new(vec![r0]));
    let file = d.join("record0.hxf");
    std::fs::write(&file, r0.to_bytes(None).unwrap()).unwrap();
    let runs = d.join("runs.txt");
    let mut lines = Vec::new();
    for extra in [None, Some("--send-host-records")] {
        let mut u = Unit::new(LoaderPolicy::FallbackHeader);
        u.install(&vendor);
        let dev = hxupdate::simdev::SimDevice::new(u);
        let srv = hxupdate::simserve::RefServer::start(dev, 0x1209, 0x0001).unwrap();
        let o = bin()
            .args(["update", "--usbip", &srv.addr, "--runs"])
            .arg(&runs)
            .args(extra)
            .arg(&file)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&o.stderr);
        assert_eq!(
            text.contains("nothing would be written"),
            extra.is_none(),
            "{text}"
        );
        let all = std::fs::read_to_string(&runs).unwrap();
        lines.push(hxupdate::gate::SimRun::parse(all.lines().last().unwrap()).unwrap());
    }
    assert!(!lines[0].ok && lines[0].records.is_none());
    assert_eq!(lines[1].records, Some(vec![0]));
    let _ = std::fs::remove_dir_all(&d);
}

/// Real USB is opened in one file, and there the right to write hangs on the switch, which is off.
// TRLC-LINKS: REQ-SDK-051
#[test]
fn only_one_file_opens_real_usb_and_it_may_not_write() {
    fn sources(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        for p in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            if p.is_dir() {
                sources(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    files.retain(|p| std::fs::read_to_string(p).unwrap().contains("nusb::"));
    assert_eq!(files, [src.join("usb.rs")]);
    let usb = std::fs::read_to_string(&files[0]).unwrap();
    assert!(usb.contains("pub const WRITES_TO_A_UNIT: bool = false;"));
    let grants: Vec<&str> = usb.lines().filter(|l| l.contains("may_write:")).collect();
    let [field, grant] = grants[..] else {
        panic!("{grants:?}")
    };
    assert_eq!(field.trim(), "may_write: bool,");
    assert_eq!(
        grant.trim(),
        "may_write: WRITES_TO_A_UNIT && auth.can_write(),"
    );
}
