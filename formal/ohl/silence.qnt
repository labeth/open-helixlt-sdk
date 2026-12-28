// The host's watchdog alone: `silence.rs` and its use in LinkMain::process, in milliseconds with the
// constants of the code, small enough for a complete check. A step is one call of `process`, any time
// after the last one: the watchdog judges, then one frame is read. What ohl.qnt says in frames and
// counts is one bit here: the frame carries a new count or not. The start of a link is not modelled.
module silence {
  const KEEPALIVE: int   // a longer gap between two calls is a pause of the host; the DSP's own promise
  const DEAD: int        // silence after which the host gives up
  const CALLS: int       // calls after a pause that must find nothing new before it counts
  const RING: int        // frames in the DSP's ring, which its DMA goes on sending when it has stopped
  const MAXLOSS: int     // calls in a row that find no frame of a live DSP
  const GAPS: Set[int]   // gaps between two calls
  const FULL: bool       // the first rule: a pause counts at once

  var silent: int        // Silence::silent_us
  var pause: int         // Silence::unproven: its length, 0: none; up to DEAD + 1, which is enough
  var since: int         // time from the first call after the pause to the last one, up to KEEPALIVE
  var calls: int         // calls after the pause, up to CALLS
  var heard: bool        // the last call read a new count
  var gaveUp: bool
  var stopped: bool      // the DSP
  var unread: int        // new counts that a stopped DSP's ring still holds
  var age: int           // time since the last new count was read, up to KEEPALIVE + 1
  var lost: int
  // ghosts: calls with a gap of KEEPALIVE or more, since the last new count and since the stop
  var slow: int
  var slowStopped: int
  var wrong: bool        // the host gave up a live DSP

  pure def least(a: int, b: int): int = if (a < b) a else b

  action init = all {
    silent' = 0, pause' = 0, since' = 0, calls' = 0, heard' = false, gaveUp' = false,
    stopped' = false, unread' = RING, age' = 0, lost' = 0, slow' = 0, slowStopped' = 0,
    wrong' = false,
  }

  // The DSP may have stopped (`stops`) at any moment since the last call; `finds`: the call reads a
  // new count.
  action callWith(gap: int, stops: bool, finds: bool): bool = all {
    not(gaveUp),
    val dead = stopped or stops
    // what is open and counted after the last call, whose frame is judged now
    val proven = pause > 0 and since >= KEEPALIVE and calls >= CALLS
    val counted = if (heard) 0 else if (proven) silent + pause else silent
    val open = if (heard or proven) 0 else pause
    val opens = open == 0 and gap > KEEPALIVE and not(FULL)
    val now = if (open > 0 or opens) counted else counted + gap
    val over = now > DEAD
    val old = least(age + gap, KEEPALIVE + 1)
    val isSlow = if (gap >= KEEPALIVE) 1 else 0
    all {
      // A live DSP has a new count after KEEPALIVE, unless the frame is lost; a stopped one has
      // what is left in its ring.
      if (dead) not(finds) or unread > 0
      else finds or old <= KEEPALIVE or lost < MAXLOSS,
      silent' = now,
      pause' = if (open > 0 or opens) least(open + gap, DEAD + 1) else 0,
      since' = if (open > 0) least(since + gap, KEEPALIVE) else 0,
      calls' = if (open > 0) least(calls + 1, CALLS) else if (opens) 1 else 0,
      gaveUp' = over,
      wrong' = (over and not(dead)),
      stopped' = dead,
      heard' = finds,
      unread' = if (dead and finds) unread - 1 else unread,
      age' = if (finds) 0 else old,
      lost' = if (dead or finds or old <= KEEPALIVE) 0 else lost + 1,
      slow' = if (heard) isSlow else slow + isSlow,
      slowStopped' = if (dead) slowStopped + isSlow else 0,
    },
  }

  action step = {
    nondet gap = GAPS.oneOf()
    nondet stops = Set(false, true).oneOf()
    nondet finds = Set(false, true).oneOf()
    callWith(gap, stops, finds)
  }

  // Slow calls that a silence can take: each counts a keepalive interval, and then come those of a
  // pause that is not proven yet, the first of which opens it, and the one that gives up.
  pure val MOST = DEAD / KEEPALIVE + CALLS + 1

  // The host never gives up a DSP that runs.
  val sound = not(wrong)
  // After the last new count: what is counted stays within DEAD until the host gives up, and no more
  // slow calls than this.
  val inTime = (gaveUp or silent <= DEAD) and slow <= MOST
  // After the stop, whatever is lost and however long the gaps are: no more slow calls than this.
  val inTimeStopped = slowStopped <= (RING + 1) * (MOST + 1)
  val safety = sound and inTime and inTimeStopped

  // Must be violated: a stopped DSP is found.
  val neverFound = not(gaveUp)
}
module silenceCode {
  import silence(KEEPALIVE = 20, DEAD = 100, CALLS = 3, RING = 4, MAXLOSS = 2,
                 GAPS = Set(0, 1, 7, 19, 20, 21, 101, 240, 1000), FULL = false).*
}
// The first rule, by which a pause counts at once: must violate `sound`.
module silenceFull {
  import silence(KEEPALIVE = 20, DEAD = 100, CALLS = 3, RING = 4, MAXLOSS = 2,
                 GAPS = Set(0, 1, 7, 19, 20, 21, 101, 240, 1000), FULL = true).*
}
// One call after a pause is not enough when frames are lost: must violate `sound`.
module silenceHasty {
  import silence(KEEPALIVE = 20, DEAD = 100, CALLS = 1, RING = 4, MAXLOSS = 2,
                 GAPS = Set(0, 1, 7, 19, 20, 21, 101, 240, 1000), FULL = false).*
}
