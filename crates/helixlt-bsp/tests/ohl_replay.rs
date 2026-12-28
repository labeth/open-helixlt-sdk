// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Trace replay (model-based testing) of the OHL endpoint against the Quint model
//! (formal/ohl/ohl.qnt, docs/formal-verification.md).
//!
//! Each trace in formal/ohl/traces/ was generated with `quint run --mbt --out-itf` from the
//! instances `ohlReplay` / `ohlReplayData` (the code's RETAIN, RETX_FRAMES, 16-bit counts, a
//! 4-buffer DSP ring) and slimmed by formal/tools/itf-slim.py. The test drives two real
//! `ohl::Endpoint`s, their transmit rings and the Link watchdog along the trace's actions and
//! nondeterministic choices, and after every step compares the endpoints' protocol state
//! (`Endpoint::state`), the messages delivered to each application, and the watchdog with the
//! model's state. One message per frame: every message fills a frame's payload.

use helixlt_bsp::ohl::{self, Endpoint, Frame, Rx, FRAME_WORDS, MAX_PAYLOAD};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

/// Model constants of `ohlReplay` / `ohlReplayData` (formal/ohl/ohl.qnt).
const K_HOST: usize = 2;
const K_DSP: usize = 4;
const CAP: usize = 2;
const MAXW: u8 = 2;
const NMSG: usize = 6;
const DEAD: i64 = 40;
const BOOT: i64 = 50;
/// Message payload words: header + payload fill exactly one frame.
const MSG: usize = MAX_PAYLOAD - 1;
const IN: usize = CAP * MAX_PAYLOAD;
const OUT: usize = NMSG * MAX_PAYLOAD;
type Ep = Endpoint<OUT, IN>;

// dspMode values of the model
const RUNNING: i64 = 0;
const HUNG: i64 = 1;
const FAULTED: i64 = 2;
const INRESET: i64 = 3;

// ---- a minimal JSON reader for the slimmed ITF files (objects, arrays, strings, numbers,
// booleans; no escapes beyond \" and \\) ----
#[derive(Clone, Debug, PartialEq)]
enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(BTreeMap<String, J>),
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    /// On by `n` characters.
    fn skip(&mut self, n: usize) {
        self.i = self.i.checked_add(n).unwrap();
    }
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.skip(1);
        }
    }
    fn eat(&mut self, c: u8) {
        self.ws();
        assert_eq!(
            self.s[self.i], c,
            "JSON: expected {} at {}",
            c as char, self.i
        );
        self.skip(1);
    }
    fn value(&mut self) -> J {
        self.ws();
        match self.s[self.i] {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string(),
            b't' => self.literal(4, J::Bool(true)),
            b'f' => self.literal(5, J::Bool(false)),
            b'n' => self.literal(4, J::Null),
            _ => self.number(),
        }
    }
    /// After an element: true at `end` (consumed), else a comma.
    fn close(&mut self, end: u8) -> bool {
        self.ws();
        let c = self.s[self.i];
        self.skip(1);
        if c == end {
            return true;
        }
        assert_eq!(c, b',');
        false
    }
    fn object(&mut self) -> J {
        self.skip(1);
        let mut m = BTreeMap::new();
        self.ws();
        if self.s[self.i] == b'}' {
            self.skip(1);
            return J::Obj(m);
        }
        loop {
            let J::Str(k) = self.value() else {
                panic!("JSON: key")
            };
            self.eat(b':');
            let v = self.value();
            m.insert(k, v);
            if self.close(b'}') {
                return J::Obj(m);
            }
        }
    }
    fn array(&mut self) -> J {
        self.skip(1);
        let mut v = Vec::new();
        self.ws();
        if self.s[self.i] == b']' {
            self.skip(1);
            return J::Arr(v);
        }
        loop {
            v.push(self.value());
            if self.close(b']') {
                return J::Arr(v);
            }
        }
    }
    fn string(&mut self) -> J {
        self.skip(1);
        let mut out = String::new();
        while self.s[self.i] != b'"' {
            if self.s[self.i] == b'\\' {
                self.skip(1);
            }
            out.push(self.s[self.i] as char);
            self.skip(1);
        }
        self.skip(1);
        J::Str(out)
    }
    /// `true`, `false` or `null`: `len` characters.
    fn literal(&mut self, len: usize, v: J) -> J {
        self.skip(len);
        v
    }
    fn number(&mut self) -> J {
        let st = self.i;
        while self.i < self.s.len() && b"-+.eE0123456789".contains(&self.s[self.i]) {
            self.skip(1);
        }
        J::Num(
            std::str::from_utf8(&self.s[st..self.i])
                .unwrap()
                .parse()
                .unwrap(),
        )
    }
}

impl J {
    fn get(&self, k: &str) -> &J {
        match self {
            J::Obj(m) => m.get(k).unwrap_or_else(|| panic!("ITF: no field {k}")),
            _ => panic!("ITF: not an object: {self:?}"),
        }
    }
    /// An ITF integer ({"#bigint": "n"} or a plain number).
    fn int(&self) -> i64 {
        match self {
            J::Num(n) => *n as i64,
            J::Obj(m) => match m.get("#bigint") {
                Some(J::Str(s)) => s.parse().unwrap(),
                _ => panic!("ITF: not an int: {self:?}"),
            },
            _ => panic!("ITF: not an int: {self:?}"),
        }
    }
    fn bool(&self) -> bool {
        match self {
            J::Bool(b) => *b,
            _ => panic!("ITF: not a bool: {self:?}"),
        }
    }
    fn ints(&self) -> Vec<i64> {
        match self {
            J::Arr(v) => v.iter().map(J::int).collect(),
            _ => panic!("ITF: not a list: {self:?}"),
        }
    }
}

/// The model's endpoint state in the layout of `Endpoint::state`.
type State = (u8, bool, u8, u8, u8, Option<u16>, u8);

fn model_state(e: &J) -> State {
    let lc = e.get("lastCount").int();
    (
        e.get("epoch").int() as u8,
        e.get("pending").bool(),
        e.get("nextSeq").int() as u8,
        e.get("acked").int() as u8,
        e.get("rxSeq").int() as u8,
        (lc >= 0).then_some(lc as u16),
        e.get("peerWin").int() as u8,
    )
}

fn message(id: u32) -> Vec<u32> {
    let mut m = vec![0u32; MSG];
    m[0] = id;
    m
}

/// The next message of `e` (one full frame of payload): its id word.
fn take_message(e: &mut Ep, what: &str) -> i64 {
    let mut b = vec![0u32; MSG];
    let (_, n) = e.recv(&mut b).expect(what);
    assert_eq!(n, MSG);
    b[0] as i64
}

fn new_ep() -> Box<Ep> {
    let mut e = Box::new(Ep::new());
    e.max_window = MAXW;
    e
}

struct Tx {
    ring: Vec<Frame>,
    dma: usize,
    done: usize,
}

impl Tx {
    fn filled(e: &mut Ep, k: usize) -> Self {
        let mut ring = vec![[0u32; FRAME_WORDS]; k];
        for f in ring.iter_mut() {
            e.next_frame(f);
        }
        Self {
            ring,
            dma: 0,
            done: 0,
        }
    }
    fn refill(&mut self, e: &mut Ep) {
        e.next_frame(&mut self.ring[self.done]);
        self.done = (self.done + 1) % self.ring.len();
    }
}

/// The real side of the replay: endpoints, rings and the Link's watchdog logic.
struct Sys {
    host: Box<Ep>,
    dsp: Box<Ep>,
    htx: Tx,
    dtx: Tx,
    mode: i64,
    up: bool,
    wd: i64,
    needs_boot: bool,
    h_sub: u32,
    d_sub: u32,
    h_del: Vec<i64>,
    d_del: Vec<i64>,
}

impl Sys {
    fn init() -> Self {
        let mut host = new_ep();
        host.set_initiator();
        host.restart();
        let mut dsp = new_ep();
        let htx = Tx::filled(&mut host, K_HOST);
        let dtx = Tx::filled(&mut dsp, K_DSP);
        Self {
            host,
            dsp,
            htx,
            dtx,
            mode: RUNNING,
            up: false,
            wd: 0,
            needs_boot: false,
            h_sub: 0,
            d_sub: 0,
            h_del: Vec::new(),
            d_del: Vec::new(),
        }
    }

    fn tick(&mut self, lost_h: bool, lost_d: bool) {
        let (fh, fd) = self.wire_frames(lost_h, lost_d);
        if self.mode == RUNNING {
            self.dsp.on_frame(&fh);
        }
        let before = self.host.fresh;
        let rh = self.host.on_frame(&fd);
        let fresh = self.host.fresh != before;
        self.htx.dma = (self.htx.dma + 1) % K_HOST;
        if self.mode != INRESET {
            self.dtx.dma = (self.dtx.dma + 1) % K_DSP;
        }
        self.watch(rh, fresh);
    }

    /// The frames on the wire this tick: each ring's DMA slot, zeros if lost (or the DSP is in
    /// reset).
    fn wire_frames(&self, lost_h: bool, lost_d: bool) -> (Frame, Frame) {
        let zero = [0u32; FRAME_WORDS];
        let fh = if lost_h {
            zero
        } else {
            self.htx.ring[self.htx.dma]
        };
        let fd = if lost_d || self.mode == INRESET {
            zero
        } else {
            self.dtx.ring[self.dtx.dma]
        };
        (fh, fd)
    }

    /// The Link's up state and watchdog after the host received `rh` (`fresh`: a new count).
    fn watch(&mut self, rh: Rx, fresh: bool) {
        let up1 = self.up || matches!(rh, Rx::Ok { .. } | Rx::Restarted);
        let silent = self.wd + 1;
        let limit = if self.up { DEAD } else { BOOT };
        let dead = silent > limit; // judged before the frame is read
        let fault = matches!(rh, Rx::Fault { .. });
        self.up = up1 && !dead;
        self.wd = if fresh { 0 } else { silent };
        self.needs_boot = dead || fault;
        if self.needs_boot {
            self.mode = INRESET;
        }
    }

    fn step(&mut self, action: &str, picks: &J) {
        let pick = |k: &str| picks.get(k).bool();
        match action {
            "tick" => self.tick(pick("lostH"), pick("lostD")),
            "hostRestart" => self.host.restart(),
            "dspStops" => self.dsp_stops(pick("fault")),
            "boot" => self.boot(),
            a => self.message_action(a),
        }
    }

    /// Ring refills, message submissions and deliveries.
    fn message_action(&mut self, action: &str) {
        match action {
            "hostRefill" => self.htx.refill(&mut self.host),
            "dspRefill" => self.dtx.refill(&mut self.dsp),
            "hostSubmit" => {
                self.h_sub += 1;
                assert!(self.host.send(1, &message(self.h_sub)));
            }
            "dspSubmit" => {
                self.d_sub += 1;
                assert!(self.dsp.send(0x8001, &message(self.d_sub)));
            }
            "hostRecv" => self.d_del.push(take_message(&mut self.host, "host recv")),
            "dspRecv" => self.h_del.push(take_message(&mut self.dsp, "dsp recv")),
            a => panic!("trace action {a} not replayable"),
        }
    }

    fn dsp_stops(&mut self, fault: bool) {
        if fault {
            for f in self.dtx.ring.iter_mut() {
                self.dsp.fault_frame(f, &[]);
            }
            self.mode = FAULTED;
        } else {
            self.mode = HUNG;
        }
    }

    /// boot_one, then Link::restart_after_boot.
    fn boot(&mut self) {
        self.dsp = new_ep();
        self.dtx = Tx::filled(&mut self.dsp, K_DSP);
        self.host.restart();
        self.htx = Tx::filled(&mut self.host, K_HOST);
        self.mode = RUNNING;
        self.up = false;
        self.wd = 0;
        self.needs_boot = false;
    }

    fn check(&self, s: &J, at: usize, name: &str) {
        let ctx = |what: &str| format!("{name} step {at}: {what}");
        assert_eq!(
            self.host.state(),
            model_state(s.get("host")),
            "{}",
            ctx("host")
        );
        assert_eq!(
            self.dsp.state(),
            model_state(s.get("dsp")),
            "{}",
            ctx("dsp")
        );
        assert_eq!(
            self.h_del,
            s.get("hDelivered").ints(),
            "{}",
            ctx("to DSP app")
        );
        assert_eq!(
            self.d_del,
            s.get("dDelivered").ints(),
            "{}",
            ctx("to host app")
        );
        assert_eq!(self.mode, s.get("dspMode").int(), "{}", ctx("DSP mode"));
        assert_eq!(self.up, s.get("up").bool(), "{}", ctx("link up"));
        assert_eq!(self.wd, s.get("wd").int(), "{}", ctx("watchdog"));
        assert_eq!(
            self.needs_boot,
            s.get("needsBoot").bool(),
            "{}",
            ctx("needs boot")
        );
    }
}

fn traces() -> Vec<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../formal/ohl/traces");
    let mut v: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    v.sort();
    v
}

// TRLC-LINKS: REQ-SDK-020, REQ-SDK-022, REQ-SDK-023, REQ-SDK-024
#[test]
fn replay_quint_traces() {
    let files = traces();
    assert!(!files.is_empty(), "no traces in formal/ohl/traces");
    let mut steps = 0;
    for f in &files {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        let text = fs::read(f).unwrap();
        let t = P { s: &text, i: 0 }.value();
        let J::Arr(states) = t.get("states") else {
            panic!("{name}: no states")
        };
        assert_eq!(states[0].get("action"), &J::Str("init".into()));
        let mut sys = Sys::init();
        sys.check(&states[0], 0, &name);
        for (i, s) in states.iter().enumerate().skip(1) {
            let J::Str(a) = s.get("action") else {
                panic!("{name}: action")
            };
            sys.step(a, s.get("picks"));
            sys.check(s, i, &name);
            steps += 1;
        }
    }
    assert!(steps > 0);
    // keep the frame builder in the public API used here
    let _ = ohl::MARKER;
}
