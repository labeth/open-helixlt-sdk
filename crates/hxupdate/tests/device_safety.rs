// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! What protects a unit during a device write, against the in-process reference unit: the check
//! of the partitions a package leaves alone, stop requests between records, and faults around
//! cmd 10. Nothing here opens a USB device; a wrapper only claims the device target.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hxpkg::partition::{for_record, SECTOR};
use hxpkg::{Archive, Package};
use hxupdate::client::{
    self, Access, Error, HostRecords, Log, Options, Prepared, Session, SessionOpts, Written,
};
use hxupdate::proto::{
    Guesses, CMD_BEGIN, CMD_END, CMD_FINISH, CMD_OPEN, CMD_PARTITION_INFO, CMD_SELECT,
};
use hxupdate::simdev::SimDevice;
use hxupdate::sweep::holds;
use hxupdate::testpkg::synth_package;
use hxupdate::transport::{Loopback, Target, Transport, TransportError};
use hxupdate::unit::{Boot, LoaderPolicy, Unit};

const V371: u32 = 0x0371_0000;
const V380: u32 = 0x0380_0000;
/// The records of the subset (no host copies, no panel, not 8 and 9).
const SUBSET: [u32; 11] = [2, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15];

/// The records `keep` of `p` as a package.
fn subset(p: &Package, keep: &[u32]) -> Package {
    let recs = keep.iter().map(|i| p.archive.record(*i).unwrap().clone());
    Package::new(Archive::new(recs.collect()))
}

/// `synth_package(V380)` with other contents in records 2 and 4..16.
fn changed() -> Package {
    let mut p = synth_package(V380, 7);
    for i in (2..16).filter(|i| *i != 3) {
        let r = p.archive.record_mut(i).unwrap();
        r.image.iter_mut().for_each(|b| *b ^= 0x5a);
        r.refresh().unwrap();
    }
    p.commit();
    p
}

fn unit(version: u32) -> Unit {
    let mut u = Unit::new(LoaderPolicy::FallbackHeader);
    u.install(&synth_package(version, 7));
    u
}

/// Zero the header of partition `i`, as a power cut while it is written leaves it.
fn damage(u: &mut Unit, i: u32) {
    let at = for_record(i).unwrap().header_lba.saturating_mul(SECTOR);
    u.emmc.write(at, &[0; 16]);
}

/// A fault the transport shows once cmd 10 is on its way.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Fault {
    None,
    /// The transfer that carries cmd 10 fails.
    SendEnd,
    /// Cmd 10 arrives; reading its answer gives a bus error.
    AfterEnd,
    /// Cmd 10 arrives; nothing answers any more.
    SilentAfterEnd,
    /// A bus error in the middle of the records (after this many finished ones).
    AfterRecords(usize),
}

/// The reference unit, claiming to be a device, with an optional fault and a stop request set
/// when the unit has handled command `0` for the `1`th time.
struct Dev {
    inner: Loopback,
    fault: Fault,
    stop_at: Option<(u8, usize)>,
    stop: &'static AtomicBool,
    /// Opened with the gate's write authorization.
    authorized: bool,
}

impl Dev {
    fn count(&self, cmd: u8) -> usize {
        self.inner
            .dev
            .unit
            .handled
            .iter()
            .filter(|c| **c == cmd)
            .count()
    }
}

impl Transport for Dev {
    fn target(&self) -> Target {
        Target::Device
    }
    fn may_write(&self) -> bool {
        self.authorized
    }
    fn reply_timeout(&self) -> Duration {
        Duration::from_millis(200)
    }
    fn send(&mut self, t: &[u8]) -> Result<(), TransportError> {
        let bus = || TransportError::Other("bus error".into());
        let end = t.windows(4).any(|w| w == [0xaa, 0, 0, CMD_END]);
        if end && self.fault == Fault::SendEnd {
            return Err(bus());
        }
        if matches!(self.fault, Fault::AfterRecords(n) if self.count(CMD_FINISH) >= n) {
            return Err(bus());
        }
        self.inner.send(t)?;
        if self.stop_at.is_some_and(|(cmd, n)| self.count(cmd) >= n) {
            self.stop.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        if self.inner.dev.unit.reset_requested {
            match self.fault {
                Fault::AfterEnd => return Err(TransportError::Other("bus error".into())),
                Fault::SilentAfterEnd => {
                    std::thread::sleep(Duration::from_millis(2));
                    return Ok(None);
                }
                _ => {}
            }
        }
        self.inner.recv()
    }
}

struct Run {
    unit: Unit,
    result: Result<Written, Error>,
    log: Vec<String>,
}

impl Run {
    fn sent(&self, cmd: u8) -> usize {
        self.unit.handled.iter().filter(|c| **c == cmd).count()
    }
    /// The refusal text, after checking that the unit got no write command and no cmd 10.
    fn refused(&self, before: &Unit) -> String {
        for c in [CMD_SELECT, CMD_OPEN, CMD_END] {
            assert_eq!(self.sent(c), 0, "cmd {c} was sent");
        }
        assert_eq!(self.unit.emmc, before.emmc, "nothing may be written");
        match &self.result {
            Err(Error::Safety(m) | Error::NeedsUnlock(m)) => m.clone(),
            r => panic!("not refused: {r:?}"),
        }
    }
    fn logged(&self, what: &str) -> bool {
        self.log.iter().any(|l| l.contains(what))
    }
}

/// What goes wrong, and when a stop is requested ([`Dev`]).
type Trouble = (Fault, Option<(u8, usize)>);

/// Write `ready` to `u` as a device update.
/// Write `ready` to `u` with the gate's leave to send records 0/1.
fn write_host(u: &Unit, ready: &Prepared<'_>) -> Run {
    let o = Options {
        end: true,
        host: HostRecords::Write,
        ..Options::default()
    };
    write_with(u, ready, (Fault::None, None), &o)
}

fn write(u: &Unit, ready: &Prepared<'_>, trouble: Trouble) -> Run {
    write_to(u, ready, (trouble, true))
}

/// [`write`], with cmd 10 at the end or not (`--no-reset`).
fn write_to(u: &Unit, ready: &Prepared<'_>, (trouble, end): (Trouble, bool)) -> Run {
    let o = Options {
        end,
        ..Options::default()
    };
    write_with(u, ready, trouble, &o)
}

/// [`write`] with the options given.
fn write_with(u: &Unit, ready: &Prepared<'_>, (fault, stop_at): Trouble, o: &Options) -> Run {
    let stop: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
    let mut t = Dev {
        inner: Loopback::new(SimDevice::new(u.clone())),
        fault,
        stop_at,
        stop,
        authorized: true,
    };
    let opts = SessionOpts {
        access: Access::ReadWrite,
        log: Log::memory(),
    };
    let mut s = Session::connect(&mut t, Guesses::default(), opts).unwrap();
    s.stop = Some(stop);
    let result = client::update_prepared(&mut s, ready, o);
    let log = s.into_log().lines;
    Run {
        unit: t.inner.dev.unit,
        result,
        log,
    }
}

fn prepared<'a>(pkg: &'a Package, base: &Package) -> Prepared<'a> {
    Prepared::new(pkg, &Guesses::default())
        .unwrap()
        .with_baseline(base)
        .unwrap()
}

/// A whole package for a unit that runs version 3.80.
fn whole(pkg: &Package) -> Prepared<'_> {
    prepared(pkg, &synth_package(V380, 7))
}

// TRLC-LINKS: REQ-SDK-507, REQ-SDK-511
#[test]
fn a_subset_onto_an_older_unit_is_refused_before_any_write() {
    let base = synth_package(V380, 7);
    let pkg = subset(&base, &SUBSET);
    let u = unit(V371);
    let r = write(&u, &prepared(&pkg, &base), (Fault::None, None));
    let m = r.refused(&u);
    assert!(
        m.contains("partition 0 has version 0x03710000, the baseline 0x03800000"),
        "{m}"
    );
    for i in [1, 3, 8, 9] {
        assert!(m.contains(&format!("partition {i} has version")), "{m}");
    }
    assert!(
        m.contains("full vendor package") && m.contains("Nothing was written"),
        "{m}"
    );
    assert!(r.logged("closed by both sides"));
    // the same with the older package as the baseline: the versions would be mixed afterwards
    let old = synth_package(V371, 7);
    let e = Prepared::new(&pkg, &Guesses::default())
        .unwrap()
        .with_baseline(&old)
        .unwrap_err();
    assert!(e.to_string().contains("mixed versions"), "{e}");
}

// TRLC-LINKS: REQ-SDK-507, REQ-SDK-508, REQ-SDK-055
#[test]
fn a_subset_onto_a_unit_at_the_baseline_is_written() {
    let base = synth_package(V380, 7);
    let pkg = subset(&base, &SUBSET);
    let ready = prepared(&pkg, &base);
    let r = write(&unit(V380), &ready, (Fault::None, None));
    assert_eq!(r.result.as_ref().unwrap().records, SUBSET);
    let mut u = r.unit.clone();
    assert_eq!(u.boot(), Boot::Normal { host: 0 });
    assert!(holds(&u, &base));
    assert!(r.logged("partition 9 is not written: valid at version 0x03800000"));
    // what the service does not report is said, not assumed
    let notes = ready.unchecked().join("\n");
    assert!(
        notes.contains("contents") && notes.contains("version its panel runs"),
        "{notes}"
    );
    assert!(r.logged("not checked: partition 3 (panel firmware)"));
}

// TRLC-LINKS: REQ-SDK-507, REQ-SDK-511
#[test]
fn a_damaged_partition_the_package_leaves_alone_is_refused() {
    let base = synth_package(V380, 7);
    let pkg = subset(&base, &SUBSET);
    for i in [0, 1, 3, 8, 9] {
        let mut u = unit(V380);
        damage(&mut u, i);
        let m = write(&u, &prepared(&pkg, &base), (Fault::None, None)).refused(&u);
        assert!(m.contains(&format!("partition {i} is not valid")), "{m}");
        assert!(m.contains("full vendor package"), "{m}");
    }
}

/// After a power cut a record of the package is damaged: running the update again repairs it.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-056
#[test]
fn a_damaged_partition_the_package_writes_is_repaired() {
    let base = synth_package(V380, 7);
    let pkg = subset(&base, &SUBSET);
    for i in [2, 15] {
        let mut u = unit(V380);
        damage(&mut u, i);
        assert!(matches!(u.boot(), Boot::UpdateMode { .. }));
        let mut r = write(&u, &prepared(&pkg, &base), (Fault::None, None));
        let w = r.result.clone().unwrap();
        // cmd 10 was asked for: not after a sign of update mode
        let got = (w.records.first().copied(), w.ended, r.sent(CMD_END));
        assert_eq!(got, (Some(i), false, 0));
        assert!(r.logged(&format!(
            "cmd 10 is not sent: partitions [{i}] were not valid"
        )));
        assert_eq!(r.unit.boot(), Boot::Normal { host: 0 });
        assert!(holds(&r.unit, &base));
    }
}

// TRLC-LINKS: REQ-SDK-507, REQ-SDK-506
#[test]
fn a_device_needs_a_complete_baseline_for_a_subset() {
    let base = synth_package(V380, 7);
    let pkg = subset(&base, &SUBSET);
    let ready = Prepared::new(&pkg, &Guesses::default()).unwrap();
    let u = unit(V380);
    let r = write(&u, &ready, (Fault::None, None));
    let m = r.refused(&u);
    assert!(m.contains("no complete baseline"), "{m}");
    assert!(r.unit.handled.is_empty(), "{:?}", r.unit.handled);
    // an incomplete baseline, and one that fails its own checks
    let part = subset(&base, &[0, 1, 3, 8, 9]);
    let mut bad = base.clone();
    bad.archive.record_mut(9).unwrap().image[0] ^= 1;
    bad.commit();
    for b in [part, bad] {
        let e = Prepared::new(&pkg, &Guesses::default())
            .unwrap()
            .with_baseline(&b)
            .unwrap_err();
        assert!(
            e.to_string().contains("complete, valid 16-record package"),
            "{e}"
        );
    }
    // nor is a complete package written without one: nothing says what the unit runs
    let alone = Prepared::new(&base, &Guesses::default()).unwrap();
    let m = write(&u, &alone, (Fault::None, None)).refused(&u);
    assert!(m.contains("no complete baseline"), "{m}");
    let r = write(&u, &whole(&base), (Fault::None, None));
    assert_eq!(r.result.unwrap().records, (2..16).collect::<Vec<_>>());
}

/// A whole package that is its own baseline is compared with what the unit reports. A unit that an
/// interrupted update left with some partitions of the new version is no other unit.
// TRLC-LINKS: REQ-SDK-519
#[test]
fn a_unit_of_another_version_than_the_baseline_is_refused() {
    let (old, base) = (synth_package(V371, 7), synth_package(V380, 7));
    let mut u = unit(V380);
    u.install(&subset(&old, &[3]));
    let m = write(&u, &whole(&base), (Fault::None, None)).refused(&u);
    assert!(
        m.contains("does not run the package given as --baseline: partition 3"),
        "{m}"
    );
    assert!(!m.contains("partition 4"), "{m}");
    let mut new = unit(V380);
    new.install(&subset(&old, &[0, 1, 2, 3, 4]));
    let r = write(&new, &prepared(&base, &old), (Fault::None, None));
    assert!(r.refused(&new).contains("host copy 0"), "{:?}", r.result);
    let mut new = unit(V371);
    new.install(&subset(&base, &[0, 1, 2, 3, 4]));
    let r = write(&new, &prepared(&base, &old), (Fault::None, None));
    assert!(r.result.is_ok() && holds(&r.unit, &base), "{:?}", r.result);
}

/// A log file that takes `lines` lines and then has no space left.
struct Full(usize);

impl std::io::Write for Full {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let ends = b.iter().filter(|c| **c == b'\n').count();
        let left = self.0.checked_sub(ends);
        self.0 = left.ok_or_else(|| std::io::Error::other("no space left"))?;
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Before the first write a log that fails stops the update, whenever that happens. Afterwards the
/// update goes on to its end, and the log says that it is not complete.
// TRLC-LINKS: REQ-SDK-520
#[test]
fn a_log_that_fails_before_the_first_write_stops_the_update() {
    let pkg = changed();
    let ready = whole(&pkg);
    let run = |log: Log| {
        let before = unit(V380);
        let mut t = Dev {
            inner: Loopback::new(SimDevice::new(before.clone())),
            fault: Fault::None,
            stop_at: None,
            stop: Box::leak(Box::new(AtomicBool::new(false))),
            authorized: true,
        };
        let opts = SessionOpts {
            access: Access::ReadWrite,
            log,
        };
        let mut s = Session::connect(&mut t, Guesses::default(), opts).unwrap();
        let r = client::update_prepared(&mut s, &ready, &Options::default());
        let failed = s.log.failure().is_some();
        let log = s.into_log().lines;
        let untouched = t.inner.dev.unit.emmc == before.emmc;
        (r, failed, untouched, holds(&t.inner.dev.unit, &pkg), log)
    };
    let log = run(Log::memory()).4;
    let sent = |cmd: &str| log.iter().position(|l| l.starts_with(cmd)).unwrap();
    let (begin, first_write) = (sent("> cmd 2 "), sent("> cmd 5 "));
    assert!(0 < begin && begin < first_write);
    for lines in 0..=log.len() {
        let (r, failed, untouched, done, _) = run(Log::to_writer(Box::new(Full(lines))));
        assert_eq!(failed, lines < log.len(), "{lines}");
        if lines >= first_write {
            assert!(r.is_ok() && done, "{lines}: {r:?}");
            continue;
        }
        let Err(Error::Safety(m)) = r else {
            panic!("{lines}: {r:?}");
        };
        assert!(
            m.contains("the log cannot be written (no space left)"),
            "{m}"
        );
        assert_eq!(
            m.contains("Nothing was begun"),
            lines < begin,
            "{lines}: {m}"
        );
        assert!(untouched, "{lines}");
    }
}

/// A device update is prepared before the stream is opened; the chunk size the unit grants
/// still wins over the prepared one.
// TRLC-LINKS: REQ-SDK-508
#[test]
fn a_device_update_must_be_prepared_first() {
    let base = synth_package(V380, 7);
    let mut t = Dev {
        inner: Loopback::new(SimDevice::new(unit(V380))),
        fault: Fault::None,
        stop_at: None,
        stop: Box::leak(Box::new(AtomicBool::new(false))),
        authorized: true,
    };
    let opts = SessionOpts {
        access: Access::ReadWrite,
        log: Log::memory(),
    };
    let mut s = Session::connect(&mut t, Guesses::default(), opts).unwrap();
    let r = client::update(&mut s, &base, &Options::default());
    assert!(
        matches!(r, Err(Error::Safety(ref m)) if m.contains("prepared")),
        "{r:?}"
    );
    drop(s);
    assert!(t.inner.dev.unit.handled.is_empty());
    // prepared in 512-word chunks for a session with 4096-word ones: cut again
    let g = Guesses {
        chunk_words: 512,
        ..Guesses::default()
    };
    let pkg = changed();
    let ready = Prepared::new(&pkg, &g)
        .and_then(|p| p.with_baseline(&base))
        .unwrap();
    let r = write(&unit(V380), &ready, (Fault::None, None));
    assert_eq!(r.result.unwrap().chunks, 14);
    assert!(holds(&r.unit, &pkg));
}

/// A device opened without the gate's write authorization (which shows the full warning and
/// asks) gets no command that writes, whatever the session was opened for.
// TRLC-LINKS: REQ-SDK-051
#[test]
fn a_device_without_a_write_authorization_is_not_written() {
    let base = synth_package(V380, 7);
    let mut t = Dev {
        inner: Loopback::new(SimDevice::new(unit(V380))),
        fault: Fault::None,
        stop_at: None,
        stop: Box::leak(Box::new(AtomicBool::new(false))),
        authorized: false,
    };
    let opts = SessionOpts {
        access: Access::ReadWrite,
        log: Log::memory(),
    };
    let mut s = Session::connect(&mut t, Guesses::default(), opts).unwrap();
    let ready = Prepared::new(&base, &Guesses::default()).unwrap();
    let r = client::update_prepared(&mut s, &ready, &Options::default());
    assert!(
        matches!(r, Err(Error::Safety(ref m)) if m.contains("write authorization")),
        "{r:?}"
    );
    drop(s);
    assert!(t.inner.dev.unit.handled.is_empty());
}

/// A stop request inside a record: that record is finished and verified, the next one is not
/// begun, cmd 10 is not sent, and the same update completes afterwards.
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-511
#[test]
fn a_stop_request_finishes_the_record_in_progress() {
    let pkg = changed();
    let ready = whole(&pkg);
    // the third cmd 5 / cmd 6 / cmd 7 is record 4's
    for cmd in [CMD_SELECT, CMD_OPEN, hxupdate::proto::CMD_CHUNK] {
        let r = write(&unit(V380), &ready, (Fault::None, Some((cmd, 3))));
        assert_eq!(
            [r.sent(CMD_SELECT), r.sent(CMD_FINISH), r.sent(CMD_END)],
            [3, 3, 0]
        );
        let m = match &r.result {
            Err(Error::Stopped(m)) => m.clone(),
            x => panic!("{x:?}"),
        };
        assert!(
            m.starts_with("records [2, 3, 4] are written and verified"),
            "{m}"
        );
        for part in [
            "records [5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15] were not",
            "footswitches 6 and 12",
            "whole package",
            "switch the unit off and on after",
        ] {
            assert!(m.contains(part), "{part}: {m}");
        }
        assert!(r.logged("closed by both sides"));
        // no partition was left open: the unit starts
        let mut u = r.unit.clone();
        assert_eq!(u.boot(), Boot::Normal { host: 0 });
        assert!(holds(&u, &subset(&pkg, &[2, 3, 4])));
        let again = write(&u, &ready, (Fault::None, None));
        assert!(again.result.is_ok() && holds(&again.unit, &pkg));
    }
}

// TRLC-LINKS: REQ-SDK-508, REQ-SDK-511
#[test]
fn a_stop_request_before_or_after_the_records() {
    let pkg = changed();
    let ready = whole(&pkg);
    let before = unit(V380);
    // before cmd 2, and between two part-infos: nothing written
    for (at, begun) in [((1u8, 1), 0), ((4, 5), 1)] {
        let r = write(&before, &ready, (Fault::None, Some(at)));
        assert!(
            matches!(&r.result, Err(Error::Stopped(m)) if m.starts_with("nothing was written")),
            "{:?}",
            r.result
        );
        assert_eq!(
            [r.sent(CMD_BEGIN), r.sent(CMD_SELECT), r.sent(CMD_END)],
            [begun, 0, 0]
        );
        assert_eq!(r.unit.emmc, before.emmc);
    }
    // in the last record: all are written, only cmd 10 is missing
    let r = write(&before, &ready, (Fault::None, Some((CMD_SELECT, 14))));
    assert!(
        matches!(&r.result, Err(Error::Stopped(m)) if m.contains("only the end command")),
        "{:?}",
        r.result
    );
    assert_eq!([r.sent(CMD_FINISH), r.sent(CMD_END)], [14, 0]);
    // once cmd 10 is out a stop request changes nothing
    let r = write(&before, &ready, (Fault::None, Some((CMD_END, 1))));
    assert!(r.result.is_ok());
}

/// `--no-reset` on a device: every record written and verified, success, never cmd 10; the unit
/// starts normally after a power cycle, also from update mode. A unit that does not answer the
/// close (normal operation) or a link that fails after the last record makes no difference.
// TRLC-LINKS: REQ-SDK-510, REQ-SDK-508
#[test]
fn no_reset_succeeds_without_cmd_10() {
    let pkg = changed();
    let ready = whole(&pkg);
    let mut broken = unit(V380);
    damage(&mut broken, 5);
    assert!(matches!(broken.boot(), Boot::UpdateMode { .. }));
    for (u, fault) in [
        (unit(V380), Fault::None),
        (broken, Fault::None),
        (unit(V380), Fault::AfterRecords(14)),
    ] {
        let mut r = write_to(&u, &ready, ((fault, None), false));
        let w = r
            .result
            .as_ref()
            .unwrap_or_else(|e| panic!("{fault:?}: {e}"));
        let sent = (r.sent(CMD_FINISH), r.sent(CMD_END));
        assert_eq!((w.records.len(), sent), (14, (14, 0)));
        assert!(!r.unit.reset_requested && r.logged("update: complete records="));
        assert_eq!(r.unit.boot(), Boot::Normal { host: 0 });
        assert!(holds(&r.unit, &pkg));
    }
    // a stop request works the same way
    let r = write_to(
        &unit(V380),
        &ready,
        ((Fault::None, Some((CMD_SELECT, 3))), false),
    );
    assert!(matches!(r.result, Err(Error::Stopped(_))));
    assert_eq!([r.sent(CMD_FINISH), r.sent(CMD_END)], [3, 0]);
}

// TRLC-LINKS: REQ-SDK-510, REQ-SDK-504
#[test]
fn a_fault_after_cmd_10_is_not_a_failed_update() {
    let pkg = changed();
    let ready = whole(&pkg);
    for f in [Fault::AfterEnd, Fault::SilentAfterEnd] {
        let r = write(&unit(V380), &ready, (f, None));
        let e = r.result.as_ref().unwrap_err();
        assert!(matches!(e, Error::EndUnconfirmed(_)), "{f:?}: {e:?}");
        assert!(
            e.to_string().starts_with("end sent; the unit is resetting"),
            "{e}"
        );
        assert!(r.sent(CMD_END) == 1 && holds(&r.unit, &pkg));
        // no evidence of a complete update
        assert!(!r.logged("update: complete"));
    }
}

// TRLC-LINKS: REQ-SDK-510, REQ-SDK-504
#[test]
fn a_fault_before_cmd_10_is_a_failure() {
    let pkg = changed();
    let ready = whole(&pkg);
    let r = write(&unit(V380), &ready, (Fault::SendEnd, None));
    assert!(
        matches!(r.result, Err(Error::EndNotSent(_))),
        "{:?}",
        r.result
    );
    assert_eq!(r.sent(CMD_END), 0);
    for n in [3, 14] {
        let r = write(&unit(V380), &ready, (Fault::AfterRecords(n), None));
        let failed = matches!(r.result, Err(Error::Transport(_) | Error::EndNotSent(_)));
        assert!(failed, "{:?}", r.result);
        assert_eq!(r.sent(CMD_END), 0);
    }
}

/// `synth_package(V380)` with another host image in record 0: what a unit holds after an image of
/// ours was installed there.
fn with_our_record0(b: &Package) -> Package {
    let mut p = b.clone();
    let r = p.archive.record_mut(0).unwrap();
    let tag = hxpkg::images::HOST_SERVICE_TAG;
    r.image[0x100..][..tag.len()].copy_from_slice(tag);
    hxpkg::images::fix_host(&mut r.image);
    r.refresh().unwrap();
    p.commit();
    p
}

fn holding(p: &Package) -> Unit {
    let mut u = Unit::new(LoaderPolicy::FallbackHeader);
    u.install(p);
    u
}

/// Record 0 alone, as a device write the gate allowed: install and way back write exactly record
/// 0, and the way back leaves the vendor's package.
// TRLC-LINKS: REQ-SDK-057, REQ-SDK-507, REQ-SDK-508
#[test]
fn record_0_alone_is_written_both_ways() {
    let vendor = synth_package(V380, 7);
    let ours = with_our_record0(&vendor);
    for (from, to) in [(&vendor, &ours), (&ours, &vendor)] {
        let pkg = subset(to, &[0]);
        let r = write_host(&holding(from), &prepared(&pkg, from));
        assert_eq!(r.result.as_ref().unwrap().records, [0]);
        assert!(r.logged("update: complete records=0 "));
        assert_eq!((r.sent(CMD_OPEN), r.sent(CMD_END)), (1, 1));
        let mut u = r.unit.clone();
        assert!(holds(&u, to));
        assert_eq!(u.boot(), Boot::Normal { host: 0 });
    }
}

/// Before record 0 is touched the unit must report record 1 valid and at the same version.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-511
#[test]
fn record_0_alone_needs_a_valid_record_1() {
    let vendor = synth_package(V380, 7);
    let pkg = subset(&with_our_record0(&vendor), &[0]);
    let mut u = holding(&vendor);
    damage(&mut u, 1);
    let m = write_host(&u, &prepared(&pkg, &vendor)).refused(&u);
    assert!(m.contains("partition 1 is not valid"), "{m}");
    let u = unit(V371);
    let m = write_host(&u, &prepared(&pkg, &vendor)).refused(&u);
    assert!(m.contains("partition 1 has version 0x03710000"), "{m}");
}

/// Every power cut of either direction, against the reference unit whose loader falls back to
/// record 1; a loader that does not fall back shows the window in which record 0 is open.
// TRLC-LINKS: REQ-SDK-512
#[test]
fn power_cuts_while_record_0_is_written() {
    use hxupdate::sweep::{sweep, Client, Sweep};
    let vendor = synth_package(V380, 7);
    let ours = with_our_record0(&vendor);
    let g = Guesses::default();
    for (from, to) in [(&vendor, &ours), (&ours, &vendor)] {
        let pkg = subset(to, &[0]);
        let run = |loader| {
            sweep(&Sweep {
                baseline: from,
                pkg: &pkg,
                loader,
                client: Client {
                    g: &g,
                    send_host: true,
                },
                rescue: false,
                inside: 1500,
            })
        };
        let rep = run(LoaderPolicy::FallbackHeader);
        assert!(rep.ok() && !rep.results.is_empty(), "{:?}", rep.failures());
        assert!(!run(LoaderPolicy::Record0Only).bricks().is_empty());
    }
}

/// Write `ready` to a unit whose USB identity says it runs the rescue image.
fn write_rescue(u: &Unit, ready: &Prepared<'_>, stop_at: Option<(u8, usize)>) -> Run {
    assert!(u.serves_rescue());
    let o = Options {
        end: true,
        host: HostRecords::Write,
        rescue_unit: true,
        ..Options::default()
    };
    write_with(u, ready, (Fault::None, stop_at), &o)
}

/// A unit that holds `p` and runs the rescue image from record 0.
fn rescue_unit(p: &Package) -> Unit {
    let mut u = holding(p);
    u.rescue_rules = true;
    u.boot();
    assert!(u.serves_rescue());
    u
}

/// The whole vendor package on a unit that runs the rescue image: 2-15, then record 0, then record
/// 1, which the unit refuses until record 0 is the vendor's. The vendor's order would fail there.
// TRLC-LINKS: REQ-SDK-057, REQ-SDK-508
#[test]
fn a_rescue_unit_takes_the_whole_vendor_package() {
    let vendor = synth_package(V380, 7);
    let u = rescue_unit(&with_our_record0(&vendor));
    let ready = prepared(&vendor, &vendor);
    let r = write_rescue(&u, &ready, None);
    let want: Vec<u32> = (2..16).chain([0, 1]).collect();
    assert_eq!(r.result.as_ref().unwrap().records, want);
    assert!(r.logged("update: complete records=2,3,4,5,6,7,8,9,10,11,12,13,14,15,0,1 "));
    assert_eq!((r.sent(CMD_OPEN), r.sent(CMD_END)), (16, 1));
    assert!(r.unit.reset_requested && holds(&r.unit, &vendor));
    let mut after = r.unit.clone();
    assert_eq!(after.boot(), Boot::Normal { host: 0 });
    assert!(!after.serves_rescue(), "the vendor firmware runs");
    // the vendor unit's order on this unit: refused at record 1, after 2-15
    let e = write_host(&u, &ready).result.unwrap_err();
    assert!(e.to_string().contains("record 1: twin"), "{e}");
}

/// An invalid record 1 first: only that is allowed then, and record 0 afterwards.
// TRLC-LINKS: REQ-SDK-057, REQ-SDK-508
#[test]
fn a_rescue_unit_with_a_damaged_record_1() {
    let vendor = synth_package(V380, 7);
    let ours = with_our_record0(&vendor);
    let mut u = holding(&ours);
    damage(&mut u, 1);
    u.rescue_rules = true;
    u.boot();
    let r = write_rescue(&u, &prepared(&vendor, &vendor), None);
    let want: Vec<u32> = (2..16).chain([1, 0]).collect();
    assert_eq!(r.result.as_ref().unwrap().records, want);
    assert!(holds(&r.unit, &vendor));
    // the repair alone
    let one = subset(&vendor, &[1]);
    let r = write_rescue(&u, &prepared(&one, &ours), None);
    assert_eq!(r.result.as_ref().unwrap().records, [1]);
    assert!(holds(&r.unit, &ours));
    // unreadable, not known to be bad: may be repaired too
    let mut u = rescue_unit(&ours);
    u.unreadable.insert(1);
    let r = write_rescue(&u, &prepared(&vendor, &vendor), None);
    assert_eq!(r.result.as_ref().unwrap().records, want);
    // a valid record 1 is not touched
    let u = rescue_unit(&ours);
    let m = write_rescue(&u, &prepared(&one, &ours), None).refused(&u);
    assert!(
        m.contains("record 1 is valid and stays the way back"),
        "{m}"
    );
}

/// Record 0 alone on a rescue unit, and the rows of the table that allow nothing or need record 0.
// TRLC-LINKS: REQ-SDK-057, REQ-SDK-507, REQ-SDK-511
#[test]
fn a_rescue_unit_and_record_0() {
    let vendor = synth_package(V380, 7);
    let ours = with_our_record0(&vendor);
    let r0 = subset(&vendor, &[0]);
    let r = write_rescue(&rescue_unit(&ours), &prepared(&r0, &ours), None);
    assert_eq!(r.result.as_ref().unwrap().records, [0]);
    assert!(r.unit.reset_requested && holds(&r.unit, &vendor));
    // both unreadable: nothing is written, not even 2-15
    let mut u = rescue_unit(&ours);
    u.unreadable.extend([0, 1]);
    let ready = prepared(&vendor, &vendor);
    let m = write_rescue(&u, &ready, None).refused(&u);
    assert!(m.contains(hxupdate::recovery::NEITHER_READABLE), "{m}");
    u.unlock_waiting = true;
    let r = write_rescue(&u, &ready, None);
    assert_eq!(r.result.as_ref().unwrap().records[14..], [0, 1]);
    // interrupted after the open of record 0, still the same session of the rescue image
    let mut u = rescue_unit(&ours);
    damage(&mut u, 0);
    let r = write_rescue(&u, &ready, None);
    assert_eq!(r.result.as_ref().unwrap().records[14..], [0, 1]);
    // ... and a package that would leave it so is refused
    let data: Vec<u32> = (2..16).collect();
    let part = subset(&vendor, &data);
    let o = Options {
        end: true,
        rescue_unit: true,
        ..Options::default()
    };
    let no_baseline = Prepared::new(&part, &Guesses::default()).unwrap();
    let r = write_with(&u, &no_baseline, (Fault::None, None), &o);
    assert!(r.refused(&u).contains("no complete baseline"));
    // host records that are not to be sent cannot be judged here
    let u = rescue_unit(&ours);
    let m = write_with(&u, &ready, (Fault::None, None), &o).refused(&u);
    assert!(m.contains("cannot be compared"), "{m}");
}

/// The unit's reasons in plain words, and nothing written: no proven addressing refuses the data
/// records too; a second session is told to wait.
// TRLC-LINKS: REQ-SDK-057, REQ-SDK-502, REQ-SDK-511
#[test]
fn a_rescue_unit_that_refuses() {
    let vendor = synth_package(V380, 7);
    let ready = prepared(&vendor, &vendor);
    let mut u = rescue_unit(&with_our_record0(&vendor));
    u.addressing_unproven = true;
    let m = write_rescue(&u, &ready, None).refused(&u);
    assert!(
        m.contains("did not find the partitions") && m.contains("(4)"),
        "{m}"
    );
    assert!(m.contains("Keep the unit switched on"), "{m}");
    assert!(!m.contains("power-cycle"), "{m}");
    let mut t = Loopback::new(SimDevice::new(u));
    t.dev.in_use = true;
    let opts = SessionOpts {
        access: Access::ReadWrite,
        log: Log::memory(),
    };
    let e = Session::connect(&mut t, Guesses::default(), opts);
    let e = e.err().unwrap().to_string();
    assert!(
        e.contains("one update session at a time") && e.contains("wait 5 s"),
        "{e}"
    );
    assert!(t.dev.unit.handled.is_empty());
}

/// Record 0 turns bad on the card before the end command: not a success and not a lost
/// connection, also if the rescue image finds it only at cmd 10.
// TRLC-LINKS: REQ-SDK-510, REQ-SDK-057
#[test]
fn a_rescue_unit_that_stays() {
    let vendor = synth_package(V380, 7);
    let u = rescue_unit(&with_our_record0(&vendor));
    // a device update sends no cmd 10: record 0 is asked for all the same
    for (at_end, end) in [(false, false), (false, true), (true, true)] {
        let (r, handled) = with_record_0_lost(&u, &prepared(&vendor, &vendor), (at_end, end));
        let e = r.unwrap_err();
        assert!(
            matches!(&e, Error::Refused(m) if m.contains("record 0 is not valid")),
            "{e}"
        );
        assert!(e.to_string().contains("not a lost connection"), "{e}");
        assert_eq!(handled.contains(&CMD_END), at_end);
    }
}

/// The whole update, with record 0's contents spoiled after the last finish, or only when cmd 10
/// is on its way.
fn with_record_0_lost(
    u: &Unit,
    ready: &Prepared<'_>,
    (at_end, end): (bool, bool),
) -> (Result<Written, Error>, Vec<u8>) {
    struct Spoil {
        inner: Loopback,
        at_end: bool,
    }
    impl Transport for Spoil {
        fn target(&self) -> Target {
            Target::Device
        }
        fn may_write(&self) -> bool {
            true
        }
        fn send(&mut self, t: &[u8]) -> Result<(), TransportError> {
            let end = t.windows(4).any(|w| w == [0xaa, 0, 0, CMD_END]);
            let u = &mut self.inner.dev.unit;
            let done = u.handled.iter().filter(|c| **c == CMD_FINISH).count() == 16;
            // after the confirmation of the last record, i.e. with the next cmd 4 or cmd 10
            let confirmed = done && u.handled.last() == Some(&CMD_PARTITION_INFO);
            if if self.at_end { end } else { confirmed } {
                damage(u, 0);
            }
            self.inner.send(t)
        }
        fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
            self.inner.recv()
        }
    }
    let mut t = Spoil {
        inner: Loopback::new(SimDevice::new(u.clone())),
        at_end,
    };
    let opts = SessionOpts {
        access: Access::ReadWrite,
        log: Log::memory(),
    };
    let o = Options {
        end,
        host: HostRecords::Write,
        rescue_unit: true,
        ..Options::default()
    };
    let mut s = Session::connect(&mut t, Guesses::default(), opts).unwrap();
    let r = client::update_prepared(&mut s, ready, &o);
    drop(s);
    (r, t.inner.dev.unit.handled.clone())
}

/// Every request on a host copy may make the rescue image read both copies whole: cmds 4, 5 and
/// 6 get the time for it. The limits for a vendor unit stay.
// TRLC-LINKS: REQ-SDK-504
#[test]
fn time_limits_on_a_rescue_unit() {
    let vendor = synth_package(V380, 7);
    let ready = prepared(&vendor, &vendor);
    let rescue = write_rescue(&rescue_unit(&with_our_record0(&vendor)), &ready, None);
    let o = Options {
        end: true,
        host: HostRecords::Write,
        ..Options::default()
    };
    let usual = write_with(&holding(&vendor), &ready, (Fault::None, None), &o);
    // the applied limit after each `> cmd N` line
    let limits = |r: &Run, cmd: &str| -> Vec<f64> {
        let l: Vec<&str> = r.log.iter().map(|l| l.trim()).collect();
        l.windows(2)
            .filter(|w| w[0].starts_with(&format!("> cmd {cmd} ")))
            .map(|w| match w[1].strip_prefix("reply timeout ") {
                Some(t) => t.trim_end_matches(" s").parse().unwrap(),
                None => 30.0,
            })
            .collect()
    };
    let both = 2.0 * f64::from(0x4001 * 512) * 2.1 * 3.0 / 1e6;
    let long = |v: &[f64]| v.iter().filter(|t| (**t - both).abs() < 0.01).count();
    // begin 2, before each host copy and after it, and before cmd 10
    assert!(
        long(&limits(&rescue, "4")) >= 7,
        "{:?}",
        limits(&rescue, "4")
    );
    assert_eq!(long(&limits(&rescue, "5")), 2);
    assert_eq!(long(&limits(&rescue, "6")), 2);
    for cmd in ["4", "5", "6"] {
        assert_eq!(long(&limits(&usual, cmd)), 0, "cmd {cmd}");
    }
    assert!(limits(&usual, "6").iter().all(|t| *t == 30.0));
}

/// Stop requests on a rescue unit: between any two records, host copies included.
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-511
#[test]
fn a_stop_request_on_a_rescue_unit() {
    let vendor = synth_package(V380, 7);
    let u = rescue_unit(&with_our_record0(&vendor));
    let ready = prepared(&vendor, &vendor);
    for (at, left) in [
        (3, "records [5, "),
        (15, "records [1] were not"),
        (16, "only the end"),
    ] {
        let r = write_rescue(&u, &ready, Some((CMD_SELECT, at)));
        let e = r.result.as_ref().unwrap_err();
        assert!(matches!(e, Error::Stopped(m) if m.contains(left)), "{e}");
        assert_eq!((r.sent(CMD_FINISH), r.sent(CMD_END)), (at, 0));
        assert!(!r.logged("update: complete"));
    }
    let r = write_rescue(&u, &ready, Some((CMD_BEGIN, 1)));
    assert!(matches!(&r.result, Err(Error::Stopped(m)) if m.starts_with("nothing was written")));
}

/// A run that would write no record never ends as a success, and is refused before cmd 1.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-511
#[test]
fn a_run_that_writes_nothing_is_no_success() {
    let vendor = synth_package(V380, 7);
    let u = holding(&vendor);
    for idx in [&[0][..], &[1], &[0, 1], &[]] {
        let pkg = subset(&vendor, idx);
        let r = write(&u, &prepared(&pkg, &vendor), (Fault::None, None));
        assert!(r.refused(&u).contains("nothing would be written"));
        assert!(r.unit.handled.is_empty() && r.logged("closed by both sides"));
        assert!(!r.logged("update: complete"));
    }
}

/// Every power cut of the three forms a rescue unit takes. After a cut that leaves record 0 open the
/// vendor firmware starts from record 1, and the same package still completes.
// TRLC-LINKS: REQ-SDK-512
#[test]
fn power_cuts_on_a_rescue_unit() {
    use hxupdate::sweep::{sweep, Client, Sweep};
    let vendor = synth_package(V380, 7);
    let ours = with_our_record0(&vendor);
    let g = Guesses::default();
    for idx in [(0..16).collect::<Vec<u32>>(), vec![0], vec![1]] {
        let pkg = subset(&vendor, &idx);
        let run = |loader| {
            sweep(&Sweep {
                baseline: &ours,
                pkg: &pkg,
                loader,
                client: Client {
                    g: &g,
                    send_host: true,
                },
                rescue: true,
                inside: 1500,
            })
        };
        let rep = run(LoaderPolicy::FallbackHeader);
        let bad = (rep.bricks(), rep.failures(), &rep.violations);
        assert!(rep.ok() && !rep.results.is_empty(), "{idx:?}: {bad:?}");
        assert_eq!(rep.records.len(), idx.len());
        // the window in which only a loader that falls back helps: record 0 open
        let window = !run(LoaderPolicy::Record0Only).bricks().is_empty();
        assert_eq!(window, idx.contains(&0), "{idx:?}");
    }
}
