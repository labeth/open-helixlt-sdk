// ENGMODEL-OWNER-UNIT: FU-SDK-XTASK
//! Build of the `templates/host` firmware and the simulator run.
//!
//! 1. `cargo build` of the M0 side (`thumbv6m-none-eabi`), flattened to a binary at 0x2000_0000;
//! 2. `cargo build` of the M4 side (`thumbv7em-none-eabihf`) with that binary (and the DSP boot
//!    stream, when built) embedded; the M4 ELF holds every load segment, including the M0
//!    image at 0x2000_0000;
//! 3. `host.img` in the image format of spec 02 §4.1 (header, CRC-32 of 0x34..end, one section
//!    per load segment), checked with hxpkg's host-image check.
use crate::{check_mark, places, run, Ctx, Image};
use object::{Object, ObjectSegment};
use std::path::{Path, PathBuf};
use std::process::Command;

const M4_TARGET: &str = "thumbv7em-none-eabihf";
const M0_TARGET: &str = "thumbv6m-none-eabi";
const M0_BASE: u32 = 0x2000_0000;
const M0_LIMIT: u32 = 0xF000;
/// Image magic (spec 02 §4.1).
pub const IMAGE_MAGIC: u32 = 0x230B_0C5E;
pub const HEADER_LEN: usize = 0x34;

// TRLC-LINKS: REQ-SDK-031
fn cargo() -> Command {
    Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
}

/// One package of the `templates/host` workspace to build.
struct Pkg<'a> {
    name: &'a str,
    target: &'a str,
    /// Environment for its build script (images to embed).
    envs: &'a [(&'a str, &'a Path)],
    features: &'a [&'a str],
}

// TRLC-LINKS: REQ-SDK-031
fn build_pkg(ctx: &Ctx, pkg: &Pkg) -> Result<PathBuf, String> {
    let tpl = ctx.root.join("templates/host");
    let tdir = ctx.root.join("target/host");
    let mut cmd = cargo();
    cmd.current_dir(&tpl)
        .env_remove("CARGO_TARGET_DIR")
        .args([
            "build",
            "-p",
            pkg.name,
            "--target",
            pkg.target,
            "--target-dir",
        ])
        .arg(&tdir);
    for (k, v) in pkg.envs {
        cmd.env(k, v);
    }
    if !pkg.features.is_empty() {
        cmd.arg("--features").arg(pkg.features.join(","));
    }
    if ctx.release {
        cmd.arg("--release");
    }
    places::hide(&mut cmd, &ctx.root)?;
    run(&mut cmd)?;
    Ok(tdir.join(pkg.target).join(ctx.profile()).join(pkg.name))
}

/// Load segments (physical address, bytes) of an ELF32, in program-header order.
// TRLC-LINKS: REQ-SDK-031
pub fn segments(elf: &[u8]) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let file = object::File::parse(elf).map_err(|e| format!("ELF: {e}"))?;
    let object::File::Elf32(f) = &file else {
        return Err("not ELF32".into());
    };
    use object::read::elf::ProgramHeader;
    let e = f.endian();
    let mut out = Vec::new();
    for s in file.segments() {
        let data = s.data().map_err(|e| format!("segment: {e}"))?;
        if data.is_empty() {
            continue;
        }
        let ph = f
            .elf_program_headers()
            .iter()
            .find(|p| p.p_offset(e) as u64 == s.file_range().0 && p.p_filesz(e) > 0)
            .ok_or("segment without program header")?;
        out.push((ph.p_paddr(e), data.to_vec()));
    }
    Ok(out)
}

// TRLC-LINKS: REQ-SDK-031
pub fn entry(elf: &[u8]) -> Result<u32, String> {
    let file = object::File::parse(elf).map_err(|e| format!("ELF: {e}"))?;
    Ok(file.entry() as u32)
}

/// Flatten segments into one binary starting at `base`, at most `limit` bytes.
// TRLC-LINKS: REQ-SDK-031
pub fn flatten(segs: &[(u32, Vec<u8>)], base: u32, limit: u32) -> Result<Vec<u8>, String> {
    let mut img = Vec::new();
    for (a, d) in segs {
        let off = a
            .checked_sub(base)
            .ok_or(format!("segment {a:#x} below {base:#x}"))? as usize;
        let end = off + d.len();
        if end > limit as usize {
            return Err(format!(
                "segment {a:#x}+{:#x} beyond {:#x}",
                d.len(),
                base + limit
            ));
        }
        if img.len() < end {
            img.resize(end, 0);
        }
        img[off..end].copy_from_slice(d);
    }
    Ok(img)
}

/// Host image of spec 02 §4.1 from load segments and the entry address (Thumb bit set).
// TRLC-LINKS: REQ-SDK-031
pub fn host_image(segs: &[(u32, Vec<u8>)], entry: u32) -> Vec<u8> {
    let mut img = vec![0u8; HEADER_LEN];
    let w = |img: &mut Vec<u8>, o: usize, v: u32| img[o..o + 4].copy_from_slice(&v.to_le_bytes());
    w(&mut img, 0x00, IMAGE_MAGIC);
    w(&mut img, 0x0C, 2);
    w(&mut img, 0x10, segs.len() as u32);
    w(&mut img, 0x14, entry | 1);
    // 0x18: meaning not known, 0 here.
    w(&mut img, 0x1C, 0x20);
    for (addr, data) in segs {
        let hdr = img.len();
        let padded = data.len().div_ceil(4) * 4;
        let next = hdr + 12 + padded;
        img.extend_from_slice(&(padded as u32).to_le_bytes());
        img.extend_from_slice(&addr.to_le_bytes());
        img.extend_from_slice(&(next as u32).to_le_bytes());
        img.extend_from_slice(data);
        img.resize(next, 0);
    }
    hxpkg::images::fix_host(&mut img);
    img
}

// TRLC-LINKS: REQ-SDK-031
fn read(p: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))
}

// TRLC-LINKS: REQ-SDK-030
// TRLC-LINKS: REQ-SDK-031
pub fn build(ctx: &Ctx) -> Result<Vec<Image>, String> {
    build_with(ctx, &[])
}

/// Build with extra M4 features (e.g. `semihosting-exit` for simulator runs).
// TRLC-LINKS: REQ-SDK-031
pub fn build_with(ctx: &Ctx, m4_features: &[&str]) -> Result<Vec<Image>, String> {
    let m0 = Pkg {
        name: "helixlt-host-m0",
        target: M0_TARGET,
        envs: &[],
        features: &[],
    };
    let m0_elf = read(&build_pkg(ctx, &m0)?)?;
    let m0_bin = flatten(&segments(&m0_elf)?, M0_BASE, M0_LIMIT)?;
    let m0_bin_path = places::write(ctx, "host-m0.bin", &m0_bin)?;
    let dsp = ctx.out.join("dsp.ldr");
    let mut envs: Vec<(&str, &Path)> = vec![("HOST_M0_BIN", &m0_bin_path)];
    if dsp.exists() {
        envs.push(("HOST_DSP_LDR", &dsp));
    }
    let m4 = Pkg {
        name: "helixlt-host-m4",
        target: M4_TARGET,
        envs: &envs,
        features: m4_features,
    };
    let m4_elf = read(&build_pkg(ctx, &m4)?)?;
    let segs = segments(&m4_elf)?;
    let img = host_image(&segs, entry(&m4_elf)?);
    let problems = hxpkg::images::check_host(&img);
    if !problems.is_empty() {
        return Err(format!("host.img: {}", problems.join("; ")));
    }
    check_mark("host.img", &img)?;
    places::write(ctx, "host.elf", &m4_elf)?;
    places::write(ctx, "host-m0.elf", &m0_elf)?;
    places::write(ctx, "host.img", &img)?;
    Ok(vec![
        Image {
            name: "host-elf",
            path: ctx.out.join("host.elf"),
        },
        Image {
            name: "host-img",
            path: ctx.out.join("host.img"),
        },
        Image {
            name: "host-m0",
            path: m0_bin_path,
        },
    ])
}

/// Locate the simulator CLI: `HELIXLT_SIM` (a binary) or the sibling checkout, built here.
// TRLC-LINKS: REQ-SDK-031
fn simulator(ctx: &Ctx) -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("HELIXLT_SIM") {
        return Ok(PathBuf::from(p));
    }
    let repo = ctx.root.join("../open-helixlt-sim");
    if !repo.join("Cargo.toml").exists() {
        return Err("simulator not found: set HELIXLT_SIM or check out ../open-helixlt-sim".into());
    }
    let tdir = ctx.root.join("target/sim");
    let mut cmd = cargo();
    cmd.current_dir(&repo)
        .env_remove("CARGO_TARGET_DIR")
        .args(["build", "--release", "-p", "helixlt-sim", "--target-dir"])
        .arg(&tdir);
    run(&mut cmd)?;
    Ok(tdir.join("release/helixlt-sim"))
}

/// Rebuild the host image with the semihosting exit and run every built image in the
/// simulator (`helixlt-sim run`, open-helixlt-sim CLI).
// TRLC-LINKS: REQ-SDK-030
// TRLC-LINKS: REQ-SDK-031
pub fn run_sim(ctx: &Ctx, _images: &[Image]) -> Result<(), String> {
    build_with(ctx, &["semihosting-exit"])?;
    let sim = simulator(ctx)?;
    let mut cmd = Command::new(sim);
    cmd.arg("run").arg("--host").arg(ctx.out.join("host.elf"));
    // Images from this or an earlier build (`--only` builds a subset).
    let panel = ctx.out.join("panel.bin");
    if panel.exists() {
        cmd.arg("--panel").arg(&panel);
    }
    let dsp = ctx.out.join("dsp.ldr");
    if dsp.exists() {
        cmd.arg("--dsp").arg(&dsp);
    }
    cmd.args(["--uart", "usart2=stdout", "--time", "10s"]);
    check_pins(ctx, &mut cmd);
    cmd.arg("--lcd-png").arg(ctx.out.join("lcd.png"));
    run(&mut cmd)
}

/// The link slips of `cargo xtask link-test`: (DSP, time, 16-bit frames). They fall in the
/// echo window after the template's fixed link start (`LINK_TEST_START_US` = 400 ms).
pub const LINK_SLIPS: &[(u8, &str, u8)] = &[
    (1, "0.420s", 1),
    (2, "0.430s", 3),
    (1, "0.460s", 2),
    (2, "0.470s", 1),
];

/// Link resync test in a reduced board (host + both DSPs; no panel, eMMC image or USB): the
/// host template's `link-test` build boots the DSP template from its built-in copy, starts the
/// OHL links at 400 ms and checks sequenced echoes while the simulator slips each link by
/// 1–3 16-bit frames (`--link-slip`). Passes when the run exits with 0 failures and
/// [`wrong_ready_line`] passes too.
// TRLC-LINKS: REQ-SDK-031
pub fn link_test(ctx: &Ctx) -> Result<(), String> {
    if !ctx.out.join("dsp.ldr").exists() {
        return Err("link-test needs target/images/dsp.ldr (build the dsp step first)".into());
    }
    build_with(ctx, &["semihosting-exit", "link-test"])?;
    let sim = simulator_jit(ctx)?;
    let mut cmd = link_test_run(ctx, &sim, "1500ms");
    check_pins(ctx, &mut cmd);
    for (dsp, t, n) in LINK_SLIPS {
        cmd.arg("--link-slip").arg(format!("dsp{dsp}@{t}={n}"));
    }
    run(&mut cmd)?;
    wrong_ready_line(ctx, &sim)
}

/// A run of the host template's `link-test` build in the reduced board, for `time`.
// TRLC-LINKS: REQ-SDK-031
fn link_test_run(ctx: &Ctx, sim: &Path, time: &str) -> Command {
    let mut cmd = Command::new(sim);
    cmd.env("SHARC_JIT", "1")
        .arg("run")
        .arg("--host")
        .arg(ctx.out.join("host.elf"))
        .args(["--uart", "usart2=stdout", "--time", time]);
    cmd
}

/// Have the simulator run `cmd` fail if our software drives a pin that docs/driven-pins.txt does not
/// name as an output, or that the board drives too.
// TRLC-LINKS: REQ-SDK-306
fn check_pins(ctx: &Ctx, cmd: &mut Command) {
    cmd.arg("--driven-pins")
        .arg(ctx.root.join("docs/driven-pins.txt"));
}

/// The same board with the host's ready input on FLAG2, which the DSP template keeps high: which
/// pin a unit uses is not known (docs/open-questions.md). The host must say that the DSP is not
/// ready, end with a failure and leave both DSPs in reset, with no link started. The pins are not
/// compared here: a DSP that never runs drives none, which the comparison takes for a failure.
// TRLC-LINKS: REQ-SDK-031
fn wrong_ready_line(ctx: &Ctx, sim: &Path) -> Result<(), String> {
    let trace = ctx.out.join("ready-line.sig");
    let out = link_test_run(ctx, sim, "3s")
        .args(["--dsp-ready", "flag2", "--trace-signals"])
        .arg(&trace)
        .output()
        .map_err(|e| format!("helixlt-sim: {e}"))?;
    let console = String::from_utf8_lossy(&out.stdout);
    let nets = std::fs::read_to_string(&trace).map_err(|e| format!("{}: {e}", trace.display()))?;
    check_wrong_ready_line(out.status.code(), &console, &nets)?;
    println!("xtask: ready line on FLAG2: the host stops, both DSPs are in reset");
    Ok(())
}

/// What [`wrong_ready_line`] expects of the exit code, the console and the signal trace.
// TRLC-LINKS: REQ-SDK-031
fn check_wrong_ready_line(code: Option<i32>, console: &str, nets: &str) -> Result<(), String> {
    if code != Some(1) || !console.contains("DSP not ready") {
        return Err(format!(
            "ready line on FLAG2: exit {code:?} instead of 1 with \"DSP not ready\":\n{console}"
        ));
    }
    if console.contains("dsp links start") {
        return Err("ready line on FLAG2: the host started the links all the same".into());
    }
    // The trace holds changes: a DSP without a line stayed in reset. DSP 1 is booted first.
    let last = |net| {
        let mut lines = nets.lines();
        lines.rfind(|l| l.split_whitespace().nth(1) == Some(net))
    };
    if last("dsp1_reset").is_none() {
        return Err("ready line on FLAG2: the trace does not show the boot of DSP 1".into());
    }
    for net in ["dsp1_reset", "dsp2_reset"] {
        if last(net).is_some_and(|l| !l.ends_with("Some(false)")) {
            return Err(format!("ready line on FLAG2: {net} is not low at the end"));
        }
    }
    Ok(())
}

/// The probe is built for the simulator only (REQ-SDK-305).
// TRLC-LINKS: REQ-SDK-305
fn probe_target(sim: bool) -> Result<(), String> {
    if sim {
        return Ok(());
    }
    Err(
        "no probe for a unit: it drives pins for which no source says that they are outputs on this \
         board, which can damage the unit. docs/bringup-probe.md says what has to be settled first. \
         `cargo xtask probe --sim` builds and runs it in the simulator."
            .into(),
    )
}

/// Bring-up probe (docs/bringup-probe.md): build `helixlt-host-probe` with the probe DSP stream
/// built in, write probe-sim.elf / probe-sim.img, run it in a reduced board (host + DSPs)
/// with the semihosting exit and require the report to end with `probe: end`, the DSP boot to
/// succeed and both DSPs to answer the stats request.
// TRLC-LINKS: REQ-SDK-030
pub fn probe(ctx: &Ctx, sim: bool) -> Result<(), String> {
    probe_target(sim)?;
    build_probe(ctx)?;
    let (text, usb) = run_probe_scenario(ctx)?;
    compare_probe_reports(ctx, &text, usb)
}

/// Build `helixlt-host-probe` and write `probe-sim.elf` / `.img`.
// TRLC-LINKS: REQ-SDK-030
fn build_probe(ctx: &Ctx) -> Result<(), String> {
    let ldr = ctx.out.join("dsp-probe.ldr");
    if !ldr.exists() {
        return Err("probe needs target/images/dsp-probe.ldr (build the dsp step first)".into());
    }
    let envs: Vec<(&str, &Path)> = vec![("HOST_DSP_LDR", &ldr)];
    let pkg = Pkg {
        name: "helixlt-host-probe",
        target: M4_TARGET,
        envs: &envs,
        features: &["semihosting-exit"],
    };
    let elf = read(&build_pkg(ctx, &pkg)?)?;
    let segs = segments(&elf)?;
    let img = host_image(&segs, entry(&elf)?);
    let problems = hxpkg::images::check_host(&img);
    if !problems.is_empty() {
        return Err(format!("probe.img: {}", problems.join("; ")));
    }
    check_mark("probe-sim.img", &img)?;
    places::write(ctx, "probe-sim.elf", &elf)?;
    places::write(ctx, "probe-sim.img", &img).map(drop)
}

/// The probe's USB report, read by [`read_probe_usb`] while the scenario runs.
type UsbReport = std::thread::JoinHandle<Result<Vec<u8>, String>>;

/// Run probe-sim.elf in the simulator with a USB/IP client attached; its console output (once
/// it passed: exit 0 and every required line) and the client.
// TRLC-LINKS: REQ-SDK-030
fn run_probe_scenario(ctx: &Ctx) -> Result<(String, UsbReport), String> {
    let simbin = simulator_jit(ctx)?;
    // A free local port for the simulator's USB/IP server.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map_err(|e| format!("port: {e}"))?
        .port();
    let addr = format!("127.0.0.1:{port}");
    let mut cmd = Command::new(simbin);
    check_pins(ctx, cmd.arg("run"));
    let child = cmd
        .env("SHARC_JIT", "1")
        .arg("--host")
        .arg(ctx.out.join("probe-sim.elf"))
        .args(["--uart", "usart2=stdout", "--time", "8s"])
        .args(["--usbip", &addr])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("helixlt-sim: {e}"))?;
    let usb = std::thread::spawn(move || read_probe_usb(&addr));
    let out = child
        .wait_with_output()
        .map_err(|e| format!("helixlt-sim: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    for l in text.lines().filter(|l| !l.starts_with("loader.sfs")) {
        println!("{l}");
    }
    check_probe_output(&out.status, &text)?;
    Ok((text, usb))
}

/// The scenario must exit 0 with the report end, the DSP boot and both DSPs' answers.
// TRLC-LINKS: REQ-SDK-030
fn check_probe_output(status: &std::process::ExitStatus, text: &str) -> Result<(), String> {
    let need = [
        "probe: end",
        "dsp.boot: ok",
        "dsp1.dsp_side: version",
        "dsp2.dsp_side: version",
    ];
    let missing: Vec<&str> = need.iter().copied().filter(|n| !text.contains(n)).collect();
    if !status.success() || !missing.is_empty() {
        return Err(format!(
            "probe scenario: exit {:?}, missing {missing:?}",
            status.code()
        ));
    }
    Ok(())
}

/// The report as printed on the console must arrive byte for byte over USB.
// TRLC-LINKS: REQ-SDK-030
fn compare_probe_reports(ctx: &Ctx, text: &str, usb: UsbReport) -> Result<(), String> {
    let start = text
        .find("probe: open-helixlt")
        .ok_or("no report start on the console")?;
    let console = text[start..].replace("\r\n", "\n");
    let end = console.find("probe: end\n").ok_or("no report end")? + "probe: end\n".len();
    let console = console[..end].to_string();
    let usb = usb.join().map_err(|_| "USB client panicked")??;
    let usb = String::from_utf8_lossy(&usb).replace("\r\n", "\n");
    if usb != console {
        let _ = std::fs::write(ctx.out.join("probe-usb.txt"), &usb);
        let _ = std::fs::write(ctx.out.join("probe-console.txt"), &console);
        let at = usb.bytes().zip(console.bytes()).position(|(a, b)| a != b);
        return Err(format!(
            "USB report ({} bytes) differs from the console report ({} bytes), first at byte \
             {at:?}; both written to target/images/probe-*.txt",
            usb.len(),
            console.len()
        ));
    }
    println!(
        "xtask: probe: USB report {} bytes, identical to the console",
        usb.len()
    );
    Ok(())
}

/// USB/IP client of the probe scenario: wait until the simulator exports the device, check its
/// identity, configure it and read bulk IN 0x81 until a short or zero-length transfer.
// ENGMODEL-LINKS: IF-SDK-TPL-PROBE-USB, FLOW-SDK-TPL-PROBE-REPORT, DO-SDK-TPL-PROBE-REPORT
// TRLC-LINKS: REQ-SDK-304
fn read_probe_usb(addr: &str) -> Result<Vec<u8>, String> {
    let dev = exported_device(addr)?;
    if (dev.vid, dev.pid) != (0x1209, 0x0001) {
        return Err(format!("unexpected USB id {:04x}:{:04x}", dev.vid, dev.pid));
    }
    let mut c = usbip::client::Client::import(addr, &dev.busid).map_err(usbip_error)?;
    let r = c
        .control_out((0x00, 9, 1, 0).into(), &[])
        .map_err(usbip_error)?;
    if r.status != 0 {
        return Err(format!("SET_CONFIGURATION status {}", r.status));
    }
    read_bulk_report(&mut c)
}

// TRLC-LINKS: REQ-SDK-304
fn usbip_error(e: std::io::Error) -> String {
    format!("USB/IP: {e}")
}

/// The first device the simulator exports, polled every 500 ms for up to an hour.
// TRLC-LINKS: REQ-SDK-304
fn exported_device(addr: &str) -> Result<usbip::proto::DeviceRecord, String> {
    let t0 = std::time::Instant::now();
    loop {
        match usbip::client::devlist(addr) {
            Ok(l) if !l.is_empty() => return Ok(l.into_iter().next().unwrap()),
            _ if t0.elapsed() > std::time::Duration::from_secs(3600) => {
                return Err("USB device never exported".into())
            }
            _ => std::thread::sleep(std::time::Duration::from_millis(500)),
        }
    }
}

/// Bulk IN 0x81 until a short transfer (the end; the device also sends a zero-length packet).
// TRLC-LINKS: REQ-SDK-304
fn read_bulk_report(c: &mut usbip::client::Client) -> Result<Vec<u8>, String> {
    let mut report = Vec::new();
    loop {
        let r = c.bulk_in(0x81, 16 * 1024).map_err(usbip_error)?;
        if r.status != 0 {
            return Err(format!("bulk IN status {}", r.status));
        }
        report.extend_from_slice(&r.data);
        if r.data.len() < 16 * 1024 {
            return Ok(report);
        }
    }
}

/// Panel link transmit test (simulated board: host + panel MCU, no DSPs): the host template
/// queues its LED commands and does not service the link while it waits, so the BSP's USART0
/// interrupt must send each 20-byte message whole. From the inter-chip trace, every host →
/// panel frame must complete with no gap over the panel's 50 ms inter-byte timeout (spec 06
/// §3.2), and the template's panel step must pass.
// TRLC-LINKS: REQ-SDK-030
pub fn panel_test(ctx: &Ctx) -> Result<(), String> {
    build_with(ctx, &["semihosting-exit"])?;
    let sim = simulator_jit(ctx)?;
    let trace = ctx.out.join("panel-test.sig");
    let out = Command::new(sim)
        .arg("run")
        .arg("--host")
        .arg(ctx.out.join("host.elf"))
        .arg("--panel")
        .arg(ctx.out.join("panel.bin"))
        .args([
            "--no-dsp",
            "--uart",
            "usart2=stdout",
            "--time",
            "3s",
            "--trace-signals",
        ])
        .arg(&trace)
        .output()
        .map_err(|e| format!("helixlt-sim: {e}"))?;
    let console = String::from_utf8_lossy(&out.stdout);
    if !console.contains("panel led blink: ok") {
        return Err("template panel step did not pass".into());
    }
    let text = std::fs::read_to_string(&trace).map_err(|e| format!("{}: {e}", trace.display()))?;
    let (frames, worst_gap_ps) = check_panel_frames(&text)?;
    println!(
        "xtask: panel-test: {frames} host frames, longest in-frame gap {:.3} ms",
        worst_gap_ps as f64 / 1e9
    );
    if frames < 6 {
        return Err(format!("only {frames} host → panel frames"));
    }
    Ok(())
}

/// Host → panel characters of a `--trace-signals` file through the panel link framing:
/// number of frames and the longest gap inside a frame; error on a gap ≥ 50 ms in a frame or
/// a partial frame at the end.
// TRLC-LINKS: REQ-SDK-030
fn check_panel_frames(trace: &str) -> Result<(usize, u64), String> {
    let mut rx = helixlt_bsp::panel_link::Receiver::new();
    let (mut frames, mut worst, mut last) = (0usize, 0u64, None::<u64>);
    for (at, data) in trace.lines().filter_map(host_panel_char) {
        if rx.in_frame() {
            let gap = at.saturating_sub(last.unwrap_or(at));
            worst = worst.max(gap);
            check_frame_gap(gap)?;
        }
        last = Some(at);
        if rx.push(data as u8).is_some() {
            frames += 1;
        }
    }
    if rx.in_frame() {
        return Err("host → panel frame incomplete at the end of the trace".into());
    }
    Ok((frames, worst))
}

/// (time in ps, character) of a host → panel UART character line of the trace.
// TRLC-LINKS: REQ-SDK-030
fn host_panel_char(l: &str) -> Option<(u64, u64)> {
    let f: Vec<&str> = l.split_whitespace().collect();
    let host_to_panel = f.len() >= 4 && f[1] == "panel_uart" && f[2] == "host";
    if !host_to_panel {
        return None;
    }
    Some((trace_field(l, "at")?, trace_field(l, "data")?))
}

/// The number after `<key>: ` on a trace line.
// TRLC-LINKS: REQ-SDK-030
fn trace_field(l: &str, key: &str) -> Option<u64> {
    l.split(&format!("{key}: "))
        .nth(1)
        .and_then(|r| r.split([',', ' ']).next())
        .and_then(|v| v.parse::<u64>().ok())
}

/// A gap inside a frame must stay below the panel's inter-byte timeout.
// TRLC-LINKS: REQ-SDK-030
fn check_frame_gap(gap: u64) -> Result<(), String> {
    const LIMIT_PS: u64 = 50_000_000_000; // 50 ms (spec 06 §3.2)
    if gap >= LIMIT_PS {
        return Err(format!(
            "host → panel frame torn: {:.3} ms gap",
            gap as f64 / 1e9
        ));
    }
    Ok(())
}

/// Watchdog test: the host template's `wwdt-test` build starts the WWDT (50 ms), feeds it for
/// 200 ms and stops; the simulated chip must reset (UM10503 §37.7.1: WDRESET) before the
/// template's 500 ms failure point, and not while it is being fed.
// TRLC-LINKS: REQ-SDK-030
pub fn wwdt_test(ctx: &Ctx) -> Result<(), String> {
    build_with(ctx, &["semihosting-exit", "wwdt-test"])?;
    let sim = simulator_jit(ctx)?;
    let out = Command::new(sim)
        .arg("run")
        .arg("--host")
        .arg(ctx.out.join("host.elf"))
        .args([
            "--no-dsp",
            "--uart",
            "usart2=stdout",
            "--time",
            "1500ms",
            "-v",
        ])
        .output()
        .map_err(|e| format!("helixlt-sim: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let all = format!("{stdout}{stderr}");
    for l in all
        .lines()
        .filter(|l| l.contains("wwdt") || l.contains("Reset"))
    {
        println!("{l}");
    }
    if !stdout.contains("feeding stopped") {
        return Err(
            "the watchdog reset the chip while it was fed (or the test did not run)".into(),
        );
    }
    if stdout.contains("wwdt: FAIL") {
        return Err("no watchdog reset after feeding stopped".into());
    }
    if !all.contains("ResetRequested") {
        return Err("the simulator did not report a chip reset".into());
    }
    Ok(())
}

/// The simulator CLI with the SHARC JIT (`HELIXLT_SIM_JIT`, or built from the sibling).
// TRLC-LINKS: REQ-SDK-031
fn simulator_jit(ctx: &Ctx) -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("HELIXLT_SIM_JIT") {
        return Ok(PathBuf::from(p));
    }
    let repo = ctx.root.join("../open-helixlt-sim");
    if !repo.join("Cargo.toml").exists() {
        return Err(
            "simulator not found: set HELIXLT_SIM_JIT or check out ../open-helixlt-sim".into(),
        );
    }
    let tdir = ctx.root.join("target/sim-jit");
    let mut cmd = cargo();
    cmd.current_dir(&repo)
        .env_remove("CARGO_TARGET_DIR")
        .args([
            "build",
            "--release",
            "-p",
            "helixlt-sim",
            "--features",
            "jit",
            "--target-dir",
        ])
        .arg(&tdir);
    run(&mut cmd)?;
    Ok(tdir.join("release/helixlt-sim"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-305
    #[test]
    fn there_is_no_probe_for_a_unit() {
        assert_eq!(probe_target(true), Ok(()));
        let e = probe_target(false).unwrap_err();
        assert!(e.contains("can damage the unit") && e.contains("docs/bringup-probe.md"));
    }

    // TRLC-LINKS: REQ-SDK-031
    #[test]
    fn wrong_ready_line_is_judged() {
        let nets = "1 dsp1_reset host Some(true)\n\
                    2 dsp1_reset host Some(false)\n\
                    2 dsp2_reset host Some(false)\n";
        let said = "dsp link: FAIL: DSP not ready: x";
        assert_eq!(check_wrong_ready_line(Some(1), said, nets), Ok(()));
        let one = nets.split("2 dsp2_reset").next().unwrap();
        assert_eq!(check_wrong_ready_line(Some(1), said, one), Ok(()));
        for (code, console, nets) in [
            (Some(0), said.to_string(), nets.to_string()),
            (Some(1), "something else".into(), nets.into()),
            (
                Some(1),
                format!("{said}\ndsp links start at 1 us"),
                nets.into(),
            ),
            (Some(1), said.into(), nets.replace("false", "true")),
            (
                Some(1),
                said.into(),
                format!("{one}3 dsp2_reset host Some(true)"),
            ),
            (Some(1), said.into(), String::new()),
        ] {
            assert!(check_wrong_ready_line(code, &console, &nets).is_err());
        }
    }

    // TRLC-LINKS: REQ-SDK-031
    // TRLC-LINKS: REQ-SDK-030
    #[test]
    fn image_format() {
        let segs = vec![
            (0x1000_0000, vec![1, 2, 3, 4, 5]),
            (0x2000_0000, vec![9; 8]),
        ];
        let img = host_image(&segs, 0x1000_0100);
        assert!(hxpkg::images::check_host(&img).is_empty());
        check_image_header(&img);
        let w = |o: usize| word(&img, o);
        assert_eq!((w(0x34), w(0x38), w(0x3C)), (8, 0x1000_0000, 0x34 + 12 + 8));
        let s2 = w(0x3C) as usize;
        assert_eq!(
            w(s2 + 8) as usize,
            img.len(),
            "chain ends at the image length"
        );
    }

    fn word(img: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(img[o..o + 4].try_into().unwrap())
    }

    /// Magic, length, format and entry (Thumb bit set) of the image built in `image_format`.
    fn check_image_header(img: &[u8]) {
        assert_eq!(word(img, 0), IMAGE_MAGIC);
        assert_eq!(word(img, 4) as usize, img.len());
        assert_eq!(word(img, 0x10), 2);
        assert_eq!(word(img, 0x14), 0x1000_0101);
    }

    // TRLC-LINKS: REQ-SDK-030
    #[test]
    fn panel_frame_check() {
        // Two 20-byte LED frames (length 12 + header): one whole, one torn by 60 ms.
        let mut f =
            [0u8; helixlt_bsp::panel_link::HEADER_LEN + helixlt_bsp::panel_link::MAX_PAYLOAD];
        let n = helixlt_bsp::panel_link::Message::Led(helixlt_bsp::panel_link::LedCommand {
            index: 0,
            mode: helixlt_bsp::panel_link::LedMode::On,
            period: 0,
            colour: helixlt_bsp::panel_link::LedCommand::rgb(0xFF_0000),
        })
        .encode(&mut f);
        let line = |t: u64, d: u8| {
            format!("{t} panel_uart host Uart(UartChar {{ at: {t}, data: {d}, bits: 8 }})\n")
        };
        let mut ok = String::new();
        for (i, b) in f[..n].iter().enumerate() {
            ok += &line(1_000_000 + i as u64 * 40_000_000, *b);
        }
        assert_eq!(check_panel_frames(&ok).map(|r| r.0), Ok(1));
        let mut torn = String::new();
        for (i, b) in f[..n].iter().enumerate() {
            let t = i as u64 * 40_000_000 + if i >= 16 { 60_000_000_000 } else { 0 };
            torn += &line(t, *b);
        }
        assert!(check_panel_frames(&torn).is_err());
    }

    // TRLC-LINKS: REQ-SDK-031
    #[test]
    fn flatten_bounds() {
        assert!(flatten(&[(0x2000_0000, vec![0; 16])], 0x2000_0000, 8).is_err());
        assert_eq!(
            flatten(&[(0x2000_0004, vec![1])], 0x2000_0000, 8).unwrap(),
            [0, 0, 0, 0, 1]
        );
    }
}
