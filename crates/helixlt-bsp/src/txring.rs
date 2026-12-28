// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Bounded transmit queue for the UART links (MIDI, panel): whole messages are queued or
//! refused (and counted), bytes leave through the UART FIFO from `service()` without ever
//! waiting (UM10503 ch. 40/41 THRE interrupt). Pure logic.

/// A byte ring of `N` bytes (one slot stays free).
pub struct TxRing<const N: usize> {
    buf: [u8; N],
    head: usize,
    tail: usize,
    /// Messages refused because they did not fit.
    pub dropped: u32,
}

impl<const N: usize> Default for TxRing<N> {
    // TRLC-LINKS: REQ-SDK-212
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> TxRing<N> {
    // TRLC-LINKS: REQ-SDK-212
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            head: 0,
            tail: 0,
            dropped: 0,
        }
    }

    /// Bytes waiting.
    // TRLC-LINKS: REQ-SDK-212
    pub fn len(&self) -> usize {
        (self.head + N - self.tail) % N
    }

    // TRLC-LINKS: REQ-SDK-212
    pub fn is_empty(&self) -> bool {
        self.head == self.tail
    }

    /// Room for this many more bytes.
    // TRLC-LINKS: REQ-SDK-212
    pub fn room(&self) -> usize {
        N - 1 - self.len()
    }

    /// Queue all of `bytes`, or nothing (then `dropped` counts it). Never waits.
    // TRLC-LINKS: REQ-SDK-212, REQ-SDK-213
    pub fn push(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() > self.room() {
            self.dropped = self.dropped.wrapping_add(1);
            return false;
        }
        for &b in bytes {
            self.buf[self.head] = b;
            self.head = (self.head + 1) % N;
        }
        true
    }

    // TRLC-LINKS: REQ-SDK-212
    pub fn pop(&mut self) -> Option<u8> {
        if self.is_empty() {
            return None;
        }
        let b = self.buf[self.tail];
        self.tail = (self.tail + 1) % N;
        Some(b)
    }
}

/// Single-producer single-consumer byte ring shared between an interrupt handler and the
/// main context (one side only pushes, the other only pops), without masking interrupts:
/// each side writes only its own index (release) and reads the other's (acquire).
pub struct SpscRing<const N: usize> {
    buf: core::cell::UnsafeCell<[u8; N]>,
    head: core::sync::atomic::AtomicUsize,
    tail: core::sync::atomic::AtomicUsize,
    /// Messages (push) or bytes (push_byte) refused because the ring was full.
    pub dropped: core::sync::atomic::AtomicU32,
}

// SAFETY: the producer writes only `buf[head]` then publishes `head`; the consumer reads only
// `buf[tail]` below the published `head`, then publishes `tail`. One producer, one consumer.
unsafe impl<const N: usize> Sync for SpscRing<N> {}

impl<const N: usize> SpscRing<N> {
    // TRLC-LINKS: REQ-SDK-212
    pub const fn new() -> Self {
        use core::sync::atomic::{AtomicU32, AtomicUsize};
        Self {
            buf: core::cell::UnsafeCell::new([0; N]),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            dropped: AtomicU32::new(0),
        }
    }

    // TRLC-LINKS: REQ-SDK-212
    pub fn len(&self) -> usize {
        use core::sync::atomic::Ordering::Acquire;
        (self.head.load(Acquire) + N - self.tail.load(Acquire)) % N
    }

    // TRLC-LINKS: REQ-SDK-212
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Producer: queue all of `bytes` or nothing (counted in `dropped`).
    // TRLC-LINKS: REQ-SDK-212, REQ-SDK-213
    pub fn push(&self, bytes: &[u8]) -> bool {
        use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
        let head = self.head.load(Relaxed);
        let tail = self.tail.load(Acquire);
        let room = N - 1 - (head + N - tail) % N;
        if bytes.len() > room {
            // Only the producer counts (no read-modify-write atomics on Armv6-M).
            self.dropped
                .store(self.dropped.load(Relaxed).wrapping_add(1), Relaxed);
            return false;
        }
        let mut h = head;
        for &b in bytes {
            // SAFETY: slot `h` is outside the consumer's readable range until `head` moves.
            unsafe { (*self.buf.get())[h] = b };
            h = (h + 1) % N;
        }
        self.head.store(h, Release);
        true
    }

    /// Producer: count a byte it could not queue (e.g. a receive error).
    // TRLC-LINKS: REQ-SDK-212, REQ-SDK-213
    pub fn count_drop(&self) {
        use core::sync::atomic::Ordering::Relaxed;
        self.dropped
            .store(self.dropped.load(Relaxed).wrapping_add(1), Relaxed);
    }

    /// Consumer: next byte.
    // TRLC-LINKS: REQ-SDK-212
    pub fn pop(&self) -> Option<u8> {
        use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
        let tail = self.tail.load(Relaxed);
        if tail == self.head.load(Acquire) {
            return None;
        }
        // SAFETY: `tail` is below the published `head`: the producer no longer writes it.
        let b = unsafe { (*self.buf.get())[tail] };
        self.tail.store((tail + 1) % N, Release);
        Some(b)
    }
}

impl<const N: usize> Default for SpscRing<N> {
    // TRLC-LINKS: REQ-SDK-212
    fn default() -> Self {
        Self::new()
    }
}

/// The bytes a [`proof_spsc_indices`] ring should hold: written at `head`, read at `tail`.
#[cfg(kani)]
struct SpscModel {
    bytes: [u8; 8],
    head: usize,
    tail: usize,
}

#[cfg(kani)]
impl SpscModel {
    /// Push `b`; the ring refuses it only when it holds 3 bytes.
    fn push(&mut self, r: &SpscRing<4>, b: u8) {
        if r.push(&[b]) {
            self.bytes[self.head % 8] = b;
            self.head += 1;
        } else {
            assert!(self.head - self.tail == 3);
        }
    }

    /// Pop; the ring returns the oldest byte, or nothing only when empty.
    fn pop(&mut self, r: &SpscRing<4>) {
        if let Some(b) = r.pop() {
            assert!(self.head > self.tail && self.bytes[self.tail % 8] == b);
            self.tail += 1;
        } else {
            assert!(self.head == self.tail);
        }
    }
}

/// Kani: any sequence of pushes and pops on a small ring keeps both indices below N, never
/// loses or reorders bytes, and `len` stays within N − 1 (single context; the cross-context
/// ordering is the Release/Acquire protocol documented on the type).
// TRLC-LINKS: REQ-SDK-212
#[cfg(kani)]
#[kani::proof]
#[kani::unwind(10)]
fn proof_spsc_indices() {
    let r: SpscRing<4> = SpscRing::new();
    let mut m = SpscModel {
        bytes: [0u8; 8],
        head: 0,
        tail: 0,
    };
    for _ in 0..8 {
        if kani::any() {
            m.push(&r, kani::any());
        } else {
            m.pop(&r);
        }
        assert!(r.len() == m.head - m.tail && r.len() <= 3);
    }
    kani::cover!(m.head - m.tail == 3 && m.tail > 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Message `k` of the cross-thread test: its number in two bytes, then a marker.
    fn message(k: u32) -> [u8; 3] {
        [(k & 0xFF) as u8, ((k >> 8) & 0xFF) as u8, 0xA5]
    }

    /// Push messages 0 .. n, retrying while the ring is full.
    fn produce(r: &SpscRing<64>, n: u32) {
        let mut sent = 0u32;
        while sent < n {
            if r.push(&message(sent)) {
                sent += 1;
            }
        }
    }

    /// Popped bytes reassembled into messages, each checked against the next number.
    struct Reassembly {
        buf: [u8; 3],
        k: usize,
        got: u32,
    }

    impl Reassembly {
        fn byte(&mut self, b: u8) {
            self.buf[self.k] = b;
            self.k += 1;
            if self.k == 3 {
                assert_eq!(self.buf, message(self.got));
                self.got += 1;
                self.k = 0;
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-212
    #[test]
    fn spsc_ring_across_threads() {
        static R: SpscRing<64> = SpscRing::new();
        let prod = std::thread::spawn(|| produce(&R, 10_000));
        let mut rx = Reassembly {
            buf: [0u8; 3],
            k: 0,
            got: 0,
        };
        while rx.got < 10_000 {
            if let Some(b) = R.pop() {
                rx.byte(b);
            }
        }
        prod.join().unwrap();
        assert!(R.is_empty());
    }

    // TRLC-LINKS: REQ-SDK-212, REQ-SDK-213
    #[test]
    fn whole_messages_or_nothing() {
        let mut r = TxRing::<8>::new();
        assert!(r.push(&[1, 2, 3, 4, 5]));
        assert!(!r.push(&[6, 7, 8]), "only 2 free");
        assert_eq!(r.dropped, 1);
        assert!(r.push(&[6, 7]));
        let out: Vec<u8> = core::iter::from_fn(|| r.pop()).collect();
        assert_eq!(out, [1, 2, 3, 4, 5, 6, 7]);
        assert!(r.is_empty() && r.room() == 7);
    }
}
