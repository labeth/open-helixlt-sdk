// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Bulk transport for interface 0: in-process reference unit, USB/IP simulator, or a real
//! USB device (only through `usb::open_device`, gated by the CLI's safety checks).

use std::fmt;
use std::time::Duration;

use crate::simdev::SimDevice;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// The device went away (power cut, reset, unplug).
    Disconnected,
    /// No data within the timeout.
    Timeout,
    Other(String),
}

impl fmt::Display for TransportError {
    // TRLC-LINKS: REQ-SDK-504
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::Disconnected => write!(f, "device disconnected"),
            TransportError::Timeout => write!(f, "timeout"),
            TransportError::Other(s) => write!(f, "{s}"),
        }
    }
}

/// What kind of target a transport reaches (the safety gates depend on it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The in-process reference unit.
    Model,
    /// The simulator over USB/IP.
    Simulator,
    /// A physical unit.
    Device,
}

/// Bulk OUT 0x01 / bulk IN 0x81 of interface 0.
pub trait Transport {
    fn target(&self) -> Target;
    /// The client may send commands that write. A device's transport may only with the write
    /// authorization of [`crate::gate`], which nobody gets without the full warning.
    // TRLC-LINKS: REQ-SDK-051
    fn may_write(&self) -> bool {
        self.target() != Target::Device
    }
    /// One bulk OUT transfer (≤ 512 bytes).
    fn send(&mut self, transfer: &[u8]) -> Result<(), TransportError>;
    /// One bulk IN transfer, or `Ok(None)` if nothing arrived within the transport's poll time.
    /// Returns within a bounded wall-clock time also when the device NAKs every IN transfer.
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError>;
    /// Wall-clock time the client waits for an answer to a request before it closes the stream
    /// and gives up (`client::Session::reply_timeout` starts from this).
    // TRLC-LINKS: REQ-SDK-504
    fn reply_timeout(&self) -> Duration {
        default_reply_timeout(self.target())
    }
    /// How much slower than a unit the target runs in wall-clock time; scales the reply
    /// time the client allows for commands whose work grows with the data
    /// (`client::Session::us_per_byte`).
    // TRLC-LINKS: REQ-SDK-504
    fn slowdown(&self) -> f64 {
        default_slowdown(self.target())
    }
}

/// Default [`Transport::slowdown`]: 1 for a unit and the in-process model, 100 for the
/// simulator (a full update in the reference timing mode took about 36 times as long as on a
/// unit).
// TRLC-LINKS: REQ-SDK-504
pub fn default_slowdown(t: Target) -> f64 {
    match t {
        Target::Simulator => 100.0,
        Target::Device | Target::Model => 1.0,
    }
}

/// Default wall-clock reply timeout per target, for requests whose work does not grow with
/// the data (those that do get more, `client::Session::reply_timeout_for`). On a unit those
/// answer within 0.4 s, measured on one unit in updates by the maker's program (begin 0.34 s, chunk
/// 0.13 s, the rest a few ms); 30 s leaves a wide margin. The simulator runs much
/// slower than real time in its reference timing mode (`--exact`), so its default is 30 min;
/// the in-process model answers at once.
// TRLC-LINKS: REQ-SDK-504
pub fn default_reply_timeout(t: Target) -> Duration {
    match t {
        Target::Device => Duration::from_secs(30),
        Target::Simulator => Duration::from_secs(30 * 60),
        Target::Model => Duration::from_secs(60),
    }
}

/// The reference unit in the same process.
pub struct Loopback {
    pub dev: SimDevice,
    inbox: std::collections::VecDeque<Vec<u8>>,
    /// Every transfer in both directions (`true` = OUT), for fuzz tests and logs.
    pub trace: Vec<(bool, Vec<u8>)>,
    pub keep_trace: bool,
}

impl Loopback {
    // TRLC-LINKS: REQ-SDK-513
    pub fn new(dev: SimDevice) -> Self {
        Self {
            dev,
            inbox: Default::default(),
            trace: Vec::new(),
            keep_trace: false,
        }
    }
}

impl Transport for Loopback {
    // TRLC-LINKS: REQ-SDK-050
    fn target(&self) -> Target {
        Target::Model
    }

    // TRLC-LINKS: REQ-SDK-513
    fn send(&mut self, t: &[u8]) -> Result<(), TransportError> {
        if !self.dev.powered() {
            return Err(TransportError::Disconnected);
        }
        if self.keep_trace {
            self.trace.push((true, t.to_vec()));
        }
        self.dev.receive(t);
        Ok(())
    }

    // TRLC-LINKS: REQ-SDK-513
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        if self.inbox.is_empty() {
            if !self.dev.powered() {
                return Err(TransportError::Disconnected);
            }
            self.inbox.extend(self.dev.transmit());
        }
        let r = self.inbox.pop_front();
        if let (true, Some(t)) = (self.keep_trace, &r) {
            self.trace.push((false, t.clone()));
        }
        Ok(r)
    }
}

/// A slow host in front of the reference unit, to size the IN queue (`IN_QUEUE`).
///
/// - The client keeps `depth` bulk IN transfers queued; it refills the queue only when it reads
///   (`recv`), never during a run of OUT transfers (`send`), as the USB/IP and nusb transports
///   do.
/// - Each OUT transfer makes the unit answer as the reference unit does, plus `extra_acks`
///   acknowledgement-only segments (the firmware acknowledging again as it consumes data while
///   a long OUT is NAKed, or while the host is slow), one transfer per message.
/// - A unit transfer completes a queued IN if there is one; otherwise it waits in the unit's
///   transmit buffer, where a newer transfer replaces an unread acknowledgement-only one (a
///   pessimistic device: the gaps first seen with firmware 3.80 were a simulator artefact,
///   PROTOCOL.md §2a): the client then sees a sequence gap.
pub struct SlowHost {
    pub dev: SimDevice,
    pub depth: usize,
    pub extra_acks: usize,
    queued: usize,
    done: std::collections::VecDeque<Vec<u8>>,
    held: std::collections::VecDeque<Vec<u8>>,
    /// Unread acknowledgement-only transfers the unit replaced.
    pub replaced: usize,
}

impl fmt::Debug for SlowHost {
    // TRLC-LINKS: REQ-SDK-500
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlowHost")
            .field("depth", &self.depth)
            .field("extra_acks", &self.extra_acks)
            .field("replaced", &self.replaced)
            .finish_non_exhaustive()
    }
}

impl SlowHost {
    // TRLC-LINKS: REQ-SDK-500
    pub fn new(dev: SimDevice, depth: usize, extra_acks: usize) -> Self {
        Self {
            dev,
            depth,
            extra_acks,
            queued: depth,
            done: Default::default(),
            held: Default::default(),
            replaced: 0,
        }
    }

    // TRLC-LINKS: REQ-SDK-500
    fn ack_only(t: &[u8]) -> bool {
        let (m, _) = crate::pipe::split(t);
        matches!(m.as_slice(), [x] if x.mtype == crate::pipe::T_SEGMENT && x.body.len() == 8)
    }

    // TRLC-LINKS: REQ-SDK-500
    fn unit_sends(&mut self, ts: Vec<Vec<u8>>) {
        for t in ts {
            self.unit_send(t);
        }
    }

    // TRLC-LINKS: REQ-SDK-500
    fn unit_send(&mut self, t: Vec<u8>) {
        if self.held.is_empty() && self.queued > 0 {
            self.queued = self.queued.saturating_sub(1);
            self.done.push_back(t);
            return;
        }
        if self.held.back().is_some_and(|h| Self::ack_only(h)) {
            self.held.pop_back();
            self.replaced = self.replaced.saturating_add(1);
        }
        self.held.push_back(t);
    }
}

impl Transport for SlowHost {
    // TRLC-LINKS: REQ-SDK-050
    fn target(&self) -> Target {
        Target::Model
    }

    // TRLC-LINKS: REQ-SDK-500
    fn send(&mut self, t: &[u8]) -> Result<(), TransportError> {
        if !self.dev.powered() {
            return Err(TransportError::Disconnected);
        }
        self.dev.receive(t);
        self.dev.extra_acks(self.extra_acks);
        let out = self.dev.transmit_each();
        self.unit_sends(out);
        Ok(())
    }

    // TRLC-LINKS: REQ-SDK-500
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        // the client refills its queue, then the host polls
        self.queued = self.depth.saturating_sub(self.done.len());
        while self.queued > 0 {
            let Some(h) = self.held.pop_front() else {
                break;
            };
            self.queued = self.queued.saturating_sub(1);
            self.done.push_back(h);
        }
        if self.done.is_empty() {
            if !self.dev.powered() {
                return Err(TransportError::Disconnected);
            }
            let out = self.dev.transmit_each();
            self.unit_sends(out);
        }
        Ok(self.done.pop_front())
    }
}
