// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Which build of the rescue image a unit runs (PROTOCOL.md §4b). The image answers on a stream of
//! its own beside the update service (docs/rescue-diagnostics.md of open-helixlt-firmware, protocol
//! version 2). Two of its requests here only read, and no write depends on their answers. The third is the
//! unlock ([`unlock`]): it writes nothing itself, but the next update session may write record 0.

use std::fmt;
use std::time::{Duration, Instant};

use hxpkg::Package;

use crate::pipe::{out_transfers, split, State, Stream, StreamGuesses};
use crate::transport::Transport;

/// Device port of the diagnostics.
pub const PORT: u16 = 0x03F8;
/// Our port; the node in the high byte is the computer (spec 08 §6.1).
const LOCAL: u16 = 0x1031;
/// The version of the protocol that this file reads.
const VERSION: u32 = 2;
const HELLO: u32 = 1;
const CRC: u32 = 4;
const UNLOCK: u32 = 9;
/// The argument that the unlock needs.
const UNLOCK_WORD: u32 = 0x4B4C_4E55;
/// Words of a reply before its payload: operation, sequence number, status, bytes that follow.
const HEAD: usize = 16;
/// Payload of the first reply: 9 words, the build text, the hash.
const TEXT: usize = 9 * 4;
const HASH: usize = TEXT + 64;
const HELLO_LEN: usize = HASH + 32;
/// Most bytes one CRC request covers.
const SLICE: u32 = 512 * 1024;
/// Largest payload of the requests used here, with room to spare.
const PAYLOAD_MAX: usize = 4096;

/// A stored record: its size in bytes and the CRC-32 of its contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stored {
    pub size: u32,
    pub crc32: u32,
}

/// What the rescue image says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    /// `rescue COMMIT`, with `+` if files were changed.
    pub text: String,
    /// SHA-256 of the image as built, before packaging; `None`: the image was not packaged.
    pub programs: Option<[u8; 32]>,
    /// Record 0 as it is on the card now, read whole; or why that is not known.
    pub record0: Result<Stored, String>,
}

// TRLC-LINKS: REQ-SDK-548
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl fmt::Display for Build {
    // TRLC-LINKS: REQ-SDK-548
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rescue image build: {:?}", self.text)?;
        match &self.programs {
            Some(h) => write!(f, ", SHA-256 as built {}", hex(h))?,
            None => write!(f, ", not packaged (no hash)")?,
        }
        match &self.record0 {
            Ok(r) => write!(
                f,
                "; record 0 on the card: {} bytes, CRC-32 {:#010x}",
                r.size, r.crc32
            ),
            Err(why) => write!(f, "; record 0 on the card: not known ({why})"),
        }
    }
}

/// Little-endian word `k` of `b`.
// TRLC-LINKS: REQ-SDK-548
fn word(b: &[u8], k: usize) -> Option<u32> {
    let at = k.checked_mul(4)?;
    b.get(at..)?.first_chunk().map(|w| u32::from_le_bytes(*w))
}

/// The open stream and what came in on it.
struct Client<'t, T> {
    t: &'t mut T,
    stream: Stream,
    seq: u32,
    received: Vec<u8>,
    limit: Duration,
}

impl<T: Transport> Client<'_, T> {
    // TRLC-LINKS: REQ-SDK-548
    fn flush(&mut self) -> Result<(), String> {
        for t in out_transfers(&self.stream.pump()) {
            self.t.send(&t).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Send what is due and take one transfer in.
    // TRLC-LINKS: REQ-SDK-548
    fn turn(&mut self) -> Result<(), String> {
        self.flush()?;
        if let Some(t) = self.t.recv().map_err(|e| e.to_string())? {
            for m in split(&t).0.iter().filter(|m| m.dst == LOCAL) {
                self.stream.on_message(m);
            }
            self.received.extend(self.stream.read());
            self.flush()?;
        }
        Ok(())
    }

    /// One request and the payload of its reply.
    // TRLC-LINKS: REQ-SDK-548
    fn ask(&mut self, op: u32, args: [u32; 3]) -> Result<Vec<u8>, String> {
        self.seq = self.seq.wrapping_add(1);
        let [a, b, c] = args;
        let request = [op, self.seq, a, b, c];
        self.stream.write(&request.map(u32::to_le_bytes).concat());
        let start = Instant::now();
        loop {
            self.turn()?;
            if let Some(payload) = self.reply(op)? {
                return Ok(payload);
            }
            if !self.stream.is_live() {
                return Err("the unit ended the diagnostics stream".into());
            }
            if start.elapsed() > self.limit {
                return Err("no answer in time".into());
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-548
    fn reply(&mut self, op: u32) -> Result<Option<Vec<u8>>, String> {
        let r = &self.received;
        let [Some(of), Some(seq), Some(status), Some(len)] = [0, 1, 2, 3].map(|k| word(r, k))
        else {
            return Ok(None);
        };
        if (of, seq) != (op, self.seq) {
            return Err("an answer to another request".into());
        }
        let len = usize::try_from(len).unwrap_or(usize::MAX);
        if len > PAYLOAD_MAX {
            return Err(format!("an answer of {len} bytes"));
        }
        let end = HEAD.saturating_add(len);
        if r.len() < end {
            return Ok(None);
        }
        let payload = r.get(HEAD..end).unwrap_or_default().to_vec();
        self.received.drain(..end);
        match status {
            0 => Ok(Some(payload)),
            4 => Err("the card cannot be brought up or read".into()),
            3 => Err("refused while a partition is open for writing".into()),
            s => Err(format!("the unit answered with status {s}")),
        }
    }

    /// CRC-32 of record 0's contents on the card, slice by slice.
    // TRLC-LINKS: REQ-SDK-548
    fn record0(&mut self) -> Result<Stored, String> {
        let most = hxpkg::partition::for_record(0).map_or(0, |p| p.extent());
        let most = most.saturating_mul(hxpkg::partition::SECTOR);
        let (mut at, mut crc) = (0u32, 0u32);
        loop {
            let p = self.ask(CRC, [0, at, crc])?;
            let [Some(done), Some(now), Some(size), Some(want)] = [0, 1, 2, 3].map(|k| word(&p, k))
            else {
                return Err("a short answer".into());
            };
            if size == 0 || u64::from(size) > most {
                return Err("its storage header is not valid".into());
            }
            let left = size.saturating_sub(at);
            if done == 0 || done > SLICE || done > left {
                return Err("an answer that does not go on".into());
            }
            at = at.saturating_add(done);
            crc = now;
            if at == size {
                return if crc == want {
                    Ok(Stored { size, crc32: crc })
                } else {
                    Err("its contents do not have the CRC-32 of its storage header".into())
                };
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-548
    fn close(&mut self) {
        self.stream.close();
        let start = Instant::now();
        while self.stream.state != State::Closed && start.elapsed() < self.limit {
            if self.turn().is_err() || self.stream.state == State::Aborted {
                return;
            }
        }
    }
}

/// What the image says first about itself: its text and the hash of its build.
// TRLC-LINKS: REQ-SDK-548
fn hello<T: Transport>(c: &mut Client<'_, T>) -> Result<(String, Option<[u8; 32]>), String> {
    let p = c.ask(HELLO, [0; 3])?;
    let version = word(&p, 0);
    if version != Some(VERSION) || p.len() < HELLO_LEN {
        return Err(format!(
            "its diagnostics have version {}, this tool reads version {VERSION}",
            version.unwrap_or(0)
        ));
    }
    let text = p.get(TEXT..HASH).unwrap_or_default();
    let text = text.split(|b| *b == 0).next().unwrap_or_default();
    let hash = p.get(HASH..).and_then(|h| h.first_chunk().copied());
    let text = String::from_utf8_lossy(text).trim().to_string();
    Ok((text, hash.filter(|h| *h != [0; 32])))
}

/// Do `f` on a diagnostics stream of its own, which is closed again. The longest wait for one answer is that
/// of the transport, as a simulator is much slower than a unit ([`Transport::reply_timeout`]).
// TRLC-LINKS: REQ-SDK-548
fn with_stream<T: Transport, R>(
    t: &mut T,
    f: impl FnOnce(&mut Client<'_, T>) -> Result<R, String>,
) -> Result<R, String> {
    let limit = t.reply_timeout();
    let mut c = Client {
        t,
        stream: Stream::open(LOCAL, PORT, StreamGuesses::default()),
        seq: 0,
        received: Vec::new(),
        limit,
    };
    let r = f(&mut c);
    c.close();
    r
}

/// The hash of the build that runs on `t`, as built, before packaging; `None`: it was not packaged.
// TRLC-LINKS: REQ-SDK-548, REQ-SDK-556
pub fn programs<T: Transport>(t: &mut T) -> Result<Option<[u8; 32]>, String> {
    with_stream(t, |c| Ok(hello(c)?.1))
}

/// Let the next update session on `t` write record 0 although the rescue image can read neither host copy.
/// The unlock ends with that session or this connection. Only for a transport that may write.
// TRLC-LINKS: REQ-SDK-557
pub fn unlock<T: Transport>(t: &mut T) -> Result<(), String> {
    if !t.may_write() {
        return Err("the unit was opened without a write authorization".into());
    }
    with_stream(t, |c| {
        hello(c)?;
        c.ask(UNLOCK, [UNLOCK_WORD, 0, 0]).map(drop)
    })
}

/// A reply of the reference unit ([`crate::simdev`]) to the request `q`, whose image has the hash
/// `programs`: the bytes, and whether it is an unlock.
// TRLC-LINKS: REQ-SDK-513
pub(crate) fn reference_reply(q: &[u8; 20], programs: Option<[u8; 32]>) -> (Vec<u8>, bool) {
    let w = |k| word(q, k).unwrap_or(0);
    let unlock = (w(0), w(2)) == (UNLOCK, UNLOCK_WORD);
    let payload = if w(0) == HELLO {
        let mut p = VERSION.to_le_bytes().to_vec();
        p.resize(TEXT, 0);
        p.extend(b"rescue of the reference unit");
        p.resize(HASH, 0);
        p.extend(programs.unwrap_or_default());
        p
    } else {
        Vec::new()
    };
    let status = u32::from(!(unlock || w(0) == HELLO));
    let len = u32::try_from(payload.len()).unwrap_or(0);
    let head = [w(0), w(1), status, len].map(u32::to_le_bytes).concat();
    ([head, payload].concat(), unlock)
}

/// Ask the rescue image on `t` which build it is; `limit`: the longest wait for one answer. The
/// stream is closed again. An error says why the build is not known, and nothing else.
// TRLC-LINKS: REQ-SDK-548
pub fn build<T: Transport>(t: &mut T) -> Result<Build, String> {
    with_stream(t, |c| {
        let (text, programs) = hello(c)?;
        Ok(Build {
            text,
            programs,
            record0: c.record0(),
        })
    })
}

/// Whether the unit's `build` is the one in record 0 of `pkg`: the text to show, or why the tool
/// does not claim it. Both signs have to match, the hash in the running image and the contents of
/// record 0 on the card.
// TRLC-LINKS: REQ-SDK-548
pub fn is_build_of(build: &Build, pkg: &Package) -> Result<String, String> {
    let no = |why: &str| format!("NOT shown to be the build of this package: {why}");
    let image = pkg.archive.record(0).map(|r| r.image.as_slice());
    let Some((image, hash)) = image.and_then(|i| Some((i, hxpkg::images::rescue_programs(i)?)))
    else {
        return Err(no("the package holds no packaged rescue image in record 0"));
    };
    if build.programs != Some(hash) {
        return Err(no("the running image names another build"));
    }
    let stored = build.record0.as_ref();
    let stored = stored.map_err(|e| no(&format!("record 0 on the card is not known: {e}")))?;
    let want = (image.len(), hxpkg::checksum::crc32(image));
    if (usize::try_from(stored.size).ok(), stored.crc32) != (Some(want.0), want.1) {
        return Err(no("record 0 on the card has other contents"));
    }
    let clean = if build.text.ends_with('+') {
        " It was built from changed files, so its commit does not say what is in it."
    } else {
        ""
    };
    Ok(format!(
        "this is the build of this package (archive SHA-256 {}).{clean}",
        pkg.sha256_hex()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipe::T_OPEN;
    use crate::testpkg::{packaged_rescue, synth_package};
    use crate::transport::{Target, TransportError};
    use std::collections::VecDeque;

    /// A unit that answers diagnostics as the rescue image does.
    struct Rescue {
        stream: Option<Stream>,
        out: VecDeque<Vec<u8>>,
        got: Vec<u8>,
        /// Operations asked for.
        asked: Vec<u32>,
        version: u32,
        text: String,
        hash: [u8; 32],
        record0: Vec<u8>,
        /// CRC-32 in the storage header.
        header_crc: u32,
        status: u32,
        silent: bool,
    }

    impl Rescue {
        fn new(pkg: &Package) -> Self {
            let image = pkg.archive.record(0).unwrap().image.clone();
            Self {
                stream: None,
                out: VecDeque::new(),
                got: Vec::new(),
                asked: Vec::new(),
                version: VERSION,
                text: format!("rescue {}", "a".repeat(40)),
                hash: hxpkg::images::rescue_programs(&image).unwrap(),
                header_crc: hxpkg::checksum::crc32(&image),
                record0: image,
                status: 0,
                silent: false,
            }
        }

        fn answer(&mut self, q: &[u8]) -> Vec<u8> {
            let w = |k| word(q, k).unwrap();
            self.asked.push(w(0));
            let words = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
            let (status, payload) = match w(0) {
                HELLO => {
                    let mut p = words(&[self.version, 0, 0, 5, 1, 0, 0, 0, 0]);
                    p.extend(self.text.bytes());
                    p.resize(HASH, 0);
                    p.extend(self.hash);
                    (0, p)
                }
                CRC if self.status == 0 => {
                    assert_eq!(w(2), 0);
                    let (at, end) = (w(3) as usize, self.record0.len());
                    let end = end.min(at + SLICE as usize);
                    // from the start again: this double has no running CRC
                    let crc = hxpkg::checksum::crc32(&self.record0[..end]);
                    let size = self.record0.len() as u32;
                    (0, words(&[(end - at) as u32, crc, size, self.header_crc]))
                }
                CRC => (self.status, Vec::new()),
                op => panic!("operation {op} was asked"),
            };
            let mut r = words(&[w(0), w(1), status, payload.len() as u32]);
            r.extend(payload);
            r
        }
    }

    impl Transport for Rescue {
        fn target(&self) -> Target {
            Target::Model
        }
        fn reply_timeout(&self) -> Duration {
            LIMIT
        }
        fn may_write(&self) -> bool {
            true
        }
        fn send(&mut self, t: &[u8]) -> Result<(), TransportError> {
            for m in split(t).0 {
                assert_eq!((m.src, m.dst), (LOCAL, PORT));
                if m.mtype == T_OPEN {
                    self.stream = Stream::accept(PORT, &m, StreamGuesses::default());
                } else if let Some(s) = &mut self.stream {
                    s.on_message(&m);
                }
            }
            self.got
                .extend(self.stream.iter_mut().flat_map(Stream::read));
            while self.got.len() >= 20 && !self.silent {
                let q: Vec<u8> = self.got.drain(..20).collect();
                let r = self.answer(&q);
                self.stream.iter_mut().for_each(|s| s.write(&r));
            }
            if let Some(s) = &mut self.stream {
                if s.peer_closed {
                    s.close();
                }
                self.out.extend(out_transfers(&s.pump()));
            }
            Ok(())
        }
        fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
            Ok(self.out.pop_front())
        }
    }

    const LIMIT: Duration = Duration::from_millis(300);

    fn install(seed: u8) -> Package {
        packaged_rescue(&synth_package(0x0380_0000, 7), [seed; 32])
    }

    /// The package's own build, by its hash and by what is on the card. Only the two requests that
    /// read go out.
    // TRLC-LINKS: REQ-SDK-548
    #[test]
    fn the_build_of_the_package_is_recognized() {
        let p = install(0xA5);
        let mut u = Rescue::new(&p);
        let b = build(&mut u).unwrap();
        assert!(u.asked.iter().all(|op| [HELLO, CRC].contains(op)));
        assert_eq!(u.stream.unwrap().state, State::Closed);
        let shown = b.to_string();
        assert!(shown.contains(&"a5".repeat(32)) && shown.contains(&"a".repeat(40)));
        let said = is_build_of(&b, &p).unwrap();
        assert!(said.contains("this is the build of this package"), "{said}");
        let changed = Build {
            text: format!("{}+", b.text),
            ..b
        };
        assert!(is_build_of(&changed, &p).unwrap().contains("changed files"));
    }

    /// Every other case is no claim: another build, another record 0, an unread card, a package
    /// without a packaged image.
    // TRLC-LINKS: REQ-SDK-548
    #[test]
    fn nothing_else_is_claimed_to_be_the_build() {
        let p = install(0xA5);
        let refused = |u: &mut Rescue, pkg: &Package, want: &str| {
            let b = build(u).unwrap();
            let e = is_build_of(&b, pkg).unwrap_err();
            assert!(e.contains("NOT shown") && e.contains(want), "{want}: {e}");
        };
        refused(&mut Rescue::new(&p), &install(0x5A), "another build");
        let mut u = Rescue::new(&p);
        u.hash = [0; 32];
        refused(&mut u, &p, "another build");
        let mut u = Rescue::new(&p);
        u.record0.push(0);
        u.header_crc = hxpkg::checksum::crc32(&u.record0);
        refused(&mut u, &p, "other contents");
        let mut u = Rescue::new(&p);
        u.header_crc ^= 1;
        refused(&mut u, &p, "CRC-32 of its storage header");
        let mut u = Rescue::new(&p);
        u.status = 4;
        refused(&mut u, &p, "cannot be brought up");
        refused(
            &mut Rescue::new(&p),
            &synth_package(0x0380_0000, 7),
            "no packaged rescue image",
        );
    }

    /// Another version of the protocol, and a unit that does not answer: an error in time.
    // TRLC-LINKS: REQ-SDK-548, REQ-SDK-504
    #[test]
    fn an_unknown_build_is_said_to_be_unknown() {
        let mut u = Rescue::new(&install(1));
        u.version = 1;
        assert!(build(&mut u).unwrap_err().contains("version 1"));
        let mut u = Rescue::new(&install(1));
        u.silent = true;
        let start = Instant::now();
        assert!(build(&mut u).unwrap_err().contains("no answer"));
        assert!(programs(&mut u).unwrap_err().contains("no answer"));
        assert!(unlock(&mut u).unwrap_err().contains("no answer"));
        // each waits for the transport's time and no other
        assert!((LIMIT * 3..LIMIT * 12).contains(&start.elapsed()));
    }
}
