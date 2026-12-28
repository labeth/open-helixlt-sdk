# Formal verification

The SDK's critical protocols are specified in [Quint](https://github.com/informalsystems/quint)
(Apache-2.0) under `formal/` and checked on every push (`.github/workflows/formal.yml`, called from `ci.yml`). The
specifications come from our own documents and code (docs/link-protocol.md, open-helixlt spec 08
§7, crates/hxupdate, crates/helixlt-bsp), never from the behaviour of other firmware.

## Running

    formal/tools/setup.sh        # once: Quint (npm ci), Apalache and the Quint evaluator
    formal/check.sh              # what CI runs on every push (a few minutes)
    formal/check.sh full         # nightly: more traces, Apalache, exhaustive OHL instances

Requirements: Node.js ≥ 20 with npm, Java ≥ 17 (Apalache and TLC), curl. Nothing is installed
globally. The tools go to `formal/node_modules` and `formal/.quint` (`QUINT_HOME`; both
git-ignored).

JVM heaps are limited to 2 GB: `check.sh` sets `JVM_ARGS=-Xmx2G` (read by Apalache's launcher)
and passes `formal/tools/tlc.json` (`maxHeap`, `workers`) to every TLC run; set `JVM_ARGS` or
`TLC_CONFIG` to override. A model that needs more is made smaller (fewer slots, a shorter
horizon), not given more heap.

| tool | version | pinned in |
|---|---|---|
| Quint | 0.34.0 | `formal/package.json`, `formal/package-lock.json` (exact) |
| Apalache (`quint verify`, also provides TLC) | 0.62.4 | `formal/tools/versions.env`, SHA-256 checked |
| Quint Rust evaluator (`quint run`, `quint test`) | v0.8.0 | `formal/tools/versions.env`, SHA-256 checked |

Apalache uses the Z3 bundled in its jar (4.14.1 for Apalache 0.62.4, extracted and loaded by
its own loader; the system's libz3 is not used). `check.sh full` first runs
`formal/tools/z3sanity.qnt`, 32-bit wrap-around arithmetic whose violation the solver must find,
and Apalache results count only if that passes. TLC and the simulator use no SMT solver. Most
results here come from TLC and simulation; Apalache is used only for the bounded run in
`full`.

`setup.sh` downloads the two binaries itself and checks their hashes, so Quint never fetches
anything unverified at run time. To bump Quint, update `package.json`, run `npm install`, and
take the new default Apalache and evaluator versions from
`node_modules/@informalsystems/quint/dist/src/apalache.js` and `rust/binaryManager.js`. Then
download both, record their SHA-256 in `versions.env` and run `check.sh full`.

Single commands, from `formal/` with `QUINT_HOME=$PWD/.quint`:

    npx quint typecheck ohl/ohl.qnt
    npx quint test --main ohlDraft4Regressions ohl/ohl_regressions.qnt
    npx quint run --main ohlFixed --invariant safety --max-samples 20000 --max-steps 100 ohl/ohl.qnt
    npx quint verify --main ohlFixed --invariant safety --max-steps 8 ohl/ohl.qnt          # Apalache
    npx quint verify --backend tlc --main updateCode --temporal completesFair update/update.qnt
    npx quint run --main ohlFixed --max-steps 60 --mbt --out-itf trace.itf.json ohl/ohl.qnt
    python3 tools/itf-summary.py trace.itf.json      # one line per state

## Specifications

### `formal/ohl/ohl.qnt`: the OHL host ↔ DSP link (docs/link-protocol.md)

The model covers two endpoints with the rules of `ohl::Endpoint` / `ohl.c`. Each side transmits
from a ring of DMA buffers that is refilled in order (ohl_dma.c, host::dsp::Link). Frames can be
lost (CRC failure, a half-word slip, a late poll), up to MAXLOSS in a row. A buffer that was not
refilled in time goes out again with its older count. This is how the real link duplicates and
reorders frames. The model also covers restarts on request, a DSP that hangs or faults, a host
whose main loop stands still, the host watchdog and the reboot.

| property | meaning |
|---|---|
| `inOrderNoDup` | the applications receive messages in order, without duplicates |
| `ackedImpliesDelivered` | a message the sender saw acknowledged was accepted by the receiver (nothing lost silently) |
| `noSpuriousReset` | the host never adopts an epoch (the DSP never starts a restart); the DSP adopts at most one per host restart |
| `creditsBounded` | outstanding frames within RETAIN, windows within the maximum, inboxes within capacity |
| `watchdogSound` | the watchdog fires only for a DSP that stopped |
| `watchdogDetects` | after the DSP stops, at most its ring's frames count as fresh, so the watchdog fires DEAD later |
| `noDeadlock` | time can always pass |
| `progressFair`, `watchdogFiresFair` (temporal) | under fairness everything is acknowledged; a stopped DSP is rebooted |

Instances: `ohlFixed` = the current rules (draft 5). `ohlDraft4` = before the stale-buffer fix:
it must violate `watchdogDetects` and `noSpuriousReset`. `ohlFixedOldRestart` = the fix with the
old "any restart frame resets" rule: it must violate `ackedImpliesDelivered`. The two
`ohlFixedSmall*` instances are small: the watchdog one is checked exhaustively by TLC; the
delivery one does not finish in 90 min and is covered by simulation. `ohlKeep8` has eight frames on
their way (`Endpoint`'s `KEEP`) and the code's other constants. Nothing is proven for it: it is
simulated in random traces of 300 steps, which reach a full window and a repeat within one
(`neverFull` and `neverRepeated` must be violated). `ohlPause` has a host that stands still
again and again, each time for a little longer than DEAD; it is simulated in traces of 300 steps, and
`ohlPauseCounts`, in which the watchdog counts that time, must violate `watchdogSound`.
The other instances have no pause. Half the count range without a fresh frame
(docs/link-protocol.md §5) is not modelled. Sequence numbers have no end in the model; the
wrap at 256 is tested in ohl.rs. `ohl_regressions.qnt` replays the counterexamples
that were found as deterministic runs.

### `formal/ohl/silence.qnt`: the host's watchdog alone (`silence.rs`)

One step is one call of `process`, after a gap of 0 to 1000 ms (nine values, chosen around the
limits); the watchdog judges, then a frame is read. The constants are the code's, and TLC checks all
states. `sound`: a DSP that runs is never given up, also when two calls in a row find no frame.
`inTime`: after the last new count the host gives up at the ninth call at the latest that comes 20 ms
or more after the one before it. `inTimeStopped`: after the DSP stopped there is a fixed number of such
calls (50), whatever is lost. Two earlier rules must violate `sound`: `silenceFull` counts a pause at
once, and `silenceHasty` after one call that finds nothing.

### `formal/ohl/slots.qnt`: the host's zero-copy slot protocol (host::dsp)

The GPDMA writes receive frame f into slot f mod N and reads transmit slot t mod N, in lock
step. The interrupt side publishes the counts at any time, but never a whole lap late. The main
side may come late by any amount: it corrects the counts with the live DMA slot (`catch_up`),
picks a frame with `rx_next`, checks the live slot, parses the frame and the one before it in
place, and refills transmit slots in `tx_window` (stopping at the slot the DMA reads or the
next one).

| property | meaning |
|---|---|
| `rxIntact` | both slots parsed hold their complete frames (k and k − 1) |
| `margin` | at a parse the DMA is at least one whole frame away from both slots |
| `inOrder` | each frame is parsed at most once, in order |
| `accounted` | every frame up to `next_read` was parsed or counted in `rx_ring_full` |
| `txSafe` | no transmit write to the slot the DMA reads or to the next one |

Instances: `slotsCode4` (the code with N = 4, exhaustive TLC), `slotsCode8` (N = 8, the
default; random simulation), `slotsStale` (the first zero-copy draft: published counts only,
no live correction or checks; it violates `rxIntact`, `margin` and `txSafe`). The per-step
index arithmetic is also proved by Kani for all counts, also where they go round (`proof_slot_windows_4` / `_6` / `_8` in
host/dsp.rs), and `slot_protocol_interleavings` tests the code itself. This model replaces
`rxpick.qnt`, which modelled the former ping-pong buffer choice (`RxPick`, removed with the
zero-copy link).

### `formal/update/update.qnt`: update service, update flow, power cuts (spec 08 §7)

The unit is a pure function `handle(unit, request)` of §7.4. It is driven either by the hxupdate
client (write order, cmd 4 before select and after finish, retries) or by an arbitrary host that
sends any request at any time. Power cuts can happen at any instant, followed by a start with or
without FS 6 + 12. USB disconnects leave the unit active. The loader policy is a parameter.

| property | meaning |
|---|---|
| `updateModeReachable` | at every instant a host copy starts, so after a cut the unit reaches normal or update mode |
| `hostCopyValid` | the twin rule keeps one host copy with a valid header |
| `completedAllValid` | a completed update leaves every partition valid with the new version and the unit starts normally |
| `orderRules` | the client follows §7.6 and never sends a request that ends its session |
| `completesFair` (temporal) | with finitely many cuts, a user who keeps running hxupdate completes |

Instances: `updateCode` (hxupdate; all pass, exhaustive). `updateNoInvalidFirst` (without the
"invalid copy first" rule the update never completes). `updateRecord0Only` (the pessimistic
loader reading bricks the unit on a cut inside record 0). `updateUnit` (our firmware's unit
against any host, which takes an open only directly after an accepted select and checks the twin
rule again; its `run` tests repair two bad host copies). `updateUnitSpecText` (§7.4 as written: an
arbitrary host can invalidate both host copies). `updateUnitNoTwinRule`. `updateTests` pins single
requests that no property shows: an accepted select closes an open partition, and an open without a
select changes nothing.

### `formal/update/gate.qnt`: the device-write gate (hxupdate gate.rs)

Only exact, 0-late, non-sim-fast firmware-simulator runs qualify, together with brick-free
sweeps. `gateTests` pins the rule's corner cases.

## Specifications in the other repositories

The same tooling (copied `formal/tools/`, own `formal/check.sh` and workflow):
open-helixlt-firmware `formal/engine/looper.qnt` and `tempo.qnt` (the looper, the transport
and its sync correction; docs/formal-verification.md there), and open-helixlt-sim
`formal/cosim/cosim.qnt` (the co-simulation scheduler with `--exact`). The firmware's update
service is replayed against this repository's `update.qnt`
(open-helixlt-firmware host/crates/ohfw-update/tests/quint_replay.rs).

## Results and run times

On the development machine, under heavy load from other builds; `check.sh` prints the time of
each step.

| check | result | time |
|---|---|---|
| `check.sh ci` | all pass | 15–20 min (ci level) |
| update model, exhaustive TLC: `updateCode` safety and liveness, `updateDataOnly` | pass, 11 272 / 2 197 states | 1–2 min each |
| `updateUnit` (our firmware's unit against any host), exhaustive TLC | pass, 193 928 states | 6.5 min (`full`) |
| OHL `ohlFixedSmallWatchdog`, exhaustive TLC | pass, 2.67 M states | 13 min (`full`) |
| OHL `ohlFixedSmallData`, exhaustive TLC | no violation in 8.8 M states, not finished | stopped after 90 min |
| OHL `ohlFixed`, random simulation | pass, 2 000 × 60 (ci), 20 000 × 100 (full) | 1–2 min (ci) |
| slot protocol `slotsCode4`, exhaustive TLC (2 GB heap) | pass | about 1 min |
| trace replay `crates/helixlt-bsp/tests/ohl_replay.rs` | 7 traces, about 1 100 steps | 1 s |

What the specifications found (all confirmed on the code, all fixed or recorded):

- OHL: a stopped DSP kept the host watchdog quiet (its DMA ring resends older counts, which
  were not repeats), and a stale old-epoch buffer made the host adopt the old epoch (reset,
  queued data dropped, a duplicate delivery after epoch reuse). Fixed in draft 5.
- Spec 08 §7.4 as written lets an arbitrary host zero both host copies (open does not re-check
  the twin rule; an open without a select acts on record 0). Spec §7.8 corrected; our firmware
  re-checks at open.
- OHL: the host took a live DSP for a dead one after its own main loop had stood still for longer
  than DEAD_MS. Not found here, as the model had no such host, but in the simulator with a whole
  unit; the model has one since, and shows the fault under the old rule.
- hxupdate's write gate accepted a firmware sweep with any positive cut count. Fixed: the
  sweep must cover the planned cuts.

## Adding a specification

1. Put it under `formal/<area>/<name>.qnt`. The header comment cites the documents and code it
   models and lists its abstractions. Keep one parameterised module and small instance modules
   (`module fooCode { import foo(N = 2, ...).* }`). Variants that reproduce an earlier or a
   rejected rule are constants, so that a known bug stays a counterexample.
2. Write the properties as `val` invariants and `temporal` properties. For liveness, state the
   fairness explicitly (`weakFair(action, vars)`). Prefer a bounded-response invariant with a
   ghost counter where you can: it works with every backend.
3. Give nondeterministic actions a parameterised form (`action tickWith(lost: bool): bool`), so
   that `tools/itf2run.py` can turn a counterexample into a deterministic regression run.
4. Add the steps to `formal/check.sh`: `pass` for properties that must hold, `fail` for
   variants that must produce a counterexample. Keep the `ci` level to a few minutes and put
   long checks under `full`.
5. Record each property as a verification item in `model/` (method: formal verification with
   Quint), linked to the requirements it covers.

## Trace replay (model-based testing)

`quint run --mbt --out-itf` writes the action taken and the nondeterministic choices of every
step. Replay tests drive the real implementation along such traces and compare its state with
the model's state at every step. Example: `crates/helixlt-bsp/tests/ohl_replay.rs` drives
`ohl::Endpoint` through `Endpoint::state()`.

## Limits

The models are abstractions. Frames are records (marker, CRC and the 16-bit word search are
abstracted to "lost"). Sequence numbers do not wrap within a bounded run (8 bits in the code).
Counts wrap modulo a small CM. Time is counted in frame ticks with small constants whose ratios
follow §7. The update content is a chunk count, and the USB stream is lossless. A result holds
for the modelled instance sizes: simulation and Apalache search are bounded, and TLC is
exhaustive only for the small instances.
