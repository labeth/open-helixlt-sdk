// ENGMODEL-OWNER-UNIT: FU-SDK-HXPKG
//! An update package from outside (a download, a file the user picked): parse, verify and lint
//! must report errors, never panic; a package that parses re-serialises to one that parses again.
#![no_main]
use hxpkg::lint::{lint, Context};
use hxpkg::package::Package;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(pkg) = Package::parse(data) else { return };
    let _ = pkg.verify();
    let _ = lint(&pkg, &Context::default());
    let _ = lint(&pkg, &Context { for_device: true, ..Context::default() });
    if let Ok(bytes) = pkg.to_bytes(None) {
        let again = Package::parse(&bytes).expect("a re-serialised package parses");
        assert_eq!(again.to_bytes(None).ok(), Some(bytes), "serialisation is stable");
    }
});
