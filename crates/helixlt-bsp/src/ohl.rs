// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! OHL, the open-helixlt host ↔ DSP link protocol (docs/link-protocol.md): our own design for
//! the requirements of spec 03 §4 (lost-frame detection, two-way flow control, recovery without
//! a power cycle, independence from other firmware's protocols).
//!
//! Pure logic, `no_std`, no allocation: one [`Endpoint`] per side of a link. The transport
//! (host: SSP + GPDMA in `host::dsp`; DSP: chained SPI/SPIB DMA in templates/dsp) moves whole
//! frames; [`find_frame`] locates frames in a received stream. The DSP-side C library follows
//! the same rules and is checked against the known-answer frame of [`tests`].

use core::ops::Range;

/// Words per frame (one DMA buffer).
pub const FRAME_WORDS: usize = 256;
pub type Frame = [u32; FRAME_WORDS];
/// Frame marker, word 0: "OHL1".
pub const MARKER: u32 = 0x4F48_4C31;
/// Largest payload in words.
pub const MAX_PAYLOAD: usize = FRAME_WORDS - 5;
/// Payload frames a sender keeps for retransmission, unless [`Endpoint`] is given another number.
pub const RETAIN: usize = 4;
/// Frames without acknowledgement progress before a go-back-N retransmission.
pub const RETX_FRAMES: u32 = 16;

/// Frame kinds (header bits 31..28).
pub mod kind {
    pub const DATA: u8 = 0;
    pub const FAULT: u8 = 1;
    pub const RESTART: u8 = 2;
}

/// Largest message payload in words (a message may span frames).
pub const MAX_MESSAGE: usize = 1024;
/// Valid frames in which a message has to arrive from the one that brought its first word: about
/// 0.4 s at 20.4 MHz. The longest takes 6; the rest is for frames sent again. With half of all
/// frames lost, 428 were the most that 400 000 of the longest messages needed.
pub const MESSAGE_FRAMES: u32 = 1024;

// TRLC-LINKS: REQ-SDK-022
const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = crc_bits8(i as u32);
        i += 1;
    }
    t
}

/// The CRC register `c` advanced by 8 bit steps (bit-serial, reflected 0xEDB88320): one byte
/// already XORed into its low bits.
// TRLC-LINKS: REQ-SDK-022
#[inline]
pub(crate) const fn crc_bits8(mut c: u32) -> u32 {
    let mut k = 0;
    while k < 8 {
        c = if c & 1 != 0 {
            (c >> 1) ^ 0xEDB8_8320
        } else {
            c >> 1
        };
        k += 1;
    }
    c
}

/// Slice-by-4 tables: `T[k][b]` is the CRC of byte `b` followed by `k` zero bytes, so a whole
/// word is folded in with 4 independent lookups (4 KiB of tables).
// TRLC-LINKS: REQ-SDK-022
const fn crc_tables4() -> [[u32; 256]; 4] {
    let t0 = crc_table();
    let mut t = [[0u32; 256]; 4];
    t[0] = t0;
    let mut k = 1;
    while k < 4 {
        let mut i = 0;
        while i < 256 {
            let p = t[k - 1][i];
            t[k][i] = (p >> 8) ^ t0[(p & 0xFF) as usize];
            i += 1;
        }
        k += 1;
    }
    t
}
const CRC_T: [[u32; 256]; 4] = crc_tables4();
// Four separate statics: each gets its own base register in the word loop (one load with a
// scaled index per byte, no base + offset additions).
static CRC_T0: [u32; 256] = CRC_T[0];
static CRC_T1: [u32; 256] = CRC_T[1];
static CRC_T2: [u32; 256] = CRC_T[2];
static CRC_T3: [u32; 256] = CRC_T[3];

/// The CRC register after one more byte.
// TRLC-LINKS: REQ-SDK-022
#[inline]
pub(crate) fn crc_step8(c: u32, b: u8) -> u32 {
    let [low, ..] = c.to_le_bytes();
    (c >> 8) ^ CRC_T0[usize::from(low ^ b)]
}

/// CRC-32 (zlib/IEEE, reflected 0xEDB88320) of words, each as 4 little-endian bytes; one table
/// lookup per byte, a word at a time.
///
/// Software only: the LPC43xx has no CRC engine (UM10503 rev 2.1 chapter 3 "Memory mapping"
/// lists no CRC block; the only CRC hardware is inside the SD/MMC and USB controllers).
// TRLC-LINKS: REQ-SDK-022
pub fn crc32_words(words: &[u32]) -> u32 {
    crc32_iter(words.iter().copied())
}

/// [`crc32_words`] over words from an iterator (frames read in place).
// TRLC-LINKS: REQ-SDK-022
pub fn crc32_iter(words: impl Iterator<Item = u32>) -> u32 {
    let mut c = CRC_INIT;
    for w in words {
        c = crc32_step(c, w);
    }
    !c
}

/// Initial CRC register value (the result is the complement of the final register).
pub const CRC_INIT: u32 = 0xFFFF_FFFF;

/// One word into the CRC register: slice-by-4 (little-endian bytes of the word), one table
/// lookup per byte, no inner loop.
#[inline(always)]
#[allow(
    clippy::indexing_slicing,
    reason = "every index is masked to 0..=255 of a 256-entry table; the per-word hot loop"
)]
// TRLC-LINKS: REQ-SDK-022
pub fn crc32_step(c: u32, w: u32) -> u32 {
    let x = c ^ w;
    CRC_T3[(x & 0xFF) as usize]
        ^ CRC_T2[((x >> 8) & 0xFF) as usize]
        ^ CRC_T1[((x >> 16) & 0xFF) as usize]
        ^ CRC_T0[(x >> 24) as usize]
}

/// A frame read in place: word `i` (0..256), and runs of consecutive words. Transports whose
/// frames are not one contiguous array implement [`FrameSource::for_each`] with as few
/// per-word branches as their layout allows; [`parse_src`] and
/// [`Endpoint::on_frame_checked`] read only through it.
pub trait FrameSource {
    fn word(&self, i: usize) -> u32;
    /// `f(word)` for the words `i0 .. i0 + n`, in order.
    #[inline(always)]
    #[allow(
        clippy::arithmetic_side_effects,
        reason = "word indices of one frame: i0 + n <= 256"
    )]
    // TRLC-LINKS: REQ-SDK-022
    fn for_each(&self, i0: usize, n: usize, mut f: impl FnMut(u32)) {
        for i in i0..i0 + n {
            f(self.word(i));
        }
    }
    /// The CRC register `c` advanced over the words `words` (`i0 .. i0 + n`); with `dst` (of
    /// length `n`) the words are also copied there. The hot loop of a receiver: implement it
    /// with straight loops over the transport's memory.
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn crc_words(&self, mut c: u32, words: Range<usize>, dst: Option<&mut [u32]>) -> u32 {
        match dst {
            Some(d) => {
                for (x, i) in d.iter_mut().zip(words) {
                    let w = self.word(i);
                    *x = w;
                    c = crc32_step(c, w);
                }
            }
            None => {
                for i in words {
                    c = crc32_step(c, self.word(i));
                }
            }
        }
        c
    }
}

impl<F: Fn(usize) -> u32> FrameSource for F {
    // TRLC-LINKS: REQ-SDK-022
    #[inline(always)]
    fn word(&self, i: usize) -> u32 {
        self(i)
    }
}

/// Words `i0 ..` of `src` into `dst`.
// TRLC-LINKS: REQ-SDK-022
#[inline(always)]
fn copy_words(src: &impl FrameSource, i0: usize, dst: &mut [u32]) {
    let mut d = dst.iter_mut();
    src.for_each(i0, d.len(), |w| {
        if let Some(x) = d.next() {
            *x = w;
        }
    });
}

/// Decoded header of a valid frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: u8,
    pub epoch: u8,
    pub seq: u8,
    pub ack: u8,
    pub window: u8,
    pub count: u16,
    pub len: u16,
}

/// Build a frame: header, payload, CRC. Unused words are left zero.
///
/// Only the used words (0 .. 3 + len) and the CRC word are written; the rest of the frame keeps
/// whatever it held ("any value", docs/link-protocol.md §2).
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "payload.len() <= MAX_PAYLOAD is asserted, so 3 + len < FRAME_WORDS"
)]
// ENGMODEL-LINKS: IF-SDK-BSP-OHL, DO-SDK-BSP-OHL-FRAME
// TRLC-LINKS: REQ-SDK-022
pub fn build(f: &mut Frame, h: &Header, payload: &[u32]) {
    assert!(payload.len() <= MAX_PAYLOAD);
    f[0] = MARKER;
    f[1] = ((h.kind as u32 & 0xF) << 28)
        | ((h.epoch as u32 & 0xF) << 24)
        | ((h.seq as u32) << 16)
        | ((h.ack as u32) << 8)
        | h.window as u32;
    f[2] = ((h.count as u32) << 16) | payload.len() as u32;
    // One pass: copy and CRC together.
    let mut c = CRC_INIT;
    for &w in &f[..3] {
        c = crc32_step(c, w);
    }
    let body = &mut f[3..3 + payload.len()];
    body.copy_from_slice(payload);
    for &w in body.iter() {
        c = crc32_step(c, w);
    }
    f[FRAME_WORDS - 1] = !c;
}

/// Check and decode a frame: marker, length, CRC over the used words.
// ENGMODEL-LINKS: IF-SDK-BSP-OHL, DO-SDK-BSP-OHL-FRAME
// TRLC-LINKS: REQ-SDK-022
pub fn parse(f: &Frame) -> Option<Header> {
    parse_with(|i| f[i])
}

/// [`parse`] for a frame read in place: `w(i)` returns word `i` (0..256). Reads only the
/// words 0 .. 3 + len and the CRC word.
// TRLC-LINKS: REQ-SDK-022
pub fn parse_with(w: impl Fn(usize) -> u32) -> Option<Header> {
    parse_src(&w)
}

/// [`parse_with`] over a [`FrameSource`] (the CRC runs through [`FrameSource::for_each`]).
// TRLC-LINKS: REQ-SDK-022
pub fn parse_src(src: &impl FrameSource) -> Option<Header> {
    let h = header_unchecked(src)?;
    let c = src.crc_words(CRC_INIT, 0..3 + h.len as usize, None);
    (!c == src.word(FRAME_WORDS - 1)).then_some(h)
}

/// The header fields if the marker and the length are right; the CRC is not checked.
// TRLC-LINKS: REQ-SDK-022
pub fn header_unchecked(src: &impl FrameSource) -> Option<Header> {
    if src.word(0) != MARKER {
        return None;
    }
    let (w1, w2) = (src.word(1), src.word(2));
    let len = (w2 & 0xFFFF) as usize;
    if len > MAX_PAYLOAD {
        return None;
    }
    Some(Header {
        kind: (w1 >> 28) as u8,
        epoch: ((w1 >> 24) & 0xF) as u8,
        seq: (w1 >> 16) as u8,
        ack: (w1 >> 8) as u8,
        window: w1 as u8,
        count: (w2 >> 16) as u16,
        len: len as u16,
    })
}

/// Find a valid frame of `FRAME_WORDS` words in `words` starting at an index in `starts`; used
/// by transports whose buffers are not aligned to frames.
// TRLC-LINKS: REQ-SDK-022
pub fn find_frame(words: &[u32], starts: Range<usize>) -> Option<usize> {
    starts.into_iter().find(|&i| {
        i + FRAME_WORDS <= words.len()
            && words[i] == MARKER
            && parse(words[i..i + FRAME_WORDS].try_into().unwrap()).is_some()
    })
}

/// What a received frame did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rx {
    /// Valid frame; `payload` words were accepted into the message stream.
    Ok { payload: usize },
    /// Valid frame with the same `count` as the previous one: a repeat of a transmit buffer the
    /// peer did not refill in time. Neither lost nor new; ignored.
    Repeat,
    /// Corrupt or not a frame.
    Invalid,
    /// The peer restarted the link (kind restart or a new epoch): counters reset.
    Restarted,
    /// The peer reports a fault (payload: code, pc, detail…, first words in `fault`).
    Fault { code: u32, pc: u32 },
    /// The peer broke the message stream (docs/link-protocol.md §4): the next message is too long
    /// to arrive, or it does not end. Nothing more can be delivered until a restart.
    Violation,
}

/// Counters for reporting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub frames_rx: u32,
    pub invalid: u32,
    /// Frames missing between two valid frames (gaps in the frame count).
    pub lost: u32,
    pub accepted: u32,
    pub duplicates: u32,
    pub retransmits: u32,
    pub frames_tx: u32,
    pub repeats: u32,
    pub restarts: u32,
    /// Valid frames of another epoch ignored by an initiator (stale peer buffers).
    pub foreign: u32,
}

/// One side of a link. `OUT` and `IN` are the outbound and inbound message buffers in words.
/// `KEEP` is the number of payload frames that may be on their way without an acknowledgement:
/// 1, 2, 4, 8 or 16, at 1008 bytes each. More of them speed up bulk data, as far as the peer's
/// window goes.
pub struct Endpoint<const OUT: usize, const IN: usize, const KEEP: usize = RETAIN> {
    epoch: u8,
    restart_pending: bool,
    tx_count: u16,
    next_seq: u8,
    acked: u8,
    retained: [(u8, u16, [u32; MAX_PAYLOAD]); KEEP],
    resend: Option<u8>,
    stall: u32,
    peer_window: u8,
    /// Largest window this endpoint advertises (receive slots in frames).
    pub max_window: u8,
    /// Valid frames with a new count (the peer is alive; a watchdog follows this).
    pub fresh: u32,
    rx_seq: u8,
    last_count: Option<u16>,
    out: [u32; OUT],
    out_head: usize,
    out_len: usize,
    inb: [u32; IN],
    in_head: usize,
    in_len: usize,
    /// Valid frames since the first word of the next message came.
    waits: u32,
    pub stats: Stats,
    /// This side starts every epoch (the host): it never adopts the peer's epoch.
    initiator: bool,
}

impl<const OUT: usize, const IN: usize, const KEEP: usize> Default for Endpoint<OUT, IN, KEEP> {
    // ENGMODEL-LINKS: STATE-SDK-BSP-OHL-FRESH
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023, REQ-SDK-024
    fn default() -> Self {
        Self::new()
    }
}

impl<const OUT: usize, const IN: usize, const KEEP: usize> Endpoint<OUT, IN, KEEP> {
    // ENGMODEL-LINKS: SM-SDK-BSP-OHL, STATE-SDK-BSP-OHL-FRESH
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023, REQ-SDK-024
    pub const fn new() -> Self {
        const { assert!(KEEP.is_power_of_two() && KEEP <= 16) };
        Self {
            epoch: 0,
            restart_pending: false,
            tx_count: 0,
            next_seq: 1,
            acked: 0,
            retained: [(0, 0, [0; MAX_PAYLOAD]); KEEP],
            resend: None,
            stall: 0,
            peer_window: 1,
            max_window: 8,
            fresh: 0,
            rx_seq: 0,
            last_count: None,
            out: [0; OUT],
            out_head: 0,
            out_len: 0,
            inb: [0; IN],
            in_head: 0,
            in_len: 0,
            waits: 0,
            stats: Stats {
                frames_rx: 0,
                invalid: 0,
                lost: 0,
                accepted: 0,
                duplicates: 0,
                retransmits: 0,
                frames_tx: 0,
                repeats: 0,
                restarts: 0,
                foreign: 0,
            },
            initiator: false,
        }
    }

    // TRLC-LINKS: REQ-SDK-024
    fn reset_counters(&mut self) {
        self.next_seq = 1;
        self.acked = 0;
        self.resend = None;
        self.stall = 0;
        self.peer_window = 1;
        self.rx_seq = 0;
        self.last_count = None;
        self.out_len = 0;
        self.in_len = 0;
        self.waits = 0;
    }

    /// Start a new epoch (host after rebooting a DSP, or to resynchronise): both sides reset.
    // ENGMODEL-LINKS: SM-SDK-BSP-OHL, EVT-SDK-BSP-OHL-RESTART, TR-SDK-BSP-OHL-FIRST-RESTART, TR-SDK-BSP-OHL-RESTART-UP, TR-SDK-BSP-OHL-RESTART-UP-WRAP, TR-SDK-BSP-OHL-RESTART-AGAIN, TR-SDK-BSP-OHL-RESTART-AGAIN-WRAP, STATE-SDK-BSP-OHL-RESTARTING
    // TRLC-LINKS: REQ-SDK-024
    pub fn restart(&mut self) {
        // 1..=15: never 0, the epoch of a freshly started endpoint.
        self.epoch = self.epoch % 15 + 1;
        self.reset_counters();
        self.restart_pending = true;
    }

    // TRLC-LINKS: REQ-SDK-024
    pub fn epoch(&self) -> u8 {
        self.epoch
    }

    /// Make this endpoint the initiator (the host): epochs change only by its own `restart`, and
    /// valid frames of any other epoch are ignored (`stats.foreign`), as only stale buffers of
    /// the peer can carry them (docs/link-protocol.md §5).
    // TRLC-LINKS: REQ-SDK-024
    pub fn set_initiator(&mut self) {
        self.initiator = true;
    }

    /// Protocol state for trace-replay tests: (epoch, restart pending, next_seq, acked, rx_seq,
    /// last count, peer window).
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023, REQ-SDK-024
    #[doc(hidden)]
    pub fn state(&self) -> (u8, bool, u8, u8, u8, Option<u16>, u8) {
        (
            self.epoch,
            self.restart_pending,
            self.next_seq,
            self.acked,
            self.rx_seq,
            self.last_count,
            self.peer_window,
        )
    }

    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
    fn outstanding(&self) -> u8 {
        self.next_seq.wrapping_sub(1).wrapping_sub(self.acked)
    }

    /// Payload frames we can still take (window advertised to the peer).
    // TRLC-LINKS: REQ-SDK-023
    fn window(&self) -> u8 {
        (IN.saturating_sub(self.in_len) / MAX_PAYLOAD).min(self.max_window as usize) as u8
    }

    /// Words a `send` can still take (including its one-word message header).
    // TRLC-LINKS: REQ-SDK-023
    pub fn send_room(&self) -> usize {
        OUT.saturating_sub(self.out_len)
    }

    /// Queue a message {type, words}. Returns false if it does not fit.
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
    pub fn send(&mut self, ty: u16, payload: &[u32]) -> bool {
        let n = payload.len() + 1;
        if payload.len() > MAX_MESSAGE || self.out_len + n > OUT {
            return false;
        }
        let push = |s: &mut Self, w: u32| {
            let i = (s.out_head + s.out_len) % OUT;
            s.out[i] = w;
            s.out_len += 1;
        };
        push(self, ((ty as u32) << 16) | payload.len() as u32);
        for &w in payload {
            push(self, w);
        }
        true
    }

    /// Take the next complete inbound message into `buf`: (type, words). Words beyond `buf`
    /// are dropped. Padding messages (type 0) are skipped.
    // TRLC-LINKS: REQ-SDK-022
    pub fn recv(&mut self, buf: &mut [u32]) -> Option<(u16, usize)> {
        loop {
            if self.in_len == 0 {
                return None;
            }
            let h = self.inb[self.in_head];
            let (ty, n) = ((h >> 16) as u16, (h & 0xFFFF) as usize);
            if self.in_len < n + 1 {
                return None;
            }
            self.copy_message(n, buf);
            self.in_head = (self.in_head + n + 1) % IN;
            self.in_len -= n + 1;
            if ty != 0 {
                return Some((ty, n));
            }
        }
    }

    /// The `n` words after the message header at the inbound head into `buf` (words beyond
    /// `buf` dropped).
    // TRLC-LINKS: REQ-SDK-022
    fn copy_message(&self, n: usize, buf: &mut [u32]) {
        for (i, b) in buf.iter_mut().enumerate().take(n) {
            *b = self.inb[(self.in_head + 1 + i) % IN];
        }
    }

    /// Process one frame from the peer.
    // ENGMODEL-LINKS: IF-SDK-BSP-OHL, DO-SDK-BSP-OHL-FRAME
    // TRLC-LINKS: REQ-SDK-022
    pub fn on_frame(&mut self, f: &Frame) -> Rx {
        self.on_frame_with(|i| f[i])
    }

    /// [`Endpoint::on_frame`] for a frame read in place (`w(i)` = word `i`): only the header,
    /// the payload and the CRC word are read.
    // TRLC-LINKS: REQ-SDK-022
    pub fn on_frame_with(&mut self, f: impl Fn(usize) -> u32) -> Rx {
        let h = parse_with(&f);
        self.on_frame_checked(h, f)
    }

    /// [`Endpoint::on_frame_with`] with the frame already checked by [`parse_with`]
    /// (`None`: invalid), so the CRC is not computed twice.
    // TRLC-LINKS: REQ-SDK-022
    pub fn on_frame_checked(&mut self, h: Option<Header>, f: impl FrameSource) -> Rx {
        let Some(h) = h else {
            self.stats.invalid += 1;
            return Rx::Invalid;
        };
        self.on_valid(h, &f, false)
    }

    /// One frame read in place, in a single pass: the CRC is computed while the payload is
    /// copied into the free space after the inbound messages (committed only if the frame is
    /// accepted). `None`: invalid (marker, length or CRC), and not counted: the caller may try
    /// another alignment, then count it with [`Endpoint::count_invalid`].
    #[allow(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        reason = "ring invariants: in_head < IN, in_len <= IN, len <= MAX_PAYLOAD; first <= len \
                  and tail + first <= IN"
    )]
    // TRLC-LINKS: REQ-SDK-022
    pub fn try_frame(&mut self, src: &impl FrameSource) -> Option<Rx> {
        let h = header_unchecked(src)?;
        let len = h.len as usize;
        let mut c = src.crc_words(CRC_INIT, 0..3, None);
        let staged = h.kind == kind::DATA && IN - self.in_len >= len;
        if staged {
            let tail = (self.in_head + self.in_len) % IN;
            let first = len.min(IN - tail);
            c = src.crc_words(c, 3..3 + first, Some(&mut self.inb[tail..tail + first]));
            c = src.crc_words(c, 3 + first..3 + len, Some(&mut self.inb[..len - first]));
        } else {
            c = src.crc_words(c, 3..3 + len, None);
        }
        if !c != src.word(FRAME_WORDS - 1) {
            return None;
        }
        Some(self.on_valid(h, src, staged))
    }

    /// Count a frame [`Endpoint::try_frame`] found invalid.
    // TRLC-LINKS: REQ-SDK-022
    pub fn count_invalid(&mut self) {
        self.stats.invalid = self.stats.invalid.wrapping_add(1);
    }

    /// Payload words 3 .. 3 + `len` of `f` into the free inbound space, as two contiguous runs
    /// of the ring (no per-word index arithmetic). The caller checked the room.
    #[allow(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        reason = "ring invariants: in_head < IN, in_len + len <= IN (checked by the caller)"
    )]
    // TRLC-LINKS: REQ-SDK-022
    fn copy_in(&mut self, f: &impl FrameSource, len: usize) {
        let tail = (self.in_head + self.in_len) % IN;
        let first = len.min(IN - tail);
        copy_words(f, 3, &mut self.inb[tail..tail + first]);
        copy_words(f, 3 + first, &mut self.inb[..len - first]);
    }

    /// The next `n` outbound words into retained slot `slot`, as two contiguous runs of the
    /// ring.
    #[allow(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        reason = "ring invariants: out_head < OUT, n <= out_len <= OUT, n <= MAX_PAYLOAD"
    )]
    // TRLC-LINKS: REQ-SDK-022
    fn take_out(&mut self, slot: usize, n: usize) {
        let first = n.min(OUT - self.out_head);
        let r = &mut self.retained[slot].2;
        r[..first].copy_from_slice(&self.out[self.out_head..self.out_head + first]);
        r[first..n].copy_from_slice(&self.out[..n - first]);
        self.out_head = (self.out_head + n) % OUT;
        self.out_len -= n;
    }

    /// A frame with a valid CRC; `staged`: its payload is already in the free inbound space.
    // ENGMODEL-LINKS: STATE-SDK-BSP-OHL-UP, EVT-SDK-BSP-OHL-WINDOW, TR-SDK-BSP-OHL-WINDOW-GROW, TR-SDK-BSP-OHL-WINDOW-SHRINK
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023, REQ-SDK-024
    fn on_valid(&mut self, h: Header, f: &impl FrameSource, staged: bool) -> Rx {
        // A frame whose count is not ahead of the last one is a transmit buffer sent again
        // (the peer did not refill it in time; with a ring of N buffers it can be up to N − 1
        // frames old): ignored entirely, before any epoch handling (docs/link-protocol.md §3).
        if self.is_repeat(&h) {
            self.stats.repeats += 1;
            return Rx::Repeat;
        }
        self.stats.frames_rx += 1;
        if let Some(rx) = self.epoch_check(&h) {
            return rx;
        }
        self.count_lost(h.count);
        self.last_count = Some(h.count);
        self.fresh += 1;
        if h.kind == kind::RESTART {
            return Rx::Ok { payload: 0 };
        }
        self.on_ack(h.ack);
        self.peer_window = h.window;
        if h.kind == kind::FAULT {
            return Rx::Fault {
                code: f.word(3),
                pc: f.word(4),
            };
        }
        let rx = self.accept(&h, f, staged);
        if self.is_broken() {
            return Rx::Violation;
        }
        rx
    }

    /// The longest message that is sure to arrive: the window has to stay open until it is whole.
    const LONGEST: usize = {
        let room = IN.saturating_sub(MAX_PAYLOAD);
        if room < MAX_MESSAGE {
            room
        } else {
            MAX_MESSAGE
        }
    };

    /// Whether the next message can never be whole (docs/link-protocol.md §4). Called once for
    /// each valid frame: it counts how long that message has been on its way.
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-024
    #[inline]
    fn is_broken(&mut self) -> bool {
        let next = self.inb.get(self.in_head).filter(|_| self.in_len > 0);
        let n = next.map(|h| (h & 0xFFFF) as usize);
        if n.is_none_or(|n| n <= Self::LONGEST && n < self.in_len) {
            self.waits = 0;
            return false;
        }
        self.waits = self.waits.saturating_add(1);
        self.waits > MESSAGE_FRAMES || n.is_some_and(|n| n > Self::LONGEST)
    }

    /// Whether the frame's count is not ahead of the last one (outside a restart handshake).
    // TRLC-LINKS: REQ-SDK-022
    #[inline]
    fn is_repeat(&self, h: &Header) -> bool {
        let Some(c) = self.last_count else {
            return false;
        };
        !self.restart_pending && h.count.wrapping_sub(c).wrapping_sub(1) >= 0x8000
    }

    /// Restart handshake: the initiator sends kind restart frames with its new epoch until a
    /// valid frame of that epoch comes back; frames of other epochs are ignored meanwhile.
    /// A receiver of a new epoch adopts it and resets; further restart frames of the epoch it
    /// already adopted are the initiator still waiting for its answer and change nothing
    /// (resetting again would drop data and reuse sequence numbers the peer has seen).
    /// `Some`: the frame ends here with that result.
    // ENGMODEL-LINKS: EVT-SDK-BSP-OHL-ECHO, TR-SDK-BSP-OHL-ANSWERED
    // TRLC-LINKS: REQ-SDK-024
    #[inline]
    fn epoch_check(&mut self, h: &Header) -> Option<Rx> {
        if self.restart_pending {
            if h.epoch != self.epoch {
                return Some(Rx::Ok { payload: 0 });
            }
            self.restart_pending = false;
            return None;
        }
        if h.epoch == self.epoch {
            return None;
        }
        if self.initiator {
            self.stats.foreign += 1;
            return Some(Rx::Repeat);
        }
        self.epoch = h.epoch;
        self.reset_counters();
        self.stats.restarts += 1;
        self.last_count = Some(h.count);
        self.fresh += 1;
        Some(Rx::Restarted)
    }

    /// Frames missing between the last count and `count`.
    // TRLC-LINKS: REQ-SDK-022
    #[inline]
    fn count_lost(&mut self, count: u16) {
        let Some(c) = self.last_count else {
            return;
        };
        let gap = count.wrapping_sub(c).wrapping_sub(1);
        if gap < 0x8000 {
            self.stats.lost += gap as u32;
        }
    }

    /// Acknowledgement `ack` from the peer: progress resets the stall count (and ends a
    /// retransmission it covers), none while data is outstanding counts a stall.
    // ENGMODEL-LINKS: EVT-SDK-BSP-OHL-ACK, TR-SDK-BSP-OHL-ACK
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
    #[inline]
    fn on_ack(&mut self, ack: u8) {
        let adv = ack.wrapping_sub(self.acked);
        if adv != 0 && adv <= self.outstanding() {
            self.acked = ack;
            self.stall = 0;
            let covered = self
                .resend
                .is_some_and(|r| (r.wrapping_sub(self.acked) as i8) <= 0);
            if covered {
                self.resend = None;
            }
        } else if self.outstanding() > 0 {
            self.stall += 1;
        }
    }

    /// A data frame's payload: accepted if it is the next sequence number and fits.
    // ENGMODEL-LINKS: EVT-SDK-BSP-OHL-ACCEPT, TR-SDK-BSP-OHL-ACCEPT
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
    #[inline]
    fn accept(&mut self, h: &Header, f: &impl FrameSource, staged: bool) -> Rx {
        let len = h.len as usize;
        if len == 0 || h.kind != kind::DATA {
            return Rx::Ok { payload: 0 };
        }
        if h.seq != self.rx_seq.wrapping_add(1) {
            self.stats.duplicates += 1;
            return Rx::Ok { payload: 0 };
        }
        if IN - self.in_len < len {
            return Rx::Ok { payload: 0 }; // no room: not acknowledged, the peer resends
        }
        if !staged {
            self.copy_in(f, len);
        }
        self.in_len += len;
        self.rx_seq = h.seq;
        self.stats.accepted += 1;
        Rx::Ok { payload: len }
    }

    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
    fn header(&mut self, kind: u8, seq: u8) -> Header {
        let h = Header {
            kind,
            epoch: self.epoch,
            seq,
            ack: self.rx_seq,
            window: self.window(),
            count: self.tx_count,
            len: 0,
        };
        self.tx_count = self.tx_count.wrapping_add(1);
        self.stats.frames_tx += 1;
        h
    }

    /// Build the next frame to send: a restart frame, a retransmission, new payload or idle.
    // ENGMODEL-LINKS: IF-SDK-BSP-OHL, DO-SDK-BSP-OHL-FRAME, FLOW-SDK-BSP-DSP-LINK, EVT-SDK-BSP-OHL-STALL, TR-SDK-BSP-OHL-RETRANSMIT
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023, REQ-SDK-024
    pub fn next_frame(&mut self, f: &mut Frame) {
        if self.restart_pending {
            let h = self.header(kind::RESTART, 0);
            build(f, &h, &[]);
            return;
        }
        if self.outstanding() > 0 && self.stall > RETX_FRAMES && self.resend.is_none() {
            self.resend = Some(self.acked.wrapping_add(1));
            self.stall = 0;
        }
        if self.resend_frame(f) || self.data_frame(f) {
            return;
        }
        let h = self.header(kind::DATA, self.next_seq.wrapping_sub(1));
        build(f, &h, &[]);
    }

    /// Where the frame with sequence number `s` is kept. `KEEP` is a power of two, so the slots of
    /// a window differ also where the numbers wrap.
    // TRLC-LINKS: REQ-SDK-022
    const fn slot(s: u8) -> usize {
        s as usize & KEEP.wrapping_sub(1)
    }

    /// The first `n` words kept for the frame with sequence number `s`.
    // TRLC-LINKS: REQ-SDK-022
    fn kept(&self, s: u8, n: usize) -> &[u32] {
        let frame = self.retained.get(Self::slot(s));
        frame
            .and_then(|(_, _, words)| words.get(..n))
            .unwrap_or(&[])
    }

    /// The next retransmission, if one is due and its payload is still retained; the resend
    /// position advances either way.
    // TRLC-LINKS: REQ-SDK-022
    fn resend_frame(&mut self, f: &mut Frame) -> bool {
        let Some(s) = self.resend else {
            return false;
        };
        let next = s.wrapping_add(1);
        self.resend = if next == self.next_seq {
            None
        } else {
            Some(next)
        };
        let frame = self.retained.get(Self::slot(s));
        let Some(len) = frame.filter(|r| r.0 == s).map(|r| usize::from(r.1)) else {
            return false;
        };
        self.stats.retransmits += 1;
        let h = self.header(kind::DATA, s);
        build(f, &h, self.kept(s, len));
        true
    }

    /// New payload, if there is queued data and room in the retained slots and the peer's
    /// window.
    // ENGMODEL-LINKS: EVT-SDK-BSP-OHL-SEND, TR-SDK-BSP-OHL-SEND
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
    fn data_frame(&mut self, f: &mut Frame) -> bool {
        let room = (self.outstanding() as usize) < KEEP
            && (self.next_seq.wrapping_sub(self.acked) as usize) <= self.peer_window as usize;
        if self.out_len == 0 || !room {
            return false;
        }
        let n = self.out_len.min(MAX_PAYLOAD);
        let s = self.next_seq;
        let slot = Self::slot(s);
        if let Some(frame) = self.retained.get_mut(slot) {
            (frame.0, frame.1) = (s, n as u16);
        }
        self.take_out(slot, n);
        self.next_seq = s.wrapping_add(1);
        let h = self.header(kind::DATA, s);
        build(f, &h, self.kept(s, n));
        true
    }

    /// Build a fault frame (DSP side): {code, pc, detail…}.
    // TRLC-LINKS: REQ-SDK-024
    pub fn fault_frame(&mut self, f: &mut Frame, detail: &[u32]) {
        let h = self.header(kind::FAULT, self.next_seq.wrapping_sub(1));
        build(f, &h, detail.get(..MAX_PAYLOAD).unwrap_or(detail));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::ops::RangeFrom;

    type Ep = Endpoint<4096, 4096>;

    /// Header words and CRC of the known-answer frame.
    fn check_known_frame(f: &Frame) {
        assert_eq!(f[1], 0x0102_0304);
        assert_eq!(f[2], 0x0005_0002);
        assert_eq!(f[255], crc32_words(&f[..5]));
        assert_eq!(f[255], 0xF7BC_B8B1); // same constant in templates/dsp/test/ohl_test.c
    }

    /// Known-answer frame shared with the DSP-side C library test (templates/dsp/test).
    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn known_answer() {
        let mut f = [0u32; FRAME_WORDS];
        let h = Header {
            kind: 0,
            epoch: 1,
            seq: 2,
            ack: 3,
            window: 4,
            count: 5,
            len: 0,
        };
        build(&mut f, &h, &[0x0002_0001, 0x1234_5678]);
        check_known_frame(&f);
        // CRC check value: crc32("123456789") with the same algorithm over bytes.
        assert_eq!(crate::emmc_map::crc32(b"123456789"), 0xCBF4_3926);
        let p = parse(&f).unwrap();
        assert_eq!((p.seq, p.ack, p.window, p.count, p.len), (2, 3, 4, 5, 2));
        f[3] ^= 1;
        assert!(parse(&f).is_none());
    }

    /// A channel that drops (zeroes) every `drop_every`-th frame and corrupts frame
    /// `k ≡ 3 (mod corrupt_every)` (0: never).
    #[derive(Clone, Copy)]
    struct Channel {
        drop_every: u32,
        corrupt_every: u32,
    }

    impl Channel {
        fn mangle(self, f: &mut Frame, k: u32) {
            if self.drop_every > 0 && k.is_multiple_of(self.drop_every) {
                f.fill(0);
            } else if self.corrupt_every > 0 && k % self.corrupt_every == 3 {
                f[3] ^= 0x10;
            }
        }
    }

    /// Two endpoints `a` and `b` exchanging numbered messages, and what each received.
    struct Duplex {
        a: Ep,
        b: Ep,
        sent_a: u32,
        sent_b: u32,
        got_a: Vec<u32>,
        got_b: Vec<u32>,
        fa: Frame,
        fb: Frame,
        buf: [u32; 512],
    }

    impl Duplex {
        fn new() -> Self {
            Self {
                a: Ep::new(),
                b: Ep::new(),
                sent_a: 0,
                sent_b: 0,
                got_a: Vec::new(),
                got_b: Vec::new(),
                fa: [0u32; FRAME_WORDS],
                fb: [0u32; FRAME_WORDS],
                buf: [0u32; 512],
            }
        }

        /// Queue messages until 300 each way or the send buffers are full.
        fn queue(&mut self) {
            while self.sent_a < 300 && self.a.send(1, &[self.sent_a; 40]) {
                self.sent_a += 1;
            }
            while self.sent_b < 300 && self.b.send(2, &[self.sent_b + 1000; 7]) {
                self.sent_b += 1;
            }
        }

        /// One frame each way over `ch` at frame time `t`; `in_place` as for [`run`].
        fn exchange(&mut self, ch: Channel, t: u32, in_place: bool) {
            self.a.next_frame(&mut self.fa);
            self.b.next_frame(&mut self.fb);
            ch.mangle(&mut self.fa, t);
            ch.mangle(&mut self.fb, t + 1);
            if !in_place {
                self.b.on_frame(&self.fa);
            } else if self.b.try_frame(&|i: usize| self.fa[i]).is_none() {
                self.b.count_invalid();
            }
            self.a.on_frame(&self.fb);
        }

        /// Take the complete messages on both sides, checking their type, size and payload.
        fn drain(&mut self) {
            while let Some((ty, n)) = self.b.recv(&mut self.buf) {
                assert_eq!((ty, n), (1, 40));
                assert!(
                    self.buf[..40].iter().all(|&w| w == self.buf[0]),
                    "payload intact"
                );
                self.got_b.push(self.buf[0]);
            }
            while let Some((ty, n)) = self.a.recv(&mut self.buf) {
                assert_eq!((ty, n), (2, 7));
                self.got_a.push(self.buf[0] - 1000);
            }
        }
    }

    /// Two endpoints over a channel that drops or corrupts frames by a pattern: every message
    /// arrives exactly once and in order, both ways.
    /// `in_place`: `b` receives with [`Endpoint::try_frame`] (CRC and staged copy in one pass).
    fn run(ch: Channel, frames: u32, in_place: bool) -> (Vec<u32>, Vec<u32>) {
        let mut d = Duplex::new();
        for t in 0..frames {
            d.queue();
            d.exchange(ch, t, in_place);
            d.drain();
        }
        (d.got_a, d.got_b)
    }

    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
    #[test]
    fn lossless_and_lossy_delivery() {
        let want: Vec<u32> = (0..300).collect();
        for in_place in [false, true] {
            for (d, c) in [(0, 0), (7, 0), (0, 5), (3, 11)] {
                let ch = Channel {
                    drop_every: d,
                    corrupt_every: c,
                };
                let (a, b) = run(ch, 6000, in_place);
                assert_eq!(a, want, "drop {d} corrupt {c} in place {in_place}");
                assert_eq!(b, want, "drop {d} corrupt {c} in place {in_place}");
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn stale_ring_buffers_are_not_fresh() {
        // Found by the Quint model: a peer that stopped refilling its 2-buffer ring
        // sends counts c2, c3, c2, c3, ...; only the first of each is fresh.
        let mut host = Ep::new();
        host.set_initiator();
        let mut dsp = Ep::new();
        let (mut fh, mut f2, mut f3) = (
            [0u32; FRAME_WORDS],
            [0u32; FRAME_WORDS],
            [0u32; FRAME_WORDS],
        );
        host.restart();
        host.next_frame(&mut fh);
        dsp.on_frame(&fh); // adopts epoch 1
        dsp.next_frame(&mut f2);
        dsp.next_frame(&mut f3);
        host.on_frame(&f2);
        host.on_frame(&f3);
        let fresh = host.fresh;
        for _ in 0..100 {
            assert_eq!(host.on_frame(&f2), Rx::Repeat);
            assert_eq!(host.on_frame(&f3), Rx::Repeat);
        }
        assert_eq!(host.fresh, fresh, "a stopped DSP must not look alive");
    }

    // TRLC-LINKS: REQ-SDK-024
    #[test]
    fn stale_old_epoch_buffer_does_not_reset_the_host() {
        // Found by the Quint model: the DSP ring still holds an epoch-0 frame after the
        // handshake; the host must neither adopt epoch 0 nor drop its queued data.
        let mut host = Ep::new();
        host.set_initiator();
        let mut dsp = Ep::new();
        let mut old = [0u32; FRAME_WORDS];
        dsp.next_frame(&mut old); // epoch 0, count 0 (stale buffer)
        let mut fresh1 = [0u32; FRAME_WORDS];
        dsp.next_frame(&mut fresh1); // count 1, discarded below
        let mut fh = [0u32; FRAME_WORDS];
        host.restart();
        host.next_frame(&mut fh);
        dsp.on_frame(&fh);
        let mut f = [0u32; FRAME_WORDS];
        dsp.next_frame(&mut f); // epoch 1, count 2
        assert_eq!(host.on_frame(&f), Rx::Ok { payload: 0 });
        assert!(host.send(0x0100, &[1, 2, 3]));
        let room = host.send_room();
        // Older count: a repeat. A newer count of the old epoch can only be stale too.
        assert_eq!(host.on_frame(&old), Rx::Repeat);
        let h = Header {
            kind: kind::DATA,
            epoch: 0,
            seq: 0,
            ack: 0,
            window: 4,
            count: 9,
            len: 0,
        };
        let mut stale = [0u32; FRAME_WORDS];
        build(&mut stale, &h, &[]);
        assert_eq!(host.on_frame(&stale), Rx::Repeat);
        assert_eq!(host.epoch(), 1);
        assert_eq!(host.send_room(), room, "queued data kept");
        let _ = fresh1;
    }

    /// The DSP side answers every type 0x0002 message with a type 0x8002 copy.
    fn echo_requests(dsp: &mut Ep, buf: &mut [u32; 8]) {
        while let Some((ty, n)) = dsp.recv(buf) {
            if ty == 0x0002 {
                assert!(dsp.send(0x8002, &buf[..n]));
            }
        }
    }

    /// Whether the host received the echo `[1, 2]` (all inbound messages are taken).
    fn got_echo(host: &mut Ep, buf: &mut [u32; 8]) -> bool {
        let mut echo = false;
        while let Some((ty, n)) = host.recv(buf) {
            if ty == 0x8002 && buf[..n] == [1, 2] {
                echo = true;
            }
        }
        echo
    }

    // TRLC-LINKS: REQ-SDK-024
    #[test]
    fn repeated_restart_frames_do_not_reset_again() {
        // The initiator sends restart frames until a frame of its epoch comes back, so the peer
        // sees several; data the peer queued after the first must survive (found in the
        // simulator: the DSP's echo reply reused seq 1 and was dropped as a duplicate).
        let mut host = Ep::new();
        let mut dsp = Ep::new();
        let (mut fh, mut fd) = ([0u32; FRAME_WORDS], [0u32; FRAME_WORDS]);
        host.restart();
        assert!(host.send(0x0002, &[1, 2]));
        let mut hello = false;
        let mut echo = false;
        let mut buf = [0u32; 8];
        for _ in 0..100 {
            host.next_frame(&mut fh);
            dsp.next_frame(&mut fd);
            dsp.on_frame(&fh);
            host.on_frame(&fd);
            if !hello {
                hello = dsp.send(0x8001, &[2]);
            }
            echo_requests(&mut dsp, &mut buf);
            echo |= got_echo(&mut host, &mut buf);
        }
        assert!(echo, "echo reply lost");
        assert_eq!(dsp.stats.restarts, 1);
    }

    // TRLC-LINKS: REQ-SDK-024
    #[test]
    fn restart_resets_both_sides() {
        let mut host = Ep::new();
        let mut dsp = Ep::new();
        let mut f = [0u32; FRAME_WORDS];
        host.send(5, &[1, 2, 3]);
        host.next_frame(&mut f);
        dsp.on_frame(&f);
        host.restart();
        host.next_frame(&mut f);
        assert_eq!(dsp.on_frame(&f), Rx::Restarted);
        assert_eq!(dsp.epoch(), host.epoch());
        dsp.next_frame(&mut f);
        assert!(matches!(host.on_frame(&f), Rx::Ok { .. }));
        // After the restart new messages flow from seq 1 again.
        host.send(6, &[9]);
        host.next_frame(&mut f);
        dsp.on_frame(&f);
        let mut buf = [0u32; 4];
        assert_eq!(dsp.recv(&mut buf), Some((6, 1)));
    }

    /// A data frame that acknowledges nothing.
    // TRLC-LINKS: REQ-SDK-022
    fn data(seq: u8, count: u16, payload: &[u32]) -> Frame {
        let h = Header {
            kind: kind::DATA,
            epoch: 0,
            seq,
            ack: 0,
            window: 8,
            count,
            len: 0,
        };
        let mut f = [0; FRAME_WORDS];
        build(&mut f, &h, payload);
        f
    }

    /// The first word of a message of type `ty` and `n` words.
    // TRLC-LINKS: REQ-SDK-022
    fn header(ty: u32, n: usize) -> u32 {
        ty << 16 | u32::try_from(n).unwrap()
    }

    /// A peer that puts any words into the message stream, as hostile code can; it keeps to the
    /// frame format and to the window.
    struct Raw {
        host: Endpoint<8, 1024>,
        words: Vec<u32>,
        seq: u8,
        count: u16,
    }

    /// The longest message that a ring of 1024 words is sure to take: beside it there is room for
    /// a whole frame, so that the window stays open until it has arrived.
    const LONGEST: usize = 1024 - MAX_PAYLOAD;

    impl Raw {
        /// The host's ring begins at `head`.
        // TRLC-LINKS: REQ-SDK-022
        fn new(head: usize) -> Self {
            let mut host = Endpoint::new();
            host.in_head = head;
            Raw {
                host,
                words: Vec::new(),
                seq: 0,
                count: 0,
            }
        }

        // TRLC-LINKS: REQ-SDK-022
        fn message(&mut self, ty: u32, payload: &[u32]) {
            self.words.push(header(ty, payload.len()));
            self.words.extend(payload);
        }

        /// The next frame, with up to `n` words of the stream as far as the window allows.
        // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
        fn frame(&mut self, n: usize) -> Rx {
            let room = usize::from(self.host.window()) * MAX_PAYLOAD;
            let n = n.min(self.words.len()).min(room);
            let payload: Vec<u32> = self.words.drain(..n).collect();
            self.seq = self.seq.wrapping_add(u8::from(n > 0));
            self.count = self.count.wrapping_add(1);
            self.host.on_frame(&data(self.seq, self.count, &payload))
        }

        // TRLC-LINKS: REQ-SDK-022
        fn no_violation(&mut self, frames: u32) {
            for k in 0..frames {
                assert_ne!(self.frame(MAX_PAYLOAD), Rx::Violation, "frame {k}");
            }
        }

        /// The length of the next message, once `n` frames at most have brought it.
        // TRLC-LINKS: REQ-SDK-022
        fn arrives(&mut self, n: u32, buf: &mut [u32]) -> Option<usize> {
            (0..n).find_map(|_| {
                assert_ne!(self.frame(MAX_PAYLOAD), Rx::Violation);
                self.host.recv(buf).map(|(_, n)| n)
            })
        }
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn the_longest_message_arrives_wherever_the_ring_begins() {
        let mut buf = [0; 1024];
        let words: Vec<u32> = (0..).take(LONGEST).collect();
        for head in 0..1024 {
            let mut p = Raw::new(head);
            // padding first: the message begins at every place of a frame
            p.message(0, &vec![7; head % MAX_PAYLOAD]);
            p.message(1, &words);
            assert_eq!(p.arrives(6, &mut buf), Some(LONGEST), "head {head}");
            assert_eq!(buf[..LONGEST], words, "head {head}");
        }
    }

    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-024
    #[test]
    fn a_message_too_long_to_arrive_breaks_the_stream_at_once() {
        for head in 0..1024 {
            for n in [LONGEST + 1, 1023, 1024, 0x1001, 0xFFFF] {
                let mut p = Raw::new(head);
                p.words = vec![header(1, n)];
                p.words.extend([5; 1024]);
                // also when it is whole after all
                let got = [(); 5].map(|()| p.frame(MAX_PAYLOAD));
                assert_eq!(got, [Rx::Violation; 5], "{n} words at {head}");
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn a_large_ring_takes_no_longer_message_than_the_protocol_allows() {
        for (n, is_broken) in [(MAX_MESSAGE, false), (MAX_MESSAGE + 1, true)] {
            let rx = Ep::new().on_frame(&data(1, 1, &[header(1, n)]));
            assert_eq!(rx == Rx::Violation, is_broken, "{n} words");
        }
    }

    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-024
    #[test]
    fn a_message_that_does_not_end_breaks_the_stream() {
        let mut p = Raw::new(1000);
        p.message(1, &[3; 10]);
        p.words.pop(); // it never comes
        assert_eq!(p.frame(MAX_PAYLOAD), Rx::Ok { payload: 10 });
        p.no_violation(MESSAGE_FRAMES - 1);
        assert_eq!(p.frame(0), Rx::Violation);
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn a_whole_message_may_wait_for_the_firmware() {
        let mut p = Raw::new(0);
        p.message(1, &[3; 300]);
        p.no_violation(3 * MESSAGE_FRAMES);
        // the second one is not whole: its time does not run while the first one waits
        p.words.extend([1 << 16 | 2, 8]);
        p.no_violation(3 * MESSAGE_FRAMES);
        let mut buf = [0; 300];
        assert_eq!(p.host.recv(&mut buf), Some((1, 300)));
        assert_ne!(p.frame(0), Rx::Violation);
        p.words.push(9);
        assert_eq!(p.arrives(1, &mut buf), Some(2));
        assert_eq!(buf[..2], [8, 9]);
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn an_idle_link_waits_for_nothing() {
        let mut p = Raw::new(5);
        p.host.inb = [u32::MAX; 1024]; // words of messages taken long ago
        p.no_violation(2 * MESSAGE_FRAMES);
    }

    // TRLC-LINKS: REQ-SDK-024
    #[test]
    fn a_restart_mends_a_broken_stream() {
        let mut p = Raw::new(0);
        p.message(1, &[3; 100]);
        p.frame(1);
        p.words.clear();
        p.no_violation(MESSAGE_FRAMES - 1);
        p.host.restart();
        p.host.epoch = 0; // the epoch of the peer's frames here
        p.seq = 0;
        p.message(1, &[4, 5]);
        assert_eq!(p.frame(1), Rx::Ok { payload: 1 });
        let mut buf = [0; 2];
        assert_eq!(p.arrives(1, &mut buf), Some(2));
        assert_eq!(buf, [4, 5]);
    }

    /// How many of the longest messages arrive in 4000 frames over `ch`; none breaks the stream.
    // TRLC-LINKS: REQ-SDK-022
    fn long_messages(ch: Channel) -> usize {
        let (mut a, mut b) = (Ep::new(), Ep::new());
        let (mut f, mut g) = ([0; FRAME_WORDS], [0; FRAME_WORDS]);
        let mut buf = [0; MAX_MESSAGE];
        let one = |t| {
            a.send(1, &[t; MAX_MESSAGE]);
            a.next_frame(&mut f);
            b.next_frame(&mut g);
            ch.mangle(&mut f, t);
            assert_ne!(b.on_frame(&f), Rx::Violation, "frame {t}");
            a.on_frame(&g);
            core::iter::from_fn(|| b.recv(&mut buf)).count()
        };
        (0..4000).map(one).sum()
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn lost_frames_do_not_break_a_stream_of_long_messages() {
        for (drop_every, corrupt_every) in [(2, 0), (3, 11), (0, 4)] {
            let got = long_messages(Channel {
                drop_every,
                corrupt_every,
            });
            assert!(got > 20, "{got} messages");
        }
    }

    /// A sender that keeps `KEEP` frames, and its peer, whose window is as large. Message `n`
    /// fills a frame with the word `n`.
    struct Bulk<const KEEP: usize> {
        tx: Endpoint<8192, 8, KEEP>,
        rx: Endpoint<8, 8192>,
        sent: RangeFrom<u32>,
        got: RangeFrom<u32>,
    }

    /// What becomes of a full window on its way.
    #[derive(Clone, Copy, Debug)]
    enum Fate {
        /// The frame at this place is lost.
        Lost(usize),
        /// The first frame is lost, and once more when it is sent again.
        LostTwice,
        /// All arrive, but no acknowledgement comes back in time.
        Unheard,
        /// The frames arrive last first.
        Reversed,
    }

    impl<const KEEP: usize> Bulk<KEEP> {
        // TRLC-LINKS: REQ-SDK-023
        fn new() -> Self {
            let mut b = Bulk {
                tx: Endpoint::new(),
                rx: Endpoint::new(),
                sent: 0..,
                got: 0..,
            };
            b.rx.max_window = u8::try_from(KEEP).unwrap();
            b.answer();
            b
        }

        // TRLC-LINKS: REQ-SDK-022
        fn send(&mut self, n: usize) {
            for word in self.sent.by_ref().take(n) {
                assert!(self.tx.send(1, &[word; MAX_PAYLOAD - 1]));
            }
        }

        /// The sender's next `n` frames.
        // TRLC-LINKS: REQ-SDK-022
        fn frames(&mut self, n: usize) -> Vec<Frame> {
            let mut all = vec![[0; FRAME_WORDS]; n];
            all.iter_mut().for_each(|f| self.tx.next_frame(f));
            all
        }

        /// Frames arrive; every message that comes out is the next one, whole.
        // TRLC-LINKS: REQ-SDK-022
        fn deliver<'a>(&mut self, frames: impl IntoIterator<Item = &'a Frame>) {
            let mut buf = [0; MAX_PAYLOAD - 1];
            for f in frames {
                self.rx.on_frame(f);
                while let Some(m) = self.rx.recv(&mut buf) {
                    assert_eq!(m, (1, MAX_PAYLOAD - 1));
                    assert_eq!(Some(buf), self.got.next().map(|w| [w; MAX_PAYLOAD - 1]));
                }
            }
        }

        /// The peer's next frame arrives.
        // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
        fn answer(&mut self) {
            let mut f = [0; FRAME_WORDS];
            self.rx.next_frame(&mut f);
            self.tx.on_frame(&f);
        }

        /// The peer's frames arrive with an old acknowledgement until the sender must repeat.
        // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
        fn no_progress(&mut self) {
            let real = self.rx.rx_seq;
            self.rx.rx_seq = self.tx.acked;
            (0..=RETX_FRAMES).for_each(|_| self.answer());
            self.rx.rx_seq = real;
        }

        /// A full window meets `fate`; the frames sent again bring what is missing, and nothing
        /// twice.
        // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
        fn round(&mut self, fate: Fate) {
            self.send(KEEP);
            self.send(1);
            let w = self.frames(KEEP);
            assert_eq!(self.frames(1)[0][2] & 0xFFFF, 0, "beyond the window");
            match fate {
                Fate::Lost(k) => {
                    let (before, rest) = w.split_at(k);
                    self.deliver(before.iter().chain(&rest[1..]));
                }
                Fate::LostTwice => {
                    self.deliver(&w[1..]);
                    self.no_progress();
                    let again = self.frames(KEEP);
                    self.deliver(&again[1..]);
                }
                Fate::Unheard => self.deliver(&w),
                Fate::Reversed => self.deliver(w.iter().rev()),
            }
            self.no_progress();
            let again = self.frames(KEEP);
            self.deliver(&again);
            self.answer();
            let last = self.frames(1);
            self.deliver(&last);
            self.answer();
            assert_eq!(self.got, self.sent, "{fate:?} before {}", self.tx.next_seq);
            assert_eq!(self.tx.outstanding(), 0);
        }
    }

    /// Every fate of a full window, begun at every sequence number.
    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
    fn full_windows<const KEEP: usize>() {
        let mut b = Bulk::<KEEP>::new();
        let fates = (0..KEEP).map(Fate::Lost);
        for fate in fates.chain([Fate::LostTwice, Fate::Unheard, Fate::Reversed]) {
            // a round takes KEEP + 1 sequence numbers, an odd number: 256 rounds begin at each
            (0..256).for_each(|_| b.round(fate));
        }
    }

    // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
    #[test]
    fn a_full_window_arrives_once_and_in_order_whatever_is_lost() {
        full_windows::<4>();
        full_windows::<8>();
        full_windows::<16>();
    }

    // TRLC-LINKS: REQ-SDK-023
    #[test]
    fn a_kept_frame_takes_1008_bytes() {
        let size = [
            size_of::<Endpoint<512, 1024, 4>>(),
            size_of::<Endpoint<512, 1024, 8>>(),
            size_of::<Endpoint<512, 1024, 16>>(),
        ];
        assert_eq!(size, [size[0], size[0] + 4 * 1008, size[0] + 12 * 1008]);
    }

    /// A healthy link in trouble: one frame in `loss` is lost in each direction, at random, and
    /// the firmware takes its messages only now and then.
    struct Slow<const KEEP: usize> {
        tx: Endpoint<1025, 8, KEEP>,
        rx: Endpoint<8, 1024>,
        loss: u32,
        seed: u32,
        sent: RangeFrom<u32>,
        got: RangeFrom<u32>,
    }

    impl<const KEEP: usize> Slow<KEEP> {
        // TRLC-LINKS: REQ-SDK-022
        fn new(loss: u32) -> Self {
            Slow {
                tx: Endpoint::new(),
                rx: Endpoint::new(),
                loss,
                seed: 1,
                sent: 0..,
                got: 0..,
            }
        }

        /// Whether the next frame arrives (xorshift).
        // TRLC-LINKS: REQ-SDK-022
        fn arrives(&mut self) -> bool {
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 17;
            self.seed ^= self.seed << 5;
            !self.seed.is_multiple_of(self.loss)
        }

        /// One frame each way; the sender always has one of the longest messages to send.
        // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
        fn step(&mut self) {
            let mut f = [0; FRAME_WORDS];
            if self.tx.out_len == 0 {
                let word = self.sent.next().unwrap();
                assert!(self.tx.send(1, &[word; LONGEST]));
            }
            self.tx.next_frame(&mut f);
            if self.arrives() {
                let rx = self.rx.on_frame(&f);
                assert_ne!(rx, Rx::Violation, "message {:?}, KEEP {KEEP}", self.got);
            }
            self.rx.next_frame(&mut f);
            if self.arrives() {
                self.tx.on_frame(&f);
            }
        }

        /// `frames` frames each way; the firmware takes its messages after every `busy` of them.
        // TRLC-LINKS: REQ-SDK-022, REQ-SDK-023
        fn run(&mut self, frames: u32, busy: u32) {
            let mut buf = [0; LONGEST];
            for k in 0..frames {
                self.step();
                while k.is_multiple_of(busy) && self.rx.recv(&mut buf).is_some() {
                    assert_eq!(Some(buf), self.got.next().map(|w| [w; LONGEST]));
                }
            }
        }
    }

    /// Every message arrives, whatever is lost and however late the firmware takes it.
    // TRLC-LINKS: REQ-SDK-022
    fn slow_link<const KEEP: usize>() {
        // every fifth frame is lost, and the window stays closed for a second at a time
        let mut l = Slow::<KEEP>::new(5);
        l.run(100_000, 2_500);
        assert!(l.got.start >= 39, "{:?}", l.got);
        // half of the frames are lost: a message in a thousand takes more than 256 of them
        let mut l = Slow::<KEEP>::new(2);
        l.run(1_000_000, 1);
        assert!(l.got.start > 6_000, "{:?}", l.got);
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn a_slow_but_healthy_link_is_not_broken() {
        slow_link::<4>();
        slow_link::<8>();
        slow_link::<16>();
    }

    // TRLC-LINKS: REQ-SDK-022
    #[test]
    fn find_frame_in_stream() {
        let mut f = [0u32; FRAME_WORDS];
        build(
            &mut f,
            &Header {
                kind: 0,
                epoch: 0,
                seq: 0,
                ack: 0,
                window: 1,
                count: 9,
                len: 0,
            },
            &[],
        );
        let mut s = vec![0u32; 700];
        s[123..123 + FRAME_WORDS].copy_from_slice(&f);
        assert_eq!(find_frame(&s, 0..400), Some(123));
        s[123 + 255] ^= 1;
        assert_eq!(find_frame(&s, 0..400), None);
    }
}
