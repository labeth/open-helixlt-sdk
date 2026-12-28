// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The reference unit over USB/IP for `kind = reference` (`PROTOCOL.md` §4): the same USB/IP
//! server, bus model, model device and unit as [`crate::simserve::RefServer`], driven by a thread
//! that sleeps while the bus is idle.
//!
//! `RefServer` never sleeps: on an idle bus it runs empty slots and yields. Here slots run back to
//! back while anything happens; on an idle bus the thread yields after every slot, and from
//! [`SPIN`] of them on it sleeps [`NAP`] between slots.
//!
//! One transfer passes through four threads (client, its USB/IP worker, the server's socket
//! thread, this one), each waiting for the one before, so on a busy machine an update mostly
//! waits for a core. [`one_core`] keeps a job's threads on one core, where each wait hands the
//! core directly to the next thread.

use std::process::Command;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use usbip::host::{PortState, SLOT_PS};
use usbip::server::{ExportConfig, Exporter};
use usbip::testdev::{ModelDevice, VendorReply};

use super::lock;
use crate::client::{self, Access, HostRecords, Log, Options, Session, SessionOpts};
use crate::proto::Guesses;
use crate::simdev::SimDevice;
use crate::simserve::BUSID;
use crate::unit::{Boot, Unit};
use crate::usbip_transport::UsbIpTransport;

/// Slots without a change after which the bus counts as idle.
const QUIET: u32 = 8;
/// Idle slots after which the thread sleeps instead of yielding.
const SPIN: u32 = 256;
const NAP: Duration = Duration::from_micros(50);
/// Longest a power cycle may take.
const LIMIT: Duration = Duration::from_secs(300);

/// Unplug, put the given unit in (if any), start the unit, plug it back; answered with how it
/// started once it is exported again.
struct Cycle {
    unit: Option<Box<Unit>>,
    done: Sender<Boot>,
}

/// A running reference unit; it stops when dropped.
pub(super) struct Server {
    addr: String,
    dev: Arc<Mutex<SimDevice>>,
    ctl: Option<Sender<Cycle>>,
    thread: Option<JoinHandle<()>>,
}

struct Pump {
    e: Exporter,
    md: ModelDevice,
    rx: Receiver<Cycle>,
    dev: Arc<Mutex<SimDevice>>,
    /// Bus time.
    t: u64,
    /// A power cycle to answer when the device is exported again.
    waiting: Option<(Sender<Boot>, Boot)>,
}

/// The server was dropped.
struct Dropped;

/// What changes whenever a transfer, a command or a port event happens ([`Pump::state`]).
type BusState = (u64, usize, PortState, bool);

/// The device is exported, or off the bus.
// TRLC-LINKS: REQ-SDK-513
fn settled((_, _, port, ready): &BusState) -> bool {
    *ready || *port == PortState::Powered
}

impl Pump {
    // TRLC-LINKS: REQ-SDK-513
    fn slot(&mut self) {
        self.e.advance(self.t, &mut self.md);
        self.t = self.t.saturating_add(SLOT_PS);
    }

    /// What changes whenever a transfer, a command or a port event happens.
    // TRLC-LINKS: REQ-SDK-513
    fn state(&self) -> BusState {
        let h = &self.e.host;
        (self.e.applied, h.pending(), h.port_state(), self.e.ready())
    }

    /// Run the bus until the server is dropped. Enumeration has quiet delays of its own, so only
    /// an exported or an absent device can be idle.
    // TRLC-LINKS: REQ-SDK-513
    fn run(mut self) {
        let (mut last, mut quiet) = (self.state(), 0u32);
        loop {
            self.slot();
            let s = self.state();
            let idle = s == last && settled(&s);
            quiet = if idle { quiet.saturating_add(1) } else { 0 };
            last = s;
            if quiet < QUIET {
                continue;
            }
            if s.3 {
                self.answer();
            }
            match self.command(quiet) {
                Ok(Some(c)) => {
                    self.power_cycle(c);
                    quiet = 0;
                }
                Ok(None) => {}
                Err(Dropped) => return,
            }
        }
    }

    /// The device is exported again: answer the power cycle that waits for it.
    // TRLC-LINKS: REQ-SDK-513
    fn answer(&mut self) {
        if let Some((done, boot)) = self.waiting.take() {
            let _ = done.send(boot);
        }
    }

    /// The next command, if there is one: a bus that has not been `quiet` for long only looks for
    /// it, a quiet one sleeps on it.
    // TRLC-LINKS: REQ-SDK-513
    fn command(&self, quiet: u32) -> Result<Option<Cycle>, Dropped> {
        if quiet < SPIN {
            std::thread::yield_now();
            return match self.rx.try_recv() {
                Ok(c) => Ok(Some(c)),
                Err(TryRecvError::Empty) => Ok(None),
                Err(TryRecvError::Disconnected) => Err(Dropped),
            };
        }
        match self.rx.recv_timeout(NAP) {
            Ok(c) => Ok(Some(c)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Dropped),
        }
    }

    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-513
    fn power_cycle(&mut self, c: Cycle) {
        // off the bus until the host model has seen it, so that no client can import the old
        // export afterwards
        self.md.unplug();
        self.slot();
        while self.e.ready() {
            self.slot();
        }
        let boot = {
            let mut d = lock(&self.dev);
            if let Some(u) = c.unit {
                d.unit = *u;
            }
            let b = d.unit.boot();
            d.reset_link();
            b
        };
        self.md.plug_back();
        self.waiting = Some((c.done, boot));
    }
}

/// Keep the calling thread, and every thread it starts from now on, on one core: the `n`-th
/// (counted round) of those it may use. Returns that core; `Err`, and nothing changed, where the
/// system cannot do it (needs Linux and util-linux' `taskset`): slower, not different.
// TRLC-LINKS: REQ-SDK-513
pub(super) fn one_core(n: usize) -> Result<usize, String> {
    let err = |e: std::io::Error| e.to_string();
    let me = std::fs::read_link("/proc/thread-self").map_err(err)?;
    let tid = me.file_name().ok_or("no thread id")?.to_owned();
    let st = std::fs::read_to_string("/proc/thread-self/status").map_err(err)?;
    let list = st
        .lines()
        .find_map(|l| l.strip_prefix("Cpus_allowed_list:"))
        .ok_or("no Cpus_allowed_list")?;
    let core = cores(list)
        .get(n.checked_rem(cores(list).len()).unwrap_or(0))
        .copied()
        .ok_or("no core")?;
    let out = Command::new("taskset")
        .args(["-p", "-c", &core.to_string()])
        .arg(tid)
        .output()
        .map_err(|e| format!("taskset: {e}"))?;
    if out.status.success() {
        Ok(core)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// The cores of a list as the kernel prints it (`0-3,6`).
// TRLC-LINKS: REQ-SDK-513
fn cores(list: &str) -> Vec<usize> {
    list.trim()
        .split(',')
        .filter_map(|r| {
            let (a, b) = r.split_once('-').unwrap_or((r, r));
            Some(a.parse().ok()?..=b.parse().ok()?)
        })
        .flatten()
        .collect()
}

/// The unit's answer to one transfer, and whether it lost power.
// TRLC-LINKS: REQ-SDK-513
fn answer(dev: &Mutex<SimDevice>, t: &[u8]) -> VendorReply {
    let mut d = lock(dev);
    d.receive(t);
    let transfers = d.transmit();
    VendorReply {
        transfers,
        disconnect: !d.powered(),
    }
}

impl Server {
    /// Export `unit`, started, on 127.0.0.1 (ephemeral port) as `vid:pid`.
    // ENGMODEL-LINKS: IF-SDK-UPD-REF-USBIP
    // TRLC-LINKS: REQ-SDK-513
    pub(super) fn start(unit: Unit, (vid, pid): (u16, u16)) -> std::io::Result<Self> {
        let e = Exporter::bind("127.0.0.1:0", ExportConfig::default())?;
        let addr = e
            .local_addr()
            .ok_or_else(|| std::io::Error::other("no local address"))?
            .to_string();
        let dev = Arc::new(Mutex::new(SimDevice::new(unit.clone())));
        let d2 = dev.clone();
        let md = ModelDevice::new()
            .with_ids(vid, pid)
            .with_vendor(Box::new(move |t: &[u8]| answer(&d2, t)));
        let (ctl, rx) = channel();
        let p = Pump {
            e,
            md,
            rx,
            dev: dev.clone(),
            t: 0,
            waiting: None,
        };
        let thread = std::thread::Builder::new()
            .name("reference-unit".into())
            .spawn(move || p.run())?;
        let s = Self {
            addr,
            dev,
            ctl: Some(ctl),
            thread: Some(thread),
        };
        s.replace(unit)?;
        Ok(s)
    }

    // TRLC-LINKS: REQ-SDK-513
    fn cycle(&self, unit: Option<Box<Unit>>) -> std::io::Result<Boot> {
        let gone = || std::io::Error::other("the reference unit's thread ended");
        let (done, rx) = channel();
        let ctl = self.ctl.as_ref().ok_or_else(gone)?;
        ctl.send(Cycle { unit, done }).map_err(|_| gone())?;
        rx.recv_timeout(LIMIT)
            .map_err(|e| std::io::Error::other(format!("device not exported again: {e}")))
    }

    /// Start the unit again after a cut or reset; returns how it started.
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-513
    pub(super) fn reboot(&self) -> std::io::Result<Boot> {
        self.cycle(None)
    }

    /// Put another unit in and start it.
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-513
    pub(super) fn replace(&self, u: Unit) -> std::io::Result<Boot> {
        self.cycle(Some(Box::new(u)))
    }

    /// The unit's side.
    // TRLC-LINKS: REQ-SDK-513
    pub(super) fn dev(&self) -> MutexGuard<'_, SimDevice> {
        lock(&self.dev)
    }

    /// Update through USB/IP: the client, transport and options of
    /// [`crate::sweep::update_usbip`].
    // ENGMODEL-LINKS: IF-SDK-UPD-REF-USBIP
    // TRLC-LINKS: REQ-SDK-050, REQ-SDK-513
    pub(super) fn update(&self, pkg: &hxpkg::Package, g: &Guesses) -> Result<(), client::Error> {
        let mut t = UsbIpTransport::connect(&self.addr, BUSID)?;
        let mut s = Session::connect(
            &mut t,
            g.clone(),
            SessionOpts {
                access: Access::ReadWrite,
                log: Log::default(),
            },
        )?;
        let o = Options {
            end: true,
            progress: None,
            send_progress: false,
            sim_fast: false,
            host: HostRecords::Write,
            rescue_unit: false,
            record0_first: false,
        };
        client::update(&mut s, pkg, &o).map(drop)
    }
}

impl Drop for Server {
    // TRLC-LINKS: REQ-SDK-513
    fn drop(&mut self) {
        self.ctl = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cores;

    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn core_lists() {
        assert_eq!(cores("\t0-3,6\n"), [0, 1, 2, 3, 6]);
        assert_eq!(cores("5"), [5]);
        assert!(cores("").is_empty());
    }
}
