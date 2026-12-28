//! `hxupdate sweep-run` end to end against a stub simulator and client, on the synthetic
//! two-record package of the log-cut tests. This test binary is the stub: called as
//! `sweep_run stub CTL CMD ...` it plays `helixlt-sim run|emmc-cut` or `hxupdate
//! update|inspect`, printing the documented lines (`run-config:`, `emmc-image:`, `verdict:`,
//! `emmc-out:`, the `emmc-cut` provenance) and answering the USB/IP device-list request. CTL is
//! a file of directives that make it fail on purpose (see [`stub`]); every call is appended to
//! `CTL.calls`.

// Test code over small synthetic data: a panic is a test failure.
#![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;

use hxpkg::partition;
use hxpkg::{Archive, Package};
use hxupdate::gate::{HostImage, MIN_SIM_COMMIT};
use hxupdate::logcut::{self, Desc, WriteLog};
use sha2::{Digest, Sha256};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

/// Write a card image with holes where it is zero: a card is mostly empty, and a sweep makes
/// dozens of images. A failure names the file, for the driver to report.
fn put_image(path: impl AsRef<Path>, img: &[u8]) {
    const BLOCK: usize = 4096;
    let path = path.as_ref();
    let put = || {
        let mut f = fs::File::create(path)?;
        f.set_len(img.len() as u64)?;
        for (k, b) in img.chunks(BLOCK).enumerate() {
            // as slices: a byte loop takes a minute for a whole card in a debug build
            if b != &[0; BLOCK][..b.len()] {
                f.seek(SeekFrom::Start((k * BLOCK) as u64))?;
                f.write_all(b)?;
            }
        }
        Ok(())
    };
    put().unwrap_or_else(|e: std::io::Error| panic!("{}: {e}", path.display()));
}

/// The boilerplate of a finished plain `--exact` simulator log, around `body`.
fn sim_log_head() -> String {
    format!(
        "simulator commit: {MIN_SIM_COMMIT}\nrom: host boot ROM (not modelled) reads=1 writes=0 \
         first_read=0.020000:M4:0x10400000 first_write=- last_read=0.020000:M4:0x10400000\n\
         rom_read: master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 count=1 \
         first=0.020000 last=0.020000\nrom_sites=1 end\nident: reads=0 unsupported=0 \
         first_unsupported=-\nident_sites=0 end\ntiming mode: exact (stub)\n"
    )
}

/// The example known-sites file, whose invented sites the logs of these tests name.
const KNOWN_SITES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/known-sites.txt");

const TIMING: &str =
    "timing: 9 synchronous calls, 0 late (max 0.0 ns); 1 signals, 0 late (max 0.0 ns)";

/// Verdict rules with the milestones that the driver asks for.
const RULES: &[u8] = b"milestone normal-boot pc 1\nmilestone service-reply usb-data-in\n\
    milestone rescue-service pc 2\nmilestone maker-image pc 3\n";

/// Bus-test area entry of a write log.
const BUS_TEST: u64 = 1 << 63 | 4 << 56;
/// A sector outside every partition, written by the end store.
const END_LBA: u64 = 0x8005;
/// A sector outside every partition, written by every normal start.
const BOOT_LBA: u64 = 0x8500;
/// The client the stub plays, in every update log.
const CLIENT: &str = "client: hxupdate 0.1.0 commit=c0ffee binary-sha256=ab12 wire=cd34";
/// The parent's simulator ends at the firmware's own reset.
const RESET: &str = "host m4 stopped: ResetRequested at pc 0x00000000";

/// What a simulator with `--loader` prints instead of the host image's SHA-256.
const LOADER_CHOOSES: &str = "host-image: the loader chooses it (event: start)";

/// The line of start `n` of the unit, with the image `host` from copy 0, `at` seconds in.
fn start_line((at, n): (f64, u32), host: &[u8]) -> String {
    format!(
        "event: {at:.9} s start {n}: copy 0 crc32={:#010x} pc=0x10001000 sp=0x10080000 wdtof=0\n",
        hxpkg::checksum::crc32(host)
    )
}

/// A write log of a run from the image `base` (SHA-256) with these writes.
fn write_log(base: &[u8], writes: &[(u64, Vec<u8>)]) -> Vec<u8> {
    write_log_from(0, base, writes)
}

/// The same with the writes after the time `t0` (picoseconds).
fn write_log_from(t0: u64, base: &[u8], writes: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let mut wl = Vec::new();
    wl.extend_from_slice(b"HXWLOG1\n");
    wl.extend_from_slice(&1u32.to_le_bytes());
    wl.extend_from_slice(&512u32.to_le_bytes());
    wl.extend_from_slice(base);
    let mut c = MIN_SIM_COMMIT.as_bytes().to_vec();
    c.resize(40, 0);
    wl.extend_from_slice(&c);
    for (seq, (lba, data)) in (1u64..).zip(writes) {
        wl.extend_from_slice(&seq.to_le_bytes());
        wl.extend_from_slice(&(t0 + seq * 1000).to_le_bytes());
        wl.extend_from_slice(&lba.to_le_bytes());
        wl.extend_from_slice(data);
    }
    wl
}

/// Apply a write log to `base` as `emmc-cut` does: writes before `at` land, write `at` is
/// torn as `tear`. Returns the image and the other-area count up to `at`.
fn cut_image(base: &[u8], log: &[u8], d: &Desc) -> (Vec<u8>, u64) {
    let mut img = base.to_vec();
    let mut other = 0;
    for e in log[88..].chunks(536) {
        let seq = u64::from_le_bytes(e[0..8].try_into().unwrap());
        let raw = u64::from_le_bytes(e[16..24].try_into().unwrap());
        if seq > d.at {
            break;
        }
        if raw >> 63 != 0 {
            other += 1;
            continue;
        }
        let pos = (raw * 512) as usize;
        if img.len() < pos + 512 {
            img.resize(pos + 512, 0);
        }
        let data: Vec<u8> = if seq < d.at {
            e[24..].to_vec()
        } else {
            let old: [u8; 512] = img[pos..pos + 512].try_into().unwrap();
            let new: [u8; 512] = e[24..].try_into().unwrap();
            logcut::Tear::parse(&d.tear)
                .unwrap()
                .sector(&old, &new, d.seed.unwrap_or(0))
                .to_vec()
        };
        img[pos..pos + 512].copy_from_slice(&data);
    }
    (img, other)
}

/// The stub: `CTL CMD ARGS...`; returns the exit status.
///
/// Directives in CTL, one per line: `brick SHA` (a run from that image never exports the
/// device and ends `bricked`), `brick-nodsp SHA` (the same, only without the DSPs),
/// `client-fail SHA` (the client's update fails on that image), `no-cut ITEM` (the client
/// does not stop at `--sim-cut ITEM`), `no-service` (a booted unit answers no client),
/// `mark SHA` (that image holds the update's end mark: the unit starts normally whatever keys
/// are held, which is out of reach without the DSPs; the start changes the image, so the next
/// one works unless that image is marked too).
mod stub {
    use super::*;

    fn arg<'a>(a: &'a [String], k: &str) -> Option<&'a str> {
        a.iter()
            .position(|x| x == k)
            .and_then(|i| a.get(i + 1))
            .map(String::as_str)
    }

    fn directive(ctl: &str, what: &str, key: &str) -> bool {
        fs::read_to_string(ctl)
            .unwrap_or_default()
            .lines()
            .any(|l| {
                let mut w = l.split_whitespace();
                w.next() == Some(what) && w.next() == Some(key)
            })
    }

    fn flag(ctl: &str, word: &str) -> bool {
        fs::read_to_string(ctl)
            .unwrap_or_default()
            .lines()
            .any(|l| l.trim() == word)
    }

    pub fn main(a: &[String]) -> i32 {
        let ctl = a[0].clone();
        let mut calls = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{ctl}.calls"))
            .unwrap();
        // one write per line: stubs run in parallel
        let line = format!("{}\n", a[1..].join(" "));
        calls.write_all(line.as_bytes()).unwrap();
        let rest = &a[2..];
        if rest.iter().any(|x| x == "--help") {
            return help(&ctl);
        }
        // not in the driver's trial run, which would find it
        let broken = a[1] == "run" && arg(rest, "--time").is_none() && flag(&ctl, "broken-sim");
        assert!(!broken, "the stub simulator is broken");
        match a[1].as_str() {
            "run" => Run::new(&ctl, rest).run(),
            "emmc-cut" => emmc_cut(rest),
            "update" => update(&ctl, rest),
            "inspect" => inspect(rest),
            c => panic!("stub: {c}"),
        }
    }

    /// The options of the simulator that CTL makes the stub know.
    fn help(ctl: &str) -> i32 {
        println!("--verdict-hold --emmc-write-log F");
        if !flag(ctl, "no-read-error") {
            println!("--emmc-read-error F");
        }
        if !flag(ctl, "no-time-file") {
            println!("--time-file F");
        }
        if flag(ctl, "delta") {
            println!("--emmc-delta D --emmc-out-delta F --out-delta F");
        }
        if flag(ctl, "batch") {
            println!("--plan FILE");
        }
        0
    }

    /// `hxupdate inspect`: a session bound to the simulator's log.
    fn inspect(a: &[String]) -> i32 {
        let mut s = TcpStream::connect(arg(a, "--usbip").unwrap()).unwrap();
        let served = talk(&mut s, "HELLO") == "OK";
        if served {
            let b = fs::read(arg(a, "--sim-log").unwrap()).unwrap();
            let log = format!(
                "inspect: result=ok protocol-id=0x00000001 partitions=16 closed=true\n\
                 sim-log: bytes={} sha256={}\n",
                b.len(),
                sha(&b)
            );
            fs::write(arg(a, "--log").unwrap(), log).unwrap();
        }
        talk(&mut s, "DONE INSPECT");
        i32::from(!served)
    }

    fn emmc_cut(a: &[String]) -> i32 {
        let run = CutRun {
            base: fs::read(arg(a, "--base").unwrap()).unwrap(),
            log: fs::read(arg(a, "--log").unwrap()).unwrap(),
        };
        let erased = arg(a, "--erased-byte").unwrap();
        if let Some(plan) = arg(a, "--plan") {
            let delta = a.iter().any(|x| x == "--delta");
            for l in fs::read_to_string(plan).unwrap().lines() {
                let w: Vec<&str> = l.split_whitespace().collect();
                let seed = Some(w[2]).filter(|s| *s != "-");
                run.cut(&cut_at(w[0], (w[1], erased), seed), (w[3], delta));
            }
            return 0;
        }
        let out = match arg(a, "--out-delta") {
            Some(o) => (o, true),
            None => (arg(a, "--out").unwrap(), false),
        };
        let (at, tear) = (arg(a, "--at").unwrap(), arg(a, "--tear").unwrap());
        run.cut(&cut_at(at, (tear, erased), arg(a, "--seed")), out);
        0
    }

    /// The cut at write `at`, torn as `tear`, an erased sector reading `erased`.
    fn cut_at(at: &str, (tear, erased): (&str, &str), seed: Option<&str>) -> Desc {
        // the names that emmc-cut knows
        assert!(!["erased-ff", "unreadable"].contains(&tear), "{tear}");
        let tear = match (tear, erased) {
            ("erased", "0xff") => "erased-ff",
            (t, "0x00" | "0xff") => t,
            (_, e) => panic!("--erased-byte {e}"),
        };
        Desc {
            record: String::new(),
            role: String::new(),
            tear: tear.into(),
            at: at.parse().unwrap(),
            seed: seed.map(|s| s.parse().unwrap()),
        }
    }

    /// The run that `emmc-cut` cuts: its input image and its write log.
    struct CutRun {
        base: Vec<u8>,
        log: Vec<u8>,
    }

    impl CutRun {
        /// Write cut `d` to `out`, as a delta if so, and print its provenance.
        fn cut(&self, d: &Desc, (out, delta): (&str, bool)) {
            let (img, other) = cut_image(&self.base, &self.log, d);
            if delta {
                put_image(out, &write_delta(&self.base, &img));
            } else {
                put_image(out, &img);
            }
            let e = &self.log[88 + 536 * (d.at as usize - 1)..];
            let lba = u64::from_le_bytes(e[16..24].try_into().unwrap());
            println!(
                "emmc-cut base={} log={} at={} lba={lba:#x} tear={} seed={} changed-sectors=1 \
                 delta-sha256=00 erases=0 other-area={other} out={}",
                sha(&self.base),
                sha(&self.log),
                d.at,
                d.made_as().0,
                d.seed.map_or("-".into(), |s| s.to_string()),
                sha(&img)
            );
        }
    }

    /// An image delta (`HXDELT1`, the simulator's format 1) of `img` against `base`.
    fn write_delta(base: &[u8], img: &[u8]) -> Vec<u8> {
        let mut secs = Vec::new();
        for (k, s) in img.chunks(512).enumerate() {
            let b = base
                .get(k * 512..(k * 512 + 512).min(base.len()))
                .unwrap_or(&[]);
            let mut old = b.to_vec();
            old.resize(512, 0);
            if old != s {
                secs.push((k as u64, s.to_vec()));
            }
        }
        let mut h = b"HXDELT1\n".to_vec();
        h.extend_from_slice(&1u32.to_le_bytes());
        h.extend_from_slice(&512u32.to_le_bytes());
        h.extend_from_slice(&Sha256::digest(base));
        h.extend_from_slice(&Sha256::digest(img));
        for n in [img.len() as u64, base.len() as u64, secs.len() as u64] {
            h.extend_from_slice(&n.to_le_bytes());
        }
        h.resize(128, 0);
        for (k, s) in secs {
            h.extend_from_slice(&k.to_le_bytes());
            h.extend_from_slice(&s);
        }
        h
    }

    /// The image a delta stands for.
    fn read_delta(base: &[u8], d: &[u8]) -> Vec<u8> {
        assert_eq!(&d[..8], b"HXDELT1\n");
        assert_eq!(&d[16..48], &Sha256::digest(base)[..]);
        let len = u64::from_le_bytes(d[80..88].try_into().unwrap()) as usize;
        let mut img = base.to_vec();
        img.resize(len, 0);
        for e in d[128..].chunks(520) {
            let k = u64::from_le_bytes(e[..8].try_into().unwrap()) as usize;
            img[k * 512..k * 512 + 512].copy_from_slice(&e[8..]);
        }
        img
    }

    /// One request to the stub simulator; its one-line answer.
    pub fn talk(s: &mut TcpStream, msg: &str) -> String {
        writeln!(s, "{msg}").unwrap();
        let mut r = String::new();
        BufReader::new(s).read_line(&mut r).unwrap();
        r.trim().to_string()
    }

    /// The image a run starts from, and the file that names it.
    fn image(a: &[String]) -> (&str, Vec<u8>) {
        let path = arg(a, "--emmc").unwrap();
        let img = fs::read(path).unwrap();
        match arg(a, "--emmc-delta") {
            Some(d) => (d, read_delta(&img, &fs::read(d).unwrap())),
            None => (path, img),
        }
    }

    /// Print the run's configuration line; whether switches are held.
    fn print_config(a: &[String], no_dsp: bool) -> bool {
        let inputs = fs::read(arg(a, "--inputs").unwrap()).unwrap();
        let keys = !inputs.is_empty();
        let rules = arg(a, "--verdict").map(|p| sha(&fs::read(p).unwrap()));
        let dsp = if no_dsp { "off" } else { "on" };
        let switches = if keys { "FS6,FS12" } else { "-" };
        println!(
            "run-config: dsp={dsp} inputs={} script=- window=off usbip=on \
             switches={switches} verdict={}{}{}",
            sha(&inputs),
            rules.as_deref().unwrap_or("-"),
            arg(a, "--emmc-read-error").map_or(String::new(), |f| format!(" emmc-read-error={f}")),
            // as the simulator: options for the unit only when given, with their text as it is
            ["--chip-restarts", "--loader"]
                .into_iter()
                .filter_map(|o| Some(format!(" {}={}", &o[2..], arg(a, o)?)))
                .collect::<String>()
        );
        keys
    }

    /// One `helixlt-sim run` of the stub.
    struct Run<'a> {
        ctl: &'a str,
        a: &'a [String],
        img: Vec<u8>,
        /// SHA-256 of the image it starts from.
        from: String,
        no_dsp: bool,
        /// Starts in update mode: the keys are held, and the image holds no end mark.
        recovery: bool,
        /// Never exports the device.
        silent: bool,
        /// Ends `bricked`.
        brick: bool,
        /// Answered a client after a normal start.
        served: bool,
        /// What the client says it did ([`update`]).
        done: String,
        /// The rescue image starts: record 0 of the card is that of a package `rescue` names.
        rescue: bool,
        /// Its time is over ([`Run::hand_over`]) and the maker's firmware runs.
        handed: bool,
    }

    impl<'a> Run<'a> {
        /// Read the inputs; print the head of the log.
        fn new(ctl: &'a str, a: &'a [String]) -> Self {
            let (path, img) = image(a);
            let from = sha(&img);
            let no_dsp = a.iter().any(|x| x == "--no-dsp");
            print!("{}", sim_log_head());
            let keys = print_config(a, no_dsp);
            println!("emmc-image: {path} sha256={from}");
            let ours = rescue_in(ctl);
            let running = ours.iter().find(|r| img.starts_with(&r.partition_bytes()));
            if !ours.is_empty() {
                let maker = vendor_package();
                let maker = &maker.archive.records[0].image;
                let host = running.map_or(maker, |r| &r.image);
                let named = format!("host-image: record 0 sha256={}", sha(host));
                if arg(a, "--loader").is_none() {
                    println!("{named}");
                } else {
                    // CTL `loader-names`: a simulator that names the image at the start as well
                    let names = flag(ctl, "loader-names");
                    println!("{}", if names { &named } else { LOADER_CHOOSES });
                    print!("{}", start_line((0.001812, 1), host));
                }
            }
            // the driver's trial run ends before anything happens
            if arg(a, "--time").is_some() {
                if arg(a, "--verdict").is_some() && arg(a, "--usbip").is_none() {
                    println!(
                        "helixlt-sim: USB rules need a USB host (--usbip or usb script lines)"
                    );
                    std::process::exit(2);
                }
                println!("{TIMING}\nstopped at 0.100000 s simulated\nverdict: undecided");
                std::process::exit(11);
            }
            let rescue = running.is_some();
            let handed = running.is_some_and(|r| Self::hand_over((ctl, a), &img, &r.image));
            let marked = keys && directive(ctl, "mark", &from);
            let dspless = no_dsp && (marked || directive(ctl, "brick-nodsp", &from));
            let silent = dspless || directive(ctl, "brick", &from);
            Self {
                ctl,
                a,
                img,
                from,
                no_dsp,
                recovery: keys && !marked,
                silent,
                brick: silent && !marked,
                served: false,
                done: "NOTHING".into(),
                rescue: rescue && !handed,
                handed,
            }
        }

        /// The time of the rescue image `host` ends without a client: always with a valid record 1 if CTL
        /// says `hand-over`, for that is what such a sweep waits for, and with a damaged one if the driver asks
        /// for the simulated time. The unit starts again; whether the maker's firmware then runs.
        fn hand_over((ctl, a): (&str, &[String]), img: &[u8], host: &[u8]) -> bool {
            let restarts = arg(a, "--chip-restarts").is_some() && flag(ctl, "hand-over");
            let maker = part(&vendor_package(), &[1]).archive.records[0].partition_bytes();
            let at = partition::for_record(1).unwrap().header_lba as usize * 512;
            let valid = img[at..].starts_with(&maker);
            let clock = arg(a, "--time-file");
            assert!(!(valid && clock.is_some()), "nothing to wait for");
            if !restarts || !(valid || clock.is_some()) {
                return false;
            }
            println!("event: 60.400000000 s reset 1: watchdog time-out wdtof=1");
            if flag(ctl, "loader-names") {
                println!("host-image: record 0 sha256={}", sha(host));
            }
            print!("{}", start_line((60.5, 2), host));
            if valid {
                println!("62.500000 s milestone maker-image");
                println!("70.250000 s milestone normal-boot");
            }
            clock
                .into_iter()
                .for_each(|f| fs::write(f, "121.000000\n").unwrap());
            valid
        }

        /// The exit status; the client gets its last answer once the run's files are written.
        fn run(mut self) -> i32 {
            if self.silent {
                std::thread::sleep(std::time::Duration::from_millis(30));
                self.finish();
                return 0;
            }
            if self.stops() {
                self.done = "WROTE".into();
                self.finish();
                return 0;
            }
            if self.held() {
                println!("7.297459 s milestone normal-boot");
            }
            let mut client = self.serve();
            self.finish();
            writeln!(client, "OK").unwrap();
            0
        }

        /// A boot held open for a client session (sweep-run's boots): only these log their writes.
        fn held(&self) -> bool {
            self.a.iter().any(|x| x == "--emmc-write-log")
        }

        /// The rules of an install stop a run of the rescue image as soon as it is on USB, unless
        /// the verdict is held.
        fn stops(&self) -> bool {
            let has = |o: &str| self.a.iter().any(|x| x == o);
            let judged = has("--verdict") && !has("--verdict-hold");
            self.rescue && judged && flag(self.ctl, "stop")
        }

        /// Serve until a client is done; that client.
        fn serve(&mut self) -> TcpStream {
            let l = TcpListener::bind(arg(self.a, "--usbip").unwrap()).unwrap();
            loop {
                let (s, _) = l.accept().unwrap();
                if let Some(s) = self.session(s) {
                    return s;
                }
            }
        }

        /// One connection: the USB/IP device-list request, or a client's lines. The client if it
        /// is done.
        fn session(&mut self, mut s: TcpStream) -> Option<TcpStream> {
            let mut h = [0u8; 4];
            s.read_exact(&mut h).unwrap();
            if h == [0x01, 0x11, 0x80, 0x05] {
                let mut rest = [0u8; 4];
                s.read_exact(&mut rest).unwrap();
                s.write_all(&[0x01, 0x11, 0, 0x05, 0, 0, 0, 0, 0, 0, 0, 1])
                    .unwrap();
                return None;
            }
            let lines = BufReader::new(h.chain(s.try_clone().unwrap())).lines();
            for line in lines {
                let line = line.unwrap();
                if let Some(done) = line.trim().strip_prefix("DONE ") {
                    self.done = done.to_string();
                    return Some(s);
                }
                assert_eq!(line.trim(), "HELLO");
                writeln!(s, "{}", self.hello()).unwrap();
            }
            None
        }

        /// The answer to a client's first line.
        fn hello(&mut self) -> &'static str {
            let mute = self.held() && flag(self.ctl, "no-service");
            if mute || directive(self.ctl, "client-fail", &self.from) {
                return "FAIL";
            }
            if self.held() {
                println!("7.512000 s milestone service-reply");
                self.served = true;
            }
            if self.rescue && !self.held() {
                return "RESCUE";
            }
            "OK"
        }

        /// End the run: apply what the client did, print the verdict, save the image.
        fn finish(&mut self) {
            let done = self.done.clone();
            let words: Vec<&str> = done.split(' ').collect();
            match words[..] {
                ["WROTE", p] => self.install(p, &|_| true),
                // the records before the open one are whole
                ["CUT", open, p, begun] => {
                    let begun: Vec<u32> = begun.split(',').flat_map(str::parse).collect();
                    let open: Option<u32> = open.parse().ok();
                    self.install(p, &|r| begun.contains(&r) && Some(r) != open);
                    if let Some(r) = open {
                        self.fill(partition::for_record(r).unwrap().header_lba, 0);
                    }
                }
                _ => {}
            }
            if let Some(p) = arg(self.a, "--emmc-write-log") {
                let wl = write_log(&Sha256::digest(&self.img), &[(BOOT_LBA, vec![0x42; 512])]);
                self.fill(BOOT_LBA, 0x42);
                fs::write(p, &wl).unwrap();
                println!("emmc-write-log: {p} writes=1 sha256={}", sha(&wl));
            }
            if arg(self.a, "--verdict").is_some() {
                let (word, milestones) = self.verdict();
                println!("verdict: {word} reason=\"stub\" at=1.0 milestones={milestones}");
            }
            self.save();
            if let Some(f) = arg(self.a, "--emmc-read-error") {
                // an update writes the sectors of its records, which heals them
                let lba = u64::from_str_radix(&f[2..f.find('+').unwrap()], 16).unwrap();
                let in_records = hxupdate::untouched::in_any_partition(lba);
                let left = u8::from(!(done.starts_with("WROTE") && in_records));
                println!("emmc-read-errors: sectors=1 failed-reads=1 unreadable-at-end={left}");
            }
            if !self.silent {
                println!("stopping on signal at 190.000000 s");
            }
            println!("{TIMING}");
        }

        /// Fill sector `lba` with `byte`.
        fn fill(&mut self, lba: u64, byte: u8) {
            let at = lba as usize * 512;
            self.img[at..at + 512].fill(byte);
        }

        /// Put the records of the package file `p` for which `f` holds in place.
        fn install(&mut self, p: &str, f: &dyn Fn(u32) -> bool) {
            let pkg = Package::parse(&fs::read(p).unwrap()).unwrap();
            for r in pkg.archive.records.iter().filter(|r| f(r.index)) {
                let at = partition::for_record(r.index).unwrap().header_lba as usize * 512;
                let b = r.partition_bytes();
                let len = self.img.len().max(at + b.len());
                self.img.resize(len, 0);
                self.img[at..at + b.len()].copy_from_slice(&b);
            }
        }

        /// The verdict and the milestones.
        fn verdict(&self) -> (&'static str, &'static str) {
            if self.brick {
                return ("bricked", "-");
            }
            if self.handed {
                assert!(
                    !self.recovery && !self.no_dsp,
                    "keys held for the rescue image"
                );
                return (
                    "recovered",
                    "usb-attached,rescue-service,maker-image,normal-boot,service-reply",
                );
            }
            if self.rescue && !self.held() {
                // held keys make the rescue image start the maker's firmware
                assert!(
                    !self.recovery && !self.no_dsp,
                    "keys held for the rescue image"
                );
                // the rules of an install call the start of the service a normal one
                return match (self.done.starts_with("WROTE"), flag(self.ctl, "stop")) {
                    (true, false) => ("recovered", "usb-attached,rescue-service"),
                    (true, true) => ("recovered", "usb-attached,rescue-service,normal-boot"),
                    (false, _) => ("undecided", "usb-attached,rescue-service"),
                };
            }
            if self.recovery {
                return match (self.done.starts_with("WROTE"), self.no_dsp) {
                    (true, true) => ("recovered", "update-mode-forced,usb-attached"),
                    (true, false) => ("recovered", "update-mode-forced,usb-attached,normal-boot"),
                    (false, _) => ("undecided", "update-mode-forced,usb-attached"),
                };
            }
            match (self.served, self.no_dsp) {
                (true, _) => ("recovered", "usb-attached,normal-boot,service-reply"),
                // the start went on where only a run with the DSPs is exact
                (false, true) => ("undecided", "-"),
                (false, false) => ("recovered", "usb-attached,normal-boot"),
            }
        }

        /// Write the image where the options say, whole or as a delta.
        fn save(&self) {
            let whole = arg(self.a, "--emmc-out").map(|o| (o, self.img.clone()));
            let delta = arg(self.a, "--emmc-out-delta").map(|o| {
                let base = fs::read(arg(self.a, "--emmc").unwrap()).unwrap();
                (o, write_delta(&base, &self.img))
            });
            for (o, bytes) in whole.into_iter().chain(delta) {
                put_image(o, &bytes);
                println!("emmc-out: {o} sha256={}", sha(&self.img));
            }
        }
    }

    const PIPE: &str = "pipe: repeats=0 trailing=0 foreign=0\n";

    /// The log lines of these records.
    fn record_lines(recs: &[u32]) -> String {
        recs.iter()
            .map(|r| format!("= record {r}: 0x1800 bytes\n"))
            .collect()
    }

    /// `hxupdate update`: tells the stub simulator what it did.
    fn update(ctl: &str, a: &[String]) -> i32 {
        let pkg_path = &a[0];
        let pkg = Package::parse(&fs::read(pkg_path).unwrap()).unwrap();
        let recs: Vec<u32> = pkg.archive.records.iter().map(|r| r.index).collect();
        let has = |k: &str| a.iter().any(|x| x == k);
        let mut s = TcpStream::connect(arg(a, "--usbip").unwrap()).unwrap();
        let head = format!(
            "{CLIENT}\npackage: sha256={}\ninspect: {}\nsequence: spec3\n",
            pkg.sha256_hex(),
            if has("--reduced-inspect") {
                "reduced"
            } else {
                "full"
            }
        );
        let log = |text: &str| fs::write(arg(a, "--log").unwrap(), format!("{head}{text}{PIPE}"));
        // as the real client: records 0/1 go only with an option, and the order is the unit's
        let host = recs.iter().any(|r| *r <= 1);
        let kept = host && !has("--send-host-records") && !has("--rescue-unit");
        let answer = talk(&mut s, "HELLO");
        if answer == "FAIL" || kept || (answer == "RESCUE") != has("--rescue-unit") {
            log("error: stub failure\n").unwrap();
            talk(&mut s, "DONE FAILED");
            return 1;
        }
        // the rescue image keeps the maker's record 1 while it is in record 0
        if recs == [1] && has("--rescue-unit") && !flag(ctl, "takes-record-1") {
            let why =
                "the rescue image allows no host record: record 1: record 1 is valid and stays \
                       the way back while record 0 holds the rescue image (2)";
            log(&format!("refused after cmd 2, nothing written: {why}\n")).unwrap();
            talk(&mut s, "DONE REFUSED");
            return 1;
        }
        let (mut order, mut hosts): (Vec<u32>, Vec<u32>) = recs.iter().partition(|r| **r > 1);
        if !(has("--rescue-unit") || has("--record0-first")) {
            hosts.reverse();
        }
        order.append(&mut hosts);
        let recs = order;
        let list: Vec<String> = recs.iter().map(u32::to_string).collect();
        if let Some(cut) = arg(a, "--sim-cut").filter(|c| !directive(ctl, "no-cut", c)) {
            let (begun, open) = begun_at(cut, &recs);
            log(&format!("{}SIM-CUT {cut}\n", record_lines(&begun))).unwrap();
            let r = open.map_or("-".into(), |r| r.to_string());
            let begun: Vec<String> = begun.iter().map(u32::to_string).collect();
            talk(
                &mut s,
                &format!("DONE CUT {r} {pkg_path} {}", begun.join(",")),
            );
            println!("SIM-CUT {cut}");
            return 3;
        }
        let end = if has("--no-reset") {
            "close: closed by both sides\n"
        } else {
            "> cmd 10 End { flag: 1, extra: 0 } [12 bytes] aa\n"
        };
        log(&format!(
            "{}{end}update: complete records={} chunks=1\n",
            record_lines(&recs),
            list.join(",")
        ))
        .unwrap();
        talk(&mut s, &format!("DONE WROTE {pkg_path}"));
        0
    }

    /// Record 0 of each package that the control file names as a rescue image's.
    fn rescue_in(ctl: &str) -> Vec<hxpkg::Record> {
        let text = fs::read_to_string(ctl).unwrap_or_default();
        let paths = text.lines().filter_map(|l| l.strip_prefix("rescue "));
        paths
            .map(|p| Package::parse(&fs::read(p).unwrap()).unwrap())
            .map(|p| p.archive.record(0).unwrap().clone())
            .collect()
    }

    /// The records an update of `recs` has begun when it stops at `cut`, and the one left open.
    fn begun_at(cut: &str, recs: &[u32]) -> (Vec<u32>, Option<u32>) {
        let open = match cut {
            "before-cmd:7" | "before-cmd:9" => Some(recs[0]),
            "before-cmd:10" => return (recs.to_vec(), None),
            c => c
                .strip_prefix("abort:")
                .map(|r| r.split(':').next().unwrap().parse().unwrap()),
        };
        let n = open.map_or(0, |r| recs.iter().position(|x| *x == r).unwrap() + 1);
        (recs[..n].to_vec(), open)
    }
}

/// A sweep's inputs: the package (records 2 and 4), the parent's input image (it already
/// holds the package: the update writes the same version again), the parent's write log and
/// logs, rules, keys and the configuration.
struct World {
    dir: PathBuf,
    pkg: Package,
    ctl: PathBuf,
    config: PathBuf,
    out: PathBuf,
    /// Holds this world's block of ports ([`free_ports`]).
    _ports: TcpListener,
}

/// `n` consecutive ports below those that the system gives to any program's connections, and the
/// listener on the port before them, which keeps every other run of these tests off them.
fn free_ports(n: u16) -> (u16, TcpListener) {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    let first = (std::process::id() ^ t) % 1000;
    let free = |p: u16| TcpListener::bind(("127.0.0.1", p)).ok();
    (0..1000)
        .map(|k| 16000 + ((first + k) % 1000) as u16 * 16)
        .find_map(|b| {
            let guard = free(b)?;
            (1..=n)
                .all(|i| free(b + i).is_some())
                .then_some((b + 1, guard))
        })
        .unwrap()
}

fn world(name: &str) -> World {
    world_of(name, false)
}

/// The parent's input image: every record in place, one start-up byte; `settled`: also what a
/// normal start writes.
fn base_image(pkg: &Package, settled: bool) -> Vec<u8> {
    let p4 = partition::for_record(4).unwrap();
    let mut img = vec![0; ((p4.data_lba + p4.extent()) * 512) as usize];
    let mut put = |at: u64, b: &[u8]| img[at as usize..at as usize + b.len()].copy_from_slice(b);
    for r in &pkg.archive.records {
        let p = partition::for_record(r.index).unwrap();
        assert_eq!(p.data_lba, p.header_lba + 1);
        put(p.header_lba * 512, &r.partition_bytes());
    }
    // sector 0 is record 0's header
    if pkg.archive.record(0).is_none() {
        put(3, &[0x5a]);
    }
    if settled {
        put(BOOT_LBA * 512, &[0x42; 512]);
    }
    img
}

/// The writes of the parent's update of `pkg`: a start-up write, a bus test, per record the
/// header zeroed, its data, its header; two end-store writes.
fn parent_writes(pkg: &Package, twin_first: bool) -> Vec<(u64, Vec<u8>)> {
    let zero = |lba: u64| (lba, vec![0; 512]);
    let mut writes = vec![zero(END_LBA), zero(BUS_TEST)];
    // the order for a unit with the rescue image; without host records it is every unit's
    let (mut host, data): (Vec<_>, Vec<_>) = pkg.archive.records.iter().partition(|r| r.index <= 1);
    if twin_first {
        host.reverse();
    }
    for r in data.into_iter().chain(host) {
        let p = partition::for_record(r.index).unwrap();
        let mut b = r.partition_bytes();
        b.resize(b.len().div_ceil(512) * 512, 0);
        let sectors = b.chunks(512).map(<[u8]>::to_vec);
        let mut sectors = (p.header_lba..).zip(sectors);
        let header = sectors.next().unwrap();
        writes.push(zero(p.header_lba));
        writes.extend(sectors);
        writes.push(header);
    }
    writes.extend([zero(END_LBA), zero(END_LBA)]);
    writes
}

/// The parent run from the image `base` in `dir`: its write log and the logs of simulator and
/// client.
fn parent_run(dir: &Path, pkg: &Package, base: &[u8]) {
    parent_run_of(dir, (pkg, base), (false, 0));
}

/// The same with record 1 before record 0 if `twin_first`, and the writes after the time `t0`.
fn parent_run_of(dir: &Path, (pkg, base): (&Package, &[u8]), (twin_first, t0): (bool, u64)) {
    let writes = parent_writes(pkg, twin_first);
    let wl = write_log_from(t0, &Sha256::digest(base), &writes);
    fs::write(dir.join("w.hxwlog"), &wl).unwrap();
    let sim = format!(
        "{}run-config: dsp=on inputs=- script=- window=off usbip=on switches=- verdict=-\n\
         emmc-image: base.img sha256={}\nemmc-write-log: w.hxwlog writes={} sha256={}\n\
         {RESET}\n{TIMING}\n",
        sim_log_head(),
        sha(base),
        writes.len(),
        sha(&wl)
    );
    fs::write(dir.join("parent.log"), sim).unwrap();
    let records = &pkg.archive.records;
    let heads: String = records
        .iter()
        .map(|r| format!("= record {}: {:#x} bytes\n", r.index, r.size))
        .collect();
    // in the order written ([`parent_writes`])
    let (mut host, data): (Vec<u32>, Vec<u32>) =
        records.iter().map(|r| r.index).partition(|i| *i <= 1);
    if twin_first {
        host.reverse();
    }
    let list: Vec<String> = data.iter().chain(&host).map(u32::to_string).collect();
    let client = format!(
        "{CLIENT}\npackage: sha256={}\ninspect: full\nsequence: spec3\n{heads}\
         > cmd 10 End {{ flag: 1, extra: 0 }} [12 bytes] aa\nupdate: complete records={} chunks=2\n\
         pipe: repeats=0 trailing=0 foreign=0\n",
        pkg.sha256_hex(),
        list.join(",")
    );
    fs::write(dir.join("parent.upd"), client).unwrap();
}

/// `settled`: the parent's input image already holds what a normal start writes.
fn world_of(name: &str, settled: bool) -> World {
    let full = hxupdate::testpkg::synth_package(0x0300_0000, 0x0102);
    let of = |p: &Package, idx: &[u32]| {
        let recs = p.archive.records.iter().filter(|r| idx.contains(&r.index));
        Package::new(Archive::new(recs.cloned().collect()))
    };
    let pkg = of(&full, &[2, 4]);
    world_with(name, settled, (pkg.clone(), pkg, ""))
}

/// The install of an image of ours into record 0 of a card with the host copies `held`; the
/// vendor package is `vendor.hxf`.
fn install_world(name: &str, held_ours: bool) -> World {
    let vendor = hxupdate::testpkg::synth_package(0x0300_0000, 0x0102);
    let ours = hxupdate::testpkg::with_rescue_stand_in(&vendor);
    let of = |p: &Package, idx: &[u32]| {
        let recs = p.archive.records.iter().filter(|r| idx.contains(&r.index));
        Package::new(Archive::new(recs.cloned().collect()))
    };
    let held = if held_ours { &ours } else { &vendor };
    let w = world_with(
        name,
        false,
        (
            of(&ours, &[0]),
            of(held, &[0, 1]),
            "with-host = true\nmaker = vendor.hxf\nrun-args = --loader check=crc,fallback=on\n",
        ),
    );
    fs::write(w.dir.join("vendor.hxf"), vendor.to_bytes(None).unwrap()).unwrap();
    let log = fs::read_to_string(w.dir.join("parent.log")).unwrap();
    let maker = &held.archive.records[0].image;
    let log = format!(
        "{LOADER_CHOOSES}\n{}{log}",
        start_line((0.001812, 1), maker)
    );
    fs::write(w.dir.join("parent.log"), log).unwrap();
    parent_had(&w, INSTALL_OPTIONS);
    // once the image is whole in record 0 it is what starts
    let ctl = format!("rescue {}\nstop\n", w.dir.join("pkg.hxf").display());
    fs::write(&w.ctl, ctl).unwrap();
    w
}

/// The options for the unit of an [`install_world`].
const INSTALL_OPTIONS: &str = "loader=check=crc,fallback=on";

/// The parent run of `w` had the options of `run` that `text` names, as the simulator writes them.
fn parent_had(w: &World, options: &str) {
    let f = w.dir.join("parent.log");
    let log = fs::read_to_string(&f).unwrap();
    let log = log.replacen(" verdict=-\n", &format!(" verdict=- {options}\n"), 1);
    assert!(log.contains(options), "{log}");
    fs::write(f, log).unwrap();
}

/// The maker's whole package of these worlds.
fn vendor_package() -> Package {
    hxupdate::testpkg::synth_package(0x0300_0000, 0x0102)
}

/// The records `idx` of `p`.
fn part(p: &Package, idx: &[u32]) -> Package {
    let recs = p.archive.records.iter().filter(|r| idx.contains(&r.index));
    Package::new(Archive::new(recs.cloned().collect()))
}

/// Way back (b): the maker's package written by the maker's firmware, which the rescue image in record 0 of
/// the card started after its time.
fn maker_way_back_world(name: &str, twin_first: bool) -> World {
    let vendor = vendor_package();
    let ours = hxupdate::testpkg::with_rescue_stand_in(&vendor);
    let of = [0, 1, 2, 4];
    let more = "trial = true\nwith-host = true\nrescue = rescue.hxf\nby-maker = true\n\
                run-args = --loader check=crc,fallback=on --chip-restarts 1\n";
    let w = world_with(name, false, (part(&vendor, &of), part(&ours, &of), more));
    let rescue = part(&ours, &[0]);
    fs::write(w.dir.join("rescue.hxf"), rescue.to_bytes(None).unwrap()).unwrap();
    let ctl = format!("rescue {}\nhand-over\n", w.dir.join("rescue.hxf").display());
    fs::write(&w.ctl, ctl).unwrap();
    let base = fs::read(w.dir.join("base.img")).unwrap();
    let t0 = 71_000_000_000_000;
    parent_run_of(&w.dir, (&w.pkg, &base), (twin_first, t0));
    let log = fs::read_to_string(w.dir.join("parent.log")).unwrap();
    let image = &rescue.archive.record(0).unwrap().image;
    let starts = [(0.001812, 1), (60.5, 2)]
        .map(|s| start_line(s, image))
        .concat();
    let log = format!("{LOADER_CHOOSES}\n{starts}62.500000 s milestone maker-image\n{log}");
    fs::write(w.dir.join("parent.log"), log).unwrap();
    parent_had(&w, "chip-restarts=1 loader=check=crc,fallback=on");
    w
}

/// A rescue image that another one writes over itself; the maker's package is `vendor.hxf`.
fn self_update_world(name: &str) -> World {
    let vendor = vendor_package();
    let ours = hxupdate::testpkg::with_rescue_stand_in(&vendor);
    let newer = hxupdate::testpkg::packaged_rescue(&vendor, [9; 32]);
    let more = "with-host = true\nrescue = rescue.hxf\nmaker = vendor.hxf\n\
                run-args = --loader check=header,fallback=on\n";
    let w = world_with(name, false, (newer, part(&ours, &[0, 1]), more));
    let put = |f: &str, p: &Package| fs::write(w.dir.join(f), p.to_bytes(None).unwrap()).unwrap();
    put("rescue.hxf", &part(&ours, &[0]));
    put("vendor.hxf", &vendor);
    let d = w.dir.display();
    fs::write(
        &w.ctl,
        format!("rescue {d}/rescue.hxf\nrescue {d}/pkg.hxf\n"),
    )
    .unwrap();
    let log = fs::read_to_string(w.dir.join("parent.log")).unwrap();
    let image = &ours.archive.record(0).unwrap().image;
    let log = format!(
        "{LOADER_CHOOSES}\n{}{log}",
        start_line((0.001812, 1), image)
    );
    fs::write(w.dir.join("parent.log"), log).unwrap();
    parent_had(&w, "loader=check=header,fallback=on");
    w
}

/// The maker's package written back by the rescue image, which is in record 0 of the card.
fn way_back_world(name: &str) -> World {
    let vendor = hxupdate::testpkg::synth_package(0x0300_0000, 0x0102);
    let ours = hxupdate::testpkg::with_rescue_stand_in(&vendor);
    let of = |p: &Package, idx: &[u32]| {
        let recs = p.archive.records.iter().filter(|r| idx.contains(&r.index));
        Package::new(Archive::new(recs.cloned().collect()))
    };
    let more = "trial = true\nwith-host = true\nrescue = rescue.hxf\n\
                run-args = --loader fallback=crc\n";
    let w = world_with(
        name,
        false,
        (of(&vendor, &[0, 1, 2]), of(&ours, &[0, 1, 2]), more),
    );
    let rescue = of(&ours, &[0]);
    fs::write(w.dir.join("rescue.hxf"), rescue.to_bytes(None).unwrap()).unwrap();
    let ctl = format!("rescue {}\n", w.dir.join("rescue.hxf").display());
    fs::write(&w.ctl, ctl).unwrap();
    // the parent run names the image that wrote
    let log = fs::read_to_string(w.dir.join("parent.log")).unwrap();
    let image = &rescue.archive.record(0).unwrap().image;
    let log = format!(
        "{LOADER_CHOOSES}\n{}{log}",
        start_line((0.001812, 1), image)
    );
    fs::write(w.dir.join("parent.log"), log).unwrap();
    parent_had(&w, "loader=fallback=crc");
    w
}

/// `pkg` written to a card that holds `held`, with more configuration lines.
fn world_with(name: &str, settled: bool, (pkg, held, more): (Package, Package, &str)) -> World {
    let dir = std::env::temp_dir().join(format!("hxu-sweeprun-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let base = base_image(&held, settled);
    parent_run(&dir, &pkg, &base);
    let ctl = dir.join("ctl");
    let exe = std::env::current_exe().unwrap();
    let stub = format!("{} stub {}", exe.display(), ctl.display());
    let config = dir.join("sweep.conf");
    let (port, guard) = free_ports(3);
    let text = format!(
        "# the sweep of the synthetic package\nout = out\npackage = pkg.hxf\n\
         base-image = base.img\nwrite-log = w.hxwlog\nparent-log = parent.log\n\
         parent-update-log = parent.upd\nrules = rules\nkeys = keys\n\
         known-sites = {KNOWN_SITES}\nsim = {stub}\n\
         client = {stub}\nclient-args = --service-port 0x1234\njobs = 3\nport-base = {}\n\
         poll = 0.02\nexport-timeout = 20\nboot-timeout = 60\nstop-timeout = 10\n{more}",
        port
    );
    let put = |p: &Path, b: &[u8]| fs::write(p, b).unwrap();
    put(&dir.join("pkg.hxf"), &pkg.to_bytes(None).unwrap());
    put_image(dir.join("base.img"), &base);
    put(&dir.join("rules"), RULES);
    put(&dir.join("keys"), b"hold FS6 FS12 at power-on\n");
    put(&dir.join("empty"), b"");
    put(&ctl, b"");
    put(&config, text.as_bytes());
    World {
        out: dir.join("out"),
        dir,
        pkg,
        ctl,
        config,
        _ports: guard,
    }
}

impl World {
    /// Appends a `key = value` line to the sweep configuration.
    fn set(&self, line: &str) {
        let mut c = fs::read_to_string(&self.config).unwrap();
        c.push_str(line);
        c.push('\n');
        fs::write(&self.config, c).unwrap();
    }

    /// Run `hxupdate sweep-run`; its success and output.
    fn sweep(&self) -> (bool, String) {
        let o = Command::new(env!("CARGO_BIN_EXE_hxupdate"))
            .args(["sweep-run", "--config"])
            .arg(&self.config)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        (o.status.success(), text)
    }

    /// The sweep is refused for `why` before its first cut and its first run with a client.
    fn refused_at_start(&self, why: &str) {
        let n = self.calls().len();
        let (ok, out) = self.sweep();
        assert!(!ok && out.contains(why), "{why}: {out}");
        let calls = self.calls()[n..].to_vec();
        assert!(calls.iter().all(|c| before(c)), "{why}: {calls:?}");
    }

    /// Run `hxupdate attest-sweep --plan logcut` on the results; its success and output.
    fn attest(&self) -> (bool, String) {
        self.attest_with(&[])
    }

    fn attest_with(&self, more: &[&str]) -> (bool, String) {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../open-helixlt-sim");
        let _ = fs::remove_file(self.dir.join("runs.txt"));
        let o = Command::new(env!("CARGO_BIN_EXE_hxupdate"))
            .arg("attest-sweep")
            .arg(self.dir.join("pkg.hxf"))
            .args(["--plan", "logcut", "--results"])
            .arg(self.out.join("results.txt"))
            .arg("--sim-repo")
            .arg(repo)
            .arg("--runs")
            .arg(self.dir.join("runs.txt"))
            .args(["--no-dsp-evidence", "notes/nodsp.md", "--known-sites"])
            .arg(KNOWN_SITES)
            .args(
                more.iter()
                    .map(|a| a.replace("D/", &format!("{}/", self.dir.display()))),
            )
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        (o.status.success(), text)
    }

    fn plan(&self) -> Vec<String> {
        let (log, base) = (self.dir.join("w.hxwlog"), self.dir.join("base.img"));
        let wl = WriteLog::read(&log).unwrap();
        let src = logcut::Source {
            log: &wl,
            log_path: &log,
            base: &base,
        };
        let update = logcut::Update {
            pkg: &self.pkg,
            with_host: false,
        };
        logcut::gate_plan(update, &src).unwrap().items
    }

    /// SHA-256 of the cut image of plan item `prefix…`.
    fn cut_sha(&self, prefix: &str) -> String {
        let item = self
            .plan()
            .into_iter()
            .find(|d| d.starts_with(prefix))
            .unwrap();
        let d = Desc::parse(&item).unwrap();
        let base = fs::read(self.dir.join("base.img")).unwrap();
        let log = fs::read(self.dir.join("w.hxwlog")).unwrap();
        sha(&cut_image(&base, &log, &d).0)
    }

    /// How many starts the calls from number `from` on made.
    fn starts(&self, from: usize) -> usize {
        self.calls()[from..]
            .iter()
            .filter(|c| c.starts_with("run ") && c.contains("--emmc-write-log"))
            .count()
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(format!("{}.calls", self.ctl.display()))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    /// Sweep with the cut image of `item` marked: the output, and the item's line.
    fn sweep_marked(&self, item: &str) -> (String, String) {
        fs::write(&self.ctl, format!("mark {}\n", self.cut_sha(item))).unwrap();
        let (ok, out) = self.sweep();
        assert!(ok, "{out}");
        (out, self.line(item))
    }

    /// The results line of the item that starts with `item`.
    fn line(&self, item: &str) -> String {
        let res = self.results();
        let l = res.lines().find(|l| l.starts_with(item));
        l.unwrap_or_else(|| panic!("no line for {item}: {res}"))
            .to_string()
    }

    /// What `failed.txt` names.
    fn failed(&self) -> String {
        fs::read_to_string(self.out.join("failed.txt")).unwrap()
    }

    fn results(&self) -> String {
        fs::read_to_string(self.out.join("results.txt")).unwrap()
    }

    fn files(&self, sub: &str) -> usize {
        fs::read_dir(self.out.join(sub)).map_or(0, |d| d.count())
    }
}

/// A call that asks the stub what it can do, or the driver's trial run.
fn before(call: &str) -> bool {
    call.ends_with("--help") || call.contains(" --time ")
}

impl Drop for World {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("the files stay in {}", self.dir.display());
            return;
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A whole sweep: every plan item has a line, `attest-sweep` records it as passed, cuts that
/// made one image shared one recovery, and the cut images are gone.
// TRLC-LINKS: REQ-SDK-052
fn a_sweep_passes_attest_sweep() {
    let w = world("pass");
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
    let plan = w.plan();
    let res = w.results();
    assert_eq!(res.lines().count(), plan.len(), "{out}");
    assert!(plan
        .iter()
        .all(|d| res.lines().any(|l| l.starts_with(&format!("{d} ")))));
    assert!(res
        .lines()
        .all(|l| l.ends_with(" recovered=true") || l.contains(" recovered=true ")));
    assert_eq!(fs::read_to_string(w.out.join("failed.txt")).unwrap(), "");
    assert!(
        out.contains("attest-sweep would record: ") && out.contains(" ok=true "),
        "{out}"
    );
    let (ok, att) = w.attest();
    assert!(ok, "{att}");
    assert!(
        att.contains(" ok=true ") && att.contains("plan=logcut:"),
        "{att}"
    );
    // fewer recoveries than cuts; every cut image reclaimed; identical finals kept once
    let cuts = plan.iter().filter(|d| d.starts_with("logcut:")).count();
    let recs = w.files("rec");
    assert!(recs > 1 && recs < cuts, "{recs} recoveries for {cuts} cuts");
    assert_eq!(w.files("images"), 0);
    assert_eq!(w.files("finals"), w.files("boot"));
    assert!(w.files("boot") < recs);
    // a stage item shares the recovery of the log cut with the same image and record
    let stage9 = res
        .lines()
        .find(|l| l.starts_with("before-cmd:9 "))
        .unwrap();
    let rec = stage9
        .split(' ')
        .find(|x| x.starts_with("sim-log="))
        .unwrap();
    assert!(res
        .lines()
        .any(|l| l.starts_with("logcut:") && l.contains(rec)));
    assert!(stage9.contains("recovery-pkg=") && stage9.contains("/sub/rec2.hxf"));
}

/// What the record at the end would refuse whatever the cuts show, is refused before the first of them.
// TRLC-LINKS: REQ-SDK-555, REQ-SDK-558
fn what_the_record_refuses_shows_at_the_start() {
    let w = install_world("start", false);
    let config = fs::read_to_string(&w.config).unwrap();
    let with = |from: &str, to: &str, why: &str| {
        assert!(config.contains(from), "{from}");
        fs::write(&w.config, config.replace(from, to)).unwrap();
        w.refused_at_start(why);
        fs::write(&w.config, &config).unwrap();
    };
    // Neon's case: a loader model, and nobody named whose firmware wrote
    with("maker = vendor.hxf\n", "", "that needs maker =");
    let args = "--loader check=crc,fallback=on";
    with(args, "--time 5", "--time is not an option for the unit");
    with(args, "--loader", "--loader has no value");
    with("0x1234", "0x1234 --sim-fast", "--sim-fast are no evidence");
    // the client of the parent's update was the stub, not this program
    with("\nclient = ", "\n# ", "made by another client build");
    let real = format!("0x\nclient = {}", env!("CARGO_BIN_EXE_hxupdate"));
    with("0x1234", &real, "the client refuses client-args for update");
    with("keys = keys", "keys = empty", "does not hold FS6 and FS12");
    with(
        "rules = rules",
        "rules = empty",
        "no milestone normal-boot, service-reply, rescue-service",
    );
    with(
        "maker = ",
        "sim-repo = .\nmaker = ",
        "does not descend from the minimum",
    );
    // what the parent's log shows
    let parent = w.dir.join("parent.log");
    let log = fs::read_to_string(&parent).unwrap();
    let maker = &vendor_package().archive.records[0].image;
    for (from, to, why) in [
        (
            start_line((0.0, 1), maker)[23..].to_string(),
            start_line((0.0, 1), b"other")[23..].to_string(),
            "did not take the named image",
        ),
        (
            " writes=0 ".into(),
            " writes=2 ".into(),
            "wrote the unmodelled boot ROM",
        ),
        (
            "fallback=on".into(),
            "fallback=off".into(),
            "had other options",
        ),
        (
            MIN_SIM_COMMIT.into(),
            "c".repeat(40),
            "the write log names simulator commit",
        ),
    ] {
        assert!(log.contains(&from), "{from}");
        fs::write(&parent, log.replace(&from, &to)).unwrap();
        w.refused_at_start(why);
    }
    fs::write(&parent, &log).unwrap();
    // the way back of a package that is not a whole one of the maker's
    let w = way_back_world("start-way");
    let config = fs::read_to_string(&w.config).unwrap();
    fs::write(&w.config, config.replace("trial = true\n", "")).unwrap();
    w.refused_at_start("not a valid one with all 16 records");
}

/// The install of the rescue image, written by the vendor firmware: recorded under the package's
/// own key with the writer's image, and only if both host copies of the card were the vendor's.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551
fn an_install_sweep_names_its_writer() {
    let w = install_world("install", false);
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
    let (ok, att) = w.attest_with(&["--install-by", "D/vendor.hxf"]);
    assert!(ok, "{att}");
    let runs = fs::read_to_string(w.dir.join("runs.txt")).unwrap();
    let r = hxupdate::gate::SimRun::parse(runs.trim_end()).unwrap();
    let vendor = Package::parse(&fs::read(w.dir.join("vendor.hxf")).unwrap()).unwrap();
    let host = sha(&vendor.archive.record(0).unwrap().image);
    assert_eq!(r.options.as_deref(), Some(INSTALL_OPTIONS));
    assert_eq!(r.target, hxupdate::gate::RUN_INSTALL_SWEEP);
    assert_eq!((r.key, r.host), (w.pkg.sha256_hex(), Some(host)));
    assert_eq!((r.records, r.ok, r.bricks), (Some(vec![0]), true, 0));
    assert!(r.cuts > 10 && r.plan.unwrap().starts_with("logcut:"));
    // until the image is whole in record 0 the vendor's update mode recovers, with the keys held;
    // from then on the image itself, without keys, with the DSPs, held until the tool ends the run
    let who = |item: &str| {
        let l = w.line(item);
        let log = fs::read_to_string(word(&l, "sim-log=")).unwrap();
        let v = logcut::verdict(&log).unwrap().milestones.join(",");
        let dsp = logcut::config_value(&log, "dsp").unwrap();
        let switches = logcut::config_value(&log, "switches").unwrap();
        (v.contains("rescue-service"), dsp, switches)
    };
    let vendors = (false, "off".to_string(), "FS6,FS12".to_string());
    let image = (true, "on".to_string(), "-".to_string());
    for item in [
        "logcut:0:data-mid:garbage",
        "logcut:0:hdr-final:old",
        "logcut:0:hdr-final:erased-ff",
        "logcut:0:hdr-final:partial-old@12",
        "logcut:0:hdr-zero:unreadable",
    ] {
        assert_eq!(who(item), vendors, "{item}");
    }
    for item in ["logcut:0:hdr-final:new", "logcut:end:w1:garbage"] {
        assert_eq!(who(item), image, "{item}");
    }
    // a parent that ran another host image than the package named: no evidence of the maker's writes
    let parent = w.dir.join("parent.log");
    let log = fs::read_to_string(&parent).unwrap();
    let start = |image: &[u8]| start_line((0.001812, 1), image);
    let maker = start(&vendor.archive.record(0).unwrap().image);
    fs::write(&parent, log.replace(&maker, &start(b"other"))).unwrap();
    let (ok, out) = w.attest_with(&["--install-by", "D/vendor.hxf"]);
    assert!(!ok && out.contains("did not take the named image"), "{out}");
    fs::write(&parent, log).unwrap();
    // the recovery of an unreadable sector, and no other run, has a card that cannot read it
    let calls = w.calls();
    let faulty = |c: &&String| c.contains("--emmc-read-error ");
    let faults = calls.iter().filter(faulty).count();
    let results = w.results();
    let unreadable = |end: bool| {
        let lines = results.lines().filter(|l| l.contains(":unreadable:"));
        lines
            .filter(|l| l.starts_with("logcut:end:") == end)
            .count()
    };
    // and a sector of the end phase, which no update writes: its starts have the fault too. Its three
    // cut writes go to one sector, which the last one leaves unreadable
    assert_eq!(unreadable(true), 1);
    assert_eq!(faults, unreadable(false) + 3);
    let last = w.line("logcut:0:hdr-final:unreadable");
    let log = fs::read_to_string(word(&last, "sim-log=")).unwrap();
    assert!(
        log.contains(" emmc-read-error=0x0+1:heal:timeout "),
        "{log}"
    );
    // the gate's own reading: without the image named, the cuts after that are bricks
    let bricks = |host: Option<HostImage>| {
        let mut v = logcut::Verifier::new(&w.pkg, true);
        host.into_iter().for_each(|h| v.served_by(h));
        let cuts = v.results(&w.results()).unwrap();
        cuts.iter().filter(|c| !c.recovered).count()
    };
    let own = HostImage::of(&w.pkg.archive.record(0).unwrap().image);
    assert_eq!(bricks(Some(own)), 0);
    assert!(bricks(None) > 0 && bricks(Some("cd".repeat(32).as_str().into())) > 0);
    // not as something else, and not with another package named as the writer
    let (ok, att) = w.attest();
    assert!(!ok && !w.dir.join("runs.txt").exists(), "{att}");
    let (ok, att) = w.attest_with(&["--install-by", "D/pkg.hxf"]);
    assert!(
        !ok && att.contains("not a complete, valid vendor package"),
        "{att}"
    );
    let other = hxupdate::testpkg::synth_package(0x0301_0000, 0x0102);
    fs::write(w.dir.join("other.hxf"), other.to_bytes(None).unwrap()).unwrap();
    let (ok, att) = w.attest_with(&["--install-by", "D/other.hxf"]);
    assert!(!ok && att.contains("records [0, 1]"), "{att}");
    let ours = hxupdate::testpkg::with_rescue_stand_in(&vendor);
    fs::write(w.dir.join("ours.hxf"), ours.to_bytes(None).unwrap()).unwrap();
    let (ok, att) = w.attest_with(&["--install-by", "D/ours.hxf"]);
    assert!(
        !ok && att.contains("not a complete, valid vendor package"),
        "{att}"
    );
    // the vendor's tears alone are not enough for it
    let w = install_world("install-tears", false);
    w.set(&format!("tears = {}", logcut::DEFAULT_TEARS));
    let (_, out) = w.sweep();
    assert!(out.contains("does not cover the cut plan"), "{out}");
    let (ok, att) = w.attest_with(&["--install-by", "D/vendor.hxf"]);
    assert!(!ok && att.contains("does not cover the cut plan"), "{att}");
    // a simulator whose card reads everything cannot do it
    let ctl = fs::read_to_string(&w.ctl).unwrap();
    fs::write(&w.ctl, format!("{ctl}no-read-error\n")).unwrap();
    w.set("tears = rescue");
    let (ok, out) = w.sweep();
    assert!(!ok && out.contains("no `run --emmc-read-error`"), "{out}");
    // a card with an image of ours in record 0: not the vendor's writing, which shows before the first run
    let w = install_world("install-ours", true);
    w.refused_at_start("maker = records [0] are not those of");
}

/// The way back from the rescue image: while its image is in record 0 it does the recovery itself,
/// without keys; from the first write of record 0 on, the maker's firmware does, with the keys held.
/// Every recovery writes the whole package again, as a user does.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-525, REQ-SDK-550
fn a_way_back_sweep_recovers_with_the_service_that_starts() {
    let w = way_back_world("wayback");
    let (ok, out) = w.sweep();
    assert!(ok, "{out}{}", w.failed());
    let calls = w.calls();
    let recoveries: Vec<_> = calls.iter().filter(|c| c.contains("--no-reset")).collect();
    assert!(recoveries.iter().all(|c| c.contains("/pkg.hxf ")));
    let by = |k: &str| recoveries.iter().filter(|c| c.contains(k)).count();
    let (ours, makers) = (by("--rescue-unit"), by("--send-host-records"));
    assert!(ours > 5 && makers > 5, "{ours} {makers}");
    assert_eq!(ours + makers, recoveries.len());
    let runs = calls.iter().filter(|c| c.starts_with("run "));
    assert!(runs
        .clone()
        .all(|c| c.contains("--loader fallback=crc") || c.contains("--help")));
    // which service: by the image in record 0 of the cut card
    let who = |item: &str| {
        let l = w.line(item);
        let log = fs::read_to_string(word(&l, "sim-log=")).unwrap();
        logcut::verdict(&log).unwrap().milestones.join(",")
    };
    assert!(who("logcut:2:data-mid:garbage").contains("rescue-service"));
    assert!(who("logcut:0:hdr-zero:old").contains("rescue-service"));
    assert!(who("logcut:0:data-mid:garbage").contains("update-mode-forced"));
    assert!(who("logcut:1:data-mid:garbage").contains("update-mode-forced"));
    assert!(who("logcut:0:hdr-zero:partial@4").contains("update-mode-forced"));
    // recorded as the service's and as the way back, with who wrote and in which order
    let runs = fs::read_to_string(w.out.join("check-runs.txt")).unwrap();
    let runs: Vec<_> = runs
        .lines()
        .map(|l| hxupdate::gate::SimRun::parse(l).unwrap())
        .collect();
    let [service, back] = &runs[..] else {
        panic!("{runs:?}")
    };
    let rescue = Package::parse(&fs::read(w.dir.join("rescue.hxf")).unwrap()).unwrap();
    let host = sha(&rescue.archive.record(0).unwrap().image);
    assert_eq!(service.target, hxupdate::gate::RUN_SERVICE_SWEEP);
    assert_eq!((&service.key, &service.host), (&host, &None));
    assert_eq!(back.target, hxupdate::gate::RUN_WAY_BACK_SWEEP);
    assert_eq!(
        (&back.key, &back.host),
        (&w.pkg.sha256_hex(), &Some(host.clone()))
    );
    assert_eq!(back.records, Some(vec![2, 0, 1]));
    assert!(back.ok && service.ok && back.plan == service.plan);
    assert_eq!(out.matches("attest-sweep would record: ").count(), 2);
    // without the image that served the results are no evidence of anything
    let (ok, att) = w.attest();
    assert!(!ok && !w.dir.join("runs.txt").exists(), "{att}");
    let (ok, att) = w.attest_with(&["--service-under-test", "D/rescue.hxf"]);
    assert!(
        !ok && att.contains("--service-under-test: the package written is not a valid one"),
        "{att}"
    );
    // the gate's own reading: not without the image that served
    let results = w.results();
    let mut v = logcut::Verifier::new(&w.pkg, true);
    let n = v
        .results(&results)
        .unwrap()
        .iter()
        .filter(|c| !c.recovered)
        .count();
    assert!(n > 5, "{n}");
    let rescue = Package::parse(&fs::read(w.dir.join("rescue.hxf")).unwrap()).unwrap();
    let key = HostImage::of(&rescue.archive.record(0).unwrap().image);
    let mut v = logcut::Verifier::new(&w.pkg, true);
    v.served_by("cd".repeat(32).as_str().into());
    assert!(v.results(&results).unwrap().iter().any(|c| !c.recovered));
    let mut v = logcut::Verifier::new(&w.pkg, true);
    v.served_by(key);
    assert!(v.results(&results).unwrap().iter().all(|c| c.recovered));
}

/// The one run that a sweep's own check would record.
fn recorded(w: &World) -> hxupdate::gate::SimRun {
    let runs = fs::read_to_string(w.out.join("check-runs.txt")).unwrap();
    let runs: Vec<_> = runs.lines().collect();
    assert_eq!(runs.len(), 1, "{runs:?}");
    hxupdate::gate::SimRun::parse(runs[0]).unwrap()
}

/// The simulator log of the recovery of `item`.
fn recovery_log(w: &World, item: &str) -> String {
    fs::read_to_string(word(&w.line(item), "sim-log=")).unwrap()
}

/// The same cuts of an install, undone: every recovery writes the maker's whole package, through the image
/// of ours once it is whole and through the maker's update mode before, and leaves the maker's records.
/// A few cuts only: a card with all 16 records takes the stub half a minute a run. The whole sweep is that of
/// `attest_way_back.rs`.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-552
fn an_interrupted_install_can_be_undone() {
    let w = install_world("undo", false);
    let c = fs::read_to_string(&w.config).unwrap();
    let c = c.replace("stop-timeout = 10\n", "stop-timeout = 900\n");
    let c = c.replace("export-timeout = 20\n", "export-timeout = 900\n");
    fs::write(
        &w.config,
        c.replace("boot-timeout = 60\n", "boot-timeout = 900\n"),
    )
    .unwrap();
    w.set("undo = true");
    let c = fs::read_to_string(&w.config).unwrap();
    fs::write(&w.config, c.replace("maker = vendor.hxf\n", "")).unwrap();
    w.refused_at_start("undo = true needs maker =");
    w.set("maker = pkg.hxf");
    w.refused_at_start("not a whole package of the maker");
    fs::write(&w.config, c).unwrap();
    let items = [
        "logcut:0:data-mid:garbage",
        "logcut:0:hdr-final:new",
        "before-cmd:9",
    ];
    w.set(&format!("only = {}", items.join(" ")));
    let (ok, out) = w.sweep();
    assert!(!ok && out.contains("3 recovered, 0 not recovered"), "{out}");
    let results = w.results();
    assert_eq!(results.lines().count(), 3);
    let calls = w.calls();
    let recoveries: Vec<_> = calls.iter().filter(|c| c.contains("--no-reset")).collect();
    assert!(recoveries.iter().all(|c| c.contains("/vendor.hxf ")));
    let by = |k: &str| recoveries.iter().filter(|c| c.contains(k)).count();
    assert_eq!((by("--rescue-unit"), by("--send-host-records")), (1, 2));
    // a recovery that writes something else, or completes the install, is no undone one
    let host = || HostImage::of(&w.pkg.archive.record(0).unwrap().image);
    let judge = |home: Option<&Package>| {
        let mut v = logcut::Verifier::new(&w.pkg, true);
        v.served_by(host());
        if let Some(home) = home {
            v.undone_with(home);
        }
        v.results(&results).map(|c| c.iter().all(|c| c.recovered))
    };
    assert_eq!(judge(Some(&vendor_package())), Ok(true));
    let other = hxupdate::testpkg::synth_package(0x0301_0000, 0x0102);
    assert!(!matches!(judge(Some(&other)), Ok(true)));
    assert!(!matches!(judge(None), Ok(true)));
}

/// Way back (b) in the client's order and in the other one. The maker's firmware that the rescue image
/// started does the recovery as long as both host copies are whole; with record 1 damaged the rescue image
/// does, for one cut per kind of damage after the start of the maker's firmware failed; from record 0 on
/// the keys.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-553
fn the_maker_writes_itself_back_in_both_orders() {
    for twin_first in [true, false] {
        let w = maker_way_back_world(&format!("maker-{twin_first}"), twin_first);
        if twin_first {
            let ctl = fs::read_to_string(&w.ctl).unwrap();
            fs::write(&w.ctl, format!("{ctl}loader-names\n")).unwrap();
        }
        let (ok, out) = w.sweep();
        assert!(ok, "{out}{}", w.failed());
        let r = recorded(&w);
        assert_eq!(r.target, hxupdate::gate::RUN_MAKER_WAY_BACK_SWEEP);
        let options = r.options.as_deref();
        assert_eq!(
            options,
            Some("chip-restarts=1|loader=check=crc,fallback=on")
        );
        let order = if twin_first {
            [2, 4, 1, 0]
        } else {
            [2, 4, 0, 1]
        };
        assert_eq!(r.records, Some(order.to_vec()));
        assert_eq!(r.key, w.pkg.sha256_hex());
        assert!(r.ok, "{r:?}");
        let ours = sha(&hxupdate::testpkg::with_rescue_stand_in(&vendor_package())
            .archive
            .records[0]
            .image);
        assert_eq!(r.host, Some(ours));
        // one data record, both host copies and the end
        let results = w.results();
        let cut = |r: &str| results.contains(&format!("logcut:{r}:"));
        assert_eq!(
            ["0", "1", "2", "end", "4"].map(cut),
            [true, true, true, true, false]
        );
        assert!(!results.contains("abort:4:") && results.contains("abort:2:"));
        // who served, and how the client was called
        let handed = |item: &str| recovery_log(&w, item).contains(" milestone maker-image");
        let keys = |item: &str| recovery_log(&w, item).contains("switches=FS6,FS12");
        for item in [
            "logcut:2:data-mid:garbage",
            "logcut:2:hdr-final:unreadable",
            "before-cmd:4",
        ] {
            assert!(handed(item), "{item}");
        }
        for item in ["logcut:0:data-mid:garbage", "before-cmd:10"] {
            assert!(keys(item), "{item}");
        }
        let late = |l: &&str| {
            let log = fs::read_to_string(word(l, "sim-log=")).unwrap();
            hxupdate::gate::image_starts(&log).len() == 2 && !log.contains("maker-image")
        };
        let late: Vec<&str> = results.lines().filter(late).collect();
        let calls = w.calls();
        let first = |c: &&String| c.contains("--sim-cut");
        assert!(calls
            .iter()
            .filter(first)
            .all(|c| c.contains("--record0-first") != twin_first && !c.contains("--rescue-unit")));
        if !twin_first {
            assert!(
                late.is_empty() && keys("logcut:1:hdr-final:erased"),
                "{late:?}"
            );
            continue;
        }
        assert!(late.len() >= 4, "{late:?}");
        // zeroed, erased as 0xFF, mixed, unreadable; the size of this small record has no bytes to split
        for tears in [
            &[":new:"][..],
            &[":erased-ff:"],
            &[":garbage:", ":partial"],
            &[":unreadable:"],
        ] {
            let is = |l: &&str| l.contains("logcut:1:hdr-") && tears.iter().any(|t| l.contains(t));
            assert!(late.iter().any(is), "{tears:?} {late:?}");
        }
        // the others within the time of the rescue image
        assert!(!handed("logcut:1:data-mid:garbage") && !keys("logcut:1:data-mid:garbage"));
        // the gate, from the results alone: each kind of damage is needed
        let verify = |text: &str| {
            let mut v = logcut::Verifier::new(&w.pkg, true);
            v.served_by(HostImage::of(
                &hxupdate::testpkg::with_rescue_stand_in(&vendor_package())
                    .archive
                    .records[0]
                    .image,
            ));
            v.written_by_maker();
            let cuts = v.results(text)?;
            let lost = cuts.iter().filter(|c| !c.recovered).count();
            v.plan().map(|p| (p.len(), lost))
        };
        let n = results.lines().count();
        assert_eq!(verify(&results), Ok((n, 0)));
        let unread = |l: &&str| !l.contains("logcut:1:hdr-") || !l.contains(":unreadable:");
        let less: Vec<&str> = results.lines().filter(unread).collect();
        let e = verify(&less.join("\n")).unwrap_err();
        assert!(e.contains("[Unreadable]"), "{e}");
        // a valid record 1 has to start: a recovery by the rescue image within its time does not count
        let l = w.line("logcut:2:data-mid:garbage");
        let p = word(&l, "sim-log=");
        let log = fs::read_to_string(p).unwrap();
        let early = |l: &&str| !l.contains("start 2") && !l.contains("milestone maker-image");
        let text = log.lines().filter(early).collect::<Vec<_>>().join("\n");
        fs::write(
            p,
            format!("{}\n", text.replace("maker-image,normal-boot,", "")),
        )
        .unwrap();
        assert!(verify(&results).unwrap().1 >= 1);
        // the wait is what shows that the service has no limit there
        fs::write(p, log).unwrap();
        let l = late.iter().find(|l| l.contains(":erased-ff:")).unwrap();
        let p = word(l, "sim-log=");
        let log = fs::read_to_string(p).unwrap();
        fs::write(p, log.replace("signal at 190.0", "signal at 100.0")).unwrap();
        let e = verify(&results).unwrap_err();
        assert!(e.contains("[Erased]"), "{e}");
    }
}

/// What a sweep of way back (b) refuses before it starts.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-553
fn a_maker_way_back_needs_the_start_by_the_rescue_image() {
    let w = maker_way_back_world("maker-refused", true);
    let parent = w.dir.join("parent.log");
    let log = fs::read_to_string(&parent).unwrap();
    let put = |text: &str| fs::write(&parent, text).unwrap();
    let refused = |want: &str| {
        let (ok, out) = w.sweep();
        assert!(!ok && out.contains(want), "{want}: {out}");
    };
    put(&log.replace("62.500000 s milestone maker-image\n", ""));
    refused("no milestone maker-image");
    // the rescue image wrote, and the maker's firmware started afterwards
    put(&log.replace("62.500000 s milestone", "72.500000 s milestone"));
    refused("before the maker's firmware started");
    let second = log.lines().find(|l| l.contains(" start 2: ")).unwrap();
    put(&log.replace(&format!("{second}\n"), ""));
    refused("the unit started once");
    put(&log.replace(second, &second.replace("copy 0", "copy 1")));
    refused("did not take the named image");
    put(&log);
    let ctl = fs::read_to_string(&w.ctl).unwrap();
    fs::write(&w.ctl, format!("{ctl}no-time-file\n")).unwrap();
    refused("no `run --time-file`");
    w.set("run-args = --loader check=crc,fallback=on");
    refused("needs run-args = --chip-restarts");
}

/// A rescue image over another one: recorded as that alone, with the maker's record 1 refused after every
/// recovery.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-554
fn a_self_update_is_evidence_of_its_own() {
    let w = self_update_world("self");
    let (ok, out) = w.sweep();
    assert!(ok, "{out}{}", w.failed());
    let r = recorded(&w);
    assert_eq!(r.target, hxupdate::gate::RUN_SELF_UPDATE_SWEEP);
    assert_eq!((&r.key, &r.records), (&w.pkg.sha256_hex(), &Some(vec![0])));
    let rescue = Package::parse(&fs::read(w.dir.join("rescue.hxf")).unwrap()).unwrap();
    let host = sha(&rescue.archive.record(0).unwrap().image);
    assert!(r.ok && r.host == Some(host), "{r:?}");
    let (ok, att) = w.attest_with(&["--self-update-by", "D/rescue.hxf"]);
    assert!(ok && att.contains("target=self-update-sweep "), "{att}");
    // not as the way back, as an install, or as an update by itself
    for (options, want) in [
        (
            &["--service-under-test", "D/rescue.hxf"][..],
            "not a valid one",
        ),
        (&["--install-by", "D/vendor.hxf"], ""),
        (&["--self-update-by", "D/pkg.hxf"], "the same image"),
        (
            &["--self-update-by", "D/vendor.hxf"],
            "not an image of ours",
        ),
        (&[], ""),
    ] {
        let (ok, att) = w.attest_with(options);
        assert!(!ok && att.contains(want), "{options:?} {att}");
        assert!(!w.dir.join("runs.txt").exists(), "{options:?}");
    }
    // the refusal is judged: the words of the client, and the card
    let results = w.results();
    let lost = |text: &str| {
        let mut v = logcut::Verifier::new(&w.pkg, true);
        v.served_by(HostImage::of(&rescue.archive.record(0).unwrap().image));
        v.served_by(HostImage::of(&w.pkg.archive.record(0).unwrap().image));
        v.updates_itself();
        let cuts = v.results(text)?;
        Ok::<_, String>(cuts.iter().filter(|c| !c.recovered).count())
    };
    let n = results.lines().count();
    assert_eq!(lost(&results), Ok(0));
    let l = results.lines().next().unwrap();
    let (sim, upd) = (word(l, "refused-log="), word(l, "refused-update-log="));
    assert!(lost(&results.replace(&format!(" refused-log={sim}"), "")).unwrap() > 0);
    let said = fs::read_to_string(upd).unwrap();
    fs::write(upd, said.replace("(2)", "(1)")).unwrap();
    assert!(lost(&results).unwrap() > 0);
    fs::write(upd, said).unwrap();
    let log = fs::read_to_string(sim).unwrap();
    let out = log.lines().find(|l| l.starts_with("emmc-out: ")).unwrap();
    let other = format!(
        "{} sha256={}",
        out.split_once(" sha256=").unwrap().0,
        "ab".repeat(32)
    );
    fs::write(sim, log.replace(out, &other)).unwrap();
    assert!((1..=n).contains(&lost(&results).unwrap()));
    // a unit that takes record 1 fails the sweep
    let w = self_update_world("self-takes");
    let ctl = fs::read_to_string(&w.ctl).unwrap();
    fs::write(&w.ctl, format!("{ctl}takes-record-1\n")).unwrap();
    w.set("only = logcut:0:hdr-final:new logcut:end:");
    let (ok, out) = w.sweep();
    assert!(
        !ok && out.contains(" 0 recovered, 8 not recovered"),
        "{out}"
    );
    // without the maker's package there is nothing to refuse
    let c = fs::read_to_string(&w.config).unwrap();
    fs::write(&w.config, c.replace("maker = vendor.hxf\n", "")).unwrap();
    let (ok, out) = w.sweep();
    assert!(!ok && out.contains("that needs maker ="), "{out}");
}

/// A card or a parent run without the rescue image named is refused before anything runs.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-525
fn a_way_back_sweep_needs_the_image_that_wrote() {
    let w = way_back_world("wayback-other");
    let vendor = hxupdate::testpkg::synth_package(0x0300_0000, 0x0102);
    let put = |p: &Package| {
        fs::write(w.dir.join("rescue.hxf"), p.to_bytes(None).unwrap()).unwrap();
    };
    put(&vendor);
    let (ok, out) = w.sweep();
    assert!(!ok && out.contains("no image of ours in record 0"), "{out}");
    put(&hxupdate::testpkg::packaged_rescue(&vendor, [9; 32]));
    let (ok, out) = w.sweep();
    assert!(!ok && out.contains("does not hold"), "{out}");
    let w = way_back_world("wayback-log");
    let log = fs::read_to_string(w.dir.join("parent.log")).unwrap();
    let put = |log: String| fs::write(w.dir.join("parent.log"), log).unwrap();
    put(log.split_once('\n').unwrap().1.into());
    let (ok, out) = w.sweep();
    assert!(!ok && out.contains("parent-log"), "{out}");
    // a second start: after its time the rescue image starts the maker's firmware, which then wrote
    let start = log.lines().find(|l| l.contains(" start 1: ")).unwrap();
    let second = start
        .replace("0.001812000", "60.5")
        .replace("start 1", "start 2");
    put(log.replace(start, &format!("{start}\n{second}")));
    let (ok, out) = w.sweep();
    assert!(!ok && out.contains("started more than once"), "{out}");
    let w = way_back_world("wayback-data-only");
    w.set("with-host = false");
    let (ok, out) = w.sweep();
    assert!(!ok && out.contains("with-host"), "{out}");
    assert!(!w.calls().iter().any(|c| c.starts_with("run --exact")));
}

/// A simulator that does not finish its run says nothing about the unit: the sweep names it with its last
/// words, no such run counts as done, and the next call of the driver makes them all.
// TRLC-LINKS: REQ-SDK-549
fn a_simulator_that_dies_is_no_result() {
    let w = world("dies");
    fs::write(&w.ctl, "broken-sim\n").unwrap();
    let (ok, out) = w.sweep();
    assert!(!ok && !out.contains("rc="), "{out}");
    let failed = w.failed();
    let of = |k: &str| {
        failed
            .lines()
            .find(|l| l.starts_with(k))
            .unwrap()
            .to_string()
    };
    for item in ["before-cmd:4", "logcut:4:data-mid:old"] {
        let l = of(item);
        assert!(l.contains("the stub simulator is broken"), "{l}");
        assert!(l.contains("says nothing about the unit"), "{l}");
    }
    assert_eq!(w.results(), "");
    fs::write(&w.ctl, "").unwrap();
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
}

/// Ports that the system gives to other programs are refused; one that is taken names itself.
// TRLC-LINKS: REQ-SDK-549
fn a_port_of_another_program_is_no_result() {
    let w = world("ports");
    let conf = fs::read_to_string(&w.config).unwrap();
    let port = conf
        .lines()
        .find_map(|l| l.strip_prefix("port-base = "))
        .unwrap();
    let port: u16 = port.parse().unwrap();
    let range = fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range").unwrap_or_default();
    if let Some(low) = range.split_whitespace().next() {
        w.set(&format!("port-base = {low}"));
        let (ok, out) = w.sweep();
        assert!(!ok && out.contains("choose ports outside"), "{out}");
        w.set(&format!("port-base = {port}"));
    }
    let other = TcpListener::bind(("127.0.0.1", port + 1)).unwrap();
    let (ok, out) = w.sweep();
    let unrun = |l: &str| !l.contains("start of") && l.contains("rc=None");
    assert!(!ok && !out.lines().any(unrun), "{out}");
    assert!(w.failed().contains(&format!("port {} is in use", port + 1)));
    drop(other);
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
}

/// A second run does nothing; a recovery whose `done` file is gone runs again (its cut image,
/// reclaimed, is built again) and the results are the same.
// TRLC-LINKS: REQ-SDK-052
fn a_second_run_resumes() {
    let w = world("resume");
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
    let first = w.results();
    // other options for the unit: the parent has to have them, and the steps made without them do not count
    let n = w.calls().len();
    let config = fs::read_to_string(&w.config).unwrap();
    w.set("run-args = --loader check=crc,fallback=on");
    w.refused_at_start("an out of its own");
    w.set("out = other");
    w.refused_at_start("the parent run had other options");
    fs::write(&w.config, config).unwrap();
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
    assert_eq!(w.results(), first);
    let again: Vec<String> = w.calls()[n..].to_vec();
    assert!(again.iter().all(|c| before(c)), "{again:?}");
    // forget one recovery of a log-cut image
    let sha = w.cut_sha("logcut:4:data-mid:erased");
    let dir = w.out.join("rec").join(format!("{}-r4", &sha[..16]));
    fs::remove_file(dir.join("done")).unwrap();
    let n = w.calls().len();
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
    assert_eq!(w.results(), first);
    let again: Vec<String> = w.calls()[n..]
        .iter()
        .filter(|c| !before(c))
        .cloned()
        .collect();
    assert_eq!(again.len(), 3, "{again:?}");
    assert!(again[0].starts_with("emmc-cut "), "{again:?}");
    assert!(again[1].starts_with("run ") && again[1].contains("--no-dsp"));
    assert!(again[2].starts_with("update "));
    assert_eq!(w.files("images"), 0);
}

/// Failures, with `dsp-fallback = true`: a recovery that bricks without the DSPs runs again
/// with them; one that bricks either way is a line the gate counts as not recovered; a client
/// that fails is not recovered; a stage cut run that does not stop at its cut has no line
/// (`failed.txt`), so `attest-sweep` refuses the results.
// TRLC-LINKS: REQ-SDK-052
fn failures_are_reported() {
    let w = world("fail");
    w.set("dsp-fallback = true");
    let fails = format!(
        "brick-nodsp {}\nbrick {}\nclient-fail {}\n",
        w.cut_sha("logcut:4:hdr-zero:new"),
        w.cut_sha("logcut:2:data-mid:erased"),
        w.cut_sha("logcut:end:w0:garbage")
    );
    fs::write(&w.ctl, format!("{fails}no-cut before-cmd:5\n")).unwrap();
    let (ok, out) = w.sweep();
    assert!(!ok, "{out}");
    for (item, end) in [
        ("logcut:4:hdr-zero:new", "recovered=true"),
        ("logcut:2:data-mid:erased", "recovered=false"),
        ("logcut:end:w0:garbage", "recovered=false"),
    ] {
        let l = w.line(item);
        assert!(l.ends_with(end), "{l}");
    }
    let l = w.line("logcut:4:hdr-zero:new");
    assert!(l.contains("-r4-dsp/sim.log"), "{l}");
    assert!(!w.results().contains("before-cmd:5 "));
    let failed = w.failed();
    let named = failed.starts_with("before-cmd:5 ") && failed.contains("SIM-CUT");
    assert!(named && failed.lines().count() == 1, "{failed}");
    for text in [
        "not recovered: logcut:2:data-mid:erased",
        "attest-sweep would refuse",
        "before-cmd:5",
    ] {
        assert!(out.contains(text), "{text}: {out}");
    }
    let (ok, att) = w.attest();
    assert!(!ok && att.contains("before-cmd:5"), "{att}");
    // without the stage failure the sweep is recorded, with its failed cuts
    fs::write(&w.ctl, fails).unwrap();
    fs::remove_file(w.out.join("stage/before-cmd_5/done")).unwrap();
    let (ok, out) = w.sweep();
    assert!(!ok, "{out}");
    let (ok, att) = w.attest();
    let counted = att.contains(" ok=false ") && !att.contains("bricks=0 ");
    assert!(!ok && counted, "{att}");
}

/// With a simulator that keeps images as deltas against the parent's input image and builds
/// cuts in batches, every image is a delta, the cuts take one simulator call, and the results
/// pass `attest-sweep` as with full images.
// TRLC-LINKS: REQ-SDK-052
fn deltas_and_batch_cuts() {
    let w = world("delta");
    fs::write(&w.ctl, "delta\nbatch\n").unwrap();
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
    assert!(out.contains("images Delta"), "{out}");
    let cuts: Vec<String> = w
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("emmc-cut ") && !c.ends_with("--help"))
        .collect();
    assert_eq!(cuts.len(), 1, "{cuts:?}");
    assert!(cuts[0].contains(" --plan ") && cuts[0].contains(" --delta"));
    let res = w.results();
    assert_eq!(res.lines().count(), w.plan().len());
    assert!(
        res.lines().all(|l| l.contains(".delta recovery-pkg=")),
        "{res}"
    );
    let runs: Vec<String> = w
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("run "))
        .collect();
    assert!(runs
        .iter()
        .all(|r| r.contains("--emmc-out-delta") || !r.contains("--emmc-out")));
    assert!(runs.iter().any(|r| r.contains("--emmc-delta")));
    let (ok, att) = w.attest();
    assert!(ok && att.contains(" ok=true "), "{att}");
    assert_eq!(w.files("images"), 0);
    // a lost recovery's cut is built again, alone, as a delta
    let sha = w.cut_sha("logcut:4:data-mid:erased");
    fs::remove_file(
        w.out
            .join("rec")
            .join(format!("{}-r4", &sha[..16]))
            .join("done"),
    )
    .unwrap();
    let n = w.calls().len();
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
    assert!(w.calls()[n..]
        .iter()
        .any(|c| c.starts_with("emmc-cut ") && c.contains("--out-delta")));
}

/// Every final image boots twice, each boot held open (`--verdict-hold`) for a read-only
/// session bound to its log; the second boot starts from the image the first one saved. Boots
/// whose unit answers no client make every line not recovered, and the gate refuses the sweep.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-505
fn boots_must_serve_a_client() {
    let w = world("serve");
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
    let res = w.results();
    for k in [
        "boot-log=",
        "boot-inspect=",
        "boot-image=",
        "boot2-log=",
        "boot2-inspect=",
        "boot-write-log=",
        "boot2-image=",
        "boot2-write-log=",
    ] {
        assert!(res.lines().all(|l| l.contains(k)), "{k}: {res}");
    }
    let boots: Vec<String> = w
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("run ") && c.contains("--verdict-hold") && !c.contains("--time "))
        .collect();
    assert_eq!(boots.len(), 2 * w.files("boot"), "{boots:?}");
    assert_eq!(
        boots
            .iter()
            .filter(|c| c.contains("--emmc-out") && c.contains("--emmc-write-log"))
            .count(),
        2 * w.files("boot")
    );
    assert!(w
        .calls()
        .iter()
        .any(|c| c.starts_with("inspect ") && c.contains("--sim-log")));
    // the same sweep where no booted unit answers a client
    let w = world("silent");
    fs::write(&w.ctl, "no-service\n").unwrap();
    let (ok, out) = w.sweep();
    assert!(!ok, "{out}");
    assert!(w.results().lines().all(|l| l.ends_with(" recovered=false")));
    let (ok, att) = w.attest();
    assert!(!ok && att.contains(" ok=false "), "{att}");
}

/// A start whose input image holds the same card as an earlier start's is not made again: here
/// a start changes nothing, so the second one of every chain is the first one. The line names
/// the image that start ran from, the gate checks that both files are the same card, and a
/// second run of the driver shares with the starts of the first.
// TRLC-LINKS: REQ-SDK-052
fn starts_from_the_same_card_are_shared() {
    for mode in ["", "delta\nbatch\n"] {
        let w = world_of("settled", true);
        fs::write(&w.ctl, mode).unwrap();
        let (ok, out) = w.sweep();
        assert!(ok, "{out}");
        assert_eq!(w.starts(0), w.files("finals"), "{:?}", w.calls());
        let res = w.results();
        for l in res.lines() {
            assert_eq!(word(l, "boot2-shared-from="), word(l, "final-image="));
            assert_eq!(word(l, "boot2-log="), word(l, "boot-log="));
            assert!(!l.contains("boot-shared-from="));
        }
        let (ok, att) = w.attest();
        assert!(ok && att.contains(" ok=true "), "{att}");
        // forget one chain's result: its starts are known, none is made again
        let d = fs::read_dir(w.out.join("boot")).unwrap().next().unwrap();
        fs::remove_file(d.unwrap().path().join("done")).unwrap();
        let n = w.calls().len();
        let (ok, out) = w.sweep();
        assert!(ok, "{out}");
        assert_eq!((w.starts(n), w.results()), (0, res));
    }
}

/// The gate refuses a shared start that is not named, and one whose image file is another card
/// than the line's.
// TRLC-LINKS: REQ-SDK-052
fn a_shared_start_is_named_and_the_same_card() {
    for mode in ["", "delta\nbatch\n"] {
        let w = world_of("settled-refused", true);
        fs::write(&w.ctl, mode).unwrap();
        let (ok, out) = w.sweep();
        assert!(ok, "{out}");
        let res = w.results();
        let p = w.out.join("results.txt");
        let unnamed = |l: &str| {
            let v = l
                .split(' ')
                .filter(|x| !x.starts_with("boot2-shared-from="));
            v.collect::<Vec<_>>().join(" ") + "\n"
        };
        fs::write(&p, res.lines().map(unnamed).collect::<String>()).unwrap();
        let (ok, att) = w.attest();
        assert!(!ok && att.contains("must be named"), "{att}");
        fs::write(&p, &res).unwrap();
        let own = word(res.lines().next().unwrap(), "boot-image=");
        fs::write(own, another_card(fs::read(own).unwrap(), mode.is_empty())).unwrap();
        let (ok, att) = w.attest();
        assert!(!ok && att.contains("the boot saved"), "{att}");
    }
}

/// The image `b`, whole or a delta without sectors (what a start that changed nothing leaves),
/// with one sector changed.
fn another_card(mut b: Vec<u8>, whole: bool) -> Vec<u8> {
    if whole {
        *b.last_mut().unwrap() ^= 1;
    } else {
        assert_eq!(b.len(), 128);
        b[96] = 1;
        b.extend_from_slice(&BOOT_LBA.to_le_bytes());
        b.extend_from_slice(&[0x43; 512]);
    }
    b
}

/// The value of word `key` (with its `=`) of results line `l`.
fn word<'a>(l: &'a str, key: &str) -> &'a str {
    l.split(' ').find_map(|x| x.strip_prefix(key)).unwrap()
}

/// This binary's tests.
const TESTS: [(&str, fn()); 21] = [
    (
        "a_simulator_that_dies_is_no_result",
        a_simulator_that_dies_is_no_result,
    ),
    (
        "a_port_of_another_program_is_no_result",
        a_port_of_another_program_is_no_result,
    ),
    (
        "what_the_record_refuses_shows_at_the_start",
        what_the_record_refuses_shows_at_the_start,
    ),
    (
        "an_install_sweep_names_its_writer",
        an_install_sweep_names_its_writer,
    ),
    (
        "a_way_back_sweep_recovers_with_the_service_that_starts",
        a_way_back_sweep_recovers_with_the_service_that_starts,
    ),
    (
        "a_way_back_sweep_needs_the_image_that_wrote",
        a_way_back_sweep_needs_the_image_that_wrote,
    ),
    (
        "an_interrupted_install_can_be_undone",
        an_interrupted_install_can_be_undone,
    ),
    (
        "the_maker_writes_itself_back_in_both_orders",
        the_maker_writes_itself_back_in_both_orders,
    ),
    (
        "a_maker_way_back_needs_the_start_by_the_rescue_image",
        a_maker_way_back_needs_the_start_by_the_rescue_image,
    ),
    (
        "a_self_update_is_evidence_of_its_own",
        a_self_update_is_evidence_of_its_own,
    ),
    ("a_sweep_passes_attest_sweep", a_sweep_passes_attest_sweep),
    ("a_second_run_resumes", a_second_run_resumes),
    ("failures_are_reported", failures_are_reported),
    ("deltas_and_batch_cuts", deltas_and_batch_cuts),
    (
        "a_dspless_failure_is_not_rerun_by_default",
        a_dspless_failure_is_not_rerun_by_default,
    ),
    ("boots_must_serve_a_client", boots_must_serve_a_client),
    (
        "starts_from_the_same_card_are_shared",
        starts_from_the_same_card_are_shared,
    ),
    (
        "a_shared_start_is_named_and_the_same_card",
        a_shared_start_is_named_and_the_same_card,
    ),
    ("the_keys_may_be_ignored_once", the_keys_may_be_ignored_once),
    (
        "keys_ignored_again_are_no_pass",
        keys_ignored_again_are_no_pass,
    ),
    (
        "recoveries_end_without_cmd_10",
        recoveries_end_without_cmd_10,
    ),
];

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("stub") {
        std::process::exit(stub::main(&args[2..]));
    }
    if args.iter().any(|a| a == "--list") {
        for (n, _) in TESTS {
            println!("{n}: test");
        }
        return;
    }
    let filters: Vec<&String> = args
        .iter()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let picked = |n: &str| filters.is_empty() || filters.iter().any(|x| n.contains(x.as_str()));
    for (name, f) in TESTS.iter().filter(|(n, _)| picked(n)) {
        print!("test {name} ... ");
        f();
        println!("ok");
    }
}

/// By default (`dsp-fallback` off) a recovery that does not end recovered without the DSPs is
/// not run again with them: the sweep fails and names the cut, and no run with the DSPs is made
/// for it.
// TRLC-LINKS: REQ-SDK-052
fn a_dspless_failure_is_not_rerun_by_default() {
    let w = world("nofallback");
    let cut = w.cut_sha("logcut:4:hdr-zero:new");
    fs::write(&w.ctl, format!("brick-nodsp {cut}\n")).unwrap();
    let (ok, out) = w.sweep();
    assert!(!ok, "{out}");
    let recoveries_with_dsps = w
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("run ") && c.contains("/keys ") && !c.contains("--no-dsp"))
        .filter(|c| c.contains(&cut[..16]))
        .count();
    assert_eq!(recoveries_with_dsps, 0, "{:?}", w.calls());
    let res = w.results();
    let failed = fs::read_to_string(w.out.join("failed.txt")).unwrap_or_default();
    let named = res
        .lines()
        .any(|l| l.starts_with("logcut:4:hdr-zero:new") && l.ends_with("recovered=false"))
        || failed.contains("logcut:4:hdr-zero:new");
    assert!(named, "results:\n{res}\nfailed:\n{failed}");
    assert!(!res
        .lines()
        .any(|l| l.starts_with("logcut:4:hdr-zero:new") && l.ends_with("recovered=true")));
    let (ok, att) = w.attest();
    assert!(!ok, "{att}");
}

/// A cut that left the end mark: the first power-on with the keys held starts normally. The
/// driver runs that start with the DSPs, then the recovery from the image it left; the gate
/// counts the cut and prints it.
// TRLC-LINKS: REQ-SDK-052
fn the_keys_may_be_ignored_once() {
    let w = world("mark");
    let (out, l) = w.sweep_marked(MARKED);
    let said = "ignored the keys at the first power-on";
    assert!(out.contains(said), "{out}");
    for k in [
        "-second/sim.log",
        "ignored-log=",
        "ignored-inspect=",
        "ignored-image=",
        "ignored-write-log=",
    ] {
        assert!(l.contains(k), "{k}: {l}");
    }
    assert_eq!(w.results().matches("ignored-log=").count(), 1);
    let (ok, att) = w.attest();
    assert!(ok && att.contains(" keys-ignored=1 "), "{att}");
    let named = |l: &str| l.starts_with(MARKED) && l.contains("keys ignored once");
    assert!(att.lines().any(named), "{att}");
}

/// A cut whose image holds the end mark.
const MARKED: &str = "logcut:end:w1:garbage";

/// If the image that start left ignores the keys again, the cut is no pass: the gate refuses
/// its line. A marked image after a cut in a record is not excused.
// TRLC-LINKS: REQ-SDK-052
fn keys_ignored_again_are_no_pass() {
    let w = world("mark-first");
    let (_, l) = w.sweep_marked(MARKED);
    let again = sha(&fs::read(word(&l, "ignored-image=")).unwrap());
    let marked = w.cut_sha(MARKED);
    let w = world("mark-stays");
    fs::write(&w.ctl, format!("mark {marked}\nmark {again}\n")).unwrap();
    let (ok, out) = w.sweep();
    assert!(!ok, "{out}");
    assert!(!w.results().contains(MARKED));
    let failed = w.failed();
    let named = failed.contains(MARKED) && failed.contains("undecided");
    assert!(named, "{failed}");
    let w = world("mark-record");
    let item = "logcut:4:data-mid:erased";
    fs::write(&w.ctl, format!("mark {}\n", w.cut_sha(item))).unwrap();
    let (ok, out) = w.sweep();
    assert!(!ok && !out.contains("ignored the keys"), "{out}");
}

/// Every recovery runs with `--no-reset`; a parent run stopped by a signal is refused before
/// anything runs.
// TRLC-LINKS: REQ-SDK-052
fn recoveries_end_without_cmd_10() {
    let w = world("noend");
    let (ok, out) = w.sweep();
    assert!(ok, "{out}");
    let updates: Vec<String> = w
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("update ") && !c.contains("--help"))
        .collect();
    assert!(updates
        .iter()
        .all(|c| c.contains("--no-reset") != c.contains("--sim-cut")));
    let w = world("signal");
    let p = w.dir.join("parent.log");
    let t = fs::read_to_string(&p).unwrap();
    fs::write(&p, t.replace(RESET, "stopping on signal at 1.0 s")).unwrap();
    w.refused_at_start("stopped by a signal");
}
