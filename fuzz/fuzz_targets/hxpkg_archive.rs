// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! The record archive inside a package (and the eMMC image layout it describes): parse and check
//! never panic; an archive that parses round-trips through to_bytes.
#![no_main]
use hxpkg::archive::Archive;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(a) = Archive::parse(data) else { return };
    let _ = a.check();
    for i in 0..16 {
        if let Some(r) = a.record(i) {
            let _ = r.check();
            let _ = r.partition_bytes();
        }
    }
    let bytes = a.to_bytes();
    let b = Archive::parse(&bytes).expect("a re-serialised archive parses");
    assert_eq!(b.to_bytes(), bytes, "serialisation is stable");
});
