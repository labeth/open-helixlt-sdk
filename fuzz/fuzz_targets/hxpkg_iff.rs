// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! The IFF container of an update package: errors, never a panic; parse(build(chunks)) holds.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok((chunks, _)) = hxpkg::iff::parse(data) {
        let bytes = hxpkg::iff::build(&chunks, false);
        let (again, _) = hxpkg::iff::parse(&bytes).expect("built IFF parses");
        assert_eq!(again.len(), chunks.len());
    }
});
