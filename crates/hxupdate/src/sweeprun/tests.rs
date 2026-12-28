// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Configuration parsing and the work pool of the log-cut sweep driver (`PROTOCOL.md` §4).

use super::*;

/// A log-cut configuration that names every input.
const CONFIG: &str = "# a sweep\nout = o\npackage = p.hxf\nbase-image = /abs/base.img\n\
    write-log = w\nparent-log = pl\nparent-update-log = pu\nrules = r # private\nkeys = k\n\
    known-sites = ks\n\
    sim = nice -n 19 helixlt-sim\nclient-args = --service-port 0x1 --client-port 0x2\n\
    jobs = 5\nexport-timeout = 1.5\nonly = logcut:2: before-cmd:9\nimages = full\n\
    dsp-fallback = no\n";

// TRLC-LINKS: REQ-SDK-052
#[test]
fn config_parses() {
    let c = Config::parse(CONFIG, Path::new("/cfg")).unwrap();
    let paths = [&c.out, &c.base_image].map(|p| p.to_str().unwrap());
    assert_eq!(paths, ["/cfg/o", "/abs/base.img"]);
    assert_eq!(c.sim, ["nice", "-n", "19", "helixlt-sim"]);
    assert_eq!((c.client_args.len(), c.jobs), (4, 5));
    assert_eq!((c.images, c.dsp_fallback), (ImageMode::Full, false));
    let timeout = Duration::from_millis(1500);
    let only = ["logcut:2:", "before-cmd:9"].map(String::from).to_vec();
    assert_eq!((c.export_timeout, c.only), (timeout, only));
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn a_wrong_config_line_is_refused() {
    for (bad, what) in [
        ("jobs = many", "jobs"),
        ("nonsense = 1", "unknown key"),
        ("just words", "key = value"),
        ("images = some", "auto, full or delta"),
        ("poll = -1", "seconds"),
        ("kind = some", "logcut or reference"),
    ] {
        let e = Config::parse(bad, Path::new("/")).unwrap_err();
        assert!(e.contains(what), "{bad}: {e}");
    }
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn config_checks_its_inputs() {
    let c = Config::parse(CONFIG, Path::new("/cfg")).unwrap();
    assert!(c.check().is_ok());
    let rules = |p: &str| Config {
        rules: PathBuf::from(p),
        ..c.clone()
    };
    let no_sim = Config {
        sim: Vec::new(),
        ..c.clone()
    };
    let no_list = Config {
        known_sites: PathBuf::new(),
        ..c.clone()
    };
    for (bad, what) in [
        (rules("/a b/rules"), "white space"),
        (rules(""), "no rules"),
        (no_sim, "sim"),
        (no_list, "no known-sites"),
    ] {
        let e = bad.check().unwrap_err();
        assert!(e.contains(what), "{what}: {e}");
    }
}

/// A card without a read fault.
// TRLC-LINKS: REQ-SDK-052
fn card(sha: &str) -> CardId {
    CardId {
        sha: sha.into(),
        fault: None,
    }
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn the_pool_runs_larger_first_and_takes_new_tasks() {
    let p = Pool::new(vec![
        (1, Task::Boot(card("a"))),
        (5, Task::Boot(card("b"))),
        (5, Task::Boot(card("c"))),
    ]);
    let mut seen = Vec::new();
    while let Some(t) = p.next() {
        if t == Task::Boot(card("b")) {
            p.push(9, Task::Boot(card("d")));
        }
        seen.push(t);
        p.finished();
    }
    let names: Vec<&str> = seen
        .iter()
        .map(|t| match t {
            Task::Boot(c) => c.sha.as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(names, ["b", "d", "c", "a"]);
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn ports_are_handed_out_once() {
    let ports = Ports::new(4000, 2);
    let a = ports.take();
    let b = ports.take();
    assert_ne!(a.port, b.port);
    drop(a);
    let c = ports.take();
    assert!([4000, 4001].contains(&c.port));
    assert!(!exported(1)); // nothing listens on port 1
}
