// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The reference unit exported over USB/IP by the simulator's USB stack (`usbip` crate of
//! open-helixlt-sim): bus-level USB host model, USB/IP server, and a model device whose
//! interface 0 is [`SimDevice`]. Power cuts drop the device off the bus; `reboot` starts the
//! unit again and plugs it back.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use usbip::host::SLOT_PS;
use usbip::server::{ExportConfig, Exporter};
use usbip::testdev::{ModelDevice, VendorReply};

use crate::simdev::SimDevice;
use crate::unit::Boot;

/// Replies carry the boot outcome and the export generation before the device was plugged back.
type Done = Sender<(Boot, u64)>;

enum Ctl {
    /// Unplug, start the unit again, plug it back.
    Reboot(Done),
    /// Unplug, put a new unit in, boot it and plug it back.
    Replace(Box<crate::unit::Unit>, Done),
}

/// A running server.
pub struct RefServer {
    pub addr: String,
    pub dev: Arc<Mutex<SimDevice>>,
    ctl: Sender<Ctl>,
    stop: Arc<AtomicBool>,
    /// Counts the times the device became exported.
    generation: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

pub const BUSID: &str = "1-1";

/// The server thread: drives the host model and the exported device, and power-cycles the
/// unit on request.
struct Worker {
    e: Exporter,
    md: ModelDevice,
    rx: Receiver<Ctl>,
    stop: Arc<AtomicBool>,
    dev: Arc<Mutex<SimDevice>>,
    generation: Arc<AtomicU64>,
    /// Bus time.
    t: u64,
    was_ready: bool,
}

impl Worker {
    // TRLC-LINKS: REQ-SDK-513
    fn run(mut self) {
        while !self.stop.load(Ordering::Relaxed) {
            while let Ok(c) = self.rx.try_recv() {
                self.power_cycle(c);
            }
            self.step();
        }
    }

    /// Take the device off the bus and keep it off until the host model has seen the
    /// disconnect, so that no client can import the old export afterwards.
    // TRLC-LINKS: REQ-SDK-513
    fn off_bus(&mut self) {
        self.md.unplug();
        let mut n: u32 = 0;
        while (self.e.ready() || n < 200) && n < 100_000 {
            self.e.advance(self.t, &mut self.md);
            self.t = self.t.saturating_add(SLOT_PS);
            n = n.saturating_add(1);
        }
    }

    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-513
    fn power_cycle(&mut self, c: Ctl) {
        let (new_unit, reply) = match c {
            Ctl::Reboot(reply) => (None, reply),
            Ctl::Replace(u, reply) => (Some(u), reply),
        };
        self.off_bus();
        self.was_ready = false;
        let b = {
            let mut d = self.dev.lock().unwrap();
            if let Some(u) = new_unit {
                d.unit = *u;
            }
            let b = d.unit.boot();
            d.reset_link();
            b
        };
        let g = self.generation.load(Ordering::SeqCst);
        self.md.plug_back();
        let _ = reply.send((b, g));
    }

    /// One bus slot.
    // TRLC-LINKS: REQ-SDK-513
    fn step(&mut self) {
        self.e.advance(self.t, &mut self.md);
        self.t = self.t.saturating_add(SLOT_PS);
        let r = self.e.ready();
        if r && !self.was_ready {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
        self.was_ready = r;
        if !r || self.t.is_multiple_of(SLOT_PS * 64) {
            std::thread::yield_now();
        }
    }
}

/// The model device's answer to a vendor transfer: the unit's transfers, and whether it lost
/// power.
// TRLC-LINKS: REQ-SDK-513
fn vendor_reply(dev: &Mutex<SimDevice>, t: &[u8]) -> VendorReply {
    let mut d = dev.lock().unwrap();
    d.receive(t);
    let transfers = d.transmit();
    VendorReply {
        transfers,
        disconnect: !d.powered(),
    }
}

impl RefServer {
    /// Start serving `dev` on 127.0.0.1 (ephemeral port), presenting `vid:pid`.
    // ENGMODEL-LINKS: IF-SDK-UPD-REF-USBIP, FLOW-SDK-UPD-QUALIFY
    // TRLC-LINKS: REQ-SDK-513, REQ-SDK-050
    pub fn start(dev: SimDevice, vid: u16, pid: u16) -> std::io::Result<Self> {
        let e = Exporter::bind("127.0.0.1:0", ExportConfig::default())?;
        let addr = e.local_addr().expect("bound").to_string();
        let dev = Arc::new(Mutex::new(dev));
        let d2 = dev.clone();
        let md = ModelDevice::new()
            .with_ids(vid, pid)
            .with_vendor(Box::new(move |t: &[u8]| vendor_reply(&d2, t)));
        let (ctl, rx) = channel::<Ctl>();
        let stop = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let worker = Worker {
            e,
            md,
            rx,
            stop: stop.clone(),
            dev: dev.clone(),
            generation: generation.clone(),
            t: 0,
            was_ready: false,
        };
        let thread = std::thread::spawn(move || worker.run());
        let s = Self {
            addr,
            dev,
            ctl,
            stop,
            generation,
            thread: Some(thread),
        };
        s.wait_ready(Duration::from_secs(300))?;
        Ok(s)
    }

    /// Whether the server lists the device (OP_REQ_DEVLIST).
    // TRLC-LINKS: REQ-SDK-513
    fn exported(&self) -> bool {
        usbip::client::devlist(self.addr.as_str()).is_ok_and(|l| l.iter().any(|d| d.busid == BUSID))
    }

    /// Wait until the device is exported (listed by OP_REQ_DEVLIST).
    // TRLC-LINKS: REQ-SDK-513
    pub fn wait_ready(&self, timeout: Duration) -> std::io::Result<()> {
        let t0 = Instant::now();
        loop {
            if self.exported() {
                return Ok(());
            }
            if t0.elapsed() > timeout {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "device not exported",
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    // TRLC-LINKS: REQ-SDK-513
    fn cycle(&self, c: impl FnOnce(Done) -> Ctl) -> std::io::Result<Boot> {
        let (tx, rx) = channel();
        self.ctl.send(c(tx)).expect("server thread alive");
        let (b, g) = rx
            .recv_timeout(Duration::from_secs(300))
            .map_err(|_| std::io::Error::other("power cycle timeout"))?;
        let t0 = Instant::now();
        while self.generation.load(Ordering::SeqCst) <= g {
            if t0.elapsed() > Duration::from_secs(300) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "device not exported again",
                ));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.wait_ready(Duration::from_secs(300))?;
        Ok(b)
    }

    /// Power the unit on again after a cut or reset; returns how it started.
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-513
    pub fn reboot(&self) -> std::io::Result<Boot> {
        self.cycle(Ctl::Reboot)
    }

    /// Swap in a new unit (as if a different, freshly started unit were plugged in).
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-513
    pub fn replace(&self, u: crate::unit::Unit) -> std::io::Result<Boot> {
        self.cycle(|tx| Ctl::Replace(Box::new(u), tx))
    }
}

impl Drop for RefServer {
    // TRLC-LINKS: REQ-SDK-513
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
