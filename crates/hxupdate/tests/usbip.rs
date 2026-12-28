// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The client through the simulator's USB stack: USB/IP over TCP, the bus-level host model,
//! and the reference unit on interface 0. Power cuts drop the device off the bus.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::channel;
use std::time::Duration;

use hxupdate::client::{self, Access, HostRecords, Log, Options, Session, SessionOpts};
use hxupdate::proto::Guesses;
use hxupdate::simdev::SimDevice;
use hxupdate::simserve::{RefServer, BUSID};
use hxupdate::sweep::holds;
use hxupdate::testpkg::synth_package;
use hxupdate::transport::{Target, Transport, TransportError};
use hxupdate::unit::{Boot, Cut, LoaderPolicy, Unit};
use hxupdate::usbip_transport::UsbIpTransport;
use usbip::proto::{DeviceRecord, SPEED_HIGH};

/// Ids the loopback server presents (generic test ids, not the unit's).
const TEST_VID: u16 = 0x1209;
const TEST_PID: u16 = 0x0001;

fn with_timeout<F: FnOnce() + Send + 'static>(secs: u64, f: F) {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        f();
        let _ = tx.send(());
    });
    match rx.recv_timeout(Duration::from_secs(secs)) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("test thread panicked"),
        Err(_) => panic!("timed out after {secs} s"),
    }
}

/// A USB/IP server that lets one client import a device with this path, and what the client
/// sent after the import.
fn foreign_server(path: &str) -> (String, std::thread::JoinHandle<Vec<u8>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let record = DeviceRecord {
        path: path.into(),
        busid: BUSID.into(),
        busnum: 1,
        devnum: 2,
        speed: SPEED_HIGH,
        vid: TEST_VID,
        pid: TEST_PID,
        bcd_device: 0,
        class: 0,
        subclass: 0,
        protocol: 0,
        config_value: 1,
        num_configs: 1,
        interfaces: Vec::new(),
    };
    let served = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        s.read_exact(&mut [0u8; 40]).unwrap();
        s.write_all(&[1, 0x11, 0, 3, 0, 0, 0, 0]).unwrap();
        s.write_all(&record.encode()).unwrap();
        let mut after = Vec::new();
        s.read_to_end(&mut after).unwrap();
        after
    });
    (addr, served)
}

// TRLC-LINKS: REQ-SDK-050, REQ-SDK-051
#[test]
fn a_real_unit_behind_usbip_is_refused() {
    with_timeout(60, || {
        let (addr, served) = foreign_server("/sys/devices/pci0000:00/0000:00:14.0/usb1/1-1");
        let e = UsbIpTransport::connect(&addr, BUSID).err().unwrap();
        assert!(e.to_string().contains("simulator only"), "{e}");
        assert!(served.join().unwrap().is_empty(), "nothing sent to it");
    });
}

fn server() -> RefServer {
    let mut u = Unit::new(LoaderPolicy::FallbackHeader);
    u.install(&synth_package(0x0380_0000, 7));
    RefServer::start(SimDevice::new(u), TEST_VID, TEST_PID).unwrap()
}

fn update(srv: &RefServer, pkg: &hxpkg::Package) -> Result<client::Written, client::Error> {
    let mut t = UsbIpTransport::connect(&srv.addr, BUSID)?;
    assert_eq!(t.target(), Target::Simulator);
    assert_eq!(t.ids(), (TEST_VID, TEST_PID));
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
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
            host: HostRecords::Write,
            rescue_unit: false,
            record0_first: false,
        },
    )
}

// TRLC-LINKS: REQ-SDK-050, REQ-SDK-513
#[test]
fn full_update_over_usbip() {
    with_timeout(120, || {
        let srv = server();
        let pkg = synth_package(0x0381_0000, 7);
        let w = update(&srv, &pkg).unwrap();
        assert_eq!(w.records.len(), 16);
        assert_eq!(srv.reboot().unwrap(), Boot::Normal { host: 0 });
        assert!(holds(&srv.dev.lock().unwrap().unit, &pkg));
    });
}

// TRLC-LINKS: REQ-SDK-512
#[test]
fn power_cuts_over_usbip_recover() {
    with_timeout(300, || {
        let srv = server();
        let pkg = synth_package(0x0381_0000, 7);
        // Inside a data record, inside record 1, inside record 0, and before the final cmd 9.
        let total = {
            let d = synth_package(0x0381_0000, 7);
            d.archive
                .records
                .iter()
                .map(|r| hxupdate::proto::chunks(r, Guesses::default().chunk_words).len() as u64)
                .sum::<u64>()
        };
        for cut in [
            Cut::InsideChunk(3, 600),
            Cut::InsideChunk(total - 4, 100),
            Cut::InsideChunk(total - 1, 2000),
        ] {
            srv.dev.lock().unwrap().unit.cut = Some(cut);
            let r = update(&srv, &pkg);
            assert!(
                matches!(
                    r,
                    Err(client::Error::Transport(TransportError::Disconnected))
                        | Err(client::Error::Transport(TransportError::Other(_)))
                ),
                "{cut:?}: {r:?}"
            );
            let b = srv.reboot().unwrap();
            assert!(matches!(b, Boot::UpdateMode { .. }), "{cut:?}: {b:?}");
            update(&srv, &pkg).unwrap();
            assert_eq!(srv.reboot().unwrap(), Boot::Normal { host: 0 }, "{cut:?}");
            assert!(holds(&srv.dev.lock().unwrap().unit, &pkg));
        }
    });
}

// TRLC-LINKS: REQ-SDK-512, REQ-SDK-052
#[test]
fn sweep_over_usbip_every_chunk() {
    with_timeout(3600, || {
        let srv = server();
        let base = synth_package(0x0380_0000, 7);
        let pkg = synth_package(0x0381_0000, 7);
        // 1024-word chunks: more cut points inside chunks than the 4096-word default
        let dense = Guesses {
            chunk_words: 1024,
            ..Guesses::default()
        };
        let plan = hxupdate::sweep::Sweep {
            baseline: &base,
            pkg: &pkg,
            loader: LoaderPolicy::FallbackHeader,
            client: hxupdate::sweep::Client {
                g: &dense,
                send_host: true,
            },
            rescue: false,
            inside: 1500,
        };
        let rep = hxupdate::sweep::sweep_usbip(&srv, &plan, |_, _| {});
        assert!(rep.chunks > 30);
        assert_eq!(rep.results.len() as u64, rep.requests + rep.chunks);
        assert!(
            rep.ok(),
            "bricks {:?} failures {:?} violations {:?}",
            rep.bricks(),
            rep.failures(),
            rep.violations
        );
    });
}

/// A unit behind USB/IP that never answers (the reference unit with its service on another
/// port ignores the open): the device NAKs every IN transfer, and the client still gives up
/// after its wall-clock reply timeout instead of waiting for an IN completion forever.
// TRLC-LINKS: REQ-SDK-504
#[test]
fn a_silent_unit_over_usbip_times_out() {
    with_timeout(120, || {
        let mut u = Unit::new(LoaderPolicy::FallbackHeader);
        u.install(&synth_package(0x0380_0000, 7));
        let mut d = SimDevice::new(u);
        d.g.service_port = 0x0001;
        let srv = RefServer::start(d, TEST_VID, TEST_PID).unwrap();
        let mut t = UsbIpTransport::connect(&srv.addr, BUSID).unwrap();
        t.reply_timeout = Duration::from_secs(1);
        t.busy_wait = Duration::from_millis(500);
        let t0 = std::time::Instant::now();
        let r = Session::connect(
            &mut t,
            Guesses::default(),
            SessionOpts {
                access: Access::ReadOnly,
                log: Log::default(),
            },
        )
        .map(|_| ());
        let el = t0.elapsed();
        assert!(
            matches!(&r, Err(client::Error::NoReply(m)) if m.contains("within 1 s")),
            "{r:?}"
        );
        assert!(
            el >= Duration::from_secs(1) && el < Duration::from_secs(15),
            "{el:?}"
        );
    });
}
