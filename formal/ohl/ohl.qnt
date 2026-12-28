// -*- mode: Bluespec; -*-
// OHL host <-> DSP link (docs/link-protocol.md, draft 4): an abstract model of one link.
//
// Sources: docs/link-protocol.md §1-§7 (the protocol), crates/helixlt-bsp/src/ohl.rs and
// templates/dsp/ohl/ohl.c (endpoint rules: Endpoint::on_frame / next_frame, ohl_on_frame /
// ohl_next_frame), templates/dsp/ohl/ohl_dma.c and helixlt-bsp host::dsp::Link (transport and
// watchdog). Nothing here comes from any other firmware.
//
// Abstractions (docs/formal-verification.md):
// - A frame is a record; marker, CRC and the 16-bit word search are abstracted: a corrupted,
//   torn or half-word-slipped frame is a lost frame.
// - One payload frame carries one application message (an id); the message stream inside
//   frames (§4) is not modelled.
// - Each side transmits from a ring of K buffers that its DMA sends continuously, one frame
//   per tick on both directions (full-duplex SPI). Software refills, in ring order, buffers the
//   DMA has finished. A buffer the software did not refill in time goes out again: this is
//   where the link duplicates and reorders frames (a stale frame with an older count).
// - Frame counts are modulo CM (16 bits in the code), with the same half-range gap rule.
//   Sequence numbers are unbounded integers (8 bits in the code; no wrap within a bounded run).
// - Time is counted in frame ticks: KEEPALIVE and DEAD_MS become KA and DEAD ticks.
// - Fairness of the channel is a bound MAXLOSS on consecutive lost frames per direction.
module ohl {
  // ---- parameters ----
  const K_HOST: int        // host transmit buffers (Link: 2)
  const K_DSP: int         // DSP transmit buffers (ohl_dma: >= 2, recommended 4)
  const RETAIN: int        // retransmit slots (4)
  const MAXW: int          // largest advertised window (8)
  const CAP: int           // receive capacity in payload frames
  const RETX: int          // RETX_FRAMES
  const CM: int            // frame count modulus (65536)
  const KA: int            // DSP keepalive in ticks
  const KA_HOST: int       // host refill lag bound in ticks
  const DEAD: int          // host watchdog in ticks
  const BOOT: int          // boot timeout in ticks
  const MAXLOSS: int       // consecutive lost frames per direction
  const NMSG: int          // messages each application submits
  const MAXRESTART: int    // host restarts on request
  const MAXHANG: int       // DSP hangs or faults (each followed by a reboot)
  const PAUSE: int         // ticks for which the host's main loop stands still, any number of times
                           // (0: never)
  const EPOCHS: int        // epochs 1..EPOCHS (15)
  // Variants that reproduce earlier or alternative rules.
  const OLD_RESTART_RULE: bool  // any restart frame resets the receiver (before the fix)
  const FRESH_NEEDS_ADVANCE: bool  // only a count ahead of the last is fresh (draft 5)
  const INITIATOR_NO_ADOPT: bool   // the host (initiator) never adopts a foreign epoch (draft 5)
  const PAUSE_COUNTS: bool  // the watchdog counts a pause of the host in full (before the fix)

  pure val DATA = 0
  pure val FAULT = 1
  pure val RESTART = 2

  type Frame = { kind: int, epoch: int, seq: int, ack: int, win: int, count: int, msg: int }
  pure val NOFRAME: Frame = { kind: -1, epoch: 0, seq: 0, ack: 0, win: 0, count: 0, msg: 0 }

  type Slot = { seq: int, msg: int }

  // One endpoint (Endpoint<OUT, IN> / struct ohl).
  type Ep = {
    epoch: int, pending: bool, txCount: int, nextSeq: int, acked: int,
    ret: int -> Slot, resend: int, resendOn: bool, stall: int, peerWin: int,
    rxSeq: int, lastCount: int, outQ: List[int], inQ: List[int]
  }

  // A transmitter: the ring of buffers, the buffer the DMA is sending, the next to refill.
  type Tx = { ring: List[Frame], dma: int, done: int, lag: int }

  pure def emptyRet: int -> Slot = 0.to(RETAIN - 1).mapBy(_ => { seq: -1, msg: 0 })

  pure def newEp: Ep = {
    epoch: 0, pending: false, txCount: 0, nextSeq: 1, acked: 0, ret: emptyRet,
    resend: 0, resendOn: false, stall: 0, peerWin: 1, rxSeq: 0, lastCount: -1,
    outQ: [], inQ: []
  }

  pure def resetCounters(e: Ep): Ep = {
    ...e, nextSeq: 1, acked: 0, resendOn: false, stall: 0, peerWin: 1, rxSeq: 0,
    lastCount: -1, outQ: [], inQ: []
  }

  pure def restart(e: Ep): Ep = { ...resetCounters(e), epoch: e.epoch % EPOCHS + 1, pending: true }

  pure def outstanding(e: Ep): int = e.nextSeq - 1 - e.acked
  pure def min(a: int, b: int): int = if (a < b) a else b
  pure def window(e: Ep): int = min(CAP - e.inQ.length(), MAXW)

  // ---- next_frame ----
  pure def header(e: Ep, kind: int, seq: int, msg: int): (Ep, Frame) =
    ({ ...e, txCount: (e.txCount + 1) % CM },
     { kind: kind, epoch: e.epoch, seq: seq, ack: e.rxSeq, win: window(e), count: e.txCount, msg: msg })

  type Built = { ep: Ep, f: Frame }

  pure def nextFrame(e0: Ep): Built =
    if (e0.pending) {
      val r = header(e0, RESTART, 0, 0)
      { ep: r._1, f: r._2 }
    } else {
      val e1 = if (outstanding(e0) > 0 and e0.stall > RETX and not(e0.resendOn))
                 { ...e0, resend: e0.acked + 1, resendOn: true, stall: 0 } else e0
      val s = e1.resend
      val slot = e1.ret.get(s % RETAIN)
      val e2 = if (e1.resendOn) { ...e1, resend: s + 1, resendOn: s + 1 != e1.nextSeq } else e1
      if (e1.resendOn and slot.seq == s) {
        val r = header(e2, DATA, s, slot.msg)
        { ep: r._1, f: r._2 }
      } else {
        val room = outstanding(e2) < RETAIN and e2.nextSeq - e2.acked <= e2.peerWin
        if (e2.outQ.length() > 0 and room) {
          val n = e2.nextSeq
          val m = e2.outQ.head()
          val e3 = { ...e2, ret: e2.ret.set(n % RETAIN, { seq: n, msg: m }),
                     outQ: e2.outQ.tail(), nextSeq: n + 1 }
          val r = header(e3, DATA, n, m)
          { ep: r._1, f: r._2 }
        } else {
          val r = header(e2, DATA, e2.nextSeq - 1, 0)
          { ep: r._1, f: r._2 }
        }
      }
    }

  pure def faultFrame(e: Ep): (Ep, Frame) = header(e, FAULT, e.nextSeq - 1, 0)

  // ---- on_frame ----
  pure val R_INVALID = 0
  pure val R_OK = 1
  pure val R_REPEAT = 2
  pure val R_RESTARTED = 3
  pure val R_FAULT = 4
  pure val R_STALE = 5     // count not ahead of the last: a stale buffer (draft 5)
  pure val R_FOREIGN = 6   // initiator: a frame of another epoch (draft 5)

  // res: R_*; fresh: the watchdog counter `fresh` advanced; accepted: message id taken into the
  // inbox (0 none); newlyAcked: message ids the sender now regards as delivered; reset: the
  // endpoint reset its counters (adopted an epoch).
  type Rx = { ep: Ep, res: int, fresh: bool, accepted: int, newlyAcked: Set[int], reset: bool }

  pure def rx(e: Ep, res: int, fresh: bool): Rx =
    { ep: e, res: res, fresh: fresh, accepted: 0, newlyAcked: Set(), reset: false }

  pure def countGap(e: Ep, c: int): int = ((c - e.lastCount - 1) % CM + CM) % CM

  pure def onFrame(e0: Ep, f: Frame, initiator: bool): Rx =
    if (f.kind < 0) rx(e0, R_INVALID, false)
    else if (e0.lastCount == f.count and not(e0.pending)) rx(e0, R_REPEAT, false)
    // Proposed rule: a count that is not ahead of the last one is a stale buffer: ignored.
    else if (FRESH_NEEDS_ADVANCE and not(e0.pending) and e0.lastCount >= 0
             and countGap(e0, f.count) >= CM / 2) rx(e0, R_STALE, false)
    else if (e0.pending and f.epoch != e0.epoch) rx(e0, R_OK, false)
    // Endpoint::set_initiator: frames of a foreign epoch are counted and ignored.
    else if (initiator and f.epoch != e0.epoch) rx(e0, R_FOREIGN, false)
    else if (not(e0.pending) and (f.epoch != e0.epoch or (OLD_RESTART_RULE and f.kind == RESTART)))
      { ep: { ...resetCounters(e0), epoch: f.epoch, lastCount: f.count }, res: R_RESTARTED,
        fresh: true, accepted: 0, newlyAcked: Set(), reset: true }
    else {
      val e1 = { ...e0, pending: false, lastCount: f.count }
      if (f.kind == RESTART) rx(e1, R_OK, true)
      else {
        val adv = f.ack - e1.acked
        val ackOk = adv != 0 and adv <= outstanding(e1) and adv > 0
        // the retained slots hold every outstanding seq (outstanding <= RETAIN)
        val acks = if (ackOk) e1.ret.keys().map(k => e1.ret.get(k))
                                .filter(sl => sl.seq > e1.acked and sl.seq <= f.ack)
                                .map(sl => sl.msg)
                   else Set()
        val e2 = if (ackOk) {
                   ...e1, acked: f.ack, stall: 0,
                   resendOn: e1.resendOn and not(e1.resend <= f.ack)
                 } else if (outstanding(e1) > 0) { ...e1, stall: min(e1.stall + 1, RETX + 1) }
                 else e1
        val e3 = { ...e2, peerWin: f.win }
        if (f.kind == FAULT) { ep: e3, res: R_FAULT, fresh: true, accepted: 0, newlyAcked: acks, reset: false }
        else if (f.msg == 0 or f.kind != DATA)
          { ep: e3, res: R_OK, fresh: true, accepted: 0, newlyAcked: acks, reset: false }
        else if (f.seq != e3.rxSeq + 1)
          { ep: e3, res: R_OK, fresh: true, accepted: 0, newlyAcked: acks, reset: false }
        else if (CAP - e3.inQ.length() < 1)
          { ep: e3, res: R_OK, fresh: true, accepted: 0, newlyAcked: acks, reset: false }
        else
          { ep: { ...e3, inQ: e3.inQ.append(f.msg), rxSeq: f.seq }, res: R_OK, fresh: true,
            accepted: f.msg, newlyAcked: acks, reset: false }
      }
    }

  // ---- state ----
  pure val RUNNING = 0
  pure val HUNG = 1     // code stopped; the DMA keeps sending the ring
  pure val FAULTED = 2  // fault frames in every buffer, then stopped
  pure val INRESET = 3  // held in reset by the host, waiting for a boot

  var host: Ep
  var dsp: Ep
  var htx: Tx
  var dtx: Tx
  var dspMode: int
  // Link: up, ticks since the last fresh frame (or since start before up), boot requested.
  var up: bool
  var wd: int
  var needsBoot: bool
  // channel fairness
  var lossH: int    // consecutive lost host -> DSP frames
  var lossD: int
  // ghosts
  var hSubmitted: int   // host -> DSP messages submitted (ids 1..)
  var dSubmitted: int
  var hDelivered: List[int]   // DSP application received from host
  var dDelivered: List[int]   // host application received from DSP
  var hAcked: Set[int]        // host believes these reached the DSP
  var dAcked: Set[int]
  var hAccepted: Set[int]     // DSP endpoint accepted (cumulative, not cleared by resets)
  var dAccepted: Set[int]
  var hostRestarts: int       // restart() calls on the host (request or boot)
  var hostAdopts: int         // host reset because of a peer epoch
  var dspAdopts: int
  var restartsLeft: int
  var hangsLeft: int
  var freshAfterStop: int     // fresh frames the host saw since the DSP stopped (or since a restart)
  // events seen, for coverage-directed trace generation (stale, foreign, fault, watchdog)
  var seen: Set[str]
  var wdSpurious: bool        // the watchdog fired while the DSP was running
  // The host's pause: ticks still to come; the watchdog has judged since the last one; ticks that it
  // has not counted yet, and calls since then that read nothing fresh (silence.rs).
  var pause: { left: int, judged: bool, owed: int, quiet: int }

  pure def fillRing(e: Ep, k: int): (Ep, List[Frame]) =
    0.to(k - 1).fold((e, []), (acc, _) => {
      val b = nextFrame(acc._1)
      (b.ep, acc._2.append(b.f))
    })

  action init = {
    // Link::start: restart(), both buffers filled. The DSP was just booted: fresh endpoint.
    val h0 = fillRing(restart(newEp), K_HOST)
    val d0 = fillRing(newEp, K_DSP)
    all {
      host' = h0._1, dsp' = d0._1,
      htx' = { ring: h0._2, dma: 0, done: 0, lag: 0 },
      dtx' = { ring: d0._2, dma: 0, done: 0, lag: 0 },
      dspMode' = RUNNING, up' = false, wd' = 0, needsBoot' = false,
      lossH' = 0, lossD' = 0,
      hSubmitted' = 0, dSubmitted' = 0, hDelivered' = [], dDelivered' = [],
      hAcked' = Set(), dAcked' = Set(), hAccepted' = Set(), dAccepted' = Set(),
      hostRestarts' = 1, hostAdopts' = 0, dspAdopts' = 0,
      restartsLeft' = MAXRESTART, hangsLeft' = MAXHANG, freshAfterStop' = 0, wdSpurious' = false, seen' = Set(),
      pause' = { left: 0, judged: false, owed: 0, quiet: 0 },
    }
  }

  // ---- software actions ----
  // The host's main loop runs. During a pause its DMA goes on: the ring is sent again and again,
  // and the frames of the DSP are not read.
  val serving = pause.left == 0

  action hostPauses = all {
    // two pauses without a call between them are one, and a call fills the finished buffers
    pause.judged, htx.done == htx.dma, PAUSE > 0, not(needsBoot),
    pause' = { ...pause, left: PAUSE, judged: false },
    hSubmitted' = hSubmitted, dSubmitted' = dSubmitted, host' = host, dsp' = dsp, htx' = htx,
    dtx' = dtx, dspMode' = dspMode, up' = up, wd' = wd, needsBoot' = needsBoot, lossH' = lossH,
    lossD' = lossD, hDelivered' = hDelivered, dDelivered' = dDelivered, hAcked' = hAcked,
    dAcked' = dAcked, hAccepted' = hAccepted, dAccepted' = dAccepted,
    hostRestarts' = hostRestarts, hostAdopts' = hostAdopts, dspAdopts' = dspAdopts,
    restartsLeft' = restartsLeft, hangsLeft' = hangsLeft, freshAfterStop' = freshAfterStop,
    wdSpurious' = wdSpurious, seen' = seen,
  }

  action hostSubmit = all {
    hSubmitted < NMSG, not(needsBoot), serving,
    host' = { ...host, outQ: host.outQ.append(hSubmitted + 1) },
    hSubmitted' = hSubmitted + 1,
    dSubmitted' = dSubmitted, dsp' = dsp, htx' = htx, dtx' = dtx, dspMode' = dspMode, up' = up,
    wd' = wd, needsBoot' = needsBoot, lossH' = lossH, lossD' = lossD, hDelivered' = hDelivered,
    dDelivered' = dDelivered, hAcked' = hAcked, dAcked' = dAcked, hAccepted' = hAccepted,
    dAccepted' = dAccepted, hostRestarts' = hostRestarts, hostAdopts' = hostAdopts,
    dspAdopts' = dspAdopts, restartsLeft' = restartsLeft, hangsLeft' = hangsLeft,
    freshAfterStop' = freshAfterStop, wdSpurious' = wdSpurious, seen' = seen, pause' = pause,
  }

  action dspSubmit = all {
    dSubmitted < NMSG, dspMode == RUNNING,
    dsp' = { ...dsp, outQ: dsp.outQ.append(dSubmitted + 1) },
    dSubmitted' = dSubmitted + 1,
    hSubmitted' = hSubmitted, host' = host, htx' = htx, dtx' = dtx, dspMode' = dspMode, up' = up,
    wd' = wd, needsBoot' = needsBoot, lossH' = lossH, lossD' = lossD, hDelivered' = hDelivered,
    dDelivered' = dDelivered, hAcked' = hAcked, dAcked' = dAcked, hAccepted' = hAccepted,
    dAccepted' = dAccepted, hostRestarts' = hostRestarts, hostAdopts' = hostAdopts,
    dspAdopts' = dspAdopts, restartsLeft' = restartsLeft, hangsLeft' = hangsLeft,
    freshAfterStop' = freshAfterStop, wdSpurious' = wdSpurious, seen' = seen, pause' = pause,
  }

  // Applications take received messages (recv).
  action hostRecv = all {
    host.inQ.length() > 0, serving,
    host' = { ...host, inQ: host.inQ.tail() },
    dDelivered' = dDelivered.append(host.inQ.head()),
    hSubmitted' = hSubmitted, dSubmitted' = dSubmitted, dsp' = dsp, htx' = htx, dtx' = dtx,
    dspMode' = dspMode, up' = up, wd' = wd, needsBoot' = needsBoot, lossH' = lossH,
    lossD' = lossD, hDelivered' = hDelivered, hAcked' = hAcked, dAcked' = dAcked,
    hAccepted' = hAccepted, dAccepted' = dAccepted, hostRestarts' = hostRestarts,
    hostAdopts' = hostAdopts, dspAdopts' = dspAdopts, restartsLeft' = restartsLeft,
    hangsLeft' = hangsLeft, freshAfterStop' = freshAfterStop, wdSpurious' = wdSpurious, seen' = seen, pause' = pause,
  }

  action dspRecv = all {
    dsp.inQ.length() > 0, dspMode == RUNNING,
    dsp' = { ...dsp, inQ: dsp.inQ.tail() },
    hDelivered' = hDelivered.append(dsp.inQ.head()),
    hSubmitted' = hSubmitted, dSubmitted' = dSubmitted, host' = host, htx' = htx, dtx' = dtx,
    dspMode' = dspMode, up' = up, wd' = wd, needsBoot' = needsBoot, lossH' = lossH,
    lossD' = lossD, dDelivered' = dDelivered, hAcked' = hAcked, dAcked' = dAcked,
    hAccepted' = hAccepted, dAccepted' = dAccepted, hostRestarts' = hostRestarts,
    hostAdopts' = hostAdopts, dspAdopts' = dspAdopts, restartsLeft' = restartsLeft,
    hangsLeft' = hangsLeft, freshAfterStop' = freshAfterStop, wdSpurious' = wdSpurious, seen' = seen, pause' = pause,
  }

  // Refill the oldest finished transmit buffer (ohl_dma_poll / Link::refill_tx).
  pure def refill(e: Ep, t: Tx, k: int): (Ep, Tx) = {
    val b = nextFrame(e)
    (b.ep, { ring: t.ring.replaceAt(t.done, b.f), dma: t.dma, done: (t.done + 1) % k, lag: 0 })
  }

  action hostRefill = all {
    htx.done != htx.dma, not(needsBoot), serving,
    val r = refill(host, htx, K_HOST)
    all { host' = r._1, htx' = r._2 },
    hSubmitted' = hSubmitted, dSubmitted' = dSubmitted, dsp' = dsp, dtx' = dtx,
    dspMode' = dspMode, up' = up, wd' = wd, needsBoot' = needsBoot, lossH' = lossH,
    lossD' = lossD, hDelivered' = hDelivered, dDelivered' = dDelivered, hAcked' = hAcked,
    dAcked' = dAcked, hAccepted' = hAccepted, dAccepted' = dAccepted,
    hostRestarts' = hostRestarts, hostAdopts' = hostAdopts, dspAdopts' = dspAdopts,
    restartsLeft' = restartsLeft, hangsLeft' = hangsLeft, freshAfterStop' = freshAfterStop,
    wdSpurious' = wdSpurious, seen' = seen, pause' = pause,
  }

  action dspRefill = all {
    dtx.done != dtx.dma, dspMode == RUNNING,
    val r = refill(dsp, dtx, K_DSP)
    all { dsp' = r._1, dtx' = r._2 },
    hSubmitted' = hSubmitted, dSubmitted' = dSubmitted, host' = host, htx' = htx,
    dspMode' = dspMode, up' = up, wd' = wd, needsBoot' = needsBoot, lossH' = lossH,
    lossD' = lossD, hDelivered' = hDelivered, dDelivered' = dDelivered, hAcked' = hAcked,
    dAcked' = dAcked, hAccepted' = hAccepted, dAccepted' = dAccepted,
    hostRestarts' = hostRestarts, hostAdopts' = hostAdopts, dspAdopts' = dspAdopts,
    restartsLeft' = restartsLeft, hangsLeft' = hangsLeft, freshAfterStop' = freshAfterStop,
    wdSpurious' = wdSpurious, seen' = seen, pause' = pause,
  }

  // The host restarts the link on request (Endpoint::restart); its ring still holds old frames.
  action hostRestart = all {
    restartsLeft > 0, not(needsBoot), serving,
    host' = restart(host), hostRestarts' = hostRestarts + 1, restartsLeft' = restartsLeft - 1,
    hSubmitted' = hSubmitted, dSubmitted' = dSubmitted, dsp' = dsp, htx' = htx, dtx' = dtx,
    dspMode' = dspMode, up' = up, wd' = wd, needsBoot' = needsBoot, lossH' = lossH,
    lossD' = lossD, hDelivered' = hDelivered, dDelivered' = dDelivered, hAcked' = hAcked,
    dAcked' = dAcked, hAccepted' = hAccepted, dAccepted' = dAccepted, hostAdopts' = hostAdopts,
    dspAdopts' = dspAdopts, hangsLeft' = hangsLeft,
    // the bound below counts from the later of the stop and a restart (restart() forgets the
    // last count, so the stopped DSP's ring may answer once more)
    freshAfterStop' = 0,
    wdSpurious' = wdSpurious, seen' = seen, pause' = pause,
  }

  // The DSP code stops (its DMA keeps sending the ring), or it reports a fault (ohl_dma_fault:
  // fault frames in every buffer, then the code stops).
  action dspStopsWith(fault: bool): bool = all {
    hangsLeft > 0, dspMode == RUNNING,
    val ff = 0.to(K_DSP - 1).fold((dsp, []), (acc, _) => {
      val r = faultFrame(acc._1)
      (r._1, acc._2.append(r._2))
    })
    all {
      dspMode' = if (fault) FAULTED else HUNG,
      dsp' = if (fault) ff._1 else dsp,
      dtx' = if (fault) { ...dtx, ring: ff._2 } else dtx,
    },
    hangsLeft' = hangsLeft - 1, freshAfterStop' = 0,
    hSubmitted' = hSubmitted, dSubmitted' = dSubmitted, host' = host, htx' = htx, up' = up,
    wd' = wd, needsBoot' = needsBoot, lossH' = lossH, lossD' = lossD, hDelivered' = hDelivered,
    dDelivered' = dDelivered, hAcked' = hAcked, dAcked' = dAcked, hAccepted' = hAccepted,
    dAccepted' = dAccepted, hostRestarts' = hostRestarts, hostAdopts' = hostAdopts,
    dspAdopts' = dspAdopts, restartsLeft' = restartsLeft, wdSpurious' = wdSpurious, seen' = seen, pause' = pause,
  }

  // After NeedsBoot: the caller boots the DSP (boot_one) and calls Link::restart_after_boot.
  action boot = all {
    needsBoot,
    val d0 = fillRing(newEp, K_DSP)
    val h0 = fillRing(restart(host), K_HOST)
    all {
      dsp' = d0._1, dtx' = { ring: d0._2, dma: 0, done: 0, lag: 0 },
      host' = h0._1, htx' = { ring: h0._2, dma: 0, done: 0, lag: 0 },
    },
    dspMode' = RUNNING, up' = false, wd' = 0, needsBoot' = false, lossH' = 0, lossD' = 0,
    hostRestarts' = hostRestarts + 1, freshAfterStop' = 0,
    hSubmitted' = hSubmitted, dSubmitted' = dSubmitted, hDelivered' = hDelivered,
    dDelivered' = dDelivered, hAcked' = hAcked, dAcked' = dAcked, hAccepted' = hAccepted,
    dAccepted' = dAccepted, hostAdopts' = hostAdopts, dspAdopts' = dspAdopts,
    restartsLeft' = restartsLeft, hangsLeft' = hangsLeft, wdSpurious' = wdSpurious, seen' = seen, pause' = pause,
  }

  // ---- one frame time on the wire, both directions ----
  pure def advance(t: Tx, k: int): Tx = { ...t, dma: (t.dma + 1) % k, lag: t.lag + 1 }

  // Keepalive (§5): a running DSP refills within KA ticks; the host within KA_HOST.
  val keepaliveOk =
    (not(serving) or htx.done == htx.dma or htx.lag < KA_HOST) and
    (dspMode != RUNNING or dtx.done == dtx.dma or dtx.lag < KA)

  // One frame time; lostH / lostD: the frame of that direction is lost (CRC, slip, late poll).
  action tickWith(lostH: bool, lostD: bool): bool = all {
    not(needsBoot), keepaliveOk,
    not(lostH) or lossH < MAXLOSS,
    not(lostD) or lossD < MAXLOSS,
    val fh = if (lostH) NOFRAME else htx.ring[htx.dma]
    val fd = if (lostD or dspMode == INRESET or not(serving)) NOFRAME else dtx.ring[dtx.dma]
    // DSP receives (only while its code runs).
    val rd = if (dspMode == RUNNING) onFrame(dsp, fh, false) else rx(dsp, R_INVALID, false)
    // Host receives (Link::poll).
    val rh = onFrame(host, fd, INITIATOR_NO_ADOPT)
    val fresh = rh.fresh
    val up1 = up or rh.res == R_OK or rh.res == R_RESTARTED
    // Until the link is up the watchdog counts one keepalive interval of a pause. Then it counts all of
    // it, but only when three calls, the last of them KA ticks after the first, read nothing fresh.
    val counts = serving or PAUSE_COUNTS or (not(up) and PAUSE - pause.left < KA)
    val proven = pause.owed > 0 and pause.quiet > KA and pause.quiet >= 3
    val waits = up and not(PAUSE_COUNTS) and (not(serving) or (pause.owed > 0 and not(proven)))
    val counted = if (proven) wd + pause.owed else wd
    // It judges before the frame of this tick is read (LinkMain::process).
    val silent = if (counts and not(waits)) counted + 1 else counted
    val dead = serving and silent > (if (up) DEAD else BOOT)
    val wd1 = if (fresh) 0 else silent
    all {
      dsp' = rd.ep,
      host' = rh.ep,
      // After a pause every buffer but the one on the wire is finished (catch_up of host::dsp).
      htx' = val t = advance(htx, K_HOST)
             if (serving) t else { ...t, done: (t.dma + 1) % K_HOST },
      dtx' = if (dspMode == INRESET) dtx else advance(dtx, K_DSP),
      lossH' = if (lostH) lossH + 1 else 0,
      lossD' = if (not(serving)) lossD else if (lostD) lossD + 1 else 0,
      pause' = {
        left: if (serving) 0 else pause.left - 1, judged: serving,
        owed: if (fresh or (serving and not(waits))) 0 else if (waits) pause.owed + 1 else pause.owed,
        quiet: if (fresh or not(waits) or not(serving)) 0 else pause.quiet + 1,
      },
      up' = (up1 and not(dead)),
      wd' = wd1,
      // The watchdog, a fault frame (the caller holds the DSP in reset) -> boot.
      needsBoot' = (dead or rh.res == R_FAULT),
      dspMode' = if (dead or rh.res == R_FAULT) INRESET else dspMode,
      hAccepted' = if (rd.accepted > 0) hAccepted.union(Set(rd.accepted)) else hAccepted,
      dAccepted' = if (rh.accepted > 0) dAccepted.union(Set(rh.accepted)) else dAccepted,
      hAcked' = hAcked.union(rh.newlyAcked),
      dAcked' = dAcked.union(rd.newlyAcked),
      hostAdopts' = hostAdopts + (if (rh.reset) 1 else 0),
      dspAdopts' = dspAdopts + (if (rd.reset) 1 else 0),
      freshAfterStop' = if ((dspMode == HUNG or dspMode == FAULTED) and fresh) freshAfterStop + 1
                        else freshAfterStop,
      wdSpurious' = (wdSpurious or (dead and dspMode == RUNNING)),
      seen' = seen.union(Set(
        if (rh.res == R_STALE or rd.res == R_STALE) "stale" else "",
        if (rh.res == R_FOREIGN) "foreign" else "",
        if (rh.res == R_FAULT) "fault" else "",
        if (dead) "watchdog" else "",
        if (rd.accepted > 0 and rh.accepted > 0) "bothAccept" else "",
      )).exclude(Set("")),
    },
    hSubmitted' = hSubmitted, dSubmitted' = dSubmitted, hDelivered' = hDelivered,
    dDelivered' = dDelivered, hostRestarts' = hostRestarts, restartsLeft' = restartsLeft,
    hangsLeft' = hangsLeft,
  }

  action tick = {
    nondet lostH = Set(false, true).oneOf()
    nondet lostD = Set(false, true).oneOf()
    tickWith(lostH, lostD)
  }
  action dspStops = {
    nondet fault = Set(false, true).oneOf()
    dspStopsWith(fault)
  }

  action step = any {
    tick, hostRefill, dspRefill, hostSubmit, dspSubmit, hostRecv, dspRecv,
    hostRestart, dspStops, boot, hostPauses,
  }

  // ---- properties ----
  pure def strictlyIncreasing(l: List[int]): bool =
    l.indices().forall(i => i == 0 or l[i - 1] < l[i])

  // Delivery to the application: no duplicates, in order (both directions).
  val inOrderNoDup = strictlyIncreasing(hDelivered) and strictlyIncreasing(dDelivered)

  // Nothing is lost silently: every message the sender saw acknowledged was accepted by the
  // receiver's endpoint.
  val ackedImpliesDelivered = hAcked.subseteq(hAccepted) and dAcked.subseteq(dAccepted)

  // Resets happen only for a restart the host started: the DSP never starts one, so the host
  // never adopts an epoch, and the DSP adopts at most one epoch per host restart.
  val noSpuriousReset = hostAdopts == 0 and dspAdopts <= hostRestarts

  // Credits: outstanding frames within the retransmit slots, windows within bounds, inboxes
  // within capacity.
  val creditsBounded = Set(host, dsp).forall(e =>
    outstanding(e) >= 0 and outstanding(e) <= RETAIN and e.peerWin >= 0 and e.peerWin <= MAXW
    and e.inQ.length() <= CAP)

  // The watchdog fires only when the DSP really stopped (hung or faulted).
  val watchdogSound = not(wdSpurious)

  // A DSP that stopped is detected: after it stops, the host sees at most the K_DSP frames
  // already in its ring as fresh (each once), so the watchdog runs out DEAD ticks after the
  // last of them. More fresh frames mean a stopped DSP keeps the watchdog quiet forever.
  val watchdogDetects = (dspMode == HUNG or dspMode == FAULTED) implies freshAfterStop <= K_DSP

  // No deadlock: a frame time can always pass, or a boot is due.
  val noDeadlock = needsBoot or keepaliveOk or (dspMode == RUNNING and dtx.done != dtx.dma)
    or htx.done != htx.dma

  val safety = inOrderNoDup and ackedImpliesDelivered and noSpuriousReset and creditsBounded
    and watchdogSound and noDeadlock

  // ---- liveness (TLC, with fairness) ----
  val quiet = dspMode == RUNNING and not(host.pending) and host.outQ.length() == 0
    and dsp.outQ.length() == 0 and outstanding(host) == 0 and outstanding(dsp) == 0
  val allSubmitted = hSubmitted == NMSG and dSubmitted == NMSG

  // Progress: once both applications have submitted everything, the link becomes quiet
  // (everything acknowledged) or the host reboots the DSP.
  temporal progress = always(allSubmitted implies eventually(quiet or needsBoot))
  // A stopped DSP is eventually rebooted.
  temporal watchdogFires = always((dspMode == HUNG or dspMode == FAULTED) implies eventually(needsBoot))
  temporal fair = weakFair(tick, vars) and weakFair(hostRefill, vars) and weakFair(dspRefill, vars)
    and weakFair(hostRecv, vars) and weakFair(dspRecv, vars) and weakFair(boot, vars)
  val vars = (host, dsp, htx, dtx, dspMode, up, wd, needsBoot, lossH, lossD, hSubmitted,
    dSubmitted, hDelivered, dDelivered, hAcked, dAcked, hAccepted, dAccepted, hostRestarts,
    hostAdopts, dspAdopts, restartsLeft, hangsLeft, freshAfterStop, wdSpurious, seen, pause)
  temporal progressFair = fair implies progress
  temporal watchdogFiresFair = fair implies watchdogFires
}

// Instances. Small constants keep exhaustive checking feasible; the ratios follow §7:
// KA is longer than a ring lap (allowed by §5: 20 ms against 4 x 0.4 ms). DEAD must cover the
// last gap before a restart on request plus the whole handshake (restart() does not re-arm the
// Link watchdog and frames of other epochs are not fresh while pending):
// about 2 x (KA + K_DSP + MAXLOSS) + K_HOST + KA_HOST, plus up to K_DSP ticks when a ring lap
// hides the finished buffers from the refill (ohl_dma_poll compares tx_done with the current
// buffer only). The unit's 100 ms against 2 x (20 + 1.6) ms does; the model uses a margin.
// Draft 4 rules (ohl.rs, ohl.c before the stale-buffer fix).
module ohlDraft4 {
  import ohl(K_HOST = 2, K_DSP = 2, RETAIN = 2, MAXW = 2, CAP = 2, RETX = 2, CM = 8, KA = 3,
             KA_HOST = 1, DEAD = 24, BOOT = 28, MAXLOSS = 1, NMSG = 2, MAXRESTART = 1,
             MAXHANG = 1, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = false,
             INITIATOR_NO_ADOPT = false, PAUSE_COUNTS = false).*
}
// The rule before the repeated-restart fix: any restart frame resets the receiver.
module ohlOldRestart {
  import ohl(K_HOST = 2, K_DSP = 2, RETAIN = 2, MAXW = 2, CAP = 2, RETX = 2, CM = 8, KA = 3,
             KA_HOST = 1, DEAD = 24, BOOT = 28, MAXLOSS = 1, NMSG = 2, MAXRESTART = 1,
             MAXHANG = 1, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = true, FRESH_NEEDS_ADVANCE = false,
             INITIATOR_NO_ADOPT = false, PAUSE_COUNTS = false).*
}
// Draft 5 (the fix): a count not ahead of the last is a stale buffer and ignored; the host
// never adopts a foreign epoch.
module ohlFixed {
  import ohl(K_HOST = 2, K_DSP = 2, RETAIN = 2, MAXW = 2, CAP = 2, RETX = 2, CM = 8, KA = 3,
             KA_HOST = 1, DEAD = 24, BOOT = 28, MAXLOSS = 1, NMSG = 2, MAXRESTART = 1,
             MAXHANG = 1, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = true,
             INITIATOR_NO_ADOPT = true, PAUSE_COUNTS = false).*
}
// The fix with the old restart rule: must still fail (the spec catches the old bug).
module ohlFixedOldRestart {
  import ohl(K_HOST = 2, K_DSP = 2, RETAIN = 2, MAXW = 2, CAP = 2, RETX = 2, CM = 8, KA = 3,
             KA_HOST = 1, DEAD = 24, BOOT = 28, MAXLOSS = 1, NMSG = 2, MAXRESTART = 1,
             MAXHANG = 1, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = true, FRESH_NEEDS_ADVANCE = true,
             INITIATOR_NO_ADOPT = true, PAUSE_COUNTS = false).*
}
// Smaller instances for exhaustive checking with TLC: delivery (one message each way, a
// restart, no hang) and watchdog (a restart and a hang, no messages).
module ohlFixedSmallData {
  import ohl(K_HOST = 2, K_DSP = 2, RETAIN = 2, MAXW = 2, CAP = 2, RETX = 2, CM = 6, KA = 2,
             KA_HOST = 1, DEAD = 20, BOOT = 24, MAXLOSS = 1, NMSG = 1, MAXRESTART = 1,
             MAXHANG = 0, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = true,
             INITIATOR_NO_ADOPT = true, PAUSE_COUNTS = false).*
}
module ohlFixedSmallWatchdog {
  import ohl(K_HOST = 2, K_DSP = 2, RETAIN = 2, MAXW = 2, CAP = 2, RETX = 2, CM = 6, KA = 2,
             KA_HOST = 1, DEAD = 20, BOOT = 24, MAXLOSS = 1, NMSG = 0, MAXRESTART = 1,
             MAXHANG = 1, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = true,
             INITIATOR_NO_ADOPT = true, PAUSE_COUNTS = false).*
}
// The code's own constants (RETAIN, RETX_FRAMES, 16-bit counts, a 4-buffer DSP ring), for
// generating traces that crates/helixlt-bsp/tests/ohl_replay.rs replays on ohl::Endpoint.
module ohlReplay {
  import ohl(K_HOST = 2, K_DSP = 4, RETAIN = 4, MAXW = 2, CAP = 2, RETX = 16, CM = 65536,
             KA = 6, KA_HOST = 1, DEAD = 40, BOOT = 50, MAXLOSS = 2, NMSG = 6, MAXRESTART = 2,
             MAXHANG = 1, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = true,
             INITIATOR_NO_ADOPT = true, PAUSE_COUNTS = false).*
}
// Eight frames on their way in each direction, the most that a window of 8 allows, with the code's
// other constants: open-helixlt-firmware's host. Too large for TLC; random simulation.
module ohlKeep8 {
  import ohl(K_HOST = 2, K_DSP = 4, RETAIN = 8, MAXW = 8, CAP = 8, RETX = 16, CM = 65536,
             KA = 6, KA_HOST = 1, DEAD = 40, BOOT = 50, MAXLOSS = 2, NMSG = 20, MAXRESTART = 1,
             MAXHANG = 1, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = true,
             INITIATOR_NO_ADOPT = true, PAUSE_COUNTS = false).*
  // Simulation must violate these: a full window, and one with a frame sent again, are reached.
  val neverFull = outstanding(host) < RETAIN
  val neverRepeated = not(outstanding(host) == RETAIN and host.resendOn)
}
// As ohlReplay without hangs and restarts on request: long delivery traces.
module ohlReplayData {
  import ohl(K_HOST = 2, K_DSP = 4, RETAIN = 4, MAXW = 2, CAP = 2, RETX = 16, CM = 65536,
             KA = 6, KA_HOST = 1, DEAD = 40, BOOT = 50, MAXLOSS = 2, NMSG = 6, MAXRESTART = 0,
             MAXHANG = 0, PAUSE = 0, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = true,
             INITIATOR_NO_ADOPT = true, PAUSE_COUNTS = false).*
}
// The host's main loop stands still for a little longer than DEAD, again and again: it must not take
// a live DSP for a dead one. That it finds a dead one in time: silence.qnt.
module ohlPause {
  import ohl(K_HOST = 2, K_DSP = 2, RETAIN = 2, MAXW = 2, CAP = 2, RETX = 2, CM = 65536, KA = 3,
             KA_HOST = 1, DEAD = 24, BOOT = 28, MAXLOSS = 1, NMSG = 2, MAXRESTART = 1,
             MAXHANG = 1, PAUSE = 25, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = true,
             INITIATOR_NO_ADOPT = true, PAUSE_COUNTS = false).*
}
// The rule before the fix, plain time: must fail.
module ohlPauseCounts {
  import ohl(K_HOST = 2, K_DSP = 2, RETAIN = 2, MAXW = 2, CAP = 2, RETX = 2, CM = 65536, KA = 3,
             KA_HOST = 1, DEAD = 24, BOOT = 28, MAXLOSS = 1, NMSG = 2, MAXRESTART = 1,
             MAXHANG = 1, PAUSE = 25, EPOCHS = 15,
             OLD_RESTART_RULE = false, FRESH_NEEDS_ADVANCE = true,
             INITIATOR_NO_ADOPT = true, PAUSE_COUNTS = true).*
}
