// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! The device filter on USB descriptors as bytes. Those of our firmware are what its descriptor
//! code gives (open-helixlt-firmware, `ohfw-proto/src/usb.rs`, serial number 0); no real
//! device was read. The vendor's device descriptor is made up around the ids of spec 08 §1. What is
//! not covered here: the operating system's device list, opening a device, a real transfer.

use hxupdate::units::{only_unit, wait_for_rescue};
use hxupdate::usb::{Found, Identity, Shown};
use std::time::Duration;

const UPDATE: [u8; 18] = [
    0x12, 1, 0x10, 2, 0, 0, 0, 0x40, 0x09, 0x12, 0x01, 0x00, 0x02, 0x01, 1, 2, 3, 1,
];
const NORMAL: [u8; 18] = [
    0x12, 1, 0x10, 2, 0xef, 2, 1, 0x40, 0x09, 0x12, 0x01, 0x00, 0x00, 0x01, 1, 2, 3, 1,
];
const DRIVE: [u8; 18] = [
    0x12, 1, 0x10, 2, 0, 0, 0, 0x40, 0x09, 0x12, 0x01, 0x00, 0x01, 0x01, 1, 2, 3, 1,
];
/// The update mode's configuration at high speed.
const CONFIGURATION: [u8; 32] = [
    9, 2, 0x20, 0, 1, 1, 0, 0xc0, 0x32, 9, 4, 0, 0, 2, 0xff, 0, 0, 0, 7, 5, 0x81, 2, 0, 2, 0, 7, 5,
    0x01, 2, 0, 2, 0,
];
/// String descriptor 1.
const MAKER: [u8; 38] = [
    0x26, 3, 0x6f, 0, 0x70, 0, 0x65, 0, 0x6e, 0, 0x20, 0, 0x68, 0, 0x65, 0, 0x6c, 0, 0x69, 0, 0x78,
    0, 0x20, 0, 0x70, 0, 0x72, 0, 0x6f, 0, 0x6a, 0, 0x65, 0, 0x63, 0, 0x74, 0,
];
/// String descriptor 2.
const PRODUCT: [u8; 28] = [
    0x1c, 3, 0x6f, 0, 0x70, 0, 0x65, 0, 0x6e, 0, 0x20, 0, 0x68, 0, 0x65, 0, 0x6c, 0, 0x69, 0, 0x78,
    0, 0x20, 0, 0x4c, 0, 0x54, 0,
];
/// String descriptor 2 of the rescue image (`host/fw/rescue-m0/src/main.rs`).
const RESCUE: [u8; 54] = [
    0x36, 0x3, 0x6f, 0x0, 0x70, 0x0, 0x65, 0x0, 0x6e, 0x0, 0x20, 0x0, 0x68, 0x0, 0x65, 0x0, 0x6c,
    0x0, 0x69, 0x0, 0x78, 0x0, 0x20, 0x0, 0x4c, 0x0, 0x54, 0x0, 0x20, 0x0, 0x72, 0x0, 0x65, 0x0,
    0x73, 0x0, 0x63, 0x0, 0x75, 0x0, 0x65, 0x0, 0x20, 0x0, 0x69, 0x0, 0x6d, 0x0, 0x61, 0x0, 0x67,
    0x0, 0x65, 0x0,
];
/// String descriptor 3 for serial number 0.
const SERIAL: [u8; 22] = [
    0x16, 3, 0x20, 0, 0x20, 0, 0x20, 0, 0x20, 0, 0x20, 0, 0x20, 0, 0x20, 0, 0x20, 0, 0x20, 0, 0x30,
    0,
];

fn text(d: &[u8]) -> Option<String> {
    let [len, 3, rest @ ..] = d else { return None };
    assert_eq!(usize::from(*len), d.len());
    let units: Vec<u16> = rest
        .chunks(2)
        .map(|c| u16::from_le_bytes(c.try_into().unwrap()))
        .collect();
    Some(String::from_utf16(&units).unwrap())
}

/// A device list entry from the descriptors a host reads.
fn listed(d: &[u8; 18], strings: [&[u8]; 3]) -> Option<Found> {
    let w = |i: usize| u16::from_le_bytes(*d.get(i..).unwrap().first_chunk().unwrap());
    let s = |i: usize| {
        strings
            .get(usize::from(*d.get(i).unwrap()).wrapping_sub(1))
            .and_then(|b| text(b))
    };
    let shown = Shown {
        id: (w(8), w(10)),
        version: w(12),
        maker: s(14),
        product: s(15),
        serial: s(16),
    };
    Found::new("1", 7, shown)
}

const OURS: [&[u8]; 3] = [&MAKER, &PRODUCT, &SERIAL];
const RESCUES: [&[u8]; 3] = [&MAKER, &RESCUE, &SERIAL];

fn vendor() -> [u8; 18] {
    let mut d = UPDATE;
    d[8..12].copy_from_slice(&[0x41, 0x0e, 0x4a, 0x42]);
    d
}

// TRLC-LINKS: REQ-SDK-514
#[test]
fn the_filter_takes_the_update_mode_only() {
    let kind = |d: &[u8; 18], s| listed(d, s).map(|f| f.identity);
    assert_eq!(kind(&UPDATE, OURS), Some(Identity::OwnUpdate));
    assert_eq!(kind(&UPDATE, RESCUES), Some(Identity::Rescue));
    for d in [&NORMAL, &DRIVE] {
        assert_eq!(kind(d, OURS), Some(Identity::Own));
        assert_eq!(kind(d, RESCUES), Some(Identity::Unclear));
    }
    // every single string and the release matter, and a device that gives no strings is not it
    let other = [4u8, 3, 0x41, 0];
    for s in [
        [&other[..], &PRODUCT, &SERIAL],
        [&MAKER[..], &other, &SERIAL],
        [&other[..], &RESCUE, &SERIAL],
        [&[], &[], &[]],
    ] {
        assert_eq!(kind(&UPDATE, s), Some(Identity::Unclear));
    }
    // the serial number does not
    let f = listed(&UPDATE, [&MAKER, &PRODUCT, &other]).unwrap();
    assert_eq!(f.identity, Identity::OwnUpdate);
    // the vendor's ids, with and without our strings
    assert_eq!(kind(&vendor(), [&other; 3]), Some(Identity::Maker));
    assert_eq!(kind(&vendor(), OURS), Some(Identity::Unclear));
    assert_eq!(kind(&vendor(), RESCUES), Some(Identity::Unclear));
    let mut foreign = UPDATE;
    foreign[10] = 2;
    assert_eq!(kind(&foreign, OURS), None);
}

/// Power-on seen through the device list: vendor firmware, off, a list entry whose strings are not
/// read yet, then the rescue image.
// TRLC-LINKS: REQ-SDK-514
#[test]
fn the_wait_ends_with_the_rescue_image() {
    let rescue = listed(&UPDATE, RESCUES).unwrap();
    let stranger = listed(&NORMAL, [&[], &[], &[]]).unwrap();
    let steps = [
        vec![listed(&vendor(), [&[], &[], &[]]).unwrap()],
        vec![],
        vec![listed(&UPDATE, [&[], &[], &[]]).unwrap()],
        vec![stranger.clone(), rescue.clone()],
    ];
    let mut it = steps.into_iter();
    let got = wait_for_rescue(Duration::from_secs(60), || Ok(it.next().unwrap()), |_| {});
    assert_eq!(got.unwrap(), rescue);
    assert!(only_unit(&[stranger]).unwrap_err().contains("not opened"));
}

/// Interface and endpoints the USB backend claims (`usb.rs`): bulk 0x01 and 0x81 of 512 bytes on
/// interface 0.
// TRLC-LINKS: REQ-SDK-500
#[test]
fn the_pipe_is_where_the_backend_looks() {
    let (mut at, mut interface, mut eps) = (0, None, Vec::new());
    while at < CONFIGURATION.len() {
        let d = &CONFIGURATION[at..at + usize::from(CONFIGURATION[at])];
        match d[1] {
            4 => interface = Some((d[2], d[3], d[5])),
            5 => eps.push((d[2], d[3], u16::from_le_bytes([d[4], d[5]]))),
            _ => {}
        }
        at += d.len();
    }
    assert_eq!(interface, Some((0, 0, 0xff)));
    assert_eq!(eps, [(0x81, 2, 512), (0x01, 2, 512)]);
}
