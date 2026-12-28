// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Update-protocol bytes from the USB pipe (either direction): frame, request and reply
//! decoders, and the pipe splitter, report errors, never panic.
#![no_main]
use hxupdate::{pipe, proto};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = proto::parse_frame(data);
    let _ = proto::Request::decode(data);
    if let Some((&cmd, rest)) = data.split_first() {
        if cmd != 8 {
            // command 8 has no reply (Reply::decode's contract)
            let _ = proto::Reply::decode(cmd, rest);
        }
    }
    let (msgs, _) = pipe::split(data);
    for m in &msgs {
        assert!(m.body.len() <= 0xffff);
    }
});
