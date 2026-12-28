// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! USB mass-storage command blocks from the host computer: parse rejects, never panics.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = helixlt_bsp::usb_msc::Cbw::parse(data);
    if let Ok(setup) = <&[u8; 8]>::try_from(data) {
        let _ = helixlt_bsp::usb::Setup::parse(setup);
    }
});
