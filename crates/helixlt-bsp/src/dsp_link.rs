// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! DSP boot over SPI (spec 03 §3): boot-stream walking and checks, boot word encoding, and the
//! SPI bit rates. The run-time protocol is OHL (`crate::ohl`, docs/link-protocol.md).
//!
//! Pure logic; the SSP driver moves the 16-bit frames.

/// Boot SPI bit rate requested; from the 204 MHz SSP clock it results in 17 MHz (spec 03 §2.1).
pub const BOOT_BIT_RATE: u32 = 20_000_000;
/// Run-time SPI bit rate requested; it results in 20.4 MHz (spec 03 §2.1).
pub const RUN_BIT_RATE: u32 = 23_000_000;

// ---------------------------------------------------------------- boot (spec 03 §3)

/// Kernel length in stream words (spec 03 §3.1).
pub const KERNEL_WORDS: usize = 384;
/// Words of the interrupt vector table after the final block header (spec 03 §3.1).
pub const FINAL_WORDS: usize = 384;

/// Reverse the 16 bits of `x`.
// TRLC-LINKS: REQ-SDK-200
pub const fn rev16(x: u16) -> u16 {
    x.reverse_bits()
}

/// The two 16-bit SPI frames that send stream word `s` LSB first (spec 03 §3.2).
// TRLC-LINKS: REQ-SDK-200
pub const fn boot_frames(s: u32) -> [u16; 2] {
    [rev16(s as u16), rev16((s >> 16) as u16)]
}

/// Payload length in stream words for a block header (spec 03 §3.1 table); for a damaged
/// `count` more than 32 bits hold. `None` for an invalid tag (> 0xA): the host must abort the
/// boot.
// TRLC-LINKS: REQ-SDK-200, REQ-SDK-528
pub const fn payload_words(tag: u8, count: u32) -> Option<u64> {
    let count = count as u64;
    Some(match tag {
        0x0 => FINAL_WORDS as u64,
        0x1 | 0x2 | 0x7 | 0x8 => 0,
        0x3 => count.div_ceil(2),
        0x4 | 0x9 | 0xA => count,
        0x5 => 3 * count.div_ceil(2),
        0x6 => 2 * count,
        _ => return None,
    })
}

/// Wait after a zero-fill header, in µs (spec 03 §3.3 step 3.4).
// TRLC-LINKS: REQ-SDK-200
pub const fn zero_fill_wait_us(tag: u8, count: u32) -> u32 {
    match tag {
        0x1 | 0x2 | 0x7 | 0x8 => count / 10,
        _ => 0,
    }
}

/// Words that all zero-fills of a stream may fill together: the first bank of external memory,
/// which is the most that a DSP has here. A damaged count would make the host wait for minutes.
pub const MAX_ZERO_FILL: u64 = 0x0400_0000;

/// One item of a boot stream, in transmission order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootItem {
    /// Kernel word (index 0..384).
    Kernel(u32),
    /// Block header (three words) with its decoded tag and count.
    Header {
        words: [u32; 3],
        tag: u8,
        count: u32,
    },
    /// Payload word of the block with the given tag; tag 0x3 payload words are sent rotated
    /// (spec 03 §3.2), [`BootItem::wire_word`] applies that.
    Payload { tag: u8, word: u32 },
}

impl BootItem {
    /// The stream word as it goes on the wire (before [`boot_frames`]).
    // TRLC-LINKS: REQ-SDK-200
    pub const fn wire_word(&self) -> u32 {
        match *self {
            BootItem::Kernel(w) => w,
            BootItem::Header { words, .. } => words[0],
            BootItem::Payload { tag: 0x3, word } => word.rotate_left(16),
            BootItem::Payload { word, .. } => word,
        }
    }
}

/// Error walking a boot stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootError {
    /// Stream ended inside the kernel, a header or a payload.
    Truncated { at_word: usize },
    /// Tag > 0xA (spec 03 §3.1).
    InvalidTag { at_word: usize, tag: u8 },
    /// A zero-fill beyond [`MAX_ZERO_FILL`].
    ZeroFill { at_word: usize },
    /// The stream did not end right after the final block (warning-level: extra words).
    TrailingWords { at_word: usize },
}

/// Summary of a well-formed boot stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct BootSummary {
    pub blocks: usize,
    pub words: usize,
    /// Total µs of zero-fill waits the host inserts.
    pub zero_fill_wait_us: u64,
}

/// A block of a boot stream: its header, and where its payload ends.
struct Block {
    tag: u8,
    count: u32,
    end: usize,
}

/// The block whose header is at word `at`; its payload lies inside the stream.
// TRLC-LINKS: REQ-SDK-200, REQ-SDK-528
fn block_at(words: &[u32], at: usize) -> Result<Block, BootError> {
    let header = words.get(at..).and_then(|w| w.split_first_chunk());
    let Some((&[head, count, _], rest)) = header else {
        return Err(BootError::Truncated { at_word: at });
    };
    let tag = (head & 0xFF) as u8;
    let n = payload_words(tag, count).ok_or(BootError::InvalidTag { at_word: at, tag })?;
    let payload = at.saturating_add(3);
    let n = usize::try_from(n).ok().filter(|&n| n <= rest.len());
    let n = n.ok_or(BootError::Truncated { at_word: payload })?;
    let end = payload.saturating_add(n);
    Ok(Block { tag, count, end })
}

/// Words that a block fills with zeros.
// TRLC-LINKS: REQ-SDK-528
const fn zeros(b: &Block) -> u64 {
    match b.tag {
        0x1 | 0x2 | 0x7 | 0x8 => b.count as u64,
        _ => 0,
    }
}

/// Validate a boot stream given as stream words (spec 03 §3.1).
// ENGMODEL-LINKS: DO-SDK-BSP-BOOT-STREAM
// TRLC-LINKS: REQ-SDK-200, REQ-SDK-528
pub fn check_boot_stream(words: &[u32]) -> Result<BootSummary, BootError> {
    if words.len() < KERNEL_WORDS {
        return Err(BootError::Truncated {
            at_word: words.len(),
        });
    }
    let mut s = BootSummary {
        words: KERNEL_WORDS,
        ..BootSummary::default()
    };
    let mut filled = 0;
    let mut is_final = false;
    while !is_final {
        let b = block_at(words, s.words)?;
        filled += zeros(&b);
        if filled > MAX_ZERO_FILL {
            return Err(BootError::ZeroFill { at_word: s.words });
        }
        s.zero_fill_wait_us += zero_fill_wait_us(b.tag, b.count) as u64;
        s.blocks += 1;
        s.words = b.end;
        is_final = b.tag == 0;
    }
    if s.words != words.len() {
        return Err(BootError::TrailingWords { at_word: s.words });
    }
    Ok(s)
}

/// Stream word from a record word (spec 03 conventions: byte-reversed).
// TRLC-LINKS: REQ-SDK-200
pub const fn stream_word(record_word: u32) -> u32 {
    record_word.swap_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-200
    #[test]
    fn boot_frame_bit_order() {
        // S bit 0 must be the first bit on MOSI: MSB of frame 1.
        let f = boot_frames(1);
        assert_eq!(f, [0x8000, 0]);
        let f = boot_frames(0x8000_0000);
        assert_eq!(f, [0, 1]);
    }

    // TRLC-LINKS: REQ-SDK-200
    #[test]
    fn tag3_payload_rotated() {
        let p = BootItem::Payload {
            tag: 3,
            word: 0x1234_5678,
        };
        assert_eq!(p.wire_word(), 0x5678_1234);
        let p = BootItem::Payload {
            tag: 4,
            word: 0x1234_5678,
        };
        assert_eq!(p.wire_word(), 0x1234_5678);
    }

    // TRLC-LINKS: REQ-SDK-200
    #[test]
    fn payload_lengths() {
        assert_eq!(payload_words(0x5, 3), Some(6));
        assert_eq!(payload_words(0x3, 3), Some(2));
        assert_eq!(payload_words(0x6, 3), Some(6));
        assert_eq!(payload_words(0xB, 1), None);
    }

    /// Counts whose lengths do not fit in 32 bits, where `usize` has no more.
    // TRLC-LINKS: REQ-SDK-528
    #[test]
    fn a_damaged_count_is_refused() {
        assert_eq!(payload_words(0x6, 0x8000_0000), Some(1 << 32));
        assert_eq!(payload_words(0x5, u32::MAX), Some(3 << 31));
        let stream = |tag, count| {
            let mut s = vec![0u32; KERNEL_WORDS];
            s.extend([tag, count, 0x8C100]);
            s.extend([0; 3 + FINAL_WORDS]);
            check_boot_stream(&s)
        };
        let at_word = KERNEL_WORDS;
        for (tag, count) in [
            (6, 0x8000_0000),
            (5, 0xAAAA_AAAA),
            (4, u32::MAX),
            (4, 0u32.wrapping_sub(390)),
        ] {
            let cut = BootError::Truncated {
                at_word: at_word + 3,
            };
            assert_eq!(stream(tag, count), Err(cut), "{tag} {count:#x}");
        }
        assert_eq!(stream(1, u32::MAX), Err(BootError::ZeroFill { at_word }));
        assert!(stream(1, MAX_ZERO_FILL as u32).is_ok());
    }

    // TRLC-LINKS: REQ-SDK-200
    #[test]
    fn synthetic_stream() {
        let mut s = vec![0u32; KERNEL_WORDS];
        s.extend([4, 2, 0x8C100, 11, 22]); // init 32
        s.extend([1, 100, 0x8C200]); // zero 100 words
        s.extend([0, 0, 0]);
        s.extend(std::iter::repeat_n(0, FINAL_WORDS));
        let r = check_boot_stream(&s).unwrap();
        assert_eq!(r.blocks, 3);
        assert_eq!(r.zero_fill_wait_us, 10);
        s.push(0);
        assert!(matches!(
            check_boot_stream(&s),
            Err(BootError::TrailingWords { .. })
        ));
        s.pop();
        s[KERNEL_WORDS] = 0x0B;
        assert!(matches!(
            check_boot_stream(&s),
            Err(BootError::InvalidTag { tag: 0xB, .. })
        ));
    }
}
