// -*- mode: Bluespec; -*-
// Update service and on-unit update flow with power cuts.
//
// Sources: open-helixlt spec 08 §7 (update service: §7.3 states, §7.4 commands and effects,
// §7.6 ordering and twin rule, §7.8 device contract), spec 09 §2.1 (start-up check), spec 02
// §4.2 (loader, UNVERIFIED choice between the host copies), spec 10 §3.4 (FS 6 + 12 entry);
// the hxupdate client (crates/hxupdate: client.rs update / write_record / write_order,
// PROTOCOL.md ADR-SDK-HXU-SEQUENCE and -WRITE-ORDER).
//
// Two hosts drive the same unit model:
// - the hxupdate client, which must complete the update after any cuts;
// - an arbitrary host sending any request with any arguments at any time: the unit's own
//   guarantees (§7.8, "whatever the computer does") must hold against it. This is the unit side
//   of our firmware's update service, written as a pure function `handle`.
//
// Abstractions (docs/formal-verification.md):
// - Partitions 0 and 1 are the host copies, 2..NP-1 data partitions. A stored header is ZERO
//   (invalid), OLD or NEW (valid, by version). A package that passed the lints is assumed: a
//   valid header comes with an image that starts.
// - A partition's content is C chunks; finish verifies that all were stored and that the
//   content matches the descriptor (an arbitrary host may send wrong content).
// - The stream (§6.2) is lossless and abstracted to request / reply pairs; a request that ends
//   the session ends it at once.
// - A power cut can happen at any instant between unit steps; a write inside a step (a chunk,
//   the header at finish) is all-or-nothing at this level: a torn header is an invalid header,
//   the same as ZERO.
module update {
  const NP: int             // partitions (16 on the unit)
  const C: int              // chunks per partition
  const MAXCUTS: int        // power cuts
  const MAXDROPS: int       // client deaths / USB disconnects without a power cut
  const MAXBAD: int         // transient chunk checksum errors
  const LOADER: int         // loader policy (spec 02 §4.2 UNVERIFIED)
  const INVALID_FIRST: bool // client writes a host copy the unit reports invalid first
  const UNIT_TWIN_RULE: bool  // the unit refuses a select that would break the twin rule
  const ADVERSARY: bool     // the arbitrary host instead of hxupdate
  const MAXREQ: int         // requests of the arbitrary host
  // our firmware (spec 08 §7.8): cmd 6 is taken only directly after an accepted select, and
  // checks the twin rule again; otherwise it ends the session. Spec 08 §7.4 as written does not
  // re-check at open, and an open without a select since start-up acts on partition 0.
  const OPEN_TWIN_CHECK: bool
  // hxupdate's default: data records only; the host copies (and update mode) are kept. The
  // data records then carry the installed host's version (spec 09 §2.1 version equality).
  const WRITE_HOST: bool

  pure val ZERO = 0
  pure val OLD = 1
  pure val NEW = 2

  pure val FALLBACK_HEADER = 0   // record 0 if its header is valid, else record 1
  pure val RECORD0_ONLY = 1      // record 0 only (pessimistic reading)

  pure val NORMAL = 1
  pure val UPDATEMODE = 2
  pure val BRICK = 3             // no copy the loader starts: needs hardware recovery

  // requests (command numbers of §7.4)
  pure val HELLO = 1
  pure val BEGIN = 2
  pure val INFO = 3
  pure val PINFO = 4
  pure val SELECT = 5
  pure val OPEN = 6
  pure val CHUNK = 7
  pure val ABORT = 8
  pure val FINISH = 9
  pure val END = 10

  // replies
  pure val R_ENDS = -1      // the unit ends the session without a reply
  pure val R_OK = 0
  pure val R_REFUSED = 1    // select refused
  pure val R_BAD_SEQ = 2    // chunk 0xFFFFFFFE (the session must end)
  pure val R_BAD_SUM = 3    // chunk 0xFFFFFFFD
  pure val R_VERIFY = 4     // finish 0xFFFFFFFB
  pure val R_NONE = 5       // no reply, the session goes on (cmd 8, and what §7.4 names beside it)

  type Req = { cmd: int, p: int, k: int, sumOk: bool, contentOk: bool }
  pure def req(cmd: int): Req = { cmd: cmd, p: -1, k: -1, sumOk: true, contentOk: true }

  // The unit (stored headers survive a cut; the rest is volatile).
  // armed: the last request was an accepted select
  type Unit = { hdr: int -> int, active: bool, sel: int, armed: bool, openP: int, next: int, stored: int,
                content: bool, resetReq: bool }

  // Reply to cmd 4: valid header, version, twin-refuse flag.
  type PInfo = { valid: bool, ver: int, twinRefuse: bool }
  type Out = { u: Unit, r: int, info: PInfo }

  pure val PARTS = 0.to(NP - 1)
  // version word of the package being written
  pure val PKGVER = if (WRITE_HOST) NEW else OLD
  pure def isHost(p: int): bool = p == 0 or p == 1
  pure def twin(p: int): int = if (p == 0) 1 else 0
  pure def validIn(h: int -> int, p: int): bool = h.get(p) != ZERO
  // The twin rule: a host copy may be invalidated if the other one is valid, or if it is itself
  // invalid (with both bad either may be repaired).
  pure def twinRefuseIn(h: int -> int, p: int): bool =
    UNIT_TWIN_RULE and isHost(p) and validIn(h, p) and not(validIn(h, twin(p)))

  pure val NOINFO: PInfo = { valid: false, ver: 0, twinRefuse: false }
  pure def out(u: Unit, r: int): Out = { u: u, r: r, info: NOINFO }

  // §7.4 / §7.3: one request.
  pure def handle(u: Unit, q: Req): Out = {
    val o = handleReq(u, q)
    { ...o, u: { ...o.u, armed: q.cmd == SELECT and o.r == R_OK } }
  }
  pure def handleReq(u: Unit, q: Req): Out =
    if (q.cmd == HELLO or q.cmd == INFO) out(u, R_OK)
    else if (q.cmd == PINFO)
      if (q.p < 0 or q.p >= NP) out(u, R_ENDS)
      else { u: u, r: R_OK,
             info: { valid: validIn(u.hdr, q.p), ver: u.hdr.get(q.p),
                     twinRefuse: twinRefuseIn(u.hdr, q.p) } }
    else if (q.cmd == BEGIN) out({ ...u, active: true }, R_OK)
    // idle: only 1-4; everything else ends the session without a reply
    else if (not(u.active)) out(u, R_ENDS)
    else if (q.cmd == SELECT)
      if (q.p < 0 or q.p >= NP) out(u, R_NONE)   // §7.4: a host must never send it
      else if (twinRefuseIn(u.hdr, q.p)) out(u, R_REFUSED)
      // The next cmd 7 or 9 needs an open of its own: a partition left open is closed, its header stays
      // zero. The specification does not say so; the reference unit and our firmware do it.
      else out({ ...u, sel: q.p, openP: -1 }, R_OK)
    else if (q.cmd == OPEN) {
      // acts on the stored descriptor (none: partition 0); header zeroed before the reply
      val t = if (u.sel >= 0) u.sel else 0
      if (OPEN_TWIN_CHECK and (not(u.armed) or twinRefuseIn(u.hdr, t))) out(u, R_ENDS)
      else out({ ...u, hdr: u.hdr.set(t, ZERO), openP: t, next: 0, stored: 0, content: true }, R_OK)
    }
    else if (q.cmd == CHUNK)
      if (u.openP < 0) out(u, R_ENDS)
      else if (q.k != u.next) out(u, R_BAD_SEQ)
      else if (not(q.sumOk)) out(u, R_BAD_SUM)
      else out({ ...u, next: u.next + 1, stored: u.stored + 1,
                 content: u.content and q.contentOk }, R_OK)
    else if (q.cmd == ABORT) out({ ...u, openP: -1, active: false }, R_NONE)
    else if (q.cmd == FINISH)
      if (u.openP < 0) out(u, R_ENDS)
      // opened without a select since the start (our firmware refuses that): there is no descriptor, so
      // N < 4 (§7.4). Whether the maker's unit answers at all is not known; the reference unit does not.
      else if (u.sel < 0) out({ ...u, openP: -1 }, R_NONE)
      else {
        // the header (4 kept words) is the last thing written, only if everything verifies
        val ok = u.stored >= C and u.content
        out({ ...u, hdr: if (ok) u.hdr.set(u.openP, PKGVER) else u.hdr, openP: -1 },
            if (ok) R_OK else R_VERIFY)
      }
    else if (q.cmd == END) out({ ...u, openP: -1, active: false, sel: -1, resetReq: true }, R_OK)
    else out(u, R_ENDS)

  // Start-up (spec 09 §2.1, spec 02 §4.2, spec 08 §7.1): BRICK when no copy starts.
  pure def hostStarts(h: int -> int): bool =
    if (LOADER == RECORD0_ONLY) validIn(h, 0) else validIn(h, 0) or validIn(h, 1)
  pure def bootMode(h: int -> int, forced: bool): int =
    if (not(hostStarts(h))) BRICK
    else if (not(forced) and (PARTS.forall(p => h.get(p) == NEW) or PARTS.forall(p => h.get(p) == OLD)))
      NORMAL
    else UPDATEMODE
  pure def powerOn(u: Unit): Unit =
    { ...u, active: false, sel: -1, armed: false, openP: -1, next: 0, stored: 0, content: true,
      resetReq: false }

  // ---- the hxupdate client ----
  pure val P_NONE = 0     // no session
  pure val P_BEGIN = 2    // after the cmd 1, 3, 4 sweep
  pure val P_PRE4 = 3     // cmd 4 before select
  pure val P_SELECT = 4
  pure val P_OPEN = 5
  pure val P_CHUNK = 6
  pure val P_FINISH = 7
  pure val P_POST4 = 8    // cmd 4 confirming the finish
  pure val P_END = 9
  pure val P_DONE = 10
  pure val P_FAILED = 11  // stopped with an error; the user runs it again

  // ADR-SDK-HXU-WRITE-ORDER (client.rs write_order), from the cmd 4 sweep.
  pure def writeOrder(h: int -> int): List[int] = {
    val hosts = if (INVALID_FIRST and not(validIn(h, 0)) and validIn(h, 1)) [0, 1] else [1, 0]
    if (WRITE_HOST) range(2, NP).concat(hosts) else range(2, NP)
  }

  // The next request of the client in phase ph (write_record / update).
  pure def clientReq(ph: int, p: int, k: int, sumOk: bool): Req =
    if (ph == P_BEGIN) req(BEGIN)
    else if (ph == P_PRE4 or ph == P_POST4) { ...req(PINFO), p: p }
    else if (ph == P_SELECT) { ...req(SELECT), p: p }
    else if (ph == P_OPEN) req(OPEN)
    else if (ph == P_CHUNK) { ...req(CHUNK), k: k, sumOk: sumOk }
    else if (ph == P_FINISH) req(FINISH)
    else req(END)

  var unit: Unit
  var mode: int
  var phase: int
  var order: List[int]
  var idx: int
  var chunk: int
  var tries: int
  var cuts: int
  var drops: int
  var bad: int
  var nreq: int           // requests of the arbitrary host
  var lastReq: Req        // last request of this session
  var seqViolation: bool  // the client broke a §7.6 ordering rule
  var unexpectedEnd: bool // the unit ended a session of the client
  var completed: bool     // the client's run reached cmd 10

  def cur: int = order[idx]

  action init = all {
    unit' = { hdr: PARTS.mapBy(_ => OLD), active: false, sel: -1, armed: false, openP: -1,
              next: 0, stored: 0, content: true, resetReq: false },
    mode' = NORMAL, phase' = P_NONE, order' = [], idx' = 0, chunk' = 0, tries' = 0,
    cuts' = 0, drops' = 0, bad' = 0, nreq' = 0, lastReq' = req(0),
    seqViolation' = false, unexpectedEnd' = false, completed' = false,
  }

  // The user starts hxupdate (again): stream, service 3, cmd 1, 3 and 4 for every index.
  action startSession = all {
    not(ADVERSARY),
    phase == P_NONE or phase == P_FAILED,
    mode == NORMAL or mode == UPDATEMODE, not(completed),
    phase' = P_BEGIN, order' = writeOrder(unit.hdr), idx' = 0, chunk' = 0, tries' = 0,
    lastReq' = { ...req(PINFO), p: NP - 1 },
    unit' = unit, mode' = mode, cuts' = cuts, drops' = drops, bad' = bad, nreq' = nreq,
    seqViolation' = seqViolation, unexpectedEnd' = unexpectedEnd, completed' = completed,
  }

  // One client request, the unit's reply and the client's reaction.
  action clientStepWith(sumOk: bool): bool = all {
    not(ADVERSARY),
    mode == NORMAL or mode == UPDATEMODE,
    phase >= P_BEGIN and phase <= P_END,
    sumOk or bad < MAXBAD,
    val q = clientReq(phase, if (phase == P_BEGIN or phase == P_END) -1 else cur, chunk, sumOk)
    val o = handle(unit, q)
    val last = idx + 1 == order.length()
    all {
      unit' = if (o.u.resetReq) powerOn(o.u) else o.u,
      mode' = if (o.u.resetReq) bootMode(o.u.hdr, false) else mode,
      completed' = (completed or o.u.resetReq),
      phase' =
        if (o.r == R_ENDS) P_FAILED
        else if (phase == P_BEGIN) P_PRE4
        else if (phase == P_PRE4) (if (o.info.twinRefuse) P_FAILED else P_SELECT)
        else if (phase == P_SELECT) (if (o.r == R_OK) P_OPEN else P_FAILED)
        else if (phase == P_OPEN) P_CHUNK
        else if (phase == P_CHUNK)
          (if (o.r == R_OK) (if (chunk + 1 == C) P_FINISH else P_CHUNK)
           else if (o.r == R_BAD_SUM and tries < 2) P_CHUNK
           else P_FAILED)
        else if (phase == P_FINISH) (if (o.r == R_OK) P_POST4 else P_FAILED)
        else if (phase == P_POST4)
          (if (not(o.info.valid) or o.info.ver != PKGVER) P_FAILED else if (last) P_END else P_PRE4)
        else P_DONE,
      idx' = if (phase == P_POST4 and not(last)) idx + 1 else idx,
      chunk' = if (phase == P_CHUNK and o.r == R_OK) chunk + 1
               else if (phase == P_OPEN) 0 else chunk,
      tries' = if (phase == P_CHUNK and o.r == R_BAD_SUM) tries + 1 else 0,
      bad' = if (sumOk) bad else bad + 1,
      // §7.6: cmd 4 for the same index directly before every select; cmd 6 directly after an
      // accepted select; cmd 4 directly after a finish
      seqViolation' = (seqViolation
        or (q.cmd == SELECT and not(lastReq.cmd == PINFO and lastReq.p == q.p))
        or (q.cmd == OPEN and lastReq.cmd != SELECT)
        or (phase == P_POST4 and lastReq.cmd != FINISH)),
      unexpectedEnd' = (unexpectedEnd or o.r == R_ENDS),
      lastReq' = q,
    },
    order' = order, cuts' = cuts, drops' = drops, nreq' = nreq,
  }

  // A chunk status other than 0 after the retries: the client sends cmd 8 and stops.
  action clientAbortAfterError = all {
    not(ADVERSARY), phase == P_FAILED, lastReq.cmd == CHUNK, unit.openP >= 0,
    unit' = handle(unit, req(ABORT)).u, lastReq' = req(ABORT),
    mode' = mode, phase' = phase, order' = order, idx' = idx, chunk' = chunk, tries' = tries,
    cuts' = cuts, drops' = drops, bad' = bad, nreq' = nreq, seqViolation' = seqViolation,
    unexpectedEnd' = unexpectedEnd, completed' = completed,
  }

  // ---- the arbitrary host ----
  action hostAnyWith(q: Req): bool = all {
    ADVERSARY, nreq < MAXREQ,
    mode == NORMAL or mode == UPDATEMODE,
    val o = handle(unit, q)
    all {
      unit' = if (o.u.resetReq) powerOn(o.u) else o.u,
      mode' = if (o.u.resetReq) bootMode(o.u.hdr, false) else mode,
    },
    nreq' = nreq + 1, lastReq' = q,
    phase' = phase, order' = order, idx' = idx, chunk' = chunk, tries' = tries, cuts' = cuts,
    drops' = drops, bad' = bad, seqViolation' = seqViolation, unexpectedEnd' = unexpectedEnd,
    completed' = completed,
  }
  action hostAny = {
    nondet cmd = 1.to(10).oneOf()
    nondet p = 0.to(NP - 1).oneOf()
    nondet k = 0.to(C).oneOf()
    nondet sumOk = Set(true, false).oneOf()
    nondet contentOk = Set(true, false).oneOf()
    hostAnyWith({ cmd: cmd, p: p, k: k, sumOk: sumOk, contentOk: contentOk })
  }

  // ---- environment ----
  // Power cut at any instant, then power-on, with or without FS 6 + 12 held.
  action powerCutWith(forced: bool): bool = all {
    cuts < MAXCUTS, mode != BRICK, not(completed),
    cuts' = cuts + 1, unit' = powerOn(unit), mode' = bootMode(unit.hdr, forced),
    phase' = P_NONE, lastReq' = req(0),
    order' = order, idx' = idx, chunk' = chunk, tries' = tries, drops' = drops, bad' = bad,
    nreq' = nreq, seqViolation' = seqViolation, unexpectedEnd' = unexpectedEnd,
    completed' = completed,
  }
  action powerCut = { nondet forced = Set(false, true).oneOf() powerCutWith(forced) }

  // The client dies or USB disconnects without a cut: the unit keeps its state (§7.3).
  action clientDrop = all {
    not(ADVERSARY), drops < MAXDROPS, phase >= P_BEGIN and phase <= P_END, not(completed),
    drops' = drops + 1, phase' = P_NONE, lastReq' = req(0),
    unit' = unit, mode' = mode, order' = order, idx' = idx, chunk' = chunk, tries' = tries,
    cuts' = cuts, bad' = bad, nreq' = nreq, seqViolation' = seqViolation,
    unexpectedEnd' = unexpectedEnd, completed' = completed,
  }

  action clientStep = { nondet sumOk = Set(true, false).oneOf() clientStepWith(sumOk) }

  action step = any {
    startSession, clientStep, clientAbortAfterError, clientDrop, hostAny, powerCut,
  }

  // ---- properties ----
  // Update mode stays reachable: at every instant (a cut at any write, records 0/1 included)
  // a host copy starts, so the next start reaches normal or update mode, and FS 6 + 12 or the
  // failed start-up check enters update mode.
  val updateModeReachable = hostStarts(unit.hdr) and mode != BRICK
  // The twin rule keeps a host copy with a valid header at every instant.
  val hostCopyValid = validIn(unit.hdr, 0) or validIn(unit.hdr, 1)
  // A completed update leaves every partition valid with the new version, and the unit
  // starts normally.
  val completedAllValid = completed implies
    (PARTS.forall(p => unit.hdr.get(p) == PKGVER) and mode == NORMAL)
  // The client follows §7.6 and never sends a request that ends its session.
  val orderRules = not(seqViolation) and not(unexpectedEnd)
  val safety = updateModeReachable and hostCopyValid and completedAllValid and orderRules
  // Against the arbitrary host only the unit's guarantees apply.
  val unitSafety = updateModeReachable and hostCopyValid

  // Liveness: with finitely many cuts and drops, a user who keeps running hxupdate completes.
  val vars = (unit, mode, phase, order, idx, chunk, tries, cuts, drops, bad, nreq, lastReq,
              seqViolation, unexpectedEnd, completed)
  temporal fair = weakFair(startSession, vars) and weakFair(clientStep, vars)
    and weakFair(clientAbortAfterError, vars)
  temporal completesFair = fair implies eventually(completed)
}

// hxupdate against the unit (the rules as implemented).
module updateCode {
  import update(NP = 4, C = 2, MAXCUTS = 2, MAXDROPS = 1, MAXBAD = 2, LOADER = 0,
                INVALID_FIRST = true, UNIT_TWIN_RULE = true, ADVERSARY = false, MAXREQ = 0,
                OPEN_TWIN_CHECK = false,
                WRITE_HOST = true).*
}
// Without the "invalid copy first" rule: after a cut inside record 0 every later run is
// refused (record 1 cannot be selected while 0 is invalid): the update never completes.
module updateNoInvalidFirst {
  import update(NP = 4, C = 2, MAXCUTS = 2, MAXDROPS = 1, MAXBAD = 2, LOADER = 0,
                INVALID_FIRST = false, UNIT_TWIN_RULE = true, ADVERSARY = false, MAXREQ = 0,
                OPEN_TWIN_CHECK = false,
                WRITE_HOST = true).*
}
// The pessimistic loader reading (record 0 only): a cut while record 0 is open bricks.
module updateRecord0Only {
  import update(NP = 4, C = 2, MAXCUTS = 2, MAXDROPS = 1, MAXBAD = 2, LOADER = 1,
                INVALID_FIRST = true, UNIT_TWIN_RULE = true, ADVERSARY = false, MAXREQ = 0,
                OPEN_TWIN_CHECK = false,
                WRITE_HOST = true).*
}
// Our firmware's unit side against any host (§7.8): update mode stays reachable, given the
// open-time twin check.
module updateUnit {
  import update(NP = 3, C = 1, MAXCUTS = 1, MAXDROPS = 0, MAXBAD = 0, LOADER = 0,
                INVALID_FIRST = true, UNIT_TWIN_RULE = true, ADVERSARY = true, MAXREQ = 7,
                OPEN_TWIN_CHECK = true,
                WRITE_HOST = true).*

  pure def after(h: int -> int, qs: List[Req]): Out =
    qs.foldl(out(powerOn({ hdr: h, active: false, sel: -1, armed: false, openP: -1, next: 0,
                           stored: 0, content: true, resetReq: false }), R_OK),
             (o, q) => handle(o.u, q))
  pure def sel(p: int): Req = { ...req(SELECT), p: p }

  // Two bad host copies: either is repaired, then the other.
  run repairBothBadTest = {
    val bad = PARTS.mapBy(p => if (isHost(p)) ZERO else OLD)
    val chunk0 = { ...req(CHUNK), k: 0 }
    all {
      assert(Set(0, 1).forall(p => {
        val one = [req(BEGIN), sel(p), req(OPEN), chunk0, req(FINISH)]
        val two = one.concat([sel(twin(p)), req(OPEN), chunk0, req(FINISH)])
        after(bad, one).r == R_OK and after(bad, one).u.hdr.get(p) == NEW
          and after(bad, two).r == R_OK and after(bad, two).u.hdr.get(twin(p)) == NEW
      })),
      init,
    }
  }
  // One bad copy: the good one is not opened, the bad one is.
  run oneBadTest = {
    val h = PARTS.mapBy(p => if (p == 1) ZERO else OLD)
    all {
      assert(after(h, [req(BEGIN), sel(0)]).r == R_REFUSED),
      assert(after(h, [req(BEGIN), sel(1), req(OPEN)]).r == R_OK),
      init,
    }
  }
  // An open acts only directly after an accepted select.
  run openNeedsSelectTest = {
    val h = PARTS.mapBy(_ => OLD)
    val between = Set(req(HELLO), req(INFO), req(BEGIN), { ...req(PINFO), p: 0 }, sel(-1))
    all {
      assert(after(h, [req(BEGIN), req(OPEN)]).r == R_ENDS),
      assert(between.forall(q => after(h, [req(BEGIN), sel(2), q, req(OPEN)]).r == R_ENDS)),
      init,
    }
  }
}
// A unit without the select-time twin rule: a host that opens both copies bricks it.
module updateUnitNoTwinRule {
  import update(NP = 3, C = 1, MAXCUTS = 1, MAXDROPS = 0, MAXBAD = 0, LOADER = 0,
                INVALID_FIRST = true, UNIT_TWIN_RULE = false, ADVERSARY = true, MAXREQ = 7,
                OPEN_TWIN_CHECK = false,
                WRITE_HOST = true).*
}
// Spec 08 §7.4 as written (no check at open; open without a select acts on partition 0):
// select 1, open, cmd 10, begin, open bricks the unit.
module updateUnitSpecText {
  import update(NP = 3, C = 1, MAXCUTS = 1, MAXDROPS = 0, MAXBAD = 0, LOADER = 0,
                INVALID_FIRST = true, UNIT_TWIN_RULE = true, ADVERSARY = true, MAXREQ = 7,
                OPEN_TWIN_CHECK = false,
                WRITE_HOST = true).*
}
// hxupdate's default: data records only (records 0/1 kept).
module updateDataOnly {
  import update(NP = 4, C = 2, MAXCUTS = 2, MAXDROPS = 1, MAXBAD = 2, LOADER = 0,
                INVALID_FIRST = true, UNIT_TWIN_RULE = true, ADVERSARY = false, MAXREQ = 0,
                OPEN_TWIN_CHECK = false, WRITE_HOST = false).*
}
// The same with the pessimistic record-0-only loader: the host copies are never opened.
module updateDataOnlyRecord0 {
  import update(NP = 4, C = 2, MAXCUTS = 2, MAXDROPS = 1, MAXBAD = 2, LOADER = 1,
                INVALID_FIRST = true, UNIT_TWIN_RULE = true, ADVERSARY = false, MAXREQ = 0,
                OPEN_TWIN_CHECK = false, WRITE_HOST = false).*
}
// Single requests whose reply or effect the invariants above do not show.
module updateTests {
  import update(NP = 4, C = 1, MAXCUTS = 0, MAXDROPS = 0, MAXBAD = 0, LOADER = 0,
                INVALID_FIRST = true, UNIT_TWIN_RULE = true, ADVERSARY = true, MAXREQ = 9,
                OPEN_TWIN_CHECK = true, WRITE_HOST = true).*
  pure val fresh: Unit = { hdr: PARTS.mapBy(_ => OLD), active: true, sel: -1, armed: false, openP: -1,
                           next: 0, stored: 0, content: true, resetReq: false }
  pure def pick(p: int): Req = { ...req(SELECT), p: p }
  pure def after(u: Unit, qs: List[Req]): Out =
    qs.foldl(out(u, R_OK), (o, q) => handle(o.u, q))
  pure val chunk0: Req = { ...req(CHUNK), k: 0 }

  run aSelectClosesTheOpenPartitionTest = {
    val o = after(fresh, [pick(2), req(OPEN), pick(3)])
    val end = after(o.u, [chunk0])
    val fin = after(o.u, [req(FINISH)])
    init.expect(o.r == R_OK and o.u.openP == -1 and o.u.hdr.get(2) == ZERO
      and o.u.hdr.get(3) == OLD and end.r == R_ENDS and fin.r == R_ENDS)
  }
  run aRefusedOrUnknownSelectChangesNothingTest = {
    val u = after({ ...fresh, hdr: fresh.hdr.set(1, ZERO) }, [pick(2), req(OPEN)]).u
    val refused = handle(u, pick(0))
    val unknown = handle(u, pick(NP))
    init.expect(refused.r == R_REFUSED and refused.u == u and unknown.r == R_NONE and unknown.u == u)
  }
  run anOpenWithoutASelectChangesNothingTest = {
    val o = after(fresh, [req(OPEN)])
    val fin = after(o.u, [chunk0, req(FINISH)])
    init.expect(o.r == R_ENDS and fin.r == R_ENDS and fin.u == fresh)
  }
  run aWholePartitionIsValidAfterItsFinishTest = {
    val o = after(fresh, [pick(2), req(OPEN), chunk0, req(FINISH)])
    init.expect(o.r == R_OK and o.u.openP == -1 and o.u.hdr.get(2) == NEW)
  }
}
