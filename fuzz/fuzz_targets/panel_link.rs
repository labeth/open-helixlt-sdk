// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! A panel-link message (type word and payload from the panel MCU): decode reports errors, never
//! panics.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() < 4 {
        return;
    }
    let ty = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let _ = helixlt_bsp::panel_link::Message::decode(ty, &data[4..]);
});
