// -*- mode: Bluespec; -*-
// The host's zero-copy slot protocol (helixlt-bsp host::dsp: LinkShared, LinkIsr::service,
// LinkMain::process with rx_next, catch_up, tx_window and the live-slot checks). This model
// replaces rxpick.qnt, the model of the former ping-pong buffer choice (RxPick, removed).
//
// The GPDMA runs two circular lists over N frame slots each, in lock step (one SSP clock):
// receive frame f is written into slot f mod N, transmit slot t mod N is read while frame t
// goes out. `d` counts completed frames: the DMA is now on slot d mod N in both rings.
//
// The interrupt side (service) publishes the counts `done` / `sent` at arbitrary times. The
// counts are exact only while they are less than one lap behind, so the DMA may not run a lap
// ahead of the last service (the code's assumption, catch_up's doc). The main side (process)
// may come late by any amount: it reads the live DMA slot, corrects the published counts with
// it (catch_up), parses one received frame in place (the frame and the one before it: the DSP
// frame offset spans two slots) and refills transmit slots.
//
// A process step is atomic here. That is sound if a parse takes less than one frame time:
// invariant `margin` shows that the DMA is then at least one whole frame away from both slots
// read. A DMA that overtakes a stalled parse anyway makes the CRC fail (not modelled).
//
// Invariants (the same as the Kani proofs proof_slot_windows_4 / _6 / _8, here over whole runs):
// rxIntact (both slots parsed hold the complete frames k and k - 1), margin, inOrder (each
// frame parsed at most once, in order), accounted (every frame up to `read` was parsed or
// counted as skipped), txSafe (no write to the slot the DMA reads, or to the next one).
module slots {
  const N: int          // slots per ring (the code: RX = TX = 8; at least 4)
  const HORIZON: int    // frames modelled
  const LIVE: bool      // the code: counts corrected by the live slot, live-slot checks

  var d: int                // frames completed by the DMA (it is on slot d mod N)
  var done: int             // published receive count (LinkShared::rx_done)
  var sent: int             // published transmit count (LinkShared::tx_sent)
  var rx: int -> int        // frame each receive slot holds (-1 none, -2 being written)
  var tx: int -> int        // transmit count each slot holds
  var read: int             // LinkMain::next_read
  var written: int          // LinkMain::tx_written
  var last: int             // last frame parsed (-1 none)
  var parsed: int           // frames parsed
  var skipped: int          // frames counted as skipped (rx_ring_full)
  var badRead: bool         // a parse used a slot that did not hold its complete frame
  var badMargin: bool       // a parse was less than one frame away from the DMA
  var badOrder: bool        // a frame parsed twice or out of order
  var badWrite: bool        // a transmit write hit the slot the DMA reads or the next one

  // ---- the code's helpers (host::dsp)
  pure def catchUp(count: int, live: int): int = count + (live + N - count % N) % N
  pure def txWindow(s: int): (int, int) = (s + 2, s + N)
  pure def maxOf(a: int, b: int): int = if (a > b) a else b
  // rx_next: (frame, skipped), or (-1, 0) for none
  pure def rxNext(nx: int, dn: int): (int, int) = {
    val oldest = maxOf(0, dn - (N - 2))
    if (nx >= dn) (-1, 0)
    else if (nx < oldest) (oldest, oldest - nx)
    else (nx, 0)
  }

  action init = all {
    d' = 0, done' = 0, sent' = 0,
    rx' = 0.to(N - 1).mapBy(s => if (s == 0) -2 else -1),
    // arm: the first N transmit frames are prepared (counts 0 .. N - 1), tx_written = N
    tx' = 0.to(N - 1).mapBy(s => s),
    read' = 0, written' = N, last' = -1, parsed' = 0, skipped' = 0,
    badRead' = false, badMargin' = false, badOrder' = false, badWrite' = false,
  }

  // the DMA completes frame d and starts the next one in both rings
  action tick = all {
    d < HORIZON,
    d + 1 - done < N, d + 1 - sent < N,   // the interrupt side never misses a whole lap
    d' = d + 1,
    rx' = rx.set(d % N, d).set((d + 1) % N, -2),
    done' = done, sent' = sent, tx' = tx, read' = read, written' = written, last' = last,
    parsed' = parsed, skipped' = skipped, badRead' = badRead, badMargin' = badMargin,
    badOrder' = badOrder, badWrite' = badWrite,
  }

  // LinkIsr::service: publish the counts from the DMA positions
  action service = all {
    done' = d, sent' = d,
    d' = d, rx' = rx, tx' = tx, read' = read, written' = written, last' = last,
    parsed' = parsed, skipped' = skipped, badRead' = badRead, badMargin' = badMargin,
    badOrder' = badOrder, badWrite' = badWrite,
  }

  // LinkMain::process: transmit top-up, then one received frame
  action process = {
    val live = d % N
    // top_up_tx: lower bound from the live slot, upper bound from the published count
    val lo = if (LIVE) txWindow(catchUp(sent, live))._1 else txWindow(sent)._1
    val hi = txWindow(sent)._2
    val w0 = maxOf(written, lo)
    // the loop over the window (at most N slots); stops at the DMA's slot or the next one
    val r = range(0, N).foldl((w0, tx, false, false), (acc, i) => {
      val w = acc._1
      val k = w % N
      val guard = LIVE and (k == live or k == (live + 1) % N)
      if (acc._3 or w >= hi or guard) (acc._1, acc._2, true, acc._4)
      else (w + 1, acc._2.set(k, w), false,
            acc._4 or k == live or k == (live + 1) % N)
    })
    // rx_next on the (corrected) count, then the live-slot check
    val dn = if (LIVE) catchUp(done, live) else done
    val pick = rxNext(read, dn)
    val k = pick._1
    val overtaken = LIVE and k >= 0 and (live == k % N or (k > 0 and live == (k - 1) % N))
    val use = k >= 0 and not(overtaken)
    all {
      written' = r._1, tx' = r._2,
      badWrite' = (badWrite or r._4),
      read' = if (k >= 0) k + 1 else read,
      skipped' = skipped + (if (k < 0) 0 else if (overtaken) pick._2 + 1 else pick._2),
      parsed' = if (use) parsed + 1 else parsed,
      last' = if (use) k else last,
      badRead' = (badRead or (use and not(rx.get(k % N) == k and
                                          (k == 0 or rx.get((k - 1) % N) == k - 1)))),
      // the DMA next writes slot (k - 1) mod N after N - (d - k + 1) frames: at least one
      badMargin' = (badMargin or (use and d - k + 1 > N - 1)),
      badOrder' = (badOrder or (use and k <= last)),
      d' = d, done' = done, sent' = sent, rx' = rx,
    }
  }

  action step = any { tick, service, process }

  val rxIntact = not(badRead)
  val margin = not(badMargin)
  val inOrder = not(badOrder)
  val accounted = parsed + skipped == read
  val txSafe = not(badWrite)
  val safety = rxIntact and margin and inOrder and accounted and txSafe
}

// the code: N = 4 (the smallest ring the code allows) and the default 8
module slotsCode4 {
  import slots(N = 4, HORIZON = 14, LIVE = true).*
}
module slotsCode8 {
  import slots(N = 8, HORIZON = 22, LIVE = true).*
}
// the first draft of the zero-copy rings: published counts only, no live correction and no
// live-slot checks. A late service lets the main side parse a slot the DMA is writing and
// refill the slot being sent (the bug the interleaving test found).
module slotsStale {
  import slots(N = 4, HORIZON = 14, LIVE = false).*
}
