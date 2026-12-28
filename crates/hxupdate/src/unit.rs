// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Reference model of the unit's side of an update (spec 08 §7.4, §7.8): eMMC with the
//! partition map of spec 09 §2.1, the update service, the start-up checks and power cuts.
//!
//! This is the stand-in the client is tested against until the full simulator runs the
//! unit's own firmware over USB/IP; the same client code drives both (`transport`). It
//! reproduces what is observable at USB and at the next start (spec 08 §7.8); how it stores
//! data internally is this model's own choice. Where the unit's behaviour is unknown the
//! model takes the pessimistic reading and reports it ([`Unit::violations`], [`LoaderPolicy`]).

use std::collections::{BTreeMap, BTreeSet};

use hxpkg::checksum::Fletcher;
use hxpkg::images;
use hxpkg::literals::{KIND_HOST, KIND_HOST_TWIN, STORAGE_MAGIC};
use hxpkg::partition::{self, Partition, MAP, SECTOR};

use crate::proto::*;

/// Sparse eMMC: unwritten sectors read as zero.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Emmc {
    sectors: BTreeMap<u64, Box<[u8; 512]>>,
    /// Every sector ever written, for the write-range checks.
    pub written: BTreeSet<u64>,
    /// Sectors written since the last `take_writes`.
    pub writes: u64,
}

impl Emmc {
    // TRLC-LINKS: REQ-SDK-513
    pub fn read(&self, byte: u64, out: &mut [u8]) {
        let mut done = 0;
        while done < out.len() {
            let a = byte + done as u64;
            let (lba, off) = (a / SECTOR, (a % SECTOR) as usize);
            let n = (SECTOR as usize - off).min(out.len() - done);
            match self.sectors.get(&lba) {
                Some(s) => out[done..done + n].copy_from_slice(&s[off..off + n]),
                None => out[done..done + n].fill(0),
            }
            done += n;
        }
    }

    // TRLC-LINKS: REQ-SDK-513
    pub fn write(&mut self, byte: u64, data: &[u8]) {
        let mut done = 0;
        while done < data.len() {
            let a = byte + done as u64;
            let (lba, off) = (a / SECTOR, (a % SECTOR) as usize);
            let n = (SECTOR as usize - off).min(data.len() - done);
            let s = self
                .sectors
                .entry(lba)
                .or_insert_with(|| Box::new([0; 512]));
            s[off..off + n].copy_from_slice(&data[done..done + n]);
            self.written.insert(lba);
            self.writes += 1;
            done += n;
        }
    }

    // TRLC-LINKS: REQ-SDK-513
    pub fn read_vec(&self, byte: u64, n: usize) -> Vec<u8> {
        let mut v = vec![0; n];
        self.read(byte, &mut v);
        v
    }
}

/// The 16-byte storage header of a partition (spec 09 §2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredHeader {
    pub magic: u32,
    pub version: u32,
    pub crc: u32,
    pub size: u32,
}

impl StoredHeader {
    // TRLC-LINKS: REQ-SDK-513
    pub fn parse(b: &[u8]) -> Self {
        let r = |i: usize| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap());
        Self {
            magic: r(0),
            version: r(1),
            crc: r(2),
            size: r(3),
        }
    }
    /// Valid per spec 09 §2.1: magic, size non-zero, size within capacity.
    // TRLC-LINKS: REQ-SDK-513
    pub fn valid_for(&self, p: &Partition) -> bool {
        self.magic == STORAGE_MAGIC && self.size != 0 && u64::from(self.size) <= p.listed_bytes()
    }
}

/// How the start-up loader (not documented: spec 02 §4.2, spec 08 §7.8) chooses a host copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoaderPolicy {
    /// Record 0 if its header is valid, else record 1 (header check only).
    FallbackHeader,
    /// As above but also checks the image CRC.
    FallbackCrc,
    /// Record 0 only, header check only: the pessimistic reading of R1.
    Record0Only,
}

/// What a host copy is worth to the rescue image ([`Unit::rescue_rules`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostCopy {
    /// Storage header, CRC and image checks pass. `ours`: it declares our update service.
    Valid {
        ours: bool,
    },
    Invalid,
    /// It cannot be read from the card: it may be good.
    Unreadable,
}

/// Cmd 4 word 5 of the rescue image: why it refuses a host copy (0: allowed).
pub const RESCUE_LAST_COPY: u32 = 1;
pub const RESCUE_WAY_BACK: u32 = 2;
pub const RESCUE_NEEDS_UNLOCK: u32 = 3;
/// Not a host copy's reason only: every record is refused.
pub const RESCUE_NO_ADDRESSING: u32 = 4;

/// The rescue image's table for opening record `rec` (0 or 1), given the two copies.
// TRLC-LINKS: REQ-SDK-513
pub fn rescue_refusal(rec: u32, r0: HostCopy, r1: HostCopy, unlocked: bool) -> u32 {
    use HostCopy::{Invalid, Unreadable, Valid};
    let (target, other) = if rec == 0 { (r0, r1) } else { (r1, r0) };
    if rec == 1 && matches!(r1, Valid { .. }) && r0 == (Valid { ours: true }) {
        return RESCUE_WAY_BACK;
    }
    match (target, other) {
        (_, Valid { .. }) | (Invalid, _) => 0,
        (Unreadable, Unreadable) if rec == 0 && unlocked => 0,
        (Unreadable, Unreadable) if rec == 0 => RESCUE_NEEDS_UNLOCK,
        _ => RESCUE_LAST_COPY,
    }
}

/// What the unit does after power-on, in this model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Boot {
    /// All partitions valid with equal versions: normal operation.
    Normal { host: u32 },
    /// The host image runs but the partition check failed: update mode, which takes an
    /// update over USB in this model.
    UpdateMode { host: u32, invalid: Vec<u32> },
    /// The host reflashes the panel at every start (spec 06 §2): no USB, needs hardware recovery.
    PanelLoop,
    /// No host copy the loader accepts, or it starts a corrupt one: needs hardware recovery.
    NoHost,
}

impl Boot {
    // TRLC-LINKS: REQ-SDK-512
    pub fn recoverable_over_usb(&self) -> bool {
        matches!(self, Boot::Normal { .. } | Boot::UpdateMode { .. })
    }
}

#[derive(Clone, Debug, Default)]
struct Session {
    active: bool,
    selected: Option<Descriptor>,
    /// The last request was an accepted select (the rescue image opens only then).
    armed: bool,
    opened: bool,
    next_chunk: u32,
    held: Option<[u8; 16]>,
    /// Bytes of partition content received (from offset 0).
    pos: u64,
}

/// Where to cut power (counted from power-on).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    /// Before handling request number n (0-based).
    BeforeRequest(u64),
    /// Inside accepted chunk number n, after `bytes` of it reached the eMMC.
    InsideChunk(u64, usize),
}

/// What the unit does with one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub reply: Option<Reply>,
    /// The unit leaves the service loop and closes the stream.
    pub end: bool,
}

impl Response {
    /// The unit leaves the service loop without a reply.
    const END: Response = Response {
        reply: None,
        end: true,
    };
    /// No reply; the session goes on.
    const SILENT: Response = Response {
        reply: None,
        end: false,
    };

    /// A reply; the session goes on.
    // TRLC-LINKS: REQ-SDK-513
    fn ok(r: Reply) -> Response {
        Response {
            reply: Some(r),
            end: false,
        }
    }
}

/// The unit.
#[derive(Clone, Debug)]
pub struct Unit {
    pub emmc: Emmc,
    pub panel_version: u32,
    pub loader: LoaderPolicy,
    /// Footswitches 6 + 12 held at power-on (forced update mode).
    pub fs6_fs12: bool,
    /// Power cut to inject (test harness).
    pub cut: Option<Cut>,
    /// Set by an injected cut; cleared by `boot`.
    pub powered_off: bool,
    /// Requests handled since power-on / chunks accepted since power-on.
    pub requests: u64,
    pub chunks_accepted: u64,
    s: Session,
    /// Things the real unit might do that would damage it, seen during the run.
    pub violations: Vec<String>,
    /// Set when cmd 10 ran: the unit resets.
    pub reset_requested: bool,
    /// Test hook: info word 0 (partition count) this unit reports instead of 16, as a unit on
    /// older firmware does (15).
    pub info_override: Option<u32>,
    /// Commands handled, in order.
    pub handled: Vec<u8>,
    /// Host images that declare our update service follow the rescue image's rules when they run
    /// (open-helixlt-firmware, docs/rescue-image.md §4, revision 4). Off: the vendor's rules.
    pub rescue_rules: bool,
    /// The host image running now declares our update service (set by [`Unit::boot`]).
    ours_runs: bool,
    /// Host copies (records 0/1) the card does not read; writing one repairs it.
    pub unreadable: BTreeSet<u32>,
    /// The unlock of the rescue image's diagnostics port, waiting for the next update session.
    pub unlock_waiting: bool,
    /// The update session that is there has the unlock.
    unlocked: bool,
    /// The rescue image did not find the partitions where the map puts them.
    pub addressing_unproven: bool,
}

impl Unit {
    // TRLC-LINKS: REQ-SDK-513
    pub fn new(loader: LoaderPolicy) -> Self {
        Self {
            emmc: Emmc::default(),
            panel_version: 0,
            loader,
            fs6_fs12: false,
            cut: None,
            powered_off: false,
            requests: 0,
            chunks_accepted: 0,
            s: Session::default(),
            violations: Vec::new(),
            reset_requested: false,
            info_override: None,
            handled: Vec::new(),
            rescue_rules: false,
            ours_runs: false,
            unreadable: BTreeSet::new(),
            unlock_waiting: false,
            unlocked: false,
            addressing_unproven: false,
        }
    }

    /// The rescue image serves the update now: the unit shows its USB identity and follows its
    /// rules.
    // TRLC-LINKS: REQ-SDK-513
    pub fn serves_rescue(&self) -> bool {
        self.rescue_rules && self.ours_runs
    }

    /// The rescue image runs, whatever the card holds now: it runs from memory.
    // TRLC-LINKS: REQ-SDK-513
    pub fn run_rescue(&mut self) {
        self.rescue_rules = true;
        self.ours_runs = true;
    }

    /// An update session begins: it takes the unlock that waits.
    // TRLC-LINKS: REQ-SDK-513
    pub fn begin_session(&mut self) {
        self.unlocked = std::mem::take(&mut self.unlock_waiting);
    }

    /// The update session ends, and the unlock with it.
    // TRLC-LINKS: REQ-SDK-513
    pub fn end_session(&mut self) {
        self.unlocked = false;
    }

    /// A reset of USB, or a new connection: no unlock lasts longer.
    // TRLC-LINKS: REQ-SDK-513
    pub fn usb_reset(&mut self) {
        self.unlock_waiting = false;
        self.unlocked = false;
    }

    /// The hash of the packaged rescue image in record 0, if it is one.
    // TRLC-LINKS: REQ-SDK-513
    pub fn programs(&self) -> Option<[u8; 32]> {
        images::rescue_programs(&self.image(partition::for_record(0)?))
    }

    // TRLC-LINKS: REQ-SDK-513
    fn host_copy(&self, rec: u32) -> HostCopy {
        if self.unreadable.contains(&rec) {
            return HostCopy::Unreadable;
        }
        if !self.host_runs(rec) {
            return HostCopy::Invalid;
        }
        let img = self.image(partition::for_record(rec).unwrap());
        HostCopy::Valid {
            ours: images::declares_update_service(&img),
        }
    }

    /// Cmd 4 word 5, and whether cmds 5 and 6 are refused.
    // TRLC-LINKS: REQ-SDK-513
    fn refusal(&self, rec: u32) -> u32 {
        if self.serves_rescue() && self.addressing_unproven {
            return RESCUE_NO_ADDRESSING;
        }
        if self.serves_rescue() && rec <= 1 {
            return rescue_refusal(rec, self.host_copy(0), self.host_copy(1), self.unlocked);
        }
        u32::from(self.select_refused(rec))
    }

    /// Write a whole package as a factory-fresh unit would hold it; the panel then reports
    /// record 3's version.
    // TRLC-LINKS: REQ-SDK-513
    pub fn install(&mut self, pkg: &hxpkg::Package) {
        for r in &pkg.archive.records {
            let p = partition::for_record(r.index).expect("record index in map");
            self.emmc.write(p.header_lba * SECTOR, &r.partition_bytes());
        }
        if let Some(h) = pkg
            .archive
            .record(3)
            .and_then(|r| images::panel_header(&r.image))
        {
            self.panel_version = h.version;
        }
    }

    // TRLC-LINKS: REQ-SDK-513
    pub fn header(&self, p: &Partition) -> StoredHeader {
        StoredHeader::parse(&self.emmc.read_vec(p.header_lba * SECTOR, 16))
    }

    /// The image bytes of a partition as stored (by the header's size).
    // TRLC-LINKS: REQ-SDK-513
    pub fn image(&self, p: &Partition) -> Vec<u8> {
        let h = self.header(p);
        self.emmc.read_vec(
            p.data_lba * SECTOR,
            h.size.min(p.listed_bytes() as u32) as usize,
        )
    }

    // TRLC-LINKS: REQ-SDK-513
    fn host_ok(&self, rec: u32, check_crc: bool) -> bool {
        let p = partition::for_record(rec).unwrap();
        let h = self.header(p);
        if !h.valid_for(p) {
            return false;
        }
        !check_crc || hxpkg::checksum::crc32(&self.image(p)) == h.crc
    }

    /// A host copy that would actually run (header valid and image intact).
    // TRLC-LINKS: REQ-SDK-513
    fn host_runs(&self, rec: u32) -> bool {
        self.host_ok(rec, true)
            && images::check_host(&self.image(partition::for_record(rec).unwrap())).is_empty()
    }

    /// Chunk number cmd 7 expects now, if a partition is open (spec 08 §7.4).
    // TRLC-LINKS: REQ-SDK-513
    pub fn expected_chunk(&self) -> Option<u32> {
        (self.s.active && self.s.opened).then_some(self.s.next_chunk)
    }

    /// Power cut: volatile state is lost, the eMMC keeps what was written.
    // ENGMODEL-LINKS: EVT-SDK-UPD-POWER-CUT, TR-SDK-UPD-HC-CUT-1, TR-SDK-UPD-HC-CUT-0
    // TRLC-LINKS: REQ-SDK-513, REQ-SDK-512
    pub fn power_cut(&mut self) {
        self.s = Session::default();
        self.reset_requested = false;
    }

    /// Start-up sequence (spec 09 §2.1, spec 06 §2, spec 08 §7.8).
    // TRLC-LINKS: REQ-SDK-513, REQ-SDK-512
    pub fn boot(&mut self) -> Boot {
        self.power_cut();
        self.powered_off = false;
        self.requests = 0;
        self.chunks_accepted = 0;
        let Some(host) = self.pick_host() else {
            return Boot::NoHost;
        };
        if !self.host_runs(host) {
            return Boot::NoHost;
        }
        self.ours_runs = matches!(self.host_copy(host), HostCopy::Valid { ours: true });
        if !self.panel_check() {
            return Boot::PanelLoop;
        }
        let invalid = self.invalid_records();
        if invalid.is_empty() && !self.fs6_fs12 {
            Boot::Normal { host }
        } else {
            Boot::UpdateMode { host, invalid }
        }
    }

    /// The host copy the start-up loader chooses (spec 08 §7.8).
    // TRLC-LINKS: REQ-SDK-513
    fn pick_host(&self) -> Option<u32> {
        match self.loader {
            LoaderPolicy::FallbackHeader => [0, 1].into_iter().find(|&r| self.host_ok(r, false)),
            LoaderPolicy::FallbackCrc => [0, 1].into_iter().find(|&r| self.host_ok(r, true)),
            LoaderPolicy::Record0Only => [0].into_iter().find(|&r| self.host_ok(r, false)),
        }
    }

    /// Panel check runs before anything else (spec 06 §2): reflash until versions match.
    /// False when the reflash loops (the stored panel image is bad).
    // TRLC-LINKS: REQ-SDK-513
    fn panel_check(&mut self) -> bool {
        let p3 = partition::for_record(3).unwrap();
        if !self.header(p3).valid_for(p3) {
            return true;
        }
        let img = self.image(p3);
        let Some(h) = images::panel_header(&img) else {
            return true;
        };
        if h.version == self.panel_version {
            return true;
        }
        if !images::check_panel(&img).is_empty() {
            return false;
        }
        // A good image reports its own version after programming.
        self.panel_version = h.version;
        true
    }

    /// Records whose header is invalid or carries another version than record 0's.
    // TRLC-LINKS: REQ-SDK-513
    fn invalid_records(&self) -> Vec<u32> {
        let v0 = self.header(&MAP[0]).version;
        MAP.iter()
            .filter(|p| {
                let h = self.header(p);
                !h.valid_for(p) || h.version != v0
            })
            .map(|p| p.record)
            .collect()
    }

    // TRLC-LINKS: REQ-SDK-513
    fn twin(rec: u32) -> Option<u32> {
        match rec {
            0 => Some(1),
            1 => Some(0),
            _ => None,
        }
    }

    /// Spec 08 §7.4/§7.6: cmd 5 is refused for a host partition whose header is valid while
    /// the other host partition's header is invalid.
    // TRLC-LINKS: REQ-SDK-513
    fn select_refused(&self, rec: u32) -> bool {
        let p = partition::for_record(rec).unwrap();
        let host_kind = p.kind == KIND_HOST || p.kind == KIND_HOST_TWIN;
        host_kind && self.header(p).valid_for(p) && self.twin_invalid(rec)
    }

    // TRLC-LINKS: REQ-SDK-513
    fn twin_invalid(&self, rec: u32) -> bool {
        Self::twin(rec).is_some_and(|t| {
            let p = partition::for_record(t).unwrap();
            !self.header(p).valid_for(p)
        })
    }

    /// Handle one request (spec 08 §7.4). `Response::end` = the unit leaves the service
    /// loop (the stream is closed).
    // TRLC-LINKS: REQ-SDK-513
    pub fn handle(&mut self, q: &Request) -> Response {
        let cmd = q.cmd();
        if self.powered_off {
            return Response::END;
        }
        if self.cut == Some(Cut::BeforeRequest(self.requests)) {
            self.cut = None;
            self.power_cut();
            self.powered_off = true;
            return Response::END;
        }
        self.requests += 1;
        self.handled.push(cmd);
        if let Some(r) = self.before_begin(cmd) {
            return r;
        }
        self.dispatch(q)
    }

    // TRLC-LINKS: REQ-SDK-513
    fn dispatch(&mut self, q: &Request) -> Response {
        let armed = std::mem::take(&mut self.s.armed);
        match q {
            Request::Select(desc) => self.select(desc),
            Request::Open if self.serves_rescue() && !(armed && self.may_open_selected()) => {
                Response::END
            }
            Request::Open => self.open(),
            Request::Chunk {
                number,
                fletcher,
                words,
            } => self.chunk(*number, fletcher, words),
            Request::Abort => {
                // Spec 08 §7.4: close without the header, back to idle.
                self.s.opened = false;
                self.s.active = false;
                Response::SILENT
            }
            Request::Finish => self.finish_request(),
            _ => self.session_request(q),
        }
    }

    /// What the unit does with `cmd` before an update has begun, if it does not handle it.
    // TRLC-LINKS: REQ-SDK-513
    fn before_begin(&self, cmd: u8) -> Option<Response> {
        if self.s.active {
            return None;
        }
        if cmd == CMD_PARTITION_INFO {
            // Stricter than a unit: one unit answered cmd 4 before cmd 2 too (PROTOCOL.md §2b). Here no reply.
            return Some(Response::SILENT);
        }
        let allowed = READ_ONLY.contains(&cmd) || cmd == CMD_BEGIN;
        (!allowed).then_some(Response::END)
    }

    /// The requests that do not write a partition.
    // TRLC-LINKS: REQ-SDK-513
    fn session_request(&mut self, q: &Request) -> Response {
        match q {
            Request::Hello => Response::ok(Reply::Hello(PROTOCOL_ID)),
            Request::Begin => {
                self.s.active = true;
                Response::ok(Reply::Begin(0))
            }
            Request::Info => Response::ok(Reply::Info(self.info_block())),
            Request::PartitionInfo { index } => self.partition_info(*index),
            Request::Progress { .. } => Response::ok(Reply::Progress),
            // No reset and no reply while the start of the unit would rest on record 1 alone.
            Request::End { .. }
                if self.serves_rescue() && !matches!(self.host_copy(0), HostCopy::Valid { .. }) =>
            {
                self.s = Session::default();
                Response::END
            }
            Request::End { .. } => {
                // Spec 08 §7.4: close without the header, idle, reply, then reset.
                self.s.opened = false;
                self.s.active = false;
                self.reset_requested = true;
                Response::ok(Reply::End)
            }
            _ => Response::END,
        }
    }

    /// The cmd 3 reply words (with the test hook's partition count).
    // TRLC-LINKS: REQ-SDK-513
    fn info_block(&self) -> [u32; 9] {
        let mut b = INFO_BLOCK;
        if let (Some(n), Some(w)) = (self.info_override, b.first_mut()) {
            *w = n;
        }
        b
    }

    /// cmd 4 status of a stored header.
    // TRLC-LINKS: REQ-SDK-513
    fn partition_status(h: &StoredHeader, p: &Partition) -> u32 {
        if h.magic != STORAGE_MAGIC || h.size == 0 {
            PART_BAD
        } else if u64::from(h.size) > p.listed_bytes() {
            PART_TOO_BIG
        } else {
            PART_OK
        }
    }

    // TRLC-LINKS: REQ-SDK-513
    fn partition_info(&self, index: u32) -> Response {
        let Some(p) = partition::for_record(index) else {
            return Response::END;
        };
        let h = self.header(p);
        let status = match index {
            0 | 1 if self.serves_rescue() => match self.host_copy(index) {
                HostCopy::Valid { .. } => PART_OK,
                _ => PART_BAD,
            },
            _ => Self::partition_status(&h, p),
        };
        Response::ok(Reply::PartitionInfo(PartitionInfo {
            status,
            version: h.version,
            kind: p.kind,
            word3: 4,
            word4: 0,
            twin_refuse: self.refusal(index),
            word6: 0,
        }))
    }

    // TRLC-LINKS: REQ-SDK-513
    fn select(&mut self, desc: &Descriptor) -> Response {
        let index = desc.index();
        // Spec 08 §7.4: an index with no partition gets no reply; the session goes on.
        let Some(p) = partition::for_record(index) else {
            return Response::SILENT;
        };
        if self.refusal(index) != 0 {
            // The stored descriptor stays as it was.
            return Response::ok(Reply::SelectRefused(0xFFFF_FFFF));
        }
        if u64::from(desc.word_count()) * 4 > (p.capacity + 1) * SECTOR {
            // Unknown whether the unit checks this: record it and carry on as it might.
            self.violations.push(format!(
                "record {index}: descriptor word count {:#x} beyond the partition",
                desc.word_count()
            ));
        }
        self.s.selected = Some(*desc);
        self.s.armed = true;
        self.s.opened = false;
        Response::ok(Reply::SelectOk(SELECT_TABLE))
    }

    /// The rescue image applies the rules of the select again before it opens.
    // TRLC-LINKS: REQ-SDK-513
    fn may_open_selected(&self) -> bool {
        self.s
            .selected
            .is_some_and(|d| self.refusal(d.index()) == 0)
    }

    // TRLC-LINKS: REQ-SDK-513
    fn open(&mut self) -> Response {
        // Spec 08 §7.4: the last accepted descriptor; none since start-up = partition 0.
        // No twin check here.
        let desc = *self.s.selected.get_or_insert(Descriptor([0; 7]));
        let p = partition::for_record(desc.index()).unwrap();
        self.unreadable.remove(&desc.index());
        self.emmc.write(p.header_lba * SECTOR, &[0; 16]);
        self.s.opened = true;
        self.s.next_chunk = 0;
        self.s.held = None;
        self.s.pos = 0;
        Response::ok(Reply::Open(0))
    }

    /// Bytes of the next chunk written before an injected cut inside it, if one is due.
    // TRLC-LINKS: REQ-SDK-513
    fn cut_inside_next_chunk(&self) -> Option<usize> {
        match self.cut {
            Some(Cut::InsideChunk(k, n)) if k == self.chunks_accepted => Some(n),
            _ => None,
        }
    }

    // TRLC-LINKS: REQ-SDK-513
    fn chunk(&mut self, number: u32, fletcher: &Fletcher, words: &[u32]) -> Response {
        let Some(desc) = self.s.selected.filter(|_| self.s.opened) else {
            return Response::END;
        };
        if number != self.s.next_chunk {
            return Response::ok(Reply::Chunk(ST_BAD_SEQUENCE));
        }
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        if Fletcher::of(&bytes) != *fletcher {
            return Response::ok(Reply::Chunk(ST_BAD_CHECKSUM));
        }
        if let Some(n) = self.cut_inside_next_chunk() {
            // Power fails part-way through this chunk's eMMC write.
            self.cut = None;
            self.store(&desc, &bytes[..n.min(bytes.len())]);
            self.power_cut();
            self.powered_off = true;
            return Response::END;
        }
        self.chunks_accepted += 1;
        self.store(&desc, &bytes);
        self.s.next_chunk = self.s.next_chunk.wrapping_add(1);
        Response::ok(Reply::Chunk(ST_OK))
    }

    // TRLC-LINKS: REQ-SDK-513
    fn finish_request(&mut self) -> Response {
        let Some(desc) = self.s.selected.filter(|_| self.s.opened) else {
            return Response::END;
        };
        if desc.word_count() < 4 {
            // Spec 08 §7.4 (A2): the unit does not check N; N < 4 wraps the read-back
            // count. Pessimistic reading: no reply (the finish hangs), header stays zero.
            self.violations.push(format!(
                "record {}: cmd 9 with descriptor N = {} < 4",
                desc.index(),
                desc.word_count()
            ));
            self.s.opened = false;
            return Response::SILENT;
        }
        Response::ok(Reply::Finish(self.finish(&desc)))
    }

    /// Store chunk bytes. Model choice: the storage header is kept aside and written only at
    /// a successful cmd 9, so the partition stays invalid until then (spec 08 §7.4, §7.8).
    // TRLC-LINKS: REQ-SDK-513
    fn store(&mut self, desc: &Descriptor, bytes: &[u8]) {
        let index = desc.index();
        let p = partition::for_record(index).unwrap();
        let mut b = bytes;
        while self.s.pos < 16 && !b.is_empty() {
            let held = self.s.held.get_or_insert([0; 16]);
            held[self.s.pos as usize] = b[0];
            self.s.pos += 1;
            b = &b[1..];
        }
        if b.is_empty() {
            return;
        }
        let limit = u64::from(desc.word_count()) * 4;
        if self.s.pos + b.len() as u64 > limit {
            self.violations.push(format!(
                "record {index}: more data than the descriptor word count"
            ));
        }
        let start = p.header_lba * SECTOR + self.s.pos;
        let end = start + b.len() as u64;
        let part_end = (p.data_lba + p.capacity) * SECTOR;
        if end > part_end {
            self.violations.push(format!(
                "record {index}: write reaches sector {:#x}, beyond the partition end {:#x}",
                (end - 1) / SECTOR,
                part_end / SECTOR
            ));
        }
        self.emmc.write(start, b);
        self.s.pos += b.len() as u64;
    }

    // TRLC-LINKS: REQ-SDK-513
    fn finish(&mut self, desc: &Descriptor) -> u32 {
        let p = partition::for_record(desc.index()).unwrap();
        let held = self.s.held.unwrap_or([0; 16]);
        let n = (u64::from(desc.word_count()) * 4).saturating_sub(16);
        // The read-back covers the header sector and the data area. A descriptor word count
        // beyond that (it comes from the request; the unit's own check is unknown) is not
        // read: recorded as a violation and treated as a failed verification, so a corrupt N
        // can never make the model allocate up to 16 GiB.
        let room = p
            .extent()
            .checked_add(1)
            .and_then(|sectors| sectors.checked_mul(SECTOR))
            .map_or(0, |b| b.saturating_sub(16));
        if n > room {
            self.violations.push(format!(
                "record {}: cmd 9 read-back of {n:#x} bytes beyond the partition ({room:#x})",
                desc.index()
            ));
            self.s.opened = false;
            return ST_VERIFY_FAILED;
        }
        let back = self.emmc.read_vec(p.header_lba * SECTOR + 16, n as usize);
        let mut f = Fletcher::of(&held);
        f.update(&back);
        self.s.opened = false;
        if f != desc.fletcher() {
            return ST_VERIFY_FAILED;
        }
        // Header last.
        self.emmc.write(p.header_lba * SECTOR, &held);
        if (p.kind == KIND_HOST || p.kind == KIND_HOST_TWIN) && !self.host_runs(desc.index()) {
            // The header stays written; only the status reports the failure (spec 08 §7.4). The
            // rescue image checks the image first: there the header stays zero.
            if self.serves_rescue() {
                self.emmc.write(p.header_lba * SECTOR, &[0; 16]);
            }
            return ST_VERIFY_FAILED;
        }
        ST_OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testpkg::synth_package;

    /// Every row of the table in the rescue image's design (§4, revision 4).
    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn the_rescue_images_table() {
        use HostCopy::{Invalid, Unreadable};
        let ours = HostCopy::Valid { ours: true };
        let other = HostCopy::Valid { ours: false };
        let mut rows = 0;
        for (r0, r1, open0, open1) in [
            (ours, other, true, false),
            (ours, ours, true, false),
            (other, other, true, true),
            (other, ours, true, true),
            (ours, Invalid, false, true),
            (other, Invalid, false, true),
            (ours, Unreadable, false, true),
            (other, Unreadable, false, true),
            (Invalid, other, true, false),
            (Invalid, Invalid, true, true),
            (Invalid, Unreadable, true, false),
            (Unreadable, other, true, false),
            (Unreadable, Invalid, false, true),
            (Unreadable, Unreadable, false, false),
        ] {
            let open = |rec, unlocked| rescue_refusal(rec, r0, r1, unlocked) == 0;
            assert_eq!(
                (open(0, false), open(1, false)),
                (open0, open1),
                "{r0:?} {r1:?}"
            );
            // the unlock opens record 0 of the last row, nothing else
            let last = (r0, r1) == (Unreadable, Unreadable);
            assert_eq!((open(0, true), open(1, true)), (open0 || last, open1));
            rows += 1;
        }
        assert_eq!(rows, 14);
    }

    /// The rescue image's service (open-helixlt-firmware, `ohfw-update/src/service.rs`): cmd
    /// 4 of a host copy with bad contents, cmd 6 only directly after an accepted select, no write
    /// at all without proven addressing.
    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn the_rescue_images_service() {
        let vendor = synth_package(0x0380_0000, 7);
        let mut u = Unit::new(LoaderPolicy::FallbackHeader);
        u.install(&crate::testpkg::with_rescue_stand_in(&vendor));
        u.rescue_rules = true;
        u.boot();
        let select =
            |i: u32| Request::Select(Descriptor::from_record(vendor.archive.record(i).unwrap()));
        let info = |u: &mut Unit, index| match u.handle(&Request::PartitionInfo { index }).reply {
            Some(Reply::PartitionInfo(p)) => (p.status, p.twin_refuse),
            r => panic!("{r:?}"),
        };
        u.handle(&Request::Begin);
        assert!(matches!(
            u.handle(&select(2)).reply,
            Some(Reply::SelectOk(_))
        ));
        // something between the select and the open
        info(&mut u, 0);
        assert_eq!(u.handle(&Request::Open), Response::END);
        u.handle(&select(2));
        assert_eq!(u.handle(&Request::Open).reply, Some(Reply::Open(0)));
        // a second open of the same select
        assert_eq!(u.handle(&Request::Open), Response::END);
        // good header, bad contents
        let p = partition::for_record(1).unwrap();
        u.emmc.write(p.data_lba * SECTOR, &[0xa5; 64]);
        assert_eq!(info(&mut u, 1), (PART_BAD, 0));
        assert_eq!(info(&mut u, 0), (PART_OK, RESCUE_LAST_COPY));
        u.addressing_unproven = true;
        for i in 0..16 {
            assert_eq!(info(&mut u, i).1, RESCUE_NO_ADDRESSING, "record {i}");
            let r = u.handle(&select(i)).reply;
            assert!(matches!(r, Some(Reply::SelectRefused(_))), "record {i}");
        }
    }

    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn fresh_unit_boots_normally() {
        let mut u = Unit::new(LoaderPolicy::FallbackHeader);
        u.install(&synth_package(0x0380_0000, 7));
        assert_eq!(u.boot(), Boot::Normal { host: 0 });
        u.fs6_fs12 = true;
        assert!(matches!(u.boot(), Boot::UpdateMode { .. }));
    }

    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn twin_rule_and_header_zero_first() {
        let pkg = synth_package(0x0380_0000, 7);
        let mut u = Unit::new(LoaderPolicy::FallbackHeader);
        u.install(&pkg);
        u.handle(&Request::Begin);
        let d0 = Descriptor::from_record(pkg.archive.record(0).unwrap());
        assert_eq!(
            u.handle(&Request::Select(d0)).reply,
            Some(Reply::SelectOk(SELECT_TABLE))
        );
        u.handle(&Request::Open);
        assert!(!u.header(&MAP[0]).valid_for(&MAP[0]));
        let d1 = Descriptor::from_record(pkg.archive.record(1).unwrap());
        assert_eq!(
            u.handle(&Request::Select(d1)).reply,
            Some(Reply::SelectRefused(0xffff_ffff))
        );
        let Some(Reply::PartitionInfo(pi)) = u.handle(&Request::PartitionInfo { index: 1 }).reply
        else {
            panic!()
        };
        assert_eq!(pi.twin_refuse, 1);
        let Some(Reply::PartitionInfo(pi)) = u.handle(&Request::PartitionInfo { index: 0 }).reply
        else {
            panic!()
        };
        assert_eq!(pi.status, PART_BAD);
    }

    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn only_read_commands_before_begin() {
        let mut u = Unit::new(LoaderPolicy::FallbackHeader);
        assert!(u.handle(&Request::Open).end);
        assert_eq!(
            u.handle(&Request::Hello).reply,
            Some(Reply::Hello(PROTOCOL_ID))
        );
        u.handle(&Request::Begin);
        assert!(u.handle(&Request::Other(11)).end);
        assert_eq!(
            u.handle(&Request::Abort),
            Response {
                reply: None,
                end: false
            }
        );
    }

    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn write_one_record_and_verify() {
        let pkg = synth_package(0x0380_0000, 7);
        let mut u = Unit::new(LoaderPolicy::FallbackHeader);
        u.install(&synth_package(0x0370_0000, 7));
        u.handle(&Request::Begin);
        let r = pkg.archive.record(4).unwrap();
        u.handle(&Request::Select(Descriptor::from_record(r)));
        u.handle(&Request::Open);
        let mut c = chunks(r, 64);
        if let Some(Request::Chunk { words, .. }) = c.last_mut() {
            words[0] ^= 1;
        }
        let n = c.len();
        for (i, q) in c.iter().enumerate() {
            let want = if i + 1 == n { ST_BAD_CHECKSUM } else { ST_OK };
            assert_eq!(u.handle(q).reply, Some(Reply::Chunk(want)));
        }
        // fix the last chunk and resend it
        let good = chunks(r, 64);
        assert_eq!(u.handle(&good[n - 1]).reply, Some(Reply::Chunk(ST_OK)));
        assert_eq!(
            u.handle(&good[0]).reply,
            Some(Reply::Chunk(ST_BAD_SEQUENCE))
        );
        assert_eq!(u.handle(&Request::Finish).reply, Some(Reply::Finish(ST_OK)));
        let p = partition::for_record(4).unwrap();
        assert_eq!(u.image(p), r.image);
        assert_eq!(u.header(p).version, 0x0380_0000);
    }

    /// A corrupt descriptor word count (from the request) must not make cmd 9 read back, and
    /// allocate, gigabytes: found by the fuzz test growing past 4 GB.
    // TRLC-LINKS: REQ-SDK-513
    #[test]
    fn finish_with_a_huge_word_count_does_not_read_it() {
        let pkg = synth_package(0x0380_0000, 7);
        let mut u = Unit::new(LoaderPolicy::FallbackHeader);
        u.install(&synth_package(0x0370_0000, 7));
        u.handle(&Request::Begin);
        let r = pkg.archive.record(4).unwrap();
        let mut d = Descriptor::from_record(r);
        d.0[2] = 0xFFFF_FFF0; // N
        u.handle(&Request::Select(d));
        u.handle(&Request::Open);
        let t = std::time::Instant::now();
        assert_eq!(
            u.handle(&Request::Finish).reply,
            Some(Reply::Finish(ST_VERIFY_FAILED))
        );
        assert!(t.elapsed() < std::time::Duration::from_secs(1));
        assert!(u
            .violations
            .iter()
            .any(|v| v.contains("beyond the partition")));
    }
}
