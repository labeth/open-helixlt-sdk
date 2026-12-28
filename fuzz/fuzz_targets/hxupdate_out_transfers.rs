// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The OUT-transfer builder (pipe::out_transfers) on arbitrary message lists that fit a transfer:
//! every transfer is non-empty, shorter than 512 bytes and not a multiple of 512 (never a full
//! packet, USB 2.0 §5.8.3), and the transfers split back into exactly the messages, in order.
//! Oversized messages are refused by a panic (its contract): pipe::tests::oversized_message_is_refused.
#![no_main]
use hxupdate::pipe::{out_transfers, split, Message, BULK_HS, MAX_OUT_TRANSFER};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut msgs = Vec::new();
    let mut d = data;
    while d.len() >= 7 && msgs.len() < 64 {
        let len = usize::from(u16::from_le_bytes([d[5], d[6]])) % (MAX_OUT_TRANSFER + 64);
        if Message::wire_size(len) > MAX_OUT_TRANSFER {
            d = &d[7..];
            continue;
        }
        let body: Vec<u8> = (0..len).map(|i| d[i % d.len()]).collect();
        let mut m = Message::new(d[0] & 0xF, (u16::from(d[1]) | u16::from(d[2]) << 8, u16::from(d[3]) | u16::from(d[4]) << 8), body);
        m.ver &= 3;
        msgs.push(m);
        d = &d[7..];
    }
    let t = out_transfers(&msgs);
    let mut back = Vec::new();
    for x in &t {
        assert!(!x.is_empty() && x.len() < BULK_HS && x.len() % BULK_HS != 0);
        let (m, e) = split(x);
        assert!(e.is_none());
        back.extend(m);
    }
    assert_eq!(back, msgs);
});
