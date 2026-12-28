// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The client against the in-process reference unit: full update, read-only inspect, and
//! power cuts at every request and inside every chunk.

use hxupdate::client::{self, Access, HostRecords, Log, Options, Session, SessionOpts};
use hxupdate::proto::{Guesses, Request};
use hxupdate::simdev::SimDevice;
use hxupdate::sweep::{self, holds, run_update};
use hxupdate::testpkg::synth_package;
use hxupdate::transport::Loopback;
use hxupdate::unit::{Boot, Cut, LoaderPolicy, Unit};

const OLD: u32 = 0x0380_0000;
const NEW: u32 = 0x0381_0000;

fn dev(loader: LoaderPolicy) -> SimDevice {
    let mut u = Unit::new(loader);
    u.install(&synth_package(OLD, 7));
    SimDevice::new(u)
}

/// The power-cut sweep from `base` to `pkg` (1000 bytes of a chunk written before an
/// inside-chunk cut).
fn sweep_of(
    (base, pkg): (&hxpkg::Package, &hxpkg::Package),
    loader: LoaderPolicy,
    (g, send_host): (&Guesses, bool),
) -> sweep::Report {
    sweep::sweep(&sweep::Sweep {
        baseline: base,
        pkg,
        loader,
        client: sweep::Client { g, send_host },
        rescue: false,
        inside: 1000,
    })
}

// TRLC-LINKS: REQ-SDK-508, REQ-SDK-055
#[test]
fn full_update_writes_every_record_and_logs() {
    let pkg = synth_package(NEW, 7);
    let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadWrite,
            log: Log::memory(),
        },
    )
    .unwrap();
    let w = client::update(
        &mut s,
        &pkg,
        &Options {
            end: true,
            progress: None,
            send_progress: false,
            sim_fast: false,
            host: HostRecords::Write,
            rescue_unit: false,
            record0_first: false,
        },
    )
    .unwrap();
    assert_eq!(w.records.len(), 16);
    assert_eq!(&w.records[14..], &[1, 0], "host copies last, twin first");
    check_full_log(&s.into_log());
    assert!(t.dev.unit.reset_requested && t.dev.unit.powered_off);
    assert!(
        t.dev.unit.violations.is_empty(),
        "{:?}",
        t.dev.unit.violations
    );
    assert_eq!(t.dev.unit.boot(), Boot::Normal { host: 0 });
    assert!(holds(&t.dev.unit, &pkg));
}

/// Every chunk request is logged, with more than 50 requests in all.
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-055
fn check_full_log(log: &Log) {
    assert!(log.lines.iter().any(|l| l.contains("cmd 7 chunk")));
    assert!(log.lines.iter().filter(|l| l.starts_with("> ")).count() > 50);
}

// TRLC-LINKS: REQ-SDK-505, REQ-SDK-051
#[test]
fn inspect_is_read_only() {
    let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
    let before = t.dev.unit.emmc.clone();
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::memory(),
        },
    )
    .unwrap();
    let info = client::inspect(&mut s).unwrap();
    assert!(info.mismatches().is_empty(), "{:?}", info.mismatches());
    // hxupdate asks cmd 4 only once an update has begun: not part of a read-only session
    assert!(info.partition(5).is_none());
    for q in [
        Request::PartitionInfo { index: 5 },
        Request::Begin,
        Request::Open,
        Request::Abort,
        Request::Finish,
        Request::End { flag: 0, extra: 0 },
    ] {
        assert!(matches!(s.call(&q), Err(client::Error::Safety(_))), "{q:?}");
    }
    assert!(client::update(&mut s, &synth_package(NEW, 7), &Options::default()).is_err());
    drop(s);
    assert_eq!(t.dev.unit.emmc, before, "nothing written");
    assert!(t.dev.unit.handled.iter().all(|c| [1, 3].contains(c)));
}

// TRLC-LINKS: REQ-SDK-512, REQ-SDK-057
#[test]
fn power_cut_sweep_fallback_loader_never_bricks() {
    let base = synth_package(OLD, 7);
    let pkg = synth_package(NEW, 7);
    // 1024-word chunks: more cut points inside chunks than the 4096-word default
    let dense = Guesses {
        chunk_words: 1024,
        ..Guesses::default()
    };
    let rep = sweep_of((&base, &pkg), LoaderPolicy::FallbackHeader, (&dense, true));
    assert!(
        rep.chunks > 30 && rep.requests > rep.chunks,
        "{} {}",
        rep.requests,
        rep.chunks
    );
    assert_eq!(rep.results.len() as u64, rep.requests + rep.chunks);
    assert!(
        rep.ok(),
        "bricks {:?} failures {:?} violations {:?}",
        rep.bricks(),
        &rep.failures()[..rep.failures().len().min(3)],
        rep.violations
    );
    // Some cuts must have left the unit in update mode (the partition being written).
    assert!(rep
        .results
        .iter()
        .any(|r| matches!(r.boot, Boot::UpdateMode { .. })));
}

// TRLC-LINKS: REQ-SDK-512, REQ-SDK-057
#[test]
fn power_cut_sweep_record0_only_loader_shows_the_r1_window() {
    // Pessimistic loader: only record 0. A cut while record 0 is open leaves no host copy
    // the loader accepts. Everything else stays recoverable.
    let base = synth_package(OLD, 7);
    let pkg = synth_package(NEW, 7);
    let rep = sweep_of(
        (&base, &pkg),
        LoaderPolicy::Record0Only,
        (&Guesses::default(), true),
    );
    let bricks = rep.bricks();
    assert!(!bricks.is_empty());
    assert!(rep.failures().is_empty());
    // All bricks are in the last record written (record 0): the window is its write only.
    let n_chunks_r0 = hxupdate::proto::chunks(
        pkg.archive.record(0).unwrap(),
        Guesses::default().chunk_words,
    )
    .len() as u64;
    for b in &bricks {
        match b.cut {
            Cut::InsideChunk(c, _) => assert!(c >= rep.chunks - n_chunks_r0, "{b:?}"),
            Cut::BeforeRequest(k) => assert!(k + 3 + n_chunks_r0 + 1 >= rep.requests, "{b:?}"),
        }
    }
}

// TRLC-LINKS: REQ-SDK-053
#[test]
fn panel_image_with_protection_word_loops_the_unit() {
    // What the lint prevents: a record 3 whose version differs and which the panel's
    // bootloader would not take leaves the unit in the reflash loop.
    let base = synth_package(OLD, 7);
    let mut pkg = synth_package(NEW, 8);
    let r3 = pkg.archive.record_mut(3).unwrap();
    r3.image[16 + 0x2FC..16 + 0x300].copy_from_slice(&0x8765_4321u32.to_le_bytes());
    r3.refresh().unwrap();
    pkg.commit();
    let lint = hxpkg::lint::lint(
        &pkg,
        &hxpkg::lint::Context {
            unit_panel_version: Some(7),
            baseline: Some(&base),
            ..Default::default()
        },
    );
    assert!(lint.has_errors());
    let (mut d, res) = run_update(dev(LoaderPolicy::FallbackHeader), &pkg, &Guesses::default());
    assert!(res.is_ok());
    assert_eq!(d.unit.boot(), Boot::PanelLoop);
}

// TRLC-LINKS: REQ-SDK-513
#[test]
fn oversize_record_is_a_violation() {
    // An image larger than its partition: the lint refuses it; if sent anyway the model
    // reports writes beyond the partition.
    let mut pkg = synth_package(NEW, 7);
    let big = hxpkg::Record::new(
        hxpkg::RecordHead {
            index: 6,
            version: NEW,
            kind: 6,
        },
        vec![1; 0x21 * 512],
    )
    .unwrap();
    pkg.archive.records[6] = big;
    pkg.commit();
    assert!(hxpkg::lint::lint(&pkg, &Default::default())
        .findings
        .iter()
        .any(|f| f.rule == hxpkg::lint::Rule::Size));
    let (d, _) = run_update(dev(LoaderPolicy::FallbackHeader), &pkg, &Guesses::default());
    assert!(
        d.unit.violations.iter().any(|v| v.contains("record 6")),
        "{:?}",
        d.unit.violations
    );
}

// TRLC-LINKS: REQ-SDK-512, REQ-SDK-057
#[test]
fn cut_then_resume_from_update_mode() {
    let pkg = synth_package(NEW, 7);
    let mut d = dev(LoaderPolicy::FallbackHeader);
    d.unit.cut = Some(Cut::InsideChunk(5, 100));
    let (mut d, res) = run_update(d, &pkg, &Guesses::default());
    assert!(matches!(res, Err(client::Error::Transport(_))), "{res:?}");
    let b = d.unit.boot();
    let Boot::UpdateMode { invalid, .. } = b else {
        panic!("{b:?}")
    };
    // The partition being written is invalid; those already rewritten differ in version
    // from partition 0 until it is rewritten too.
    assert!(!invalid.is_empty() && invalid.len() < 15, "{invalid:?}");
    d.reset_link();
    let mut t = Loopback::new(d);
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::default(),
        },
    )
    .unwrap();
    client::inspect(&mut s).unwrap();
    assert!(s.close_wait(), "the session closes with a handshake");
    drop(s);
    let (mut d, res) = run_update(t.dev, &pkg, &Guesses::default());
    res.unwrap();
    assert_eq!(d.unit.boot(), Boot::Normal { host: 0 });
}

/// The other order of the host copies, for the simulator: record 0 before record 1, after the same data
/// records. A unit with a damaged copy keeps the client's own order.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
#[test]
fn record_0_first_is_the_other_order_of_two_valid_copies() {
    let pkg = synth_package(NEW, 7);
    let order = |mut d: SimDevice, record0_first: bool| {
        d.unit.violations.clear();
        let mut t = Loopback::new(d);
        let opts = SessionOpts {
            access: Access::ReadWrite,
            log: Log::memory(),
        };
        let mut s = Session::connect(&mut t, Guesses::default(), opts).unwrap();
        let o = Options {
            end: true,
            host: HostRecords::Write,
            record0_first,
            ..Options::default()
        };
        let w = client::update(&mut s, &pkg, &o).unwrap();
        drop(s);
        assert!(
            t.dev.unit.violations.is_empty(),
            "{:?}",
            t.dev.unit.violations
        );
        w.records
    };
    let valid = || dev(LoaderPolicy::FallbackHeader);
    let (usual, other) = (order(valid(), false), order(valid(), true));
    assert_eq!((&usual[14..], &other[14..]), (&[1, 0][..], &[0, 1][..]));
    assert_eq!(usual[..14], other[..14]);
    let mut damaged = valid();
    let header = hxpkg::partition::MAP[0].header_lba * 512;
    damaged.unit.emmc.write(header, &[0; 16]);
    assert_eq!(&order(damaged, true)[14..], &[0, 1]);
    let mut damaged = valid();
    let header = hxpkg::partition::MAP[1].header_lba * 512;
    damaged.unit.emmc.write(header, &[0; 16]);
    assert_eq!(&order(damaged, true)[14..], &[1, 0]);
}

// TRLC-LINKS: REQ-SDK-503
#[test]
fn no_progress_command_by_default() {
    let pkg = synth_package(NEW, 7);
    let (mut d, res) = run_update(dev(LoaderPolicy::FallbackHeader), &pkg, &Guesses::default());
    res.unwrap();
    assert_eq!(d.unit.boot(), Boot::Normal { host: 0 });
    assert!(!d.unit.handled.contains(&13));
}

mod spec_08_7_4 {
    use hxpkg::partition::MAP;
    use hxupdate::proto::*;
    use hxupdate::testpkg::synth_package;
    use hxupdate::unit::{LoaderPolicy, Unit};

    fn unit() -> (Unit, hxpkg::Package) {
        let mut u = Unit::new(LoaderPolicy::FallbackHeader);
        let p = synth_package(0x0380_0000, 7);
        u.install(&p);
        (u, p)
    }

    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn twin_rule_only_when_selected_copy_valid() {
        let (mut u, p) = unit();
        u.handle(&Request::Begin);
        u.handle(&Request::Select(Descriptor::from_record(
            p.archive.record(0).unwrap(),
        )));
        u.handle(&Request::Open); // record 0 now invalid
        u.handle(&Request::Abort);
        u.handle(&Request::Begin);
        // record 1 valid, record 0 invalid: refused
        let d1 = Descriptor::from_record(p.archive.record(1).unwrap());
        assert_eq!(
            u.handle(&Request::Select(d1)).reply,
            Some(Reply::SelectRefused(0xffff_ffff))
        );
        // both invalid: allowed. Make 1 invalid through a raw header write.
        u.emmc.write(MAP[1].header_lba * 512, &[0; 16]);
        assert_eq!(
            u.handle(&Request::Select(d1)).reply,
            Some(Reply::SelectOk(SELECT_TABLE))
        );
    }

    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn open_without_select_opens_partition_0_and_abort_returns_to_idle() {
        let (mut u, _) = unit();
        u.handle(&Request::Begin);
        assert_eq!(u.handle(&Request::Open).reply, Some(Reply::Open(0)));
        assert!(!u.header(&MAP[0]).valid_for(&MAP[0]));
        assert_eq!(u.handle(&Request::Abort).reply, None);
        // idle again: cmd 5 and cmd 10 end the session
        let r = u.handle(&Request::End { flag: 0, extra: 0 });
        assert!(r.end && r.reply.is_none());
    }

    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn select_unknown_index_gets_no_reply_and_session_goes_on() {
        let (mut u, _) = unit();
        u.handle(&Request::Begin);
        let r = u.handle(&Request::Select(Descriptor([99, 0, 8, 0, 0, 0, 0])));
        assert_eq!((r.reply, r.end), (None, false));
        let r = u.handle(&Request::PartitionInfo { index: 99 });
        assert!(r.end && r.reply.is_none());
    }

    // TRLC-LINKS: REQ-SDK-513, REQ-SDK-509
    #[test]
    fn wrong_chunk_number_leaves_words_in_the_stream() {
        use hxupdate::client::{self, Access, Log, Session, SessionOpts};
        use hxupdate::simdev::SimDevice;
        use hxupdate::transport::Loopback;
        // A client that numbers chunks from 1 instead of 0 gets the wrong-number status and
        // must treat the session as dead; the unit keeps the partition invalid.
        let (u, p) = unit();
        let mut t = Loopback::new(SimDevice::new(u));
        let mut s = Session::connect(
            &mut t,
            Guesses::default(),
            SessionOpts {
                access: Access::ReadWrite,
                log: Log::default(),
            },
        )
        .unwrap();
        client::inspect(&mut s).unwrap();
        s.call(&Request::Begin).unwrap();
        let r = p.archive.record(4).unwrap();
        s.call(&Request::Select(Descriptor::from_record(r)))
            .unwrap();
        s.call(&Request::Open).unwrap();
        let mut c = chunks(r, 64);
        if let Request::Chunk { number, .. } = &mut c[0] {
            *number = 1;
        }
        assert_eq!(s.call(&c[0]).unwrap(), Some(Reply::Chunk(ST_BAD_SEQUENCE)));
        // The rest of that chunk is now read by the unit as requests; its first word (n = 64)
        // is an unknown command, which ends the session on the unit's side.
        drop(s);
        let p4 = hxpkg::partition::for_record(4).unwrap();
        assert!(
            !t.dev.unit.header(p4).valid_for(p4),
            "partition stays invalid"
        );
        assert_eq!(
            t.dev.unit.handled.last(),
            Some(&0),
            "word n taken as command 0"
        );
    }
}

// TRLC-LINKS: REQ-SDK-509
#[test]
fn client_stops_after_wrong_chunk_number() {
    // Through the client: a unit that says "wrong number" makes the session dead.
    let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadWrite,
            log: Log::default(),
        },
    )
    .unwrap();
    client::inspect(&mut s).unwrap();
    s.call(&Request::Begin).unwrap();
    let pkg = synth_package(NEW, 7);
    let r = pkg.archive.record(5).unwrap();
    s.call(&Request::Select(hxupdate::proto::Descriptor::from_record(
        r,
    )))
    .unwrap();
    s.call(&Request::Open).unwrap();
    // Skip chunk 0: the unit answers chunk 1 with the wrong-number status.
    let c = hxupdate::proto::chunks(r, 64);
    assert_eq!(
        s.call(&c[1]).unwrap(),
        Some(hxupdate::proto::Reply::Chunk(
            hxupdate::proto::ST_BAD_SEQUENCE
        ))
    );
}

// TRLC-LINKS: REQ-SDK-513, REQ-SDK-050
#[test]
fn development_package_runs_through_the_reference_unit() {
    use hxpkg::devpkg::{build, Images};
    use hxpkg::images::synth;
    let host = synth::host_image(0x800);
    let panel = synth::panel_image(7);
    let dsp = vec![0x5a; 256];
    let (pkg, _) = build(
        0x0001_0000,
        &Images {
            host: &host,
            dsp: &dsp,
            panel: &panel,
        },
    )
    .unwrap();
    let (mut d, res) = run_update(dev(LoaderPolicy::FallbackHeader), &pkg, &Guesses::default());
    res.unwrap();
    assert_eq!(d.unit.boot(), Boot::Normal { host: 0 });
    assert!(holds(&d.unit, &pkg));
}

// TRLC-LINKS: REQ-SDK-503
#[test]
fn client_refuses_descriptor_n_below_0x80() {
    // A record whose word count was damaged to N < 4: the client must refuse before cmd 5.
    let mut pkg = synth_package(NEW, 7);
    pkg.archive.records[6].word_count = 2;
    pkg.commit();
    let (d, res) = run_update(dev(LoaderPolicy::FallbackHeader), &pkg, &Guesses::default());
    match res {
        Err(client::Error::Safety(m)) => {
            assert!(m.contains("record 6") && m.contains("0x80"), "{m}")
        }
        other => panic!("{other:?}"),
    }
    let p6 = hxpkg::partition::for_record(6).unwrap();
    assert!(d.unit.header(p6).valid_for(p6), "record 6 untouched");
    // N = 0x7f with a matching size cannot exist (size would be negative): N >= 0x80 always
    // holds for a record built by hxpkg.
    assert!(pkg
        .archive
        .records
        .iter()
        .filter(|r| r.index != 6)
        .all(|r| r.word_count >= 0x80));
}

// TRLC-LINKS: REQ-SDK-513
#[test]
fn unit_finish_with_n_below_4_hangs_and_leaves_header_zero() {
    use hxupdate::proto::{Descriptor, Request};
    let mut u = Unit::new(LoaderPolicy::FallbackHeader);
    u.install(&synth_package(OLD, 7));
    u.handle(&Request::Begin);
    u.handle(&Request::Select(Descriptor([4, 0, 2, 0, 0, 0, 0])));
    u.handle(&Request::Open);
    let r = u.handle(&Request::Finish);
    assert_eq!(
        (r.reply, r.end),
        (None, false),
        "no reply: the finish hangs"
    );
    let p4 = hxpkg::partition::for_record(4).unwrap();
    assert!(!u.header(p4).valid_for(p4));
    assert!(u.violations.iter().any(|v| v.contains("N = 2")));
}

// TRLC-LINKS: REQ-SDK-508, REQ-SDK-057
#[test]
fn default_sequence_queries_cmd4_once_and_around_host_copies_only() {
    use hxupdate::proto::{CMD_PARTITION_INFO, CMD_SELECT};
    let pkg = synth_package(NEW, 7);
    let count = |fast: bool| {
        let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
        let mut s = Session::connect(
            &mut t,
            Guesses::default(),
            SessionOpts {
                access: Access::ReadWrite,
                log: Log::memory(),
            },
        )
        .unwrap();
        let o = Options {
            end: false,
            progress: None,
            send_progress: false,
            sim_fast: fast,
            host: HostRecords::Write,
            rescue_unit: false,
            record0_first: false,
        };
        client::update(&mut s, &pkg, &o).unwrap();
        let log = s.into_log();
        assert!(log.lines.iter().any(|l| l
            == if fast {
                "sequence: sim-fast"
            } else {
                "sequence: spec3"
            }));
        let h = &t.dev.unit.handled;
        // 16 cmd 4 in the query after cmd 2 (the sequence of the maker's update program); none
        // between data records; our own check before and after each host copy (2 x 2)
        let c4 = h.iter().filter(|c| **c == CMD_PARTITION_INFO).count();
        (c4, h.iter().filter(|c| **c == CMD_SELECT).count())
    };
    assert_eq!(count(false), (20, 16));
    assert_eq!(count(true), (16, 16));
}

/// Our own package: the unit's host records 0/1 (with its update mode) unchanged, our own
/// application records in 2–15, same version as the unit.
fn own_package() -> hxpkg::Package {
    let base = synth_package(OLD, 7);
    let mut p = base.clone();
    for i in 2..16 {
        if i == 3 {
            continue;
        }
        let r = p.archive.record_mut(i).unwrap();
        for b in r.image.iter_mut() {
            *b ^= 0x5a;
        }
        r.refresh().unwrap();
    }
    p.commit();
    p
}

/// The 14 application records selected, the unit starts normally and holds `pkg`.
// TRLC-LINKS: REQ-SDK-050
fn check_own_package_written(d: &SimDevice, pkg: &hxpkg::Package) {
    use hxupdate::proto::CMD_SELECT;
    assert_eq!(
        d.unit.handled.iter().filter(|c| **c == CMD_SELECT).count(),
        14
    );
    let mut u = d.unit.clone();
    assert_eq!(u.boot(), Boot::Normal { host: 0 });
    assert!(holds(&u, pkg));
}

// TRLC-LINKS: REQ-SDK-507, REQ-SDK-511
#[test]
fn host_records_not_sent_by_default_and_refused_on_version_mismatch() {
    // own package with the unit's host records: written without touching 0/1
    let pkg = own_package();
    let (d, res) = sweep::run_update_with(
        dev(LoaderPolicy::FallbackHeader),
        &pkg,
        sweep::Client {
            g: &Guesses::default(),
            send_host: false,
        },
    );
    let w = res.unwrap();
    assert!(
        !w.records.contains(&0) && !w.records.contains(&1),
        "{:?}",
        w.records
    );
    // said explicitly, for the console and the log
    assert_eq!(
        w.host_note.as_deref(),
        Some(
            "records 0/1: not written; the unit reports its copies valid at the package's version \
             (it does not report their contents)"
        )
    );
    check_own_package_written(&d, &pkg);
    // a package whose host records carry another version: refused before anything is written
    let other = synth_package(NEW, 7);
    let (d, res) = sweep::run_update_with(
        dev(LoaderPolicy::FallbackHeader),
        &other,
        sweep::Client {
            g: &Guesses::default(),
            send_host: false,
        },
    );
    assert!(
        matches!(res, Err(client::Error::Safety(ref m)) if m.contains("not sent")),
        "{res:?}"
    );
    // checked after cmd 2 (hxupdate asks cmd 4 only once an update has begun); nothing opened, no cmd 10
    use hxupdate::proto::{CMD_BEGIN, CMD_END, CMD_OPEN};
    assert!(d.unit.handled.contains(&CMD_BEGIN));
    assert!(!d.unit.handled.contains(&CMD_OPEN) && !d.unit.handled.contains(&CMD_END));
}

// TRLC-LINKS: REQ-SDK-057, REQ-SDK-512
#[test]
fn power_cut_in_own_application_record_keeps_update_mode_reachable() {
    // Cuts before every request and inside every chunk while our own application records are
    // written: the unit's host copies are never touched, so every start reaches update mode
    // (or normal operation) and the update can be run again.
    let base = synth_package(OLD, 7);
    let pkg = own_package();
    // 1024-word chunks: more cut points inside chunks than the 4096-word default
    let dense = Guesses {
        chunk_words: 1024,
        ..Guesses::default()
    };
    let rep = sweep_of((&base, &pkg), LoaderPolicy::Record0Only, (&dense, false));
    assert!(rep.chunks > 20, "{}", rep.chunks);
    assert!(
        rep.ok(),
        "bricks {:?} failures {:?} violations {:?}",
        rep.bricks(),
        rep.failures(),
        rep.violations
    );
    assert!(rep
        .results
        .iter()
        .any(|r| matches!(r.boot, Boot::UpdateMode { .. })));
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn sim_cut_points_stop_the_client_where_the_plan_says() {
    use hxupdate::client::SimCut;
    use hxupdate::proto::{CMD_ABORT, CMD_CHUNK, CMD_OPEN, CMD_SELECT};
    let pkg = own_package();
    let run = |cut: SimCut| {
        let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
        let mut s = Session::connect(
            &mut t,
            Guesses::default(),
            SessionOpts {
                access: Access::ReadWrite,
                log: Log::memory(),
            },
        )
        .unwrap();
        s.sim_cut = Some(cut.clone());
        let o = Options {
            end: true,
            progress: None,
            send_progress: false,
            sim_fast: false,
            host: HostRecords::Keep,
            rescue_unit: false,
            record0_first: false,
        };
        let r = client::update(&mut s, &pkg, &o);
        assert_eq!(r, Err(client::Error::SimCut(cut.desc())));
        t.dev.unit.handled.clone()
    };
    // before the first cmd 6: select done, open not sent
    let h = run(SimCut::BeforeCmd(CMD_OPEN));
    assert_eq!(h.last(), Some(&CMD_SELECT));
    // inside chunk 0 of record 2: the unit got half a request, so it handled no chunk
    let h = run(SimCut::Inside(2, 0));
    assert_eq!(h.last(), Some(&CMD_OPEN));
    assert!(!h.contains(&CMD_CHUNK));
    // abort case: three failing tries of chunk 0, then stop before cmd 8
    let h = run(SimCut::Abort(2, 0));
    assert_eq!(h.iter().filter(|c| **c == CMD_CHUNK).count(), 3);
    assert!(!h.contains(&CMD_ABORT));
    // the plan's descriptors all parse
    for d in hxupdate::gate::cut_plan(&pkg, false) {
        assert_eq!(SimCut::parse(&d).map(|c| c.desc()), Some(d.clone()), "{d}");
    }
}

// TRLC-LINKS: REQ-SDK-506, REQ-SDK-055
#[test]
fn full_inspection_by_default_reduced_only_on_request() {
    // a subset package: record 5 only, at the unit's version
    let full = synth_package(OLD, 7);
    let rec = full.archive.record(5).unwrap().clone();
    let pkg = hxpkg::Package::new(hxpkg::archive::Archive::new(vec![rec]));
    let run = |reduced: bool| {
        let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
        let mut s = Session::connect(
            &mut t,
            Guesses::default(),
            SessionOpts {
                access: Access::ReadWrite,
                log: Log::memory(),
            },
        )
        .unwrap();
        s.reduced_inspect = reduced;
        let o = Options {
            end: false,
            progress: None,
            send_progress: false,
            sim_fast: false,
            host: HostRecords::Keep,
            rescue_unit: false,
            record0_first: false,
        };
        let w = client::update(&mut s, &pkg, &o).unwrap();
        assert_eq!(w.records, vec![5]);
        let log = s.into_log();
        // the cmd 4 queries between cmd 2 and the start of the write phase
        let idx: Vec<String> = log
            .lines
            .iter()
            .skip_while(|l| !l.starts_with("> cmd 2 "))
            .take_while(|l| !l.starts_with("sequence: "))
            .filter_map(|l| l.strip_prefix("> cmd 4 PartitionInfo { index: "))
            .map(|l| l.split(' ').next().unwrap().to_string())
            .collect();
        let first4 = log.lines.iter().position(|l| l.starts_with("> cmd 4 "));
        let begin = log.lines.iter().position(|l| l.starts_with("> cmd 2 "));
        assert!(begin < first4, "cmd 2 before any cmd 4");
        let mark = log
            .lines
            .iter()
            .find(|l| l.starts_with("inspect: "))
            .cloned();
        (idx, mark)
    };
    let (idx, mark) = run(false);
    assert_eq!(idx.len(), 16, "all 16 after cmd 2 by default");
    assert_eq!(mark.as_deref(), Some("inspect: full"));
    let (idx, mark) = run(true);
    assert_eq!(idx, ["0", "1", "5"]);
    assert_eq!(mark.as_deref(), Some("inspect: reduced"));
}

/// How deep the bulk IN queue must be before the unit can no longer replace an unread
/// acknowledgement: a slow host (no IN refills during OUT runs) against the reference unit,
/// with 0–3 extra acknowledgements per OUT (an early simulator showed 2 during one
/// long OUT, an artefact). The transports keep `IN_QUEUE` queued: at least twice the depth
/// needed here.
// TRLC-LINKS: REQ-SDK-500
#[test]
fn in_queue_depth_margin_against_a_slow_host() {
    use hxupdate::transport::SlowHost;
    use hxupdate::usbip_transport::IN_QUEUE;
    let pkg = synth_package(NEW, 7);
    let run = |depth: usize, extra: usize| {
        let mut t = SlowHost::new(dev(LoaderPolicy::FallbackHeader), depth, extra);
        let r = Session::connect(
            &mut t,
            Guesses::default(),
            SessionOpts {
                access: Access::ReadWrite,
                log: Log::memory(),
            },
        )
        .and_then(|mut s| {
            let o = Options {
                end: true,
                progress: None,
                send_progress: false,
                sim_fast: false,
                host: HostRecords::Write,
                rescue_unit: false,
                record0_first: false,
            };
            client::update(&mut s, &pkg, &o)
        });
        (r.is_ok(), t.replaced)
    };
    let mut needed = 0;
    let mut table = Vec::new();
    for extra in 0..=3 {
        let min = (1..=8).find(|d| run(*d, extra).0);
        table.push((extra, min));
        needed = needed.max(min.expect("some depth up to 8 works"));
    }
    eprintln!("extra acks per OUT -> smallest gap-free IN queue depth: {table:?}");
    // the observed failure: one queued IN, two extra acknowledgements
    let (ok, replaced) = run(1, 2);
    assert!(!ok && replaced > 0, "the model reproduces the gap");
    assert!(
        IN_QUEUE >= 2 * needed,
        "IN_QUEUE {IN_QUEUE} < 2 x needed depth {needed} ({table:?})"
    );
}

/// The rules of the reference unit for a session: cmd 4 only after cmd 2 (stricter than a unit: one answered
/// it before too, PROTOCOL.md §2b); and, learnt from recordings of one unit, opens only from the USB host's
/// node (0x10), a close with a handshake, and a late message for another port does not end a session.
// TRLC-LINKS: REQ-SDK-513, REQ-SDK-505
#[test]
fn session_rules_from_the_unit() {
    use hxupdate::proto::Reply;
    // cmd 4 before cmd 2: no reply from the reference unit
    let mut u = Unit::new(LoaderPolicy::FallbackHeader);
    u.install(&synth_package(OLD, 7));
    assert_eq!(u.handle(&Request::PartitionInfo { index: 0 }).reply, None);
    u.handle(&Request::Begin);
    assert!(matches!(
        u.handle(&Request::PartitionInfo { index: 0 }).reply,
        Some(Reply::PartitionInfo(_))
    ));
    // an open from another node is not answered
    let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
    let g = Guesses {
        client_port: Some(0x0180),
        ..Guesses::default()
    };
    assert!(Session::connect(
        &mut t,
        g,
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::memory()
        }
    )
    .is_err());
    // default port: on node 0x10; read-only session closes with a handshake
    let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::memory(),
        },
    )
    .unwrap();
    client::inspect(&mut s).unwrap();
    assert!(s.close_wait());
    let log = s.into_log();
    assert!(
        log.lines.iter().any(|l| l.contains("open stream 0x10")),
        "{:?}",
        log.lines.first()
    );
    assert!(log.lines.iter().any(|l| l.contains("closed by both sides")));
}

/// A transport that delivers one stale message for another port first (an earlier session's
/// late acknowledgement), then the unit's transfers.
struct Stale {
    inner: Loopback,
    stale: Option<Vec<u8>>,
}

impl hxupdate::transport::Transport for Stale {
    fn target(&self) -> hxupdate::transport::Target {
        self.inner.target()
    }
    fn send(&mut self, t: &[u8]) -> Result<(), hxupdate::transport::TransportError> {
        self.inner.send(t)
    }
    fn recv(&mut self) -> Result<Option<Vec<u8>>, hxupdate::transport::TransportError> {
        if let Some(m) = self.stale.take() {
            return Ok(Some(m));
        }
        self.inner.recv()
    }
}

/// The default service port is unit node 0x03, port 0xEF (spec 08 §6.1, §7.2).
// TRLC-LINKS: REQ-SDK-502
#[test]
fn default_service_port_is_on_the_unit_node() {
    let g = Guesses::default();
    assert_eq!(g.service_port, 0x03EF);
    assert_eq!(g.service_port >> 8, 0x03);
}

// TRLC-LINKS: REQ-SDK-500, REQ-SDK-501
#[test]
fn a_late_message_for_another_port_is_ignored() {
    use hxupdate::pipe::{Message, BULK_HS};
    // ack-only segment from the service port to an earlier session's port 0x1080
    let mut body = vec![0u8; 8];
    body[1] = 0x09;
    body[3] = 0x08;
    let m = Message::new(1, (0x03ef, 0x1080), body);
    let stale = hxupdate::pipe::pack(&[m], BULK_HS).remove(0);
    let mut t = Stale {
        inner: Loopback::new(dev(LoaderPolicy::FallbackHeader)),
        stale: Some(stale),
    };
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::memory(),
        },
    )
    .unwrap();
    client::inspect(&mut s).unwrap();
    assert_eq!(s.foreign, 1);
    s.log_anomalies();
    let log = s.into_log();
    assert!(log
        .lines
        .iter()
        .any(|l| l.contains("< ignored: message for port 0x1080")));
    assert!(log.lines.iter().any(|l| l.ends_with("foreign=1")));
}

/// The default open is 0x21 (open with keep-alive timing, as the maker's update program opens);
/// a session with it runs against the reference unit.
// TRLC-LINKS: REQ-SDK-500
#[test]
fn default_open_has_keepalive_timing() {
    use hxupdate::pipe::{F_OPEN, F_OPEN_KEEPALIVE};
    let g = Guesses::default();
    assert_eq!(g.stream.open_flags, F_OPEN | F_OPEN_KEEPALIVE);
    assert_eq!(g.stream.open_flags, 0x21);
    let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
    t.keep_trace = true;
    let mut s = Session::connect(
        &mut t,
        g,
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::memory(),
        },
    )
    .unwrap();
    client::inspect(&mut s).unwrap();
    assert!(s.close_wait());
    drop(s);
    let open = t.trace.first().map(|(_, b)| b.clone()).unwrap_or_default();
    let (msgs, _) = hxupdate::pipe::split(&open);
    let flags = msgs.first().and_then(|m| m.body.get(4 + 3)).copied();
    assert_eq!(flags, Some(0x21));
}

/// Callers can set the host's stream choices (open flags, acknowledgement base) through
/// `Guesses::stream`; the reference unit accepts them.
// TRLC-LINKS: REQ-SDK-500, REQ-SDK-502
#[test]
fn stream_choices_are_configurable() {
    let mut g = Guesses::default();
    g.stream.open_flags = 0x01;
    g.stream.ack_base = 0x1000;
    let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
    t.keep_trace = true;
    let mut s = Session::connect(
        &mut t,
        g,
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::memory(),
        },
    )
    .unwrap();
    client::inspect(&mut s).unwrap();
    assert!(s.close_wait());
    drop(s);
    // the first OUT transfer is the open: S word 0 flags 0x01, S word 1 = 0x1000
    let (out, open) = &t.trace[0];
    assert!(*out);
    let (msgs, _) = hxupdate::pipe::split(open);
    let b = &msgs[0].body;
    assert_eq!(b[4 + 3], 0x01, "flags in S word 0 bits 31..24: {b:02x?}");
    assert_eq!(u32::from_le_bytes([b[8], b[9], b[10], b[11]]), 0x1000);
}

/// Chunks of 4096 words, as the maker's update program sends them (its select reply announces
/// 0x1000 words); the reference unit takes them, and one word more ends the session.
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-503
#[test]
fn chunks_of_4096_words() {
    use hxupdate::proto::{Decoded, CMD_CHUNK, MAX_WORDS};
    // record 5 only (a large partition), 64 KiB: several 4096-word chunks
    let big = hxupdate::testpkg::synth_package_sized(OLD, 7, 0x10000);
    let rec = big.archive.record(5).unwrap().clone();
    let pkg = hxpkg::Package::new(hxpkg::archive::Archive::new(vec![rec]));
    let mut t = Loopback::new(dev(LoaderPolicy::FallbackHeader));
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadWrite,
            log: Log::memory(),
        },
    )
    .unwrap();
    let o = Options {
        end: true,
        progress: None,
        send_progress: false,
        sim_fast: false,
        host: HostRecords::Keep,
        rescue_unit: false,
        record0_first: false,
    };
    let w = client::update(&mut s, &pkg, &o).unwrap();
    assert_eq!(w.chunks, 5, "0x10000 bytes + header in 4096-word chunks");
    let log = s.into_log();
    assert!(
        log.lines
            .iter()
            .any(|l| l.contains("cmd 7 chunk #0 4096 words")),
        "4096-word chunks"
    );
    assert!(holds(&t.dev.unit, &pkg));
    // the decoder takes MAX_WORDS = 4096 words and not one more
    assert_eq!(MAX_WORDS, 4096);
    let mut b = Vec::new();
    for w in [u32::from(CMD_CHUNK) << 24 | 0xAA, 0, 0, 0, MAX_WORDS + 1] {
        b.extend(w.to_le_bytes());
    }
    assert_eq!(
        Request::decode(&b),
        Decoded::TooLong(CMD_CHUNK, MAX_WORDS + 1)
    );
}

/// The client's command sequence equals the one the maker's own update program used on one unit, by
/// USB recordings: with the package's version and all partitions valid, in normal operation, and with
/// partitions 5, 6, 7 and 15 invalid, in update mode:
/// hello, info, begin, part-info 0..15, then per record select, open, chunks, finish (the invalid
/// partitions first, then the others in index order), then end with flag 1 and extra word 0.
/// Two intended differences: records 0/1 at the unit's version are not written (the maker's program
/// rewrote them), and there is no end when a partition was invalid at the start (the maker's program
/// sent it, and the unit started; in the simulator it damaged a host copy). The fixture is the
/// command skeleton only.
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-055, REQ-SDK-518
#[test]
fn command_sequence_matches_the_recorded_update_host() {
    // two recorded unit states: all partitions valid, in normal operation (the primary
    // reference), and 5/6/7/15 invalid, in update mode
    for invalid in [vec![], vec![5u32, 6, 7, 15]] {
        check_sequence_against_the_recorded_host(&invalid);
    }
}

fn check_sequence_against_the_recorded_host(invalid: &[u32]) {
    use hxpkg::partition::{for_record, SECTOR};
    let pkg = synth_package(OLD, 7);
    let mut d = dev(LoaderPolicy::FallbackHeader);
    for i in invalid {
        let p = for_record(*i).unwrap();
        let at = p.header_lba.checked_mul(SECTOR).unwrap();
        d.unit.emmc.write(at, &[0; 16]);
    }
    let mut t = Loopback::new(d);
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadWrite,
            log: Log::memory(),
        },
    )
    .unwrap();
    let o = Options {
        end: true,
        progress: None,
        send_progress: false,
        sim_fast: false,
        host: HostRecords::Keep,
        rescue_unit: false,
        record0_first: false,
    };
    client::update(&mut s, &pkg, &o).unwrap();
    let log = s.into_log();
    // our sequence: one token per request
    let ours: Vec<String> = log
        .lines
        .iter()
        .filter_map(|l| l.strip_prefix("> cmd "))
        .map(request_token)
        .collect();
    let mut want = recorded_skeleton(&pkg, invalid);
    if !invalid.is_empty() {
        assert_eq!(want.pop().as_deref(), Some("end"));
    }
    assert_eq!(ours, want);
    let end = log.lines.iter().any(|l| l.contains("aa00000a01000000"));
    assert_eq!(end, invalid.is_empty(), "end f=1 f2=0");
}

/// The token of one logged request (`> cmd ` stripped) in the skeleton of the maker's program.
fn request_token(l: &str) -> String {
    let w: Vec<&str> = l.split_whitespace().collect();
    match w.get(1).copied() {
        Some("PartitionInfo") => {
            format!("part-info {}", w.get(4).unwrap().trim_end_matches('}'))
        }
        Some("select") => format!(
            "select {}",
            u32::from_str_radix(w.get(2).unwrap().trim_matches(|c| c == '[' || c == ','), 16)
                .unwrap()
        ),
        Some("chunk") => "chunk".into(),
        Some(n) => n.to_lowercase(),
        None => String::new(),
    }
}

/// The skeleton of the maker's program for a unit whose partitions `invalid` are invalid.
fn recorded_skeleton(pkg: &hxpkg::Package, invalid: &[u32]) -> Vec<String> {
    let mut want: Vec<String> = ["hello", "info", "begin"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    want.extend((0..16).map(|i| format!("part-info {i}")));
    let order: Vec<u32> = invalid
        .iter()
        .copied()
        .chain((2..16).filter(|i| !invalid.contains(i)))
        .collect();
    for i in order {
        want.push(format!("select {i}"));
        want.push("open".into());
        let n = hxupdate::proto::chunks(pkg.archive.record(i).unwrap(), 4096).len();
        want.extend(std::iter::repeat_n("chunk".to_string(), n));
        want.push("finish".into());
    }
    want.push("end".into());
    want
}

/// A unit that reports another partition count (15: older firmware) is refused before cmd 2,
/// and the session closes with a handshake.
// TRLC-LINKS: REQ-SDK-506, REQ-SDK-055
#[test]
fn a_15_partition_unit_is_refused_before_begin_and_the_session_closes() {
    let mut d = dev(LoaderPolicy::FallbackHeader);
    d.unit.info_override = Some(15);
    let mut t = Loopback::new(d);
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadWrite,
            log: Log::memory(),
        },
    )
    .unwrap();
    let r = client::update(&mut s, &synth_package(NEW, 7), &Options::default());
    assert!(
        matches!(r, Err(client::Error::Safety(ref m)) if m.contains("15 partitions")),
        "{r:?}"
    );
    let log = s.into_log();
    assert!(log.lines.iter().any(|l| l.contains("closed by both sides")));
    assert!(!t.dev.unit.handled.contains(&hxupdate::proto::CMD_BEGIN));
}

/// A unit that never answers: every IN poll comes back empty after `poll`, or with `chatter`
/// (a message for another host port, which is not progress for this session).
struct Silent {
    poll: std::time::Duration,
    timeout: std::time::Duration,
    sent: usize,
    chatter: Option<Vec<u8>>,
}

impl hxupdate::transport::Transport for Silent {
    fn target(&self) -> hxupdate::transport::Target {
        hxupdate::transport::Target::Model
    }
    fn reply_timeout(&self) -> std::time::Duration {
        self.timeout
    }
    fn send(&mut self, _: &[u8]) -> Result<(), hxupdate::transport::TransportError> {
        self.sent = self.sent.saturating_add(1);
        Ok(())
    }
    fn recv(&mut self) -> Result<Option<Vec<u8>>, hxupdate::transport::TransportError> {
        std::thread::sleep(self.poll);
        Ok(self.chatter.clone())
    }
}

fn silent(chatter: Option<Vec<u8>>) -> Silent {
    Silent {
        poll: std::time::Duration::from_millis(2),
        timeout: std::time::Duration::from_millis(300),
        sent: 0,
        chatter,
    }
}

fn no_reply_within_bounds(t0: std::time::Instant, r: Result<(), client::Error>) {
    let el = t0.elapsed();
    assert!(
        matches!(&r, Err(client::Error::NoReply(m)) if m.contains("did not answer within 0.3 s")),
        "{r:?}"
    );
    // the reply timeout plus the bounded close, far below the poll-count limit (2000 polls)
    assert!(el >= std::time::Duration::from_millis(300), "{el:?}");
    assert!(el < std::time::Duration::from_secs(3), "{el:?}");
}

/// A unit that never answers ends the session after the wall-clock reply timeout, not after
/// the idle poll count.
// TRLC-LINKS: REQ-SDK-504
#[test]
fn a_unit_that_never_answers_times_out_on_the_wall_clock() {
    let mut t = silent(None);
    let t0 = std::time::Instant::now();
    let r = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::memory(),
        },
    )
    .map(|_| ());
    no_reply_within_bounds(t0, r);
    assert!(t.sent >= 2, "the open and the close went out");
}

/// Transfers that are not progress for this session (here: messages for another host port,
/// which reset the idle poll count) do not keep the client waiting past the reply timeout.
// TRLC-LINKS: REQ-SDK-504
#[test]
fn chatter_for_another_port_does_not_defeat_the_reply_timeout() {
    use hxupdate::pipe::{Message, BULK_HS};
    let mut body = vec![0u8; 8];
    if let Some(b) = body.get_mut(1) {
        *b = 0x09;
    }
    let m = Message::new(1, (0x03ef, 0x1080), body);
    let chatter = hxupdate::pipe::pack(&[m], BULK_HS).into_iter().next();
    assert!(chatter.is_some());
    let mut t = silent(chatter);
    let t0 = std::time::Instant::now();
    let r = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::memory(),
        },
    )
    .map(|_| ());
    no_reply_within_bounds(t0, r);
}

/// The reference unit, until `quiet` is set; then it takes every transfer and never answers.
struct GoesQuiet {
    inner: Loopback,
    quiet: std::rc::Rc<std::cell::Cell<bool>>,
    sent_quiet: std::rc::Rc<std::cell::Cell<usize>>,
}

impl hxupdate::transport::Transport for GoesQuiet {
    fn target(&self) -> hxupdate::transport::Target {
        hxupdate::transport::Target::Model
    }
    fn reply_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(300)
    }
    fn send(&mut self, t: &[u8]) -> Result<(), hxupdate::transport::TransportError> {
        if self.quiet.get() {
            self.sent_quiet.set(self.sent_quiet.get().saturating_add(1));
            return Ok(());
        }
        self.inner.send(t)
    }
    fn recv(&mut self) -> Result<Option<Vec<u8>>, hxupdate::transport::TransportError> {
        if self.quiet.get() {
            std::thread::sleep(std::time::Duration::from_millis(2));
            return Ok(None);
        }
        self.inner.recv()
    }
}

/// A unit that stops answering mid-session: the request times out, the client sends its close,
/// logs both, and the session takes no further requests.
// TRLC-LINKS: REQ-SDK-504
#[test]
fn a_unit_that_stops_answering_gets_a_close_and_the_session_ends() {
    let quiet = std::rc::Rc::new(std::cell::Cell::new(false));
    let sent_quiet = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut t = GoesQuiet {
        inner: Loopback::new(dev(LoaderPolicy::FallbackHeader)),
        quiet: quiet.clone(),
        sent_quiet: sent_quiet.clone(),
    };
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadOnly,
            log: Log::memory(),
        },
    )
    .unwrap();
    client::inspect(&mut s).unwrap();
    quiet.set(true);
    let t0 = std::time::Instant::now();
    no_reply_within_bounds(t0, client::inspect(&mut s).map(|_| ()));
    assert!(sent_quiet.get() >= 2, "the request and the close went out");
    assert!(
        matches!(client::inspect(&mut s), Err(client::Error::Safety(_))),
        "no requests after a reply timeout"
    );
    let log = s.into_log();
    assert!(log
        .lines
        .iter()
        .any(|l| l.starts_with("reply timeout 0.3 s")));
    assert!(log
        .lines
        .iter()
        .any(|l| l.starts_with("TIMEOUT the unit did not answer within 0.3 s")));
    assert!(log
        .lines
        .iter()
        .any(|l| l == "close after timeout: the stream close was not answered"));
}

/// The reference unit, answering only `delay` (wall clock) after each request.
struct SlowReplies {
    inner: Loopback,
    delay: std::rc::Rc<std::cell::Cell<std::time::Duration>>,
    ready_at: Option<std::time::Instant>,
    base: std::time::Duration,
}

impl hxupdate::transport::Transport for SlowReplies {
    fn target(&self) -> hxupdate::transport::Target {
        hxupdate::transport::Target::Model
    }
    fn reply_timeout(&self) -> std::time::Duration {
        self.base
    }
    fn send(&mut self, t: &[u8]) -> Result<(), hxupdate::transport::TransportError> {
        let d = self.delay.get();
        if !d.is_zero() && self.ready_at.is_none() {
            self.ready_at = std::time::Instant::now().checked_add(d);
        }
        self.inner.send(t)
    }
    fn recv(&mut self) -> Result<Option<Vec<u8>>, hxupdate::transport::TransportError> {
        if self.ready_at.is_some_and(|r| std::time::Instant::now() < r) {
            std::thread::sleep(std::time::Duration::from_millis(2));
            return Ok(None);
        }
        self.ready_at = None;
        self.inner.recv()
    }
}

/// Reply timeouts per command, sized from times measured on one unit (the maker's updates): every
/// request-to-reply gap seen there fits at least twice into the timeout the client allows on a
/// unit (base 30 s).
// TRLC-LINKS: REQ-SDK-504
#[test]
fn reply_timeouts_cover_the_recorded_unit_times_twice() {
    use hxupdate::proto::Descriptor;
    let mut t = SlowReplies {
        inner: Loopback::new(dev(LoaderPolicy::FallbackHeader)),
        delay: Default::default(),
        ready_at: None,
        base: std::time::Duration::from_secs(30),
    };
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadWrite,
            log: Log::memory(),
        },
    )
    .unwrap();
    let secs = |s: &Session<'_, SlowReplies>, q: &Request| s.reply_timeout_for(q).as_secs_f64();
    // (request, longest gap seen in s): part-info and select/finish of the largest records
    for (index, part_info) in [(15, 120.8), (9, 23.8), (5, 28.4), (14, 12.5), (0, 5.2)] {
        let q = Request::PartitionInfo { index };
        assert!(secs(&s, &q) >= 2.0 * part_info, "part-info {index}");
    }
    // record 15 of the vendor package: 54 264 832 bytes; select 60.8 s, finish 25.5 s
    let d = Descriptor([15, 0, 54_264_832 / 4, 0, 0, 0, 0]);
    assert!(secs(&s, &Request::Select(d)) >= 2.0 * 60.8);
    // finish: sized from the record the last select named
    let _ = s.call(&Request::Select(d));
    assert!(secs(&s, &Request::Finish) >= 2.0 * 25.5);
    // the rest: the base (begin 0.34 s, chunk 0.13 s at most)
    assert_eq!(secs(&s, &Request::Begin), 30.0);
    assert_eq!(secs(&s, &Request::Info), 30.0);
    let log = s.into_log();
    assert!(log
        .lines
        .iter()
        .any(|l| l.starts_with("reply timeout 30 s, 6.3")));
    assert!(log
        .lines
        .iter()
        .any(|l| l.starts_with("  reply timeout 341.8")));
}

/// A part-info that takes 4 times the base reply timeout (as a 2-min part-info against a 30 s
/// base on a unit, time scaled down) completes, because the client sizes its timeout from the
/// partition; a request whose work does not grow with the data still times out at the base.
// TRLC-LINKS: REQ-SDK-504
#[test]
fn a_slow_part_info_completes_and_a_slow_info_times_out() {
    let delay = std::rc::Rc::new(std::cell::Cell::new(std::time::Duration::ZERO));
    let mut t = SlowReplies {
        inner: Loopback::new(dev(LoaderPolicy::FallbackHeader)),
        delay: delay.clone(),
        ready_at: None,
        base: std::time::Duration::from_millis(300),
    };
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadWrite,
            log: Log::memory(),
        },
    )
    .unwrap();
    s.call(&Request::Hello).unwrap();
    s.call(&Request::Begin).unwrap();
    // record 15's capacity (578 MB) at 4 us/MB: about 2.3 s
    s.us_per_byte = 0.004;
    delay.set(std::time::Duration::from_millis(1200));
    let t0 = std::time::Instant::now();
    let r = s.call(&Request::PartitionInfo { index: 15 });
    assert!(r.is_ok(), "{r:?}");
    assert!(t0.elapsed() >= std::time::Duration::from_millis(1200));
    let r = s.call(&Request::Info);
    assert!(matches!(r, Err(client::Error::NoReply(_))), "{r:?}");
}
