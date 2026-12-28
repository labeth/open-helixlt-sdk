// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Message pipe on USB interface 0 (spec 08 §6): transfer layer and the stream layer.
//!
//! Choices the spec leaves open are fields of [`StreamGuesses`]; `PROTOCOL.md` §3 lists them.

/// High-speed bulk transfer size on interface 0 (spec 08 §4).
pub const BULK_HS: usize = 512;
/// Largest transfer the client sends. A transfer of exactly one full packet (512 bytes) has no
/// short packet to end it, so without a zero-length packet it runs into the next one (USB 2.0
/// §5.8.3) and the unit receives more than the 512 bytes spec 08 §6.1 allows (seen in the
/// simulator: two messages merged into a 544-byte transfer). Keeping every transfer below
/// 512 bytes ends each one with a short packet.
pub const MAX_OUT_TRANSFER: usize = BULK_HS - 4;
/// Message header length (spec 08 §6.1).
pub const HDR: usize = 8;
/// `ver` field the device sends (spec 08 §6.1).
pub const VER: u32 = 2;

pub const T_SEGMENT: u8 = 1;
pub const T_OPEN: u8 = 2;

/// Stream flags (spec 08 §6.2): bit 0 open, bit 1 close, bits 2-3 data / acknowledgement.
pub const F_OPEN: u8 = 0x01;
pub const F_CLOSE: u8 = 0x02;
pub const F_DATA: u8 = 0x04;
pub const F_ACK: u8 = 0x08;
/// Keep-alive: a data-less segment with this flag is a probe from a peer whose stream was
/// opened with [`F_OPEN_KEEPALIVE`]; the other side answers each one with its own.
pub const F_KEEPALIVE: u8 = 0x10;
/// Open flag bit 5: keep-alive timing on this stream. The unit's firmware then probes every
/// 1 s and drops the stream silently (no close, a pending reply lost) after about 4 s without
/// a segment from the host (seen on one unit; the maker's update program answers each probe).
pub const F_OPEN_KEEPALIVE: u8 = 0x20;

/// One message on the pipe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub mtype: u8,
    pub ver: u8,
    pub src: u16,
    pub dst: u16,
    pub body: Vec<u8>,
}

impl Message {
    /// A message of type `mtype` from port `src` to port `dst`.
    // TRLC-LINKS: REQ-SDK-500
    pub fn new(mtype: u8, (src, dst): (u16, u16), body: Vec<u8>) -> Self {
        Self {
            mtype,
            ver: VER as u8,
            src,
            dst,
            body,
        }
    }

    /// Size on the wire: header + body padded to 4 bytes (spec 08 §6.1).
    // TRLC-LINKS: REQ-SDK-500
    pub fn wire_size(len: usize) -> usize {
        (len + 11) & !3
    }

    // TRLC-LINKS: REQ-SDK-500
    pub fn encode(&self, out: &mut Vec<u8>) {
        assert!(self.body.len() <= 0xffff && self.mtype < 16 && self.ver < 4);
        let w0 =
            (u32::from(self.mtype) << 28) | (u32::from(self.ver) << 26) | self.body.len() as u32;
        let w1 = (u32::from(self.dst) << 16) | u32::from(self.src);
        out.extend_from_slice(&w0.to_le_bytes());
        out.extend_from_slice(&w1.to_le_bytes());
        out.extend_from_slice(&self.body);
        out.resize(
            out.len() + Self::wire_size(self.body.len()) - HDR - self.body.len(),
            0,
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipeError {
    /// A message's padded size exceeds the rest of the transfer (spec 08 §6.1: reject).
    Overrun { at: usize },
    /// Reserved header bits set.
    Reserved { at: usize },
}

/// Split one transfer into messages. Stops when fewer than 8 bytes remain (spec 08 §6.1).
// TRLC-LINKS: REQ-SDK-500, REQ-SDK-501
pub fn split(buf: &[u8]) -> (Vec<Message>, Option<PipeError>) {
    let mut out = Vec::new();
    let mut o = 0;
    while buf.len() - o >= HDR {
        let w0 = u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
        let w1 = u32::from_le_bytes(buf[o + 4..o + 8].try_into().unwrap());
        let len = (w0 & 0xffff) as usize;
        let n = Message::wire_size(len);
        if n > buf.len() - o {
            return (out, Some(PipeError::Overrun { at: o }));
        }
        if (w0 >> 16) & 0x3ff != 0 {
            return (out, Some(PipeError::Reserved { at: o }));
        }
        out.push(Message {
            mtype: (w0 >> 28) as u8,
            ver: ((w0 >> 26) & 3) as u8,
            src: w1 as u16,
            dst: (w1 >> 16) as u16,
            body: buf[o + HDR..o + HDR + len].to_vec(),
        });
        o += n;
    }
    (out, None)
}

/// Pack messages greedily into transfers of at most `limit` bytes.
// TRLC-LINKS: REQ-SDK-500
pub fn pack(messages: &[Message], limit: usize) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for m in messages {
        let mut one = Vec::new();
        m.encode(&mut one);
        assert!(one.len() <= limit, "message larger than a transfer");
        if cur.len() + one.len() > limit {
            out.push(std::mem::take(&mut cur));
        }
        cur.extend_from_slice(&one);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Build the bulk OUT transfers for `messages`: the only way the client makes OUT transfers.
/// Invariant (checked, panics on violation): every transfer is non-empty, shorter than 512
/// bytes (so never a full packet or a multiple of one, USB 2.0 §5.8.3) and splits back into
/// exactly its messages. A message too large for one transfer is a bug and panics too.
// TRLC-LINKS: REQ-SDK-500
pub fn out_transfers(messages: &[Message]) -> Vec<Vec<u8>> {
    let t = pack(messages, MAX_OUT_TRANSFER);
    let mut back = Vec::new();
    for x in &t {
        assert!(
            !x.is_empty() && x.len() < BULK_HS && x.len() % BULK_HS != 0,
            "OUT transfer of {} bytes",
            x.len()
        );
        let (m, e) = split(x);
        assert!(e.is_none(), "OUT transfer does not split cleanly");
        back.extend(m);
    }
    assert!(
        back == messages,
        "OUT transfers do not carry the messages in order"
    );
    t
}

/// Choices in the stream layer that spec 08 §6.2 leaves open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamGuesses {
    /// Receive window this side advertises (the device's stream buffer is 512 bytes).
    pub window: u16,
    /// Initial value of the acknowledgement counter (observed 0x100 on the DSP link).
    pub ack_base: u32,
    /// Sequence number of the first message (the open); observed 1 on the DSP link.
    pub first_seq: u8,
    /// Most data bytes per segment.
    pub max_segment: usize,
    /// S flags of this side's open (`F_OPEN`; a host may add bit 5, keep-alive timing).
    pub open_flags: u8,
}

impl Default for StreamGuesses {
    // TRLC-LINKS: REQ-SDK-500
    fn default() -> Self {
        Self {
            window: 512,
            ack_base: 0x100,
            first_seq: 1,
            max_segment: MAX_OUT_TRANSFER - HDR - 8,
            open_flags: F_OPEN,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Opening,
    Open,
    Closed,
    Aborted,
}

/// One end of a stream (spec 08 §6.2), used by the client and by the reference unit.
// ENGMODEL-LINKS: IF-SDK-USB-UPDATE
#[derive(Clone, Debug)]
pub struct Stream {
    pub local: u16,
    pub remote: u16,
    pub g: StreamGuesses,
    pub state: State,
    pub peer_window: u16,
    /// The peer's acknowledgement base: S1 of its open. Each side counts the bytes it
    /// received from its own base (seen: 0x100 from one side, 0x200 from the other).
    peer_ack_base: Option<u32>,
    tx_seq: u8,
    rx_seq: Option<u8>,
    /// Body of the last message received, to recognise a repeat of it.
    last_rx: Vec<u8>,
    /// Repeats of the last message that were dropped.
    pub repeats: u32,
    /// Data bytes sent / acknowledged by the peer / received / acknowledged to the peer.
    sent: u32,
    peer_acked: u32,
    received: u32,
    acked_to_peer: u32,
    txbuf: Vec<u8>,
    rxbuf: Vec<u8>,
    want_close: bool,
    close_sent: bool,
    pub peer_closed: bool,
    /// The peer's open had [`F_OPEN_KEEPALIVE`].
    pub peer_keepalive: bool,
    /// Keep-alive probes answered (only with [`F_OPEN_KEEPALIVE`] in our open).
    pub keepalives_answered: u32,
    pub error: Option<String>,
    out: Vec<Message>,
}

impl Stream {
    // TRLC-LINKS: REQ-SDK-500
    fn blank(local: u16, remote: u16, g: StreamGuesses) -> Self {
        Self {
            local,
            remote,
            peer_window: 0,
            peer_ack_base: None,
            tx_seq: g.first_seq,
            rx_seq: None,
            last_rx: Vec::new(),
            repeats: 0,
            sent: 0,
            peer_acked: 0,
            received: 0,
            acked_to_peer: 0,
            txbuf: Vec::new(),
            rxbuf: Vec::new(),
            want_close: false,
            close_sent: false,
            peer_closed: false,
            peer_keepalive: false,
            keepalives_answered: 0,
            error: None,
            state: State::Opening,
            out: Vec::new(),
            g,
        }
    }

    /// Open a stream from `local` to `remote`: queues the type 2 message.
    // ENGMODEL-LINKS: SM-SDK-UPD-STREAM, STATE-SDK-UPD-STREAM-OPENING
    // TRLC-LINKS: REQ-SDK-500
    pub fn open(local: u16, remote: u16, g: StreamGuesses) -> Self {
        let mut s = Self::blank(local, remote, g);
        let flags = s.g.open_flags | F_OPEN;
        s.send(flags, &[], true);
        s
    }

    /// Accept an incoming open on a listening port; replies with a type 2 (open + ack).
    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-513
    pub fn accept(local: u16, open: &Message, g: StreamGuesses) -> Option<Self> {
        if open.mtype != T_OPEN || open.body.len() < 12 || open.body[7] & F_OPEN == 0 {
            return None;
        }
        let mut s = Self::blank(local, open.src, g);
        s.on_message(open);
        if s.state == State::Aborted {
            return None;
        }
        s.state = State::Open;
        s.send(F_OPEN | F_ACK, &[], true);
        Some(s)
    }

    // TRLC-LINKS: REQ-SDK-500
    fn send(&mut self, flags: u8, data: &[u8], open: bool) {
        let mut body = Vec::with_capacity(12 + data.len());
        // W: bits 31-16 our window, bits 7-0 the relay count, 0 from the opener (spec 08 §6.2).
        if open {
            body.extend_from_slice(&(u32::from(self.g.window) << 16).to_le_bytes());
        }
        let s0 = (u32::from(flags) << 24) | (u32::from(self.tx_seq) << 8);
        body.extend_from_slice(&s0.to_le_bytes());
        body.extend_from_slice(&(self.g.ack_base.wrapping_add(self.received)).to_le_bytes());
        body.extend_from_slice(data);
        self.tx_seq = self.tx_seq.wrapping_add(1);
        if flags & F_ACK != 0 || open {
            self.acked_to_peer = self.received;
        }
        self.out.push(Message::new(
            if open { T_OPEN } else { T_SEGMENT },
            (self.local, self.remote),
            body,
        ));
    }

    // TRLC-LINKS: REQ-SDK-500
    pub fn write(&mut self, data: &[u8]) {
        self.txbuf.extend_from_slice(data);
    }

    // TRLC-LINKS: REQ-SDK-500
    pub fn close(&mut self) {
        self.want_close = true;
    }

    /// Close at once, without waiting for the peer to acknowledge our data: unsent data is
    /// dropped and the CLOSE goes out with the next pump. For a peer that stopped answering
    /// (the client's reply timeout); the stream reaches `Closed` if the peer answers.
    // ENGMODEL-LINKS: TR-SDK-UPD-STREAM-CLOSE-NOW, EVT-SDK-UPD-CLOSE-NOW
    // TRLC-LINKS: REQ-SDK-504
    pub fn close_now(&mut self) {
        if self.is_live() && !self.close_sent {
            self.txbuf.clear();
            self.want_close = true;
            self.send(F_CLOSE, &[], false);
            self.close_sent = true;
        }
    }

    /// Bytes waiting to be sent (window closed or not yet pumped).
    // TRLC-LINKS: REQ-SDK-500
    pub fn pending(&self) -> usize {
        self.txbuf.len()
    }

    // TRLC-LINKS: REQ-SDK-500
    pub fn read(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.rxbuf)
    }

    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-501
    pub fn is_live(&self) -> bool {
        matches!(self.state, State::Opening | State::Open)
    }

    /// An acknowledgement-only segment now (next sequence number), as the unit's firmware sends
    /// while it consumes received data (test doubles: [`crate::transport::SlowHost`]).
    // TRLC-LINKS: REQ-SDK-513
    pub fn send_ack(&mut self) {
        if self.state == State::Open {
            self.send(F_ACK, &[], false);
        }
    }

    /// A keep-alive probe now: a data-less [`F_KEEPALIVE`] segment (next sequence number,
    /// current acknowledgement word), as the unit's firmware sends on a keep-alive stream
    /// (test doubles).
    // TRLC-LINKS: REQ-SDK-513
    pub fn send_keepalive(&mut self) {
        if self.state == State::Open {
            self.send(F_KEEPALIVE, &[], false);
        }
    }

    /// Emit what the window allows, acknowledgements, and the close.
    // TRLC-LINKS: REQ-SDK-500
    pub fn pump(&mut self) -> Vec<Message> {
        if self.state == State::Open {
            self.pump_open();
        }
        std::mem::take(&mut self.out)
    }

    // ENGMODEL-LINKS: TR-SDK-UPD-STREAM-CLOSE, EVT-SDK-UPD-CLOSE-HANDSHAKE, STATE-SDK-UPD-STREAM-CLOSED
    // TRLC-LINKS: REQ-SDK-500
    fn pump_open(&mut self) {
        let sent_any = self.send_data();
        if !sent_any && self.received != self.acked_to_peer {
            self.send(F_ACK, &[], false);
        }
        if self.close_due() {
            // CLOSE without the ACK bit, as the host software the unit is known to answer
            self.send(F_CLOSE, &[], false);
            self.close_sent = true;
        }
        if self.close_sent && self.peer_closed {
            self.state = State::Closed;
        }
    }

    /// Send as much buffered data as the peer's window allows; whether any went out.
    // ENGMODEL-LINKS: TR-SDK-UPD-STREAM-SEND, EVT-SDK-UPD-SEND-DATA
    // TRLC-LINKS: REQ-SDK-500
    fn send_data(&mut self) -> bool {
        let mut sent_any = false;
        while !self.txbuf.is_empty() {
            let in_flight = self.sent - self.peer_acked;
            let room = u32::from(self.peer_window).saturating_sub(in_flight) as usize;
            let n = self.txbuf.len().min(room).min(self.g.max_segment);
            if n == 0 {
                break;
            }
            let chunk: Vec<u8> = self.txbuf.drain(..n).collect();
            self.sent += n as u32;
            self.send(F_DATA | F_ACK, &chunk, false);
            sent_any = true;
        }
        sent_any
    }

    /// A close was asked for, not sent yet, and all our data is sent and acknowledged.
    // TRLC-LINKS: REQ-SDK-500
    fn close_due(&self) -> bool {
        let drained = self.txbuf.is_empty() && self.peer_acked == self.sent;
        self.want_close && !self.close_sent && drained
    }

    // ENGMODEL-LINKS: TR-SDK-UPD-STREAM-ABORT-OPENING, TR-SDK-UPD-STREAM-ABORT-OPEN, EVT-SDK-UPD-STREAM-ERROR, STATE-SDK-UPD-STREAM-ABORTED
    // TRLC-LINKS: REQ-SDK-501
    fn abort(&mut self, why: String) {
        if self.is_live() {
            self.send(F_CLOSE, &[], false);
        }
        self.state = State::Aborted;
        self.error = Some(why);
    }

    /// The window word (an open only), the two sequence words and the data of a message;
    /// `None` for a message this stream cannot take.
    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-501
    fn parts(m: &Message) -> Option<(Option<u16>, &[u8], &[u8])> {
        match m.mtype {
            T_OPEN if m.body.len() >= 12 => {
                let w = u32::from_le_bytes(m.body[0..4].try_into().unwrap());
                Some((Some((w >> 16) as u16), &m.body[4..12], &m.body[12..]))
            }
            T_SEGMENT if m.body.len() >= 8 => Some((None, &m.body[0..8], &m.body[8..])),
            _ => None,
        }
    }

    /// Handle a message addressed to this stream.
    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-501
    pub fn on_message(&mut self, m: &Message) {
        if !self.is_live() {
            return;
        }
        let Some((win, s, data)) = Self::parts(m) else {
            return self.abort(format!(
                "type {} message of {} bytes",
                m.mtype,
                m.body.len()
            ));
        };
        let s0 = u32::from_le_bytes(s[0..4].try_into().unwrap());
        let s1 = u32::from_le_bytes(s[4..8].try_into().unwrap());
        if m.mtype == T_OPEN {
            self.note_peer_open(s0, s1);
        }
        let ack = s1.wrapping_sub(self.peer_ack_base.unwrap_or(self.g.ack_base));
        let flags = (s0 >> 24) as u8;
        let seq = (s0 >> 8) as u8;
        if !self.accept_sequence(seq, &m.body) {
            return;
        }
        if let Some(w) = win {
            self.opened_by_peer(w, m.src);
        }
        if !self.take_segment(flags, ack, data) {
            return;
        }
        self.after_segment(m.mtype, flags, data);
    }

    /// The peer's open: its acknowledgement base and whether it asks for keep-alive timing.
    // TRLC-LINKS: REQ-SDK-500
    fn note_peer_open(&mut self, s0: u32, s1: u32) {
        if self.peer_ack_base.is_none() {
            self.peer_ack_base = Some(s1);
        }
        if (s0 >> 24) as u8 & F_OPEN_KEEPALIVE != 0 {
            self.peer_keepalive = true;
        }
    }

    /// The unit's firmware sends a segment again when it is not acknowledged in time (seen in
    /// the simulator; spec 08 §6.2 says retransmission is not used). An exact repeat of the
    /// last message is dropped; any other sequence error aborts. False when the message goes
    /// no further.
    // TRLC-LINKS: REQ-SDK-501
    fn accept_sequence(&mut self, seq: u8, body: &[u8]) -> bool {
        if self.rx_seq == Some(seq) && body == self.last_rx {
            self.repeats += 1;
            return false;
        }
        self.last_rx = body.to_vec();
        if let Some(prev) = self.rx_seq.filter(|p| seq != p.wrapping_add(1)) {
            self.abort(format!("sequence {seq} after {prev} (spec 08 §6.2: abort)"));
            return false;
        }
        self.rx_seq = Some(seq);
        true
    }

    // ENGMODEL-LINKS: TR-SDK-UPD-STREAM-OPENED, EVT-SDK-UPD-PEER-OPEN, STATE-SDK-UPD-STREAM-OPEN
    // TRLC-LINKS: REQ-SDK-500
    fn opened_by_peer(&mut self, window: u16, src: u16) {
        self.peer_window = window;
        self.remote = src;
        if self.state == State::Opening {
            self.state = State::Open;
        }
    }

    /// Take a segment's acknowledgement and data. False when the stream aborted.
    // ENGMODEL-LINKS: TR-SDK-UPD-STREAM-ACKED, EVT-SDK-UPD-PEER-ACK
    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-501
    fn take_segment(&mut self, flags: u8, ack: u32, data: &[u8]) -> bool {
        if flags & F_ACK != 0 {
            if ack > self.sent {
                self.abort("acknowledgement beyond the data sent".into());
                return false;
            }
            self.peer_acked = self.peer_acked.max(ack);
        }
        if data.is_empty() {
            return true;
        }
        self.received += data.len() as u32;
        self.rxbuf.extend_from_slice(data);
        if self.received - self.acked_to_peer > u32::from(self.g.window) {
            self.abort("peer exceeded the advertised window".into());
            return false;
        }
        true
    }

    /// Keep-alive probe and close flags of a taken segment.
    // TRLC-LINKS: REQ-SDK-500
    fn after_segment(&mut self, mtype: u8, flags: u8, data: &[u8]) {
        // A keep-alive probe gets its answer at once (it goes out with the next pump, also
        // while a reply is pending), when our open asked for keep-alive timing.
        let probe = mtype == T_SEGMENT && flags & F_KEEPALIVE != 0 && data.is_empty();
        let keepalive_on = self.g.open_flags & F_OPEN_KEEPALIVE != 0 && self.state == State::Open;
        if probe && keepalive_on {
            self.send(F_KEEPALIVE, &[], false);
            self.keepalives_answered = self.keepalives_answered.saturating_add(1);
        }
        if flags & F_CLOSE != 0 {
            self.peer_closed = true;
            self.want_close = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-500
    #[test]
    fn header_layout() {
        let mut b = Vec::new();
        Message::new(2, (0x0180, 0x0005), vec![1, 2, 3]).encode(&mut b);
        assert_eq!(b.len(), 12);
        assert_eq!(&b[..8], &[3, 0, 0, 0x28, 0x80, 0x01, 0x05, 0x00]);
        let (m, e) = split(&b);
        assert!(e.is_none());
        assert_eq!(m[0].body, vec![1, 2, 3]);
        assert_eq!((m[0].src, m[0].dst, m[0].ver), (0x180, 5, 2));
    }

    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-501
    #[test]
    fn split_rules() {
        let mut b = Vec::new();
        Message::new(1, (1, 2), vec![0; 5]).encode(&mut b);
        let full = b.len();
        b.truncate(full - 1);
        assert_eq!(split(&b).1, Some(PipeError::Overrun { at: 0 }));
        assert!(split(&[0; 7]).0.is_empty());
        let t = pack(&vec![Message::new(1, (1, 2), vec![0; 200]); 5], BULK_HS);
        assert!(t.iter().all(|x| x.len() <= BULK_HS));
        assert_eq!(t.iter().map(|x| split(x).0.len()).sum::<usize>(), 5);
    }

    fn shuttle(a: &mut Stream, b: &mut Stream) -> usize {
        let mut n = 0;
        for m in a.pump() {
            b.on_message(&m);
            n += 1;
        }
        for m in b.pump() {
            a.on_message(&m);
            n += 1;
        }
        n
    }

    // TRLC-LINKS: REQ-SDK-500
    #[test]
    fn open_transfer_close() {
        let g = StreamGuesses::default();
        let mut c = Stream::open(0x0180, 0x0005, g.clone());
        let o = c.pump();
        assert_eq!(o.len(), 1);
        let mut d = Stream::accept(0x0080, &o[0], g).unwrap();
        let data: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
        c.write(&data);
        let mut got = Vec::new();
        for _ in 0..200 {
            shuttle(&mut c, &mut d);
            got.extend(d.read());
        }
        assert_eq!(got, data);
        d.write(b"reply");
        c.close();
        for _ in 0..10 {
            shuttle(&mut c, &mut d);
        }
        assert_eq!(c.read(), b"reply");
        assert_eq!(c.state, State::Closed);
        assert!(c.error.is_none() && d.error.is_none());
    }

    // TRLC-LINKS: REQ-SDK-500
    #[test]
    fn no_out_transfer_is_a_full_packet() {
        let mut c = Stream::open(0x1001, 0x3ef, StreamGuesses::default());
        c.peer_window = 0x4000;
        c.state = State::Open;
        c.write(&vec![7u8; 4116]);
        let msgs = c.pump();
        for t in out_transfers(&msgs) {
            assert!(t.len() < BULK_HS, "transfer of {} bytes", t.len());
        }
        assert!(msgs
            .iter()
            .all(|m| Message::wire_size(m.body.len()) <= MAX_OUT_TRANSFER));
    }

    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-501
    #[test]
    #[should_panic(expected = "message larger than a transfer")]
    fn oversized_message_is_refused() {
        out_transfers(&[Message::new(1, (1, 2), vec![0; MAX_OUT_TRANSFER])]);
    }

    // TRLC-LINKS: REQ-SDK-501
    #[test]
    fn exact_repeat_is_dropped_other_errors_abort() {
        let g = StreamGuesses::default();
        let mut c = Stream::open(0x1001, 0x3ef, g.clone());
        let o = c.pump();
        let mut d = Stream::accept(0x3ef, &o[0], g).unwrap();
        c.on_message(&d.pump()[0]);
        d.write(b"xyz");
        let m = d.pump();
        c.on_message(&m[0]);
        c.on_message(&m[0]); // the firmware's retransmit
        assert_eq!(c.repeats, 1);
        assert_eq!(c.read(), b"xyz");
        assert!(c.error.is_none());
        let mut other = m[0].clone();
        other.body.push(1);
        c.on_message(&other); // same seq, different content
        assert_eq!(c.state, State::Aborted);
    }

    // TRLC-LINKS: REQ-SDK-500
    #[test]
    fn peer_ack_base_from_its_open() {
        // The opener counts from 0x100, the acceptor from 0x200: each side's acks are taken
        // relative to the S1 of that side's open.
        let mut c = Stream::open(0x1001, 0x03ef, StreamGuesses::default());
        let o = c.pump();
        let g2 = StreamGuesses {
            ack_base: 0x200,
            ..Default::default()
        };
        let mut d = Stream::accept(0x03ef, &o[0], g2).unwrap();
        c.write(b"abcdefgh");
        for _ in 0..5 {
            shuttle(&mut c, &mut d);
        }
        assert_eq!(d.read(), b"abcdefgh");
        assert!(
            c.error.is_none() && d.error.is_none(),
            "{:?} {:?}",
            c.error,
            d.error
        );
        assert_eq!(c.pending(), 0);
    }

    // TRLC-LINKS: REQ-SDK-501
    #[test]
    fn sequence_error_aborts() {
        let g = StreamGuesses::default();
        let mut c = Stream::open(0x0180, 5, g.clone());
        let o = c.pump();
        let mut d = Stream::accept(0x80, &o[0], g).unwrap();
        c.on_message(&d.pump()[0]);
        c.write(b"abc");
        let mut m = c.pump();
        m[0].body[1] = m[0].body[1].wrapping_add(5);
        d.on_message(&m[0]);
        assert_eq!(d.state, State::Aborted);
        assert!(d.error.as_ref().unwrap().contains("sequence"));
    }

    fn is_keepalive(m: &Message) -> bool {
        m.mtype == T_SEGMENT
            && m.body.len() == 8
            && m.body.get(3).is_some_and(|f| f & F_KEEPALIVE != 0)
    }

    /// Outcome of [`long_command`].
    struct LongRun {
        reply: Vec<u8>,
        probes: u32,
        answers: u32,
        dropped: bool,
    }

    /// The host (`c`) and device (`d`) sides of [`long_command`], on a 100 ms clock.
    struct LongSim {
        c: Stream,
        d: Stream,
        deliver_answers: bool,
        t: u64,
        /// When the device last heard from the host.
        heard: u64,
        next_probe: u64,
        reply_at: Option<u64>,
        r: LongRun,
    }

    impl LongSim {
        /// Host to device; keep-alive answers are counted (and lost unless delivered).
        fn host_sends(&mut self) {
            for m in self.c.pump() {
                if self.answer_lost(&m) {
                    continue;
                }
                if !self.r.dropped {
                    self.heard = self.t;
                    self.d.on_message(&m);
                }
            }
        }

        /// Counts a keep-alive answer; true when it is lost on the way.
        fn answer_lost(&mut self, m: &Message) -> bool {
            if !is_keepalive(m) {
                return false;
            }
            self.r.answers = self.r.answers.saturating_add(1);
            !self.deliver_answers
        }

        /// The device replies 6 s after the request arrived, unless it dropped the stream.
        fn device_replies(&mut self) {
            if !self.d.read().is_empty() {
                self.reply_at = Some(self.t.saturating_add(6000));
            }
            if self.reply_at.is_some_and(|at| self.t >= at) && !self.r.dropped {
                self.d.write(b"reply");
                self.reply_at = None;
            }
        }

        /// A probe every 1 s; the stream dropped after 4 s without a segment from the host.
        fn device_keepalive(&mut self) {
            if !self.d.peer_keepalive || self.r.dropped {
                return;
            }
            if self.t.saturating_sub(self.heard) > 4000 {
                self.r.dropped = true;
            } else if self.t >= self.next_probe {
                self.d.send_keepalive();
                self.r.probes = self.r.probes.saturating_add(1);
                self.next_probe = self.next_probe.saturating_add(1000);
            }
        }

        fn device_sends(&mut self) {
            if self.r.dropped {
                return;
            }
            for m in self.d.pump() {
                self.c.on_message(&m);
            }
        }

        fn tick(&mut self) {
            self.host_sends();
            self.device_replies();
            self.device_keepalive();
            self.device_sends();
            self.r.reply.extend(self.c.read());
            self.t = self.t.saturating_add(100);
        }
    }

    /// A request whose reply takes 6 s, against a device side that runs keep-alive as the unit's
    /// firmware does when the host's open had bit 0x20: a probe every 1 s, and the stream
    /// dropped (nothing more sent, the reply lost) after 4 s without a segment from the host.
    /// `deliver_answers: false` loses the host's keep-alive answers on the way.
    fn long_command(open_flags: u8, deliver_answers: bool) -> LongRun {
        let g = StreamGuesses {
            open_flags,
            ..StreamGuesses::default()
        };
        let mut c = Stream::open(0x1001, 0x03ef, g);
        let o = c.pump();
        let mut d = Stream::accept(0x03ef, o.first().unwrap(), StreamGuesses::default()).unwrap();
        for m in d.pump() {
            c.on_message(&m);
        }
        assert_eq!(c.state, State::Open);
        c.write(b"request");
        let mut sim = LongSim {
            c,
            d,
            deliver_answers,
            t: 0,
            heard: 0,
            next_probe: 1000,
            reply_at: None,
            r: LongRun {
                reply: Vec::new(),
                probes: 0,
                answers: 0,
                dropped: false,
            },
        };
        while sim.t < 20_000 && sim.r.reply.is_empty() {
            sim.tick();
        }
        // answers still queued when the reply came
        let queued = sim.c.pump().iter().filter(|m| is_keepalive(m)).count() as u32;
        sim.r.answers = sim.r.answers.saturating_add(queued);
        assert!(sim.c.error.is_none() && sim.d.error.is_none());
        assert_eq!(sim.c.keepalives_answered, sim.r.answers);
        sim.r
    }

    /// With keep-alive timing (open 0x21, as the maker's update program opens) every probe is answered,
    /// also while the reply is pending, so a 6 s command completes.
    // TRLC-LINKS: REQ-SDK-500
    #[test]
    fn keepalive_probes_are_answered_while_a_reply_is_pending() {
        let r = long_command(F_OPEN | F_OPEN_KEEPALIVE, true);
        assert_eq!(r.reply, b"reply");
        assert!(!r.dropped);
        assert!(r.probes >= 5, "{}", r.probes);
        assert_eq!(r.answers, r.probes);
        // the device model drops the stream when the answers do not arrive
        let lost = long_command(F_OPEN | F_OPEN_KEEPALIVE, false);
        assert!(lost.dropped && lost.reply.is_empty());
    }

    /// Without keep-alive timing (open 0x01, hxupdate's default) the peer does not probe and
    /// the client never sends a keep-alive segment; the long command completes as before.
    // TRLC-LINKS: REQ-SDK-500
    #[test]
    fn open_without_keepalive_gets_no_probes_and_sends_none() {
        let r = long_command(F_OPEN, true);
        assert_eq!(r.reply, b"reply");
        assert_eq!((r.probes, r.answers), (0, 0));
        // a probe arriving anyway is not answered
        let mut c = Stream::open(0x1001, 0x03ef, StreamGuesses::default());
        let o = c.pump();
        let mut d = Stream::accept(0x03ef, o.first().unwrap(), StreamGuesses::default()).unwrap();
        for m in d.pump() {
            c.on_message(&m);
        }
        d.send_keepalive();
        for m in d.pump() {
            c.on_message(&m);
        }
        assert!(c.pump().is_empty());
        assert_eq!(c.keepalives_answered, 0);
        assert!(c.error.is_none());
    }
}
