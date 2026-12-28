// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! The SDK's own M4 ↔ M0APP mailbox (ADR-SDK-MAILBOX). This layout is our design, not taken
//! from any other firmware: spec 02 §6 only fixes the signalling (DMB; SEV; the receiver
//! clears its CREG TXEV latch) and leaves the shared-memory layout to the firmware.
//!
//! Layout, at [`BASE`] (top 4 KiB of AHB SRAM, above any M0 image):
//!
//! | offset | size | field |
//! |---|---|---|
//! | 0x000 | 4 | magic [`MAGIC`] (written last by the M4 during [`init`]) |
//! | 0x004 | 4 | layout version [`VERSION`] |
//! | 0x008 | 4 | heartbeat of the M0APP ([`Mailbox::beat`]); an M0 image without it leaves 0 |
//! | 0x00C | 4 | reserved, 0 |
//! | 0x010 | 0x7F8 | ring M4 → M0 |
//! | 0x808 | 0x7F8 | ring M0 → M4 (ends at 0x1000, the end of the block) |
//!
//! Ring: `head` u32 (write index, written only by the producer), `tail` u32 (read index,
//! written only by the consumer), both in `0..RING_DATA`, then [`RING_DATA`] data bytes.
//! Used bytes are `(head − tail) mod RING_DATA`; one byte stays free, so `head == tail` means
//! empty. A message is `{u16 type, u16 len, len bytes, pad to 4}` and is published by one store
//! to `head` after a DMB. Single producer, single consumer: no locks.
//!
//! Layout version 2: version 1 had 0x800-byte rings whose second one ran 16 bytes past the
//! block (beyond AHB SRAM), and free-running indices whose `mod RING_DATA` jumped when the u32
//! wrapped. Every byte offset is now `RING_OFF[r] + 8 + (i mod RING_DATA)`, which the const
//! assertions below and the test `every_offset_in_bounds` keep inside the block.

/// Base address (spec 02 §2: the top of AHB SRAM is free for a mailbox).
pub const BASE: usize = 0x2000_F000;
/// Total size.
pub const SIZE: usize = 0x1000;
pub const MAGIC: u32 = 0x4D42_5831; // "MBX1" read as bytes 31 58 42 4D
pub const VERSION: u32 = 2;
const HEARTBEAT: usize = 0x008;
const RING_OFF: [usize; 2] = [0x010, 0x010 + RING_SIZE];
const RING_SIZE: usize = (SIZE - 0x10) / 2;
/// Data bytes per ring.
pub const RING_DATA: usize = RING_SIZE - 8;

// The two rings lie inside the block, one after the other, and stay word aligned.
const _: () = assert!(RING_OFF[0] + RING_SIZE <= RING_OFF[1]);
const _: () = assert!(RING_OFF[1] + RING_SIZE <= SIZE);
const _: () = assert!(
    RING_OFF[1].is_multiple_of(4) && RING_SIZE.is_multiple_of(4) && RING_DATA.is_multiple_of(4)
);
// A largest message (header + payload, padded) fits a ring with its one free byte.
const _: () = assert!(4 + MAX_PAYLOAD + 3 < RING_DATA);
/// Largest message payload.
pub const MAX_PAYLOAD: usize = 1024;

/// Ring direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    M4ToM0 = 0,
    M0ToM4 = 1,
}

/// A view of the mailbox block at some address (the real one at [`BASE`], or a test buffer).
#[derive(Clone, Copy, Debug)]
pub struct Mailbox {
    base: *mut u8,
}

// SAFETY: the block is shared memory designed for concurrent use by two cores; all accesses
// are volatile and ordered by DMB per the protocol above.
unsafe impl Send for Mailbox {}

/// Errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not enough free space in the ring for the message now.
    Full,
    TooLong,
    /// Magic or version missing: the M4 has not initialised the block.
    NotInitialised,
    /// The ring contents are inconsistent (length beyond available bytes).
    Corrupt,
}

impl Mailbox {
    /// The mailbox at [`BASE`].
    ///
    /// # Safety
    /// The 4 KiB at [`BASE`] must be reserved for the mailbox in both cores' linker scripts.
    // TRLC-LINKS: REQ-SDK-112
    pub const unsafe fn at_base() -> Self {
        Self {
            base: BASE as *mut u8,
        }
    }

    /// A mailbox over arbitrary memory of [`SIZE`] bytes, 4-byte aligned.
    ///
    /// # Safety
    /// `base` must point to `SIZE` writable bytes that outlive the view.
    // TRLC-LINKS: REQ-SDK-112
    pub const unsafe fn at(base: *mut u8) -> Self {
        Self { base }
    }

    /// Header words: magic/version/reserved (0..16) and the two ring index pairs; every caller
    /// passes one of those constant offsets, all `+ 4 <= SIZE` (const assertions above).
    // TRLC-LINKS: REQ-SDK-112
    fn word(&self, off: usize) -> *mut u32 {
        debug_assert!(off.is_multiple_of(4) && off + 4 <= SIZE);
        // SAFETY: `off` is one of the fixed header offsets (0, 4, 8, 12, RING_OFF[r],
        // RING_OFF[r] + 4), each 4-aligned with `off + 4 <= SIZE`; `base` points to SIZE bytes,
        // 4-aligned (contract of `at` / `at_base`).
        unsafe { self.base.add(off).cast::<u32>() }
    }
    // TRLC-LINKS: REQ-SDK-112
    fn get(&self, off: usize) -> u32 {
        // SAFETY: see `word`.
        unsafe { core::ptr::read_volatile(self.word(off)) }
    }
    // TRLC-LINKS: REQ-SDK-112
    fn put(&self, off: usize, v: u32) {
        // SAFETY: see `word`.
        unsafe { core::ptr::write_volatile(self.word(off), v) }
    }
    // TRLC-LINKS: REQ-SDK-112
    fn byte_put(&self, ring: usize, i: usize, b: u8) {
        let off = data_off(ring, i);
        // SAFETY: `data_off` < SIZE for every input (test `every_offset_in_bounds`, Kani
        // `proof_data_off_in_bounds`), and `base` points to SIZE bytes (contract of `at`).
        let p = unsafe { self.base.add(off) };
        // SAFETY: `p` is inside the block (above); a byte write of shared memory.
        unsafe { core::ptr::write_volatile(p, b) }
    }
    // TRLC-LINKS: REQ-SDK-112
    fn byte_get(&self, ring: usize, i: usize) -> u8 {
        let off = data_off(ring, i);
        // SAFETY: as for `byte_put`.
        let p = unsafe { self.base.add(off) };
        // SAFETY: as for `byte_put`.
        unsafe { core::ptr::read_volatile(p) }
    }

    /// The ring's (head, tail) indices, or `Corrupt` if either is outside `0..RING_DATA`
    /// (the other core writes them).
    // TRLC-LINKS: REQ-SDK-114
    fn indices(&self, ring: usize) -> Result<(usize, usize), Error> {
        let head = self.get(RING_OFF[ring]) as usize;
        let tail = self.get(RING_OFF[ring] + 4) as usize;
        if head >= RING_DATA || tail >= RING_DATA {
            return Err(Error::Corrupt);
        }
        Ok((head, tail))
    }

    /// M4, before releasing the M0: clear both rings, then write version and magic.
    // ENGMODEL-LINKS: SM-SDK-HAL-MBX, STATE-SDK-HAL-MBX-UNINIT, STATE-SDK-HAL-MBX-EMPTY, TR-SDK-HAL-MBX-INIT
    // ENGMODEL-LINKS: EVT-SDK-HAL-MBX-INIT, IF-SDK-HAL-MAILBOX, FLOW-SDK-HAL-INTER-CORE-MESSAGE, DO-SDK-HAL-MAILBOX-MESSAGE
    // TRLC-LINKS: REQ-SDK-112, REQ-SDK-114
    pub fn init(&self) {
        self.put(0, 0);
        for r in RING_OFF {
            self.put(r, 0);
            self.put(r + 4, 0);
        }
        self.put(4, VERSION);
        self.put(HEARTBEAT, 0);
        self.put(12, 0);
        fence();
        self.put(0, MAGIC);
        fence();
    }

    /// M0APP: one more turn of its main loop. Only the M0APP writes this word after
    /// [`Self::init`].
    // TRLC-LINKS: REQ-SDK-112
    pub fn beat(&self) {
        if self.is_initialised() {
            self.put(HEARTBEAT, self.get(HEARTBEAT).wrapping_add(1));
        }
    }

    /// M4: the count of [`Self::beat`]; it moves as long as the M0APP's main loop turns.
    // TRLC-LINKS: REQ-SDK-112
    pub fn heartbeat(&self) -> u32 {
        self.get(HEARTBEAT)
    }

    // TRLC-LINKS: REQ-SDK-114
    pub fn is_initialised(&self) -> bool {
        self.get(0) == MAGIC && self.get(4) == VERSION
    }

    /// Bytes free in a ring (one byte always stays free); 0 if its indices are corrupt.
    // TRLC-LINKS: REQ-SDK-113
    pub fn free(&self, dir: Dir) -> usize {
        match self.indices(dir as usize) {
            Ok((head, tail)) => RING_DATA - 1 - used(head, tail),
            Err(_) => 0,
        }
    }

    /// Producer: append one message. The caller then signals the other core
    /// (`reset::signal_other_core`).
    // ENGMODEL-LINKS: STATE-SDK-HAL-MBX-NONEMPTY, TR-SDK-HAL-MBX-SEND-UNINIT, TR-SDK-HAL-MBX-SEND-FIRST, TR-SDK-HAL-MBX-SEND
    // ENGMODEL-LINKS: TR-SDK-HAL-MBX-SEND-FULL, EVT-SDK-HAL-MBX-SEND, IF-SDK-HAL-MAILBOX, DO-SDK-HAL-MAILBOX-MESSAGE
    // TRLC-LINKS: REQ-SDK-112, REQ-SDK-113, REQ-SDK-114
    pub fn send(&self, dir: Dir, ty: u16, payload: &[u8]) -> Result<(), Error> {
        if !self.is_initialised() {
            return Err(Error::NotInitialised);
        }
        if payload.len() > MAX_PAYLOAD {
            return Err(Error::TooLong);
        }
        let total = (4 + payload.len() + 3) & !3;
        let ring = dir as usize;
        let (head, tail) = self.indices(ring)?;
        if RING_DATA - 1 - used(head, tail) < total {
            return Err(Error::Full);
        }
        let hdr = (ty as u32) | ((payload.len() as u32) << 16);
        for (i, b) in hdr.to_le_bytes().iter().chain(payload.iter()).enumerate() {
            self.byte_put(ring, head + i, *b);
        }
        for i in 4 + payload.len()..total {
            self.byte_put(ring, head + i, 0);
        }
        fence();
        self.put(RING_OFF[ring], index_word((head + total) % RING_DATA));
        Ok(())
    }

    /// Consumer: take one message into `buf`; returns (type, payload length). Payload bytes
    /// beyond `buf` are dropped.
    // ENGMODEL-LINKS: TR-SDK-HAL-MBX-RECV-UNINIT, TR-SDK-HAL-MBX-RECV, TR-SDK-HAL-MBX-RECV-LAST, EVT-SDK-HAL-MBX-RECV
    // ENGMODEL-LINKS: IF-SDK-HAL-MAILBOX, DO-SDK-HAL-MAILBOX-MESSAGE
    // TRLC-LINKS: REQ-SDK-112, REQ-SDK-114
    pub fn recv(&self, dir: Dir, buf: &mut [u8]) -> Result<Option<(u16, usize)>, Error> {
        if !self.is_initialised() {
            return Err(Error::NotInitialised);
        }
        let ring = dir as usize;
        let (head, tail) = self.indices(ring)?;
        fence();
        let avail = used(head, tail);
        if avail == 0 {
            return Ok(None);
        }
        let (ty, len, total) = self.header(ring, tail, avail)?;
        for (i, b) in buf.iter_mut().take(len).enumerate() {
            *b = self.byte_get(ring, tail + 4 + i);
        }
        fence();
        self.put(RING_OFF[ring] + 4, index_word((tail + total) % RING_DATA));
        Ok(Some((ty, len)))
    }

    /// The message header at `tail` of a ring holding `avail` bytes: (type, payload length,
    /// padded message length), or `Corrupt` when it does not fit what is available.
    // TRLC-LINKS: REQ-SDK-112, REQ-SDK-114
    fn header(&self, ring: usize, tail: usize, avail: usize) -> Result<(u16, usize, usize), Error> {
        if avail < 4 {
            return Err(Error::Corrupt);
        }
        let mut h = [0u8; 4];
        for (i, b) in h.iter_mut().enumerate() {
            *b = self.byte_get(ring, tail + i);
        }
        let hdr = u32::from_le_bytes(h);
        let (ty, len) = (hdr as u16, (hdr >> 16) as usize);
        let total = (4 + len + 3) & !3;
        if len > MAX_PAYLOAD || total > avail {
            return Err(Error::Corrupt);
        }
        Ok((ty, len, total))
    }
}

/// Byte offset in the block of index `i` (any value) of ring `ring` (0 or 1).
// TRLC-LINKS: REQ-SDK-112
fn data_off(ring: usize, i: usize) -> usize {
    RING_OFF[ring & 1] + 8 + i % RING_DATA
}

/// A ring index (< RING_DATA = 0x7F0) as the stored u32.
#[expect(
    clippy::cast_possible_truncation,
    reason = "i < RING_DATA = 0x7F0 fits a u32"
)]
// TRLC-LINKS: REQ-SDK-112
fn index_word(i: usize) -> u32 {
    debug_assert!(i < RING_DATA);
    i as u32
}

/// Bytes in use for indices in `0..RING_DATA`.
// TRLC-LINKS: REQ-SDK-112, REQ-SDK-113
fn used(head: usize, tail: usize) -> usize {
    (head + RING_DATA - tail) % RING_DATA
}

/// Kani: the byte offset stays inside the block for every ring and index.
// TRLC-LINKS: REQ-SDK-010, REQ-SDK-112
#[cfg(kani)]
#[kani::proof]
fn proof_data_off_in_bounds() {
    let ring: usize = kani::any();
    let i: usize = kani::any();
    assert!(data_off(ring, i) < SIZE);
}

// TRLC-LINKS: REQ-SDK-112
#[inline(always)]
fn fence() {
    #[cfg(target_arch = "arm")]
    cortex_m::asm::dmb();
    #[cfg(not(target_arch = "arm"))]
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(4))]
    struct Mem([u8; SIZE]);

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-112, REQ-SDK-114
    #[test]
    fn roundtrip_and_wrap() {
        let mut m = Box::new(Mem([0xAA; SIZE]));
        // SAFETY: `m` is SIZE bytes, 4-aligned (repr(align(4))), and outlives `mb`.
        let mb = unsafe { Mailbox::at(m.0.as_mut_ptr()) };
        assert_eq!(mb.send(Dir::M4ToM0, 1, b"x"), Err(Error::NotInitialised));
        mb.init();
        let mut buf = [0u8; 64];
        assert_eq!(mb.recv(Dir::M4ToM0, &mut buf), Ok(None));
        // Many messages of odd lengths to force wrap-around.
        for i in 0..1000u32 {
            let p: Vec<u8> = (0..(i % 37) as u8).collect();
            mb.send(Dir::M4ToM0, i as u16, &p).unwrap();
            let (ty, n) = mb.recv(Dir::M4ToM0, &mut buf).unwrap().unwrap();
            assert_eq!((ty, &buf[..n]), (i as u16, &p[..]));
        }
        assert_eq!(mb.free(Dir::M4ToM0), RING_DATA - 1);
        assert_eq!(mb.recv(Dir::M0ToM4, &mut buf), Ok(None));
    }

    // TRLC-LINKS: REQ-SDK-112
    #[test]
    fn heartbeat_counts_and_leaves_the_rings_alone() {
        let mut m = Box::new(Mem([0xAA; SIZE]));
        // SAFETY: `m` is SIZE bytes, 4-aligned (repr(align(4))), and outlives `mb`.
        let mb = unsafe { Mailbox::at(m.0.as_mut_ptr()) };
        mb.beat();
        assert_eq!(mb.heartbeat(), 0xAAAA_AAAA, "nothing written before init");
        mb.init();
        mb.send(Dir::M0ToM4, 7, b"abc").unwrap();
        for n in 0..3 {
            assert_eq!(mb.heartbeat(), n);
            mb.beat();
        }
        let mut buf = [0u8; 8];
        assert_eq!(mb.recv(Dir::M0ToM4, &mut buf), Ok(Some((7, 3))));
    }

    // TRLC-LINKS: REQ-SDK-113
    #[test]
    fn full() {
        let mut m = Box::new(Mem([0; SIZE]));
        // SAFETY: `m` is SIZE bytes, 4-aligned (repr(align(4))), and outlives `mb`.
        let mb = unsafe { Mailbox::at(m.0.as_mut_ptr()) };
        mb.init();
        let p = [7u8; 1000];
        mb.send(Dir::M0ToM4, 2, &p).unwrap();
        mb.send(Dir::M0ToM4, 2, &p).unwrap();
        assert_eq!(mb.send(Dir::M0ToM4, 2, &p), Err(Error::Full));
        assert_eq!(mb.send(Dir::M0ToM4, 2, &[0; 1025]), Err(Error::TooLong));
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-112
    #[test]
    fn every_offset_in_bounds() {
        // data_off depends on i only through i % RING_DATA: checking every residue (and the
        // extremes) for both rings covers every input.
        for ring in 0..4 {
            for i in (0..RING_DATA).chain([usize::MAX, usize::MAX - 1, u32::MAX as usize]) {
                let o = data_off(ring, i);
                assert!(
                    o < SIZE && o >= RING_OFF[ring & 1] + 8,
                    "ring {ring} i {i}: {o:#x}"
                );
            }
        }
    }

    /// A mailbox under random traffic and the messages sent but not yet received, per ring.
    struct Traffic {
        mb: Mailbox,
        buf: [u8; MAX_PAYLOAD],
        queued: [std::collections::VecDeque<(u16, Vec<u8>)>; 2],
        bytes: usize,
    }

    impl Traffic {
        /// Send a `len`-byte message of type `step`; a full ring drops it.
        fn send(&mut self, dir: Dir, step: u32, len: usize) {
            let p: Vec<u8> = (0..len).map(|k| (k as u32 ^ step) as u8).collect();
            match self.mb.send(dir, step as u16, &p) {
                Ok(()) => {
                    self.bytes += len;
                    self.queued[dir as usize].push_back((step as u16, p));
                }
                Err(Error::Full) => {}
                Err(e) => panic!("send: {e:?}"),
            }
        }

        /// Receive one message, if any, and check it is the oldest one sent; false when empty.
        fn recv(&mut self, dir: Dir) -> bool {
            let Some((ty, n)) = self.mb.recv(dir, &mut self.buf).unwrap() else {
                return false;
            };
            let (want_ty, want) = self.queued[dir as usize]
                .pop_front()
                .expect("unexpected message");
            assert_eq!((ty, &self.buf[..n]), (want_ty, &want[..]));
            true
        }

        /// Receive everything left in both directions.
        fn drain(&mut self) {
            for dir in [Dir::M4ToM0, Dir::M0ToM4] {
                while self.recv(dir) {}
                assert!(self.queued[dir as usize].is_empty());
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-112
    #[test]
    fn random_traffic_stays_inside_the_block() {
        // The block inside a larger buffer with guard areas on both sides.
        const GUARD: usize = 256;
        #[repr(align(4))]
        struct Big([u8; GUARD + SIZE + GUARD]);
        let mut m = Box::new(Big([0x5A; GUARD + SIZE + GUARD]));
        let base = m.0[GUARD..].as_mut_ptr();
        // SAFETY: GUARD is a multiple of 4: the view is 4-aligned, SIZE bytes inside `m`, and
        // `m` outlives it.
        let mb = unsafe { Mailbox::at(base) };
        mb.init();
        let mut rng = 0x1234_5678u32;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng
        };
        let mut t = Traffic {
            mb,
            buf: [0u8; MAX_PAYLOAD],
            queued: Default::default(),
            bytes: 0,
        };
        // Miri took 55 minutes for the full number; a tenth still wraps each ring many times.
        let steps: u32 = if cfg!(miri) { 2_000 } else { 20_000 };
        for step in 0..steps {
            let dir = if next() & 1 == 0 {
                Dir::M4ToM0
            } else {
                Dir::M0ToM4
            };
            if next() % 3 != 0 {
                let len = (next() as usize) % (MAX_PAYLOAD + 1);
                t.send(dir, step, len);
            } else {
                t.recv(dir);
            }
        }
        t.drain();
        let bytes = t.bytes;
        let wraps = steps as usize / 200;
        assert!(bytes > wraps * RING_DATA, "many wraps: {bytes} bytes");
        assert!(
            m.0[..GUARD].iter().all(|&b| b == 0x5A),
            "guard before the block written"
        );
        assert!(
            m.0[GUARD + SIZE..].iter().all(|&b| b == 0x5A),
            "guard after the block written"
        );
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-114
    #[test]
    fn corrupt_indices_are_refused() {
        let mut m = Box::new(Mem([0; SIZE]));
        // SAFETY: `m` is SIZE bytes, 4-aligned (repr(align(4))), and outlives `mb`.
        let mb = unsafe { Mailbox::at(m.0.as_mut_ptr()) };
        mb.init();
        mb.put(RING_OFF[1], RING_DATA as u32); // head out of range (written by the other core)
        assert_eq!(mb.recv(Dir::M0ToM4, &mut [0; 8]), Err(Error::Corrupt));
        assert_eq!(mb.send(Dir::M0ToM4, 1, b"x"), Err(Error::Corrupt));
        assert_eq!(mb.free(Dir::M0ToM4), 0);
    }
}
