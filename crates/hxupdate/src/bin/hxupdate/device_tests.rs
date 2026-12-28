// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The whole path of a device write, from the command line to the unit's memory: the texts this
//! tool prints are run as they stand, by a shell and the real argument parser, against the
//! reference unit (spec 08 §7) in the place of a unit on USB. Synthetic packages stand in for the maker's.
//! Nothing here opens or lists a USB device.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::Cursor;
use std::rc::Rc;
use std::time::Duration;

use hxpkg::partition::{for_record, SECTOR};
use hxupdate::proto::{CMD_BEGIN, CMD_END, CMD_SELECT};
use hxupdate::sweep::holds;
use hxupdate::testpkg::synth_package;
use hxupdate::transport::{Loopback, TransportError};
use hxupdate::unit::Boot;

use super::*;

const V380: u32 = 0x0380_0000;
const V381: u32 = 0x0381_0000;

/// The reference unit as a device; its state goes back to the bench when the link ends.
struct Link {
    inner: Loopback,
    unit: Rc<RefCell<Unit>>,
}

impl Transport for Link {
    // TRLC-LINKS: REQ-SDK-522
    fn target(&self) -> hxupdate::transport::Target {
        hxupdate::transport::Target::Device
    }
    // TRLC-LINKS: REQ-SDK-522
    fn may_write(&self) -> bool {
        true
    }
    // TRLC-LINKS: REQ-SDK-522
    fn reply_timeout(&self) -> Duration {
        Duration::from_millis(500)
    }
    // TRLC-LINKS: REQ-SDK-522
    fn send(&mut self, t: &[u8]) -> Result<(), TransportError> {
        self.inner.send(t)
    }
    // TRLC-LINKS: REQ-SDK-522
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        self.inner.recv()
    }
}

impl Drop for Link {
    // TRLC-LINKS: REQ-SDK-522
    fn drop(&mut self) {
        self.unit.replace(self.inner.dev.unit.clone());
    }
}

/// A bench with the reference unit, a user who types `answers`, and a computer.
struct Desk {
    unit: Rc<RefCell<Unit>>,
    serial: &'static str,
    identity: usb::Identity,
    answers: VecDeque<String>,
    sleep_tool: Option<&'static [&'static str]>,
    power: awake::Power,
    opened: usize,
    /// What the last look for the unit was to wait.
    waited: Option<Duration>,
}

impl Bench for Desk {
    type Link = Link;
    // TRLC-LINKS: REQ-SDK-557
    fn unit(&mut self, wait: Option<Duration>) -> Result<usb::Found, String> {
        self.waited = wait;
        if wait.is_some() && self.identity != usb::Identity::Rescue {
            return Err("the rescue image did not appear".into());
        }
        Ok(usb::Found {
            bus: "1".into(),
            address: 1,
            identity: self.identity,
            shown: usb::Shown {
                serial: Some(self.serial.into()),
                ..usb::Shown::default()
            },
        })
    }
    // TRLC-LINKS: REQ-SDK-522
    fn input(&mut self) -> Box<dyn BufRead + '_> {
        Box::new(Cursor::new(self.answers.pop_front().unwrap_or_default()))
    }
    // TRLC-LINKS: REQ-SDK-522
    fn awake(&mut self) -> Result<Awake, String> {
        Awake::hold(self.sleep_tool)
    }
    // TRLC-LINKS: REQ-SDK-522
    fn power(&self) -> awake::Power {
        self.power
    }
    // TRLC-LINKS: REQ-SDK-522
    fn open(
        &mut self,
        _: &usb::Found,
        auth: &gate::Authorization,
        _: Option<Duration>,
    ) -> Result<Link, String> {
        assert!(auth.can_write());
        self.opened = self.opened.saturating_add(1);
        let mut unit = self.unit.borrow().clone();
        if self.identity == usb::Identity::Rescue {
            unit.run_rescue();
        }
        // a new connection sets the USB configuration again
        unit.usb_reset();
        Ok(Link {
            inner: Loopback::new(SimDevice::new(unit)),
            unit: Rc::clone(&self.unit),
        })
    }
}

/// A directory with packages, a known-sites file that names them, and the evidence for them.
struct World {
    dir: PathBuf,
}

/// The example known-sites file with the whole ones of `packages` as the maker's.
// TRLC-LINKS: REQ-SDK-522
fn sites_naming(packages: &[(&str, &Package)]) -> String {
    let example = include_str!("../../../tests/data/known-sites.txt");
    let kept = example
        .lines()
        .filter(|l| !l.starts_with("host ") && !l.starts_with("package "))
        .map(|l| format!("{l}\n"));
    let whole = packages.iter().filter(|(_, p)| client::is_complete(p));
    let named = whole.map(|(file, p)| {
        let host = gate::host_sha256(&p.archive.record(0).unwrap().image);
        let (name, sha) = (file.replace('.', "-"), p.sha256_hex());
        // an image of ours is never named as the maker's, only the package around it (which stays refused)
        let ours = hxpkg::images::declares_update_service(&p.archive.record(0).unwrap().image);
        let host = if ours {
            String::new()
        } else {
            format!("host sha256={host} name={name}\n")
        };
        format!("{host}package sha256={sha} name={name}\n")
    });
    kept.chain(named).collect()
}

impl World {
    /// `packages`: file name, contents. All count as the maker's; `unproven` has no recorded run.
    // TRLC-LINKS: REQ-SDK-522
    fn new(name: &str, packages: &[(&str, &Package)], unproven: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hxupdate-dev-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let w = Self { dir };
        for (file, p) in packages {
            fs::write(w.dir.join(file), p.to_bytes(None).unwrap()).unwrap();
        }
        let sites = sites_naming(packages);
        fs::write(w.dir.join("sites.txt"), &sites).unwrap();
        let known = Known::parse(&sites).unwrap();
        let proven = packages.iter().filter(|(f, _)| *f != unproven);
        for r in proven.flat_map(|(_, p)| evidence(p, &known)) {
            gate::record_run(&w.dir.join("runs.txt"), &r).unwrap();
        }
        w
    }

    // TRLC-LINKS: REQ-SDK-520
    fn path(&self, name: &str) -> String {
        self.dir.join(name).display().to_string()
    }

    /// Run `line` as a shell and this program read it, on `desk`.
    // TRLC-LINKS: REQ-SDK-522
    fn run(&self, line: &str, desk: &mut Desk) -> Result<bool, String> {
        let args = words(line);
        let cli = Cli::try_parse_from(&args).unwrap_or_else(|e| panic!("{line}\n{e}"));
        let Cmd::Update(a) = cli.cmd else {
            panic!("not an update: {line}")
        };
        assert!(a.target.device, "{line}");
        // what `update` does before it opens a unit; a test has no terminal
        assert!(a.target.i_understand_the_risks && !simulator_only_options(&a));
        with_job(&a, |job| write_device(job, desk))
    }

    /// The command of the general recovery text with the files of this world in it.
    // TRLC-LINKS: REQ-SDK-522
    fn general(&self, baseline: &str, package: &str) -> String {
        let text = recovery::text(&recovery::Way::in_words());
        let from = text.find("hxupdate update --device").unwrap();
        let (command, _) = text.split_at(from).1.split_once("PACKAGE\n").unwrap();
        let mut line = format!("{command}PACKAGE");
        for (gap, file) in [
            ("--log LOG", "back.log"),
            ("--known-sites SITES", "sites.txt"),
            ("--baseline BASELINE", baseline),
        ] {
            assert!(line.contains(gap), "{gap}");
            let option = gap.split_whitespace().next().unwrap();
            line = line.replace(gap, &format!("{option} {}", self.path(file)));
        }
        let last = format!("--runs {} {}", self.path("runs.txt"), self.path(package));
        line.replace("PACKAGE", &last)
    }

    /// The first command of an update, with `options` before the package.
    // TRLC-LINKS: REQ-SDK-522
    fn first(&self, baseline: &str, options: &str, package: &str) -> String {
        format!(
            "hxupdate update --device --i-understand-the-risks --log {} --known-sites {} \
             --runs {} --baseline {} {options} {}",
            self.path("u.log"),
            self.path("sites.txt"),
            self.path("runs.txt"),
            self.path(baseline),
            self.path(package)
        )
    }

    /// The recovery command that the update `line` shows before it writes.
    // TRLC-LINKS: REQ-SDK-522
    fn way_back_of(&self, line: &str) -> String {
        self.way_back_from(line, usb::Identity::Maker)
    }

    /// The same for a unit that shows itself as `identity`.
    // TRLC-LINKS: REQ-SDK-525
    fn way_back_from(&self, line: &str, identity: usb::Identity) -> String {
        let Cmd::Update(a) = Cli::try_parse_from(words(line)).unwrap().cmd else {
            panic!()
        };
        with_job(&a, |job| Ok(recovery::command(&way_back(job, identity)))).unwrap()
    }

    // TRLC-LINKS: REQ-SDK-522
    fn log(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }
}

impl Drop for World {
    // TRLC-LINKS: REQ-SDK-522
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// The words of a command line, as a shell gives them to the program.
// TRLC-LINKS: REQ-SDK-056
fn words(line: &str) -> Vec<String> {
    let script = format!("hxupdate() {{ printf '%s\\n' \"$@\"; }}\n{line}");
    let o = std::process::Command::new("sh")
        .args(["-c", &script])
        .output()
        .unwrap();
    assert!(o.status.success(), "{line}");
    let given = String::from_utf8(o.stdout).unwrap();
    std::iter::once("hxupdate".to_string())
        .chain(given.lines().map(str::to_string))
        .collect()
}

/// The sweep of the way back to `maker` from a unit that runs record 0 of `ours`.
// TRLC-LINKS: REQ-SDK-525
fn way_back_run(maker: &Package, ours: &Package, known: &Known) -> SimRun {
    let full = evidence(maker, known);
    let sweep = |r: &SimRun| r.target == gate::RUN_WAY_BACK_SWEEP;
    let host = &ours.archive.record(0).unwrap().image;
    SimRun {
        host: Some(gate::host_sha256(host)),
        ..full.into_iter().find(sweep).unwrap()
    }
}

/// The runs that qualify package `p` for a unit, as `attest-*` would record them.
// TRLC-LINKS: REQ-SDK-522
fn evidence(p: &Package, known: &Known) -> Vec<SimRun> {
    let run = |key: String, target: &str| SimRun {
        key,
        target: target.into(),
        cuts: 10,
        bricks: 0,
        ok: true,
        timing: gate::TIMING_EXACT.into(),
        late_calls: Some(0),
        sim_fast: false,
        plan: None,
        sim: Some(format!(
            "{}@{}/{}",
            "c".repeat(40),
            gate::MIN_SIM_COMMIT,
            known.sha256().unwrap()
        )),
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
        client: Some(identity::token()),
    };
    let sha = p.sha256_hex();
    let mut runs = vec![
        run(sha.clone(), RUN_USBIP_REFERENCE),
        run(sha.clone(), RUN_USBIP_EXTERNAL),
        SimRun {
            plan: Some(format!("{}:d", gate::PLAN_LOGCUT)),
            ..run(sha, gate::RUN_FIRMWARE_SWEEP)
        },
    ];
    if client::is_complete(p) {
        // the same package written in the order for a unit that runs firmware of this project
        for target in [gate::RUN_RESCUE_REFERENCE, RUN_USBIP_EXTERNAL] {
            runs.push(SimRun {
                records: Some((2..16).chain([0, 1]).collect()),
                ..run(p.sha256_hex(), target)
            });
        }
        let ours = hxupdate::testpkg::with_rescue_stand_in(p);
        let host = &ours.archive.record(0).unwrap().image;
        runs.push(SimRun {
            plan: Some(format!("{}:d", gate::PLAN_LOGCUT)),
            records: Some(gate::WAY_BACK_ORDER.to_vec()),
            host: Some(gate::host_sha256(host)),
            ..run(p.sha256_hex(), gate::RUN_WAY_BACK_SWEEP)
        });
    }
    if let Some(r) = p.archive.record(0) {
        let host = gate::host_sha256(&r.image);
        runs.push(run(host.clone(), gate::RUN_VENDOR_FIELD));
        runs.push(SimRun {
            plan: Some(format!("{}:d", gate::PLAN_VENDOR)),
            ..run(host, gate::RUN_VENDOR_SWEEP)
        });
    }
    runs
}

/// A desk with a unit that runs `p`, in footswitch update mode, and a user who confirms `writes`.
// TRLC-LINKS: REQ-SDK-522
fn desk(p: &Package, writes: &Package) -> Desk {
    let mut u = Unit::new(LoaderPolicy::FallbackHeader);
    u.install(p);
    Desk {
        unit: Rc::new(RefCell::new(u)),
        serial: "         1",
        identity: usb::Identity::Maker,
        answers: [format!("{}\n", gate::phrase(writes))].into(),
        // it only starts what follows, as the real tools do
        sleep_tool: Some(&["env"]),
        power: awake::Power::Mains,
        opened: 0,
        waited: None,
    }
}

impl Desk {
    /// Zero the header of partition `i`, as a power cut while it is written leaves it.
    // TRLC-LINKS: REQ-SDK-522
    fn damage(&self, i: u32) {
        let lba = for_record(i).unwrap().header_lba;
        let at = lba.checked_mul(SECTOR).unwrap();
        self.unit.borrow_mut().emmc.write(at, &[0; 16]);
    }

    // TRLC-LINKS: REQ-SDK-522
    fn sent(&self, cmd: u8) -> usize {
        let u = self.unit.borrow();
        u.handled.iter().filter(|c| **c == cmd).count()
    }

    /// The unit starts normally and holds `p`.
    // TRLC-LINKS: REQ-SDK-522
    fn runs(&self, p: &Package) -> bool {
        let mut u = self.unit.borrow_mut();
        matches!(u.boot(), Boot::Normal { .. }) && holds(&u, p)
    }
}

// TRLC-LINKS: REQ-SDK-522
fn subset(p: &Package, keep: std::ops::Range<u32>) -> Package {
    let recs = keep.map(|i| p.archive.record(i).unwrap().clone());
    Package::new(hxpkg::Archive::new(recs.collect()))
}

/// The command of `hxupdate recovery`, exactly as printed but for the names of the files.
// TRLC-LINKS: REQ-SDK-522, REQ-SDK-518, REQ-SDK-056
#[test]
fn the_printed_recovery_command_repairs_the_unit() {
    let p = synth_package(V380, 7);
    let w = World::new("general", &[("p.hxf", &p)], "");
    for i in [2, 3, 9, 15] {
        let mut d = desk(&p, &p);
        d.damage(i);
        assert!(!d.runs(&p));
        assert_eq!(w.run(&w.general("p.hxf", "p.hxf"), &mut d), Ok(true));
        assert!(d.runs(&p), "partition {i}");
        assert_eq!(d.sent(CMD_END), 0);
    }
    assert!(w.log("back.log").contains("does not restart by itself"));
}

/// An update to another version, cut off in the middle: the command that it showed at its start
/// completes it, with the older package still as the baseline.
// TRLC-LINKS: REQ-SDK-522, REQ-SDK-519
#[test]
fn an_update_shows_the_command_that_completes_it_after_a_cut() {
    let (old, new) = (synth_package(V380, 7), synth_package(V381, 7));
    let w = World::new("cut", &[("old.hxf", &old), ("new.hxf", &new)], "");
    let first = w.first(
        "old.hxf",
        "--owner-decides-host-install --force-record3",
        "new.hxf",
    );
    let mut d = desk(&old, &new);
    // records 2 and 3 are new, 4 is damaged, the others are old
    d.unit.borrow_mut().install(&subset(&new, 2..4));
    d.damage(4);
    assert!(!d.runs(&new));
    assert_eq!(w.run(&w.way_back_of(&first), &mut d), Ok(true));
    assert!(d.runs(&new) && d.sent(CMD_END) == 0);
}

/// A package without all records: its way back is the whole baseline, and without the evidence
/// for that the update does not start.
// TRLC-LINKS: REQ-SDK-522
#[test]
fn a_subset_starts_only_with_a_way_back() {
    let p = synth_package(V380, 7);
    let part = subset(&p, 4..8);
    let packages = [("p.hxf", &p), ("part.hxf", &part)];
    let w = World::new("subset", &packages, "");
    let first = w.first("p.hxf", "", "part.hxf");
    let mut d = desk(&p, &part);
    assert_eq!(w.run(&first, &mut d), Ok(true));
    let mut d = desk(&p, &p);
    d.damage(9);
    assert_eq!(w.run(&w.way_back_of(&first), &mut d), Ok(true));
    assert!(d.runs(&p));
    // the same without the runs of the whole package
    let w = World::new("subset-none", &packages, "p.hxf");
    let host = evidence(&p, &Known::load(&w.dir.join("sites.txt")).unwrap());
    for r in &host[3..] {
        gate::record_run(&w.dir.join("runs.txt"), r).unwrap();
    }
    let mut d = desk(&p, &part);
    assert_eq!(w.run(&w.first("p.hxf", "", "part.hxf"), &mut d), Ok(false));
    assert_eq!(d.opened, 0);
}

/// Cmd 10 goes out only when it is asked for and nothing speaks for update mode.
// TRLC-LINKS: REQ-SDK-518
#[test]
fn no_end_command_when_the_unit_may_be_in_update_mode() {
    let p = synth_package(V380, 7);
    let w = World::new("end", &[("p.hxf", &p)], "");
    let normal = "   1234567";
    for (option, serial, damaged, sent) in [
        ("--end-command", normal, None, 1),
        ("--end-command", "         1", None, 0),
        ("--end-command", normal, Some(5), 0),
        ("", normal, None, 0),
        ("--no-reset", normal, None, 0),
    ] {
        let mut d = Desk {
            serial,
            ..desk(&p, &p)
        };
        if let Some(i) = damaged {
            d.damage(i);
        }
        assert_eq!(
            w.run(&w.first("p.hxf", option, "p.hxf"), &mut d),
            Ok(true),
            "{option} {serial}"
        );
        assert_eq!(d.sent(CMD_END), sent, "{option} {serial} {damaged:?}");
        assert!(d.runs(&p));
    }
}

/// The note about the end command that was asked for and is not sent says what is so: a unit with an
/// image of ours was not started by footswitches, and its serial number need not be 1.
// TRLC-LINKS: REQ-SDK-518, REQ-SDK-525
#[test]
fn the_end_command_note_fits_the_unit() {
    use usb::Identity::{Maker, OwnUpdate, Rescue};
    assert_eq!(no_end_note(Maker, true), Some(recovery::UPDATE_MODE_NOTE));
    assert_eq!(no_end_note(Maker, false), None);
    for ours in [OwnUpdate, Rescue] {
        let note = no_end_note(ours, true).unwrap();
        assert!(note.contains("end command is not sent"), "{note}");
        assert!(
            !note.contains("footswitch") && !note.contains("serial"),
            "{note}"
        );
    }
}

/// A damaged host copy: the refusal names the option that repairs it, and with that option only
/// this copy is written.
// TRLC-LINKS: REQ-SDK-521
#[test]
fn a_damaged_host_copy_is_repaired_as_the_refusal_says() {
    let p = synth_package(V380, 7);
    let w = World::new("host", &[("p.hxf", &p)], "");
    let plain = w.general("p.hxf", "p.hxf");
    let option = "--owner-decides-host-install";
    let owner = plain.replace("--no-reset", &format!("--no-reset {option}"));
    for i in [0, 1] {
        let mut d = desk(&p, &p);
        d.damage(i);
        assert_eq!(w.run(&plain, &mut d), Ok(false));
        assert_eq!(d.sent(CMD_SELECT), 0);
        assert!(w.log("back.log").contains(&format!("add {option}")));
        let mut d = desk(&p, &p);
        d.damage(i);
        let twin = for_record(i ^ 1).unwrap().header_lba;
        d.unit.borrow_mut().emmc.written.clear();
        assert_eq!(w.run(&owner, &mut d), Ok(true));
        assert!(d.runs(&p));
        assert!(!d.unit.borrow().emmc.written.contains(&twin), "copy {i}");
    }
    // both damaged, or the good one of another version: nothing is written
    let both = desk(&p, &p);
    both.damage(0);
    both.damage(1);
    let other = desk(&synth_package(V381, 7), &p);
    other.damage(0);
    for mut d in [both, other] {
        assert_eq!(w.run(&owner, &mut d), Ok(false));
        assert_eq!(d.sent(CMD_SELECT), 0);
    }
}

/// A whole package as its own baseline says nothing about the unit: the unit's versions do.
// TRLC-LINKS: REQ-SDK-519
#[test]
fn a_unit_that_does_not_run_the_baseline_is_not_written() {
    let p = synth_package(V380, 7);
    let w = World::new("version", &[("p.hxf", &p)], "");
    let mut d = desk(&p, &p);
    let other = synth_package(V381, 8);
    d.unit.borrow_mut().install(&subset(&other, 3..4));
    assert_eq!(w.run(&w.first("p.hxf", "", "p.hxf"), &mut d), Ok(false));
    assert_eq!([d.sent(CMD_BEGIN), d.sent(CMD_SELECT)], [1, 0]);
    let log = w.log("u.log");
    assert!(
        log.contains("does not run the package given as --baseline: partition 3 has version"),
        "{log}"
    );
}

// TRLC-LINKS: REQ-SDK-520
#[test]
fn a_log_that_cannot_be_written_stops_the_update() {
    let p = synth_package(V380, 7);
    let w = World::new("log", &[("p.hxf", &p)], "");
    let line = w.first("p.hxf", "", "p.hxf");
    let line = line.replace(&w.path("u.log"), "/dev/full");
    let mut d = desk(&p, &p);
    let e = w.run(&line, &mut d).unwrap_err();
    assert!(e.contains("the log cannot be written"), "{e}");
    assert_eq!(d.opened, 0);
}

// TRLC-LINKS: REQ-SDK-523
#[test]
fn a_computer_that_may_fall_asleep_writes_only_after_a_yes() {
    let p = synth_package(V380, 7);
    let w = World::new("sleep", &[("p.hxf", &p)], "");
    let line = w.first("p.hxf", "", "p.hxf");
    for (power, answer, opened) in [
        (awake::Power::Battery, awake::PHRASE, 0),
        (awake::Power::Mains, "", 0),
        (awake::Power::Mains, awake::PHRASE, 1),
        (awake::Power::Unknown, awake::PHRASE, 1),
    ] {
        let mut d = Desk {
            sleep_tool: Some(&["false"]),
            power,
            ..desk(&p, &p)
        };
        d.answers.push_back(format!("{answer}\n"));
        let r = w.run(&line, &mut d);
        assert_eq!((r.is_ok(), d.opened), (opened == 1, opened), "{power:?}");
    }
}

// TRLC-LINKS: REQ-SDK-524
#[test]
fn an_inspection_of_a_unit_never_ends_as_if_all_were_well() {
    assert_eq!(inspect_status(true, true), NOTHING_PROVEN);
    assert_eq!(inspect_status(false, true), 1);
    // a simulator's session is judged together with its log
    assert_eq!(inspect_status(true, false), 0);
}

/// `p` with a host image that declares this project's update service, as our firmware has it.
// TRLC-LINKS: REQ-SDK-525
fn with_our_host(p: &Package) -> Package {
    let mut q = p.clone();
    for i in 0..2 {
        let old = q.archive.record(i).unwrap().clone();
        let mut img = old.image.clone();
        let tag = hxpkg::images::HOST_SERVICE_TAG;
        img[0x100..][..tag.len()].copy_from_slice(tag);
        hxpkg::images::fix_host(&mut img);
        let head = hxpkg::RecordHead {
            index: i,
            version: old.version,
            kind: old.kind,
        };
        q.archive.records[i as usize] = hxpkg::Record::new(head, img).unwrap();
    }
    q.commit();
    q
}

/// The full return to the maker's firmware from a unit that runs this project's: found by its own
/// USB identity, every record written, no end command. Only the package of ours that it runs counts
/// as the baseline, and a package of ours is refused as before.
// TRLC-LINKS: REQ-SDK-525, REQ-SDK-517, REQ-SDK-518
#[test]
fn a_unit_with_our_firmware_gets_the_makers_back() {
    let maker = synth_package(V380, 7);
    let ours = with_our_host(&synth_package(V381, 7));
    let w = World::new("own", &[("maker.hxf", &maker), ("ours.hxf", &ours)], "");
    let known = Known::load(&w.dir.join("sites.txt")).unwrap();
    let swept = way_back_run(&maker, &ours, &known);
    let back = |baseline: &str, package: &str| {
        let options = "--owner-decides-host-install --force-record3 --end-command";
        w.first(baseline, options, package)
    };
    let own = |p: &Package| Desk {
        identity: usb::Identity::OwnUpdate,
        serial: "         0",
        ..desk(&ours, p)
    };
    // the sweep of another image of ours says nothing about what this one writes
    let mut d = own(&maker);
    assert_eq!(w.run(&back("ours.hxf", "maker.hxf"), &mut d), Ok(false));
    assert_eq!(d.opened, 0);
    gate::record_run(&w.dir.join("runs.txt"), &swept).unwrap();
    let mut d = own(&maker);
    assert_eq!(w.run(&back("ours.hxf", "maker.hxf"), &mut d), Ok(true));
    assert!(d.runs(&maker) && d.sent(CMD_END) == 0);
    // cut off in the middle, and again with the same command
    let mut d = own(&maker);
    d.unit.borrow_mut().install(&subset(&maker, 2..5));
    d.damage(5);
    let first = back("ours.hxf", "maker.hxf");
    assert_eq!(w.run(&w.way_back_of(&first), &mut d), Ok(true));
    assert!(d.runs(&maker));
    for (baseline, package, p) in [
        ("maker.hxf", "maker.hxf", &maker),
        ("ours.hxf", "ours.hxf", &ours),
    ] {
        let mut d = own(p);
        assert_eq!(w.run(&back(baseline, package), &mut d), Ok(false));
        assert_eq!((d.opened, d.sent(CMD_BEGIN)), (0, 0), "{package}");
    }
    // outside update mode there is no pipe to talk to
    let mut d = own(&maker);
    d.identity = usb::Identity::Own;
    assert_eq!(w.run(&first, &mut d), Ok(false));
    assert_eq!(d.opened, 0);
}

/// The install of the rescue image in record 0 alone, through the whole path: refused with every
/// option, with all evidence, and even with the package named as the maker's.
// TRLC-LINKS: REQ-SDK-517
#[test]
fn the_rescue_image_does_not_reach_a_unit() {
    let maker = synth_package(V380, 7);
    let holds = hxupdate::testpkg::with_rescue_stand_in(&maker);
    let install = subset(&holds, 0..1);
    let w = World::new(
        "rescue-install",
        &[
            ("maker.hxf", &maker),
            ("holds.hxf", &holds),
            ("i.hxf", &install),
        ],
        "",
    );
    let options = "--owner-decides-host-install --force-record3 --end-command";
    for (baseline, package, p) in [
        ("maker.hxf", "i.hxf", &install),
        ("holds.hxf", "i.hxf", &install),
        ("maker.hxf", "holds.hxf", &holds),
        ("holds.hxf", "holds.hxf", &holds),
    ] {
        for identity in [
            usb::Identity::Maker,
            usb::Identity::OwnUpdate,
            usb::Identity::Rescue,
        ] {
            let mut d = Desk {
                identity,
                ..desk(&maker, p)
            };
            let line = w.first(baseline, options, package);
            assert_eq!(w.run(&line, &mut d), Ok(false), "{line}");
            assert_eq!(d.opened, 0);
        }
    }
}

/// `--wait-for-rescue`: the checks and the confirmation come first, then the wait. The recovery
/// command waits as well.
// TRLC-LINKS: REQ-SDK-514, REQ-SDK-522, REQ-SDK-525
#[test]
fn the_way_back_waits_for_the_rescue_image() {
    let maker = synth_package(V380, 7);
    let holds = hxupdate::testpkg::with_rescue_stand_in(&maker);
    let w = World::new("wait", &[("maker.hxf", &maker), ("holds.hxf", &holds)], "");
    let line = w.first(
        "holds.hxf",
        "--owner-decides-host-install --wait-for-rescue 120",
        "maker.hxf",
    );
    let own = || Desk {
        identity: usb::Identity::Rescue,
        serial: "         0",
        ..desk(&holds, &maker)
    };
    let mut d = own();
    assert_eq!(w.run(&line, &mut d), Ok(true));
    assert_eq!(d.waited, Some(Duration::from_secs(120)));
    assert!(d.runs(&maker) && d.sent(CMD_END) == 0);
    assert!(w.way_back_of(&line).contains("--wait-for-rescue 120"));
    // not confirmed: nobody waits for a unit
    let mut d = own();
    d.answers.clear();
    assert_eq!(w.run(&line, &mut d), Ok(false));
    assert_eq!((d.waited, d.opened), (None, 0));
}

/// Whoever has only the maker's package gets back from the rescue image: no baseline, or the package
/// as its own, after a power cut too, and with the command that the tool shows.
// TRLC-LINKS: REQ-SDK-525, REQ-SDK-522, REQ-SDK-507
#[test]
fn the_makers_package_alone_leads_back_from_the_rescue_image() {
    let maker = synth_package(V380, 7);
    let holds = hxupdate::testpkg::with_rescue_stand_in(&maker);
    let w = World::new("alone", &[("maker.hxf", &maker)], "");
    let own = |holds: &Package, identity| Desk {
        identity,
        serial: "         0",
        ..desk(holds, &maker)
    };
    let rescue = || own(&holds, usb::Identity::Rescue);
    let with = w.first("maker.hxf", "--owner-decides-host-install", "maker.hxf");
    let given = format!("--baseline {} ", w.path("maker.hxf"));
    let without = with.replace(&given, "");
    assert_ne!(with, without);
    for line in [&with, &without] {
        let mut d = rescue();
        assert_eq!(w.run(line, &mut d), Ok(true), "{line}");
        assert!(d.runs(&maker) && d.sent(CMD_END) == 0);
        // cut off in a data record, in the panel's, and in record 0
        for damaged in [5, 3, 0] {
            let mut d = rescue();
            d.damage(damaged);
            let again = w.way_back_from(line, usb::Identity::Rescue);
            assert!(again.contains("--wait-for-rescue 120"), "{again}");
            assert_eq!(w.run(&again, &mut d), Ok(true), "{damaged}: {again}");
            assert!(d.runs(&maker), "{damaged}");
        }
        // the rescue image is gone: the same command without the wait, in the maker's update mode
        let again = w.way_back_from(line, usb::Identity::Rescue);
        let mut d = desk(&maker, &maker);
        d.damage(5);
        assert!(
            w.run(&again, &mut d).is_err(),
            "no rescue image to wait for"
        );
        let again = again.replace("--wait-for-rescue 120 ", "");
        d.answers = [format!("{}\n", gate::phrase(&maker))].into();
        assert_eq!(w.run(&again, &mut d), Ok(true), "{again}");
        assert!(d.runs(&maker));
    }
    assert!(w
        .log("u.log")
        .contains("baseline from the unit: 0:0x03800000 "));
    // only the rescue image speaks for itself
    for identity in [usb::Identity::Maker, usb::Identity::OwnUpdate] {
        let mut d = own(&holds, identity);
        assert_eq!(w.run(&without, &mut d), Ok(false), "{identity:?}");
        assert_eq!(d.opened, 0);
    }
    let mut d = own(&holds, usb::Identity::OwnUpdate);
    assert_eq!(w.run(&with, &mut d), Ok(false));
    assert_eq!(d.opened, 0);
}

/// What the unit reports decides: another version of the panel's record refuses the write before the
/// first select, another version elsewhere does not. A package that is not the maker's stays refused.
// TRLC-LINKS: REQ-SDK-525, REQ-SDK-053, REQ-SDK-517
#[test]
fn the_unit_with_the_rescue_image_says_what_it_runs() {
    let maker = synth_package(V380, 7);
    let newer = synth_package(V381, 7);
    let holds = hxupdate::testpkg::with_rescue_stand_in(&maker);
    let w = World::new("told", &[("maker.hxf", &maker), ("holds.hxf", &holds)], "");
    let line = |p: &str| {
        let with = w.first(p, "--owner-decides-host-install", p);
        with.replace(&format!("--baseline {} ", w.path(p)), "")
    };
    let rescue = |p: &Package| Desk {
        identity: usb::Identity::Rescue,
        ..desk(&holds, p)
    };
    let mut d = rescue(&maker);
    d.unit.borrow_mut().install(&subset(&newer, 4..7));
    assert_eq!(w.run(&line("maker.hxf"), &mut d), Ok(true));
    assert!(d.runs(&maker));
    let mut d = rescue(&maker);
    d.unit.borrow_mut().install(&subset(&newer, 3..4));
    assert_eq!(w.run(&line("maker.hxf"), &mut d), Ok(false));
    assert_eq!((d.sent(CMD_BEGIN), d.sent(CMD_SELECT)), (1, 0));
    let log = w.log("u.log");
    assert!(
        log.contains("reports version 0x03810000 of the panel firmware"),
        "{log}"
    );
    // ours, although the known-sites file of this world names it as the maker's
    let mut d = rescue(&holds);
    assert_eq!(w.run(&line("holds.hxf"), &mut d), Ok(false));
    assert_eq!(d.opened, 0);
}

/// The complete update commands in a text of this tool.
// TRLC-LINKS: REQ-SDK-056
fn commands(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (at, _) in text.match_indices("hxupdate update --device") {
        let mut line = String::new();
        for l in text.split_at(at).1.lines() {
            line.push_str(l);
            line.push('\n');
            if !l.ends_with('\\') {
                break;
            }
        }
        out.push(line.trim_end().to_string());
    }
    out
}

/// Every text about a write that did not end well, run as it stands on a unit in the state that it speaks of:
/// the maker's update mode, where nobody waits for the rescue image, and the rescue image.
// TRLC-LINKS: REQ-SDK-056, REQ-SDK-522, REQ-SDK-525
#[test]
fn every_advised_command_fits_its_state() {
    let maker = synth_package(V380, 7);
    let holds = hxupdate::testpkg::with_rescue_stand_in(&maker);
    let w = World::new("advice", &[("maker.hxf", &maker)], "");
    let in_update_mode = |damaged: u32| {
        let d = desk(&maker, &maker);
        d.damage(damaged);
        d
    };
    let on_rescue = |damaged: u32| {
        let d = Desk {
            identity: usb::Identity::Rescue,
            ..desk(&holds, &maker)
        };
        d.damage(damaged);
        d
    };
    let plain = w.first("maker.hxf", "", "maker.hxf");
    let owner = w.first("maker.hxf", "--owner-decides-host-install", "maker.hxf");
    let waits = w.first(
        "maker.hxf",
        "--owner-decides-host-install --wait-for-rescue 60",
        "maker.hxf",
    );
    for (first, identity, after) in [
        (&plain, usb::Identity::Maker, After::Update),
        (&owner, usb::Identity::Maker, After::Update),
        (&owner, usb::Identity::Rescue, After::WayBack),
        (&waits, usb::Identity::Rescue, After::WayBack),
    ] {
        let Cmd::Update(a) = Cli::try_parse_from(words(first)).unwrap().cmd else {
            panic!()
        };
        let way = with_job(&a, |job| Ok(way_back(job, identity))).unwrap();
        let told = |e| device_error(&e, (&way, after)).0;
        for e in [
            client::Error::Refused("x".into()),
            client::Error::NoReply("x".into()),
            client::Error::Transport(TransportError::Disconnected),
        ] {
            // item 1, the maker's update mode; item 8, the rescue image
            let text = told(e);
            let [update_mode, rescue] = &commands(&text)[..] else {
                panic!("{text}")
            };
            for damaged in [3, 5] {
                let mut d = in_update_mode(damaged);
                assert_eq!(w.run(update_mode, &mut d), Ok(true), "{update_mode}");
                assert!(d.runs(&maker));
            }
            for damaged in [0, 3, 5] {
                let mut d = on_rescue(damaged);
                assert_eq!(w.run(rescue, &mut d), Ok(true), "{rescue}");
                assert!(d.runs(&maker));
            }
            // item 3: a damaged host copy in update mode, with the option that it names
            let option = "--owner-decides-host-install ";
            let with = if update_mode.contains(option) {
                update_mode.clone()
            } else {
                update_mode.replace("--no-reset ", &format!("--no-reset {option}"))
            };
            let mut d = in_update_mode(1);
            assert_eq!(w.run(&with, &mut d), Ok(true), "{with}");
            assert!(d.runs(&maker));
        }
        // stopped by the user: the unit still runs what it ran
        let text = told(client::Error::Stopped("x".into()));
        let [again] = &commands(&text)[..] else {
            panic!("{text}")
        };
        let mut d = match identity {
            usb::Identity::Rescue => on_rescue(5),
            _ => in_update_mode(5),
        };
        assert_eq!(w.run(again, &mut d), Ok(true), "{again}");
        assert!(d.runs(&maker));
    }
    // the look at a new rescue image is a command too
    let line = recovery::AFTER_RESCUE_INSTALL
        .lines()
        .find(|l| l.trim_start().starts_with("hxupdate inspect"))
        .unwrap();
    let Ok(cli) = Cli::try_parse_from(words(line.trim())) else {
        panic!("{line}")
    };
    assert!(matches!(cli.cmd, Cmd::Inspect(a) if a.target.device && a.build_of.is_some()));
}

/// Neither host copy can be read: only the typed phrase unlocks record 0, on the one connection that then
/// writes the maker's whole package. Any other answer writes nothing.
// TRLC-LINKS: REQ-SDK-557, REQ-SDK-051
#[test]
fn an_unlock_needs_its_own_yes() {
    let maker = synth_package(V380, 7);
    let holds = hxupdate::testpkg::with_rescue_stand_in(&maker);
    let w = World::new("unlock", &[("maker.hxf", &maker)], "");
    let line = w.first("maker.hxf", "--owner-decides-host-install", "maker.hxf");
    let unit = |unreadable: &[u32], answers: &[&str]| {
        let mut d = Desk {
            identity: usb::Identity::Rescue,
            ..desk(&holds, &maker)
        };
        d.unit.borrow_mut().unreadable.extend(unreadable);
        d.answers.extend(answers.iter().map(|a| format!("{a}\n")));
        d
    };
    let mut d = unit(&[0, 1], &[recovery::UNLOCK_PHRASE]);
    assert_eq!(w.run(&line, &mut d), Ok(true));
    assert!(d.runs(&maker) && d.sent(CMD_END) == 0);
    assert_eq!((d.opened, d.sent(CMD_BEGIN)), (1, 2));
    assert!(w.log("u.log").contains("unlock of record 0, confirmed"));
    for answers in [&[][..], &[""], &["yes"], &["unlock record 0"], &["WRITE"]] {
        let mut d = unit(&[0, 1], answers);
        let before = d.unit.borrow().emmc.clone();
        assert_eq!(w.run(&line, &mut d), Ok(false), "{answers:?}");
        assert_eq!((d.opened, d.sent(CMD_SELECT)), (1, 0), "{answers:?}");
        assert_eq!(d.unit.borrow().emmc, before, "{answers:?}");
        // the unlock was not sent: the next session finds none
        assert!(!d.unit.borrow().unlock_waiting);
    }
    // one copy can be read: no question
    for one in [0, 1] {
        let mut d = unit(&[one], &["left"]);
        assert_eq!(w.run(&line, &mut d), Ok(true), "{one}");
        assert!(d.runs(&maker) && d.answers.len() == 1);
    }
    // the maker's firmware is never asked for one
    let mut d = desk(&maker, &maker);
    d.unit.borrow_mut().unreadable.extend([0, 1]);
    d.answers.push_back(recovery::UNLOCK_PHRASE.into());
    let _ = w.run(&line, &mut d);
    assert_eq!(d.answers.len(), 1);
}

/// The sweep of the way back names the build that wrote. Another one on the unit, or none that it names, is
/// said and stops nothing.
// TRLC-LINKS: REQ-SDK-556
#[test]
fn another_build_on_the_unit_is_a_warning_only() {
    let maker = synth_package(V380, 7);
    let build = |n: u8| {
        let r0 = hxupdate::testpkg::packaged_rescue(&maker, [n; 32]);
        let mut p = maker.clone();
        p.archive.records[0] = r0.archive.records[0].clone();
        p
    };
    let w = World::new("build", &[("maker.hxf", &maker)], "");
    let line = w.first("maker.hxf", "--owner-decides-host-install", "maker.hxf");
    let write = |holds: &Package| {
        let _ = fs::remove_file(w.dir.join("u.log"));
        let mut d = Desk {
            identity: usb::Identity::Rescue,
            ..desk(holds, &maker)
        };
        assert_eq!(w.run(&line, &mut d), Ok(true));
        assert!(d.runs(&maker) && d.opened == 1);
        w.log("u.log")
    };
    // the recorded sweep of this world names no build
    assert!(write(&build(1)).contains("with another: a build that it does not name"));
    let known = Known::load(&w.dir.join("sites.txt")).unwrap();
    let swept = SimRun {
        programs: Some("01".repeat(32)),
        ..way_back_run(&maker, &build(1), &known)
    };
    gate::record_run(&w.dir.join("runs.txt"), &swept).unwrap();
    assert!(!write(&build(1)).contains("warning:"));
    let log = write(&build(2));
    assert!(
        log.contains(&format!("build {} of the", "02".repeat(32))),
        "{log}"
    );
    let log = write(&hxupdate::testpkg::with_rescue_stand_in(&maker));
    assert!(log.contains("does not name its build"), "{log}");
}

/// What a version with writing switched on refuses before it looks for a unit.
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-055
#[test]
fn the_options_of_a_device_write_are_checked_first() {
    let refusal = |line: &str| {
        let cli = Cli::try_parse_from(line.split_whitespace()).unwrap();
        let Cmd::Update(a) = cli.cmd else {
            panic!("not an update: {line}")
        };
        device_preconditions(&a).unwrap_err()
    };
    let e = refusal("hxupdate update --device --sim-fast x");
    assert!(e.contains("simulator runs only"), "{e}");
    let e = refusal("hxupdate update --device x");
    assert!(e.contains("--i-understand-the-risks"), "{e}");
    let e = refusal("hxupdate update --device --i-understand-the-risks x");
    assert!(e.contains("--log"), "{e}");
}
