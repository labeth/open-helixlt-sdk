// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! Host and panel firmware images inside a package: the checks report problems, never panic.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = hxpkg::images::check_host(data);
    let _ = hxpkg::images::check_panel(data);
    let _ = hxpkg::images::panel_header(data);
    let mut img = data.to_vec();
    let _ = hxpkg::images::fix_host(&mut img);
    let mut img = data.to_vec();
    let _ = hxpkg::images::fix_panel(&mut img);
});
