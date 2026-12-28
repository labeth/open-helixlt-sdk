// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Update service wire format (spec 08 §7.2–§7.4).
//!
//! The service runs on a message-pipe stream (spec 08 §6.2). Two framed messages select it;
//! from then on requests and replies are raw little-endian words on the stream, with a
//! per-command layout and no length prefix. Every layout choice not confirmed by a capture
//! is a field of [`Guesses`] or a constant marked GUESS, listed in `PROTOCOL.md` §3.

use hxpkg::checksum::Fletcher;
use hxpkg::Record;

pub const CMD_HELLO: u8 = 1;
pub const CMD_BEGIN: u8 = 2;
pub const CMD_INFO: u8 = 3;
pub const CMD_PARTITION_INFO: u8 = 4;
pub const CMD_SELECT: u8 = 5;
pub const CMD_OPEN: u8 = 6;
pub const CMD_CHUNK: u8 = 7;
pub const CMD_ABORT: u8 = 8;
pub const CMD_FINISH: u8 = 9;
pub const CMD_END: u8 = 10;
pub const CMD_PROGRESS: u8 = 13;

/// Commands that only read: the only ones `inspect` may send. They are also the only ones
/// the reference unit accepts before cmd 2.
/// Commands a session may send without starting an update: hello and info. (hxupdate asks
/// cmd 4 only once an update has begun, after cmd 2; PROTOCOL.md §2b.)
pub const READ_ONLY: [u8; 2] = [CMD_HELLO, CMD_INFO];

/// Reply to cmd 1.
pub const PROTOCOL_ID: u32 = 0x0404_0401;
/// Reply to cmd 3: partition count, then eight words of unknown meaning.
pub const INFO_BLOCK: [u32; 9] = [16, 3, 1, 0, 2, 0, 3, 1, 0];
/// Words after the status of an accepted cmd 5 (0x38 bytes): word 0 is read as the largest
/// chunk in bytes; the rest is a table of unknown meaning.
/// As seen from the client: a u32 (0x1000, read as the largest chunk in bytes), then a key/value
/// list: count 4, then {key, type, value} × 4.
pub const SELECT_TABLE: [u32; 14] = [0x1000, 4, 1, 1, 0x2710, 2, 1, 0x2710, 3, 1, 0x1388, 4, 2, 1];
/// Low byte of every request word (spec 08 §7.3: host choice, 0xAA expected; the unit reads
/// only bits 31-24). Value as the maker's editor sends it.
pub const REQUEST_TAG: u32 = 0xAA;

/// Chunk / finish status values.
pub const ST_OK: u32 = 0;
pub const ST_BAD_SEQUENCE: u32 = 0xFFFF_FFFE;
pub const ST_BAD_CHECKSUM: u32 = 0xFFFF_FFFD;
pub const ST_WRITE_ERROR: u32 = 0xFFFF_FFFC;
pub const ST_VERIFY_FAILED: u32 = 0xFFFF_FFFB;

/// cmd 4 partition status values.
pub const PART_OK: u32 = 1;
pub const PART_BAD: u32 = 4;
pub const PART_TOO_BIG: u32 = 5;

/// Service index of the update service on the shared stream port.
pub const SERVICE_UPDATE: u8 = 3;

/// Choices not yet confirmed on a bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Guesses {
    /// Device port of the service stream: node 0x03, port 0xEF (spec 08 §6.1, §7.2; seen on one unit).
    pub service_port: u16,
    /// Client port of the stream; `None` = a fresh port per session (spec 08 §7.2).
    pub client_port: Option<u16>,
    /// `type` of the selection frame(s).
    pub select_type: u16,
    /// Body of the frame the unit answers with a 2-byte echo.
    pub handler_body: Vec<u8>,
    /// Largest chunk in words if the cmd 5 reply does not say less.
    pub chunk_words: usize,
    /// cmd 10 flag word (0 = no extra word).
    pub end_flag: u32,
    /// Stream-layer choices of the host's side (window, acknowledgement base, open flags).
    pub stream: crate::pipe::StreamGuesses,
}

impl Default for Guesses {
    // TRLC-LINKS: REQ-SDK-502, REQ-SDK-503
    fn default() -> Self {
        Self {
            service_port: 0x03EF,
            client_port: None,
            select_type: 0,
            handler_body: vec![0x48, 0x58, 0, 0],
            chunk_words: 4096,
            end_flag: 1,
            // open 0x21 with keep-alive answers, as the maker's update program opens: the only
            // form seen on one unit through multi-minute commands (PROTOCOL.md §3)
            stream: crate::pipe::StreamGuesses {
                open_flags: crate::pipe::F_OPEN | crate::pipe::F_OPEN_KEEPALIVE,
                ..crate::pipe::StreamGuesses::default()
            },
        }
    }
}

/// Selection frame: u16 type, u16 (service index on replies), u32 length, body.
// TRLC-LINKS: REQ-SDK-502
pub fn select_frame(ty: u16, svc: u16, body: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(8 + body.len());
    o.extend_from_slice(&ty.to_le_bytes());
    o.extend_from_slice(&svc.to_le_bytes());
    o.extend_from_slice(&(body.len() as u32).to_le_bytes());
    o.extend_from_slice(body);
    o
}

/// Parse one selection frame from the front of `b`: (type, svc, body, used).
// TRLC-LINKS: REQ-SDK-502
pub fn parse_frame(b: &[u8]) -> Option<(u16, u16, Vec<u8>, usize)> {
    if b.len() < 8 {
        return None;
    }
    let ty = u16::from_le_bytes([b[0], b[1]]);
    let svc = u16::from_le_bytes([b[2], b[3]]);
    let n = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    if b.len() - 8 < n {
        return None;
    }
    Some((ty, svc, b[8..8 + n].to_vec(), 8 + n))
}

/// The 7-word cmd 5 descriptor. The unit reads word 0 (partition index), word 2 (words to
/// stream), words 3-4 (Fletcher A, B); words 1, 5, 6 are ignored by the unit (spec 08 §7.4,
/// host choice: 0). Values as the maker's editor sends them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descriptor(pub [u32; 7]);

impl Descriptor {
    // TRLC-LINKS: REQ-SDK-503
    pub fn from_record(r: &Record) -> Self {
        let f = r.stored_fletcher();
        Self([r.index, 0, r.word_count, f.a, f.b, 0, 0])
    }
    // TRLC-LINKS: REQ-SDK-503
    pub fn index(&self) -> u32 {
        self.0[0]
    }
    // TRLC-LINKS: REQ-SDK-503
    pub fn word_count(&self) -> u32 {
        self.0[2]
    }
    // TRLC-LINKS: REQ-SDK-503
    pub fn fletcher(&self) -> Fletcher {
        Fletcher {
            a: self.0[3],
            b: self.0[4],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Hello,
    Begin,
    Info,
    PartitionInfo {
        index: u32,
    },
    Select(Descriptor),
    Open,
    Chunk {
        number: u32,
        fletcher: Fletcher,
        words: Vec<u32>,
    },
    Abort,
    Finish,
    End {
        flag: u32,
        extra: u32,
    },
    Progress {
        args: [u32; 3],
        data: Vec<u32>,
    },
    /// Any other command number (the unit ends the session).
    Other(u8),
}

// TRLC-LINKS: REQ-SDK-503
fn w(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

// TRLC-LINKS: REQ-SDK-503
fn rd(b: &[u8], i: usize) -> Option<u32> {
    b.get(4 * i..4 * i + 4)
        .map(|x| u32::from_le_bytes(x.try_into().unwrap()))
}

/// `n` words of `b` from word `from` on (the caller checked they are there).
// TRLC-LINKS: REQ-SDK-503
fn words(b: &[u8], from: usize, n: usize) -> Vec<u32> {
    (0..n).map(|i| rd(b, from + i).unwrap()).collect()
}

/// Result of decoding a request from the front of a stream buffer.
#[derive(Debug, PartialEq, Eq)]
pub enum Decoded {
    /// More bytes needed.
    Need,
    /// A request and the bytes it used.
    Got(Request, usize),
    /// A length field over the chunk size the unit announces.
    TooLong(u8, u32),
}

/// Smallest descriptor word count N of a real record: the header sector alone is 0x80 words
/// (spec 08 §7.4: the unit does not check N, and N < 4 breaks its read-back).
pub const MIN_WORDS: u32 = 0x80;

/// Most words in a cmd 7 or cmd 13 the model accepts: 4096, the chunk a unit takes from the maker's
/// update program (its select reply's word 0, 0x1000, counts words); above it the real unit's
/// behaviour is unknown.
pub const MAX_WORDS: u32 = 4096;

impl Request {
    // TRLC-LINKS: REQ-SDK-503
    pub fn cmd(&self) -> u8 {
        match self {
            Request::Other(c) => *c,
            Request::Hello
            | Request::Begin
            | Request::Info
            | Request::Open
            | Request::Abort
            | Request::Finish => self.bare_cmd(),
            _ => self.cmd_with_arguments(),
        }
    }

    /// The command number of a request without arguments.
    // TRLC-LINKS: REQ-SDK-503
    fn bare_cmd(&self) -> u8 {
        match self {
            Request::Hello => CMD_HELLO,
            Request::Begin => CMD_BEGIN,
            Request::Info => CMD_INFO,
            Request::Open => CMD_OPEN,
            Request::Abort => CMD_ABORT,
            Request::Finish => CMD_FINISH,
            _ => unreachable!("a request with arguments"),
        }
    }

    /// The command number of a request with arguments.
    // TRLC-LINKS: REQ-SDK-503
    fn cmd_with_arguments(&self) -> u8 {
        match self {
            Request::PartitionInfo { .. } => CMD_PARTITION_INFO,
            Request::Select(_) => CMD_SELECT,
            Request::Chunk { .. } => CMD_CHUNK,
            Request::End { .. } => CMD_END,
            Request::Progress { .. } => CMD_PROGRESS,
            _ => unreachable!("a request without arguments"),
        }
    }

    // TRLC-LINKS: REQ-SDK-505
    pub fn is_read_only(&self) -> bool {
        READ_ONLY.contains(&self.cmd())
    }

    /// Wire bytes: the command word (command in bits 31-24), then the arguments.
    // ENGMODEL-LINKS: DO-SDK-UPD-REQUEST
    // TRLC-LINKS: REQ-SDK-503
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        w(&mut o, (u32::from(self.cmd()) << 24) | REQUEST_TAG);
        match self {
            Request::PartitionInfo { index } => w(&mut o, *index),
            Request::Select(d) => d.0.iter().for_each(|v| w(&mut o, *v)),
            Request::Chunk {
                number,
                fletcher,
                words,
            } => {
                w(&mut o, *number);
                w(&mut o, fletcher.a);
                w(&mut o, fletcher.b);
                w(&mut o, words.len() as u32);
                words.iter().for_each(|v| w(&mut o, *v));
            }
            Request::End { flag, extra } => {
                w(&mut o, *flag);
                if *flag != 0 {
                    w(&mut o, *extra);
                }
            }
            Request::Progress { args, data } => {
                args.iter().for_each(|v| w(&mut o, *v));
                w(&mut o, data.len() as u32);
                data.iter().for_each(|v| w(&mut o, *v));
            }
            _ => {}
        }
        o
    }

    /// Decode the request at the front of `b` as the unit reads it.
    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-513
    pub fn decode(b: &[u8]) -> Decoded {
        let Some(c) = rd(b, 0) else {
            return Decoded::Need;
        };
        let cmd = (c >> 24) as u8;
        match cmd {
            CMD_PARTITION_INFO => Self::decode_partition_info(b),
            CMD_SELECT => Self::decode_select(b),
            CMD_CHUNK => Self::decode_chunk(b),
            CMD_END => Self::decode_end(b),
            CMD_PROGRESS => Self::decode_progress(b),
            other => Decoded::Got(Self::bare(other).unwrap_or(Request::Other(other)), 4),
        }
    }

    /// The request of a command without arguments (one word on the wire).
    // TRLC-LINKS: REQ-SDK-503
    fn bare(cmd: u8) -> Option<Request> {
        match cmd {
            CMD_HELLO => Some(Request::Hello),
            CMD_BEGIN => Some(Request::Begin),
            CMD_INFO => Some(Request::Info),
            CMD_OPEN => Some(Request::Open),
            CMD_ABORT => Some(Request::Abort),
            CMD_FINISH => Some(Request::Finish),
            _ => None,
        }
    }

    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-513
    fn decode_partition_info(b: &[u8]) -> Decoded {
        if b.len() < 8 {
            return Decoded::Need;
        }
        let index = rd(b, 1).unwrap();
        Decoded::Got(Request::PartitionInfo { index }, 8)
    }

    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-513
    fn decode_select(b: &[u8]) -> Decoded {
        if b.len() < 32 {
            return Decoded::Need;
        }
        let mut d = [0u32; 7];
        d.copy_from_slice(&words(b, 1, 7));
        Decoded::Got(Request::Select(Descriptor(d)), 32)
    }

    /// The data word count of a cmd 7 or cmd 13 (word 4), once the whole request is in `b`.
    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-513
    fn counted(cmd: u8, b: &[u8]) -> Result<usize, Decoded> {
        if b.len() < 20 {
            return Err(Decoded::Need);
        }
        let n = rd(b, 4).unwrap();
        if n > MAX_WORDS {
            return Err(Decoded::TooLong(cmd, n));
        }
        if b.len() < 20 + 4 * n as usize {
            return Err(Decoded::Need);
        }
        Ok(n as usize)
    }

    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-513
    fn decode_chunk(b: &[u8]) -> Decoded {
        let n = match Self::counted(CMD_CHUNK, b) {
            Ok(n) => n,
            Err(d) => return d,
        };
        let q = Request::Chunk {
            number: rd(b, 1).unwrap(),
            fletcher: Fletcher {
                a: rd(b, 2).unwrap(),
                b: rd(b, 3).unwrap(),
            },
            words: words(b, 5, n),
        };
        Decoded::Got(q, 20 + 4 * n)
    }

    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-513
    fn decode_end(b: &[u8]) -> Decoded {
        if b.len() < 8 {
            return Decoded::Need;
        }
        let flag = rd(b, 1).unwrap();
        if flag == 0 {
            return Decoded::Got(Request::End { flag, extra: 0 }, 8);
        }
        if b.len() < 12 {
            return Decoded::Need;
        }
        let extra = rd(b, 2).unwrap();
        Decoded::Got(Request::End { flag, extra }, 12)
    }

    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-513
    fn decode_progress(b: &[u8]) -> Decoded {
        let n = match Self::counted(CMD_PROGRESS, b) {
            Ok(n) => n,
            Err(d) => return d,
        };
        let a = words(b, 1, 3);
        let q = Request::Progress {
            args: [a[0], a[1], a[2]],
            data: words(b, 5, n),
        };
        Decoded::Got(q, 20 + 4 * n)
    }

    /// One-line description for the log.
    // TRLC-LINKS: REQ-SDK-055
    pub fn summary(&self) -> String {
        match self {
            Request::Chunk {
                number,
                words,
                fletcher,
            } => {
                format!(
                    "cmd 7 chunk #{number} {} words fletcher {:08x}.{:08x}",
                    words.len(),
                    fletcher.a,
                    fletcher.b
                )
            }
            Request::Select(d) => format!("cmd 5 select {:08x?}", d.0),
            other => format!("cmd {} {other:?}", other.cmd()),
        }
    }
}

/// cmd 4 reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartitionInfo {
    pub status: u32,
    pub version: u32,
    pub kind: u32,
    pub word3: u32,
    pub word4: u32,
    /// Non-zero: the unit refuses to write this (host) partition because its twin is invalid.
    pub twin_refuse: u32,
    pub word6: u32,
}

impl PartitionInfo {
    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-513
    pub fn to_words(&self) -> [u32; 7] {
        [
            self.status,
            self.version,
            self.kind,
            self.word3,
            self.word4,
            self.twin_refuse,
            self.word6,
        ]
    }
}

/// A reply, typed by the command it answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Hello(u32),
    Begin(u32),
    Info([u32; 9]),
    PartitionInfo(PartitionInfo),
    /// Accepted: the 14 words after the status 1.
    SelectOk([u32; 14]),
    /// Refused: status 0 then this word (0xFFFFFFFF).
    SelectRefused(u32),
    Open(u32),
    Chunk(u32),
    Finish(u32),
    End,
    Progress,
}

impl Reply {
    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-513
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        match self {
            Reply::Hello(v) | Reply::Begin(v) | Reply::Open(v) | Reply::Finish(v) => w(&mut o, *v),
            Reply::Info(a) => a.iter().for_each(|v| w(&mut o, *v)),
            Reply::PartitionInfo(p) => p.to_words().iter().for_each(|v| w(&mut o, *v)),
            Reply::SelectOk(_) | Reply::SelectRefused(_) => self.encode_select(&mut o),
            Reply::Chunk(s) => {
                w(&mut o, *s);
                w(&mut o, 0);
            }
            Reply::End => o.extend_from_slice(&[0; 12]),
            Reply::Progress => o.extend_from_slice(&[0; 8]),
        }
        o
    }

    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-513
    fn encode_select(&self, o: &mut Vec<u8>) {
        match self {
            Reply::SelectOk(t) => {
                w(o, 1);
                t.iter().for_each(|v| w(o, *v));
            }
            Reply::SelectRefused(v) => {
                w(o, 0);
                w(o, *v);
            }
            _ => unreachable!("not a cmd 5 reply"),
        }
    }

    /// Decode the reply to `cmd` from the front of `b`. `Ok(None)` = more bytes needed;
    /// commands without a reply (8) are not passed here.
    // ENGMODEL-LINKS: DO-SDK-UPD-REPLY
    // TRLC-LINKS: REQ-SDK-503
    pub fn decode(cmd: u8, b: &[u8]) -> Result<Option<(Reply, usize)>, String> {
        match cmd {
            CMD_HELLO | CMD_BEGIN | CMD_OPEN | CMD_FINISH => Ok(Self::decode_status(cmd, b)),
            CMD_INFO => Ok(Self::decode_info(b)),
            CMD_PARTITION_INFO => Ok(Self::decode_partition_info(b)),
            CMD_SELECT => Self::decode_select(b),
            CMD_CHUNK => Ok((b.len() >= 8).then(|| (Reply::Chunk(rd(b, 0).unwrap()), 8))),
            CMD_END | CMD_PROGRESS => Ok(Self::decode_empty(cmd, b)),
            c => Err(format!("no reply format for cmd {c}")),
        }
    }

    /// The one-word replies (cmds 1, 2, 6, 9).
    // TRLC-LINKS: REQ-SDK-503
    fn decode_status(cmd: u8, b: &[u8]) -> Option<(Reply, usize)> {
        let v = rd(b, 0)?;
        let r = match cmd {
            CMD_HELLO => Reply::Hello(v),
            CMD_BEGIN => Reply::Begin(v),
            CMD_OPEN => Reply::Open(v),
            _ => Reply::Finish(v),
        };
        Some((r, 4))
    }

    // TRLC-LINKS: REQ-SDK-503
    fn decode_info(b: &[u8]) -> Option<(Reply, usize)> {
        if b.len() < 0x24 {
            return None;
        }
        Some((Reply::Info(words(b, 0, 9).try_into().unwrap()), 0x24))
    }

    // TRLC-LINKS: REQ-SDK-503
    fn decode_partition_info(b: &[u8]) -> Option<(Reply, usize)> {
        if b.len() < 0x1c {
            return None;
        }
        let x = words(b, 0, 7);
        let p = PartitionInfo {
            status: x[0],
            version: x[1],
            kind: x[2],
            word3: x[3],
            word4: x[4],
            twin_refuse: x[5],
            word6: x[6],
        };
        Some((Reply::PartitionInfo(p), 0x1c))
    }

    // TRLC-LINKS: REQ-SDK-503
    fn decode_select(b: &[u8]) -> Result<Option<(Reply, usize)>, String> {
        if b.len() < 8 {
            return Ok(None);
        }
        match rd(b, 0).unwrap() {
            1 if b.len() >= 0x3c => Ok(Some((
                Reply::SelectOk(words(b, 0, 15)[1..].try_into().unwrap()),
                0x3c,
            ))),
            1 => Ok(None),
            0 => Ok(Some((Reply::SelectRefused(rd(b, 1).unwrap()), 8))),
            v => Err(format!("cmd 5 reply status {v:#x}")),
        }
    }

    /// The replies that carry only zero words (cmd 10: three, cmd 13: two).
    // TRLC-LINKS: REQ-SDK-503
    fn decode_empty(cmd: u8, b: &[u8]) -> Option<(Reply, usize)> {
        let (r, n) = if cmd == CMD_END {
            (Reply::End, 12)
        } else {
            (Reply::Progress, 8)
        };
        (b.len() >= n).then_some((r, n))
    }
}

/// Whether the unit sends a reply to this command.
// TRLC-LINKS: REQ-SDK-503
pub fn has_reply(cmd: u8) -> bool {
    cmd != CMD_ABORT
}

/// The chunks of one record: its partition content (header sector + image) as LE words.
// TRLC-LINKS: REQ-SDK-503, REQ-SDK-508
pub fn chunks(r: &Record, words_per_chunk: usize) -> Vec<Request> {
    r.partition_bytes()
        .chunks(4 * words_per_chunk)
        .enumerate()
        .map(|(i, c)| Request::Chunk {
            number: i as u32,
            fletcher: Fletcher::of(c),
            words: c
                .chunks_exact(4)
                .map(|x| u32::from_le_bytes(x.try_into().unwrap()))
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hxpkg::RecordHead;

    // TRLC-LINKS: REQ-SDK-503
    #[test]
    fn request_roundtrip() {
        let r = Record::new(
            RecordHead {
                index: 4,
                version: 0x0380_0000,
                kind: 6,
            },
            vec![7; 40],
        )
        .unwrap();
        let mut reqs = vec![
            Request::Hello,
            Request::Begin,
            Request::Info,
            Request::PartitionInfo { index: 3 },
            Request::Select(Descriptor::from_record(&r)),
            Request::Open,
            Request::Abort,
            Request::Finish,
            Request::End { flag: 0, extra: 0 },
            Request::End { flag: 1, extra: 9 },
            Request::Progress {
                args: [0; 3],
                data: vec![1234],
            },
            Request::Other(0x0b),
        ];
        reqs.extend(chunks(&r, 16));
        for q in reqs {
            let b = q.encode();
            assert_eq!(
                Request::decode(&b),
                Decoded::Got(q.clone(), b.len()),
                "{q:?}"
            );
            if b.len() > 4 {
                assert_eq!(Request::decode(&b[..b.len() - 1]), Decoded::Need, "{q:?}");
            }
        }
        assert_eq!(
            Request::Select(Descriptor::from_record(&r)).encode()[..4],
            [0xAA, 0, 0, 5]
        );
    }

    // TRLC-LINKS: REQ-SDK-503
    #[test]
    fn reply_roundtrip() {
        let cases = [
            (CMD_HELLO, Reply::Hello(PROTOCOL_ID)),
            (CMD_BEGIN, Reply::Begin(0)),
            (CMD_INFO, Reply::Info(INFO_BLOCK)),
            (
                CMD_PARTITION_INFO,
                Reply::PartitionInfo(PartitionInfo {
                    status: 1,
                    version: 2,
                    kind: 6,
                    word3: 4,
                    word4: 0,
                    twin_refuse: 0,
                    word6: 0,
                }),
            ),
            (CMD_SELECT, Reply::SelectOk(SELECT_TABLE)),
            (CMD_SELECT, Reply::SelectRefused(0xffff_ffff)),
            (CMD_OPEN, Reply::Open(0)),
            (CMD_CHUNK, Reply::Chunk(ST_BAD_CHECKSUM)),
            (CMD_FINISH, Reply::Finish(ST_VERIFY_FAILED)),
            (CMD_END, Reply::End),
            (CMD_PROGRESS, Reply::Progress),
        ];
        for (c, r) in cases {
            let b = r.encode();
            assert_eq!(Reply::decode(c, &b).unwrap(), Some((r.clone(), b.len())));
            assert_eq!(Reply::decode(c, &b[..b.len() - 1]).unwrap(), None);
        }
        assert!(Reply::decode(CMD_SELECT, &[7, 0, 0, 0, 0, 0, 0, 0]).is_err());
    }

    // TRLC-LINKS: REQ-SDK-508
    #[test]
    fn chunks_cover_partition() {
        let r = Record::new(
            RecordHead {
                index: 4,
                version: 1,
                kind: 6,
            },
            vec![9; 4000],
        )
        .unwrap();
        let c = chunks(&r, 100);
        let mut all = Fletcher::new();
        let mut n = 0;
        for (i, q) in c.iter().enumerate() {
            let Request::Chunk {
                words,
                fletcher,
                number,
            } = q
            else {
                panic!()
            };
            assert_eq!(*number, i as u32);
            let b: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            assert_eq!(Fletcher::of(&b), *fletcher);
            all.update(&b);
            n += words.len();
        }
        assert_eq!(n as u32, r.word_count);
        assert_eq!(all, r.stored_fletcher());
        assert_eq!(Descriptor::from_record(&r).fletcher(), r.stored_fletcher());
    }

    // TRLC-LINKS: REQ-SDK-503
    #[test]
    fn oversize_chunk_flagged() {
        let mut b = (u32::from(CMD_CHUNK) << 24).to_le_bytes().to_vec();
        b.extend([0u8; 12]);
        b.extend((MAX_WORDS + 1).to_le_bytes());
        assert_eq!(
            Request::decode(&b),
            Decoded::TooLong(CMD_CHUNK, MAX_WORDS + 1)
        );
        let f = select_frame(1, 0, &[3]);
        assert_eq!(parse_frame(&f), Some((1, 0, vec![3], 9)));
        assert_eq!(parse_frame(&f[..8]), None);
    }
}

/// Kani proofs of the wire framing (spec 08 §6 selection frames, §7.4 requests): parsing any
/// short input never panics or reads past it, and what the client encodes decodes to itself.
/// Proof code only: compiled under `cfg(kani)`, it changes nothing the client does.
#[cfg(kani)]
mod verification {
    use super::*;

    /// Parsing any input of up to 12 bytes never panics, uses at most the input, and returns
    /// the body the length field names.
    // TRLC-LINKS: REQ-SDK-502
    #[kani::proof]
    #[kani::unwind(13)]
    fn parse_frame_stays_in_bounds() {
        let buf: [u8; 12] = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= buf.len());
        let b = &buf[..len];
        if let Some((ty, svc, body, used)) = parse_frame(b) {
            assert!(used <= len && used == 8 + body.len());
            assert_eq!(ty, u16::from_le_bytes([b[0], b[1]]));
            assert_eq!(svc, u16::from_le_bytes([b[2], b[3]]));
            assert_eq!(&body[..], &b[8..used]);
            kani::cover!(!body.is_empty());
        } else {
            kani::cover!(len >= 8);
        }
    }

    /// A selection frame the client builds parses back to its fields and length.
    // TRLC-LINKS: REQ-SDK-502
    #[kani::proof]
    #[kani::unwind(13)]
    fn select_frame_round_trips() {
        let ty: u16 = kani::any();
        let svc: u16 = kani::any();
        let body: [u8; 3] = kani::any();
        let n: usize = kani::any();
        kani::assume(n <= body.len());
        let f = select_frame(ty, svc, &body[..n]);
        let (t2, s2, b2, used) = parse_frame(&f).expect("a built frame parses");
        assert!(t2 == ty && s2 == svc && used == f.len());
        assert_eq!(&b2[..], &body[..n]);
        kani::cover!(n == 3);
    }

    /// Decoding any input of up to 24 bytes never panics; a decoded request used at most the
    /// input, and a chunk or progress length over MAX_WORDS is refused, never read.
    // TRLC-LINKS: REQ-SDK-503
    #[kani::proof]
    #[kani::unwind(8)]
    fn request_decode_stays_in_bounds() {
        let buf: [u8; 24] = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= buf.len());
        match Request::decode(&buf[..len]) {
            Decoded::Got(r, used) => {
                assert!(used >= 4 && used <= len);
                kani::cover!(matches!(r, Request::Chunk { .. }));
                kani::cover!(matches!(r, Request::End { flag: 1.., .. }));
            }
            Decoded::TooLong(_, n) => assert!(n > MAX_WORDS),
            Decoded::Need => kani::cover!(len >= 4),
        }
    }

    /// A chunk request the client encodes (with up to one data word, so the proof stays within
    /// its memory bound; the tests cover longer chunks) decodes to the same fields and uses
    /// every byte.
    // TRLC-LINKS: REQ-SDK-503
    #[kani::proof]
    #[kani::unwind(6)]
    fn chunk_encode_decode_round_trips() {
        let with_word: bool = kani::any();
        let word: u32 = kani::any();
        let words = if with_word { vec![word] } else { Vec::new() };
        let n = words.len();
        let (number, a, b): (u32, u32, u32) = (kani::any(), kani::any(), kani::any());
        let r = Request::Chunk {
            number,
            fletcher: Fletcher { a, b },
            words,
        };
        let bytes = r.encode();
        assert_eq!(bytes.len(), 20 + 4 * n);
        match Request::decode(&bytes) {
            Decoded::Got(
                Request::Chunk {
                    number: n2,
                    fletcher,
                    words,
                },
                used,
            ) => {
                assert!(used == bytes.len() && n2 == number);
                assert!(fletcher.a == a && fletcher.b == b);
                assert!(words.len() == n && (n == 0 || words[0] == word));
                kani::cover!(n == 1);
            }
            _ => panic!("a chunk the client encodes decodes as that chunk"),
        }
    }
}
