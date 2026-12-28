// -*- mode: Bluespec; -*-
// The device-write gate of hxupdate (crates/hxupdate/src/gate.rs missing_runs,
// record_firmware_sweep, attest_timing; PROTOCOL.md ADR-SDK-UNIT-WRITE-GATE): which recorded
// simulator runs qualify an archive for a write to a unit.
//
// Rule (ADR): the same archive needs (1) a power-cut sweep over USB/IP against the reference
// unit with no unrecoverable cut, (2) a complete update against the simulator running the
// unit's firmware, and (3) a power-cut sweep against that simulator with no unrecoverable cut.
// (2) and (3) count only when exact (--exact) with 0 late synchronous calls, and no run with
// the shortened sequence (--sim-fast) counts. One archive is modelled (the MD5 filter is
// trivially an equality).
module gate {
  const MAXRUNS: int
  const MAXLOGS: int
  // the sweep must have cut at every point of the sequence (README: "power cuts at every
  // request and inside every chunk"); the code accepts any positive count
  const REQUIRE_FULL_SWEEP: bool
  pure val POINTS = 3      // cut points of the package's sequence (abstract)

  pure val T_MODEL = 0
  pure val T_REF_SWEEP = 1     // usbip-reference
  pure val T_EXTERNAL = 2      // usbip-external
  pure val T_FW_SWEEP = 3      // firmware-sweep

  pure val EXACT = 0
  pure val DEFAULT = 1
  pure val FAST = 2
  pure val MIXED = 3
  pure val NA = 4

  // late: -1 = not attested (None)
  type Run = { target: int, cuts: int, bricks: int, ok: bool, timing: int, late: int,
               simFast: bool }
  // a simulator log: its `timing mode:` and final late count (-1: no final `timing:` line)
  type Log = { mode: int, late: int }

  var runs: List[Run]

  pure def cutsOk(r: Run): bool = if (REQUIRE_FULL_SWEEP) r.cuts >= POINTS else r.cuts > 0

  pure def qualifiesCode(rs: List[Run]): bool = {
    val good = rs.select(r => r.ok and not(r.simFast))
    val exact = good.select(r => r.timing == EXACT and r.late == 0)
    and {
      good.foldl(false, (a, r) => a or (r.target == T_REF_SWEEP and cutsOk(r) and r.bricks == 0)),
      exact.foldl(false, (a, r) => a or r.target == T_EXTERNAL),
      exact.foldl(false, (a, r) => a or (r.target == T_FW_SWEEP and cutsOk(r) and r.bricks == 0)),
    }
  }

  // record_firmware_sweep: exact only if every log is exact; late summed, None if any log
  // lacks its final line; ok = no unrecovered cut and all logs complete.
  pure def fwSweep(logs: List[Log], cuts: int, unrecovered: int, simFast: bool): Run = {
    val exact = logs.foldl(true, (a, l) => a and l.mode == EXACT)
    val complete = logs.foldl(true, (a, l) => a and l.late >= 0)
    val late = if (complete) logs.foldl(0, (a, l) => a + l.late) else -1
    { target: T_FW_SWEEP, cuts: cuts, bricks: unrecovered, ok: unrecovered == 0 and complete,
      timing: if (exact) EXACT else MIXED, late: late, simFast: simFast }
  }

  action init = runs' = []

  // Any run the tool records itself (model, reference sweep, external update before attest).
  action recordRun = all {
    runs.length() < MAXRUNS,
    nondet target = Set(T_MODEL, T_REF_SWEEP, T_EXTERNAL).oneOf()
    nondet cuts = 0.to(POINTS).oneOf()
    nondet bricks = 0.to(1).oneOf()
    nondet ok = Set(true, false).oneOf()
    nondet timing = Set(EXACT, DEFAULT, FAST, NA).oneOf()
    nondet simFast = Set(true, false).oneOf()
    runs' = runs.append({ target: target, cuts: if (target == T_EXTERNAL) 0 else cuts,
                          bricks: bricks, ok: ok, timing: timing, late: -1, simFast: simFast })
  }

  // hxupdate attest-timing: the last external or firmware run of the archive still waiting
  // gets the late count of a finished log, whose mode must equal the recorded timing.
  action attest = all {
    runs.length() < MAXRUNS,
    val waiting = runs.indices().filter(i => (runs[i].target == T_EXTERNAL or
                                              runs[i].target == T_FW_SWEEP) and runs[i].late < 0)
    nondet l = 0.to(2).oneOf()
    all {
      waiting.size() > 0,
      val i = waiting.fold(-1, (a, j) => if (j > a) j else a)
      runs' = runs.append({ ...runs[i], late: l }),
    }
  }

  action recordFwSweep = all {
    runs.length() < MAXRUNS,
    nondet m1 = Set(EXACT, DEFAULT).oneOf()
    nondet l1 = Set(-1, 0, 1).oneOf()
    nondet m2 = Set(EXACT, DEFAULT).oneOf()
    nondet l2 = Set(-1, 0, 1).oneOf()
    nondet n = 1.to(MAXLOGS).oneOf()
    nondet cuts = 1.to(POINTS).oneOf()
    nondet unrec = 0.to(1).oneOf()
    nondet simFast = Set(true, false).oneOf()
    val logs = if (n == 1) [{ mode: m1, late: l1 }] else [{ mode: m1, late: l1 }, { mode: m2, late: l2 }]
    runs' = runs.append(fwSweep(logs, cuts, unrec, simFast))
  }

  action step = any { recordRun, attest, recordFwSweep }

  // ---- properties ----
  // Only exact, 0-late, non-sim-fast firmware runs qualify; a package qualifies only with a
  // brick-free sweep cutting at every point, on both the reference unit and the firmware.
  def anyRun(p: Run => bool): bool = runs.foldl(false, (a, r) => a or p(r))
  val gateSound = qualifiesCode(runs) implies and {
    anyRun(r => r.target == T_REF_SWEEP and r.ok and not(r.simFast) and r.bricks == 0
                and r.cuts >= POINTS),
    anyRun(r => r.target == T_EXTERNAL and r.ok and not(r.simFast) and r.timing == EXACT
                and r.late == 0),
    anyRun(r => r.target == T_FW_SWEEP and r.ok and not(r.simFast) and r.timing == EXACT
                and r.late == 0 and r.bricks == 0 and r.cuts >= POINTS),
  }
}

module gateCode { import gate(MAXRUNS = 4, MAXLOGS = 2, REQUIRE_FULL_SWEEP = false).* }
module gateFullSweep { import gate(MAXRUNS = 4, MAXLOGS = 2, REQUIRE_FULL_SWEEP = true).* }

module gateTests {
  import gate(MAXRUNS = 4, MAXLOGS = 2, REQUIRE_FULL_SWEEP = false).*
  pure val refSweep1: Run = { target: T_REF_SWEEP, cuts: 1, bricks: 0, ok: true, timing: NA,
                              late: -1, simFast: false }
  pure val external0: Run = { target: T_EXTERNAL, cuts: 0, bricks: 0, ok: true, timing: EXACT,
                              late: 0, simFast: false }
  // A firmware sweep with a single cut qualifies under the code's rule (cuts > 0).
  run oneCutSweepQualifiesTest =
    init.then(runs' = [refSweep1, external0,
                       fwSweep([{ mode: EXACT, late: 0 }], 1, 0, false)])
      .expect(qualifiesCode(runs) and not(gateSound))
  // A sweep with one non-exact log, or a log without its final timing line, never qualifies.
  run mixedOrIncompleteLogsDoNotQualifyTest =
    init.then(runs' = [refSweep1, external0,
                       fwSweep([{ mode: EXACT, late: 0 }, { mode: DEFAULT, late: 0 }], 3, 0, false),
                       fwSweep([{ mode: EXACT, late: 0 }, { mode: EXACT, late: -1 }], 3, 0, false)])
      .expect(not(qualifiesCode(runs)))
  // sim-fast or late runs never qualify
  run simFastOrLateDoNotQualifyTest =
    init.then(runs' = [{ ...refSweep1, cuts: 3, simFast: true }, { ...external0, late: 1 },
                       fwSweep([{ mode: EXACT, late: 0 }], 3, 0, false)])
      .expect(not(qualifiesCode(runs)))
}
