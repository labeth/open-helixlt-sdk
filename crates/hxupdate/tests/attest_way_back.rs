//! `hxupdate attest-sweep` on whole units, cards of the real layout with 16 records: the way back, with each
//! record cut, and the install that every recovery undoes. The files of the sweep are made here, without a
//! driver: one log per cut image, the final images as deltas of a card file that is mostly a hole.
//! `sweep_run.rs` runs the driver, on small cards and with packages that the command refuses.

// Test code over small synthetic data: a panic is a test failure.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use hxpkg::{partition, Archive, Package};
use hxupdate::gate::{self, HostImage, SimRun, MIN_SIM_COMMIT};
use hxupdate::image::Image;
use hxupdate::logcut::{self, Desc, Verifier};
use sha2::{Digest, Sha256};

const EXAMPLE: &str = include_str!("data/known-sites.txt");
const CLIENT: &str = "client: hxupdate 0.1.0 commit=c0ffee binary-sha256=ab12 wire=cd34";
const TIMING: &str =
    "timing: 9 synchronous calls, 0 late (max 0.0 ns); 1 signals, 0 late (max 0.0 ns)";
const RULES: &str = "1111111111111111111111111111111111111111111111111111111111111111";
/// The sector outside the partitions that every normal start writes.
const BOOT_LBA: u64 = 0x8500;
/// The mark that cmd 10 leaves.
const FLAG_LBA: u64 = 0x2A_3677;
/// The order of a unit with the rescue image.
const ORDER: [u32; 16] = gate::WAY_BACK_ORDER;

type Writes = Vec<(u64, Vec<u8>)>;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

/// The files of one sweep.
struct Files {
    dir: PathBuf,
    vendor: Package,
    ours: Package,
    /// The package that was cut, and the order of its records.
    pkg: Package,
    order: Vec<u32>,
    /// The install, undone: the maker's firmware writes the image of ours, the recoveries the maker's
    /// package. Else the way back: that image writes the maker's package.
    undo: bool,
    base: PathBuf,
    base_sha: String,
    len: u64,
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Files {
    fn new(undo: bool) -> Self {
        let vendor = hxupdate::testpkg::synth_package(0x0380_0000, 7);
        let ours = hxupdate::testpkg::with_rescue_stand_in(&vendor);
        let (held, pkg, order) = if undo {
            let r0 = ours.archive.records[..1].to_vec();
            (&vendor, Package::new(Archive::new(r0)), vec![0])
        } else {
            (&ours, vendor.clone(), ORDER.to_vec())
        };
        let name = format!("hxu-wayback16-{}-{undo}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(&dir).unwrap();
        let base = dir.join("base.img");
        let mut f = fs::File::create(&base).unwrap();
        let last = partition::for_record(15).unwrap();
        let len = (last.data_lba + 64) * 512;
        f.set_len(len).unwrap();
        for r in &held.archive.records {
            let p = partition::for_record(r.index).unwrap();
            f.seek(SeekFrom::Start(p.header_lba * 512)).unwrap();
            f.write_all(&r.partition_bytes()).unwrap();
        }
        let base_sha = logcut::sha256_file(&base).unwrap();
        let s = Self {
            dir,
            vendor,
            ours,
            pkg,
            order,
            undo,
            base,
            base_sha,
            len,
        };
        s.put("pkg.hxf", &s.pkg.to_bytes(None).unwrap());
        s.put("rescue.hxf", &s.ours.to_bytes(None).unwrap());
        s.put("vendor.hxf", &s.vendor.to_bytes(None).unwrap());
        let host = sha(&s.vendor.archive.records[0].image);
        let known = EXAMPLE.replace(&"1".repeat(64), &host);
        let known = known.replace(&"2".repeat(64), &s.vendor.sha256_hex());
        s.put("known.txt", known.as_bytes());
        s
    }

    fn put(&self, name: &str, b: &[u8]) -> PathBuf {
        let p = self.dir.join(name);
        fs::write(&p, b).unwrap();
        p
    }

    /// The head of a finished simulator log: the image it started from, and the program that ran.
    fn sim(&self, config: &str, (image, from): (&str, &str), ours: bool) -> String {
        let host = if ours { &self.ours } else { &self.vendor };
        let host = &host.archive.records[0].image;
        format!(
            "simulator commit: {MIN_SIM_COMMIT}\nrom: host boot ROM (not modelled) reads=1 writes=0 \
             first_read=0.020000:M4:0x10400000 first_write=- last_read=0.020000:M4:0x10400000\n\
             rom_read: master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 count=1 \
             first=0.020000 last=0.020000\nrom_sites=1 end\nident: reads=0 unsupported=0 \
             first_unsupported=-\nident_sites=0 end\ntiming mode: exact (stub)\n\
             run-config: inputs=- script=- window=off usbip=on {config}\n\
             emmc-image: {image} sha256={from}\n\
             host-image: the loader chooses it (event: start)\n\
             event: 0.001812000 s start 1: copy 0 crc32={:#010x} pc=0x10001000 sp=0x10080000 \
             wdtof=0\n{TIMING}\n",
            HostImage::of(host).crc32.unwrap()
        )
    }

    /// A client's log of the package up to `tail`, with the records `begun`.
    fn client(&self, pkg: &Package, begun: &[u32], tail: &str) -> String {
        let begun: String = begun.iter().fold(String::new(), |mut s, r| {
            writeln!(s, "= record {r}: 0x1800 bytes").unwrap();
            s
        });
        format!(
            "{CLIENT}\npackage: sha256={}\ninspect: full\nsequence: spec3\n{begun}{tail}\
             pipe: repeats=0 trailing=0 foreign=0\n",
            pkg.sha256_hex()
        )
    }

    /// The card with `sectors` changed, as a delta file: its path and the SHA-256 of the image.
    fn delta(&self, name: &str, sectors: &BTreeMap<u64, Vec<u8>>) -> (PathBuf, String) {
        let bytes = |image: &[u8]| {
            let mut h = b"HXDELT1\n".to_vec();
            h.extend_from_slice(&1u32.to_le_bytes());
            h.extend_from_slice(&512u32.to_le_bytes());
            h.extend(
                (0..32).map(|i| u8::from_str_radix(&self.base_sha[2 * i..2 * i + 2], 16).unwrap()),
            );
            h.extend_from_slice(image);
            for n in [self.len, self.len, sectors.len() as u64] {
                h.extend_from_slice(&n.to_le_bytes());
            }
            h.resize(128, 0);
            for (lba, d) in sectors {
                h.extend_from_slice(&lba.to_le_bytes());
                h.extend_from_slice(d);
            }
            h
        };
        let p = self.put(name, &bytes(&[0; 32]));
        let sha = Image::open(&p, (&self.base, &self.base_sha))
            .unwrap()
            .sha256()
            .unwrap();
        (p, sha)
    }

    /// The parent's writes: per record in the order its header zeroed, its data, its header; then the mark of
    /// the end, in one sector.
    fn writes(&self) -> Writes {
        let mut v = Writes::new();
        for &i in &self.order {
            let r = self.pkg.archive.record(i).unwrap();
            let p = partition::for_record(i).unwrap();
            let mut b = r.partition_bytes();
            b.resize(b.len().div_ceil(512) * 512, 0);
            let mut sectors = (p.header_lba..).zip(b.chunks(512).map(<[u8]>::to_vec));
            let header = sectors.next().unwrap();
            v.push((p.header_lba, vec![0; 512]));
            v.extend(sectors);
            v.push(header);
        }
        // the sector holds zeros already: the tears that leave them so are one cut
        v.push((FLAG_LBA, vec![0; 512]));
        v
    }

    fn write_log(&self, name: &str, from: &str, writes: &Writes) -> (PathBuf, String) {
        let mut b = b"HXWLOG1\n".to_vec();
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&512u32.to_le_bytes());
        b.extend((0..32).map(|i| u8::from_str_radix(&from[2 * i..2 * i + 2], 16).unwrap()));
        b.extend_from_slice(MIN_SIM_COMMIT.as_bytes());
        b.resize(88, 0);
        for (seq, (lba, d)) in (1u64..).zip(writes) {
            for n in [seq, seq * 1000, *lba] {
                b.extend_from_slice(&n.to_le_bytes());
            }
            b.extend_from_slice(d);
        }
        let line = format!(
            "emmc-write-log: {name} writes={} sha256={}\n",
            writes.len(),
            sha(&b)
        );
        (self.put(name, &b), line)
    }

    /// The end of a results line for the final card `sectors`, with the two starts of it. `fault`: a sector
    /// that no start can read.
    fn finals(&self, name: &str, sectors: &BTreeMap<u64, Vec<u8>>, fault: Option<&str>) -> Final {
        let (img, sha) = self.delta(&format!("{name}.delta"), sectors);
        let mut after = sectors.clone();
        after.insert(BOOT_LBA, vec![0x42; 512]);
        let (left, left_sha) = self.delta(&format!("{name}-after.delta"), &after);
        let mut words = format!("final-image={}", img.display());
        // the second start writes the same again
        for (which, (from, from_sha)) in [("boot", (&img, &sha)), ("boot2", (&left, &left_sha))] {
            let writes = vec![(BOOT_LBA, vec![0x42; 512])];
            let (wlog, line) = self.write_log(&format!("{name}-{which}.hxwlog"), from_sha, &writes);
            let config = format!("dsp=on switches=- verdict={RULES}{}", config_fault(fault));
            let log = format!(
                "{}{line}7.297459 s milestone normal-boot\n7.512000 s milestone service-reply\n",
                self.sim(&config, (&from.to_string_lossy(), from_sha), false)
            );
            let inspect = format!(
                "inspect: result=ok protocol-id=0x00000001 partitions=16 closed=true\n\
                 sim-log: bytes={} sha256={}\n",
                log.len(),
                sha_text(&log)
            );
            let log = format!(
                "{log}verdict: recovered reason=\"stub\" at=1.0 \
                 milestones=usb-attached,normal-boot,service-reply\n{}emmc-out: {} sha256={left_sha}\n",
                fault_line(fault, 1),
                left.display()
            );
            let log = self.put(&format!("{name}-{which}.log"), log.as_bytes());
            let inspect = self.put(&format!("{name}-{which}.inspect"), inspect.as_bytes());
            write!(
                words,
                " {which}-log={} {which}-inspect={} {which}-image={} {which}-write-log={}",
                log.display(),
                inspect.display(),
                left.display(),
                wlog.display()
            )
            .unwrap();
        }
        Final { sha, words }
    }

    fn attest(&self, results: &str, by: &[&str]) -> (bool, String) {
        self.put("results.txt", results.as_bytes());
        let _ = fs::remove_file(self.dir.join("runs.txt"));
        let at = |f: &str| self.dir.join(f);
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../open-helixlt-sim");
        let o = Command::new(env!("CARGO_BIN_EXE_hxupdate"))
            .arg("attest-sweep")
            .arg(at("pkg.hxf"))
            .args(["--plan", "logcut", "--no-dsp-evidence", "notes/nodsp.md"])
            .args(by)
            .current_dir(&self.dir)
            .arg("--results")
            .arg(at("results.txt"))
            .arg("--sim-repo")
            .arg(repo)
            .arg("--known-sites")
            .arg(at("known.txt"))
            .arg("--runs")
            .arg(at("runs.txt"))
            .output()
            .unwrap();
        let text = [o.stdout, o.stderr].concat();
        (
            o.status.success(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    }
}

/// A final card: the SHA-256 of its image, and the words of its files and starts.
struct Final {
    sha: String,
    words: String,
}

fn sha_text(s: &str) -> String {
    sha(s.as_bytes())
}

fn config_fault(fault: Option<&str>) -> String {
    fault.map_or(String::new(), |f| format!(" emmc-read-error={f}"))
}

fn fault_line(fault: Option<&str>, left: u8) -> String {
    let line = format!("emmc-read-errors: sectors=1 failed-reads=1 unreadable-at-end={left}\n");
    fault.map_or(String::new(), |_| line)
}

/// The numbers `v` with commas.
fn names(v: &[u32]) -> String {
    v.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

/// The results lines of the whole plan, with their files.
fn sweep(w: &Files) -> Vec<String> {
    let writes = w.writes();
    let (wlog, wline) = w.write_log("parent.hxwlog", &w.base_sha, &writes);
    let from = ("base.img", w.base_sha.as_str());
    let parent = format!(
        "{}{wline}host m4 stopped: ResetRequested at pc 0x00000000\n",
        w.sim("dsp=on switches=- verdict=-", from, !w.undo)
    );
    let parent = w.put("parent.log", parent.as_bytes());
    let list = names(&w.order);
    let end = "> cmd 10 End { flag: 1, extra: 0 } [12 bytes] aa\n";
    let complete = |list: &str| format!("update: complete records={list} chunks=16\n");
    let parent_upd = w.put(
        "parent.upd",
        w.client(&w.pkg, &w.order, &format!("{end}{}", complete(&list)))
            .as_bytes(),
    );
    // every recovery writes the maker's whole package
    let done = format!("close: closed by both sides\n{}", complete(&names(&ORDER)));
    let upd = w.put("rec.upd", w.client(&w.vendor, &ORDER, &done).as_bytes());

    let src = logcut::WriteLog::read(&wlog).unwrap();
    let src = logcut::Source {
        log: &src,
        log_path: &wlog,
        base: &w.base,
    };
    let update = logcut::Update {
        pkg: &w.pkg,
        with_host: true,
    };
    let plan = logcut::rescue_plan(update, &src).unwrap().items;
    let mut cards: BTreeMap<String, Final> = BTreeMap::new();
    let mut lines = Vec::new();
    // what a final card has more than the base: the maker's record 0, or nothing if that was there
    let mut b = w.vendor.archive.records[0].partition_bytes();
    b.resize(b.len().div_ceil(512) * 512, 0);
    let mut maker: BTreeMap<u64, Vec<u8>> = (0..).zip(b.chunks(512).map(<[u8]>::to_vec)).collect();
    if w.undo {
        maker.clear();
    }
    for (n, item) in plan.iter().enumerate() {
        let cut_sha = sha(item.as_bytes());
        let d = Desc::parse(item);
        let (mut left, mut fault, mut own) = (maker.clone(), None, "records".to_string());
        let mut words = format!("base-image={}", w.base.display());
        let by_ours = match &d {
            Some(d) => {
                let (lba, new) = &writes[d.at as usize - 1];
                if d.unreadable() {
                    fault = Some(logcut::read_error(*lba));
                }
                if d.record == "end" {
                    let new: [u8; 512] = new.as_slice().try_into().unwrap();
                    let tear = logcut::Tear::parse(&d.tear).unwrap();
                    let torn = tear.sector(&[0; 512], &new, d.seed.unwrap_or(0));
                    if torn != [0; 512] {
                        left.insert(*lba, torn.to_vec());
                        own = format!("end-{}", d.tear);
                    }
                }
                let prov = format!(
                    "emmc-cut base={} log={} at={} lba={lba:#x} tear={} seed={} changed-sectors=1 \
                     delta-sha256=00 erases=0 other-area=0 out={cut_sha}\n",
                    w.base_sha,
                    src.log.sha256,
                    d.at,
                    d.made_as().0,
                    d.seed.map_or("-".into(), |s| s.to_string())
                );
                let prov = w.put(&format!("{n}.prov"), prov.as_bytes());
                write!(
                    words,
                    " kind=logcut parent-log={} parent-update-log={} write-log={} cut={}",
                    parent.display(),
                    parent_upd.display(),
                    wlog.display(),
                    prov.display()
                )
                .unwrap();
                match w.undo {
                    true => d.record == "end" || d.role == "hdr-final" && d.tear == "new",
                    false => d.record != "0" && d.record != "1" && d.record != "end",
                }
            }
            None => {
                let open: Option<u32> = item
                    .strip_prefix("abort:")
                    .map(|r| r.split(':').next().unwrap().parse().unwrap());
                let n_begun = match open {
                    Some(r) => w.order.iter().position(|x| *x == r).unwrap() + 1,
                    None if item == "before-cmd:10" => w.order.len(),
                    None => usize::from(["before-cmd:7", "before-cmd:9"].contains(&item.as_str())),
                };
                let cut = w.sim("dsp=on switches=- verdict=-", from, !w.undo);
                let cut = format!("{cut}emmc-out: x sha256={cut_sha}\n");
                let cut = w.put(&format!("{n}.cutlog"), cut.as_bytes());
                let stop = w.client(&w.pkg, &w.order[..n_begun], &format!("SIM-CUT {item}\n"));
                let stop = w.put(&format!("{n}.cutupd"), stop.as_bytes());
                write!(
                    words,
                    " kind=stage cut-log={} cut-update-log={}",
                    cut.display(),
                    stop.display()
                )
                .unwrap();
                match w.undo {
                    true => item == "before-cmd:10",
                    false => n_begun < 15,
                }
            }
        };
        let in_end = d.as_ref().is_some_and(|d| d.record == "end");
        let fault = fault.as_deref();
        let card = cards
            .entry(own.clone())
            .or_insert_with(|| w.finals(&own.replace('@', "-"), &left, fault.filter(|_| in_end)));
        let (config, reached) = if by_ours {
            ("dsp=on switches=-", "usb-attached,rescue-service")
        } else {
            (
                "dsp=off switches=FS6,FS12",
                "update-mode-forced,usb-attached",
            )
        };
        let config = format!("{config} verdict={RULES}{}", config_fault(fault));
        let log = format!(
            "{}verdict: recovered reason=\"stub\" at=1.0 milestones={reached}\n{}\
             emmc-out: x sha256={}\n",
            w.sim(&config, ("x", &cut_sha), by_ours),
            fault_line(fault, u8::from(in_end)),
            card.sha
        );
        let log = w.put(&format!("{n}.log"), log.as_bytes());
        lines.push(format!(
            "{item} {words} sim-log={} update-log={} {} recovered=true\n",
            log.display(),
            upd.display(),
            card.words
        ));
    }
    assert_eq!(cards.len(), 4, "{:?}", cards.keys());
    assert!(cards.contains_key("end-unreadable"));
    lines
}

/// The whole way back: the command records it as the image's service sweep and as the archive's way back, in
/// the order of the 16 records; an unreadable sector of the end phase stays so through every start. The
/// command refuses a sweep with a cut left out, and one whose start could read that sector.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-525, REQ-SDK-550, REQ-SDK-551
#[test]
fn a_way_back_of_all_16_records_is_recorded() {
    let w = Files::new(false);
    let lines = sweep(&w);
    assert!(lines.len() > 500);
    let by = ["--service-under-test", "rescue.hxf"];
    let (ok, out) = w.attest(&lines.concat(), &by);
    assert!(ok, "{out}");
    let runs = fs::read_to_string(w.dir.join("runs.txt")).unwrap();
    let runs: Vec<_> = runs.lines().map(|l| SimRun::parse(l).unwrap()).collect();
    let [service, back] = &runs[..] else {
        panic!("{runs:?}")
    };
    let host = sha(&w.ours.archive.records[0].image);
    assert_eq!(service.target, gate::RUN_SERVICE_SWEEP);
    assert_eq!((&service.key, service.ok), (&host, true));
    assert_eq!(back.target, gate::RUN_WAY_BACK_SWEEP);
    assert_eq!((&back.key, &back.host), (&w.pkg.sha256_hex(), &Some(host)));
    assert_eq!(back.records.as_deref(), Some(&ORDER[..]));
    assert_eq!((back.ok, back.cuts, back.bricks), (true, lines.len(), 0));

    // a cut left out, and a start that could read what the cut left unreadable
    let (ok, out) = w.attest(&lines[1..].concat(), &by);
    assert!(!ok && out.contains("does not cover the cut plan"), "{out}");
    assert!(!w.dir.join("runs.txt").exists());
    let boot = w.dir.join("end-unreadable-boot2.log");
    let log = fs::read_to_string(&boot).unwrap();
    let fault = log
        .split_whitespace()
        .find(|w| w.starts_with("emmc-read-error="))
        .unwrap();
    fs::write(&boot, log.replacen(&format!(" {fault}"), "", 1)).unwrap();
    let of_end = |l: &&String| {
        !l.starts_with("logcut:") || l.contains(":end:") && l.contains(":unreadable:")
    };
    let some: Vec<&str> = lines.iter().filter(of_end).map(String::as_str).collect();
    let mut v = Verifier::new(&w.pkg, true);
    v.served_by(HostImage::of(&w.ours.archive.records[0].image));
    let e = v.results(&some.concat()).unwrap_err();
    assert!(
        e.contains("emmc-read-error=-, the cut needs 0x2a3677"),
        "{e}"
    );
}

/// The install with every cut undone: recorded as that alone, and never as a completed install.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-552
#[test]
fn an_install_undone_at_every_cut_is_recorded() {
    let w = Files::new(true);
    let lines = sweep(&w).concat();
    let (ok, out) = w.attest(&lines, &["--install-by", "vendor.hxf", "--undone"]);
    assert!(ok, "{out}");
    let runs = fs::read_to_string(w.dir.join("runs.txt")).unwrap();
    assert_eq!(runs.lines().count(), 1, "{runs}");
    let r = SimRun::parse(runs.trim_end()).unwrap();
    assert_eq!(r.target, gate::RUN_INSTALL_UNDO_SWEEP);
    assert_eq!(r.key, w.pkg.sha256_hex());
    assert_eq!(r.records.as_deref(), Some(&[0][..]));
    assert_eq!(r.host, Some(sha(&w.vendor.archive.records[0].image)));
    assert_eq!((r.ok, r.bricks), (true, 0));
    // read as the completed install, no cut is recovered
    let (ok, out) = w.attest(&lines, &["--install-by", "vendor.hxf"]);
    assert!(!ok, "{out}");
    let runs = fs::read_to_string(w.dir.join("runs.txt")).unwrap();
    let r = SimRun::parse(runs.trim_end()).unwrap();
    assert_eq!(r.target, gate::RUN_INSTALL_SWEEP);
    assert_eq!((r.ok, r.bricks), (false, r.cuts));
}
