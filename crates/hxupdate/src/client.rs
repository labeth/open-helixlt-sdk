// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Update client: connects to the update service, reads the unit's state, writes a package.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hxpkg::partition::{self, MAP};
use hxpkg::{Package, Record};

use crate::pipe::{self, Stream};
use crate::proto::{self, Descriptor, PartitionInfo, Reply, Request};
use crate::transport::{Target, Transport, TransportError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Transport(TransportError),
    /// The unit answered something this client does not expect.
    Protocol(String),
    /// The unit refused a step.
    Refused(String),
    /// This client refused a step (safety rule).
    Safety(String),
    /// The rescue image can read neither host copy: it writes record 0 only after an unlock ([`crate::diag::unlock`])
    /// on this connection. The package is a complete one with record 0; nothing was written.
    NeedsUnlock(String),
    /// Simulator harness: the requested cut point was reached and the client stopped there.
    SimCut(String),
    /// The unit did not answer within the wall-clock reply timeout; the client closed the
    /// stream (as far as the unit takes the close) and ended the session.
    NoReply(String),
    /// The user asked to stop ([`Session::stop`]); the client stopped between two records. Says
    /// what the unit holds and what to do.
    Stopped(String),
    /// Every record was written and verified, but cmd 10 did not go out whole.
    EndNotSent(String),
    /// Every record was written and verified and cmd 10 went out, but its answer did not
    /// arrive: the unit is most likely resetting. Not a failed update.
    EndUnconfirmed(String),
}

/// A cut point for a simulator power-cut sweep (`gate::cut_plan` descriptors). The client stops
/// there; the harness then cuts the simulated unit's power.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimCut {
    /// Before the first command `n` of the write phase (cmd 2 itself, or after cmd 2).
    BeforeCmd(u8),
    /// Part-way through chunk `k` of record `r`: half of the request is sent.
    Inside(u32, u32),
    /// Chunk `k` of record `r` fails its checksum every time, so the client aborts; stop before
    /// that cmd 8.
    Abort(u32, u32),
}

impl SimCut {
    // TRLC-LINKS: REQ-SDK-052
    pub fn parse(s: &str) -> Option<Self> {
        let p: Vec<&str> = s.split(':').collect();
        match p.as_slice() {
            ["before-cmd", n] => n.parse().ok().map(SimCut::BeforeCmd),
            ["inside", r, k] => Some(SimCut::Inside(r.parse().ok()?, k.parse().ok()?)),
            ["abort", r, k] => Some(SimCut::Abort(r.parse().ok()?, k.parse().ok()?)),
            _ => None,
        }
    }
    // TRLC-LINKS: REQ-SDK-052
    pub fn desc(&self) -> String {
        match self {
            SimCut::BeforeCmd(n) => format!("before-cmd:{n}"),
            SimCut::Inside(r, k) => format!("inside:{r}:{k}"),
            SimCut::Abort(r, k) => format!("abort:{r}:{k}"),
        }
    }
}

impl Error {
    /// What stands before the reason in the message.
    // TRLC-LINKS: REQ-SDK-504, REQ-SDK-511
    fn heading(&self) -> &'static str {
        match self {
            Error::Protocol(_) => "protocol: ",
            Error::Refused(_) => "unit refused: ",
            Error::Safety(_) | Error::NeedsUnlock(_) => "safety: ",
            Error::SimCut(_) => "SIM-CUT ",
            Error::NoReply(_) => "no reply: ",
            Error::Stopped(_) => "stopped: ",
            _ => "",
        }
    }
}

impl fmt::Display for Error {
    // TRLC-LINKS: REQ-SDK-504, REQ-SDK-511
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Transport(e) => write!(f, "transport: {e}"),
            Error::Protocol(s)
            | Error::Refused(s)
            | Error::Safety(s)
            | Error::NeedsUnlock(s)
            | Error::SimCut(s)
            | Error::NoReply(s)
            | Error::Stopped(s) => write!(f, "{}{s}", self.heading()),
            Error::EndNotSent(s) => write!(
                f,
                "every record is written and verified, but the end command could not be sent: {s}"
            ),
            Error::EndUnconfirmed(s) => write!(
                f,
                "end sent; the unit is resetting (its answer did not arrive: {s})"
            ),
        }
    }
}

impl From<TransportError> for Error {
    // TRLC-LINKS: REQ-SDK-504
    fn from(e: TransportError) -> Self {
        Error::Transport(e)
    }
}

/// Message log: every request and reply, with time order. Write mode requires a file.
#[derive(Default)]
pub struct Log {
    pub lines: Vec<String>,
    file: Option<Box<dyn Write>>,
    /// Keep lines in memory too.
    pub keep: bool,
    /// Why the file did not take a line (the first time).
    failed: Option<String>,
}

impl Log {
    // TRLC-LINKS: REQ-SDK-055
    pub fn memory() -> Self {
        Self {
            keep: true,
            ..Default::default()
        }
    }
    // ENGMODEL-LINKS: IF-SDK-UPD-LOG
    // TRLC-LINKS: REQ-SDK-055
    pub fn to_writer(w: Box<dyn Write>) -> Self {
        Self {
            file: Some(w),
            ..Default::default()
        }
    }
    // TRLC-LINKS: REQ-SDK-055
    pub fn has_file(&self) -> bool {
        self.file.is_some()
    }
    // ENGMODEL-LINKS: IF-SDK-UPD-LOG, DO-SDK-UPDATE-LOG, FLOW-SDK-UPD-SESSION
    // TRLC-LINKS: REQ-SDK-055
    pub fn line(&mut self, s: String) {
        if let Some(f) = self.file.as_mut() {
            if let Err(e) = writeln!(f, "{s}").and_then(|()| f.flush()) {
                self.failed.get_or_insert(e.to_string());
            }
        }
        if self.keep {
            self.lines.push(s);
        }
    }
    /// Why the log is not complete: a line that its file did not take.
    // TRLC-LINKS: REQ-SDK-520
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }
}

// TRLC-LINKS: REQ-SDK-055
fn hex(b: &[u8], max: usize) -> String {
    let mut s: String = b.iter().take(max).map(|x| format!("{x:02x}")).collect();
    if b.len() > max {
        s.push_str(&format!("…(+{})", b.len().saturating_sub(max)));
    }
    s
}

/// Bytes in the two host partitions.
// TRLC-LINKS: REQ-SDK-504
fn both_host_copies() -> u64 {
    [0u32, 1]
        .into_iter()
        .filter_map(partition::for_record)
        .map(|p| p.max_image_bytes())
        .sum()
}

/// Reply time per byte on a unit for the commands whose work grows with the data, measured on one
/// unit (updates by the maker's program): part-info reads a valid image whole at about
/// 2.1 us/B (the slowest), select about 1.1 us/B, finish about 0.5 us/B.
pub const UNIT_US_PER_BYTE: f64 = 2.1;
/// Margin over [`UNIT_US_PER_BYTE`].
pub const SIZE_MARGIN: f64 = 3.0;

/// Longest the client waits for the unit to answer its close after a reply timeout.
pub const CLOSE_AFTER_TIMEOUT: Duration = Duration::from_secs(10);

/// Access level of a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Only cmds 1, 3, 4 can be sent.
    ReadOnly,
    ReadWrite,
}

/// How [`Session::connect`] opens a session: its access level and the log it writes.
pub struct SessionOpts {
    pub access: Access,
    pub log: Log,
}

/// A connected update-service session.
pub struct Session<'t, T: Transport> {
    t: &'t mut T,
    stream: Stream,
    rx: Vec<u8>,
    pub g: proto::Guesses,
    pub log: Log,
    access: Access,
    /// Poll rounds without progress before giving up.
    pub idle_limit: usize,
    /// Wall-clock time to wait for the answer to a request, whatever else arrives meanwhile
    /// (from [`Transport::reply_timeout`]). After it the client closes the stream and ends the
    /// session with [`Error::NoReply`].
    pub reply_timeout: Duration,
    /// Wall-clock reply time allowed per byte the unit reads or writes for a request (cmd 4:
    /// the partition's capacity, as the unit reads a valid image whole; cmd 5 and 9: the record
    /// selected), on top of nothing: the request gets the larger of this and
    /// [`reply_timeout`](Self::reply_timeout). Default [`UNIT_US_PER_BYTE`] times
    /// [`SIZE_MARGIN`] times the transport's slowdown.
    pub us_per_byte: f64,
    /// Reply timeout of the request in progress.
    limit: Duration,
    /// Words of the record selected (for cmd 9).
    current_words: Option<u32>,
    /// The stream is out of step with the unit (spec 08 §7.4); no more requests.
    dead: bool,
    /// Transfers with bytes after their last message (ignored, logged).
    pub trailing: u32,
    /// Messages for other local ports (an earlier session's late acknowledgement or close
    /// reply), ignored and logged.
    pub foreign: u32,
    /// Simulator harness only: stop at this cut point.
    pub sim_cut: Option<SimCut>,
    begun: bool,
    /// Simulator only: before cmd 2 query cmd 4 only for partitions 0, 1 and the records
    /// written (`inspect: reduced` in the log). Device writes always query all 16.
    pub reduced_inspect: bool,
    current_record: Option<u32>,
    /// The unit runs the rescue image ([`Options::rescue_unit`]): other time limits, and other
    /// advice when something goes wrong.
    rescue_unit: bool,
    /// Set (by a signal handler) when the user wants to stop. [`update`] reads it only between
    /// records and before anything is written, never while a record is open.
    pub stop: Option<&'static AtomicBool>,
    /// Cmd 10 is being sent / went out whole.
    ending: bool,
    end_sent: bool,
}

impl<'t, T: Transport> Session<'t, T> {
    /// Open the service stream and select the update service (spec 08 §7.2).
    // ENGMODEL-LINKS: SM-SDK-UPD-SESSION, STATE-SDK-UPD-OPENING, IF-SDK-USB-UPDATE, FLOW-SDK-UPD-SESSION
    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-502
    pub fn connect(t: &'t mut T, g: proto::Guesses, opts: SessionOpts) -> Result<Self, Error> {
        let SessionOpts { access, mut log } = opts;
        let local = g.client_port.unwrap_or_else(fresh_host_port);
        log.line(format!(
            "target {:?}, access {access:?}, open stream {local:#06x} -> {:#06x}",
            t.target(),
            g.service_port
        ));
        let stream = Stream::open(local, g.service_port, g.stream.clone());
        let reply_timeout = t.reply_timeout();
        let slowdown = t.slowdown();
        log.line(format!(
            "reply timeout {} s, {} us per byte for cmds 4, 5, 9",
            reply_timeout.as_secs_f64(),
            UNIT_US_PER_BYTE * SIZE_MARGIN * slowdown
        ));
        let mut s = Self {
            t,
            stream,
            rx: Vec::new(),
            g,
            log,
            access,
            idle_limit: idle_limit(slowdown),
            reply_timeout,
            us_per_byte: UNIT_US_PER_BYTE * SIZE_MARGIN * slowdown,
            limit: reply_timeout,
            current_words: None,
            dead: false,
            trailing: 0,
            foreign: 0,
            sim_cut: None,
            begun: false,
            reduced_inspect: false,
            current_record: None,
            rescue_unit: false,
            stop: None,
            ending: false,
            end_sent: false,
        };
        s.select_service()?;
        Ok(s)
    }

    /// Wait for the stream to open, send the two frames that select the update service and
    /// check the unit's answer (spec 08 §7.2).
    // ENGMODEL-LINKS: TR-SDK-UPD-SERVICE-SELECTED, TR-SDK-UPD-SERVICE-REFUSED, EVT-SDK-UPD-SERVICE-OK, EVT-SDK-UPD-SERVICE-BAD, STATE-SDK-UPD-SELECTED
    // TRLC-LINKS: REQ-SDK-502
    fn select_service(&mut self) -> Result<(), Error> {
        self.flush()?;
        self.wait(|s| s.stream.state != pipe::State::Opening)?;
        if self.stream.state != pipe::State::Open {
            return Err(Error::Protocol("stream not opened".into()));
        }
        let hb = self.g.handler_body.clone();
        let handler = proto::select_frame(self.g.select_type, 0, &hb);
        let sel = proto::select_frame(self.g.select_type, 0, &[proto::SERVICE_UPDATE]);
        self.log
            .line(format!("> select service 3: {}", hex(&sel, 32)));
        self.stream.write(&sel);
        self.log
            .line(format!("> service frame: {}", hex(&handler, 32)));
        self.stream.write(&handler);
        self.flush()?;
        self.wait(|s| proto::parse_frame(&s.rx).is_some())?;
        let (ty, svc, body, used) = proto::parse_frame(&self.rx).unwrap();
        self.rx.drain(..used);
        self.log.line(format!(
            "< frame type {ty} svc {svc} body {}",
            hex(&body, 16)
        ));
        // Spec 08 §7.2: type 0, service 3, the first two bytes of the frame sent.
        let want: Vec<u8> = hb.iter().take(2).copied().collect();
        let service_reply = ty == 0 && svc == u16::from(proto::SERVICE_UPDATE);
        if ty == 3 && body == [0xff] {
            return Err(Error::Protocol(crate::recovery::SERVICE_REFUSED.into()));
        }
        if !service_reply || body != want {
            return Err(Error::Protocol(format!(
                "unexpected service reply type {ty} svc {svc} {body:02x?}"
            )));
        }
        Ok(())
    }

    // TRLC-LINKS: REQ-SDK-500
    fn flush(&mut self) -> Result<(), Error> {
        let msgs = self.stream.pump();
        for t in pipe::out_transfers(&msgs) {
            self.t.send(&t)?;
        }
        self.end_sent |= self.ending && self.stream.pending() == 0;
        Ok(())
    }

    /// The user asked to stop.
    // TRLC-LINKS: REQ-SDK-508
    fn stop_requested(&self) -> bool {
        self.stop.is_some_and(|s| s.load(Ordering::SeqCst))
    }

    /// Exchange transfers until `done` holds. If the unit does not get there within
    /// [`reply_timeout`](Self::reply_timeout) (wall clock), close the stream and end the session.
    // ENGMODEL-LINKS: TR-SDK-UPD-NO-REPLY-SELECTED, TR-SDK-UPD-NO-REPLY-BEGUN, TR-SDK-UPD-NO-REPLY-WRITING, EVT-SDK-UPD-NO-REPLY, STATE-SDK-UPD-DEAD
    // TRLC-LINKS: REQ-SDK-504
    fn wait(&mut self, done: impl Fn(&Self) -> bool) -> Result<(), Error> {
        let limit = self.limit;
        self.limit = self.reply_timeout;
        match self.exchange(&done, limit) {
            Err(Error::NoReply(m)) => {
                self.log.line(format!("TIMEOUT {m}; closing the stream"));
                self.stream.close_now();
                let closed = self.flush().is_ok()
                    && self
                        .exchange(
                            &|s: &Self| s.stream.state == pipe::State::Closed,
                            CLOSE_AFTER_TIMEOUT.min(self.reply_timeout),
                        )
                        .is_ok();
                let how = if closed {
                    "the stream was closed"
                } else {
                    "the stream close was not answered"
                };
                self.log.line(format!("close after timeout: {how}"));
                self.dead = true;
                Err(Error::NoReply(format!("{m}; {how}")))
            }
            r => r,
        }
    }

    /// The reply timeout for `q`: [`reply_timeout`](Self::reply_timeout), or more for a
    /// request whose work grows with the data. Measured in updates by the maker's own program
    /// on one unit: part-info took up to 120.8 s (record 15, 54 MB image read whole), select up
    /// to 60.8 s and finish up to 25.5 s (record 15); see [`UNIT_US_PER_BYTE`].
    // TRLC-LINKS: REQ-SDK-504
    pub fn reply_timeout_for(&self, q: &Request) -> Duration {
        let bytes: u64 = match q {
            // the rescue image reads both host copies whole, for each of these
            Request::PartitionInfo { index: 0 | 1 } if self.rescue_unit => both_host_copies(),
            Request::Select(d) if self.rescue_unit && d.index() <= 1 => both_host_copies(),
            Request::Open if self.rescue_unit && self.current_record.is_some_and(|r| r <= 1) => {
                both_host_copies()
            }
            Request::PartitionInfo { index } => {
                partition::for_record(*index).map_or(0, |p| p.listed_bytes())
            }
            Request::Select(d) => u64::from(d.word_count()).saturating_mul(4),
            Request::Finish => u64::from(self.current_words.unwrap_or(0)).saturating_mul(4),
            _ => 0,
        };
        #[allow(clippy::cast_precision_loss)] // sizes far below 2^52
        let secs = bytes as f64 * self.us_per_byte / 1e6;
        if secs.is_finite() && secs > self.reply_timeout.as_secs_f64() {
            Duration::try_from_secs_f64(secs).unwrap_or(Duration::MAX)
        } else {
            self.reply_timeout
        }
    }

    /// Exchange transfers until `done` holds, at most `limit` (wall clock).
    // TRLC-LINKS: REQ-SDK-504
    fn exchange(&mut self, done: &dyn Fn(&Self) -> bool, limit: Duration) -> Result<(), Error> {
        let start = Instant::now();
        let mut idle: usize = 0;
        while !done(self) {
            self.check_live()?;
            if self.receive(done, &mut idle)? {
                // Acknowledgements go out with the next request; the unit may be gone
                // already (cmd 10 resets it right after its reply).
                return Ok(());
            }
            if start.elapsed() > limit {
                return Err(Error::NoReply(format!(
                    "the unit did not answer within {} s",
                    limit.as_secs_f64()
                )));
            }
            self.flush()?;
        }
        Ok(())
    }

    // ENGMODEL-LINKS: TR-SDK-UPD-STREAM-LOST, EVT-SDK-UPD-STREAM-ERROR
    // TRLC-LINKS: REQ-SDK-501
    fn check_live(&self) -> Result<(), Error> {
        if self.stream.is_live() {
            return Ok(());
        }
        Err(Error::Protocol(format!(
            "stream ended: {}",
            self.stream
                .error
                .clone()
                .unwrap_or_else(|| "closed by the unit".into())
        )))
    }

    /// One IN transfer, taken into the stream; whether `done` holds after it. Counts polls
    /// without a transfer in `idle` and gives up after [`idle_limit`](Self::idle_limit).
    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-504
    fn receive(&mut self, done: &dyn Fn(&Self) -> bool, idle: &mut usize) -> Result<bool, Error> {
        let Some(tr) = self.t.recv()? else {
            *idle = idle.saturating_add(1);
            if *idle > self.idle_limit {
                return Err(Error::Transport(TransportError::Timeout));
            }
            return Ok(false);
        };
        *idle = 0;
        self.take_transfer(&tr)?;
        Ok(done(self))
    }

    // ENGMODEL-LINKS: DO-SDK-UPD-REPLY
    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-501
    fn take_transfer(&mut self, tr: &[u8]) -> Result<(), Error> {
        let (msgs, err) = pipe::split(tr);
        if let Some(e) = err {
            self.tolerate(e, &msgs, tr)?;
        }
        for m in msgs {
            self.take_message(&m);
        }
        self.rx.extend(self.stream.read());
        Ok(())
    }

    /// Bytes after the last complete, length-valid message (seen in the simulator: a unit
    /// transfer longer than its messages). Only an overrun after at least one whole message is
    /// tolerated, counted and logged; reserved bits or a transfer without a message are errors.
    /// The message pipe has no checksum (spec 08 §6.1).
    // TRLC-LINKS: REQ-SDK-501, REQ-SDK-055
    fn tolerate(
        &mut self,
        e: pipe::PipeError,
        msgs: &[pipe::Message],
        tr: &[u8],
    ) -> Result<(), Error> {
        match e {
            pipe::PipeError::Overrun { at } if !msgs.is_empty() => {
                self.trailing = self.trailing.saturating_add(1);
                self.log.line(format!(
                    "< WARNING {} bytes after the last message ignored (#{}): {}",
                    tr.len().saturating_sub(at),
                    self.trailing,
                    hex(&tr[at..], 32)
                ));
                Ok(())
            }
            _ => Err(Error::Protocol(format!(
                "bad transfer from the unit: {e:?}: {}",
                hex(tr, 64)
            ))),
        }
    }

    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-501
    fn take_message(&mut self, m: &pipe::Message) {
        if m.dst != self.stream.local {
            // an earlier session's late acknowledgement or close reply
            self.foreign = self.foreign.saturating_add(1);
            self.log.line(format!(
                "< ignored: message for port {:#06x} (ours {:#06x}): {}",
                m.dst,
                self.stream.local,
                hex(&m.body, 32)
            ));
            return;
        }
        let before = self.stream.repeats;
        self.stream.on_message(m);
        if self.stream.repeats != before {
            self.log.line(format!(
                "< WARNING repeat of the last segment dropped (#{}): {}",
                self.stream.repeats,
                hex(&m.body, 24)
            ));
        }
    }

    /// Send one request; return its reply (`None` for cmd 8, which has none).
    // TRLC-LINKS: REQ-SDK-051, REQ-SDK-055
    pub fn call(&mut self, q: &Request) -> Result<Option<Reply>, Error> {
        if self.dead {
            return Err(Error::Safety("session ended; open a new one".into()));
        }
        if let Some(cut) = self.sim_cut.clone() {
            if let Some(r) = self.at_sim_cut(&cut, q) {
                return r;
            }
        }
        if let Request::Select(d) = q {
            self.current_record = Some(d.index());
            self.current_words = Some(d.word_count());
        }
        if q.cmd() == proto::CMD_BEGIN {
            self.begun = true;
        }
        self.call_inner(q)
    }

    /// Simulator harness: what happens to `q` at cut point `cut`, if anything.
    // TRLC-LINKS: REQ-SDK-052
    fn at_sim_cut(&mut self, cut: &SimCut, q: &Request) -> Option<Result<Option<Reply>, Error>> {
        if self.t.target() == Target::Device {
            return Some(Err(Error::Safety(
                "simulator cut points are not for a device".into(),
            )));
        }
        if self.cut_before(cut, q) {
            self.log.line(format!("SIM-CUT {}", cut.desc()));
            return Some(Err(Error::SimCut(cut.desc())));
        }
        match *cut {
            SimCut::Inside(r, k) if self.at_cut_chunk((r, k), q) => Some(self.cut_inside(cut, q)),
            SimCut::Abort(r, k) if self.at_cut_chunk((r, k), q) => {
                Some(self.call_inner(&with_bad_checksum(q)))
            }
            _ => None,
        }
    }

    /// The client stops before sending `q`.
    // TRLC-LINKS: REQ-SDK-052
    fn cut_before(&self, cut: &SimCut, q: &Request) -> bool {
        match (cut, q) {
            (SimCut::BeforeCmd(n), _) => q.cmd() == *n && (self.begun || *n == proto::CMD_BEGIN),
            (SimCut::Abort(_, _), Request::Abort) => true,
            _ => false,
        }
    }

    /// `q` is chunk `k` of record `r`.
    // TRLC-LINKS: REQ-SDK-052
    fn at_cut_chunk(&self, (r, k): (u32, u32), q: &Request) -> bool {
        let Request::Chunk { number, .. } = q else {
            return false;
        };
        self.current_record == Some(r) && *number == k
    }

    /// Half of the request, then stop: the cut falls inside this chunk.
    // TRLC-LINKS: REQ-SDK-052
    fn cut_inside(&mut self, cut: &SimCut, q: &Request) -> Result<Option<Reply>, Error> {
        let b = q.encode();
        self.stream.write(b.get(..b.len() / 2).unwrap_or_default());
        self.flush()?;
        self.wait(|s| s.stream.pending() == 0)?;
        self.log.line(format!(
            "SIM-CUT {} ({} of {} bytes sent)",
            cut.desc(),
            b.len() / 2,
            b.len()
        ));
        Err(Error::SimCut(cut.desc()))
    }

    // ENGMODEL-LINKS: DO-SDK-UPD-REQUEST, FLOW-SDK-UPD-SESSION
    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-505, REQ-SDK-055
    fn call_inner(&mut self, q: &Request) -> Result<Option<Reply>, Error> {
        if self.access == Access::ReadOnly && !q.is_read_only() {
            return Err(Error::Safety(format!(
                "cmd {} not allowed in read-only mode",
                q.cmd()
            )));
        }
        let b = q.encode();
        self.log.line(format!(
            "> {} [{} bytes] {}",
            q.summary(),
            b.len(),
            hex(&b, 24)
        ));
        self.limit = self.reply_timeout_for(q);
        if self.limit != self.reply_timeout {
            self.log
                .line(format!("  reply timeout {} s", self.limit.as_secs_f64()));
        }
        self.ending = q.cmd() == proto::CMD_END;
        self.stream.write(&b);
        self.flush()?;
        if !proto::has_reply(q.cmd()) {
            self.wait(|s| s.stream.pending() == 0)?;
            return Ok(None);
        }
        let cmd = q.cmd();
        self.wait(|s| !matches!(Reply::decode(cmd, &s.rx), Ok(None)))?;
        match Reply::decode(cmd, &self.rx) {
            Ok(Some((r, used))) => {
                self.log
                    .line(format!("< {r:?} [{}]", hex(&self.rx[..used], 24)));
                self.rx.drain(..used);
                Ok(Some(r))
            }
            Ok(None) => unreachable!(),
            Err(e) => {
                self.log
                    .line(format!("< undecodable: {} ({e})", hex(&self.rx, 32)));
                Err(Error::Protocol(e))
            }
        }
    }

    /// Close the stream and wait for the unit to acknowledge our data and answer the close (it
    /// acknowledges late, and our close goes out only after that). True if both sides closed.
    // ENGMODEL-LINKS: STATE-SDK-UPD-CLOSED
    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-505, REQ-SDK-511
    pub fn close_wait(&mut self) -> bool {
        if self.dead || self.stream.state == pipe::State::Closed {
            return self.stream.state == pipe::State::Closed;
        }
        self.stream.close();
        let _ = self.flush();
        let t = self.reply_timeout;
        let _ = self.exchange(&|s: &Self| s.stream.state == pipe::State::Closed, t);
        let ok = self.stream.state == pipe::State::Closed;
        self.log.line(format!(
            "close: {}",
            if ok {
                "closed by both sides"
            } else {
                "not answered"
            }
        ));
        ok
    }

    /// Close the stream (waiting for the handshake) and hand back the log.
    // TRLC-LINKS: REQ-SDK-500, REQ-SDK-505
    pub fn close(mut self) -> Log {
        self.close_wait();
        self.log
    }

    /// Link anomalies the client absorbed: exact repeats it dropped and transfers with trailing
    /// bytes it ignored. Defensive handling for real cables and host stacks; the simulator
    /// produces neither, so evidence runs need both at 0 (gate).
    // TRLC-LINKS: REQ-SDK-052
    pub fn anomalies(&self) -> (u32, u32) {
        (self.stream.repeats, self.trailing)
    }

    /// Log the anomaly summary (`pipe: repeats=R trailing=T`), at the end of every update.
    // TRLC-LINKS: REQ-SDK-055, REQ-SDK-052
    pub fn log_anomalies(&mut self) {
        let (r, t) = self.anomalies();
        let f = self.foreign;
        self.log
            .line(format!("pipe: repeats={r} trailing={t} foreign={f}"));
    }

    // TRLC-LINKS: REQ-SDK-055
    pub fn into_log(self) -> Log {
        self.log
    }
}

/// The chunk `q` with a checksum the unit refuses (simulator abort cut point).
// TRLC-LINKS: REQ-SDK-052
fn with_bad_checksum(q: &Request) -> Request {
    let Request::Chunk {
        number,
        fletcher,
        words,
    } = q
    else {
        return q.clone();
    };
    Request::Chunk {
        number: *number,
        fletcher: hxpkg::checksum::Fletcher {
            a: fletcher.a ^ 1,
            b: fletcher.b,
        },
        words: words.clone(),
    }
}

/// A host port on node 0x10, the USB host's node (the port id's high byte is the node; an open
/// from another node is answered towards that node, not over USB), not used before in this
/// process: 0x1001, 0x1002, ...
// TRLC-LINKS: REQ-SDK-502
fn fresh_host_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    HOST_NODE << 8 | n.checked_rem(0xFE).unwrap_or(0).saturating_add(1)
}

/// The USB host's node in port ids (high byte).
pub const HOST_NODE: u16 = 0x10;

/// What `inspect` learns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitInfo {
    pub protocol_id: u32,
    pub info: [u32; 9],
    /// Per partition index 0–15: the cmd 4 reply, or `None` if not queried.
    pub partitions: Vec<Option<PartitionInfo>>,
}

impl UnitInfo {
    /// Differences between the unit's answers and what this client assumes (spec 09 §2.1).
    // ENGMODEL-LINKS: EVT-SDK-UPD-UNEXPECTED-UNIT
    // TRLC-LINKS: REQ-SDK-506
    pub fn mismatches(&self) -> Vec<String> {
        let mut m = Vec::new();
        if self.protocol_id != proto::PROTOCOL_ID {
            m.push(format!(
                "protocol id {:#010x}, expected {:#010x}",
                self.protocol_id,
                proto::PROTOCOL_ID
            ));
        }
        if self.info[0] as usize != MAP.len() {
            m.push(format!(
                "unit reports {} partitions, expected 16",
                self.info[0]
            ));
        }
        for (i, p) in self.queried() {
            let want = partition::for_record(i).unwrap().kind;
            if p.kind != want {
                m.push(format!("partition {i} kind {}, expected {want}", p.kind));
            }
        }
        m
    }

    /// The queried partitions with their replies.
    // TRLC-LINKS: REQ-SDK-506
    pub fn queried(&self) -> impl Iterator<Item = (u32, &PartitionInfo)> {
        self.partitions
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.as_ref().map(|p| (i as u32, p)))
    }

    /// Partition `i`'s reply, if queried.
    // TRLC-LINKS: REQ-SDK-507, REQ-SDK-057
    pub fn partition(&self, i: u32) -> Option<&PartitionInfo> {
        self.partitions.get(i as usize).and_then(|p| p.as_ref())
    }

    /// Queried partitions the unit reports as not valid.
    // TRLC-LINKS: REQ-SDK-057
    pub fn invalid(&self) -> Vec<u32> {
        self.queried()
            .filter(|(_, p)| p.status != proto::PART_OK)
            .map(|(i, _)| i)
            .collect()
    }

    // TRLC-LINKS: REQ-SDK-505
    pub fn describe(&self) -> String {
        let mut s = format!(
            "protocol id {:#010x}, info {:x?}\n",
            self.protocol_id, self.info
        );
        for (i, p) in self.queried() {
            s.push_str(&format!(
                "partition {i:2}: status {} version {:#010x} kind {} twin-refuse {}\n",
                p.status, p.version, p.kind, p.twin_refuse
            ));
        }
        s
    }
}

/// Read-only queries: cmds 1 and 3 (hxupdate asks cmd 4 only once an update has begun: the
/// partitions are queried in [`update`], after cmd 2).
// ENGMODEL-LINKS: TR-SDK-UPD-INSPECT-DONE, EVT-SDK-UPD-INSPECTED
// TRLC-LINKS: REQ-SDK-505, REQ-SDK-051
pub fn inspect<T: Transport>(s: &mut Session<'_, T>) -> Result<UnitInfo, Error> {
    let Some(Reply::Hello(protocol_id)) = s.call(&Request::Hello)? else {
        return Err(Error::Protocol("bad cmd 1 reply".into()));
    };
    let Some(Reply::Info(info)) = s.call(&Request::Info)? else {
        return Err(Error::Protocol("bad cmd 3 reply".into()));
    };
    Ok(UnitInfo {
        protocol_id,
        info,
        partitions: vec![None; MAP.len()],
    })
}

/// Cmd 4 for the partitions in `which` (ascending, each once), after cmd 2. Each cmd 4 makes the
/// unit read its whole partition (cost proportional to its size, PROTOCOL.md §2a).
// TRLC-LINKS: REQ-SDK-506, REQ-SDK-057
pub fn query_partitions<T: Transport>(
    s: &mut Session<'_, T>,
    info: &mut UnitInfo,
    which: &[u32],
) -> Result<(), Error> {
    let mut which: Vec<u32> = which
        .iter()
        .copied()
        .filter(|i| (*i as usize) < MAP.len())
        .collect();
    which.sort_unstable();
    which.dedup();
    for index in which {
        if s.stop_requested() {
            return Err(stop_before_writing(s));
        }
        let Some(Reply::PartitionInfo(p)) = s.call(&Request::PartitionInfo { index })? else {
            return Err(Error::Protocol("bad cmd 4 reply".into()));
        };
        if let Some(slot) = info.partitions.get_mut(index as usize) {
            *slot = Some(p);
        }
    }
    Ok(())
}

/// Order in which records are written (spec 08 §7.6; ADR-SDK-HXU-WRITE-ORDER): data records in
/// index order, then the two host copies one after the other, each verified by the unit
/// before the next starts. Normally the twin (record 1) goes first, so that record 0, which a
/// loader most likely prefers, is replaced only once a verified new copy exists. If the unit
/// reports a host copy invalid (an interrupted earlier update), that copy goes first: the unit
/// refuses to write a host copy while its twin is invalid.
// ENGMODEL-LINKS: SM-SDK-UPD-HOST-COPIES, TR-SDK-UPD-HC-OPEN-1, TR-SDK-UPD-HC-REOPEN-1, TR-SDK-UPD-HC-OPEN-0, TR-SDK-UPD-HC-REOPEN-0, STATE-SDK-UPD-HC-BOTH-OLD, STATE-SDK-UPD-HC-1-INVALID, STATE-SDK-UPD-HC-0-INVALID
// TRLC-LINKS: REQ-SDK-057
pub fn write_order(pkg: &Package, unit: Option<&UnitInfo>) -> Vec<u32> {
    let invalid = |i: u32| {
        unit.and_then(|u| u.partition(i))
            .is_some_and(|p| p.status != proto::PART_OK)
    };
    let mut v: Vec<u32> = pkg
        .archive
        .records
        .iter()
        .map(|r| r.index)
        .filter(|i| *i > 1)
        .collect();
    // the data partitions the unit reports invalid first, then the others, each in index
    // order (the maker's update program does the same)
    v.sort_unstable_by_key(|i| (!invalid(*i), *i));
    let hosts = if invalid(0) && !invalid(1) {
        [0, 1]
    } else {
        [1, 0]
    };
    for h in hosts {
        if pkg.archive.record(h).is_some() {
            v.push(h);
        }
    }
    v
}

/// What an update does with records 0/1, the two copies of the host firmware, which provides
/// update mode. For a device only the gate allows more than [`HostRecords::Keep`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostRecords {
    /// Not sent; the update is refused unless the unit's copies are valid at the package's version.
    #[default]
    Keep,
    /// Only a copy that the unit reports invalid is written, beside a twin that is valid at the
    /// package's version and stays as it is.
    Repair,
    /// Both are written, one after the other.
    Write,
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Send cmd 10 (the unit resets) at the end. Not sent all the same when the unit reported a
    /// partition invalid at the start, a sign of update mode.
    pub end: bool,
    /// Called after each record with (record, done records, total).
    pub progress: Option<fn(u32, usize, usize)>,
    /// Send cmd 13 (progress total, spec 08 §7.4: optional); off by default.
    pub send_progress: bool,
    /// Simulator only: skip the pre-select cmd 4 for data records. Refused for a device;
    /// runs with it do not qualify a package (gate).
    pub sim_fast: bool,
    /// What happens to records 0/1.
    pub host: HostRecords,
    /// The unit runs our rescue image (its USB identity says so,
    /// [`crate::usb::Identity::own_service`]), which has its own order for records 0/1
    /// ([`write_rescue_unit`]).
    pub rescue_unit: bool,
    /// Simulator only, refused for a device: a unit with the maker's firmware and two valid host copies
    /// gets record 0 before record 1, not after it ([`write_order`]).
    pub record0_first: bool,
}

/// Result of a completed update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    pub records: Vec<u32>,
    pub chunks: usize,
    /// Why records 0/1 were not written, if they were not (for the user's console).
    pub host_note: Option<String>,
    /// Cmd 10 was sent: the unit resets by itself.
    pub ended: bool,
}

// ENGMODEL-LINKS: TR-SDK-UPD-SELECT-RECORD, EVT-SDK-UPD-SELECT, STATE-SDK-UPD-WRITING
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-057
fn write_record<T: Transport>(
    s: &mut Session<'_, T>,
    (r, ready): (&Record, &Prepared<'_>),
    sim_fast: bool,
) -> Result<usize, Error> {
    // No cmd 4 between records, as the maker's update program does (it queries every partition
    // once after cmd 2). Host copies only, as our own safety step: cmd 4 before the select (twin
    // rule, spec 08 §7.6) and after the finish (new version confirmed). `sim_fast` skips those
    // too; such runs never qualify.
    let host = r.index <= 1 && !sim_fast;
    if host {
        check_twin(s, r)?;
    }
    let chunks = write_selected(s, (r, ready))?;
    if host {
        confirm_host(s, r)?;
    }
    Ok(chunks)
}

/// Cmds 5, 6, 7 and 9 for one record; returns the number of chunks.
// TRLC-LINKS: REQ-SDK-508
fn write_selected<T: Transport>(
    s: &mut Session<'_, T>,
    (r, ready): (&Record, &Prepared<'_>),
) -> Result<usize, Error> {
    let words = select(s, r)?;
    // The chunks are ready before cmd 6 zeroes the partition's header: no host work between
    // that and the data. Only a unit that takes smaller chunks needs them cut again.
    let cut_again = (words != ready.words).then(|| proto::chunks(r, words));
    let chunks = match &cut_again {
        Some(c) => c.as_slice(),
        None => ready.chunks.get(&r.index).map_or(&[][..], Vec::as_slice),
    };
    open(s)?;
    for q in chunks {
        write_chunk(s, r, q)?;
    }
    finish(s, r)?;
    Ok(chunks.len())
}

/// Host copies: confirm by cmd 4 (status 1, new version) before going on (spec 08 §7.6).
// ENGMODEL-LINKS: EVT-SDK-UPD-HOST-VERIFIED, TR-SDK-UPD-HC-VERIFY-1, TR-SDK-UPD-HC-VERIFY-0, STATE-SDK-UPD-HC-ONE-NEW, STATE-SDK-UPD-HC-BOTH-NEW
// TRLC-LINKS: REQ-SDK-057
fn confirm_host<T: Transport>(s: &mut Session<'_, T>, r: &Record) -> Result<(), Error> {
    match s.call(&Request::PartitionInfo { index: r.index })? {
        Some(Reply::PartitionInfo(p)) if p.status == proto::PART_OK && p.version == r.version => {
            Ok(())
        }
        other => Err(Error::Refused(format!(
            "record {}: not confirmed valid after cmd 9: {other:?}",
            r.index
        ))),
    }
}

/// Cmd 6: the unit opens the selected partition.
// ENGMODEL-LINKS: EVT-SDK-UPD-OPEN-HOST, STATE-SDK-UPD-HC-WRITING-1, STATE-SDK-UPD-HC-WRITING-0
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-057
fn open<T: Transport>(s: &mut Session<'_, T>) -> Result<(), Error> {
    match s.call(&Request::Open)? {
        Some(Reply::Open(0)) => Ok(()),
        other => Err(Error::Protocol(format!("cmd 6 reply {other:?}"))),
    }
}

/// Cmd 4 before a host copy's select: the unit must not refuse it for an invalid twin.
// TRLC-LINKS: REQ-SDK-057
fn check_twin<T: Transport>(s: &mut Session<'_, T>, r: &Record) -> Result<(), Error> {
    let Some(Reply::PartitionInfo(p)) = s.call(&Request::PartitionInfo { index: r.index })? else {
        return Err(Error::Protocol("bad cmd 4 reply".into()));
    };
    if p.twin_refuse != 0 {
        return Err(Error::Refused(format!(
            "record {}: twin host copy invalid",
            r.index
        )));
    }
    Ok(())
}

/// Spec 08 §7.4: the unit does not check N; a real record always has N >= 0x80 (header
/// sector alone) and N = (size + 0x200) / 4. Cmd 5 with an unknown index gets no reply.
// TRLC-LINKS: REQ-SDK-503
fn check_descriptor(r: &Record) -> Result<(), Error> {
    let n_bytes = u64::from(r.word_count) * 4;
    let real = r.word_count >= proto::MIN_WORDS && n_bytes == u64::from(r.size) + 0x200;
    if !real || r.partition_bytes().len() as u64 != n_bytes {
        return Err(Error::Safety(format!(
            "record {}: descriptor N = {:#x} is not a real record's word count (needs N >= 0x80 \
             and N = (size + 0x200) / 4)",
            r.index, r.word_count
        )));
    }
    if partition::for_record(r.index).is_none() {
        return Err(Error::Safety(format!(
            "record {} has no partition",
            r.index
        )));
    }
    Ok(())
}

/// Cmd 5; returns the chunk size in words.
// TRLC-LINKS: REQ-SDK-508
fn select<T: Transport>(s: &mut Session<'_, T>, r: &Record) -> Result<usize, Error> {
    match s.call(&Request::Select(Descriptor::from_record(r)))? {
        Some(Reply::SelectOk(t)) => {
            // word 0 of the select reply is the largest chunk in words (0x1000: the maker's
            // update program sends 4096-word chunks)
            let max = (t[0] as usize).max(1);
            Ok(s.g.chunk_words.min(max).min(proto::MAX_WORDS as usize))
        }
        Some(Reply::SelectRefused(_)) => Err(Error::Refused(format!(
            "record {}: select refused",
            r.index
        ))),
        other => Err(Error::Protocol(format!("cmd 5 reply {other:?}"))),
    }
}

/// Spec 08 §7.4: a checksum error discards the chunk and it may be sent again; a wrong number
/// leaves the rest of the request in the stream, so the session must end.
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-509
fn write_chunk<T: Transport>(s: &mut Session<'_, T>, r: &Record, q: &Request) -> Result<(), Error> {
    let mut tries: u32 = 0;
    loop {
        match s.call(q)? {
            Some(Reply::Chunk(proto::ST_OK)) => return Ok(()),
            Some(Reply::Chunk(proto::ST_BAD_CHECKSUM)) if tries < 2 => {
                tries = tries.saturating_add(1)
            }
            other => return chunk_refused(s, r, other),
        }
    }
}

/// A chunk the unit did not accept (and that is not sent again).
// ENGMODEL-LINKS: TR-SDK-UPD-RECORD-REFUSED, EVT-SDK-UPD-RECORD-REFUSED
// TRLC-LINKS: REQ-SDK-509
fn chunk_refused<T: Transport>(
    s: &mut Session<'_, T>,
    r: &Record,
    reply: Option<Reply>,
) -> Result<(), Error> {
    match reply {
        Some(Reply::Chunk(proto::ST_BAD_SEQUENCE)) => {
            s.dead = true;
            Err(Error::Refused(format!(
                "record {}: chunk number not accepted; session ended (spec 08 §7.4)",
                r.index
            )))
        }
        Some(Reply::Chunk(st)) => {
            if let Err(Error::SimCut(d)) = s.call(&Request::Abort) {
                return Err(Error::SimCut(d));
            }
            Err(Error::Refused(format!(
                "record {}: chunk status {st:#010x}",
                r.index
            )))
        }
        other => Err(Error::Protocol(format!("cmd 7 reply {other:?}"))),
    }
}

/// Cmd 9: the unit verifies the record.
// ENGMODEL-LINKS: TR-SDK-UPD-RECORD-VERIFIED, EVT-SDK-UPD-FINISH-OK
// TRLC-LINKS: REQ-SDK-508
fn finish<T: Transport>(s: &mut Session<'_, T>, r: &Record) -> Result<(), Error> {
    match s.call(&Request::Finish)? {
        Some(Reply::Finish(proto::ST_OK)) => Ok(()),
        Some(Reply::Finish(st)) => Err(Error::Refused(format!(
            "record {}: the unit's verification failed ({st:#010x})",
            r.index
        ))),
        other => Err(Error::Protocol(format!("cmd 9 reply {other:?}"))),
    }
}

/// How the log line of an update begins that was refused after cmd 2 ([`refuse_begun`]).
pub const REFUSED_BEGUN: &str = "refused after cmd 2, nothing written: ";

/// The rescue image's cmd 4 refusal word 2, in words.
const TWIN_STAYS: &str =
    "record 1 is valid and stays the way back while record 0 holds the rescue image";

/// The rest of that line when only record 1 was to be written and the rescue image keeps the maker's there.
pub const TWIN_REFUSED: &str =
    "the rescue image allows no host record: record 1: record 1 is valid \
    and stays the way back while record 0 holds the rescue image (2)";

/// Refuse an update after cmd 2, before anything is written: close the stream (never cmd 10,
/// which writes) and say what the user sees.
// ENGMODEL-LINKS: STATE-SDK-UPD-CLOSED
// TRLC-LINKS: REQ-SDK-511
fn refuse_begun<T: Transport>(s: &mut Session<'_, T>, why: String) -> Error {
    s.log.line(format!("{REFUSED_BEGUN}{why}"));
    s.close_wait();
    // what to do next (recovery) is printed with the result, `recovery::RECOVERY`
    if s.rescue_unit {
        return Error::Safety(format!(
            "{why}. Nothing was written. {}",
            crate::recovery::RESCUE_STAY_ON
        ));
    }
    Error::Safety(format!(
        "{why}. Nothing was written; the unit may show that the update failed: power-cycle it"
    ))
}

/// Stop before anything is written (the user's request): close the stream, never cmd 10.
// TRLC-LINKS: REQ-SDK-511
fn stop_before_writing<T: Transport>(s: &mut Session<'_, T>) -> Error {
    s.log
        .line("stopped on request, nothing written; closing the stream".into());
    s.close_wait();
    if s.rescue_unit {
        return Error::Stopped(format!(
            "nothing was written. {}",
            crate::recovery::RESCUE_STAY_ON
        ));
    }
    Error::Stopped(format!(
        "nothing was written. The unit may show that the update failed: power-cycle it. If it does \
         not start normally: {}",
        crate::recovery::RECOVER
    ))
}

/// Stop between two records (the user's request): `written` are complete and verified by the
/// unit (cmd 9), `left` are untouched, and no partition is open. Closes the stream without cmd
/// 10, which belongs to a complete update.
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-511
fn stop_between_records<T: Transport>(
    s: &mut Session<'_, T>,
    written: &[u32],
    left: &[u32],
) -> Error {
    s.log.line(format!(
        "stopped on request between records: written {written:?}, not written {left:?}, no \
         cmd 10; closing the stream"
    ));
    s.close_wait();
    let rest = if left.is_empty() {
        "only the end command was not sent".to_string()
    } else {
        format!("records {left:?} were not written")
    };
    Error::Stopped(format!(
        "records {written:?} are written and verified by the unit; {rest}. No record is \
         half-written. The end command was not sent; the unit stays on its update screen. The \
         update is not complete. {}",
        if s.rescue_unit {
            crate::recovery::RESCUE_STAY_ON
        } else {
            crate::recovery::RECOVER
        }
    ))
}

/// The records of `pkg` that a complete package has and it lacks.
// TRLC-LINKS: REQ-SDK-507
fn absent_records(pkg: &Package) -> Vec<u32> {
    (0..MAP.len() as u32)
        .filter(|i| pkg.archive.record(*i).is_none())
        .collect()
}

/// `pkg` holds each of the 16 records once and passes every container check.
// TRLC-LINKS: REQ-SDK-507
pub fn is_complete(pkg: &Package) -> bool {
    pkg.archive.records.len() == MAP.len()
        && absent_records(pkg).is_empty()
        && pkg.verify().is_empty()
}

/// The partitions `pkg` has no record for, each with the version the unit must report for it:
/// that of the complete package `baseline` the unit runs. `Err`: no complete baseline, or the
/// unit would end with partitions of different versions, which it does not start with (spec 08
/// §7.8).
// TRLC-LINKS: REQ-SDK-507
pub fn kept_partitions(
    pkg: &Package,
    baseline: Option<&Package>,
) -> Result<Vec<(u32, u32)>, String> {
    let absent = absent_records(pkg);
    if absent.is_empty() {
        return Ok(Vec::new());
    }
    let base = baseline.filter(|b| is_complete(b)).ok_or(format!(
        "the package has no records {absent:?}: it needs --baseline with the complete, valid \
         16-record package the unit runs, to check the partitions it leaves as they are"
    ))?;
    let version = |p: &Package, i: u32| p.archive.record(i).map(|r| r.version);
    let after: Vec<(u32, u32)> = (0..MAP.len() as u32)
        .filter_map(|i| Some((i, version(pkg, i).or_else(|| version(base, i))?)))
        .collect();
    let first = after.first().map_or(0, |(_, v)| *v);
    if let Some((i, v)) = after.iter().find(|(_, v)| *v != first) {
        return Err(format!(
            "the package has no records {absent:?}, and with the baseline's the unit would hold \
             mixed versions (partition 0 {first:#010x}, partition {i} {v:#010x}): it would not \
             start normally. Use the complete package"
        ));
    }
    Ok(after
        .into_iter()
        .filter(|(i, _)| absent.contains(i))
        .collect())
}

/// Everything an update needs from the host, computed before the stream is opened: hashing and
/// cutting a large package takes long enough on a busy host for the unit's keep-alive to drop
/// an open stream (PROTOCOL.md §3).
#[derive(Debug)]
pub struct Prepared<'p> {
    pkg: &'p Package,
    sha256: String,
    /// The client's chunk size in words, and the chunks of each record at that size.
    words: usize,
    chunks: BTreeMap<u32, Vec<Request>>,
    /// [`kept_partitions`]; `None`: the package lacks records and no baseline was given.
    kept: Option<Vec<(u32, u32)>>,
    /// The version of each record of the complete baseline; `None`: no baseline was given.
    base: Option<BTreeMap<u32, u32>>,
    /// Version of the baseline's panel image, for [`Prepared::unchecked`].
    panel: Option<u32>,
    /// No package says what the unit runs: it does itself ([`Prepared::baseline_from_unit`]).
    from_unit: bool,
}

impl<'p> Prepared<'p> {
    /// Hash `pkg`, check its descriptors and cut its records into chunks.
    // TRLC-LINKS: REQ-SDK-503, REQ-SDK-508
    pub fn new(pkg: &'p Package, g: &proto::Guesses) -> Result<Self, Error> {
        let words = g.chunk_words.min(proto::MAX_WORDS as usize).max(1);
        let mut chunks = BTreeMap::new();
        for r in &pkg.archive.records {
            check_descriptor(r)?;
            chunks.insert(r.index, proto::chunks(r, words));
        }
        Ok(Self {
            pkg,
            sha256: pkg.sha256_hex(),
            words,
            chunks,
            kept: kept_partitions(pkg, None).ok(),
            base: None,
            panel: None,
            from_unit: false,
        })
    }

    /// Take the versions of the unit's partitions from the complete package it runs;
    /// [`update_prepared`] then refuses a unit that reports anything else.
    // TRLC-LINKS: REQ-SDK-507, REQ-SDK-519
    pub fn with_baseline(mut self, baseline: &Package) -> Result<Self, Error> {
        if !is_complete(baseline) {
            return Err(Error::Safety(
                "--baseline has to be the complete, valid 16-record package the unit runs".into(),
            ));
        }
        let versions = baseline.archive.records.iter();
        self.base = Some(versions.map(|r| (r.index, r.version)).collect());
        self.kept = Some(kept_partitions(self.pkg, Some(baseline)).map_err(Error::Safety)?);
        self.panel = crate::gate::panel_version(None, Some(baseline));
        Ok(self)
    }

    /// The way back from the rescue image with nothing but the maker's whole package: what the unit
    /// runs is what it reports itself. Every partition is written, so only the panel's version
    /// matters ([`check_panel_reported`]). For a unit with the rescue image only.
    // TRLC-LINKS: REQ-SDK-525
    pub fn baseline_from_unit(mut self) -> Result<Self, Error> {
        if !is_complete(self.pkg) {
            return Err(Error::Safety(
                "a package without all 16 records needs --baseline, the complete package the unit runs"
                    .into(),
            ));
        }
        self.panel = crate::gate::panel_version(None, Some(self.pkg));
        self.from_unit = true;
        Ok(self)
    }

    /// What the update service cannot tell about the partitions left alone, for the user.
    // TRLC-LINKS: REQ-SDK-507, REQ-SDK-055
    pub fn unchecked(&self) -> Vec<String> {
        let Some(kept) = self.kept.as_ref().filter(|k| !k.is_empty()) else {
            let known = self.base.is_some() || self.from_unit;
            return known.then(|| self.panel_note()).into_iter().collect();
        };
        let list: Vec<u32> = kept.iter().map(|(i, _)| *i).collect();
        let mut v = vec![format!(
            "partitions {list:?} are not written. The unit reports only whether each is valid and \
             its version (both checked before the first write); it cannot be checked that their \
             contents equal the baseline's"
        )];
        if list.contains(&3) {
            v.push(format!(
                "partition 3 (panel firmware) is not written. {}",
                self.panel_note()
            ));
        }
        v
    }

    /// What nobody can check about the panel.
    // TRLC-LINKS: REQ-SDK-507, REQ-SDK-519, REQ-SDK-055
    fn panel_note(&self) -> String {
        let runs = self.panel.map(|p| format!("{p:#010x}"));
        format!(
            "The version of the stored panel record is checked, but the unit does not report the \
             version its panel runs: it cannot be checked against the baseline's ({})",
            runs.unwrap_or("unknown".into())
        )
    }
}

/// Prepare and write a package in one go. Not for a device: preparing with the stream open is a
/// long pause for the unit, so a device needs [`Prepared`] before the session is opened.
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-055
pub fn update<T: Transport>(
    s: &mut Session<'_, T>,
    pkg: &Package,
    o: &Options,
) -> Result<Written, Error> {
    if s.t.target() == Target::Device {
        return Err(Error::Safety(
            "a device update must be prepared before the session is opened".into(),
        ));
    }
    let p = Prepared::new(pkg, &s.g)?;
    update_prepared(s, &p, o)
}

/// Before the unit is changed: a log that did not take a line stops the update. Once a record is
/// written the update goes on, as stopping would leave the unit with a part of it.
// TRLC-LINKS: REQ-SDK-520
fn check_log(log: &Log) -> Result<(), String> {
    match log.failure() {
        Some(e) => Err(format!("the log cannot be written ({e})")),
        None => Ok(()),
    }
}

/// The session may write, and a device gets no package without a baseline that says what the unit
/// runs.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-508, REQ-SDK-519
fn check_session<T: Transport>(s: &mut Session<'_, T>, ready: &Prepared<'_>) -> Result<(), Error> {
    if s.access != Access::ReadWrite {
        return Err(Error::Safety("session is read-only".into()));
    }
    if !s.t.may_write() {
        return Err(Error::Safety(
            "the unit was opened without a write authorization".into(),
        ));
    }
    if ready.base.is_none() && !ready.from_unit && s.t.target() == Target::Device {
        s.close_wait();
        return Err(Error::Safety(
            "no complete baseline was given: what the unit runs, and the partitions the package \
             leaves alone, cannot be checked. Nothing was begun or written"
                .into(),
        ));
    }
    Ok(())
}

/// Write a prepared package. The caller has run the lints and the safety gates.
// ENGMODEL-LINKS: SM-SDK-UPD-SESSION, FLOW-SDK-UPD-SESSION, STATE-SDK-UPD-BEGUN
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-055
pub fn update_prepared<T: Transport>(
    s: &mut Session<'_, T>,
    ready: &Prepared<'_>,
    o: &Options,
) -> Result<Written, Error> {
    let pkg = ready.pkg;
    check_session(s, ready)?;
    if ready.from_unit && !o.rescue_unit {
        s.close_wait();
        return Err(Error::Safety(
            "only a unit with the rescue image needs no baseline. Nothing was begun or written"
                .into(),
        ));
    }
    s.rescue_unit = o.rescue_unit;
    refuse_nothing_to_write(s, pkg, o)?;
    // names the package for evidence (`logcut::UpdateFacts`)
    s.log.line(format!("package: sha256={}", ready.sha256));
    let info = begin(s, pkg)?;
    // Records 0/1 (host firmware, update mode): nothing is written when they do not match.
    if o.host != HostRecords::Write {
        check_host_copies(s, pkg, (&info, o.host))?;
    }
    check_kept(s, ready, &info)?;
    if o.rescue_unit {
        check_rescue_unit(s, pkg, &info)?;
    }
    check_runs_baseline(s, ready, &info)?;
    let sequence = if o.sim_fast {
        "sim-fast"
    } else {
        crate::gate::SEQUENCE
    };
    s.log.line(format!("sequence: {sequence}"));
    let mut order = write_order(pkg, Some(&info));
    if o.record0_first && !o.rescue_unit && !info.invalid().iter().any(|i| *i <= 1) {
        // stable: the data records keep their order
        order.sort_by_key(|i| if *i <= 1 { (1, *i) } else { (0, 0) });
    }
    if o.host == HostRecords::Repair {
        order.retain(|i| *i > 1 || info.invalid().contains(i));
    }
    let host_note = (o.host == HostRecords::Keep).then(|| leave_host_records(s, pkg, &mut order));
    if o.send_progress {
        s.call(&Request::Progress {
            args: [0; 3],
            data: vec![progress_total(pkg, &order)],
        })?;
    }
    if order.is_empty() {
        let why = "nothing would be written: no host copy of the unit is damaged, and the package \
                   has no other record";
        return Err(refuse_begun(s, why.into()));
    }
    let chunks = if o.rescue_unit {
        let sent = |h: &u32| order.contains(h);
        let hosts: Vec<u32> = [0, 1].into_iter().filter(sent).collect();
        order.retain(|i| *i > 1);
        order.extend(hosts);
        write_rescue_unit(s, ready, (&mut order, o))?
    } else {
        write_records(s, ready, (&order, o))?
    };
    let ended = o.end && !may_be_in_update_mode(s, &info);
    end_session(s, ended)?;
    let list: Vec<String> = order.iter().map(u32::to_string).collect();
    s.log.line(format!(
        "update: complete records={} chunks={chunks}",
        list.join(",")
    ));
    Ok(Written {
        records: order,
        chunks,
        host_note,
        ended,
    })
}

/// A partition that was invalid at the start is a sign of update mode, whatever was written since:
/// there cmd 10 works on storage that the firmware has not set up, and in the simulator it damaged
/// host copy 0 (PROTOCOL.md §2a). All valid is no proof of normal operation.
// TRLC-LINKS: REQ-SDK-518
fn may_be_in_update_mode<T: Transport>(s: &mut Session<'_, T>, info: &UnitInfo) -> bool {
    let bad = info.invalid();
    if bad.is_empty() {
        return false;
    }
    s.log.line(format!(
        "cmd 10 is not sent: partitions {bad:?} were not valid at the start, so the unit may be in \
         update mode"
    ));
    true
}

/// Stop before the record at place `n` of `order` (the user's request).
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-511
fn stop_before_record<T: Transport>(s: &mut Session<'_, T>, order: &[u32], n: usize) -> Error {
    match order.split_at(n) {
        ([], _) => stop_before_writing(s),
        (written, left) => stop_between_records(s, written, left),
    }
}

/// Write the records in `order`; returns the number of chunks. A stop request is taken only
/// before a record and after the last one: a record once selected is always finished (cmd 9), so
/// the client never leaves a partition with the zeroed header cmd 6 writes.
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-520
fn write_records<T: Transport>(
    s: &mut Session<'_, T>,
    ready: &Prepared<'_>,
    (order, o): (&[u32], &Options),
) -> Result<usize, Error> {
    let mut chunks: usize = 0;
    for (n, i) in order.iter().enumerate() {
        if s.stop_requested() {
            return Err(stop_before_record(s, order, n));
        }
        let r = ready.pkg.archive.record(*i).unwrap();
        s.log.line(format!("= record {i}: {:#x} bytes", r.size));
        if let (0, Err(why)) = (n, check_log(&s.log)) {
            return Err(refuse_begun(s, why));
        }
        chunks = chunks.saturating_add(write_record(s, (r, ready), o.sim_fast)?);
        if let Some(p) = o.progress {
            p(*i, n.saturating_add(1), order.len());
        }
    }
    if s.stop_requested() {
        return Err(stop_between_records(s, order, &[]));
    }
    Ok(chunks)
}

/// An update that would write no record is refused before it begins: it must never look like a
/// success, and a session without a write makes the unit show that an update failed.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-511
fn refuse_nothing_to_write<T: Transport>(
    s: &mut Session<'_, T>,
    pkg: &Package,
    o: &Options,
) -> Result<(), Error> {
    let records = &pkg.archive.records;
    let host = records.iter().any(|r| r.index <= 1);
    let why = if o.rescue_unit && host && o.host != HostRecords::Write {
        "the unit runs the rescue image, whose record 0 cannot be compared with the package's: \
         records 0/1 must be sent or left out of the package"
    } else if !records
        .iter()
        .any(|r| r.index > 1 || o.host != HostRecords::Keep)
    {
        "nothing would be written: the package has no record besides records 0/1, which are not \
         sent"
    } else {
        return Ok(());
    };
    s.log.line(format!("refused before cmd 1: {why}"));
    s.close_wait();
    Err(Error::Safety(format!(
        "{why}. Nothing was begun or written"
    )))
}

/// The refusal word of record 0 when neither host copy can be read: an unlock passes over it.
const NEEDS_UNLOCK: u32 = 3;

/// A cmd 4 refusal word of the rescue image, in words.
// TRLC-LINKS: REQ-SDK-057
fn rescue_refusal(word: u32) -> &'static str {
    match word {
        1 => "the other host copy is not valid, so this one may be the only good one",
        2 => TWIN_STAYS,
        NEEDS_UNLOCK => crate::recovery::NEITHER_READABLE,
        4 => {
            "the rescue image did not find the partitions where they should be on the storage, so \
             it writes nothing"
        }
        _ => "for an unknown reason",
    }
}

/// Before the first write to a unit that runs the rescue image: it must allow one of the package's
/// host copies now, and hold a valid record 0 if the package has none. Otherwise the update would
/// stop half-way, after records 2-15.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-057
fn check_rescue_unit<T: Transport>(
    s: &mut Session<'_, T>,
    pkg: &Package,
    info: &UnitInfo,
) -> Result<(), Error> {
    let refused = pkg.archive.records.iter().filter(|r| r.index > 1);
    let refused = refused.filter_map(|r| Some((r.index, info.partition(r.index)?.twin_refuse)));
    if let Some((i, w)) = refused.into_iter().find(|(_, w)| *w != 0) {
        let why = format!(
            "the rescue image refuses record {i}: {} ({w})",
            rescue_refusal(w)
        );
        return Err(refuse_begun(s, why));
    }
    let hosts: Vec<(u32, u32)> = [0u32, 1]
        .into_iter()
        .filter(|i| pkg.archive.record(*i).is_some())
        .map(|i| (i, info.partition(i).map_or(0, |p| p.twin_refuse)))
        .collect();
    if !hosts.is_empty() && hosts.iter().all(|(_, w)| *w != 0) {
        let why: Vec<String> = hosts
            .iter()
            .map(|(i, w)| format!("record {i}: {} ({w})", rescue_refusal(*w)))
            .collect();
        let e = refuse_begun(
            s,
            format!("the rescue image allows no host record: {}", why.join("; ")),
        );
        let unlock = hosts.contains(&(0, NEEDS_UNLOCK)) && is_complete(pkg);
        return Err(match e {
            Error::Safety(why) if unlock => Error::NeedsUnlock(why),
            e => e,
        });
    }
    let r0_ok = info
        .partition(0)
        .is_some_and(|p| p.status == proto::PART_OK);
    if !r0_ok && pkg.archive.record(0).is_none() {
        return Err(refuse_begun(
            s,
            "the unit's record 0 is not valid and the package has none: use the complete vendor \
             package"
                .into(),
        ));
    }
    Ok(())
}

/// The next record to write on a unit that runs the rescue image: records 2-15 as listed, then
/// whichever host copy cmd 4 allows now, record 0 first when it allows both.
// TRLC-LINKS: REQ-SDK-057
fn next_on_rescue_unit<T: Transport>(
    s: &mut Session<'_, T>,
    left: &[u32],
    written: &[u32],
) -> Result<Option<u32>, Error> {
    if let Some(i) = left.iter().find(|i| **i > 1) {
        return Ok(Some(*i));
    }
    let mut why = Vec::new();
    for h in [0u32, 1].into_iter().filter(|h| left.contains(h)) {
        let Some(Reply::PartitionInfo(p)) = s.call(&Request::PartitionInfo { index: h })? else {
            return Err(Error::Protocol("bad cmd 4 reply".into()));
        };
        if p.twin_refuse == 0 {
            return Ok(Some(h));
        }
        let text = rescue_refusal(p.twin_refuse);
        why.push(format!("record {h}: {text} ({})", p.twin_refuse));
    }
    if why.is_empty() {
        return Ok(None);
    }
    Err(Error::Refused(format!(
        "{}; written before: {written:?}. The update is not complete",
        why.join("; ")
    )))
}

/// Write to a unit that runs the rescue image (open-helixlt-firmware, docs/rescue-image.md §4):
/// the data records of `order`, then its host copies one at a time, asking cmd 4 before each which
/// one is allowed. While record 0 holds the rescue image, a valid record 1 is refused; once the
/// vendor's record 0 is written it is not. `order` ends as the records written, in order. Stop
/// requests as in [`write_records`].
// TRLC-LINKS: REQ-SDK-508, REQ-SDK-057
fn write_rescue_unit<T: Transport>(
    s: &mut Session<'_, T>,
    ready: &Prepared<'_>,
    (order, o): (&mut Vec<u32>, &Options),
) -> Result<usize, Error> {
    let mut left = std::mem::take(order);
    let total = left.len();
    let mut chunks: usize = 0;
    loop {
        if s.stop_requested() {
            return Err(if order.is_empty() {
                stop_before_writing(s)
            } else {
                stop_between_records(s, order, &left)
            });
        }
        let Some(i) = next_on_rescue_unit(s, &left, order)? else {
            return Ok(chunks);
        };
        if let (true, Err(why)) = (order.is_empty(), check_log(&s.log)) {
            return Err(refuse_begun(s, why));
        }
        let r = ready.pkg.archive.record(i).unwrap();
        s.log.line(format!("= record {i}: {:#x} bytes", r.size));
        chunks = chunks.saturating_add(write_selected(s, (r, ready))?);
        if i <= 1 {
            confirm_host(s, r)?;
        }
        left.retain(|x| *x != i);
        order.push(i);
        if let Some(p) = o.progress {
            p(i, order.len(), total);
        }
    }
}

/// The order the maker's update program uses: hello, info, cmd 2, then cmd 4 for every
/// partition (hxupdate asks cmd 4 only once an update has begun). Before cmd 2 only the info block is
/// checked: a refusal there leaves the unit untouched. Returns what the unit reported.
// ENGMODEL-LINKS: TR-SDK-UPD-BEGIN, EVT-SDK-UPD-BEGIN, TR-SDK-UPD-REFUSE-BEFORE-BEGIN, TR-SDK-UPD-REFUSE-UNIT-BEGUN
// TRLC-LINKS: REQ-SDK-506, REQ-SDK-508, REQ-SDK-055
fn begin<T: Transport>(s: &mut Session<'_, T>, pkg: &Package) -> Result<UnitInfo, Error> {
    let mut info = inspect(s)?;
    let mm = info.mismatches();
    if !mm.is_empty() {
        // nothing begun: close the stream (in update mode the unit answers the close)
        s.log
            .line(format!("refused before cmd 2: {}", mm.join("; ")));
        s.close_wait();
        return Err(Error::Safety(format!(
            "the unit does not look as expected: {}. Nothing was begun or written",
            mm.join("; ")
        )));
    }
    if s.stop_requested() {
        return Err(stop_before_writing(s));
    }
    if let Err(why) = check_log(&s.log) {
        s.close_wait();
        return Err(Error::Safety(format!(
            "{why}. Nothing was begun or written"
        )));
    }
    match s.call(&Request::Begin)? {
        Some(Reply::Begin(0)) => {}
        other => return Err(Error::Protocol(format!("cmd 2 reply {other:?}"))),
    }
    let which = partitions_to_query(s, pkg)?;
    query_partitions(s, &mut info, &which)?;
    let mm = info.mismatches();
    if !mm.is_empty() {
        return Err(refuse_begun(
            s,
            format!("the unit does not look as expected: {}", mm.join("; ")),
        ));
    }
    Ok(info)
}

/// All 16 partitions. Simulator only: the host copies (records 0/1 rule, write order) and the
/// partitions the package writes.
// TRLC-LINKS: REQ-SDK-506
fn partitions_to_query<T: Transport>(
    s: &mut Session<'_, T>,
    pkg: &Package,
) -> Result<Vec<u32>, Error> {
    if !s.reduced_inspect {
        s.log.line("inspect: full".into());
        return Ok((0..MAP.len() as u32).collect());
    }
    if s.t.target() == Target::Device {
        return Err(Error::Safety(
            "the reduced inspection is for the simulator only".into(),
        ));
    }
    s.log.line("inspect: reduced".into());
    Ok([0u32, 1]
        .into_iter()
        .chain(pkg.archive.records.iter().map(|r| r.index))
        .collect())
}

/// Records 0/1 stay on the unit: its host copies must already be valid at the package's version,
/// else the update is refused before anything is written. For [`HostRecords::Repair`] one of them
/// may be invalid.
// ENGMODEL-LINKS: TR-SDK-UPD-REFUSE-HOST-STALE, EVT-SDK-UPD-HOST-COPY-STALE
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-521
fn check_host_copies<T: Transport>(
    s: &mut Session<'_, T>,
    pkg: &Package,
    (info, host): (&UnitInfo, HostRecords),
) -> Result<(), Error> {
    let damaged = |i: u32| info.invalid().contains(&i);
    let one_damaged = damaged(0) != damaged(1);
    for r in [0, 1].into_iter().filter_map(|i| pkg.archive.record(i)) {
        let p = info.partition(r.index).expect("partitions 0/1 are queried");
        let repaired = host == HostRecords::Repair && one_damaged && damaged(r.index);
        let fits = p.status == proto::PART_OK && p.version == r.version;
        if !fits && !repaired {
            return Err(refuse_begun(s, host_copy_unfit(r, p)));
        }
    }
    Ok(())
}

/// Why the unit's host copy `p` cannot stay in place of the package's record `r`.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-511
fn host_copy_unfit(r: &Record, p: &PartitionInfo) -> String {
    let damaged = if p.status == proto::PART_OK {
        String::new()
    } else {
        format!(". {}", crate::recovery::DAMAGED_HOST_COPY)
    };
    format!(
        "records 0/1 are not sent (they hold the host firmware and update mode), but the unit's \
         host copy {} is not valid at the package's version (status {}, version {:#010x}, \
         package {:#010x}){damaged}",
        r.index, p.status, p.version, r.version
    )
}

/// Whether partition `p` is valid at the version `want`; if not, what is wrong with it.
// TRLC-LINKS: REQ-SDK-507
fn kept_as(p: &PartitionInfo, want: u32) -> Result<(), String> {
    if p.status != proto::PART_OK {
        return Err(format!("is not valid (status {})", p.status));
    }
    if p.version != want {
        return Err(format!(
            "has version {:#010x}, the baseline {want:#010x}",
            p.version
        ));
    }
    Ok(())
}

/// The partitions `unseen` were not asked for or not reported: a fault on a device, a line in the
/// log on a simulator.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-055
fn not_reported<T: Transport>(s: &mut Session<'_, T>, unseen: &[u32]) -> Option<String> {
    if unseen.is_empty() {
        return None;
    }
    if s.t.target() == Target::Device {
        return Some(format!("partitions {unseen:?} were not reported"));
    }
    s.log.line(format!(
        "partitions {unseen:?} are not in the package and not checked (reduced inspection)"
    ));
    None
}

/// The partitions the package has no record for must be valid and at the baseline's version,
/// else the update is refused before anything is written. A damaged partition the package does
/// have a record for (an interrupted update) does not matter here: it is written.
// TRLC-LINKS: REQ-SDK-507
fn check_kept<T: Transport>(
    s: &mut Session<'_, T>,
    ready: &Prepared<'_>,
    info: &UnitInfo,
) -> Result<(), Error> {
    let Some(kept) = &ready.kept else {
        s.log.line(format!(
            "partitions {:?} are not in the package and not checked (no baseline)",
            absent_records(ready.pkg)
        ));
        return Ok(());
    };
    let mut bad = Vec::new();
    let mut unseen = Vec::new();
    for (i, want) in kept {
        match info.partition(*i).map(|p| kept_as(p, *want)) {
            // only the simulator's reduced inspection leaves partitions out
            None => unseen.push(*i),
            Some(Err(why)) => bad.push(format!("partition {i} {why}")),
            Some(Ok(())) => s.log.line(format!(
                "partition {i} is not written: valid at version {want:#010x}, as the baseline"
            )),
        }
    }
    bad.extend(not_reported(s, &unseen));
    for n in ready.unchecked() {
        s.log.line(format!("not checked: {n}"));
    }
    if bad.is_empty() {
        return Ok(());
    }
    Err(refuse_begun(
        s,
        format!(
            "the package does not write every partition, and the unit does not hold the others as \
             the baseline does: {}. Use the full vendor package for the recovery",
            bad.join("; ")
        ),
    ))
}

/// Every partition that is valid has to be at the baseline's version, or already at the package's
/// (an interrupted update), else the unit does not run the baseline: what the lints concluded from
/// it, the panel's version above all, is then worth nothing. This is the only comparison with the
/// unit itself when a whole package is its own baseline.
// TRLC-LINKS: REQ-SDK-519
fn check_runs_baseline<T: Transport>(
    s: &mut Session<'_, T>,
    ready: &Prepared<'_>,
    info: &UnitInfo,
) -> Result<(), Error> {
    if ready.from_unit {
        return check_panel_reported(s, ready, info);
    }
    let Some(base) = &ready.base else {
        return Ok(());
    };
    let new = |i: u32| ready.pkg.archive.record(i).map(|r| r.version);
    let valid = info.queried().filter(|(_, p)| p.status == proto::PART_OK);
    let other: Vec<String> = valid
        .filter(|(i, p)| base.get(i) != Some(&p.version) && new(*i) != Some(p.version))
        .map(|(i, p)| format!("partition {i} has version {:#010x}", p.version))
        .collect();
    if other.is_empty() {
        return Ok(());
    }
    Err(refuse_begun(
        s,
        format!(
            "the unit does not run the package given as --baseline: {}. Give the complete package \
             that it runs",
            other.join("; ")
        ),
    ))
}

/// The unit's own word in place of a baseline: what it reports goes to the log, and a valid panel
/// record (3) of another version than the package's refuses the update. The host would otherwise
/// program the panel anew at the next start, before any recovery (spec 06 §2), and nobody has said
/// that the owner wants that. Other versions elsewhere are no obstacle, as every partition is
/// written; nor is an invalid panel record, which only this package can repair.
// TRLC-LINKS: REQ-SDK-053, REQ-SDK-525
fn check_panel_reported<T: Transport>(
    s: &mut Session<'_, T>,
    ready: &Prepared<'_>,
    info: &UnitInfo,
) -> Result<(), Error> {
    let told: Vec<String> = info
        .queried()
        .map(|(i, p)| match p.status {
            proto::PART_OK => format!("{i}:{:#010x}", p.version),
            _ => format!("{i}:invalid"),
        })
        .collect();
    s.log
        .line(format!("baseline from the unit: {}", told.join(" ")));
    let new = ready.pkg.archive.record(3).map(|r| r.version);
    let Some(p) = info.partition(3) else {
        return Err(refuse_begun(
            s,
            "the unit did not report partition 3".into(),
        ));
    };
    if p.status != proto::PART_OK || Some(p.version) == new {
        return Ok(());
    }
    let why = format!(
        "the unit reports version {:#010x} of the panel firmware (record 3), and the package has {:#010x}. \
         Take the maker's package of the version that the unit reports",
        p.version,
        new.unwrap_or_default()
    );
    Err(refuse_begun(s, why))
}

/// Take records 0/1 out of the write `order` and say so in the log; returns the note.
// TRLC-LINKS: REQ-SDK-507, REQ-SDK-055
fn leave_host_records<T: Transport>(
    s: &mut Session<'_, T>,
    pkg: &Package,
    order: &mut Vec<u32>,
) -> String {
    order.retain(|i| *i > 1);
    let note = if pkg.archive.record(0).is_some() || pkg.archive.record(1).is_some() {
        // checked before: `check_host_copies`
        "records 0/1: not written; the unit reports its copies valid at the package's version (it \
         does not report their contents)"
    } else {
        "records 0/1: not in the package"
    };
    s.log.line(note.into());
    note.to_string()
}

/// Bytes of the records written, for cmd 13 (saturated to a word).
// TRLC-LINKS: REQ-SDK-503
fn progress_total(pkg: &Package, order: &[u32]) -> u32 {
    let total: u64 = order
        .iter()
        .map(|i| u64::from(pkg.archive.record(*i).unwrap().word_count) * 4)
        .sum();
    total.min(u64::from(u32::MAX)) as u32
}

/// Cmd 10 (the unit resets), or close the stream when the unit stays in update mode.
// ENGMODEL-LINKS: TR-SDK-UPD-END, EVT-SDK-UPD-END, STATE-SDK-UPD-ENDED
// TRLC-LINKS: REQ-SDK-510, REQ-SDK-518
fn end_session<T: Transport>(s: &mut Session<'_, T>, end: bool) -> Result<(), Error> {
    if s.rescue_unit {
        // Asked for without cmd 10 too: the user switches the unit off next. With cmd 10 the
        // rescue image would end the session and stay.
        let r0 = s.call(&Request::PartitionInfo { index: 0 })?;
        if !matches!(r0, Some(Reply::PartitionInfo(p)) if p.status == proto::PART_OK) {
            s.close_wait();
            return Err(Error::Refused(RECORD_0_NOT_VALID.into()));
        }
    }
    if !end {
        s.close_wait();
        return Ok(());
    }
    let flag = s.g.end_flag;
    match s.call(&Request::End { flag, extra: 0 }) {
        Ok(_) => Ok(()),
        Err(Error::SimCut(d)) => Err(Error::SimCut(d)),
        Err(e) if !s.end_sent => {
            s.log.line(format!("cmd 10 not sent: {e}"));
            Err(Error::EndNotSent(e.to_string()))
        }
        // The unit resets right after cmd 10; its reply may not reach us.
        Err(Error::Transport(TransportError::Disconnected)) => {
            s.log.line("< (unit reset after cmd 10)".into());
            Ok(())
        }
        // The rescue image closes the stream without a reply when it does not reset.
        Err(Error::Protocol(e)) if s.rescue_unit => {
            s.log.line(format!("cmd 10 not accepted: {e}"));
            Err(Error::Refused(RECORD_0_NOT_VALID.into()))
        }
        // Any other fault once cmd 10 is out (a device that vanishes mid-transfer shows as a bus
        // error or a silent pipe, too): the update is not known to have failed. Not logged as
        // complete, so it is no evidence.
        Err(e) => {
            s.log.line(format!("cmd 10 sent, not answered: {e}"));
            Err(Error::EndUnconfirmed(e.to_string()))
        }
    }
}

/// Why the rescue image does not restart the unit after cmd 10.
const RECORD_0_NOT_VALID: &str =
    "the update is not complete: record 0 is not valid, so the rescue \
image keeps running and does not restart the unit (this is not a lost connection)";

/// Polls without any IN transfer before the session gives up: 2000 (about 400 s at the 200 ms
/// poll) on a unit; on a simulator times its slowdown, because a loaded simulator can take
/// longer than 400 s of wall time per simulated second, the unit's keep-alive period.
// TRLC-LINKS: REQ-SDK-504
fn idle_limit(slowdown: f64) -> usize {
    const UNIT_IDLE_POLLS: f64 = 2000.0;
    // slowdown is 1 on a unit and a small positive factor on a simulator
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let n = (UNIT_IDLE_POLLS * slowdown.max(1.0)).min(1e9) as usize;
    n
}

#[cfg(test)]
mod idle_limit_tests {
    use super::idle_limit;

    // TRLC-LINKS: REQ-SDK-504
    #[test]
    fn idle_limit_is_unchanged_on_a_unit_and_scaled_on_a_simulator() {
        assert_eq!(idle_limit(1.0), 2000);
        assert_eq!(idle_limit(100.0), 200_000);
        assert_eq!(idle_limit(0.0), 2000);
    }
}
