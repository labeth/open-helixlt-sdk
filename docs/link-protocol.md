# OHL: the open-helixlt host ↔ DSP link protocol (draft 5)

Our own protocol for the run-time SPI link between the host controller and each DSP, written for
the requirements of spec 03 §4 (open-helixlt). It does not reproduce any other firmware's
protocol. Implementations: `helixlt-bsp::ohl` (host side, Rust) and `templates/dsp/ohl/` (DSP
side, C), shared by the SDK templates and open-helixlt-firmware.

## 1. Transport (hardware, spec 03 §2)

- One SPI link per DSP; the host is master, 16-bit frames, mode 3, chip select held low after
  boot, clocked continuously in both directions by DMA.
- The DSP side uses 32-bit SPI words: the SPI port receives by chained DMA into a ring of
  frames, the SPIB port (routed by SRU2 to the same pins) transmits by chained DMA from a ring
  of at least two (recommended four) frame buffers, refilled in chain order. A chained SPI DMA
  takes its first block from the II/IM/C registers and CP points to the second TCB; a chain
  pointer holds the address of the next TCB's II word (HWR 3-35, 16-26, Table 3-14). The
  index registers (IISPI, IISPIB) hold only the low 19 address bits: compare progress against
  buffer addresses masked to 19 bits.
- A 32-bit link word is sent host → DSP as bits 15..0 then 31..16 (the host's 16-bit SSP takes
  a little-endian buffer), and DSP → host as bits 31..16 then 15..0 (the DSP's MSB-first 32-bit
  word). Each receiver restores word order.
- Neither side's frame boundaries are aligned to the other's buffers: frames are found by
  content (marker + CRC), at 16-bit granularity on both sides. The host searches its 16-bit
  stream at every offset. The DSP's port may have been enabled between the two halves of a host
  word, so each received 32-bit word can straddle two link words; the DSP receiver looks for the
  marker at both 16-bit phases and follows the one it found (`ohl_rx_push`). The SPI and SPIB
  ports need not share a word boundary, so neither side shifts what it sends.

## 2. Frame

A frame is **256 32-bit words** (1 KiB: one DMA buffer on each side; ≈ 400 µs at 20.4 MHz).

| word | field |
|---|---|
| 0 | marker `0x4F484C31` ("OHL1") |
| 1 | header: bits 31..28 `kind`, 27..24 `epoch`, 23..16 `seq`, 15..8 `ack`, 7..0 `window` |
| 2 | bits 31..16 `count` (frame counter), 15..0 `len` (payload words, ≤ 251) |
| 3 .. 3+len−1 | payload (§4) |
| 3+len .. 254 | unused, any value |
| 255 | CRC-32 (zlib/IEEE, reflected 0xEDB88320, init/xorout 0xFFFFFFFF) of words 0 .. 2+len, each word as 4 little-endian bytes |

A frame is **valid** when word 0 is the marker, `len` ≤ 251 and word 255 equals the CRC. Only
the used words are covered, so an idle frame costs a 3-word CRC.

`kind`: 0 data (payload may be empty), 1 fault (DSP → host, §5), 2 restart (§5), others
reserved (ignore the frame).

## 3. Reliability and flow control (spec 03 §4 requirements 1 and 2)

Each side keeps, per direction, 8-bit counters (all arithmetic mod 256, differences as i8):

| state | meaning |
|---|---|
| `tx_count` | frames sent (every frame, idle or not); sent in `count` (16-bit) |
| `next_seq` | seq of the next new payload frame (starts at 1) |
| `acked` | highest seq the peer acknowledged |
| `rx_seq` | highest in-order payload seq accepted from the peer (starts at 0) |
| `free` | receive slots free for payload frames (window advertised) |

- **Lost or corrupted frames (req. 1).** An invalid frame is dropped and counted. A gap in
  `count` between two valid frames counts lost frames (physical layer). A valid frame whose
  `count` is not ahead of the last accepted one (`count − last − 1` mod 2^16 ≥ 0x8000, i.e. equal
  or older) is a transmit buffer sent again because it was not refilled in time; with a ring of
  N buffers it can be up to N − 1 frames old. It is ignored entirely: not fresh, not lost, no
  epoch handling. `tx_count` is never reset, so counts only move forward on each side; a side
  forgets the peer's last count when it restarts. Payload frames carry
  `seq`; a receiver accepts a payload frame only when `seq == rx_seq + 1`, then sets
  `rx_seq = seq`. Anything else is ignored (duplicate or out of order) and the receiver keeps
  acknowledging `rx_seq`.
- **Acknowledgement.** Every frame carries `ack = rx_seq` and `window` = the number of further
  payload **frames** the receiver can take now (its free receive slots, capped by a configured
  maximum, e.g. 8).
- **Flow control (req. 2).** A sender may send new payload frame `s` only while
  `s − acked ≤ window_peer` (the peer has room) and while it has a retransmit slot. A window of
  0 stops new payload; retransmission of outstanding frames continues. An idle
  frame (`len = 0`, `kind = 0`) carries `seq = next_seq − 1` and is never accepted as payload.
- **Retransmission.** The sender keeps every unacknowledged payload frame (at most `RETAIN`,
  default 4). When more than `RETX_FRAMES` (default 16) frames have been received from the peer
  without `acked` advancing while frames are outstanding, it sends them again from `acked + 1` (go-back-N), unchanged except for the
  current `ack`, `window`, `count` and CRC.
- **Ordering.** Payload frames are delivered in order, exactly once.

## 4. Messages

The payload words of accepted frames, in order, form a message stream in each direction.

| word | field |
|---|---|
| 0 | bits 31..16 `type`, 15..0 `words` = payload words of this message |
| 1 .. words | payload |

A message may continue across frames; at most `MAX_MESSAGE` = 1024 payload words. `type` 0 is
padding (skip `words`). Bit 15 of `type` is set for DSP → host messages.

A receiver never waits for a message without limit. The stream is **broken** when the next message

- is longer than `MAX_MESSAGE`, or than the receive ring less one frame (251 words): beyond that the
  window may close before the message is whole, and it would never arrive;
- is not whole `MESSAGE_FRAMES` = 1024 valid frames after its first word came (≈ 0.4 s). The time
  of a message runs only while it is the next one, so the firmware may take its messages late: while
  it is not whole, the window is open for at least one frame. A healthy link stays far below the
  limit: with half of all frames lost, the longest message needed 428 frames at most.

Nothing after such a message can be found again. The host holds the DSP in reset and reports
`Event::NeedsBoot`, as for a silent DSP (§5). The DSP answers with fault frames, code
`OHL_FAULT_STREAM`, until the host restarts the link.

| types | use |
|---|---|
| 0x0000–0x00FF, 0x8000–0x80FF | SDK and link: 0x8001 hello {version}, 0x0002 echo request / 0x8002 echo reply, 0x0003 / 0x8003 bulk resource data, 0x8004 fault detail |
| 0x0100–0x01FF, 0x8100–0x81FF | open-helixlt-firmware engine protocol (its docs/dsp-protocol.md) |
| 0x0200–0x7FFF, 0x8200–0xFFFF | firmware-defined |

## 5. Faults and recovery (spec 03 §4 requirement 3)

- A DSP that detects a fatal error writes `kind = 1` frames into all its transmit buffers
  (payload {code, pc, detail…}; usable from an exception handler with interrupts off, since the
  DMA keeps sending them) and drives its ready line high (spec 03 §2).
- **Restart handshake.** The initiator picks a new `epoch` (1–15, never 0, the epoch of a
  freshly started endpoint) and sends `kind = 2` frames with it until it receives a valid frame
  of that epoch; it ignores frames of other epochs meanwhile. Only the host initiates; it
  never adopts another epoch (frames of other epochs can only be stale DSP buffers and are
  ignored). The DSP, on any valid fresh frame with an `epoch` different from its own, adopts the
  epoch, resets its counters (`next_seq = 1`,
  `rx_seq = 0`, `acked = 0`), drops queued data and answers with ordinary frames of the new
  epoch. Further `kind = 2` frames of the epoch it already adopted change nothing (the
  initiator has not yet seen the answer; resetting again would reuse sequence numbers). Data
  then resumes.
- **Keepalive.** Each side sends a frame with a new `count` whenever the link is clocked; with
  nothing to send it is an idle frame. A DSP must refresh its transmit frames at least every
  `KEEPALIVE` = 20 ms even while busy (long set-up work is split or done between refills).
- **Host watchdog.** The watchdog follows fresh frames (count ahead of the last), not frame
  validity (a DSP whose
  code has stopped keeps sending its last valid frames by DMA): if no valid frame with a new
  `count` arrives for `DEAD_MS` (a parameter; default 100 ms at 20.4 MHz) as the host counts it
  (below), the host holds the DSP in reset and reports that it needs booting (spec 03
  §3.3; `Event::NeedsBoot`). A fault frame is reported (`Event::Fault`) and a high ready line
  can be read by the caller (`helixlt-bsp` does not watch it); in both cases the caller holds
  the DSP (`dsp::hold`) and boots it; after the boot it restarts the link with a new epoch. The watchdog is
  armed only after the first valid frame following start; until then a separate boot timeout
  applies (default 1 s). No power cycle is needed.
  While the host's main loop stands still it reads no frames. A gap of more than `KEEPALIVE` between
  two calls of `process` therefore counts in full, but only when three calls after it have read the
  link and found nothing fresh, the last of them `KEEPALIVE` or more after the first; so two damaged
  frames in a row are forgiven. During the start of a link such a gap counts as `KEEPALIVE` at most.
  With close calls a dead DSP is found `DEAD_MS` after its last new `count`. With a pause of `DEAD_MS`
  or more before every pass of the main loop it is found two passes after the last fresh frame was
  read if a pass has three calls, and four passes after it if a pass has one.
  The DMA of a stopped DSP still sends the frames of its ring, each of which is new once: with a ring
  of 4 and passes of 100 ms that makes three passes, or seven with one call a pass, if no frame is
  lost. If no fresh
  frame is read for more than 32 767 frames (≈ 13 s), `count` has gone half its range on, looks like
  an old one, and a live DSP may be booted again. One pause cannot last that long in a firmware whose
  main loop feeds the chip's watchdog: the one of open-helixlt-firmware resets the host after 4 s.

## 6. Independence (spec 03 §4 requirement 4)

The host boots its own DSP code (from its own package record 2) and speaks only this
protocol; it never relies on the protocol of DSP code from another update package.

## 7. Parameters

| name | value | note |
|---|---|---|
| frame | 256 words | one DMA buffer |
| max payload | 251 words | |
| RETAIN | 4 frames | sender's retransmit buffer, 1008 bytes a frame; the host's may be 1, 2, 4, 8 or 16 (`KEEP` of `Endpoint`) |
| window | receiver's free slots (DSP: ring of ≥ 4 frames) | |
| RETX_FRAMES | 16 frames | ≈ 6.4 ms at 20.4 MHz |
| KEEPALIVE | 20 ms | longest gap between new DSP `count`s, also while busy |
| DEAD_MS | 100 ms | host watchdog on `count` progress, ≥ 5 keepalive intervals, parameter; pauses of the host: section 5 |
| boot timeout | 1 s | until the first valid frame; a pause of the host counts as KEEPALIVE |
| MAX_MESSAGE | 1024 words | and at most the receiver's ring less one frame |
| MESSAGE_FRAMES | 1024 frames | ≈ 0.4 s at 20.4 MHz |
| DSP transmit buffers | ≥ 2, recommended 4 | |
| DSP receive ring | ≥ window frames, e.g. 16 | the DSP may count ring laps to detect overrun |
| CRC | table-driven, 4 lookups per word | no LPC43xx CRC engine |

### Host CPU cost (measured)

CRC-32 stays (decision 2026-11-28): full frames both ways occur only in bulk transfers
(presets, IRs, models), and its burst-error detection is worth more than a cheaper check.
The host SDK (`helixlt-bsp` `host::dsp`, zero-copy slots) costs, per link, at 204 MHz:

| step | cycles (max) | time | when |
|---|---|---|---|
| `LinkIsr::service` | 165 | 0.8 µs | every service pass |
| `LinkMain::process`, idle frame both ways | 1 280 | 6.3 µs | every 400 µs frame |
| `process` receiving a 240-word frame | 7 412 | 36 µs | per full frame received |
| building one 240-word transmit frame | ≈ 3 800 | ≈ 19 µs | per full frame sent |
| `process` with full frames both ways | 15 031 | 74 µs | bulk transfers |

The CRC is ≈ 28 cycles per word (4 table loads, ≈ 17 instructions on the Cortex-M4) and
dominates: a full frame each way costs ≈ 9 % of the M4 per direction at the 400 µs frame rate
(20.4 MHz), an idle link ≈ 1.6 %. Measured in the simulator with the `link-test` template
(feature `link-profile`, per-stage DWT maxima; `cargo xtask link-test --release`), so the
real M4 may differ slightly (wait states of the memories the tables and slots are in).
