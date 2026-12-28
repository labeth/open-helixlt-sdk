// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Log cuts on synthetic data: a two-record package, a synthetic write log of its update, and
//! the logs and images a sweep harness would produce.

// Test fixtures over small, fixed synthetic data: offsets and seqs cannot overflow, and a
// panic is a test failure, not an input the tool must survive.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use std::fs;
use std::io::Write;

use hxpkg::partition::{sectors_for, USER_DATA_FIRST};
use hxpkg::{Archive, Package};

use crate::gate::{SweepAttestation, SweepRule, MIN_SIM_COMMIT, RUN_FIRMWARE_SWEEP};
use crate::known::{self, Known};
use sha2::Sha256;

/// Records 2 and 4 of the synthetic package: small, both low on the eMMC.
// TRLC-LINKS: REQ-SDK-052
fn pkg() -> Package {
    let full = crate::testpkg::synth_package(0x0300_0000, 0x0102);
    let recs = full
        .archive
        .records
        .into_iter()
        .filter(|r| [2, 4].contains(&r.index))
        .collect();
    Package::new(Archive::new(recs))
}

/// The update a sweep of `pkg` cuts: without records 0/1.
// TRLC-LINKS: REQ-SDK-052
fn update(pkg: &Package) -> Update<'_> {
    Update {
        pkg,
        with_host: false,
    }
}

/// Data sectors of a record (its bytes after the header sector).
// TRLC-LINKS: REQ-SDK-052
fn data_sectors(pkg: &Package, r: u32) -> u64 {
    let n = pkg.archive.record(r).unwrap().partition_bytes().len() as u64;
    sectors_for(n).saturating_sub(1).max(1)
}

struct World {
    dir: PathBuf,
    pkg: Package,
    base: PathBuf,
    final_img: PathBuf,
    final_sha: String,
    wlog: PathBuf,
    lbas: Vec<u64>,
    sim: PathBuf,
    /// The parent's update log (ends with cmd 10) and a recovery's (ends with the close).
    upd: PathBuf,
    rec_upd: PathBuf,
}

/// The one sector outside the partitions that every normal start writes, and its content.
const BOOT_LBA: u64 = 0x8500; // between record 2's data and record 3's header
const BOOT_FILL: u8 = 0x42;
/// The parent's last simulator line but the reports: the firmware's own reset.
const RESET: &str = "host m4 stopped: ResetRequested at pc 0x00000000\n";

/// A recovery run's `run-config:` line, up to its verdict rules hash.
const RECOVERY_CONFIG: &str =
    "run-config: dsp=on inputs=-  script=- window=off usbip=on switches=FS6,FS12 verdict=";
const RULES: &str = "1111111111111111111111111111111111111111111111111111111111111111";

const BUS_TEST: u64 = 1 << 63 | 4 << 56;
const END_LBA: u64 = 0x8005; // between record 1's data and record 2's header

/// The writes of an update of `pkg`: a start-up write, a bus test, then per record the header
/// zeroed, the data, the header, and two end-store writes.
// TRLC-LINKS: REQ-SDK-052
fn update_writes(pkg: &Package) -> Vec<u64> {
    let mut v = vec![USER_DATA_FIRST + 5, BUS_TEST];
    for r in [2, 4] {
        let p = partition::for_record(r).unwrap();
        v.push(p.header_lba);
        v.extend((0..data_sectors(pkg, r)).map(|k| p.data_lba + k));
        v.push(p.header_lba);
    }
    v.extend([END_LBA, END_LBA]);
    v
}

// TRLC-LINKS: REQ-SDK-052
fn unhex(h: &str) -> Vec<u8> {
    (0..h.len() / 2)
        .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

// TRLC-LINKS: REQ-SDK-052
fn write_log_bytes(base_sha: &str, lbas: &[u64], erase_after: Option<u64>) -> Vec<u8> {
    let fill = |seq: u64| seq as u8;
    write_log_of(base_sha, lbas, (erase_after, &fill))
}

/// A write log whose write `seq` fills its sector with `fill(seq)`, with an erase after write
/// `erase_after`.
// TRLC-LINKS: REQ-SDK-052
fn write_log_of(
    base_sha: &str,
    lbas: &[u64],
    (erase_after, fill): (Option<u64>, &dyn Fn(u64) -> u8),
) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&MAGIC);
    b.extend_from_slice(&1u32.to_le_bytes());
    b.extend_from_slice(&512u32.to_le_bytes());
    b.extend_from_slice(&unhex(base_sha));
    let mut c = MIN_SIM_COMMIT.as_bytes().to_vec();
    c.resize(40, 0);
    b.extend_from_slice(&c);
    for (seq, lba) in (1u64..).zip(lbas) {
        b.extend_from_slice(&seq.to_le_bytes());
        b.extend_from_slice(&(seq * 1000).to_le_bytes());
        b.extend_from_slice(&lba.to_le_bytes());
        b.extend_from_slice(&[fill(seq); 512]);
        if erase_after == Some(seq) {
            b.extend_from_slice(&seq.to_le_bytes());
            b.extend_from_slice(&(seq * 1000).to_le_bytes());
            b.extend_from_slice(&(1u64 << 63 | 6 << 56 | 0x100).to_le_bytes());
            b.extend_from_slice(&[0; 512]);
        }
    }
    b
}

/// Runs file `path`, judged with the example known-sites file.
// TRLC-LINKS: REQ-SDK-052
fn evidence(path: &Path) -> gate::Evidence<'_> {
    static KNOWN: std::sync::OnceLock<Known> = std::sync::OnceLock::new();
    let known = KNOWN.get_or_init(|| Known::parse(known::EXAMPLE).unwrap());
    gate::Evidence { path, known }
}

/// A finished plain --exact simulator log on the minimum commit, plus `extra` lines.
// TRLC-LINKS: REQ-SDK-052
fn sim_log(extra: &str) -> String {
    format!(
        "simulator commit: {MIN_SIM_COMMIT}\nrom: host boot ROM (not modelled) reads=1 writes=0 \
         first_read=0.020000:M4:0x10400000 first_write=- last_read=0.020000:M4:0x10400000\n\
         rom_read: master=M4 pc=0x28001000 addr=0x00000000 phys=0x10400000 count=1 \
         first=0.020000 last=0.020000\nrom_sites=1 end\nident: reads=0 unsupported=0 \
         first_unsupported=-\nident_sites=0 end\ntiming mode: exact (x)\n{extra}timing: 9 \
         synchronous calls, 0 late (max 0.0 ns); 1 signals, 0 late (max 0.0 ns)\n"
    )
}

/// A complete recovery update without cmd 10 (`--no-reset`), closed by both sides.
// TRLC-LINKS: REQ-SDK-052
fn update_log(pkg: &Package) -> String {
    ended_update_log(pkg, "close: closed by both sides\n")
}

/// A complete update whose last lines before the summary are `end`.
// TRLC-LINKS: REQ-SDK-052
fn ended_update_log(pkg: &Package, end: &str) -> String {
    format!(
        "{}\npackage: sha256={}\ninspect: full\nsequence: spec3\n= record 2: 0x1800 bytes\n\
         = record 4: 0x1800 bytes\n{end}update: complete records=2,4 chunks=2\n\
         pipe: repeats=0 trailing=0 foreign=0\n",
        crate::identity::line(),
        pkg.sha256_hex()
    )
}

/// The parent's: ended by cmd 10.
// TRLC-LINKS: REQ-SDK-052
fn parent_update_log(pkg: &Package) -> String {
    ended_update_log(pkg, "> cmd 10 End { flag: 1, extra: 0 } [12 bytes] aa\n")
}

/// A sparse image up to the end of record 4's partition with `recs` written at their header
/// sectors, and one start-up byte.
// TRLC-LINKS: REQ-SDK-052
fn image(p: &Path, recs: &[&hxpkg::Record]) {
    let mut f = File::create(p).unwrap();
    let p4 = partition::for_record(4).unwrap();
    f.set_len((p4.data_lba + p4.extent()) * 512).unwrap();
    for r in recs {
        let p = partition::for_record(r.index).unwrap();
        f.seek(SeekFrom::Start(p.header_lba * 512)).unwrap();
        f.write_all(&r.partition_bytes()).unwrap();
    }
    f.seek(SeekFrom::Start(3)).unwrap();
    f.write_all(&[0x5a]).unwrap();
}

// TRLC-LINKS: REQ-SDK-052
fn world(name: &str) -> World {
    let dir = std::env::temp_dir().join(format!("hxu-logcut-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let pkg = pkg();
    let base = dir.join("base.img");
    image(&base, &[]);
    let final_img = dir.join("final.img");
    let recs: Vec<&hxpkg::Record> = pkg.archive.records.iter().collect();
    image(&final_img, &recs);
    let final_sha = sha256_file(&final_img).unwrap();
    let base_sha = sha256_file(&base).unwrap();
    let lbas = update_writes(&pkg);
    let wlog = dir.join("w.hxwlog");
    fs::write(&wlog, write_log_bytes(&base_sha, &lbas, None)).unwrap();
    let w_sha = sha256_file(&wlog).unwrap();
    let sim = dir.join("parent.log");
    fs::write(
        &sim,
        sim_log(&format!(
            "run-config: {PLAIN} verdict=-\nemmc-image: {} sha256={base_sha}\n\
             emmc-write-log: {} writes={} sha256={w_sha}\n{RESET}",
            base.display(),
            wlog.display(),
            lbas.len()
        )),
    )
    .unwrap();
    let upd = dir.join("parent.upd");
    fs::write(&upd, parent_update_log(&pkg)).unwrap();
    let rec_upd = dir.join("rec.upd");
    fs::write(&rec_upd, update_log(&pkg)).unwrap();
    World {
        dir,
        pkg,
        base,
        final_img,
        final_sha,
        wlog,
        lbas,
        sim,
        upd,
        rec_upd,
    }
}

/// The milestones of a boot that counts: attached, the normal start, then a client served.
const BOOT_OK: &str = "usb-attached,normal-boot,service-reply";

/// A normal start of the unit, and the client session bound to it ([`Start::run`]).
#[derive(Clone, Copy)]
struct Start<'a> {
    name: &'a str,
    /// SHA-256 of the image it starts from, and of the one it saves, if given.
    sha: &'a str,
    out: Option<&'a str>,
    /// Its run-config, without the verdict rules.
    cfg: &'a str,
    verdict: &'a str,
    milestones: &'a str,
    /// How the client session ends.
    result: &'a str,
}

impl<'a> Start<'a> {
    /// A start that counts.
    // TRLC-LINKS: REQ-SDK-052
    fn good(name: &'a str, sha: &'a str, out: Option<&'a str>) -> Self {
        Self {
            name,
            sha,
            out,
            cfg: PLAIN,
            verdict: "recovered",
            milestones: BOOT_OK,
            result: "ok",
        }
    }

    /// The image file with the content it starts from: the final one, or one with its hash
    /// beside it.
    // TRLC-LINKS: REQ-SDK-052
    fn from(&self, dir: &Path) -> PathBuf {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "sha"))
            .find(|p| self.name != "b1" && fs::read_to_string(p).unwrap() == self.sha)
            .map_or(dir.join("final.img"), |p| p.with_extension("img"))
    }

    /// Write its log `dir/name.boot`, which reaches the normal start; its write log
    /// `dir/name.wlog` (one write of [`BOOT_LBA`]); and its client session `dir/name.inspect`,
    /// bound to the log as it was once the unit had served it. The log and the session.
    // TRLC-LINKS: REQ-SDK-052
    fn run(&self, dir: &Path) -> (PathBuf, PathBuf) {
        let file = |ext: &str| dir.join(format!("{}.{ext}", self.name));
        let w = write_log_of(self.sha, &[BOOT_LBA], (None, &|_| BOOT_FILL));
        fs::write(file("wlog"), &w).unwrap();
        let head = format!(
            "run-config: {} verdict={RULES}\nemmc-image: {} sha256={}\n\
             7.297459 s milestone normal-boot\n7.512000 s milestone service-reply\n",
            self.cfg,
            self.from(dir).display(),
            self.sha
        );
        let full = sim_log(&format!(
            "{head}verdict: {} reason=\"ok\" at=20.0 milestones={}\n\
             emmc-write-log: w writes=1 sha256={}\n{}",
            self.verdict,
            self.milestones,
            hex(&Sha256::digest(&w)),
            self.out
                .map_or(String::new(), |o| format!("emmc-out: out.img sha256={o}\n"))
        ));
        let m = "7.512000 s milestone service-reply\n";
        let cut = full.find(m).unwrap() + m.len();
        fs::write(file("boot"), &full).unwrap();
        fs::write(file("inspect"), session(self.result, &full, cut)).unwrap();
        (file("boot"), file("inspect"))
    }
}

/// The log of a client session that ended with `result` when the unit's log `boot` was `n`
/// bytes long.
// TRLC-LINKS: REQ-SDK-052
fn session(result: &str, boot: &str, n: usize) -> String {
    format!(
        "inspect: result={result} protocol-id=0x00000001 partitions=16 closed=true\n\
         sim-log: bytes={n} sha256={}\n",
        hex(&Sha256::digest(&boot.as_bytes()[..n]))
    )
}

/// The words of results line `line` but those that start with `drop`.
// TRLC-LINKS: REQ-SDK-052
fn without(line: &str, drop: &str) -> String {
    let kept: Vec<&str> = line
        .split_whitespace()
        .filter(|w| !w.starts_with(drop))
        .collect();
    kept.join(" ")
}

/// Replace `from`, once, by `to` in the text file `p`.
// TRLC-LINKS: REQ-SDK-052
fn patch(p: &Path, from: &str, to: &str) {
    let t = fs::read_to_string(p).unwrap();
    fs::write(p, t.replacen(from, to, 1)).unwrap();
}

/// Replace the value of word `key=` in a results line.
// TRLC-LINKS: REQ-SDK-052
fn set_word(line: &str, key: &str, v: &Path) -> String {
    line.split_whitespace()
        .map(
            |w| match w.strip_prefix(key).and_then(|x| x.strip_prefix('=')) {
                Some(_) => format!("{key}={}", v.display()),
                None => w.to_string(),
            },
        )
        .collect::<Vec<_>>()
        .join(" ")
}

impl World {
    /// The plan items of the parent's write log `wl` at `density` with the default tears.
    // TRLC-LINKS: REQ-SDK-052
    fn plan_of(&self, wl: &WriteLog, density: Density) -> Vec<String> {
        self.full_plan(wl, density).items
    }

    // TRLC-LINKS: REQ-SDK-052
    fn full_plan(&self, wl: &WriteLog, density: Density) -> Plan {
        let src = Source {
            log: wl,
            log_path: &self.wlog,
            base: &self.base,
        };
        plan(
            update(&self.pkg),
            &src,
            (density, &TearSet::vendor().unwrap()),
        )
        .unwrap()
    }

    /// The image the first boot of the final image leaves: the final image with one more sector
    /// written outside the records (as a first boot may), and its SHA-256.
    // TRLC-LINKS: REQ-SDK-052
    fn boot_img(&self) -> (PathBuf, String) {
        let img = self.dir.join(format!("boot-{}.img", &self.final_sha[..12]));
        let sha = img.with_extension("sha");
        if !sha.exists() {
            fs::copy(&self.final_img, &img).unwrap();
            let mut f = fs::OpenOptions::new().write(true).open(&img).unwrap();
            f.seek(SeekFrom::Start(BOOT_LBA * 512)).unwrap();
            f.write_all(&[BOOT_FILL; 512]).unwrap();
            fs::write(&sha, sha256_file(&img).unwrap()).unwrap();
        }
        (img, fs::read_to_string(&sha).unwrap())
    }

    /// The boot words of a results line: two healthy boots, the first of the final image
    /// ([`World::boot_img`] left), the second of what it left, each with a session bound to it.
    // TRLC-LINKS: REQ-SDK-052
    fn boot_words(&self) -> String {
        let (img, b) = self.boot_img();
        let s = self.final_sha.as_str();
        let (b1, i1) = Start::good("b1", s, Some(&b)).run(&self.dir);
        let (b2, i2) = Start::good("b2", &b, Some(&b)).run(&self.dir);
        format!(
            "boot-log={} boot-inspect={} boot-image={} boot-write-log={} boot2-log={} \
             boot2-inspect={} boot2-image={} boot2-write-log={}",
            b1.display(),
            i1.display(),
            img.display(),
            self.dir.join("b1.wlog").display(),
            b2.display(),
            i2.display(),
            img.display(),
            self.dir.join("b2.wlog").display()
        )
    }

    /// A results line for log-cut item `d`, its recovery ending with `verdict` (milestones
    /// `update-mode-forced,usb-attached,normal-boot`).
    // TRLC-LINKS: REQ-SDK-052
    fn line(&self, d: &str, verdict: &str) -> String {
        self.line_rec(d, verdict, (&self.rec_upd, None))
    }

    /// The file `ext` beside the results line of item `d`.
    // TRLC-LINKS: REQ-SDK-052
    fn beside(&self, d: &str, ext: &str) -> PathBuf {
        self.dir
            .join(format!("{}.{ext}", d.replace([':', '='], "_")))
    }

    /// The line for the first log cut with start `s` in place of the one that word `s.name`
    /// (`boot-log`, `boot2-log`) names.
    // TRLC-LINKS: REQ-SDK-052
    fn line_with(&self, s: Start<'_>) -> String {
        let (b, i) = s.run(&self.dir);
        let l = set_word(&self.line(&item(self, "logcut:"), "recovered"), s.name, &b);
        let l = set_word(&l, &s.name.replace("-log", "-inspect"), &i);
        let writes = self.dir.join(format!("{}.wlog", s.name));
        set_word(&l, &s.name.replace("-log", "-write-log"), &writes)
    }

    /// Rewrite the recovery log of item `d` as a run without the DSPs, with `switches`, and
    /// ending with `verdict` and `milestones`.
    // TRLC-LINKS: REQ-SDK-052
    fn no_dsp(&self, d: &str, (switches, verdict, milestones): (&str, &str, &str)) {
        let rec = self.beside(d, "sim");
        patch(&rec, "dsp=on", "dsp=off");
        patch(&rec, "switches=FS6,FS12", &format!("switches={switches}"));
        patch(&rec, "verdict: recovered", &format!("verdict: {verdict}"));
        patch(
            &rec,
            "milestones=update-mode-forced,usb-attached,normal-boot",
            &format!("milestones={milestones}"),
        );
    }

    /// A package of `recs` taken from `from`, written to `name`; its update log beside it.
    // TRLC-LINKS: REQ-SDK-052
    fn sub_package(&self, name: &str, from: &Package, recs: &[u32]) -> (PathBuf, PathBuf) {
        let r = from
            .archive
            .records
            .iter()
            .filter(|r| recs.contains(&r.index))
            .cloned()
            .collect();
        let sub = Package::new(Archive::new(r));
        let p = self.dir.join(name);
        fs::write(&p, sub.to_bytes(None).unwrap()).unwrap();
        let list: Vec<String> = recs.iter().map(u32::to_string).collect();
        let upd = self.dir.join(format!("{name}.upd"));
        let log = format!(
            "{}\npackage: sha256={}\ninspect: full\nsequence: spec3\n\
             close: closed by both sides\nupdate: complete records={} \
             chunks=1\npipe: repeats=0 trailing=0 foreign=0\n",
            crate::identity::line(),
            sub.sha256_hex(),
            list.join(",")
        );
        fs::write(&upd, log).unwrap();
        (p, upd)
    }

    /// As [`World::line`], with the recovery's update log `upd` and recovery package `sub`.
    // TRLC-LINKS: REQ-SDK-052
    fn line_rec(&self, d: &str, verdict: &str, (upd, sub): (&Path, Option<&Path>)) -> String {
        let desc = Desc::parse(d).unwrap();
        let wl = WriteLog::read(&self.wlog).unwrap();
        let stem = d.replace([':', '='], "_");
        // a cut that says `erased` of 0xFF gives an image of its own
        let ff = desc.made_as().1 == ERASED_FF;
        let out = format!("{:064x}", desc.at | u64::from(ff) << 40);
        let fault = match wl.lba(desc.at).filter(|_| desc.unreadable()) {
            Some(lba) => (
                format!(" emmc-read-error={}", read_error(lba)),
                "emmc-read-errors: sectors=1 failed-reads=2 unreadable-at-end=0\n",
            ),
            None => (String::new(), ""),
        };
        let cut = self.dir.join(format!("{stem}.cut"));
        fs::write(
            &cut,
            format!(
                "emmc-cut base={} log={} at={} lba={:#x} tear={} seed={} changed-sectors=1 \
                 delta-sha256=00 erases=0 other-area={} out={out}\n",
                wl.base_sha256,
                wl.sha256,
                desc.at,
                wl.lba(desc.at).unwrap(),
                desc.made_as().0,
                desc.seed.map_or("-".into(), |s| s.to_string()),
                wl.other_area_upto(desc.at)
            ),
        )
        .unwrap();
        let final_sha = &self.final_sha;
        let rec = self.dir.join(format!("{stem}.sim"));
        fs::write(
            &rec,
            sim_log(&format!(
                "{RECOVERY_CONFIG}{RULES}{}\nemmc-image: cut.img sha256={out}\nverdict: {verdict} \
                 reason=\"x y\" at=9.5 milestones=update-mode-forced,usb-attached,normal-boot\n\
                 emmc-out: final.img sha256={final_sha}\n{}",
                fault.0, fault.1
            )),
        )
        .unwrap();
        let sub = sub.map_or(String::new(), |p| format!(" recovery-pkg={}", p.display()));
        format!(
            "{d} kind=logcut parent-log={} parent-update-log={} write-log={} base-image={} \
             cut={} sim-log={} update-log={} final-image={} {} recovered=true{sub}",
            self.sim.display(),
            self.upd.display(),
            self.wlog.display(),
            self.base.display(),
            cut.display(),
            rec.display(),
            upd.display(),
            self.final_img.display(),
            self.boot_words()
        )
    }

    /// A classic (client-cut) results entry for a stage item.
    // TRLC-LINKS: REQ-SDK-052
    fn stage(&self, d: &str) -> SweepCut {
        SweepCut {
            desc: d.into(),
            recovered: true,
            logs: vec![sim_log(""), sim_log("")],
            sim_fast: false,
            reduced_inspect: false,
            origin: None,
            anomalies: Some(0),
            untouched: Some(0),
            no_dsp: false,
            keys_ignored: false,
            client: Some(crate::identity::token()),
        }
    }

    /// Every plan item: stage items classic, log cuts through the verifier.
    // TRLC-LINKS: REQ-SDK-052
    fn cuts(&self, v: &mut Verifier, plan: &[String], skip: Option<&str>) -> Vec<SweepCut> {
        plan.iter()
            .filter(|d| Some(d.as_str()) != skip)
            .map(|d| {
                if d.starts_with("logcut:") {
                    v.line(1, &self.line(d, "recovered")).unwrap()
                } else {
                    self.stage(d)
                }
            })
            .collect()
    }

    /// What a log-cut sweep of the package with key `key` says of `cuts` of `plan`.
    // TRLC-LINKS: REQ-SDK-052
    fn sweep<'a>(
        &self,
        key: &'a str,
        plan: &'a [String],
        cuts: &'a [SweepCut],
    ) -> SweepAttestation<'a> {
        SweepAttestation {
            key,
            target: RUN_FIRMWARE_SWEEP,
            kind: PLAN_LOGCUT,
            plan,
            cuts,
            no_dsp_evidence: None,
            allowed: None,
            records: None,
            host: None,
            crc32: None,
            programs: None,
        }
    }

    // TRLC-LINKS: REQ-SDK-052
    fn record(&self, plan: &[String], cuts: &[SweepCut]) -> Result<gate::SimRun, String> {
        self.record_as(&self.sweep(&self.pkg.sha256_hex(), plan, cuts))
    }

    /// The gate's record of sweep `a`, in a new runs file.
    // TRLC-LINKS: REQ-SDK-052
    fn record_as(&self, a: &SweepAttestation<'_>) -> Result<gate::SimRun, String> {
        let runs = self.dir.join("runs.txt");
        let _ = fs::remove_file(&runs);
        gate::record_firmware_sweep(&evidence(&runs), a, &|_| Ok(()))
    }

    // TRLC-LINKS: REQ-SDK-052
    fn sweep_missing(&self) -> bool {
        let rule = SweepRule::Full(gate::cut_plan(&self.pkg, false));
        evidence(&self.dir.join("runs.txt"))
            .missing_runs(&self.pkg.sha256_hex(), &rule)
            .iter()
            .any(|m| m.contains("full cut plan"))
    }
}

impl Drop for World {
    // TRLC-LINKS: REQ-SDK-052
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn write_log_parses_and_hashes() {
    let w = world("parse");
    let wl = WriteLog::read(&w.wlog).unwrap();
    assert_eq!(wl.lbas, w.lbas);
    let sha = |p: &Path| sha256_file(p).unwrap();
    assert_eq!(
        [&wl.sha256, &wl.base_sha256, &wl.sim_commit],
        [&sha(&w.wlog), &sha(&w.base), MIN_SIM_COMMIT]
    );
    assert_eq!(wl.check_areas(), Ok(1));
    assert_eq!(wl.other_area_upto(1), 0);
    assert_eq!(wl.other_area_upto(2), 1);
}

// TRLC-LINKS: REQ-SDK-052
/// A cut-off entry, a gap in the seqs, a bad magic.
#[test]
fn a_damaged_write_log_is_refused() {
    let w = world("damaged");
    let mut b = fs::read(&w.wlog).unwrap();
    b.truncate(b.len() - 1);
    assert!(WriteLog::from_reader(&b[..])
        .unwrap_err()
        .contains("cut off"));
    let mut b = fs::read(&w.wlog).unwrap();
    b[HEADER_LEN] = 7;
    assert!(WriteLog::from_reader(&b[..]).unwrap_err().contains("seq 7"));
    b[0] = b'X';
    assert!(WriteLog::from_reader(&b[..]).unwrap_err().contains("magic"));
}

/// The seqs of the parent's record writes: 1 start-up, 2 bus test, record 2 from 3, record 4
/// after it, then the end store. Per record its first header write, its last one and its data
/// sectors.
// TRLC-LINKS: REQ-SDK-052
fn record_seqs(w: &World) -> [(u64, u64, u64); 2] {
    let (n2, n4) = (data_sectors(&w.pkg, 2), data_sectors(&w.pkg, 4));
    let (h2, f2) = (3, 3 + n2 + 1);
    [(h2, f2, n2), (f2 + 1, f2 + 1 + n4 + 1, n4)]
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn every_role_of_a_record_is_sampled() {
    let w = world("roles");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let pts = points(&wl, &[2, 4], (Density::Sample, &w.pkg.sha256_hex())).unwrap();
    let [(h2, f2, n2), (h4, f4, n4)] = record_seqs(&w);
    let want = [
        ("2", "hdr-zero", h2),
        ("2", "data-first", h2 + 1),
        ("2", "data-mid", h2 + 1 + n2 / 2),
        ("2", "data-last", h2 + n2),
        ("2", "hdr-final", f2),
        ("4", "hdr-zero", h4),
        ("4", "data-first", h4 + 1),
        ("4", "data-mid", h4 + 1 + n4 / 2),
        ("4", "data-last", h4 + n4),
        ("4", "hdr-final", f4),
        ("end", "w0", f4 + 1),
        ("end", "w1", f4 + 2),
    ];
    let got: Vec<(&str, &str, u64)> = pts
        .iter()
        .map(|p| (p.record.as_str(), p.role.as_str(), p.at))
        .collect();
    assert_eq!(got, want);
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn every_sampled_write_is_torn_in_every_way() {
    let w = world("tears");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let full = w.full_plan(&wl, Density::Sample);
    let plan = &full.items;
    let [(h2, f2, _), (_, f4, _)] = record_seqs(&w);
    // 7 before-cmd items, abort:2:0, then 12 writes with 10 tears each, less `erased` where
    // the sector was erased-looking (zero) before: every write but the two final headers and
    // the second end-store write, which overwrite an earlier write of the log
    assert_eq!((plan.len(), full.dropped.len()), (8 + 12 * 10 - 9, 9));
    assert_eq!(
        plan[7..11],
        [
            "abort:2:0".to_string(),
            format!("logcut:2:hdr-zero:old:at={h2}"),
            format!("logcut:2:hdr-zero:new:at={h2}"),
            format!("logcut:2:hdr-zero:partial@4:at={h2}"),
        ]
    );
    assert_eq!(
        full.dropped[0].comment(),
        format!(
            "# dropped logcut:2:hdr-zero:erased:at={h2}: same cut image as \
             logcut:2:hdr-zero:old:at={h2}"
        )
    );
    assert!(plan.contains(&format!("logcut:2:hdr-final:erased:at={f2}")));
    let g = Desc::parse(&plan[16]).unwrap();
    let want = seed(&w.pkg.sha256_hex(), h2, "garbage");
    assert_eq!((g.tear.as_str(), g.seed), ("garbage", Some(want)));
    for at in [8, 12, 16, 24, 256] {
        let d = format!("logcut:4:hdr-final:partial@{at}:at={f4}");
        assert!(plan.contains(&d), "{d}");
    }
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn denser_plans_keep_every_sampled_item() {
    let w = world("denser");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let plan = w.plan_of(&wl, Density::Sample);
    let [(_, _, n2), (_, _, n4)] = record_seqs(&w);
    let every = w.plan_of(&wl, Density::Every);
    let writes = 3 + n2 as usize + n4 as usize;
    assert_eq!(every.len(), 8 + 3 * 10 + writes * 9);
    assert!(plan.iter().all(|d| every.contains(d)));
    let random = w.plan_of(&wl, Density::Random(3));
    assert!(random.len() > plan.len() && random.len() <= 8 + (12 + 6) * 10);
    assert!(plan.iter().all(|d| random.contains(d)));
    assert_eq!(Density::parse("random:3"), Ok(Density::Random(3)));
    assert!(Density::parse("most").is_err());
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn write_logs_the_plan_refuses() {
    let w = world("refuse");
    let key = w.pkg.sha256_hex();
    let base_sha = sha256_file(&w.base).unwrap();
    let parse = |lbas: &[u64], erase: Option<u64>| {
        WriteLog::from_reader(&write_log_bytes(&base_sha, lbas, erase)[..]).unwrap()
    };
    let err = |wl: &WriteLog| points(wl, &[2, 4], (Density::Sample, &key)).unwrap_err();
    // boot partition, RPMB and unaligned writes; an erase
    for (area, what) in [(1u64, "boot partition 1"), (3, "RPMB"), (5, "unaligned")] {
        let mut l = w.lbas.clone();
        l.push(1 << 63 | area << 56 | 2);
        assert!(err(&parse(&l, None)).contains(what), "{area}");
    }
    assert!(err(&parse(&w.lbas, Some(4))).contains("erase"));
    // a write into a partition the package does not hold
    let mut l = w.lbas.clone();
    l.push(partition::for_record(5).unwrap().data_lba);
    assert!(err(&parse(&l, None)).contains("record 5"));
    // a record's header never written; header not written last
    let p4 = partition::for_record(4).unwrap();
    let l: Vec<u64> = w
        .lbas
        .iter()
        .copied()
        .filter(|x| *x != p4.header_lba)
        .collect();
    assert!(err(&parse(&l, None)).contains("record 4"));
    let mut l = w.lbas.clone();
    l.retain(|x| *x != END_LBA);
    l.push(p4.data_lba);
    assert!(err(&parse(&l, None)).contains("do not enclose"));
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn a_complete_log_cut_sweep_qualifies() {
    let w = world("ok");
    let mut v = Verifier::new(&w.pkg, false);
    let wl = WriteLog::read(&w.wlog).unwrap();
    let plan0 = w.plan_of(&wl, Density::Sample);
    let cuts = w.cuts(&mut v, &plan0, None);
    assert_eq!(v.plan().unwrap(), plan0);
    let r = w.record(&plan0, &cuts).unwrap();
    assert!(r.ok, "{}", r.line());
    assert!(r.plan.as_deref().unwrap().starts_with("logcut:"));
    assert_eq!(
        (r.cuts, r.bricks, r.timing.as_str(), r.late_calls),
        (plan0.len(), 0, "exact", Some(0))
    );
    assert!(!w.sweep_missing());
}

// TRLC-LINKS: REQ-SDK-052
/// A final image given as a delta over the parent's input image (`--emmc-out-delta`) is
/// checked as the full image it stands for: same hash, records and untouched compare. A delta
/// over another base, or one whose image is not what the recovery saved, is refused.
#[test]
fn a_final_image_may_be_a_delta() {
    let w = world("delta");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let plan0 = w.plan_of(&wl, Density::Sample);
    let d = plan0.iter().find(|d| d.starts_with("logcut:")).unwrap();
    let full = w.line(d, "recovered");
    let delta = w.dir.join("final.delta");
    let (base, img) = (fs::read(&w.base).unwrap(), fs::read(&w.final_img).unwrap());
    fs::write(&delta, crate::image::delta_bytes(&base, &img)).unwrap();
    let line = full.replace(
        &format!("final-image={}", w.final_img.display()),
        &format!("final-image={}", delta.display()),
    ) + &format!(" boot-shared-from={}", w.final_img.display());
    let a = Verifier::new(&w.pkg, false).line(1, &full).unwrap();
    let b = Verifier::new(&w.pkg, false).line(1, &line).unwrap();
    assert!(b.recovered && b.untouched == Some(0));
    assert_eq!(a, b);
    // a sector of the image changed: not the image the recovery saved
    let mut other = img.clone();
    other[5] ^= 1;
    fs::write(&delta, crate::image::delta_bytes(&base, &other)).unwrap();
    let e = Verifier::new(&w.pkg, false).line(1, &line).unwrap_err();
    assert!(e.contains("final-image"), "{e}");
    // against another base
    let mut b2 = base.clone();
    b2[700] ^= 1;
    fs::write(&delta, crate::image::delta_bytes(&b2, &img)).unwrap();
    let e = Verifier::new(&w.pkg, false).line(1, &line).unwrap_err();
    assert!(e.contains("a delta against base"), "{e}");
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn a_missing_item_is_refused() {
    let w = world("missing");
    let mut v = Verifier::new(&w.pkg, false);
    let wl = WriteLog::read(&w.wlog).unwrap();
    let plan0 = w.plan_of(&wl, Density::Sample);
    let gone = plan0
        .iter()
        .find(|d| d.contains(":hdr-final:partial@12:"))
        .unwrap()
        .clone();
    let cuts = w.cuts(&mut v, &plan0, Some(&gone));
    let e = w.record(&plan0, &cuts).unwrap_err();
    assert!(e.contains("1 of") && e.contains(&gone), "{e}");
    assert!(w.sweep_missing());
}

/// Why line `l` is refused with `from` replaced by `to` in the file `p`, which is as it was
/// again afterwards.
// TRLC-LINKS: REQ-SDK-052
fn refusal_with(w: &World, l: &str, (p, from, to): (&Path, &str, &str)) -> String {
    let t = fs::read_to_string(p).unwrap();
    assert!(t.contains(from), "{from}");
    patch(p, from, to);
    let e = judge(w, l).unwrap_err();
    fs::write(p, t).unwrap();
    e
}

// TRLC-LINKS: REQ-SDK-052
/// The cut names the parent's write log, input image and sector.
#[test]
fn a_cut_of_another_run_is_refused() {
    let w = world("hash");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let d = item(&w, "logcut:4:data-last:old");
    let good = w.line(&d, "recovered");
    assert!(judge(&w, &good).is_ok());
    let at = Desc::parse(&d).unwrap().at;
    let one = format!("{:064x}", 1);
    for (from, to, what) in [
        (
            format!("log={}", wl.sha256),
            format!("log={one}"),
            "write log",
        ),
        (
            format!("base={}", wl.base_sha256),
            format!("base={one}"),
            "input image",
        ),
        (
            format!("lba={:#x}", wl.lba(at).unwrap()),
            "lba=0x1".into(),
            "LBA",
        ),
    ] {
        let e = refusal_with(&w, &good, (&w.beside(&d, "cut"), &from, &to));
        assert!(e.contains(what), "{what}: {e}");
    }
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn a_recovery_or_parent_of_another_image_is_refused() {
    let w = world("hash-runs");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let d = item(&w, "logcut:4:data-last:old");
    let good = w.line(&d, "recovered");
    let rec = w.beside(&d, "sim");
    let logged = format!("sha256={}", wl.sha256);
    let two = format!("sha256={:064x}", 2);
    let (start, saved) = ("emmc-image: cut.img sha256=", "emmc-out: final.img sha256=");
    for (file, from, to, what) in [
        // the parent's write-log line names another file
        (&w.sim, logged.as_str(), two.as_str(), "its write log"),
        // the recovery did not start from the cut image; it saved another final image
        (&rec, start, &format!("{start}f"), "started from image"),
        (&rec, saved, &format!("{saved}f"), "final-image"),
    ] {
        let e = refusal_with(&w, &good, (file, from, to));
        assert!(e.contains(what), "{what}: {e}");
    }
    // the parent wrote another package
    let other = crate::testpkg::synth_package(1, 2);
    fs::write(&w.upd, parent_update_log(&other)).unwrap();
    let e = judge(&w, &good).unwrap_err();
    assert!(e.contains("no complete update"), "{e}");
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn a_bricked_verdict_fails_the_sweep() {
    let w = world("brick");
    let mut v = Verifier::new(&w.pkg, false);
    let wl = WriteLog::read(&w.wlog).unwrap();
    let plan0 = w.plan_of(&wl, Density::Sample);
    let mut cuts = w.cuts(&mut v, &plan0, None);
    let i = plan0
        .iter()
        .position(|d| d.contains(":hdr-final:garbage:"))
        .unwrap();
    let c = v.line(1, &w.line(&plan0[i], "bricked")).unwrap();
    assert!(!c.recovered);
    cuts[i] = c;
    let r = w.record(&plan0, &cuts).unwrap();
    assert!(!r.ok && r.bricks == 1, "{}", r.line());
    assert!(w.sweep_missing());
    // a verdict= word that disagrees with the log is refused outright
    let l = format!("{} verdict=recovered", w.line(&plan0[i], "bricked"));
    assert!(v.line(1, &l).unwrap_err().contains("verdict="));
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn descriptors_round_trip() {
    let d = "logcut:15:data-mid:garbage:at=42:seed=7";
    assert_eq!(Desc::parse(d).unwrap().text(), d);
    assert!(Desc::parse("logcut:15:data-mid:garbage:at=42").is_none());
    assert!(Desc::parse("logcut:15:data-mid:old:at=42:seed=7").is_none());
    assert!(Desc::parse("logcut:15:data-mid:melted:at=42").is_none());
    for t in ["partial@4", "partial-old@12", "partial@511", "partial"] {
        let d = format!("logcut:15:hdr-zero:{t}:at=42");
        assert_eq!(Desc::parse(&d).unwrap().text(), d);
    }
    for t in [
        "partial@0",
        "partial@512",
        "partial@04",
        "partial@",
        "partial-new@4",
    ] {
        assert!(
            Desc::parse(&format!("logcut:15:hdr-zero:{t}:at=42")).is_none(),
            "{t}"
        );
    }
    let v = verdict("verdict: bricked reason=\"no usb at=3\" at=12.0 milestones=-").unwrap();
    assert_eq!((v.word.as_str(), v.milestones.len()), ("bricked", 0));
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn a_recovery_may_use_a_sub_package_holding_the_cut_record() {
    let w = world("sub");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let plan0 = w.plan_of(&wl, Density::Sample);
    let find = |pre: &str| plan0.iter().find(|d| d.starts_with(pre)).unwrap().clone();
    let (sub4, upd4) = w.sub_package("sub4.hxf", &w.pkg, &[4]);
    let mut v = Verifier::new(&w.pkg, false);
    // a cut in record 4 and an end-store cut recover with the record-4 package
    for d in [find("logcut:4:data-mid:old"), find("logcut:end:w0:new")] {
        let c = v.line(1, &w.line_rec(&d, "recovered", (&upd4, Some(&sub4))));
        assert!(c.unwrap().recovered, "{d}");
    }
    // not for a cut in record 2
    let d2 = find("logcut:2:hdr-final:erased");
    let e = v.line(1, &w.line_rec(&d2, "recovered", (&upd4, Some(&sub4))));
    assert!(e.unwrap_err().contains("does not hold the cut record 2"));
    // the recovery update must be of the named sub-package
    let l = w.line_rec(
        &find("logcut:4:data-first:old"),
        "recovered",
        (&w.rec_upd, Some(&sub4)),
    );
    assert!(!v.line(1, &l).unwrap().recovered);
    // a sub-package whose record differs from the package's is refused
    let other = crate::testpkg::synth_package(0x0301_0000, 0x0102);
    let (bad, bad_upd) = w.sub_package("bad.hxf", &other, &[4]);
    let l = w.line_rec(
        &find("logcut:4:data-last:new"),
        "recovered",
        (&bad_upd, Some(&bad)),
    );
    assert!(v.line(1, &l).unwrap_err().contains("byte-identical"));
}

const PLAIN: &str = "dsp=on inputs=- script=- window=off usbip=off switches=-";

/// The first three log cuts of the plan.
// TRLC-LINKS: REQ-SDK-052
fn three_cuts(w: &World) -> Vec<String> {
    let cuts = the_plan(w).into_iter().filter(|d| d.starts_with("logcut:"));
    cuts.take(3).collect()
}

/// The line of cut `d` with start `s` as its first one; the recovery run itself is stopped
/// before any normal start.
// TRLC-LINKS: REQ-SDK-052
fn with_first_start(w: &World, d: &str, s: Start<'_>) -> String {
    let l = w.line(d, "recovered");
    patch(&w.beside(d, "sim"), ",normal-boot", "");
    let (b, i) = s.run(&w.dir);
    set_word(&set_word(&l, "boot-log", &b), "boot-inspect", &i)
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn several_cuts_may_share_one_boot_log() {
    let w = world("boot");
    let items = three_cuts(&w);
    let bi = w.boot_img().1;
    let good = |name| Start::good(name, &w.final_sha, Some(&bi));
    let mut v = Verifier::new(&w.pkg, false);
    for d in &items {
        let l = with_first_start(&w, d, good("shared"));
        assert!(v.line(1, &l).unwrap().recovered, "{d}");
    }
    assert!(v.cut_rules.iter().all(|(_, r)| r == RULES));
    // a bricked boot fails the cut
    let bricked = Start {
        verdict: "bricked",
        ..good("brick")
    };
    let l = with_first_start(&w, &items[1], bricked);
    assert!(!v.line(1, &l).unwrap().recovered);
    let x = format!("{:064x}", 9);
    let other = Start::good("other", &x, Some(&w.final_sha));
    let l = w.line(&items[2], "recovered");
    let (b, i) = other.run(&w.dir);
    let l = set_word(&set_word(&l, "boot-log", &b), "boot-inspect", &i);
    assert!(v.line(1, &l).unwrap_err().contains("not the final image"));
    // another verdict rules file in the same sweep is refused
    let l = with_first_start(&w, &items[2], good("rules"));
    patch(&w.dir.join("rules.boot"), RULES, &"2".repeat(64));
    let e = v.line(1, &l).unwrap_err();
    assert!(
        e.contains("verdict rules") || e.contains("another boot log"),
        "{e}"
    );
}

// TRLC-LINKS: REQ-SDK-052
/// An empty inputs file is allowed for a start; inputs, switches, a script, no DSPs or a window
/// are not.
#[test]
fn a_start_runs_as_the_unit_does() {
    let w = world("boot-config");
    let bi = w.boot_img().1;
    let d = &three_cuts(&w)[2];
    let mut v = Verifier::new(&w.pkg, false);
    let mut run = |name: &str, cfg: &str| {
        let s = Start {
            cfg,
            ..Start::good(name, &w.final_sha, Some(&bi))
        };
        v.line(1, &with_first_start(&w, d, s))
    };
    let empty = PLAIN.replace("inputs=-", &format!("inputs={EMPTY_SHA256}"));
    assert!(run("inputs", &empty).unwrap().recovered);
    let e = run("inputs2", &PLAIN.replace("inputs=-", "inputs=ab")).unwrap_err();
    assert!(e.contains("inputs=ab"), "{e}");
    for (what, from, to) in [
        ("switches", "switches=-", "switches=FS6,FS12"),
        ("script", "script=-", "script=cd"),
        ("dsp", "dsp=on", "dsp=off"),
        ("window", "window=off", "window=on"),
    ] {
        let e = run("bad", &PLAIN.replace(from, to)).unwrap_err();
        assert!(e.contains(&format!("run-config {what}=")), "{e}");
    }
}

/// The milestones of a recovery that reached update mode and stopped there.
const ENTRY: &str = "update-mode-forced,usb-attached";

// TRLC-LINKS: REQ-SDK-052
/// Every log cut recovered without the DSPs, the final start from one shared boot log: the
/// sweep counts once it names the evidence that this is the same.
#[test]
fn recoveries_without_dsps_name_their_evidence() {
    let w = world("nodsp");
    let plan0 = the_plan(&w);
    let mut v = Verifier::new(&w.pkg, false);
    let mut cut = |d: &String| {
        if !d.starts_with("logcut:") {
            return w.stage(d);
        }
        let l = w.line(d, "recovered");
        w.no_dsp(d, ("FS6,FS12", "recovered", ENTRY));
        let c = v.line(1, &l).unwrap();
        assert!(c.recovered && c.no_dsp, "{d}");
        c
    };
    let cuts: Vec<SweepCut> = plan0.iter().map(&mut cut).collect();
    let e = w.record(&plan0, &cuts).unwrap_err();
    assert!(e.contains("--no-dsp-evidence"), "{e}");
    let key = w.pkg.sha256_hex();
    let named = SweepAttestation {
        no_dsp_evidence: Some("notes/equivalence.md"),
        ..w.sweep(&key, &plan0, &cuts)
    };
    let r = w.record_as(&named).unwrap();
    let nodsp = " nodsp=notes/equivalence.md client=";
    assert!(r.ok && r.line().contains(nodsp), "{}", r.line());
    assert_eq!(gate::SimRun::parse(&r.line()), Some(r));
    assert!(!w.sweep_missing());
}

// TRLC-LINKS: REQ-SDK-052
/// Refused: without FS6+FS12, reaching normal boot or boot failure, not recovered. A cut run
/// (classic stage item) without DSPs need not end recovered.
#[test]
fn recoveries_without_dsps_only_on_the_fs6_fs12_path() {
    let w = world("nodsp-path");
    let d = item(&w, "logcut:4:");
    let (both, fail) = ("FS6,FS12", "update-mode-bootfail");
    for (run, what) in [
        (("FS6", "recovered", ENTRY), "FS6+FS12"),
        (
            (both, "recovered", "update-mode-forced,normal-boot"),
            "normal-boot",
        ),
        ((both, "recovered", fail), fail),
        ((both, "undecided", ENTRY), "not recovered"),
    ] {
        let l = w.line(&d, "recovered");
        w.no_dsp(&d, run);
        let e = judge(&w, &l).unwrap_err();
        assert!(e.contains(what), "{what}: {e}");
    }
    let cut_run = format!(
        "run-config: dsp=off inputs=- script=- window=off usbip=on switches=FS6,FS12 \
         verdict={RULES}\nverdict: undecided reason=\"cut\" at=1.0 milestones={ENTRY}\n"
    );
    assert_eq!(check_dsp(&cut_run, false), Ok(true));
    assert!(check_dsp(&cut_run, true).is_err());
    assert_eq!(check_dsp(&sim_log(""), true), Ok(false));
}

// TRLC-LINKS: REQ-SDK-052
/// With the DSPs, no switch held, no inputs (or an empty file).
#[test]
fn the_parent_runs_as_the_unit_does() {
    let w = world("parent-config");
    let l = w.line(&item(&w, "logcut:4:"), "recovered");
    for (from, to, what) in [
        ("dsp=on", "dsp=off", "dsp=on"),
        ("switches=-", "switches=FS1", "switches=-"),
        ("inputs=-", "inputs=ab", "inputs=ab"),
    ] {
        let e = refusal_with(&w, &l, (&w.sim, from, to));
        assert!(e.contains(what), "{what}: {e}");
    }
    patch(&w.sim, "inputs=-", &format!("inputs={EMPTY_SHA256}"));
    assert!(judge(&w, &l).is_ok());
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn cuts_with_one_cut_image_share_one_recovery() {
    let w = world("share");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let plan0 = w.plan_of(&wl, Density::Sample);
    let find = |pre: &str| plan0.iter().find(|d| d.starts_with(pre)).unwrap().clone();
    // the helper gives every tear of one write the same out= (as identical images would)
    let (d1, d2) = (find("logcut:4:data-mid:old"), find("logcut:4:data-mid:new"));
    let rec = |d: &str| w.dir.join(format!("{}.sim", d.replace([':', '='], "_")));
    let mut v = Verifier::new(&w.pkg, false);
    assert!(v.line(1, &w.line(&d1, "recovered")).unwrap().recovered);
    let shared = w.line(&d2, "recovered").replace(
        &rec(&d2).display().to_string(),
        &rec(&d1).display().to_string(),
    );
    assert!(shared.contains(&rec(&d1).display().to_string()));
    let c = v.line(1, &shared).unwrap();
    assert!(c.recovered);
    assert_eq!((v.cut_rules.len(), v.images.len()), (2, 1));
    // another cut image cannot borrow that recovery
    let d3 = find("logcut:4:data-last:old");
    let other = w.line(&d3, "recovered").replace(
        &rec(&d3).display().to_string(),
        &rec(&d1).display().to_string(),
    );
    assert!(v
        .line(1, &other)
        .unwrap_err()
        .contains("started from image"));
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn recoveries_may_use_the_reduced_inspection_the_parent_not() {
    let w = world("reduced");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let plan0 = w.plan_of(&wl, Density::Sample);
    let d = plan0.iter().find(|d| d.starts_with("logcut:2:")).unwrap();
    let upd = w.dir.join("reduced.upd");
    fs::write(
        &upd,
        update_log(&w.pkg).replace("inspect: full", "inspect: reduced"),
    )
    .unwrap();
    let mut v = Verifier::new(&w.pkg, false);
    let c = v
        .line(1, &w.line_rec(d, "recovered", (&upd, None)))
        .unwrap();
    assert!(c.recovered && !c.reduced_inspect);
    fs::write(
        &w.upd,
        parent_update_log(&w.pkg).replace("inspect: full", "inspect: reduced"),
    )
    .unwrap();
    let e = Verifier::new(&w.pkg, false)
        .line(1, &w.line_rec(d, "recovered", (&upd, None)))
        .unwrap_err();
    assert!(e.contains("full one"), "{e}");
}

impl World {
    /// A `kind=stage` line for stage item `d`: a cut run from the base image stopping at
    /// `SIM-CUT d` (record 2 in progress), and a recovery ending with `verdict`.
    // TRLC-LINKS: REQ-SDK-052
    fn stage_line(&self, d: &str, verdict: &str) -> String {
        let stem = d.replace([':', '='], "_");
        let out = format!("{:064x}", 0xc0ffee_u64 + stem.len() as u64);
        let base_sha = sha256_file(&self.base).unwrap();
        let cut = self.dir.join(format!("{stem}.cutrun"));
        fs::write(
            &cut,
            sim_log(&format!(
                "run-config: {PLAIN} verdict=-\nemmc-image: base.img sha256={base_sha}\n\
                 emmc-out: cut.img sha256={out}\n"
            )),
        )
        .unwrap();
        let cut_upd = self.dir.join(format!("{stem}.cutupd"));
        fs::write(
            &cut_upd,
            format!(
                "{}\npackage: sha256={}\ninspect: full\nsequence: spec3\n\
                 = record 2: 0x1800 bytes\n\
                 SIM-CUT {d}\npipe: repeats=0 trailing=0 foreign=0\n",
                crate::identity::line(),
                self.pkg.sha256_hex()
            ),
        )
        .unwrap();
        let rec = self.dir.join(format!("{stem}.rec"));
        fs::write(
            &rec,
            sim_log(&format!(
                "{RECOVERY_CONFIG}{RULES}\nemmc-image: cut.img sha256={out}\nverdict: {verdict} \
                 reason=\"x\" at=9.5 milestones=update-mode-forced,usb-attached,normal-boot\n\
                 emmc-out: final.img sha256={}\n",
                self.final_sha
            )),
        )
        .unwrap();
        format!(
            "{d} kind=stage cut-log={} cut-update-log={} base-image={} sim-log={} \
             update-log={} final-image={} {} recovered=true",
            cut.display(),
            cut_upd.display(),
            self.base.display(),
            rec.display(),
            self.rec_upd.display(),
            self.final_img.display(),
            self.boot_words()
        )
    }
}

/// A verifier that has judged one log cut: a stage line's final image is compared with the
/// changes of the parent, which a log-cut line names.
// TRLC-LINKS: REQ-SDK-052
fn stage_verifier(w: &World) -> Verifier<'_> {
    let mut v = Verifier::new(&w.pkg, false);
    v.line(1, &w.line(&item(w, "logcut:"), "recovered"))
        .unwrap();
    v
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn stage_items_checked_from_the_cut_run_on() {
    let w = world("stage");
    let plan0 = the_plan(&w);
    let e = Verifier::new(&w.pkg, false)
        .stage(1, &w.stage_line("before-cmd:9", "recovered"))
        .unwrap_err();
    assert!(e.contains("parent"), "{e}");
    let mut v = stage_verifier(&w);
    let mut cut = |d: &String| {
        let c = if d.starts_with("logcut:") {
            v.line(1, &w.line(d, "recovered")).unwrap()
        } else {
            v.stage(1, &w.stage_line(d, "recovered")).unwrap()
        };
        assert!(c.recovered && c.untouched == Some(0), "{d}");
        c
    };
    let cuts: Vec<SweepCut> = plan0.iter().map(&mut cut).collect();
    assert_eq!(v.plan().unwrap(), plan0);
    let r = w.record(&plan0, &cuts).unwrap();
    assert!(r.ok && r.bricks == 0, "{}", r.line());
    assert!(!w.sweep_missing());
    // a bricked recovery is not recovered, whatever recovered= says
    let l = w.stage_line("before-cmd:9", "bricked");
    assert!(!v.stage(1, &l).unwrap().recovered);
}

// TRLC-LINKS: REQ-SDK-052
/// Refused: another start image, switches, a snapshot, no SIM-CUT, reduced inspection, another
/// package, a recovery not from the cut run's image.
#[test]
fn a_stage_line_of_another_run_is_refused() {
    let w = world("stage-refused");
    let mut v = stage_verifier(&w);
    let (base, cut) = (
        "emmc-image: base.img sha256=",
        "emmc-image: cut.img sha256=",
    );
    let snapshot = "loaded snapshot s at 1.0 s\ntiming mode:";
    let refusals: [(&str, &str, &str, &str); 7] = [
        ("cutrun", base, &format!("{base}f"), "base-image"),
        ("cutrun", "switches=-", "switches=FS6", "switches=-"),
        ("cutrun", "timing mode:", snapshot, "snapshot"),
        (
            "cutupd",
            "SIM-CUT before-cmd:9",
            "SIM-CUT before-cmd:10",
            "SIM-CUT",
        ),
        ("cutupd", "inspect: full", "inspect: reduced", "reduced"),
        ("cutupd", "package: sha256=", "package: sha256=0", "package"),
        ("rec", cut, &format!("{cut}f"), "started from"),
    ];
    for (ext, from, to, what) in refusals {
        let l = w.stage_line("before-cmd:9", "recovered");
        patch(&w.beside("before-cmd:9", ext), from, to);
        let e = v.stage(1, &l).unwrap_err();
        assert!(e.contains(what), "{what}: {e}");
    }
    assert!(v.stage(1, "inside:2:0 kind=stage recovered=true").is_err());
}

// TRLC-LINKS: REQ-SDK-052
/// The record in progress at the cut must be in the recovery's sub-package; any will do before
/// anything is written.
#[test]
fn a_stage_recovery_may_use_a_sub_package() {
    let w = world("stage-sub");
    let mut v = stage_verifier(&w);
    let with = |d: &str, (sub, upd): &(PathBuf, PathBuf)| {
        let l = set_word(&w.stage_line(d, "recovered"), "update-log", upd);
        format!("{l} recovery-pkg={}", sub.display())
    };
    let sub4 = w.sub_package("sub4.hxf", &w.pkg, &[4]);
    let e = v.stage(1, &with("before-cmd:9", &sub4)).unwrap_err();
    assert!(e.contains("cut record 2"), "{e}");
    let sub2 = w.sub_package("sub2.hxf", &w.pkg, &[2]);
    let c = v.stage(1, &with("before-cmd:9", &sub2)).unwrap();
    assert!(c.recovered);
    let c = v.stage(1, &with("before-cmd:6", &sub4)).unwrap();
    assert!(c.recovered);
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn a_stage_line_from_another_base_is_refused_when_the_plan_is_made() {
    let w = world("stage-base");
    let mut v = stage_verifier(&w);
    let other = w.dir.join("other-base.img");
    fs::write(&other, b"other").unwrap();
    let l = w.stage_line("before-cmd:2", "recovered");
    let sha = |p: &Path| sha256_file(p).unwrap();
    let run = w.beside("before-cmd:2", "cutrun");
    patch(&run, &sha(&w.base), &sha(&other));
    v.stage(1, &set_word(&l, "base-image", &other)).unwrap();
    let e = v.plan().unwrap_err();
    assert!(e.contains("not the parent's input image"), "{e}");
}

// TRLC-LINKS: REQ-SDK-052
#[test]
fn a_header_sector_inside_another_partitions_extent_is_that_partitions_header() {
    // record 12's extent reaches record 11's header sector (spec 09)
    let p11 = partition::for_record(11).unwrap();
    let p12 = partition::for_record(12).unwrap();
    assert!((p12.data_lba..p12.data_lba + p12.extent()).contains(&p11.header_lba));
    let w = world("overlap");
    let base_sha = sha256_file(&w.base).unwrap();
    let key = w.pkg.sha256_hex();
    let rec = |p: &partition::Partition, n: u64| {
        let mut v = vec![p.header_lba];
        v.extend((0..n).map(|k| p.data_lba + k));
        v.push(p.header_lba);
        v
    };
    // records 11 then 12, as the update writes them, then the end store
    let mut lbas = rec(p11, 4);
    let h12 = lbas.len() as u64 + 1;
    lbas.extend(rec(p12, 3));
    lbas.extend([END_LBA]);
    let wl = WriteLog::from_reader(&write_log_bytes(&base_sha, &lbas, None)[..]).unwrap();
    let pts = points(&wl, &[11, 12], (Density::Sample, &key)).unwrap();
    let got: Vec<(&str, &str, u64)> = pts
        .iter()
        .map(|p| (p.record.as_str(), p.role.as_str(), p.at))
        .collect();
    assert_eq!(
        got,
        [
            ("11", "hdr-zero", 1),
            ("11", "data-first", 2),
            ("11", "data-mid", 4),
            ("11", "data-last", 5),
            ("11", "hdr-final", 6),
            ("12", "hdr-zero", h12),
            ("12", "data-first", h12 + 1),
            ("12", "data-mid", h12 + 2),
            ("12", "data-last", h12 + 3),
            ("12", "hdr-final", h12 + 4),
            ("end", "w0", h12 + 5),
        ]
    );
    // record 11 alone: its header writes are not writes into record 12's partition
    let wl = WriteLog::from_reader(&write_log_bytes(&base_sha, &rec(p11, 4), None)[..]).unwrap();
    assert_eq!(
        points(&wl, &[11], (Density::Sample, &key)).unwrap().len(),
        5
    );
}

// TRLC-LINKS: REQ-SDK-052
/// Tear modes as emmc-cut builds them: a split keeps bytes on either side, garbage is the
/// seeded splitmix stream.
#[test]
fn tears_split_inside_small_headers() {
    let (old, new) = ([0xAAu8; 512], [0x55u8; 512]);
    let p = Tear::Partial(12).sector(&old, &new, 0);
    assert_eq!((&p[..12], &p[12..]), (&new[..12], &old[12..]));
    let q = Tear::PartialOld(12).sector(&old, &new, 0);
    assert_eq!((&q[..12], &q[12..]), (&old[..12], &new[12..]));
    assert_eq!(Tear::Old.sector(&old, &new, 0), old);
    assert_eq!(Tear::New.sector(&old, &new, 0), new);
    assert_eq!(Tear::Erased.sector(&old, &new, 0), [ERASED; 512]);
    let g = Tear::Garbage.sector(&old, &new, 7);
    assert_eq!(
        g,
        Tear::Garbage.sector(&new, &old, 7),
        "garbage ignores the data"
    );
    assert_ne!(g, Tear::Garbage.sector(&old, &new, 8));
    // splitmix64 from seed 0: first output 0xE220A8397B1DCDAF (Steele, Lea, Flood 2014)
    let z = Tear::Garbage.sector(&old, &new, 0);
    assert_eq!(z[..8], 0xE220_A839_7B1D_CDAFu64.to_le_bytes());
}

// TRLC-LINKS: REQ-SDK-052
/// Names parse only in their canonical form (a bare `partial` is `partial@256`); the tear set
/// refuses unknown and repeated modes.
#[test]
fn tears_are_named_one_way() {
    let all = parse_tears(DEFAULT_TEARS).unwrap();
    assert_eq!(all.len(), 10);
    for t in &all {
        assert_eq!(Tear::parse(&t.text()), Some(*t));
    }
    for t in [4u16, 8, 12, 16, 24, 256] {
        assert!(all.contains(&Tear::Partial(t)), "{t}");
    }
    assert_eq!(Tear::parse("partial"), Some(Tear::Partial(256)));
    assert!(same_tear("partial", "partial@256"));
    for (a, b) in [("partial", "partial@4"), ("partial@4", "partial-old@4")] {
        assert!(!same_tear(a, b), "{a} {b}");
    }
    // a bare partial in a set, a repeated mode, a split at the sector's end
    for set in ["old,partial", "old,old", "old,partial@512"] {
        assert!(parse_tears(set).is_err(), "{set}");
    }
    assert_eq!(
        parse_tears("old,partial-old@100").unwrap(),
        [Tear::Old, Tear::PartialOld(100)]
    );
}

// TRLC-LINKS: REQ-SDK-052
/// Tears that leave the sector as another tear of the same write does give the same image and
/// are dropped with the item they repeat: an identical rewrite keeps only `old` (and the
/// erased and garbage sectors that differ); zeroing a 16-byte header drops `erased` and
/// `partial@256` as `new`, while splits inside the header stay. Tears of
/// different writes are never compared, and a write without known sectors keeps every tear.
#[test]
fn duplicate_tears_are_dropped_and_recorded() {
    let mut hdr = [0u8; 512];
    hdr[..16].copy_from_slice(&[
        0x03, 0x26, 0x11, 0x56, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
    ]);
    let mut sectors = Sectors::new();
    sectors.insert(5, (hdr, [0u8; 512])); // a header zeroed
    sectors.insert(6, ([0x77; 512], [0x77; 512])); // data rewritten unchanged
    let pt = |at, role: &str| Point {
        again: false,
        record: "9".into(),
        role: role.into(),
        at,
    };
    let pts = [pt(5, "hdr-zero"), pt(6, "data-first"), pt(7, "data-mid")];
    let tears = "old,new,erased,partial@4,partial-old@4,partial@256,garbage";
    let tears = TearSet::parse(tears).unwrap();
    let p = logcut_items(&pts, ("00", &tears), &sectors).unwrap();
    let at = |at: u64| -> Vec<String> {
        p.items
            .iter()
            .filter(|d| d.contains(&format!(":at={at}")))
            .map(|d| Desc::parse(d).unwrap().tear)
            .collect()
    };
    assert_eq!(
        at(5),
        ["old", "new", "partial@4", "partial-old@4", "garbage"]
    );
    assert_eq!(at(6), ["old", "erased", "garbage"]);
    assert_eq!(at(7).len(), 7, "no sectors known: nothing dropped");
    let dropped: Vec<(String, String)> = p
        .dropped
        .iter()
        .map(|d| {
            let (a, b) = (
                Desc::parse(&d.item).unwrap(),
                Desc::parse(&d.same_as).unwrap(),
            );
            assert_eq!(a.at, b.at, "only within one write");
            (a.tear, b.tear)
        })
        .collect();
    let want = [
        ("erased", "new"),
        ("partial@256", "new"),
        ("new", "old"),
        ("partial@4", "old"),
        ("partial-old@4", "old"),
        ("partial@256", "old"),
    ];
    let want: Vec<(String, String)> = want
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
    assert_eq!(dropped, want);
}

// TRLC-LINKS: REQ-SDK-052
/// The plan's sectors come from the base image and the earlier writes of the log; a log file
/// that changed since it was read is refused.
#[test]
fn plan_sectors_replay_the_log() {
    let w = world("sectors");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let src = Source {
        log: &wl,
        log_path: &w.wlog,
        base: &w.base,
    };
    let p2 = partition::for_record(2).unwrap();
    let (hdr, _) = writes_of(&wl, p2);
    let seqs = hdr.iter().copied().collect();
    let s = src.sectors(&seqs).unwrap();
    let (h0, h1) = (hdr[0], hdr[1]);
    assert_eq!(
        s[&h0],
        ([0u8; 512], [h0 as u8; 512]),
        "first write: base contents"
    );
    assert_eq!(
        s[&h1],
        ([h0 as u8; 512], [h1 as u8; 512]),
        "then the earlier write"
    );
    let mut b = fs::read(&w.wlog).unwrap();
    let n = b.len();
    b[n - 1] ^= 1;
    fs::write(&w.wlog, b).unwrap();
    assert!(src.sectors(&seqs).unwrap_err().contains("changed"));
}

// TRLC-LINKS: REQ-SDK-052
/// The gate requires the partial splits it planned, and the cut's provenance must name the
/// same split: a cut made at another split is refused; an older simulator's bare
/// `tear=partial` counts as `partial@256`.
#[test]
fn the_gate_checks_the_split_of_a_partial_tear() {
    let w = world("split");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let plan0 = w.plan_of(&wl, Density::Sample);
    let mut v = Verifier::new(&w.pkg, false);
    let p4 = plan0.iter().find(|d| d.contains(":partial@4:")).unwrap();
    let p256 = plan0.iter().find(|d| d.contains(":partial@256:")).unwrap();
    let stem = |d: &str| w.dir.join(format!("{}.cut", d.replace([':', '='], "_")));
    // provenance of another split
    let l = w.line(p4, "recovered");
    let c = stem(p4);
    let t = fs::read_to_string(&c).unwrap();
    fs::write(&c, t.replace("tear=partial@4 ", "tear=partial@8 ")).unwrap();
    assert!(v.line(1, &l).unwrap_err().contains("tear= differs"));
    // an older simulator's bare partial is partial@256
    let l = w.line(p256, "recovered");
    let c = stem(p256);
    let t = fs::read_to_string(&c).unwrap();
    fs::write(&c, t.replace("tear=partial@256 ", "tear=partial ")).unwrap();
    v.line(1, &l).unwrap();
    // a sweep without one planned split does not cover the plan
    let mut v = Verifier::new(&w.pkg, false);
    let cuts = w.cuts(&mut v, &plan0, Some(p4));
    assert_eq!(v.plan().unwrap(), plan0);
    assert!(w.record(&plan0, &cuts).unwrap_err().contains(p4.as_str()));
}

// ---- oracle tests: known-bad sweeps the gate must refuse, healthy controls it must pass

/// The results file of a whole healthy sweep of `w`: every log cut and stage item, each with
/// its recovery and two served boots of the final image.
// TRLC-LINKS: REQ-SDK-052
fn results_text(w: &World, plan0: &[String]) -> String {
    plan0
        .iter()
        .map(|d| {
            if d.starts_with("logcut:") {
                w.line(d, "recovered")
            } else {
                w.stage_line(d, "recovered")
            }
        })
        .map(|l| l + "\n")
        .collect()
}

/// `Verifier::results` then the gate's record of the sweep.
// TRLC-LINKS: REQ-SDK-052
fn attest(w: &World, plan0: &[String], text: &str) -> Result<gate::SimRun, String> {
    let mut v = Verifier::new(&w.pkg, false);
    let cuts = v.results(text)?;
    assert_eq!(v.plan().unwrap(), plan0);
    w.record(plan0, &cuts)
}

// TRLC-LINKS: REQ-SDK-052
fn the_plan(w: &World) -> Vec<String> {
    let wl = WriteLog::read(&w.wlog).unwrap();
    w.plan_of(&wl, Density::Sample)
}

// TRLC-LINKS: REQ-SDK-052
/// Control: a healthy sweep, checked as attest-sweep checks a results file, qualifies.
#[test]
fn oracle_a_healthy_sweep_passes() {
    let w = world("oracle-ok");
    let plan0 = the_plan(&w);
    let r = attest(&w, &plan0, &results_text(&w, &plan0)).unwrap();
    assert!(r.ok && r.bricks == 0 && r.allowed.is_none(), "{}", r.line());
    assert!(!w.sweep_missing());
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-505
/// USB attach is not a working update service: a boot without a client served after its
/// normal start, or whose session failed, does not count; for the first and the second boot.
#[test]
fn oracle_refuses_attach_without_a_service_reply() {
    let w = world("oracle-reply");
    let b = w.boot_img().1;
    for (log, img) in [("boot-log", &w.final_sha), ("boot2-log", &b)] {
        let good = Start::good(log, img, Some(&b));
        assert!(judge(&w, &w.line_with(good)).unwrap().recovered);
        for (milestones, result) in [
            ("usb-attached,normal-boot", "ok"),
            ("usb-attached,service-reply,normal-boot", "ok"),
            ("usb-attached", "ok"),
            (BOOT_OK, "mismatch"),
        ] {
            let l = w.line_with(Start {
                milestones,
                result,
                ..good
            });
            let c = judge(&w, &l).unwrap();
            assert!(!c.recovered, "{log}: {milestones} {result}");
        }
    }
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-505
/// The session must have its result, and have ended after the normal start served it; for the
/// first and the second boot.
#[test]
fn oracle_refuses_a_session_that_ended_too_early() {
    let w = world("oracle-session");
    let b = w.boot_img().1;
    for (log, img) in [("boot-log", &w.final_sha), ("boot2-log", &b)] {
        let l = w.line_with(Start::good(log, img, Some(&b)));
        let p = w.dir.join(format!("{log}.inspect"));
        let boot = fs::read_to_string(w.dir.join(format!("{log}.boot"))).unwrap();
        let until = |m: &str| session("ok", &boot, boot.find(m).unwrap());
        // no result line: the session never got its replies
        let t = fs::read_to_string(&p).unwrap();
        let bare = t.lines().skip(1).collect::<Vec<_>>().join("\n");
        for (text, what) in [
            (bare, "no result"),
            (until("7.297459 s milestone"), "before the normal start"),
            (until("7.512000 s milestone"), "before the unit served it"),
        ] {
            fs::write(&p, text).unwrap();
            assert!(!judge(&w, &l).unwrap().recovered, "{log}: {what}");
        }
    }
}

// TRLC-LINKS: REQ-SDK-052
/// Both boots and both sessions are required: a line without one is not recovered, a second
/// boot that fails does not count, and one that starts from another image is refused.
#[test]
fn oracle_refuses_a_missing_second_boot() {
    let w = world("oracle-second");
    let plan0 = the_plan(&w);
    let d = plan0.iter().find(|d| d.starts_with("logcut:")).unwrap();
    let full = w.line(d, "recovered");
    for k in [
        "boot-log",
        "boot-inspect",
        "boot-image",
        "boot2-log",
        "boot2-inspect",
        "boot-write-log",
        "boot2-image",
        "boot2-write-log",
    ] {
        let c = judge(&w, &without(&full, &format!("{k}="))).unwrap();
        assert!(!c.recovered, "without {k}=");
    }
    let b = w.boot_img().1;
    for v in ["bricked", "undecided"] {
        let l = w.line_with(Start {
            verdict: v,
            ..Start::good("boot2-log", &b, Some(&b))
        });
        assert!(
            !Verifier::new(&w.pkg, false).line(1, &l).unwrap().recovered,
            "{v}"
        );
    }
    // the second boot must start from the image the first one saved
    let x = format!("{:064x}", 7);
    let l = w.line_with(Start::good("boot2-log", &x, None));
    let e = Verifier::new(&w.pkg, false).line(1, &l).unwrap_err();
    assert!(
        e.contains("boot2") && e.contains("not the final image"),
        "{e}"
    );
    // a line naming a key twice is refused
    let e = Verifier::new(&w.pkg, false)
        .line(1, &format!("{full} boot2-log=x"))
        .unwrap_err();
    assert!(e.contains("given twice"), "{e}");
}

// TRLC-LINKS: REQ-SDK-052
/// A session log of another boot (stale, or of the other boot of the same image) is refused.
#[test]
fn oracle_refuses_stale_logs() {
    let w = world("oracle-stale");
    let plan0 = the_plan(&w);
    let d = plan0.iter().find(|d| d.starts_with("logcut:")).unwrap();
    let l = w.line(d, "recovered");
    let word = |k: &str| {
        l.split_whitespace()
            .find_map(|x| x.strip_prefix(&format!("{k}=")))
            .map(PathBuf::from)
            .unwrap()
    };
    // the second boot's session given for the first boot
    let swapped = set_word(&l, "boot-inspect", &word("boot2-inspect"));
    let e = Verifier::new(&w.pkg, false).line(1, &swapped).unwrap_err();
    assert!(e.contains("another boot log"), "{e}");
    // a session of an earlier boot: its log was longer
    let old = w.dir.join("old.inspect");
    fs::write(
        &old,
        "inspect: result=ok protocol-id=0x1 partitions=16 closed=true\nsim-log: bytes=999999 \
         sha256=00\n",
    )
    .unwrap();
    let e = Verifier::new(&w.pkg, false)
        .line(1, &set_word(&l, "boot2-inspect", &old))
        .unwrap_err();
    assert!(e.contains("another run"), "{e}");
    // a session log not bound to any boot
    fs::write(
        &old,
        "inspect: result=ok protocol-id=0x1 partitions=16 closed=true\n",
    )
    .unwrap();
    let e = Verifier::new(&w.pkg, false)
        .line(1, &set_word(&l, "boot-inspect", &old))
        .unwrap_err();
    assert!(e.contains("names no boot log"), "{e}");
    // a boot log of another image (an older final image)
    let x = format!("{:064x}", 5);
    let s = w.final_sha.clone();
    let l2 = w.line_with(Start::good("boot-log", &x, Some(&s)));
    let e = Verifier::new(&w.pkg, false).line(1, &l2).unwrap_err();
    assert!(e.contains("not the final image"), "{e}");
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-516
/// An image file that is not the one the runs saved is refused: the final image, and the image
/// between the boots.
#[test]
fn oracle_refuses_swapped_images() {
    let w = world("oracle-swap");
    let plan0 = the_plan(&w);
    let d = plan0.iter().find(|d| d.starts_with("logcut:")).unwrap();
    let l = w.line(d, "recovered");
    let e = Verifier::new(&w.pkg, false)
        .line(1, &set_word(&l, "final-image", &w.base))
        .unwrap_err();
    assert!(e.contains("final-image"), "{e}");
    let e = Verifier::new(&w.pkg, false)
        .line(1, &set_word(&l, "boot-image", &w.base))
        .unwrap_err();
    assert!(e.contains("boot-image"), "{e}");
    // the first boot saved an image without the records: the second boot's image is no good
    let s = w.final_sha.clone();
    let base_sha = sha256_file(&w.base).unwrap();
    let l = w.line_with(Start::good("boot-log", &s, Some(&base_sha)));
    let l = set_word(&l, "boot-image", &w.base);
    let (b2, i2) = Start::good("b2base", &base_sha, None).run(&w.dir);
    let l = set_word(&set_word(&l, "boot2-log", &b2), "boot2-inspect", &i2);
    let e = Verifier::new(&w.pkg, false).line(1, &l).unwrap_err();
    assert!(e.contains("not what its write log says"), "{e}");
}

// TRLC-LINKS: REQ-SDK-052
/// Exactly one row per planned cut: a second row, a row for no planned cut, a row without
/// kind= or of another kind in a log-cut sweep are refused.
#[test]
fn oracle_refuses_duplicate_extra_and_classic_rows() {
    let w = world("oracle-rows");
    let plan0 = the_plan(&w);
    let text = results_text(&w, &plan0);
    let first = text.lines().find(|l| l.starts_with("logcut:")).unwrap();
    let e = attest(&w, &plan0, &format!("{text}{first}\n")).unwrap_err();
    assert!(e.contains("a second line"), "{e}");
    // the same through the gate's record: a duplicate, and a row outside the plan
    let mut v = Verifier::new(&w.pkg, false);
    let cuts = v.results(&text).unwrap();
    let mut dup = cuts.clone();
    dup.push(cuts[0].clone());
    assert!(w
        .record(&plan0, &dup)
        .unwrap_err()
        .contains("more than one"));
    let mut extra = cuts.clone();
    extra.push(w.stage("before-cmd:99"));
    assert!(w
        .record(&plan0, &extra)
        .unwrap_err()
        .contains("no cut of the plan"));
    // a conflicting second row (another verdict) for one cut is refused the same way
    let mut conflict = cuts.clone();
    let mut c = cuts[0].clone();
    c.recovered = !c.recovered;
    conflict.push(c);
    assert!(w
        .record(&plan0, &conflict)
        .unwrap_err()
        .contains("more than one"));
    // classic rows and other kinds in a log-cut results file
    let stage = plan0.iter().find(|d| !d.starts_with("logcut:")).unwrap();
    for bad in [
        format!("{stage} recovered=true sim-log=a sim-log=b"),
        format!("{stage} kind=classic recovered=true"),
    ] {
        let t = text.replace(&format!("{stage} kind=stage"), "#");
        let t: String = t
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| format!("{l}\n"))
            .collect();
        let e = attest(&w, &plan0, &format!("{t}{bad}\n")).unwrap_err();
        assert!(e.contains("kind="), "{bad}: {e}");
    }
}

// TRLC-LINKS: REQ-SDK-052
/// A recovery or boot that ends undecided is not recovered, and the sweep then fails.
#[test]
fn oracle_an_undecided_verdict_fails_the_sweep() {
    let w = world("oracle-undecided");
    let plan0 = the_plan(&w);
    let d = plan0.iter().find(|d| d.contains(":data-mid:old")).unwrap();
    let text = results_text(&w, &plan0);
    let good = w.line(d, "recovered");
    let bad = w.line(d, "undecided");
    let t = text.replace(&good, &bad);
    let r = attest(&w, &plan0, &t).unwrap();
    assert!(!r.ok && r.bricks == 1, "{}", r.line());
    assert!(w.sweep_missing());
    // the first boot undecided
    let s = w.final_sha.clone();
    let b = w.boot_img().1;
    let l = w.line_with(Start {
        verdict: "undecided",
        ..Start::good("boot-log", &s, Some(&b))
    });
    assert!(!Verifier::new(&w.pkg, false).line(1, &l).unwrap().recovered);
}

/// Rewrite `w`'s final image with sector `lba` set to `fill` (bytes), as a raw image.
// TRLC-LINKS: REQ-SDK-052
fn set_final_sector(w: &mut World, lba: u64, fill: &[u8; 512]) {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .open(&w.final_img)
        .unwrap();
    f.seek(SeekFrom::Start(lba * 512)).unwrap();
    f.write_all(fill).unwrap();
    drop(f);
    w.final_sha = sha256_file(&w.final_img).unwrap();
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
/// The whole card is compared: a changed sector outside the written partitions fails the cut
/// unless it holds the parent run's own last write there.
#[test]
fn oracle_the_parents_own_last_write_is_expected() {
    let mut w = world("oracle-card");
    let plan0 = the_plan(&w);
    let d = item(&w, "logcut:");
    // control: the parent's own end-store write, as it left it (the last write to END_LBA)
    let last = w.lbas.len() as u8;
    set_final_sector(&mut w, END_LBA, &[last; 512]);
    let mut v = Verifier::new(&w.pkg, false);
    let c = v.line(1, &w.line(&d, "recovered")).unwrap();
    assert!(c.recovered && c.untouched == Some(0));
    assert_eq!(v.cards[&w.final_sha].parent, vec![END_LBA]);
    let r = attest(&w, &plan0, &results_text(&w, &plan0)).unwrap();
    assert!(r.ok, "{}", r.line());
    // the parent wrote that sector, but not this content: unexpected
    set_final_sector(&mut w, END_LBA, &[last ^ 0xff; 512]);
    let c = judge(&w, &w.line(&d, "recovered")).unwrap();
    assert_eq!(c.untouched, Some(1));
}

/// A sector nobody writes (between record 1's data and record 2's header).
const STRAY: u64 = BOOT_LBA + 1;

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
/// A sector nobody wrote fails the cut, in a raw final image and in a delta.
#[test]
fn oracle_an_unexpected_changed_sector_fails_the_cut() {
    let mut w = world("oracle-stray");
    let plan0 = the_plan(&w);
    let d = item(&w, "logcut:");
    set_final_sector(&mut w, STRAY, &[0x77; 512]);
    let mut v = Verifier::new(&w.pkg, false);
    let c = v.line(1, &w.line(&d, "recovered")).unwrap();
    assert_eq!(c.untouched, Some(1));
    let card = &v.cards[&w.final_sha];
    assert_eq!(card.unexpected, (1, vec![STRAY]));
    assert!(card.describe().contains("unexpected=0x8501"));
    let r = attest(&w, &plan0, &results_text(&w, &plan0)).unwrap();
    assert!(!r.ok && r.bricks > 0, "{}", r.line());
    // the same as a delta over the parent's input image
    let delta = w.dir.join("final.delta");
    let (base, img) = (fs::read(&w.base).unwrap(), fs::read(&w.final_img).unwrap());
    fs::write(&delta, crate::image::delta_bytes(&base, &img)).unwrap();
    let l = set_word(&w.line(&d, "recovered"), "final-image", &delta)
        + &format!(" boot-shared-from={}", w.final_img.display());
    assert_eq!(judge(&w, &l).unwrap().untouched, Some(1));
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
/// Control: an allow-list naming the sector; recorded with the sweep.
#[test]
fn oracle_an_allowed_sector_is_recorded_with_the_sweep() {
    let mut w = world("oracle-allow");
    let plan0 = the_plan(&w);
    set_final_sector(&mut w, STRAY, &[0x77; 512]);
    let allow = w.dir.join("allow.txt");
    fs::write(&allow, format!("# owner-reviewed\n{STRAY:#x}\n")).unwrap();
    let mut v = Verifier::new(&w.pkg, false);
    v.allow(&allow).unwrap();
    let cuts = v.results(&results_text(&w, &plan0)).unwrap();
    assert_eq!(v.cards[&w.final_sha].allowed, (1, vec![STRAY]));
    let key = w.pkg.sha256_hex();
    let allowed = SweepAttestation {
        allowed: v.allowed_sha(),
        ..w.sweep(&key, &plan0, &cuts)
    };
    let r = w.record_as(&allowed).unwrap();
    assert!(r.ok, "{}", r.line());
    let word = format!(" allow={} client=", sha256_file(&allow).unwrap());
    assert!(r.line().contains(&word), "{}", r.line());
    assert_eq!(gate::SimRun::parse(&r.line()), Some(r));
}

/// The writes of an update of `pkg` (as [`update_writes`]) with `n` end-store writes.
// TRLC-LINKS: REQ-SDK-052
fn update_writes_with_end(pkg: &Package, n: usize) -> Vec<u64> {
    let mut v = update_writes(pkg);
    v.truncate(v.len() - 2);
    v.extend(std::iter::repeat_n(END_LBA, n));
    v
}

/// The end points of `points` as (role, seq).
// TRLC-LINKS: REQ-SDK-052
fn end_points(pts: &[Point]) -> Vec<(String, u64)> {
    pts.iter()
        .filter(|p| p.record == "end")
        .map(|p| (p.role.clone(), p.at))
        .collect()
}

// TRLC-LINKS: REQ-SDK-052
/// A long end phase: the sample keeps the first and last 16 end writes and 16 centred at a
/// quarter, the half and three quarters of the list, named by their index in the full list;
/// `every` keeps all; `random:K` adds K more outside the windows.
#[test]
fn end_writes_are_sampled_in_windows() {
    let w = world("endwin");
    let key = w.pkg.sha256_hex();
    let base_sha = sha256_file(&w.base).unwrap();
    let lbas = update_writes_with_end(&w.pkg, 300);
    let first_end = (lbas.len() - 300 + 1) as u64;
    let wl = WriteLog::from_reader(&write_log_bytes(&base_sha, &lbas, None)[..]).unwrap();
    let want: Vec<usize> = (0..16)
        .chain(67..83)
        .chain(142..158)
        .chain(217..233)
        .chain(284..300)
        .collect();
    assert_eq!(end_indices(300, Density::Sample, &key), want);
    let got = end_points(&points(&wl, &[2, 4], (Density::Sample, &key)).unwrap());
    let expect: Vec<(String, u64)> = want
        .iter()
        .map(|k| (format!("w{k}"), first_end + *k as u64))
        .collect();
    assert_eq!(got, expect);
    let every = end_points(&points(&wl, &[2, 4], (Density::Every, &key)).unwrap());
    assert_eq!(every.len(), 300);
    assert_eq!(every[299], ("w299".to_string(), first_end + 299));
    let random = end_points(&points(&wl, &[2, 4], (Density::Random(5), &key)).unwrap());
    assert_eq!(random.len(), want.len() + 5);
    assert_eq!(random[..want.len()], expect[..]);
    assert!(random[want.len()..].iter().all(|(r, at)| {
        let k: usize = r[1..].parse().unwrap();
        !want.contains(&k) && *at == first_end + k as u64
    }));
    // windows that overlap merge: 81 writes keep 5 windows' worth less the overlaps
    let short = end_indices(81, Density::Sample, &key);
    assert!(short.len() < 81 && short.windows(2).all(|p| p[0] < p[1]));
}

// TRLC-LINKS: REQ-SDK-052
/// At most 5 windows' worth of end writes: the sample keeps every one, as before windows.
#[test]
fn a_short_end_phase_keeps_every_end_write() {
    let w = world("endshort");
    let key = w.pkg.sha256_hex();
    let base_sha = sha256_file(&w.base).unwrap();
    let lbas = update_writes_with_end(&w.pkg, 5 * END_WINDOW);
    let first_end = (lbas.len() - 5 * END_WINDOW + 1) as u64;
    let wl = WriteLog::from_reader(&write_log_bytes(&base_sha, &lbas, None)[..]).unwrap();
    let got = end_points(&points(&wl, &[2, 4], (Density::Sample, &key)).unwrap());
    let want: Vec<(String, u64)> = (0..5 * END_WINDOW)
        .map(|k| (format!("w{k}"), first_end + k as u64))
        .collect();
    assert_eq!(got, want);
}

// TRLC-LINKS: REQ-SDK-052
/// The gate's plan (attest-sweep) and the sample plan (cut-plan, sweep-run) agree on a long
/// end phase, item for item.
#[test]
fn the_gate_and_the_sample_plan_agree_on_a_long_end_phase() {
    let w = world("endgate");
    let base_sha = sha256_file(&w.base).unwrap();
    let lbas = update_writes_with_end(&w.pkg, 300);
    let path = w.dir.join("long.hxwlog");
    fs::write(&path, write_log_bytes(&base_sha, &lbas, None)).unwrap();
    let wl = WriteLog::read(&path).unwrap();
    let src = Source {
        log: &wl,
        log_path: &path,
        base: &w.base,
    };
    let gate = gate_plan(update(&w.pkg), &src).unwrap();
    let tears = TearSet::vendor().unwrap();
    let sample = plan(update(&w.pkg), &src, (Density::Sample, &tears)).unwrap();
    assert_eq!(gate.items, sample.items);
    let ends: std::collections::BTreeSet<&str> = gate
        .items
        .iter()
        .filter_map(|d| d.strip_prefix("logcut:end:"))
        .filter_map(|d| d.split(':').next())
        .collect();
    assert_eq!(ends.len(), 5 * END_WINDOW);
}

// TRLC-LINKS: REQ-SDK-052
/// The plan of a vendor update's sweep, item for item and with what it drops, as it was before the
/// tears of a rescue sweep came: evidence names its digest.
#[test]
fn the_plan_of_a_vendor_sweep_has_not_changed() {
    let w = world("vendorplan");
    let base_sha = sha256_file(&w.base).unwrap();
    let lbas = update_writes_with_end(&w.pkg, 30);
    let path = w.dir.join("v.hxwlog");
    fs::write(&path, write_log_bytes(&base_sha, &lbas, None)).unwrap();
    let wl = WriteLog::read(&path).unwrap();
    let src = Source {
        log: &wl,
        log_path: &path,
        base: &w.base,
    };
    let p = gate_plan(update(&w.pkg), &src).unwrap();
    let dropped = p.dropped.iter().map(Dropped::comment);
    let all: Vec<String> = p.items.iter().cloned().chain(dropped).collect();
    let digest = hex(&Sha256::digest(all.join("\n").as_bytes()));
    assert_eq!(
        (all.len(), digest.as_str()),
        (
            408,
            "43cca77f9d87fb4a2846305f20c76a6dbe2c1a676244e32dcdac3816a0b66487"
        )
    );
}

/// The tears at a write of role `role` of record `record` that `set` gives.
// TRLC-LINKS: REQ-SDK-052
fn tears_at(set: &TearSet, record: &str, role: &str) -> Vec<String> {
    let p = Point {
        again: false,
        record: record.into(),
        role: role.into(),
        at: 1,
    };
    set.at(&p).unwrap().iter().map(|t| t.text()).collect()
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-525, REQ-SDK-551
/// A rescue sweep keeps every tear of a vendor's and adds an erased sector of 0xFF, both directions
/// of every split, those inside the size field, and an unreadable sector.
#[test]
fn a_rescue_sweep_has_the_harder_tears() {
    let vendor = TearSet::vendor().unwrap();
    let set = TearSet::parse(RESCUE_TEARS).unwrap();
    assert_eq!(set, TearSet::Rescue);
    let plain = tears_at(&vendor, "0", "hdr-final");
    assert_eq!(plain.join(","), DEFAULT_TEARS);
    for (record, role) in [("0", "hdr-zero"), ("12", "hdr-final"), ("end", "w3")] {
        let got = tears_at(&set, record, role);
        assert!(got.starts_with(&plain), "{got:?}");
        for n in [4, 8, 12, 13, 14, 15, 16, 24, 256] {
            for way in ["partial", "partial-old"] {
                assert!(got.contains(&format!("{way}@{n}")), "{role} {way}@{n}");
            }
        }
        assert!(got.contains(&"erased-ff".to_string()));
        assert!(got.contains(&"unreadable".to_string()));
    }
    // of the cuts that share a sector of the end phase only the last one leaves it unreadable
    let again = Point {
        record: "end".into(),
        role: "w0".into(),
        at: 1,
        again: true,
    };
    let got = set.at(&again).unwrap();
    assert!(!got.contains(&Tear::Unreadable) && got.len() > 10);
    let data = tears_at(&set, "4", "data-mid");
    let more = ["partial-old@256", "erased-ff", "unreadable"];
    assert_eq!(data, [&plain[..], &more.map(String::from)].concat());
    // the content of each
    let (old, new) = ([0xAAu8; 512], [0x55u8; 512]);
    assert_eq!(Tear::ErasedFf.sector(&old, &new, 0), [0xFF; 512]);
    let noise = Tear::Unreadable.sector(&old, &new, 9);
    assert_eq!(noise, Tear::Garbage.sector(&old, &new, 9));
    let d = |s: &str| Desc::parse(s).unwrap();
    let u = d("logcut:0:hdr-final:unreadable:at=7:seed=9");
    assert_eq!((u.made_as(), u.unreadable()), (("garbage", 0x00), true));
    let f = d("logcut:0:hdr-final:erased-ff:at=7");
    assert_eq!((f.made_as(), f.unreadable()), (("erased", 0xFF), false));
    assert_eq!(Desc::parse("logcut:0:hdr-final:unreadable:at=7"), None);
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-525, REQ-SDK-551
/// With an image of ours named the sweep has to cover the harder tears. An unreadable sector needs
/// the recovery that could not read it and could at the end; no other run may have such a fault; and
/// an erased sector of 0xFF needs an image of its own.
#[test]
fn the_gate_checks_the_harder_tears() {
    let w = world("harder");
    let wl = WriteLog::read(&w.wlog).unwrap();
    let src = Source {
        log: &wl,
        log_path: &w.wlog,
        base: &w.base,
    };
    let vendor = the_plan(&w);
    let all = rescue_plan(update(&w.pkg), &src).unwrap().items;
    assert!(vendor.iter().all(|d| all.contains(d)) && all.len() > vendor.len());
    let item = |what: &str| all.iter().find(|d| d.contains(what)).unwrap().clone();
    let mut v = Verifier::new(&w.pkg, false);
    v.line(1, &w.line(&vendor_item(&vendor), "recovered"))
        .unwrap();
    assert_eq!(v.plan().unwrap(), vendor);
    v.served_by("ab".repeat(32).as_str().into());
    assert_eq!(v.plan().unwrap(), all);

    let judge = |l: &str| Verifier::new(&w.pkg, false).line(1, l);
    let bad = item(":hdr-final:unreadable:");
    let l = w.line(&bad, "recovered");
    assert!(judge(&l).unwrap().recovered);
    let sim = w.beside(&bad, "sim");
    let good = fs::read_to_string(&sim).unwrap();
    let with = |from: &str, to: &str| {
        assert!(good.contains(from), "{good}");
        fs::write(&sim, good.replace(from, to)).unwrap();
        judge(&l)
    };
    let lba = wl.lba(Desc::parse(&bad).unwrap().at).unwrap();
    let word = format!(" emmc-read-error={}", read_error(lba));
    let other = format!(" emmc-read-error={}", read_error(lba + 1));
    for to in ["", other.as_str()] {
        assert!(with(&word, to).unwrap_err().contains("emmc-read-error"));
    }
    // a sector still unreadable after the recovery is so for the starts too: these could read it
    let e = with("unreadable-at-end=0", "unreadable-at-end=1").unwrap_err();
    assert!(e.contains("boot log run-config emmc-read-error=-"), "{e}");
    let e = with("emmc-read-errors: ", "x: ").unwrap_err();
    assert!(e.contains("no `emmc-read-errors:` line"), "{e}");
    // a fault that the cut does not have
    let plain = item(":hdr-final:old:");
    let l = w.line(&plain, "recovered");
    patch(&w.beside(&plain, "sim"), RULES, &format!("{RULES}{word}"));
    assert!(judge(&l).unwrap_err().contains("the cut needs none"));

    // erased as 0x00, and called 0xFF
    let zero = item(":erased:");
    let ff = zero.replace(":erased:", ":erased-ff:");
    assert!(all.contains(&ff));
    let mut v = Verifier::new(&w.pkg, false);
    assert!(v.line(1, &w.line(&zero, "recovered")).unwrap().recovered);
    let l = w.line(&ff, "recovered");
    assert!(v.line(1, &l).unwrap().recovered);
    let same = fs::read_to_string(w.beside(&zero, "cut")).unwrap();
    fs::write(w.beside(&ff, "cut"), same).unwrap();
    let mut v = Verifier::new(&w.pkg, false);
    v.line(1, &w.line(&zero, "recovered")).unwrap();
    let e = v.line(1, &l).unwrap_err();
    assert!(e.contains("another --erased-byte"), "{e}");
}

/// A log cut of a vendor's plan.
// TRLC-LINKS: REQ-SDK-052
fn vendor_item(plan: &[String]) -> String {
    let cut = plan.iter().find(|d| d.starts_with("logcut:"));
    cut.unwrap().clone()
}

// ---- recoveries in update mode, the parent's end, the client, the end phase, the starts

/// The plan item starting with `pre`.
// TRLC-LINKS: REQ-SDK-052
fn item(w: &World, pre: &str) -> String {
    let p = the_plan(w);
    p.iter().find(|d| d.starts_with(pre)).unwrap().clone()
}

/// What the gate says of one line: recovered or not, or why it is refused.
// TRLC-LINKS: REQ-SDK-052
fn judge(w: &World, l: &str) -> Result<SweepCut, String> {
    Verifier::new(&w.pkg, false).line(1, l)
}

// TRLC-LINKS: REQ-SDK-052
/// A recovery runs in update mode: with cmd 10 in its log it is refused, and without a close by
/// both sides it is not complete. The same for a stage item's recovery.
#[test]
fn recoveries_must_not_send_the_end_command() {
    let w = world("rec-end");
    let d = item(&w, "logcut:2:");
    let l = w.line(&d, "recovered");
    assert!(judge(&w, &l).unwrap().recovered);
    let log = |end: &str| fs::write(&w.rec_upd, ended_update_log(&w.pkg, end)).unwrap();
    for end in ["", "close: not answered\n"] {
        log(end);
        assert!(!judge(&w, &l).unwrap().recovered, "{end}");
    }
    log("> cmd 10 End { flag: 1, extra: 0 } [12 bytes] aa\nclose: closed by both sides\n");
    let e = judge(&w, &l).unwrap_err();
    assert!(e.contains("cmd 10") && e.contains("--no-reset"), "{e}");
    log("close: closed by both sides\n");
    let mut v = Verifier::new(&w.pkg, false);
    v.line(1, &l).unwrap();
    log("> cmd 10 End { flag: 0, extra: 0 } [12 bytes] aa\nclose: closed by both sides\n");
    let e = v
        .stage(1, &w.stage_line("before-cmd:9", "recovered"))
        .unwrap_err();
    assert!(e.contains("cmd 10"), "{e}");
}

// TRLC-LINKS: REQ-SDK-052
/// The parent must run until the firmware's own reset, with cmd 10 sent and its client named;
/// `sweep-run` asks before it starts ([`Verifier::check_parent_run`]).
#[test]
fn the_parent_ends_at_the_firmwares_reset() {
    let w = world("parent-end");
    let l = w.line(&item(&w, "logcut:2:"), "recovered");
    let sim = fs::read_to_string(&w.sim).unwrap();
    let upd = fs::read_to_string(&w.upd).unwrap();
    let pre = || Verifier::new(&w.pkg, false).check_parent_run([&w.sim, &w.upd, &w.wlog, &w.base]);
    pre().unwrap();
    for (s, u, what) in [
        (sim.replace(RESET, ""), upd.clone(), "own reset"),
        (
            sim.replace(RESET, "stopping on signal at 368.8 s\n"),
            upd.clone(),
            "by a signal",
        ),
        (
            format!("{sim}stopping on signal at 368.8 s\n"),
            upd.clone(),
            "by a signal",
        ),
        (sim.clone(), update_log(&w.pkg), "no cmd 10"),
        (
            sim.clone(),
            upd.lines().skip(1).map(|l| format!("{l}\n")).collect(),
            "does not name the client",
        ),
    ] {
        fs::write(&w.sim, s).unwrap();
        fs::write(&w.upd, u).unwrap();
        for e in [judge(&w, &l).unwrap_err(), pre().unwrap_err()] {
            assert!(e.contains(what), "{what}: {e}");
        }
    }
}

// TRLC-LINKS: REQ-SDK-052
/// One sweep is evidence for one client: an update log of another build, or without a name, is
/// refused; the record names the client of the logs, and evidence of a client that sends
/// something else does not count.
#[test]
fn a_sweep_is_evidence_for_its_client() {
    let w = world("client");
    let plan0 = the_plan(&w);
    let d = item(&w, "logcut:2:");
    let l = w.line(&d, "recovered");
    let own = update_log(&w.pkg);
    let commit = format!("commit={}", crate::identity::COMMIT);
    for other in [
        own.replacen(&commit, "commit=c0ffee", 1),
        own.lines().skip(1).map(|l| format!("{l}\n")).collect(),
    ] {
        fs::write(&w.rec_upd, other).unwrap();
        let e = judge(&w, &l).unwrap_err();
        assert!(e.contains("evidence for one client"), "{e}");
    }
    fs::write(&w.rec_upd, &own).unwrap();
    let r = attest(&w, &plan0, &results_text(&w, &plan0)).unwrap();
    assert_eq!(r.client, Some(crate::identity::token()));
    assert!(!w.sweep_missing());
    // every log of another client: a good sweep, but not for this one
    let elses = |t: &str| t.replace(crate::identity::WIRE, &"0".repeat(64));
    for p in [&w.upd, &w.rec_upd] {
        fs::write(p, elses(&fs::read_to_string(p).unwrap())).unwrap();
    }
    let text: String = plan0
        .iter()
        .map(|d| {
            if d.starts_with("logcut:") {
                return w.line(d, "recovered") + "\n";
            }
            let l = w.stage_line(d, "recovered");
            let p = w.dir.join(format!("{}.cutupd", d.replace([':', '='], "_")));
            fs::write(&p, elses(&fs::read_to_string(&p).unwrap())).unwrap();
            l + "\n"
        })
        .collect();
    let r = attest(&w, &plan0, &text).unwrap();
    assert!(r.ok, "{}", r.line());
    assert_eq!(r.client, Some(elses(&crate::identity::token())));
    assert!(w.sweep_missing());
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
/// Without cmd 10 the recovery leaves the end phase's sectors as the cut left them: exactly the
/// torn block (or an earlier value of the parent's) is accepted there, for that cut only.
#[test]
fn an_end_cut_may_leave_its_own_sector() {
    let mut w = world("end-content");
    let d = item(&w, "logcut:end:w0:partial@4:");
    let first = w.lbas.len() - 1; // the seq of the first of the two end writes
    let mut torn = [0u8; 512];
    torn[..4].fill(first as u8);
    set_final_sector(&mut w, END_LBA, &torn);
    let mut v = Verifier::new(&w.pkg, false);
    let c = v.line(1, &w.line(&d, "recovered")).unwrap();
    assert!(c.recovered && c.untouched == Some(0));
    assert_eq!(v.cards[&w.final_sha].cut, (1, vec![END_LBA]));
    // the same image is a stray write after a cut that left something else there: another tear,
    // the next end write, a cut in a record
    for other in [
        "logcut:end:w0:partial@8:",
        "logcut:end:w0:garbage:",
        "logcut:end:w1:old:",
        "logcut:4:hdr-final:new:",
    ] {
        let c = v.line(1, &w.line(&item(&w, other), "recovered")).unwrap();
        assert_eq!(c.untouched, Some(1), "{other}");
    }
    // the last end write lost: the sector holds the parent's first one, not its final value
    set_final_sector(&mut w, END_LBA, &[first as u8; 512]);
    let l = w.line(&item(&w, "logcut:end:w1:old:"), "recovered");
    assert_eq!(judge(&w, &l).unwrap().untouched, Some(0));
    let l = w.line(&item(&w, "logcut:end:w1:new:"), "recovered");
    assert_eq!(judge(&w, &l).unwrap().untouched, Some(1));
    // the cut's content elsewhere is not excused
    set_final_sector(&mut w, END_LBA, &[0; 512]);
    set_final_sector(&mut w, BOOT_LBA + 1, &torn);
    assert_eq!(
        judge(&w, &w.line(&d, "recovered")).unwrap().untouched,
        Some(1)
    );
}

/// A slot's copy header (spec 09 §3): length, sequence, CRC-32 over both.
// TRLC-LINKS: REQ-SDK-052
fn copy_header(len: u32, seq: u32) -> [u8; 12] {
    let mut h = [0u8; 12];
    h[..4].copy_from_slice(&len.to_le_bytes());
    h[4..8].copy_from_slice(&seq.to_le_bytes());
    let crc = hxpkg::checksum::crc32(&h[..8]);
    h[8..].copy_from_slice(&crc.to_le_bytes());
    h
}

/// [`world`] whose two end writes are the parent's to the header sector of the unit's own mark
/// (here [`END_LBA`]): the second copy header made invalid, then valid.
// TRLC-LINKS: REQ-SDK-052
fn flag_world(name: &str) -> World {
    let w = world(name);
    let old = sha256_file(&w.wlog).unwrap();
    let mut log = fs::read(&w.wlog).unwrap();
    let mut invalid = [0u8; 512];
    invalid[16..24].fill(0x11);
    let mut valid = [0u8; 512];
    valid[12..24].copy_from_slice(&copy_header(4, 1));
    let end = log.len();
    log[end - 512..].copy_from_slice(&valid);
    log[end - 512 - ENTRY_LEN..end - ENTRY_LEN].copy_from_slice(&invalid);
    fs::write(&w.wlog, log).unwrap();
    let t = fs::read_to_string(&w.sim).unwrap();
    fs::write(&w.sim, t.replace(&old, &sha256_file(&w.wlog).unwrap())).unwrap();
    w
}

/// A verifier that knows the mark's header sector in [`flag_world`].
// TRLC-LINKS: REQ-SDK-052
fn flag_verifier(w: &World) -> Verifier<'_> {
    let mut v = Verifier::new(&w.pkg, false);
    assert_eq!(v.flag_header, 0x2A_3677);
    v.flag_header = END_LBA;
    v
}

/// A cut that tears the mark's header sector in [`flag_world`], the sector as the cut left it,
/// and as the power-on of the recovery leaves it: with the first copy header emptied.
// TRLC-LINKS: REQ-SDK-052
fn torn_flag(w: &World) -> (String, [u8; 512], [u8; 512]) {
    let d = item(w, "logcut:end:w1:garbage:");
    let zero = [0u8; 512];
    let torn = Tear::Garbage.sector(&zero, &zero, Desc::parse(&d).unwrap().seed.unwrap());
    let mut emptied = torn;
    emptied[..12].fill(0);
    (d, torn, emptied)
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
/// The power-on of the recovery empties the first copy header of the mark's volume when the cut
/// left no valid one: exactly that is accepted, for that cut only, and named.
#[test]
fn a_recovery_may_empty_the_torn_flag_header() {
    let mut w = flag_world("flag-header");
    let (d, _, emptied) = torn_flag(&w);
    set_final_sector(&mut w, END_LBA, &emptied);
    let l = w.line(&d, "recovered");
    let mut v = flag_verifier(&w);
    let c = v.line(1, &l).unwrap();
    assert!(c.recovered && c.untouched == Some(0));
    assert_eq!(
        v.cards[&w.final_sha].describe(),
        "parent=- cut=- flag-emptied=0x8005 allowed=- unexpected=-"
    );
    // it excuses the sector, not the recovery: without the first boot's session, not recovered
    let c = flag_verifier(&w)
        .line(1, &without(&l, "boot-inspect="))
        .unwrap();
    assert!(!c.recovered && c.untouched == Some(0));
    // a verifier for the real card knows no such sector here
    assert_eq!(judge(&w, &l).unwrap().untouched, Some(1));
    // the same sector after another cut: another garbage, the parent's own headers, a record's
    for other in [
        "logcut:end:w0:garbage:",
        "logcut:end:w1:old:",
        "logcut:end:w1:new:",
        "logcut:4:hdr-final:new:",
    ] {
        let l = w.line(&item(&w, other), "recovered");
        let c = flag_verifier(&w).line(1, &l).unwrap();
        assert_eq!(c.untouched, Some(1), "{other}");
    }
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
/// Any other byte, sector or header than the emptied one is a stray write.
#[test]
fn only_the_emptied_flag_header_is_excused() {
    let mut w = flag_world("flag-stray");
    let (d, torn, emptied) = torn_flag(&w);
    let mut stray = |lba: u64, sector: &[u8; 512]| {
        set_final_sector(&mut w, lba, sector);
        let mut v = flag_verifier(&w);
        let c = v.line(1, &w.line(&d, "recovered")).unwrap();
        assert_eq!(v.cards[&w.final_sha].flag_emptied, None);
        c.untouched
    };
    // one more byte changed, in the emptied header, the second one, or behind them
    for at in [0, 11, 12, 23, 24, 511] {
        let mut s = emptied;
        s[at] ^= 1;
        assert_eq!(stray(END_LBA, &s), Some(1), "byte {at}");
    }
    // a header left valid: the mark's, or an emptied slot's
    for (at, h) in [
        (0, copy_header(4, 1)),
        (12, copy_header(4, 1)),
        (0, copy_header(0, 2)),
    ] {
        let mut s = emptied;
        s[at..at + 12].copy_from_slice(&h);
        assert_eq!(stray(END_LBA, &s), Some(1), "header at {at}");
    }
    // control: the sector as the cut left it is the cut's, not this; then another sector
    assert_eq!(stray(END_LBA, &torn), Some(0));
    assert_eq!(stray(STRAY, &emptied), Some(1));
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515, REQ-SDK-516
/// The card after the normal starts: a start that changed a partition does not count, for the
/// first and the second; an image that is not its input with the logged writes, or a write log
/// of another run, is refused.
#[test]
fn the_card_is_sound_after_the_boots() {
    let w = world("boot-card");
    let l = w.line(&item(&w, "logcut:2:"), "recovered");
    let mut v = Verifier::new(&w.pkg, false);
    assert!(v.line(1, &l).unwrap().recovered);
    let shown = &v.boot_writes[&w.final_sha];
    assert!(shown.contains("1 sectors written (1 the parent did not write), 1 changed, 0 of"));
    let b = w.boot_img().1;
    let p0 = partition::for_record(0).unwrap();
    let start =
        |k: &str, sha: &str, writes: (u64, &[u64])| start_that_writes((&w, &l), (k, sha), writes);
    // control: the second start writes one more sector outside the partitions
    let more = STRAY;
    let second = |lba: u64, log: &[u64]| judge(&w, &start("boot2-log", &b, (lba, log)));
    assert!(second(more, &[BOOT_LBA, more]).unwrap().recovered);
    // it writes into record 0's partition
    let c = second(p0.data_lba, &[BOOT_LBA, p0.data_lba]).unwrap();
    assert!(!c.recovered);
    // the changed sector is not in its write log; or the write log has one the image lacks
    let e = second(more, &[BOOT_LBA]).unwrap_err();
    assert!(e.contains("0x8501") && e.contains("write log"), "{e}");
    let e = second(more, &[BOOT_LBA, more, more + 1]).unwrap_err();
    assert!(e.contains("0x8502"), "{e}");
    // the first start: the image goes on to the second, which then starts from another image
    let writes = (p0.header_lba, &[BOOT_LBA, p0.header_lba][..]);
    let e = judge(&w, &start("boot-log", &w.final_sha, writes)).unwrap_err();
    assert!(e.contains("started from image"), "{e}");
    // another run's write log
    let e = judge(&w, &set_word(&l, "boot-write-log", &w.wlog)).unwrap_err();
    assert!(e.contains("not this run's"), "{e}");
}

/// Results line `l` with a start from image `sha` in place of the one word `k` names: one that
/// also changed sector `lba`, and whose write log lists the sectors `log`.
// TRLC-LINKS: REQ-SDK-052
fn start_that_writes(
    (w, l): (&World, &str),
    (k, sha): (&str, &str),
    (lba, log): (u64, &[u64]),
) -> String {
    let n = if k == "boot-log" { "x1" } else { "x2" };
    let img = w.dir.join(format!("{n}.img"));
    let writes = w.dir.join(format!("{n}.wlog"));
    fs::copy(w.boot_img().0, &img).unwrap();
    let mut f = fs::OpenOptions::new().write(true).open(&img).unwrap();
    f.seek(SeekFrom::Start(lba * 512)).unwrap();
    f.write_all(&[BOOT_FILL; 512]).unwrap();
    drop(f);
    let out = sha256_file(&img).unwrap();
    let (log_file, inspect) = Start::good(n, sha, Some(&out)).run(&w.dir);
    let old = sha256_file(&writes).unwrap();
    fs::write(&writes, write_log_of(sha, log, (None, &|_| BOOT_FILL))).unwrap();
    let new = sha256_file(&writes).unwrap();
    patch(
        &log_file,
        &format!("writes=1 sha256={old}"),
        &format!("writes={} sha256={new}", log.len()),
    );
    let words = [
        ("-log", &log_file),
        ("-inspect", &inspect),
        ("-image", &img),
        ("-write-log", &writes),
    ];
    words.iter().fold(l.to_string(), |l, (suffix, p)| {
        set_word(&l, &k.replace("-log", suffix), p)
    })
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
/// A cut after the end mark was written: the first power-on with the keys starts normally, the
/// second reaches update mode. Accepted when the line shows that start whole; counted, never a
/// silent pass.
#[test]
fn keys_ignored_once_after_the_end_mark() {
    let w = ignored_world("ignored");
    let plan0 = the_plan(&w);
    let d = item(&w, "logcut:end:w1:new:");
    let good = with_ignored(&w, &d, KEYED);
    let mut v = Verifier::new(&w.pkg, false);
    let c = v.line(1, &good).unwrap();
    assert!(c.recovered && c.keys_ignored && c.untouched == Some(0));
    assert_eq!(v.cards[&w.final_sha].cut, (1, vec![BOOT_LBA]));
    // the count goes into the record
    let mut cuts = w.cuts(&mut v, &plan0, Some(&d));
    cuts.push(c);
    let r = w.record(&plan0, &cuts).unwrap();
    assert!(r.keys_ignored == 1 && r.line().contains(" keys-ignored=1 "));
    assert_eq!(gate::SimRun::parse(&r.line()), Some(r));
    // no client served: counted, not recovered
    for (verdict, milestones) in [
        ("bricked", "usb-attached"),
        ("undecided", BOOT_OK),
        ("recovered", "usb-attached,normal-boot"),
    ] {
        let s = Start {
            verdict,
            milestones,
            ..KEYED
        };
        let c = judge(&w, &with_ignored(&w, &d, s)).unwrap();
        assert!(!c.recovered && c.keys_ignored, "{verdict} {milestones}");
    }
}

/// Change log `p` of a start, and bind its client session `inspect`, if it has one, to the log as it
/// is now: nothing but the change itself is wrong.
// TRLC-LINKS: REQ-SDK-052
fn change_start(p: &Path, (from, to): (&str, &str), inspect: Option<&Path>) {
    assert!(fs::read_to_string(p).unwrap().contains(from), "{from}");
    patch(p, from, to);
    if let Some(i) = inspect {
        let log = fs::read_to_string(p).unwrap();
        let m = "7.512000 s milestone service-reply\n";
        fs::write(i, session("ok", &log, log.find(m).unwrap() + m.len())).unwrap();
    }
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
/// The gate judges every start of a cut: the one that ignored the keys, the recovery and both cold
/// boots. A fault that only one of them shows is found, whichever it is.
#[test]
fn a_fault_of_any_one_start_is_found() {
    let w = ignored_world("each-start");
    let plan0 = the_plan(&w);
    let d = item(&w, "logcut:end:w1:new:");
    let mut v = Verifier::new(&w.pkg, false);
    let others = w.cuts(&mut v, &plan0, Some(&d));
    let boot = |n: &str| {
        let file = |ext: &str| w.dir.join(format!("{n}.{ext}"));
        (file("boot"), Some(file("inspect")))
    };
    let starts = [
        (w.beside(&d, "sim"), None),
        boot("ig"),
        boot("b1"),
        boot("b2"),
    ];
    let sweep = |(p, inspect): &(PathBuf, Option<PathBuf>), change: (&str, &str)| {
        let l = with_ignored(&w, &d, KEYED);
        change_start(p, change, inspect.as_deref());
        let c = judge(&w, &l)?;
        assert!(c.recovered, "{}: {change:?}", p.display());
        let mut cuts = others.clone();
        cuts.push(c);
        w.record(&plan0, &cuts)
    };
    for s in &starts {
        let name = s.0.display();
        let r = sweep(s, ("reason=", "reason=")).unwrap();
        assert_eq!(
            (r.timing.as_str(), r.late_calls),
            ("exact", Some(0)),
            "{name}"
        );
        // three late signals; no end of its timing
        let r = sweep(s, ("1 signals, 0 late", "1 signals, 3 late")).unwrap();
        assert_eq!(r.late_calls, Some(3), "{name}");
        let r = sweep(s, ("timing: 9", "timing 9")).unwrap();
        assert!(r.late_calls.is_none(), "{name}");
        // another way of running the simulator
        let r = sweep(s, ("timing mode: exact", "timing mode: fast")).unwrap();
        assert_eq!(r.timing, "mixed", "{name}");
        // a read of the boot ROM that no list names; another simulator; no verdict rules, or others
        let other = "3".repeat(40);
        let rules = format!("verdict={}", "2".repeat(64));
        let own = format!("verdict={RULES}");
        for (from, to, what) in [
            ("pc=0x28001000", "pc=0x28001002", "unknown site"),
            (MIN_SIM_COMMIT, other.as_str(), "several simulator commits"),
            (own.as_str(), "verdict=-", "no verdict rules"),
            (own.as_str(), rules.as_str(), "verdict rules"),
        ] {
            let e = sweep(s, (from, to)).unwrap_err();
            assert!(e.contains(what), "{name}: {what}: {e}");
        }
    }
}

// TRLC-LINKS: REQ-SDK-052, REQ-SDK-515
/// Refused for a cut in a record, for a start that did reach update mode, for one whose image
/// or writes do not add up, and without all of its evidence.
#[test]
fn an_ignored_start_is_shown_whole() {
    let w = ignored_world("ignored-refused");
    let d = item(&w, "logcut:end:w1:new:");
    let good = with_ignored(&w, &d, KEYED);
    let refused = |l: &str| judge(&w, l).unwrap_err();
    // without the words the recovery does not start from the cut image
    let e = refused(good.split(" ignored-log=").next().unwrap());
    assert!(e.contains("started from image"), "{e}");
    // one start only, and all of its evidence
    let e = refused(&format!("{good} ignored-log=x"));
    assert!(e.contains("given twice"), "{e}");
    for k in ["log", "inspect", "image", "write-log"] {
        let l = without(&good, &format!("ignored-{k}="));
        assert!(judge(&w, &l).is_err(), "without ignored-{k}=");
    }
    let e = refused(&set_word(&good, "ignored-image", &w.base));
    assert!(
        e.contains("not what the cut") || e.contains("not what it saved"),
        "{e}"
    );
    // not ignored; no keys held; a cut in a record leaves no end mark
    let forced = Start {
        milestones: "update-mode-forced,usb-attached,normal-boot,service-reply",
        ..KEYED
    };
    let bare = Start {
        cfg: PLAIN,
        ..KEYED
    };
    let in_record = item(&w, "logcut:4:hdr-final:new:");
    for (d, s, what) in [
        (&d, forced, "were not ignored"),
        (&d, bare, "FS6 and FS12"),
        (&in_record, KEYED, "only a cut in the end phase"),
    ] {
        let e = refused(&with_ignored(&w, d, s));
        assert!(e.contains(what), "{what}: {e}");
    }
}

/// A start with FS6 and FS12 held that ignored them ([`with_ignored`] gives its images).
const KEYED: Start<'_> = Start {
    name: "ig",
    sha: "",
    out: None,
    cfg: "dsp=on inputs=- script=- window=off usbip=off switches=FS6,FS12",
    verdict: "recovered",
    milestones: BOOT_OK,
    result: "ok",
};

/// [`world`] whose final image, and that of the ignored start (`ignored.img`), is the parent's
/// end state with the start's own writes.
// TRLC-LINKS: REQ-SDK-052
fn ignored_world(name: &str) -> World {
    let mut w = world(name);
    let last = w.lbas.len() as u8;
    set_final_sector(&mut w, END_LBA, &[last; 512]);
    set_final_sector(&mut w, BOOT_LBA, &[BOOT_FILL; 512]);
    fs::copy(&w.final_img, w.dir.join("ignored.img")).unwrap();
    w
}

/// The line of cut `d` whose recovery starts from the image that start `s` left, which ignored
/// the keys.
// TRLC-LINKS: REQ-SDK-052
fn with_ignored(w: &World, d: &str, s: Start<'_>) -> String {
    let l = w.line(d, "recovered");
    let cut = format!("{:064x}", Desc::parse(d).unwrap().at);
    patch(
        &w.beside(d, "sim"),
        &format!("cut.img sha256={cut}"),
        &format!("ignored.img sha256={}", w.final_sha),
    );
    let (log, inspect) = Start {
        sha: &cut,
        out: Some(&w.final_sha),
        ..s
    }
    .run(&w.dir);
    format!(
        "{l} ignored-log={} ignored-inspect={} ignored-image={} ignored-write-log={}",
        log.display(),
        inspect.display(),
        w.dir.join("ignored.img").display(),
        w.dir.join("ig.wlog").display()
    )
}

// TRLC-LINKS: REQ-SDK-052
/// A start may stand for another chain that reached the same card: named in the line, run from
/// the named file, and the two files equal over the whole card, which the gate compares itself.
#[test]
fn a_shared_start_ran_from_the_same_card() {
    let w = world("shared-start");
    let l = w.line(&item(&w, "logcut:2:"), "recovered");
    let (img, b) = w.boot_img();
    // this chain's own first start left `own`, a copy of the image the second start ran from
    let own = w.dir.join("own.img");
    fs::copy(&img, &own).unwrap();
    let l = set_word(&l, "boot-image", &own);
    let named = format!("{l} boot2-shared-from={}", img.display());
    assert!(judge(&w, &named).unwrap().recovered);
    // not named; named as another file than the log's; its own image; twice
    let e = judge(&w, &l).unwrap_err();
    assert!(e.contains("must be named"), "{e}");
    let e = judge(&w, &format!("{l} boot2-shared-from={}", w.base.display())).unwrap_err();
    assert!(e.contains("the line says it is shared from"), "{e}");
    let e = judge(&w, &format!("{l} boot2-shared-from={}", own.display())).unwrap_err();
    assert!(e.contains("its own image"), "{e}");
    let e = judge(&w, &format!("{named} boot2-shared-from=x")).unwrap_err();
    assert!(e.contains("given twice"), "{e}");
    let e = judge(&w, &format!("{named} boot-shared-from={}", img.display())).unwrap_err();
    assert!(e.contains("the line says it is shared from"), "{e}");
    // the hash lines still agree, the file the start ran from does not: one byte, or its length
    let was = fs::read(&img).unwrap();
    let mut now = was.clone();
    now[0x8501 * 512 + 77] ^= 1;
    fs::write(&img, &now).unwrap();
    let e = judge(&w, &named).unwrap_err();
    assert!(
        e.contains("not the same card") && e.contains("0x8501"),
        "{e}"
    );
    now.clone_from(&was);
    now.extend([0; 512]);
    fs::write(&img, &now).unwrap();
    let e = judge(&w, &named).unwrap_err();
    assert!(e.contains("not the same card"), "{e}");
    fs::write(&img, &was).unwrap();
    assert_eq!(sha256_file(&img).unwrap(), b);
    assert!(judge(&w, &named).unwrap().recovered);
}

/// Which way a recovery went is read from its log alone: the image that started, how often, whether the
/// maker's firmware ran after the last start, and how long the run went on.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-553
#[test]
fn the_way_of_a_recovery_is_in_its_log() {
    let ours = gate::HostImage::of(b"ours");
    let start = |n: u32, at: f64, img: &[u8]| {
        let crc = gate::HostImage::of(img).crc32.unwrap();
        format!("event: {at:.9} s start {n}: copy 0 crc32={crc:#010x} pc=0x1 sp=0x2 wdtof=0\n")
    };
    let log = |starts: &[(f64, &[u8])], more: &str, reached: &str| {
        let starts: String = (1..)
            .zip(starts)
            .map(|(n, (at, i))| start(n, *at, i))
            .collect();
        format!(
            "run-config: inputs=- script=- dsp=on switches=-\nhost-image: the loader chooses it (event: start)\n{starts}{more}\
             verdict: recovered reason=\"x\" at=1.0 milestones={reached}\n"
        )
    };
    let way = |l: &str| way_of(l, std::slice::from_ref(&ours));
    let two: [(f64, &[u8]); 2] = [(0.01, b"ours"), (60.5, b"ours")];
    let stop = |t: &str| format!("stopping on signal at {t} s\n");
    let up = "usb-attached,rescue-service";
    let maker = "62.500000 s milestone maker-image\n";
    assert_eq!(way(&log(&two[..1], "", up)), Some(Way::Rescue));
    assert_eq!(way(&log(&two, &stop("121.0"), up)), Some(Way::Late));
    // within the time of the second start the service may still have a limit
    assert_eq!(way(&log(&two, &stop("120.0"), up)), None);
    assert_eq!(way(&log(&two, "", up)), None);
    let third = [two[0], two[1], (121.0, &b"ours"[..])];
    assert_eq!(way(&log(&third, &stop("190.0"), up)), None);
    let served = format!("{up},maker-image,normal-boot");
    assert_eq!(way(&log(&two, maker, &served)), Some(Way::Maker));
    assert_eq!(way(&log(&two, maker, up)), None);
    // another image, without the keys and with them
    let other = log(&[(0.01, b"other")], "", "update-mode-forced");
    assert_eq!(way(&other), None);
    let keys = other.replace("switches=-", "switches=FS6,FS12");
    assert_eq!(way(&keys), Some(Way::Keys));
}

/// The kinds of damage to record 1's header, from the cuts of its two header writes alone.
// TRLC-LINKS: REQ-SDK-052, REQ-SDK-551, REQ-SDK-553
#[test]
fn damage_to_record_1_has_four_kinds() {
    let of = |r: &str, role: &str, tear: &str| {
        damage(&Desc {
            record: r.into(),
            role: role.into(),
            tear: tear.into(),
            at: 1,
            seed: None,
        })
    };
    for (role, tear, want) in [
        ("hdr-zero", "old", None),
        ("hdr-zero", "new", Some(Damage::Zeroed)),
        ("hdr-final", "old", Some(Damage::Zeroed)),
        ("hdr-final", "new", None),
        ("hdr-final", "erased", Some(Damage::Zeroed)),
        ("hdr-final", "erased-ff", Some(Damage::Erased)),
        ("hdr-final", "partial@13", Some(Damage::Mixed)),
        ("hdr-zero", "partial-old@4", Some(Damage::Mixed)),
        ("hdr-zero", "garbage", Some(Damage::Mixed)),
        ("hdr-final", "unreadable", Some(Damage::Unreadable)),
        ("data-mid", "garbage", None),
    ] {
        assert_eq!(of("1", role, tear), want, "{role} {tear}");
        assert_eq!(of("0", role, tear), None);
    }
    assert!(twin_first(&[2, 1, 0]) && !twin_first(&[2, 0, 1]));
}
