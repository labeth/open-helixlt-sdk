// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The simulator over USB/IP (userspace client, no kernel driver): bulk 0x01 / 0x81 of the
//! exported unit.

use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use usbip::client::Client;
use usbip::server::ExportConfig;

use crate::transport::{Target, Transport, TransportError};

/// Bulk pipe of interface 0 on a USB/IP-exported simulated unit.
///
/// [`IN_QUEUE`] bulk IN transfers are kept queued at all times, also while an OUT transfer is
/// in progress, as host drivers do: the host then polls IN in every slot, and the unit's
/// replies and acknowledgements are read as soon as it has them. (The sequence gaps that led
/// to this were a simulator USB model artefact, fixed since; PROTOCOL.md §2a. The
/// queue stays: it is what real host drivers do.)
///
/// The USB/IP client blocks until a transfer completes, and a device that NAKs every IN never
/// completes one. So the client runs on a worker thread, and [`Transport::recv`] returns
/// `Ok(None)` after [`poll`](Self::poll) while the worker still waits (the IN stays queued
/// and is read by a later call). The worker serves one call at a time, so a `send` while it
/// still waits for such an IN (the client only sends then after a reply timeout, to close)
/// waits at most [`busy_wait`](Self::busy_wait); the OUT itself at most
/// [`reply_timeout`](Self::reply_timeout).
pub struct UsbIpTransport {
    cmd: Sender<Cmd>,
    res: Receiver<Res>,
    /// The worker is still on a command whose result was not read yet.
    busy: bool,
    /// IN data that completed while a send waited for the worker.
    stash: VecDeque<Vec<u8>>,
    ids: (u16, u16),
    /// Longest a `recv` waits for an IN completion.
    pub poll: Duration,
    /// Longest a `send` waits for a worker still waiting for an IN.
    pub busy_wait: Duration,
    /// Longest an OUT may take; also the client's reply timeout ([`Transport::reply_timeout`]).
    pub reply_timeout: Duration,
}

/// Bulk IN transfers kept queued. Sizing (`tests/model.rs`, slow host against the reference
/// unit that drops unread acknowledgements): with e extra acknowledgements per OUT the smallest
/// gap-free depth is 2e+1 (1, 3, 5, 7 for e = 0..3). 16 is over twice the depth for e = 3.
pub const IN_QUEUE: usize = 16;

/// IN transfer length requested per poll (one high-speed packet multiple).
const IN_LEN: u32 = 512;

enum Cmd {
    Send(Vec<u8>),
    Recv,
}

type Res = Result<Option<Vec<u8>>, TransportError>;

/// The worker side: owns the USB/IP client and the queued IN transfers.
struct Worker {
    c: Client,
    pending_in: VecDeque<u32>,
}

impl Worker {
    /// Queue IN transfers up to [`IN_QUEUE`]; returns the oldest.
    // TRLC-LINKS: REQ-SDK-500
    fn ensure_in(&mut self) -> Result<u32, TransportError> {
        while self.pending_in.len() < IN_QUEUE {
            let s = self
                .c
                .submit(usbip::client::Transfer {
                    ep: 0x81 & 0x0F,
                    dir_in: true,
                    flags: 0,
                    length: IN_LEN,
                    setup: [0; 8],
                    data: &[],
                    iso: &[],
                })
                .map_err(io)?;
            self.pending_in.push_back(s);
        }
        self.pending_in
            .front()
            .copied()
            .ok_or_else(|| TransportError::Other("no IN transfer queued".into()))
    }

    // TRLC-LINKS: REQ-SDK-500
    fn send(&mut self, t: &[u8]) -> Result<(), TransportError> {
        // INs stay queued while this OUT runs; their completions are kept for `recv`.
        self.ensure_in()?;
        let r = self.c.bulk_out(0x01, t).map_err(io)?;
        urb(r.status)
    }

    // TRLC-LINKS: REQ-SDK-500
    fn recv(&mut self) -> Res {
        let s = self.ensure_in()?;
        let r = self.c.wait(s).map_err(io)?;
        self.pending_in.pop_front();
        urb(r.status)?;
        // refill at once, so the host keeps polling
        self.ensure_in()?;
        Ok(if r.data.is_empty() {
            None
        } else {
            Some(r.data)
        })
    }

    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-504
    fn run(mut self, cmd: Receiver<Cmd>, res: Sender<Res>) {
        while let Ok(c) = cmd.recv() {
            let r = match c {
                Cmd::Send(t) => self.send(&t).map(|()| None),
                Cmd::Recv => self.recv(),
            };
            if res.send(r).is_err() {
                break;
            }
        }
    }
}

impl UsbIpTransport {
    /// Import `busid`. Only a simulated unit: a real one behind a USB/IP server is refused, as
    /// the gate, its warning and its confirmation guard only units opened over USB.
    // TRLC-LINKS: REQ-SDK-050, REQ-SDK-051
    pub fn connect(addr: &str, busid: &str) -> Result<Self, TransportError> {
        let mut c = Client::import(addr, busid)
            .map_err(|e| TransportError::Other(format!("{addr} {busid}: {e}")))?;
        if c.device.path != ExportConfig::default().path {
            return Err(TransportError::Other(format!(
                "{addr} {busid}: `{}` is not the simulator's device; --usbip is for the \
                 simulator only",
                c.device.path
            )));
        }
        // SET_CONFIGURATION 1, as a host driver would before using interface 0 (USB 2.0 §9.4.7).
        let r = c.control_out((0x00, 9, 1, 0).into(), &[]).map_err(io)?;
        urb(r.status)?;
        let ids = (c.device.vid, c.device.pid);
        let (cmd, cmd_rx) = channel();
        let (res_tx, res) = channel();
        let w = Worker {
            c,
            pending_in: VecDeque::new(),
        };
        std::thread::Builder::new()
            .name("usbip-client".into())
            .spawn(move || w.run(cmd_rx, res_tx))
            .map_err(|e| TransportError::Other(format!("USB/IP worker: {e}")))?;
        Ok(Self {
            cmd,
            res,
            busy: false,
            stash: VecDeque::new(),
            ids,
            poll: Duration::from_millis(200),
            busy_wait: Duration::from_secs(5),
            reply_timeout: crate::transport::default_reply_timeout(Target::Simulator),
        })
    }

    /// Vendor and product id of the imported device.
    // TRLC-LINKS: REQ-SDK-050
    pub fn ids(&self) -> (u16, u16) {
        self.ids
    }

    /// Wait up to `limit` for the result of the worker's current command. `Ok(false)`: still
    /// waiting. IN data that arrives is kept for `recv`.
    // TRLC-LINKS: REQ-SDK-504
    fn settle(&mut self, limit: Duration) -> Result<bool, TransportError> {
        if !self.busy {
            return Ok(true);
        }
        match self.res.recv_timeout(limit) {
            Ok(r) => {
                self.busy = false;
                if let Some(d) = r? {
                    self.stash.push_back(d);
                }
                Ok(true)
            }
            Err(RecvTimeoutError::Timeout) => Ok(false),
            Err(RecvTimeoutError::Disconnected) => Err(TransportError::Disconnected),
        }
    }

    // TRLC-LINKS: REQ-SDK-500
    fn start(&mut self, c: Cmd) -> Result<(), TransportError> {
        self.cmd.send(c).map_err(|_| TransportError::Disconnected)?;
        self.busy = true;
        Ok(())
    }
}

// TRLC-LINKS: REQ-SDK-504, REQ-SDK-510
fn io(e: std::io::Error) -> TransportError {
    use std::io::ErrorKind::*;
    match e.kind() {
        UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe => {
            TransportError::Disconnected
        }
        TimedOut | WouldBlock => TransportError::Timeout,
        _ => TransportError::Other(e.to_string()),
    }
}

/// URB status the server returns when the device is gone (Linux -ESHUTDOWN / -ENODEV / -EPIPE
/// as USB/IP forwards them).
// TRLC-LINKS: REQ-SDK-510, REQ-SDK-512
fn urb(status: i32) -> Result<(), TransportError> {
    match status {
        0 => Ok(()),
        -108 | -19 | -71 => Err(TransportError::Disconnected),
        s => Err(TransportError::Other(format!("URB status {s}"))),
    }
}

impl Transport for UsbIpTransport {
    // TRLC-LINKS: REQ-SDK-050
    fn target(&self) -> Target {
        Target::Simulator
    }

    // TRLC-LINKS: REQ-SDK-504
    fn reply_timeout(&self) -> Duration {
        self.reply_timeout
    }

    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-504
    fn send(&mut self, t: &[u8]) -> Result<(), TransportError> {
        // the worker may still wait for an IN the device NAKs
        if !self.settle(self.busy_wait)? {
            return Err(TransportError::Timeout);
        }
        self.start(Cmd::Send(t.to_vec()))?;
        if !self.settle(self.reply_timeout)? {
            return Err(TransportError::Timeout);
        }
        Ok(())
    }

    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-504
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        if let Some(d) = self.stash.pop_front() {
            return Ok(Some(d));
        }
        if !self.busy {
            self.start(Cmd::Recv)?;
        }
        // On a timeout the IN stays queued in the worker and is read by a later call.
        self.settle(self.poll)?;
        Ok(self.stash.pop_front())
    }
}
