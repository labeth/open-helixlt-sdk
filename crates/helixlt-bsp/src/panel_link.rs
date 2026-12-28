// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Host ↔ panel controller link (spec 06 §3, §4): message codec and the ready-line handshake.
//!
//! Pure logic, no hardware access: both the host firmware (USART0 + GPIO) and the panel firmware
//! (UART0 + GPIO) drive it from their own drivers.
//!
//! Timing (spec 06 §2.3 step 5, §5.2; UNVERIFIED on a unit): the host must not send until 0.5 s
//! after the READY message, and paces messages (the host driver `host::panel` enforces both); a
//! touch registers only after about 70 ms.

/// Panel link baud rate (spec 06 §3.1).
pub const BAUD: u32 = 250_000;
/// Panel ROM bootloader baud rate (spec 06 §2.4).
pub const ISP_BAUD: u32 = 57_600;
/// Largest payload (spec 06 §3.3).
pub const MAX_PAYLOAD: usize = 127;
/// Header bytes: length u32 LE, type u32 LE (spec 06 §3.3).
pub const HEADER_LEN: usize = 8;

/// Message types (spec 06 §4).
pub mod msg_type {
    pub const READY: u8 = 0;
    pub const INPUT: u8 = 1;
    pub const LED: u8 = 2;
}

/// Switch event values (spec 06 §4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchValue {
    Pressed = 1,
    Released = 2,
    ReleasedNoHold = 3,
    Held = 5,
}

impl SwitchValue {
    // TRLC-LINKS: REQ-SDK-201
    pub fn from_u32(v: u32) -> Option<Self> {
        Some(match v {
            1 => Self::Pressed,
            2 => Self::Released,
            3 => Self::ReleasedNoHold,
            5 => Self::Held,
            _ => return None,
        })
    }
}

/// Input event (spec 06 §4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    /// Switch index 0..=31 (panel) or 32..=44 (host-read, spec 06 §7).
    Switch { index: u8, value: SwitchValue },
    /// Encoder index 0..=7, signed step count, never 0.
    Encoder { index: u8, steps: i32 },
}

/// LED modes (spec 06 §4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedMode {
    Off = 1,
    On = 2,
    /// Blink, phase-synchronised with every other LED in this mode.
    BlinkSync = 6,
    /// Blink, free running.
    BlinkFree = 10,
}

impl LedMode {
    // TRLC-LINKS: REQ-SDK-201
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => Self::Off,
            2 => Self::On,
            6 => Self::BlinkSync,
            10 => Self::BlinkFree,
            _ => return None,
        })
    }
}

/// LED command (spec 06 §4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LedCommand {
    /// 0..=11.
    pub index: u8,
    pub mode: LedMode,
    /// Blink period (modes 6 and 10), about 1 ms per unit (UNVERIFIED, spec 06 §4.3).
    pub period: u32,
    /// Colour bytes c0, c1, c2 (spec 06 §6: c0 = B, c1 = G, c2 = R if built from 0x00RRGGBB).
    /// Brightness is UNVERIFIED (spec 06 §6 open question): with MCR = 0 the PWM counter does
    /// not restart at MR0, so values between 0 and 255 may not dim.
    pub colour: [u8; 3],
}

impl LedCommand {
    /// Colour bytes from a 0x00RRGGBB value (spec 06 §6, mapping UNVERIFIED).
    // TRLC-LINKS: REQ-SDK-201
    pub const fn rgb(rgb: u32) -> [u8; 3] {
        [rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8]
    }
}

/// A decoded message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    Ready { version: u32 },
    Input(InputEvent),
    Led(LedCommand),
}

/// Why a received message was ignored (spec 06 §4: wrong L, unknown type, LED index > 11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    UnknownType(u8),
    BadLength { ty: u8, len: u32 },
    BadReadyText,
    BadValue,
}

impl Message {
    /// Payload length for the type (spec 06 §4 table).
    // TRLC-LINKS: REQ-SDK-201
    pub const fn payload_len(&self) -> usize {
        match self {
            Message::Ready { .. } => 9,
            Message::Input(_) => 8,
            Message::Led(_) => 12,
        }
    }

    /// Encode header + payload into `out`; returns the number of bytes.
    // ENGMODEL-LINKS: IF-SDK-BSP-PANEL-LINK, DO-SDK-BSP-PANEL-MESSAGE
    // TRLC-LINKS: REQ-SDK-201
    pub fn encode(&self, out: &mut [u8; HEADER_LEN + MAX_PAYLOAD]) -> usize {
        let (ty, len) = match self {
            Message::Ready { .. } => (msg_type::READY, 9),
            Message::Input(_) => (msg_type::INPUT, 8),
            Message::Led(_) => (msg_type::LED, 12),
        };
        out[0..4].copy_from_slice(&(len as u32).to_le_bytes());
        out[4..8].copy_from_slice(&(ty as u32).to_le_bytes());
        let p = &mut out[8..8 + len];
        p.fill(0);
        match *self {
            Message::Ready { version } => {
                p[0..5].copy_from_slice(b"READY");
                p[5..9].copy_from_slice(&version.to_le_bytes());
            }
            Message::Input(InputEvent::Switch { index, value }) => {
                p[0] = 1;
                p[1] = index;
                p[4..8].copy_from_slice(&(value as u32).to_le_bytes());
            }
            Message::Input(InputEvent::Encoder { index, steps }) => {
                p[0] = 2;
                p[1] = index;
                p[4..8].copy_from_slice(&steps.to_le_bytes());
            }
            Message::Led(c) => {
                p[0] = c.index;
                p[1] = c.mode as u8;
                p[4..8].copy_from_slice(&c.period.to_le_bytes());
                p[8..11].copy_from_slice(&c.colour);
            }
        }
        HEADER_LEN + len
    }

    /// Decode a message from its type word and payload (as delivered by [`Receiver`]).
    // ENGMODEL-LINKS: IF-SDK-BSP-PANEL-LINK, DO-SDK-BSP-PANEL-MESSAGE
    // TRLC-LINKS: REQ-SDK-201
    pub fn decode(ty: u32, payload: &[u8]) -> Result<Self, DecodeError> {
        let ty = ty as u8; // receivers look at the low byte only (spec 06 §3.3)
        let len = payload.len() as u32;
        let want = expected_len(ty).ok_or(DecodeError::UnknownType(ty))?;
        if len != want {
            return Err(DecodeError::BadLength { ty, len });
        }
        match ty {
            msg_type::READY => decode_ready(payload),
            msg_type::INPUT => decode_input(payload),
            _ => decode_led(payload),
        }
    }
}

/// Payload length of a message type (spec 06 §4 table), `None` if unknown.
// TRLC-LINKS: REQ-SDK-201
fn expected_len(ty: u8) -> Option<u32> {
    match ty {
        msg_type::READY => Some(9),
        msg_type::INPUT => Some(8),
        msg_type::LED => Some(12),
        _ => None,
    }
}

/// Little-endian word at byte `o` of a payload.
// TRLC-LINKS: REQ-SDK-201
fn u32_at(payload: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([payload[o], payload[o + 1], payload[o + 2], payload[o + 3]])
}

/// READY: the text, then the version.
// TRLC-LINKS: REQ-SDK-201
fn decode_ready(payload: &[u8]) -> Result<Message, DecodeError> {
    if &payload[0..5] != b"READY" {
        return Err(DecodeError::BadReadyText);
    }
    Ok(Message::Ready {
        version: u32_at(payload, 5),
    })
}

/// INPUT: a switch value or non-zero encoder steps.
// TRLC-LINKS: REQ-SDK-201, REQ-SDK-207
fn decode_input(payload: &[u8]) -> Result<Message, DecodeError> {
    let index = payload[1];
    let v = u32_at(payload, 4);
    match payload[0] {
        1 => SwitchValue::from_u32(v)
            .map(|value| Message::Input(InputEvent::Switch { index, value }))
            .ok_or(DecodeError::BadValue),
        2 if v != 0 => Ok(Message::Input(InputEvent::Encoder {
            index,
            steps: v as i32,
        })),
        _ => Err(DecodeError::BadValue),
    }
}

/// LED: index 0..=11, a known mode, period and colour.
// TRLC-LINKS: REQ-SDK-201
fn decode_led(payload: &[u8]) -> Result<Message, DecodeError> {
    let index = payload[0];
    if index > 11 {
        return Err(DecodeError::BadValue);
    }
    let mode = LedMode::from_u8(payload[1]).ok_or(DecodeError::BadValue)?;
    Ok(Message::Led(LedCommand {
        index,
        mode,
        period: u32_at(payload, 4),
        colour: [payload[8], payload[9], payload[10]],
    }))
}

/// Byte-stream receiver (spec 06 §3.3). Feed bytes; a timeout discards a partial frame.
/// Payload bytes beyond [`MAX_PAYLOAD`] are read and discarded.
#[derive(Clone, Debug)]
pub struct Receiver {
    hdr: [u8; HEADER_LEN],
    have: usize,
    len: u32,
    buf: [u8; MAX_PAYLOAD],
}

impl Default for Receiver {
    // TRLC-LINKS: REQ-SDK-201
    fn default() -> Self {
        Self::new()
    }
}

/// A complete raw frame: type word and payload (truncated to [`MAX_PAYLOAD`]).
pub struct Frame<'a> {
    pub ty: u32,
    pub payload: &'a [u8],
    /// The declared length exceeded the buffer and bytes were dropped.
    pub truncated: bool,
}

impl Receiver {
    // TRLC-LINKS: REQ-SDK-201
    pub const fn new() -> Self {
        Self {
            hdr: [0; HEADER_LEN],
            have: 0,
            len: 0,
            buf: [0; MAX_PAYLOAD],
        }
    }

    /// The read timed out: discard any partial frame (spec 06 §3.2).
    // ENGMODEL-LINKS: EVT-SDK-BSP-PANEL-TIMEOUT, TR-SDK-BSP-PANEL-TIMEOUT-WAITING, TR-SDK-BSP-PANEL-TIMEOUT-RUNNING
    // TRLC-LINKS: REQ-SDK-202
    pub fn timeout(&mut self) {
        self.have = 0;
    }

    /// Whether a frame is partially received.
    // TRLC-LINKS: REQ-SDK-202
    pub fn in_frame(&self) -> bool {
        self.have != 0
    }

    /// Push one byte; returns a frame when it completes.
    // ENGMODEL-LINKS: EVT-SDK-BSP-PANEL-BYTE, TR-SDK-BSP-PANEL-BYTE-WAITING, TR-SDK-BSP-PANEL-BYTE-RUNNING
    // TRLC-LINKS: REQ-SDK-201
    pub fn push(&mut self, b: u8) -> Option<Frame<'_>> {
        if self.have < HEADER_LEN {
            return self.push_header(b);
        }
        let i = self.have - HEADER_LEN;
        if i < MAX_PAYLOAD {
            self.buf[i] = b;
        }
        self.have += 1;
        if (self.have - HEADER_LEN) as u32 == self.len {
            return Some(self.finish());
        }
        None
    }

    /// A header byte; a zero-length frame completes with its header.
    // TRLC-LINKS: REQ-SDK-201
    fn push_header(&mut self, b: u8) -> Option<Frame<'_>> {
        self.hdr[self.have] = b;
        self.have += 1;
        if self.have != HEADER_LEN {
            return None;
        }
        self.len = u32::from_le_bytes([self.hdr[0], self.hdr[1], self.hdr[2], self.hdr[3]]);
        if self.len == 0 {
            return Some(self.finish());
        }
        None
    }

    // TRLC-LINKS: REQ-SDK-201
    fn finish(&mut self) -> Frame<'_> {
        self.have = 0;
        let n = (self.len as usize).min(MAX_PAYLOAD);
        Frame {
            ty: u32::from_le_bytes([self.hdr[4], self.hdr[5], self.hdr[6], self.hdr[7]]),
            payload: &self.buf[..n],
            truncated: self.len as usize > MAX_PAYLOAD,
        }
    }
}

/// The two-wire handshake of spec 06 §3.2, one instance per side.
///
/// Each side drives its own ready line and watches the peer's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handshake {
    /// Level of our own ready line (high after reset).
    pub own_line: bool,
    /// Peer line level we must see before we may send (initially 0).
    pub expect: bool,
}

impl Default for Handshake {
    // TRLC-LINKS: REQ-SDK-203
    fn default() -> Self {
        Self::new()
    }
}

impl Handshake {
    // TRLC-LINKS: REQ-SDK-203
    pub const fn new() -> Self {
        Self {
            own_line: true,
            expect: false,
        }
    }
    /// Receiver: called immediately before starting to read a message; returns the new level to
    /// drive on the own ready line.
    // TRLC-LINKS: REQ-SDK-203
    pub fn begin_receive(&mut self) -> bool {
        self.own_line = !self.own_line;
        self.own_line
    }
    /// Sender: may we send now, given the peer's ready line level?
    // TRLC-LINKS: REQ-SDK-203
    pub fn may_send(&self, peer_line: bool) -> bool {
        peer_line == self.expect
    }
    /// Sender: a whole message has been sent.
    // TRLC-LINKS: REQ-SDK-203
    pub fn sent(&mut self) {
        self.expect = !self.expect;
    }
    /// Sender: the peer has just started, so it reads its first message next.
    // TRLC-LINKS: REQ-SDK-227
    pub fn peer_started(&mut self) {
        self.expect = false;
    }
}

/// Longest time that a running peer takes to begin its next read after a message (our choice; the
/// specification gives none).
const ANSWER_US: u32 = 500_000;
/// The same when nothing was sent: the line must not move at all. More than one sample, so that a
/// disturbance on the line does not count.
const UNASKED_US: u32 = 1_000;
/// A peer is not started again sooner than this after its last start (our choice), so that a
/// disturbance that stays does not keep it in reset.
const START_GAP_US: u32 = 2_000_000;

/// Tells when both sides wait for each other, so that only a new start of the peer helps:
///
/// - a message from the peer broke off: it has sent all of it and waits for our line, we wait for the
///   rest and do not change our line (spec 06 §3.2);
/// - its ready line is not at the level that the [`Handshake`] expects, for too long after a message,
///   or without one: it has started again by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkWatch {
    started_us: u32,
    /// What only a new start mends has been seen: a message broke off, or the line moved unasked.
    out_of_step: bool,
    /// The line has been at the expected level since the last message.
    agreed: bool,
    wrong_since: Option<u32>,
}

impl LinkWatch {
    /// The peer is started at `now`.
    // TRLC-LINKS: REQ-SDK-227
    pub const fn new(now: u32) -> Self {
        Self {
            started_us: now,
            out_of_step: false,
            agreed: false,
            wrong_since: None,
        }
    }
    /// A message has been sent: the peer's line changes when it begins to read the next one.
    // TRLC-LINKS: REQ-SDK-227
    pub fn sent(&mut self) {
        self.agreed = false;
        self.wrong_since = None;
    }
    /// A message from the peer was given up.
    // TRLC-LINKS: REQ-SDK-202, REQ-SDK-227
    pub fn broke_off(&mut self) {
        self.out_of_step = true;
    }
    /// Whether the peer must be started again. `fits`: its line, seen at `now`, is at the expected
    /// level; `None` while the peer may still be starting.
    // TRLC-LINKS: REQ-SDK-227
    pub fn lost(&mut self, fits: Option<bool>, now: u32) -> bool {
        let line = fits.is_some_and(|fits| self.line_wrong(fits, now));
        (self.out_of_step || line) && now.wrapping_sub(self.started_us) >= START_GAP_US
    }
    // TRLC-LINKS: REQ-SDK-227
    fn line_wrong(&mut self, fits: bool, now: u32) -> bool {
        if fits {
            self.agreed = true;
            self.wrong_since = None;
            return false;
        }
        let since = *self.wrong_since.get_or_insert(now);
        let limit = if self.agreed { UNASKED_US } else { ANSWER_US };
        let wrong = now.wrapping_sub(since) > limit;
        // A line that moved unasked may come back by chance. A late answer is an answer: it leaves nothing.
        self.out_of_step |= wrong && self.agreed;
        wrong
    }
}

/// When the host may send: after the hold-off that follows a READY, and not too soon after its last
/// message. Kept so that a 32-bit µs clock may wrap (every 71.6 min).
#[derive(Clone, Copy, Debug, Default)]
pub struct Pacing {
    /// Since when messages are held off; `None` once that is over.
    held_since: Option<u32>,
    last_tx: Option<u32>,
}

impl Pacing {
    /// The panel started at `now`.
    // TRLC-LINKS: REQ-SDK-203
    pub fn started(&mut self, now: u32) {
        *self = Pacing {
            held_since: Some(now),
            last_tx: None,
        };
    }
    /// A message went out at `now`.
    // TRLC-LINKS: REQ-SDK-203
    pub fn sent(&mut self, now: u32) {
        self.last_tx = Some(now);
    }
    /// Let what is over at `now` be over for good. Call it more often than the clock wraps.
    // TRLC-LINKS: REQ-SDK-203
    pub fn pass(&mut self, now: u32, (holdoff_us, gap_us): (u32, u32)) {
        let left = |t: &u32, limit| now.wrapping_sub(*t) < limit;
        self.held_since = self.held_since.filter(|t| left(t, holdoff_us));
        self.last_tx = self.last_tx.filter(|t| left(t, gap_us));
    }
    // TRLC-LINKS: REQ-SDK-203
    pub fn is_held_off(&self) -> bool {
        self.held_since.is_some()
    }
    /// Whether a message may go out, as of the last [`Self::pass`].
    // TRLC-LINKS: REQ-SDK-203
    pub fn may_send(&self) -> bool {
        !self.is_held_off() && self.last_tx.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(m: Message) {
        let mut out = [0u8; HEADER_LEN + MAX_PAYLOAD];
        let n = m.encode(&mut out);
        assert_eq!(n, HEADER_LEN + m.payload_len());
        let mut r = Receiver::new();
        let mut got = None;
        for &b in &out[..n] {
            if let Some(f) = r.push(b) {
                got = Some(Message::decode(f.ty, f.payload));
            }
        }
        assert_eq!(got, Some(Ok(m)));
    }

    // TRLC-LINKS: REQ-SDK-201
    #[test]
    fn ready_bytes() {
        let mut out = [0u8; HEADER_LEN + MAX_PAYLOAD];
        let n = Message::Ready {
            version: 0x0315_0161,
        }
        .encode(&mut out);
        assert_eq!(
            &out[..n],
            &[9, 0, 0, 0, 0, 0, 0, 0, 0x52, 0x45, 0x41, 0x44, 0x59, 0x61, 0x01, 0x15, 0x03]
        );
    }

    // TRLC-LINKS: REQ-SDK-201
    #[test]
    fn roundtrips() {
        roundtrip(Message::Ready { version: 7 });
        roundtrip(Message::Input(InputEvent::Switch {
            index: 20,
            value: SwitchValue::Held,
        }));
        roundtrip(Message::Input(InputEvent::Encoder {
            index: 7,
            steps: -3,
        }));
        roundtrip(Message::Led(LedCommand {
            index: 11,
            mode: LedMode::BlinkSync,
            period: 500,
            colour: LedCommand::rgb(0x00FF_8000),
        }));
    }

    // TRLC-LINKS: REQ-SDK-201
    #[test]
    fn rejects() {
        for (ty, payload, want) in [
            (0x102, &[12u8; 12][..], DecodeError::BadValue), // index 12
            (9, &[0; 4], DecodeError::UnknownType(9)),
            (1, &[0; 7], DecodeError::BadLength { ty: 1, len: 7 }),
            (0, b"READX\0\0\0\0", DecodeError::BadReadyText),
            (1, &[2, 0, 0, 0, 0, 0, 0, 0], DecodeError::BadValue), // 0 steps
        ] {
            assert_eq!(Message::decode(ty, payload), Err(want), "type {ty:#x}");
        }
    }

    // TRLC-LINKS: REQ-SDK-201
    #[test]
    fn oversize_payload_is_drained() {
        let mut r = Receiver::new();
        let mut frame = vec![200u8, 0, 0, 0, 5, 0, 0, 0];
        frame.extend(std::iter::repeat_n(0xAA, 200));
        let mut done = 0;
        for b in frame {
            if let Some(f) = r.push(b) {
                assert!(f.truncated);
                assert_eq!(f.payload.len(), MAX_PAYLOAD);
                done += 1;
            }
        }
        assert_eq!(done, 1);
        assert!(!r.in_frame());
    }

    // TRLC-LINKS: REQ-SDK-203
    #[test]
    fn handshake_one_message_per_edge() {
        let mut host = Handshake::new();
        let mut panel = Handshake::new();
        // Panel sends READY: host line starts high, panel expects 0: must wait.
        assert!(!panel.may_send(host.own_line));
        host.begin_receive(); // host line -> 0
        assert!(panel.may_send(host.own_line));
        panel.sent();
        assert!(!panel.may_send(host.own_line));
        host.begin_receive(); // -> 1
        assert!(panel.may_send(host.own_line));
    }

    /// Times of a test, after the gap that follows a start.
    const T: u32 = START_GAP_US;

    // TRLC-LINKS: REQ-SDK-202, REQ-SDK-227
    #[test]
    fn a_message_that_breaks_off_leaves_both_sides_waiting() {
        let (mut host, mut panel) = (Handshake::new(), Handshake::new());
        let (mut rx, mut watch) = (Receiver::new(), LinkWatch::new(0));
        host.begin_receive();
        assert!(panel.may_send(host.own_line));
        // the last byte of READY is lost
        let mut ready = [0u8; HEADER_LEN + MAX_PAYLOAD];
        let n = Message::Ready { version: 1 }.encode(&mut ready);
        assert!(ready[..n - 1].iter().all(|&b| rx.push(b).is_none()));
        panel.sent();
        assert!(rx.in_frame());
        rx.timeout();
        // the host reads on without inverting its line: the panel may never send again
        assert!(!panel.may_send(host.own_line));
        assert!(!watch.lost(None, T));
        watch.broke_off();
        assert_eq!([T - 1, T].map(|t| watch.lost(None, t)), [false, true]);
    }

    // TRLC-LINKS: REQ-SDK-227
    #[test]
    fn a_panel_that_starts_again_by_itself_is_noticed() {
        let (mut host, mut panel) = (Handshake::new(), Handshake::new());
        let mut watch = LinkWatch::new(0);
        panel.begin_receive();
        host.sent(); // one message, and the panel waits for the next
        watch.sent();
        panel.begin_receive();
        assert!(!watch.lost(Some(host.may_send(panel.own_line)), T));
        // it starts again: its line is high as before, then low for its first message
        panel = Handshake::new();
        assert!(!watch.lost(Some(host.may_send(panel.own_line)), 2 * T));
        panel.begin_receive();
        let fits = Some(host.may_send(panel.own_line));
        let seen = [0, UNASKED_US, UNASKED_US + 1].map(|d| watch.lost(fits, 3 * T + d));
        assert_eq!(seen, [false, false, true]);
    }

    // TRLC-LINKS: REQ-SDK-227
    #[test]
    fn a_line_that_moved_too_soon_after_the_start_is_not_forgotten() {
        let half = T / 2;
        let after = |agreed: bool, wrong_us: u32| {
            let mut watch = LinkWatch::new(0);
            assert!(!watch.lost(Some(agreed), half - 1));
            let seen = [(false, 0), (false, wrong_us), (true, wrong_us + 1)];
            assert!(!seen
                .iter()
                .any(|&(fits, d)| watch.lost(Some(fits), half + d)));
            watch.sent();
            [T - 1, T].map(|t| watch.lost(Some(true), t))
        };
        assert_eq!(after(true, UNASKED_US + 1), [false, true]);
        assert_eq!(after(true, UNASKED_US), [false, false]);
        assert_eq!(after(false, ANSWER_US + 1), [false, false], "a late answer");
    }

    // TRLC-LINKS: REQ-SDK-227
    #[test]
    fn a_panel_that_does_not_answer_is_noticed() {
        let mut watch = LinkWatch::new(0);
        watch.sent();
        let seen = [0, ANSWER_US, ANSWER_US + 1].map(|d| watch.lost(Some(false), T + d));
        assert_eq!(seen, [false, false, true]);
        // the next message starts the time again, and an answer or a single wrong sample is no fault
        watch.sent();
        let seen = [(false, 0), (true, ANSWER_US), (false, T), (true, 2 * T)];
        assert!(!seen.iter().any(|&(fits, d)| watch.lost(Some(fits), T + d)));
    }

    // TRLC-LINKS: REQ-SDK-203, REQ-SDK-227
    #[test]
    fn after_the_ready_of_a_started_peer_the_sides_agree() {
        let mut host = Handshake::new();
        host.sent(); // one message to the panel's earlier run
        let mut panel = Handshake::new();
        panel.begin_receive();
        assert!(!host.may_send(panel.own_line));
        host.peer_started();
        assert!(host.may_send(panel.own_line));
    }

    // TRLC-LINKS: REQ-SDK-203
    #[test]
    fn a_wrap_of_the_clock_holds_no_message_back() {
        const LIMITS: (u32, u32) = (500_000, 2_000);
        let start = u32::MAX - 100;
        let mut p = Pacing::default();
        p.started(start);
        let may = |p: &mut Pacing, after: u32| {
            p.pass(start.wrapping_add(after), LIMITS);
            p.may_send()
        };
        assert!(!may(&mut p, 499_999));
        assert!(may(&mut p, 500_000));
        p.sent(start.wrapping_add(500_000));
        assert!(!may(&mut p, 501_999));
        assert!(may(&mut p, 502_000));
        // the clock shows the time of the start again
        assert!(may(&mut p, 0));
        assert!(may(&mut p, 500_001));
    }
}

/// Panel ROM bootloader (NXP UART ISP, spec 06 §2.4) reply matching.
///
/// The ROM echoes per character, so a command's echo and its reply can interleave, e.g.
/// `Synchronized<CR>OK<CR><LF><LF>` instead of `Synchronized<CR><LF>OK<CR><LF>`. Clients
/// must compare the received tokens, not the exact byte sequence.
pub mod isp {
    /// Whether `rx` (bytes received so far) contains every token of `expect`, in order, when
    /// split at CR and LF and with empty tokens dropped.
    // TRLC-LINKS: REQ-SDK-205
    pub fn tokens_match(rx: &[u8], expect: &[&str]) -> bool {
        let mut it = rx
            .split(|&b| b == b'\r' || b == b'\n')
            .filter(|t| !t.is_empty());
        expect
            .iter()
            .all(|e| it.by_ref().any(|t| t == e.as_bytes()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        // TRLC-LINKS: REQ-SDK-205
        #[test]
        fn interleaved_echo() {
            assert!(tokens_match(
                b"Synchronized\r\nOK\r\n",
                &["Synchronized", "OK"]
            ));
            assert!(tokens_match(
                b"Synchronized\rOK\r\n\n",
                &["Synchronized", "OK"]
            ));
            assert!(!tokens_match(b"Synchronized\r\n", &["Synchronized", "OK"]));
            assert!(tokens_match(b"12000\rOK\r\n\n", &["12000", "OK"]));
        }
    }
}
