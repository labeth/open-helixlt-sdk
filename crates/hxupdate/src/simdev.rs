// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The reference unit behind its message pipe: what arrives on bulk OUT 0x01 and leaves on
//! bulk IN 0x81 (spec 08 §6, §7.2).

use std::collections::BTreeMap;

use crate::pipe::{self, Message, Stream, StreamGuesses, BULK_HS, T_OPEN};
use crate::proto::{self, Decoded, Request};
use crate::unit::Unit;

/// Window the unit's service stream advertises (spec 08 §7.7).
pub const SERVICE_WINDOW: u16 = 0x100;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// Waiting for the frame that selects a service.
    Select,
    /// Selected the update service; waiting for the handler frame.
    Handler,
    /// Raw update protocol.
    Raw,
    /// The rescue image's diagnostics.
    Diagnostics,
    Done,
}

impl Phase {
    /// An update session is there.
    // TRLC-LINKS: REQ-SDK-513
    fn in_session(&self) -> bool {
        matches!(self, Phase::Handler | Phase::Raw)
    }
}

#[derive(Debug)]
struct Conn {
    stream: Stream,
    phase: Phase,
    buf: Vec<u8>,
}

/// Unit + pipe. Feed it OUT transfers, collect IN transfers.
#[derive(Debug)]
pub struct SimDevice {
    pub unit: Unit,
    pub g: proto::Guesses,
    conns: BTreeMap<u16, Conn>,
    next_port: u8,
    out: Vec<Message>,
    /// Protocol problems seen on the device side (malformed input).
    pub errors: Vec<String>,
    /// Another computer's update stream is in use: the rescue image refuses a second one.
    pub in_use: bool,
}

impl SimDevice {
    // TRLC-LINKS: REQ-SDK-513
    pub fn new(unit: Unit) -> Self {
        Self {
            unit,
            g: proto::Guesses::default(),
            conns: BTreeMap::new(),
            next_port: 0x80,
            out: Vec::new(),
            errors: Vec::new(),
            in_use: false,
        }
    }

    /// The unit lost power or reset: all pipe state goes.
    // TRLC-LINKS: REQ-SDK-513
    pub fn reset_link(&mut self) {
        self.conns.clear();
        self.unit.usb_reset();
        self.out.clear();
        self.next_port = 0x80;
    }

    /// The unit is on and its USB device attached. After cmd 10 the reply still goes out,
    /// then the chip resets (`transmit`).
    // TRLC-LINKS: REQ-SDK-513
    pub fn powered(&self) -> bool {
        !self.unit.powered_off
    }

    // TRLC-LINKS: REQ-SDK-513
    pub fn receive(&mut self, transfer: &[u8]) {
        if !self.powered() {
            return;
        }
        let (msgs, err) = pipe::split(transfer);
        if let Some(e) = err {
            self.errors.push(format!("{e:?}"));
        }
        for m in msgs {
            self.deliver(m);
        }
        self.run_services();
    }

    // TRLC-LINKS: REQ-SDK-513
    fn deliver(&mut self, m: Message) {
        if let Some(c) = self.conns.get_mut(&m.dst) {
            c.stream.on_message(&m);
            return;
        }
        let first = match m.dst {
            d if d == self.g.service_port => Some(Phase::Select),
            crate::diag::PORT if self.unit.serves_rescue() => Some(Phase::Diagnostics),
            _ => None,
        };
        let Some(first) = first.filter(|_| m.mtype == T_OPEN) else {
            self.errors
                .push(format!("no route for port {:#06x}", m.dst));
            return;
        };
        if m.src >> 8 != crate::client::HOST_NODE {
            // an open from another node is not from the USB host: not answered over USB
            self.errors.push(format!(
                "open from port {:#06x}: not the USB host's node",
                m.src
            ));
            return;
        }
        self.open(&m, first);
    }

    /// The USB host opens a stream, which starts in `phase`.
    // TRLC-LINKS: REQ-SDK-513
    fn open(&mut self, m: &Message, phase: Phase) {
        if self.next_port > 0xEE {
            self.errors.push("no free port".into());
            return;
        }
        let local = u16::from(self.next_port);
        self.next_port = self.next_port.saturating_add(1);
        let g = StreamGuesses {
            window: SERVICE_WINDOW,
            ..Default::default()
        };
        match Stream::accept(local, m, g) {
            Some(s) => {
                self.conns.insert(
                    local,
                    Conn {
                        stream: s,
                        phase,
                        buf: Vec::new(),
                    },
                );
            }
            None => self.errors.push("bad open".into()),
        }
    }

    // TRLC-LINKS: REQ-SDK-513
    fn run_services(&mut self) {
        let ports: Vec<u16> = self.conns.keys().copied().collect();
        for p in ports {
            let mut c = self.conns.remove(&p).unwrap();
            c.buf.extend(c.stream.read());
            let before = c.phase.in_session();
            self.serve(&mut c);
            self.out.extend(c.stream.pump());
            if before && !(c.phase.in_session() && c.stream.is_live()) {
                self.unit.end_session();
            }
            if c.stream.is_live() {
                self.conns.insert(p, c);
            }
            if !self.powered() {
                self.reset_link();
                return;
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-513
    fn serve(&mut self, c: &mut Conn) {
        while self.serve_step(c) {}
    }

    /// Handle what the connection's buffer holds next; false when it needs more data or is
    /// done.
    // TRLC-LINKS: REQ-SDK-513
    fn serve_step(&mut self, c: &mut Conn) -> bool {
        match c.phase {
            Phase::Select | Phase::Handler => self.serve_frame(c),
            Phase::Raw if self.wrong_chunk_ahead(c) => self.serve_wrong_chunk(c),
            Phase::Raw => self.serve_raw(c),
            Phase::Diagnostics => self.serve_diagnostics(c),
            Phase::Done => {
                c.buf.clear();
                false
            }
        }
    }

    /// One request to the rescue image's diagnostics: which build, or the unlock.
    // TRLC-LINKS: REQ-SDK-513
    fn serve_diagnostics(&mut self, c: &mut Conn) -> bool {
        let Some(q) = c.buf.first_chunk::<20>().copied() else {
            return false;
        };
        c.buf.drain(..q.len());
        let (reply, unlock) = crate::diag::reference_reply(&q, self.unit.programs());
        self.unit.unlock_waiting |= unlock;
        c.stream.write(&reply);
        true
    }

    /// One service-selection frame (phases `Select` and `Handler`).
    // TRLC-LINKS: REQ-SDK-513
    fn serve_frame(&mut self, c: &mut Conn) -> bool {
        let Some((ty, _svc, body, used)) = proto::parse_frame(&c.buf) else {
            return false;
        };
        c.buf.drain(..used);
        if c.phase == Phase::Select {
            self.select_service(c, &body);
        } else {
            Self::handler_frame(c, ty, &body);
        }
        true
    }

    // TRLC-LINKS: REQ-SDK-513
    fn select_service(&mut self, c: &mut Conn, body: &[u8]) {
        if self.in_use {
            c.stream.write(&proto::select_frame(3, 0, &[0xff]));
            c.phase = Phase::Done;
            c.stream.close();
        } else if body.first() == Some(&proto::SERVICE_UPDATE) {
            self.unit.begin_session();
            c.phase = Phase::Handler;
        } else {
            self.errors
                .push(format!("service {:?} not modelled", body.first()));
            c.phase = Phase::Done;
            c.stream.close();
        }
    }

    // TRLC-LINKS: REQ-SDK-513
    fn handler_frame(c: &mut Conn, ty: u16, body: &[u8]) {
        match ty {
            2 => c.stream.write(&proto::select_frame(0, 3, body)),
            3 => c.stream.write(&proto::select_frame(3, 3, &[0xff])),
            _ => {
                let echo: Vec<u8> = body.iter().take(2).copied().collect();
                c.stream.write(&proto::select_frame(0, 3, &echo));
                c.phase = Phase::Raw;
            }
        }
    }

    /// Spec 08 §7.4: a chunk with a wrong number (or with no partition open) is answered
    /// after its first four words; the rest stays in the stream.
    // TRLC-LINKS: REQ-SDK-513
    fn wrong_chunk_ahead(&self, c: &Conn) -> bool {
        if c.buf.len() < 16 || c.buf[3] != proto::CMD_CHUNK {
            return false;
        }
        self.unit.expected_chunk() != Some(u32::from_le_bytes(c.buf[4..8].try_into().unwrap()))
    }

    // Spec 08 §7.4
    // TRLC-LINKS: REQ-SDK-513
    fn serve_wrong_chunk(&mut self, c: &mut Conn) -> bool {
        let w = |i: usize| u32::from_le_bytes(c.buf[4 * i..4 * i + 4].try_into().unwrap());
        let q = Request::Chunk {
            number: w(1),
            fletcher: hxpkg::checksum::Fletcher { a: w(2), b: w(3) },
            words: Vec::new(),
        };
        c.buf.drain(..16);
        self.answer(c, &q)
    }

    /// One raw update request.
    // TRLC-LINKS: REQ-SDK-513
    fn serve_raw(&mut self, c: &mut Conn) -> bool {
        match Request::decode(&c.buf) {
            Decoded::Need => false,
            Decoded::TooLong(cmd, n) => {
                self.errors.push(format!(
                    "cmd {cmd} with {n} words: beyond the receive buffer"
                ));
                self.unit
                    .violations
                    .push(format!("cmd {cmd} length {n} beyond the receive buffer"));
                c.phase = Phase::Done;
                c.stream.close();
                false
            }
            Decoded::Got(q, used) => {
                c.buf.drain(..used);
                self.answer(c, &q)
            }
        }
    }

    /// The unit handles `q`; its reply goes out. False when the unit ended the session.
    // TRLC-LINKS: REQ-SDK-513
    fn answer(&mut self, c: &mut Conn, q: &Request) -> bool {
        let r = self.unit.handle(q);
        if let Some(rep) = r.reply {
            c.stream.write(&rep.encode());
        }
        if r.end {
            c.phase = Phase::Done;
            c.stream.close();
            return false;
        }
        true
    }

    /// `n` extra acknowledgement-only segments on every open stream (the firmware acknowledges
    /// again as it consumes data; test doubles only).
    // TRLC-LINKS: REQ-SDK-513
    pub fn extra_acks(&mut self, n: usize) {
        for c in self.conns.values_mut() {
            for _ in 0..n {
                c.stream.send_ack();
            }
        }
    }

    /// As [`transmit`](Self::transmit), one transfer per message (the unit's firmware sends each
    /// message in its own transfer).
    // TRLC-LINKS: REQ-SDK-513
    pub fn transmit_each(&mut self) -> Vec<Vec<u8>> {
        if !self.powered() {
            self.reset_link();
            return Vec::new();
        }
        for c in self.conns.values_mut() {
            self.out.extend(c.stream.pump());
        }
        let m = std::mem::take(&mut self.out);
        let t: Vec<Vec<u8>> = m
            .iter()
            .flat_map(|x| pipe::pack(std::slice::from_ref(x), BULK_HS))
            .collect();
        if self.unit.reset_requested {
            self.unit.powered_off = true;
            self.reset_link();
        }
        t
    }

    /// Transfers ready on bulk IN.
    // TRLC-LINKS: REQ-SDK-513
    pub fn transmit(&mut self) -> Vec<Vec<u8>> {
        if !self.powered() {
            self.reset_link();
            return Vec::new();
        }
        for c in self.conns.values_mut() {
            self.out.extend(c.stream.pump());
        }
        let m = std::mem::take(&mut self.out);
        let t = pipe::pack(&m, BULK_HS);
        if self.unit.reset_requested {
            // Chip reset after the cmd 10 reply (spec 08 §7.4): off the bus until `boot`.
            self.unit.powered_off = true;
            self.reset_link();
        }
        t
    }
}
