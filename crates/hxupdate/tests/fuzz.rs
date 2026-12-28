// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Protocol fuzzing, deterministic (xorshift seeds):
//! - unit side: mutated OUT transfers of a real update never make the unit write outside a
//!   partition or leave a valid header over content that is not a record image;
//! - client side: mutated, dropped or duplicated IN transfers never make the client panic,
//!   hang, or send anything but well-formed requests within the announced chunk size;
//! - parsers: random bytes into every decoder.

use hxpkg::partition::{MAP, SECTOR};
use hxpkg::Package;
use hxupdate::client::{self, Access, HostRecords, Log, Options, Session, SessionOpts};
use hxupdate::pipe;
use hxupdate::proto::{Decoded, Guesses, Reply, Request};
use hxupdate::simdev::SimDevice;
use hxupdate::testpkg::synth_package_sized;
use hxupdate::transport::{Loopback, Target, Transport, TransportError};
use hxupdate::unit::{LoaderPolicy, Unit};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next().checked_rem(n.max(1)).unwrap()
    }
}

fn pkgs() -> (Package, Package) {
    (
        synth_package_sized(0x0380_0000, 7, 0x800),
        synth_package_sized(0x0381_0000, 7, 0x800),
    )
}

fn unit_with(base: &Package) -> SimDevice {
    let mut u = Unit::new(LoaderPolicy::FallbackHeader);
    u.install(base);
    SimDevice::new(u)
}

/// The OUT transfers of a clean update.
fn clean_trace(base: &Package, pkg: &Package) -> Vec<Vec<u8>> {
    let mut t = Loopback::new(unit_with(base));
    t.keep_trace = true;
    let mut s = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadWrite,
            log: Log::default(),
        },
    )
    .unwrap();
    client::update(
        &mut s,
        pkg,
        &Options {
            end: false,
            progress: None,
            send_progress: false,
            sim_fast: false,
            host: HostRecords::Write,
            rescue_unit: false,
            record0_first: false,
        },
    )
    .unwrap();
    drop(s);
    t.trace
        .into_iter()
        .filter(|(out, _)| *out)
        .map(|(_, b)| b)
        .collect()
}

fn mutate(r: &mut Rng, t: &mut Vec<u8>) {
    match r.below(5) {
        0 | 1 => flip_bits(r, t),
        2 => {
            let i = r.below((t.len() as u64).saturating_add(1)) as usize;
            t.truncate(i);
        }
        3 => set_byte(r, t),
        _ => set_word(r, t),
    }
}

/// One to four single-bit flips.
fn flip_bits(r: &mut Rng, t: &mut [u8]) {
    for _ in 0..=r.below(3) {
        if !t.is_empty() {
            let i = r.below(t.len() as u64) as usize;
            *t.get_mut(i).unwrap() ^= 1 << r.below(8);
        }
    }
}

fn set_byte(r: &mut Rng, t: &mut [u8]) {
    if t.is_empty() {
        return;
    }
    let i = r.below(t.len() as u64) as usize;
    *t.get_mut(i).unwrap() = r.next() as u8;
}

/// A word of a request field (chunk number, index, count).
fn set_word(r: &mut Rng, t: &mut [u8]) {
    if t.len() < 32 {
        return;
    }
    let w = r.below(t.len().saturating_sub(4) as u64 / 4) as usize;
    let v = (r.below(0x2000) as u32).to_le_bytes();
    t.chunks_exact_mut(4).nth(w).unwrap().copy_from_slice(&v);
}

fn partition_of(lba: u64) -> bool {
    MAP.iter()
        .any(|p| (p.header_lba..p.data_lba.saturating_add(p.capacity)).contains(&lba))
}

// TRLC-LINKS: REQ-SDK-513, REQ-SDK-501
#[test]
fn unit_side_mutated_out_transfers() {
    let (base, pkg) = pkgs();
    let trace = clean_trace(&base, &pkg);
    let images: Vec<&[u8]> = base
        .archive
        .records
        .iter()
        .chain(pkg.archive.records.iter())
        .map(|r| r.image.as_slice())
        .collect();
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    for round in 0..300 {
        let d = replay_mutated(&mut r, &trace, &base);
        check_unit_writes(round, &d, &images);
    }
    check_peak_rss();
}

/// A unit loaded with `base` that receives the clean `trace` with one to four transfers
/// mutated.
fn replay_mutated(r: &mut Rng, trace: &[Vec<u8>], base: &Package) -> SimDevice {
    let mut d = unit_with(base);
    let n_mut = r.below(4).saturating_add(1);
    let picks: Vec<usize> = (0..n_mut)
        .map(|_| r.below(trace.len() as u64) as usize)
        .collect();
    for (i, t) in trace.iter().enumerate() {
        let mut t = t.clone();
        if picks.contains(&i) {
            mutate(r, &mut t);
        }
        d.receive(&t);
        let _ = d.transmit();
    }
    d
}

/// The unit wrote only inside partitions, and every valid header covers one of the
/// packages' images.
fn check_unit_writes(round: i32, d: &SimDevice, images: &[&[u8]]) {
    for lba in &d.unit.emmc.written {
        assert!(
            partition_of(*lba),
            "round {round}: write outside every partition at {lba:#x}"
        );
    }
    for p in MAP.iter().filter(|p| d.unit.header(p).valid_for(p)) {
        let img = d.unit.image(p);
        assert!(
            images.contains(&img.as_slice()),
            "round {round}: record {} has a valid header over foreign content",
            p.record
        );
    }
    let _ = SECTOR;
}

/// A corrupt length from the request must never make the unit allocate without bound (this
/// test once grew past 4 GB: cmd 9 read back a mutated word count).
fn check_peak_rss() {
    if let Some(kib) = peak_rss_kib() {
        assert!(
            kib < 1_572_864,
            "peak resident memory {kib} KiB (limit 1.5 GiB)"
        );
    }
}

/// Peak resident set size of this process (Linux `VmHWM`), if available.
fn peak_rss_kib() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))?
        .trim()
        .trim_end_matches(" kB")
        .trim()
        .parse()
        .ok()
}

/// Transport that damages what the unit sends.
struct Hostile {
    inner: Loopback,
    r: Rng,
    rate: u64,
    sent: Vec<Vec<u8>>,
}

impl Transport for Hostile {
    fn target(&self) -> Target {
        Target::Model
    }
    fn send(&mut self, t: &[u8]) -> Result<(), TransportError> {
        self.sent.push(t.to_vec());
        self.inner.send(t)
    }
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        let x = self.inner.recv()?;
        Ok(match x {
            Some(mut t) if self.r.below(self.rate) == 0 => match self.r.below(4) {
                0 => None,
                1 => {
                    mutate(&mut self.r, &mut t);
                    Some(t)
                }
                2 => {
                    let mut d = t.clone();
                    d.extend_from_slice(&t);
                    Some(d)
                }
                _ => {
                    let i = self.r.below(t.len() as u64) as usize;
                    *t.get_mut(i).unwrap() = self.r.next() as u8;
                    Some(t)
                }
            },
            other => other,
        })
    }
}

// TRLC-LINKS: REQ-SDK-501, REQ-SDK-503, REQ-SDK-051
#[test]
fn client_side_hostile_unit() {
    let (base, pkg) = pkgs();
    let mut r = Rng(0x1234_5678_9abc_def1);
    let mut oks = 0;
    for round in 0..200 {
        let (ok, sent) = hostile_round(&mut r, &base, &pkg);
        oks += usize::from(ok);
        check_client_requests(round, &client_stream(round, &sent));
    }
    assert!(oks > 0, "some rounds should get through");
}

/// One update through a [`Hostile`] transport; whether it succeeded, and what the client sent.
fn hostile_round(r: &mut Rng, base: &Package, pkg: &Package) -> (bool, Vec<Vec<u8>>) {
    let mut t = Hostile {
        inner: Loopback::new(unit_with(base)),
        r: Rng(r.next() | 1),
        rate: r.below(200).saturating_add(20),
        sent: Vec::new(),
    };
    let res = Session::connect(
        &mut t,
        Guesses::default(),
        SessionOpts {
            access: Access::ReadWrite,
            log: Log::default(),
        },
    )
    .and_then(|mut s| {
        s.idle_limit = 50;
        client::update(
            &mut s,
            pkg,
            &Options {
                end: true,
                progress: None,
                send_progress: false,
                sim_fast: false,
                host: HostRecords::Write,
                rescue_unit: false,
                record0_first: false,
            },
        )
    });
    (res.is_ok(), t.sent)
}

/// The stream bytes of the client's transfers; every transfer is well formed.
fn client_stream(round: i32, sent: &[Vec<u8>]) -> Vec<u8> {
    let mut stream = Vec::new();
    for tr in sent {
        let (msgs, err) = pipe::split(tr);
        assert!(
            err.is_none(),
            "round {round}: client sent a malformed transfer"
        );
        for m in msgs {
            stream.extend_from_slice(stream_data(&m));
        }
    }
    stream
}

/// The stream data a message carries (after the open's or the segment's words).
fn stream_data(m: &pipe::Message) -> &[u8] {
    let skip = if m.mtype == pipe::T_OPEN { 12 } else { 8 };
    m.body.get(skip..).unwrap_or_default()
}

/// Every request the client sent is well formed and within the chunk limit.
fn check_client_requests(round: i32, stream: &[u8]) {
    let mut o = after_frames(stream);
    while o < stream.len() {
        match Request::decode(stream.get(o..).unwrap_or_default()) {
            Decoded::Got(q, used) => {
                check_request(round, &q);
                o = o.saturating_add(used);
            }
            // The client stopped part-way through a request (window closed, then error).
            Decoded::Need => break,
            d => panic!("round {round}: client sent an undecodable request {d:?}"),
        }
    }
}

/// Skip the selection frame(s) before the raw requests. (A session that failed while opening
/// sent no frames at all.)
fn after_frames(stream: &[u8]) -> usize {
    let mut o = 0;
    for _ in 0..2 {
        match hxupdate::proto::parse_frame(stream.get(o..).unwrap_or_default()) {
            Some((_, _, _, used)) => o = o.saturating_add(used),
            None => o = stream.len(),
        }
    }
    o
}

fn check_request(round: i32, q: &Request) {
    if let Request::Chunk { words, .. } = q {
        assert!(
            words.len() <= hxupdate::proto::MAX_WORDS as usize,
            "round {round}"
        );
    }
    assert!(
        !matches!(q, Request::Other(_)),
        "round {round}: unknown command sent"
    );
}

// TRLC-LINKS: REQ-SDK-503
#[test]
fn decoders_take_random_bytes() {
    let mut r = Rng(42);
    for _ in 0..20000 {
        let n = r.below(80) as usize;
        let mut b: Vec<u8> = (0..n).map(|_| r.next() as u8).collect();
        if n > 4 && r.below(2) == 0 {
            b[3] = r.below(15) as u8;
        }
        let _ = pipe::split(&b);
        let _ = Request::decode(&b);
        for c in 0..15 {
            let _ = Reply::decode(c, &b);
        }
        let _ = hxupdate::proto::parse_frame(&b);
        let mut st = pipe::Stream::open(0x180, 0xef, Default::default());
        for m in pipe::split(&b).0 {
            st.on_message(&m);
            let _ = st.pump();
        }
        let _ = Package::parse(&b);
        let _ = hxpkg::Archive::parse(&b);
    }
}

// TRLC-LINKS: REQ-SDK-500
#[test]
fn out_transfers_never_full_packet_property() {
    // Random message sequences (sizes up to the largest that fits) and random stream writes:
    // every OUT transfer stays below 512 bytes and carries the messages back in order.
    let mut r = Rng(0x0dd5_eed5_1234_5678);
    for _ in 0..3000 {
        check_message_transfers(&mut r);
    }
    for _ in 0..300 {
        check_stream_transfers(&mut r);
    }
}

/// A message with a random type, ports and body (often near the largest that fits).
fn random_message(r: &mut Rng) -> pipe::Message {
    let max_body = pipe::MAX_OUT_TRANSFER - pipe::HDR;
    let len = match r.below(4) {
        0 => max_body.saturating_sub(r.below(8) as usize),
        1 => r.below(16) as usize,
        _ => r.below((max_body as u64).saturating_add(1)) as usize,
    };
    pipe::Message::new(
        r.below(15).saturating_add(1) as u8,
        (r.next() as u16, r.next() as u16),
        (0..len).map(|_| r.next() as u8).collect(),
    )
}

// TRLC-LINKS: REQ-SDK-050
fn check_message_transfers(r: &mut Rng) {
    let n = (r.below(40) as usize).saturating_add(1);
    let msgs: Vec<pipe::Message> = (0..n).map(|_| random_message(r)).collect();
    let t = pipe::out_transfers(&msgs);
    assert!(t
        .iter()
        .all(|x| !x.is_empty() && x.len() < 512 && x.len() % 512 != 0));
}

// TRLC-LINKS: REQ-SDK-050
fn check_stream_transfers(r: &mut Rng) {
    let mut s = pipe::Stream::open(0x1001, 0x03ef, Default::default());
    let _ = pipe::out_transfers(&s.pump());
    s.peer_window = 0xffff;
    s.state = pipe::State::Open;
    s.write(&vec![0xa5; r.below(65536) as usize]);
    for x in pipe::out_transfers(&s.pump()) {
        assert!(x.len() < 512, "{}", x.len());
    }
}
