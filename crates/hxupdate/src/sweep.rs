// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Power-cut sweep: cut power before every request and inside every chunk of an update, start
//! the unit again, check it is still recoverable over USB, recover, and check the result.

use hxpkg::partition;
use hxpkg::Package;

use crate::client::{self, Access, HostRecords, Log, Options, Session, SessionOpts};
use crate::proto::Guesses;
use crate::simdev::SimDevice;
use crate::transport::Loopback;
use crate::unit::{Boot, Cut, LoaderPolicy, Unit};

/// One cut and what followed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CutResult {
    pub cut: Cut,
    pub boot: Boot,
    /// The update run again afterwards and left exactly the package on the unit.
    pub recovered: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub requests: u64,
    pub chunks: u64,
    pub results: Vec<CutResult>,
    /// The records the update without a cut wrote, in order.
    pub records: Vec<u32>,
    pub violations: Vec<String>,
}

impl Report {
    // TRLC-LINKS: REQ-SDK-512
    pub fn bricks(&self) -> Vec<&CutResult> {
        self.results
            .iter()
            .filter(|r| !r.boot.recoverable_over_usb())
            .collect()
    }
    // TRLC-LINKS: REQ-SDK-512
    pub fn failures(&self) -> Vec<&CutResult> {
        self.results
            .iter()
            .filter(|r| r.boot.recoverable_over_usb() && !r.recovered)
            .collect()
    }
    // TRLC-LINKS: REQ-SDK-512
    pub fn ok(&self) -> bool {
        self.bricks().is_empty() && self.failures().is_empty() && self.violations.is_empty()
    }
}

/// The client side of a run: its guesses, and whether it writes records 0/1 too (the
/// client's `send_host_records`).
#[derive(Clone, Copy, Debug)]
pub struct Client<'a> {
    pub g: &'a Guesses,
    pub send_host: bool,
}

/// What a power-cut sweep runs: each cut starts from a unit loaded with `baseline` under
/// `loader`, and updates it to `pkg`.
#[derive(Clone, Copy, Debug)]
pub struct Sweep<'a> {
    pub baseline: &'a Package,
    pub pkg: &'a Package,
    pub loader: LoaderPolicy,
    pub client: Client<'a>,
    /// The rescue image in record 0 of `baseline` does the update ([`Unit::rescue_rules`]).
    pub rescue: bool,
    /// Bytes of a chunk written before an inside-chunk cut.
    pub inside: usize,
}

/// Run one update on `dev` with the model transport.
// TRLC-LINKS: REQ-SDK-512
pub fn run_update(
    dev: SimDevice,
    pkg: &Package,
    g: &Guesses,
) -> (SimDevice, Result<client::Written, client::Error>) {
    run_update_with(dev, pkg, Client { g, send_host: true })
}

/// As [`run_update`], with the client side given.
// TRLC-LINKS: REQ-SDK-512
pub fn run_update_with(
    dev: SimDevice,
    pkg: &Package,
    c: Client<'_>,
) -> (SimDevice, Result<client::Written, client::Error>) {
    let rescue_unit = dev.unit.serves_rescue();
    let mut t = Loopback::new(dev);
    let res = (|| {
        let mut s = Session::connect(
            &mut t,
            c.g.clone(),
            SessionOpts {
                access: Access::ReadWrite,
                log: Log::default(),
            },
        )?;
        client::update(
            &mut s,
            pkg,
            &Options {
                end: true,
                progress: None,
                send_progress: false,
                sim_fast: false,
                host: if c.send_host {
                    HostRecords::Write
                } else {
                    HostRecords::Keep
                },
                rescue_unit,
                record0_first: false,
            },
        )
    })();
    (t.dev, res)
}

/// The unit holds exactly `pkg`'s records (headers and images).
// TRLC-LINKS: REQ-SDK-512
pub fn holds(unit: &Unit, pkg: &Package) -> bool {
    pkg.archive.records.iter().all(|r| {
        let p = partition::for_record(r.index).unwrap();
        let h = unit.header(p);
        let header_same = h.version == r.version && h.crc == r.crc && h.size == r.size;
        header_same && unit.image(p) == r.image
    })
}

// TRLC-LINKS: REQ-SDK-512
fn fresh(s: &Sweep<'_>) -> SimDevice {
    SimDevice::new(start_unit(s))
}

/// The unit a run starts from. The repair of record 1 (the package holds nothing else) starts from
/// a damaged one: the rescue image refuses a valid one.
// TRLC-LINKS: REQ-SDK-512, REQ-SDK-513
pub fn start_unit(s: &Sweep<'_>) -> Unit {
    let mut u = Unit::new(s.loader);
    u.rescue_rules = s.rescue;
    u.install(s.baseline);
    if s.rescue {
        if repairs_record1(s) {
            let p = partition::for_record(1).expect("record 1");
            u.emmc.write(p.header_lba * partition::SECTOR, &[0; 16]);
        }
        u.boot();
    }
    u
}

/// The package repairs record 1 alone on a unit that runs the rescue image.
// TRLC-LINKS: REQ-SDK-512
fn repairs_record1(s: &Sweep<'_>) -> bool {
    s.rescue && matches!(s.pkg.archive.records.as_slice(), [r] if r.index == 1)
}

/// The cut came after that repair was complete: running it again is refused, as a valid record 1
/// stays (every other package can be written again).
// TRLC-LINKS: REQ-SDK-512
fn already_repaired(s: &Sweep<'_>, unit: &Unit, boot: &Boot) -> bool {
    repairs_record1(s) && matches!(boot, Boot::Normal { .. }) && holds(unit, s.pkg)
}

// ENGMODEL-LINKS: EVT-SDK-UPD-POWER-CUT
// TRLC-LINKS: REQ-SDK-512
fn one_with(s: &Sweep<'_>, cut: Cut) -> (CutResult, Vec<String>) {
    let mut dev = fresh(s);
    dev.unit.cut = Some(cut);
    let (mut dev, _first) = run_update_with(dev, s.pkg, s.client);
    let boot = dev.unit.boot();
    dev.reset_link();
    let mut recovered = already_repaired(s, &dev.unit, &boot);
    if boot.recoverable_over_usb() && !recovered {
        let (mut d2, res) = run_update_with(dev, s.pkg, s.client);
        let after = d2.unit.boot();
        recovered = res.is_ok() && matches!(after, Boot::Normal { .. }) && holds(&d2.unit, s.pkg);
        dev = d2;
    }
    (
        CutResult {
            cut,
            boot,
            recovered,
        },
        dev.unit.violations.clone(),
    )
}

/// Every cut point of an update that made `requests` requests and wrote `chunks` chunks.
// TRLC-LINKS: REQ-SDK-512
fn cut_points(requests: u64, chunks: u64, inside: usize) -> impl Iterator<Item = Cut> {
    (0..requests)
        .map(Cut::BeforeRequest)
        .chain((0..chunks).map(move |c| Cut::InsideChunk(c, inside)))
}

/// Sweep every request and every chunk. With `send_host` false (the default for our own
/// packages) the unit's host copies, and with them its update mode, stay as they are.
// TRLC-LINKS: REQ-SDK-512
pub fn sweep(s: &Sweep<'_>) -> Report {
    let (dev, res) = run_update_with(fresh(s), s.pkg, s.client);
    let mut rep = Report {
        requests: dev.unit.requests,
        chunks: dev.unit.chunks_accepted,
        ..Default::default()
    };
    match res {
        Ok(w) => rep.records = w.records,
        Err(e) => {
            rep.violations
                .push(format!("update without power cut failed: {e}"));
            return rep;
        }
    }
    rep.violations.extend(dev.unit.violations.iter().cloned());
    for cut in cut_points(rep.requests, rep.chunks, s.inside) {
        let (r, v) = one_with(s, cut);
        rep.violations.extend(v);
        rep.results.push(r);
    }
    rep.violations.sort();
    rep.violations.dedup();
    rep
}

/// Update through the simulator's USB/IP stack against `srv`.
// ENGMODEL-LINKS: IF-SDK-UPD-REF-USBIP
// TRLC-LINKS: REQ-SDK-050, REQ-SDK-513
pub fn update_usbip(
    srv: &crate::simserve::RefServer,
    pkg: &Package,
    (g, log): (&Guesses, Log),
) -> Result<client::Written, client::Error> {
    // the reference server has one identity: ask the unit what a real one's would say
    let rescue_unit = srv.dev.lock().unwrap().unit.serves_rescue();
    let mut t = crate::usbip_transport::UsbIpTransport::connect(&srv.addr, crate::simserve::BUSID)?;
    let mut s = Session::connect(
        &mut t,
        g.clone(),
        SessionOpts {
            access: Access::ReadWrite,
            log,
        },
    )?;
    client::update(
        &mut s,
        pkg,
        &Options {
            end: true,
            progress: None,
            send_progress: false,
            sim_fast: false,
            host: HostRecords::Write,
            rescue_unit,
            record0_first: false,
        },
    )
}

/// A sweep run through USB/IP against a reference server.
struct OverUsbip<'a> {
    srv: &'a crate::simserve::RefServer,
    s: &'a Sweep<'a>,
}

impl OverUsbip<'_> {
    /// A unit freshly loaded with the sweep's baseline.
    // TRLC-LINKS: REQ-SDK-512
    fn fresh_unit(&self) -> Unit {
        start_unit(self.s)
    }

    // TRLC-LINKS: REQ-SDK-512
    fn update(&self) -> Result<client::Written, client::Error> {
        update_usbip(self.srv, self.s.pkg, (self.s.client.g, Log::default()))
    }

    /// The update without a cut on a fresh unit; records its request and chunk counts and the
    /// unit's violations in `rep`. False (with the reason in `rep`) when the sweep cannot go
    /// on.
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
    fn first_run(&self, rep: &mut Report) -> bool {
        if let Err(e) = self.srv.replace(self.fresh_unit()) {
            rep.violations.push(format!("server: {e}"));
            return false;
        }
        match self.update() {
            Ok(w) => rep.records = w.records,
            Err(e) => {
                rep.violations
                    .push(format!("update without power cut failed: {e}"));
                return false;
            }
        }
        let d = self.srv.dev.lock().unwrap();
        rep.requests = d.unit.requests;
        rep.chunks = d.unit.chunks_accepted;
        rep.violations.extend(d.unit.violations.iter().cloned());
        true
    }

    /// One cut. False when the server could not take the fresh unit (the sweep stops).
    // TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
    fn cut(&self, cut: Cut, rep: &mut Report) -> bool {
        let mut u = self.fresh_unit();
        u.cut = Some(cut);
        if let Err(e) = self.srv.replace(u) {
            rep.violations.push(format!("server: {e}"));
            return false;
        }
        let _ = self.update();
        let boot = match self.srv.reboot() {
            Ok(b) => b,
            Err(e) => {
                rep.violations.push(format!("{cut:?}: reboot: {e}"));
                return true;
            }
        };
        let mut recovered = already_repaired(self.s, &self.srv.dev.lock().unwrap().unit, &boot);
        if boot.recoverable_over_usb() && !recovered {
            let res = self.update();
            let after = self.srv.reboot();
            let d = self.srv.dev.lock().unwrap();
            recovered = res.is_ok()
                && matches!(after, Ok(Boot::Normal { .. }))
                && holds(&d.unit, self.s.pkg);
            rep.violations.extend(d.unit.violations.iter().cloned());
        }
        rep.results.push(CutResult {
            cut,
            boot,
            recovered,
        });
        true
    }
}

/// The same sweep through USB/IP: every cut point, each on a unit freshly loaded with
/// `baseline`, cut, restarted, updated again and checked. The client always writes records
/// 0/1 here (`s.client.send_host` is not used).
// ENGMODEL-LINKS: FLOW-SDK-UPD-QUALIFY
// TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
pub fn sweep_usbip(
    srv: &crate::simserve::RefServer,
    s: &Sweep<'_>,
    mut progress: impl FnMut(usize, usize),
) -> Report {
    let run = OverUsbip { srv, s };
    let mut rep = Report::default();
    if !run.first_run(&mut rep) {
        return rep;
    }
    let cuts: Vec<Cut> = cut_points(rep.requests, rep.chunks, s.inside).collect();
    for (n, cut) in cuts.iter().enumerate() {
        progress(n, cuts.len());
        if !run.cut(*cut, &mut rep) {
            break;
        }
    }
    rep.violations.sort();
    rep.violations.dedup();
    rep
}
