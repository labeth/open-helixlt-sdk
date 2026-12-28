// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! What a hostile DSP can do to the host's end of the link: valid frames with any header and any
//! payload. The endpoint must not panic, and must not wait without limit for a message: it is
//! delivered, or the stream is reported as broken.
//!
//! Input: for each frame its kind and epoch, a sequence number (below 0xC0 the right one),
//! acknowledgement, window, the number of words, then the words.
#![no_main]
use helixlt_bsp::ohl::{build, kind, Endpoint, Frame, Header, Rx, FRAME_WORDS, MESSAGE_FRAMES};
use libfuzzer_sys::fuzz_target;

/// The host's endpoint as open-helixlt-firmware has it, and the count of its peer's frames.
struct Link {
    host: Endpoint<512, 1024>,
    count: u16,
}

/// The first bytes of a frame in the input.
type Head = [u8; 5];

impl Link {
    /// One frame; false when the stream is broken.
    // TRLC-LINKS: REQ-SDK-022
    fn frame(&mut self, [how, seq, ack, window, _]: Head, words: &[u32]) -> bool {
        let next = self.host.state().4.wrapping_add(1);
        self.count = self.count.wrapping_add(1);
        let h = Header {
            kind: if how < 0xE0 { kind::DATA } else { how & 0xF },
            epoch: u8::from(how == 0xDF),
            seq: if seq < 0xC0 { next } else { seq },
            ack,
            window,
            count: self.count,
            len: 0,
        };
        let mut f: Frame = [0; FRAME_WORDS];
        build(&mut f, &h, words);
        let rx = self.host.try_frame(&|i: usize| f[i]);
        rx.expect("a valid frame") != Rx::Violation
    }

    /// Every message that is whole.
    // TRLC-LINKS: REQ-SDK-022
    fn take(&mut self) -> usize {
        let mut buf = [0; 256];
        std::iter::from_fn(|| self.host.recv(&mut buf)).count()
    }
}

fuzz_target!(|data: &[u8]| {
    let mut l = Link {
        host: Endpoint::new(),
        count: 0,
    };
    l.host.set_initiator();
    let mut b = data;
    while let Some((head, rest)) = b.split_first_chunk::<5>() {
        let n = rest.len().min(4 * usize::from(head[4]).min(251));
        let (words, rest) = rest.split_at(n - n % 4);
        b = rest;
        let word = |c: &[u8]| c.iter().rev().fold(0, |w, b| w << 8 | u32::from(*b));
        let words: Vec<u32> = words.chunks_exact(4).map(word).collect();
        if !l.frame(*head, &words) {
            return;
        }
        l.take();
    }
    // whatever came before: once empty frames have come for as long as a message may take, the
    // stream is broken, or nothing waits any more and the next message arrives at once
    let is_quiet = (0..=MESSAGE_FRAMES).all(|_| l.frame([0; 5], &[]));
    assert!(
        !is_quiet || l.frame([0; 5], &[1 << 16]) && l.take() == 1,
        "the host waits without limit"
    );
});
