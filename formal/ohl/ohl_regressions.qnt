// -*- mode: Bluespec; -*-
// Regression runs for the OHL spec (ohl.qnt): counterexamples found by `quint run`, turned
// into deterministic runs by tools/itf2run.py. Each run reaches a state that violates the
// named property under the earlier rules, so the spec keeps catching those bugs.
module ohlDraft4Regressions {
  import ohl(K_HOST = 2, K_DSP = 2, RETAIN = 2, MAXW = 2, CAP = 2, RETX = 2, CM = 8, KA = 3,
             KA_HOST = 1, DEAD = 24, BOOT = 28, MAXLOSS = 1, NMSG = 2, MAXRESTART = 1,
             MAXHANG = 1, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = false,
             INITIATOR_NO_ADOPT = false, PAUSE_COUNTS = false).* from "./ohl"

  run staleRingKeepsWatchdogQuietTest =
    init
      .then(tickWith(false, false))
      .then(hostRestart)
      .then(hostSubmit)
      .then(hostRefill)
      .then(tickWith(true, false))
      .then(hostRefill)
      .then(hostSubmit)
      .then(tickWith(false, true))
      .then(dspRefill)
      .then(hostRefill)
      .then(dspStopsWith(false))
      .then(tickWith(false, false))
      .then(hostRefill)
      .then(tickWith(false, false))
      .then(hostRefill)
      .then(tickWith(true, false))
      .then(hostRefill)
      .then(tickWith(false, false))
      .expect(not(watchdogDetects))

  run staleOldEpochResetsHostTest =
    init
      .then(tickWith(false, true))
      .then(dspRefill)
      .then(hostSubmit)
      .then(dspStopsWith(false))
      .then(hostSubmit)
      .then(hostRefill)
      .then(tickWith(false, false))
      .then(hostRefill)
      .then(tickWith(true, false))
      .then(hostRefill)
      .then(tickWith(false, false))
      .expect(not(noSpuriousReset))

  run staleEpochReuseDuplicatesTest =
    init
      .then(hostSubmit)
      .then(tickWith(false, false))
      .then(dspSubmit)
      .then(hostSubmit)
      .then(dspRefill)
      .then(hostRefill)
      .then(tickWith(false, true))
      .then(hostRefill)
      .then(tickWith(true, false))
      .then(hostRecv)
      .then(hostRefill)
      .then(tickWith(false, false))
      .then(dspRefill)
      .then(dspSubmit)
      .then(hostRestart)
      .then(hostRefill)
      .then(tickWith(true, false))
      .then(hostRefill)
      .then(dspStopsWith(true))
      .then(hostRecv)
      .expect(not(inOrderNoDup))
}

// The same steps under the draft 5 rules: the properties hold. (The duplicate-delivery trace
// diverges under the new rules at a step that is then disabled; that property is covered by
// simulation and the exhaustive instances.)
module ohlFixedRegressions {
  import ohl(K_HOST = 2, K_DSP = 2, RETAIN = 2, MAXW = 2, CAP = 2, RETX = 2, CM = 8, KA = 3,
             KA_HOST = 1, DEAD = 24, BOOT = 28, MAXLOSS = 1, NMSG = 2, MAXRESTART = 1,
             MAXHANG = 1, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = true,
             INITIATOR_NO_ADOPT = true, PAUSE_COUNTS = false).* from "./ohl"

  run staleRingFixedTest =
    init
      .then(tickWith(false, false))
      .then(hostRestart)
      .then(hostSubmit)
      .then(hostRefill)
      .then(tickWith(true, false))
      .then(hostRefill)
      .then(hostSubmit)
      .then(tickWith(false, true))
      .then(dspRefill)
      .then(hostRefill)
      .then(dspStopsWith(false))
      .then(tickWith(false, false))
      .then(hostRefill)
      .then(tickWith(false, false))
      .then(hostRefill)
      .then(tickWith(true, false))
      .then(hostRefill)
      .then(tickWith(false, false))
      .expect(watchdogDetects)

  run staleOldEpochFixedTest =
    init
      .then(tickWith(false, true))
      .then(dspRefill)
      .then(hostSubmit)
      .then(dspStopsWith(false))
      .then(hostSubmit)
      .then(hostRefill)
      .then(tickWith(false, false))
      .then(hostRefill)
      .then(tickWith(true, false))
      .then(hostRefill)
      .then(tickWith(false, false))
      .expect(noSpuriousReset)

}
