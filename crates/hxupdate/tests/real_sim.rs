//! The sweep driver with the real simulator, a loader model and a real rescue image. By hand, because the
//! programs are not in this repository and the driver's part takes about 15 minutes:
//!
//! ```text
//! HXU_SIM=helixlt-sim HXU_RESCUE=rescue.hxf HXU_RULES=rescue-install.rules \
//!     cargo test -p hxupdate --test real_sim -- --ignored --nocapture
//! ```
//!
//! `HXU_RESCUE` is a packaged rescue image (`hxpkg rescue-package`), `HXU_RULES` the verdict rules of that
//! build. Nothing of the maker is needed: record 1 of the cards is synthetic.

// Test code: a panic is a test failure.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::fs;
use std::io::{Seek, SeekFrom, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use hxpkg::{images, partition, Archive, Package, Record};
use hxupdate::gate::{self, HostImage};

const LOADER: &str = "check=crc,fallback=on";
/// All 16 partitions lie below this (the files are sparse).
const CARD: u64 = 0x3b_7608 * 512;

fn var(name: &str) -> PathBuf {
    let v = std::env::var_os(name).unwrap_or_else(|| panic!("{name} is not set"));
    fs::canonicalize(&v).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("hxu-real-{}-{name}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    d
}

/// Record 0 of the package `HXU_RESCUE`.
fn rescue_image() -> Package {
    let p = Package::parse(&fs::read(var("HXU_RESCUE")).unwrap()).unwrap();
    Package::new(Archive::new(vec![p.archive.record(0).unwrap().clone()]))
}

/// As another build with the same addresses: another hash, and a word of zeros more in
/// the last section. The block with the hash
/// ends with its own CRC-32, so without that word the CRC-32 of the whole image, which the simulator names, would
/// be the same.
fn another_build(r: &Record) -> Record {
    let mut r = r.clone();
    let hash = images::rescue_programs(&r.image).expect("a packaged rescue image");
    let at = r.image.windows(32).position(|w| w == hash).unwrap();
    let block = at - 24;
    r.image[at] ^= 1;
    let sum = hxpkg::checksum::crc32(&r.image[block..block + 60]);
    r.image[block + 60..block + 64].copy_from_slice(&sum.to_le_bytes());
    let word = |img: &[u8], at: usize| u32::from_le_bytes(img[at..at + 4].try_into().unwrap());
    let mut last = 0x34;
    for _ in 1..word(&r.image, 0x10) {
        last = word(&r.image, last + 8) as usize;
    }
    // its size, and where the next one would be: the end of the image
    for at in [last, last + 8] {
        let v = word(&r.image, at) + 4;
        r.image[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    r.image.extend([0; 4]);
    images::fix_host(&mut r.image);
    r.refresh().unwrap();
    assert!(images::rescue_programs(&r.image).is_some_and(|h| h != hash));
    r
}

/// A synthetic package whose host image a loader and the rescue image accept: one section with a program that
/// does nothing (spec 02 §4). The host image of the other tests has no sections.
fn maker_package() -> Package {
    let mut p = hxupdate::testpkg::synth_package(0x0380_0000, 7);
    let code = [0xfe, 0xe7].repeat(0x200);
    let (at, len) = (0x34_u32, code.len() as u32);
    for i in 0..2 {
        let r = p.archive.record_mut(i).unwrap();
        r.image.truncate(at as usize);
        for v in [len, 0x1000_0000, at + 12 + len] {
            r.image.extend(v.to_le_bytes());
        }
        r.image.extend(&code);
        for (at, v) in [
            (0x0c, 2),
            (0x10, 1),
            (0x14, 0x1000_0001),
            (0x18, 0x1008_0300_u32),
            (0x1c, 0x20),
        ] {
            r.image[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        images::fix_host(&mut r.image);
        r.refresh().unwrap();
    }
    p.commit();
    p
}

fn card(to: &Path, records: &[&Record]) {
    let mut f = fs::File::create(to).unwrap();
    f.set_len(CARD).unwrap();
    for r in records {
        let at = partition::for_record(r.index).unwrap().header_lba * 512;
        f.seek(SeekFrom::Start(at)).unwrap();
        f.write_all(&r.partition_bytes()).unwrap();
    }
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// Run the client `c`, again while the simulator still starts or refuses it because the unit is not attached yet;
/// its success and output.
fn once_attached(c: &mut Command) -> (bool, String) {
    let mut tries = 0;
    loop {
        let o = c.output().unwrap();
        let said = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
        let early = said.contains("import refused") || said.contains("onnection refused");
        if !early || tries == 200 {
            return (o.status.success(), said);
        }
        tries += 1;
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// Stops a simulator that a failed test leaves.
struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The simulator names the image that its loader started, in a form that the gate reads: record 0 while it
/// is whole, and never when record 1 started.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-526
#[test]
#[ignore = "needs HXU_SIM and HXU_RESCUE"]
fn the_loader_names_the_image_that_it_starts() {
    let sim = var("HXU_SIM");
    let d = dir("names");
    let ours = rescue_image();
    let r0 = &ours.archive.records[0];
    // the synthetic images of the other tests cannot run, so record 1 holds another build of ours
    let mut r1 = another_build(r0);
    (r1.index, r1.kind) = (1, hxpkg::literals::KIND_HOST_TWIN);
    let r1 = &r1;
    let key = HostImage::of(&r0.image);
    let mut torn = r0.clone();
    *torn.image.last_mut().unwrap() ^= 1;
    for (name, r0, loader, started) in [
        ("whole", r0, true, true),
        ("plain", r0, false, true),
        ("torn", &torn, true, false),
    ] {
        let img = d.join(format!("{name}.img"));
        card(&img, &[r0, r1]);
        let mut c = Command::new(&sim);
        c.args(["run", "--exact", "--no-dsp", "--time", "0.002", "--emmc"])
            .arg(&img);
        if loader {
            c.args(["--loader", LOADER]);
        }
        let o = c.output().unwrap();
        let log = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
        println!("--- {name}\n{log}");
        let r = gate::ran_host_image(&log, &key);
        assert_eq!(r.is_ok(), started, "{name}: {r:?}\n{log}");
        let want = if loader {
            format!("loader={LOADER}")
        } else {
            String::new()
        };
        assert_eq!(gate::sim_options(&log), want);
    }
    fs::remove_dir_all(&d).unwrap();
}

/// Neither host copy can be read while the rescue image runs: without the phrase the client writes nothing; with
/// it the unlock and the maker's whole package go over one connection, and both copies are whole.
// TRLC-LINKS: REQ-SDK-557
#[test]
#[ignore = "needs HXU_SIM and HXU_RESCUE"]
fn an_unlock_over_usbip() {
    let sim = var("HXU_SIM");
    let d = dir("unlock");
    let maker = maker_package();
    let ours = rescue_image();
    let r0 = &ours.archive.records[0];
    fs::write(d.join("rescue.img"), &r0.image).unwrap();
    fs::write(d.join("maker.hxf"), maker.to_bytes(None).unwrap()).unwrap();
    let others = maker.archive.records.iter().filter(|r| r.index > 0);
    card(
        &d.join("base.img"),
        &[r0].into_iter().chain(others).collect::<Vec<_>>(),
    );
    let fault = |r| {
        format!(
            "{:#x}:heal:crc",
            partition::for_record(r).unwrap().header_lba
        )
    };
    let (port, log) = (free_port(), d.join("sim.log"));
    let addr = format!("127.0.0.1:{port}");
    let out = fs::File::create(&log).unwrap();
    let run = Command::new(&sim)
        .current_dir(&d)
        .args([
            "run",
            "--exact",
            "--forever",
            "--host",
            "rescue.img",
            "--emmc",
            "base.img",
        ])
        .args([
            "--emmc-read-error",
            &fault(0),
            "--emmc-read-error",
            &fault(1),
        ])
        .args(["--emmc-out", "after.img", "--usbip", &addr])
        .stdin(Stdio::null())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .unwrap();
    let mut run = Kill(run);
    let update = |typed: &str| {
        let line = format!(
            "printf '{typed}' | \"$0\" update maker.hxf --usbip {addr} --rescue-unit --no-reset"
        );
        let args = [
            "--sim-log",
            "sim.log",
            "--log",
            "u.log",
            "--runs",
            "runs.txt",
        ];
        let mut c = Command::new("sh");
        c.current_dir(&d)
            .args(["-c", &format!("{line} {}", args.join(" "))])
            .arg(env!("CARGO_BIN_EXE_hxupdate"));
        let r = once_attached(&mut c);
        println!("--- typed {typed:?}\n{}", r.1);
        r
    };
    for typed in ["", "yes\\n"] {
        let (ok, said) = update(typed);
        assert!(
            !ok && said.contains("THE RISK") && said.contains("not unlocked"),
            "{said}"
        );
        assert!(said.contains("Nothing was written"), "{said}");
    }
    let (ok, said) = update("UNLOCK RECORD 0\\n");
    assert!(ok && said.contains("written: records [2, 3,"), "{said}");
    let status = Command::new("kill")
        .args(["-TERM", &run.0.id().to_string()])
        .status();
    assert!(status.unwrap().success());
    run.0.wait().unwrap();
    let after = fs::File::open(d.join("after.img")).unwrap();
    for r in &maker.archive.records {
        let mut b = vec![0; r.partition_bytes().len()];
        let at = partition::for_record(r.index).unwrap().header_lba * 512;
        std::os::unix::fs::FileExt::read_exact_at(&after, &mut b, at).unwrap();
        assert!(b == r.partition_bytes(), "record {}", r.index);
    }
    fs::remove_dir_all(&d).unwrap();
}

/// A part of the sweep of a self-update: the parent run by the real client, one cut that leaves record 0
/// open, one that leaves the new image whole; the recoveries, the refused record 1 and both normal starts.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-526, REQ-SDK-554
#[test]
#[ignore = "needs HXU_SIM, HXU_RESCUE and HXU_RULES; takes minutes"]
fn a_part_of_a_sweep_with_the_real_simulator() {
    let (sim, rules) = (var("HXU_SIM"), var("HXU_RULES"));
    let d = dir("sweep");
    let maker = maker_package();
    let old = rescue_image();
    let new = Package::new(Archive::new(vec![another_build(&old.archive.records[0])]));

    let put = |f: &str, b: &[u8]| fs::write(d.join(f), b).unwrap();
    put("old.hxf", &old.to_bytes(None).unwrap());
    put("new.hxf", &new.to_bytes(None).unwrap());
    put("maker.hxf", &maker.to_bytes(None).unwrap());
    let host = gate::host_sha256(&maker.archive.records[0].image);
    let known = include_str!("data/known-sites.txt").replace(&"1".repeat(64), &host);
    put(
        "known.txt",
        known
            .replace(&"2".repeat(64), &maker.sha256_hex())
            .as_bytes(),
    );
    // all 16 partitions are valid: else the client sends no end command, and the parent does not end
    let host = &old.archive.records[0];
    let others = maker.archive.records.iter().filter(|r| r.index > 0);
    let records: Vec<&Record> = [host].into_iter().chain(others).collect();
    card(&d.join("base.img"), &records);

    // the parent: a whole update to its own reset
    let port = free_port();
    let addr = format!("127.0.0.1:{port}");
    let log = fs::File::create(d.join("parent.log")).unwrap();
    let run = Command::new(&sim)
        .current_dir(&d)
        .args(["run", "--exact", "--loader", LOADER, "--forever"])
        .args([
            "--emmc",
            "base.img",
            "--emmc-write-log",
            "parent.hxwlog",
            "--usbip",
            &addr,
        ])
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let mut run = Kill(run);
    let text = || fs::read_to_string(d.join("parent.log")).unwrap();
    while !text().contains("USB/IP server on") {
        assert!(run.0.try_wait().unwrap().is_none(), "{}", text());
        std::thread::sleep(Duration::from_millis(100));
    }
    let hxupdate = env!("CARGO_BIN_EXE_hxupdate");
    let mut client = Command::new(hxupdate);
    client
        .current_dir(&d)
        .args(["update", "new.hxf", "--usbip", &addr, "--rescue-unit"])
        .args([
            "--sim-log",
            "parent.log",
            "--log",
            "parent.upd",
            "--runs",
            "parent-runs.txt",
        ]);
    let (ok, said) = once_attached(&mut client);
    println!("--- client\n{said}");
    assert!(ok, "{said}\n{}", text());
    run.0.wait().unwrap();

    let conf = format!(
        "out = out\npackage = new.hxf\nbase-image = base.img\nwrite-log = parent.hxwlog\n\
         parent-log = parent.log\nparent-update-log = parent.upd\nrules = {}\nkeys = keys\n\
         known-sites = known.txt\nsim = {}\njobs = 2\nport-base = 17340\npoll = 0.5\n\
         with-host = true\nrescue = old.hxf\nmaker = maker.hxf\nrun-args = --loader {LOADER}\n\
         only = logcut:0:hdr-zero:old logcut:0:hdr-final:new\n",
        rules.display(),
        sim.display()
    );
    put("sweep.conf", conf.as_bytes());
    put("keys", b"0s fs 6 press\n0s fs 12 press\n");
    let o = Command::new(hxupdate)
        .args(["sweep-run", "--config"])
        .arg(d.join("sweep.conf"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
    println!("--- sweep\n{said}");
    assert!(
        said.contains("2 recovered, 0 not recovered"),
        "{}",
        d.display()
    );
    fs::remove_dir_all(&d).unwrap();
}
