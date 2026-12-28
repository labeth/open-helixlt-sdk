// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! A DSP link (OHL) frame as received from the SPI DMA: parse checks marker, length and CRC and
//! never panics on any frame content.
#![no_main]
use helixlt_bsp::ohl::{parse, Frame, FRAME_WORDS};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut f: Frame = [0; FRAME_WORDS];
    for (w, c) in f.iter_mut().zip(data.chunks(4)) {
        let mut b = [0u8; 4];
        b[..c.len()].copy_from_slice(c);
        *w = u32::from_le_bytes(b);
    }
    let _ = parse(&f);
});
