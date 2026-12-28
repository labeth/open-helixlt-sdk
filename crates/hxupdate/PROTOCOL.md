# hxupdate: client notes on the update service

The protocol itself is specified in `open-helixlt` **spec 08 §7** (update service: §7.1
availability, §7.2 session, §7.3 encoding and states, §7.4 commands, §7.5 Fletcher, §7.6
ordering and twin rule, §7.7 limits, §7.8 device contract), with the frame header in §6.3 and
the record Fletcher fields in spec 01 §4/§6. What is not confirmed, the spec marks UNVERIFIED.

The update protocol was learnt by static analysis and in the simulator, and compared with USB recordings
of the maker's own program updating one unit. hxupdate has read from that unit and has once written the
maker's own, unchanged data records to it. It has never written a host firmware to a unit, and no
firmware of this project has run on one. One run on one unit proves nothing for others.

The values of some fields that the client may choose (the low byte of a request, unused descriptor
words) come from the maker's editor. This file records only what the client chooses and what it assumes
where the spec leaves a choice.

**This public version does not write to a real unit.** `update --device` is refused before anything
else, with every option, and the USB link gives no right to write (`WRITES_TO_A_UNIT` in
`crates/hxupdate/src/usb.rs`). The switch is there because this tool is not proven on real units, and
a failed update can make one unusable. Whoever changes the source can build it back; then the risk is
theirs. `inspect` and every simulator run work as described. What
this file says about writes to a unit is for a version with writing switched on.

## 1. Decisions (ADRs in the SDK model)

- **ADR-SDK-HXU-SEQUENCE**: open the stream → select service 3 (spec 08 §7.2) → cmd 1 (exact
  reply `01 04 04 04` required) → cmd 3 → cmd 2 → cmd 4 for every index (map and kinds must match
  spec 09 §2.1) → per record: cmd 5, cmd 6, chunks, cmd 9; for a host copy also cmd 4 before (stop if
  twin-refuse) and after (must report status 1 and the new version) → cmd 10. No cmd 13 unless asked for.
  This is the default for every target. `--sim-fast` (simulator runs only, refused for a
  device) skips the cmd 4 around host copies too, because the unit reads the whole
  partition for a cmd 4; it is logged (`sequence: sim-fast`) and recorded, and such runs never
  qualify a package for a unit.
  Chunk status handling per §7.4: checksum error → resend that chunk (up to 2 times); wrong
  number → the session is dead (no further requests); anything else → cmd 8 and stop. No
  automatic retry of a partition.
- **ADR-SDK-HXU-WRITE-ORDER**: data records (2–15) by index, then the host copies one at a
  time, each confirmed by cmd 4 before the other. Record 1 before record 0, except that a copy
  the unit reports invalid goes first (spec 08 §7.6). The rule was found necessary by the
  power-cut sweep: resuming after a cut inside record 0 must write record 0 first. A unit that
  runs the rescue image has another order (§4b).
- **ADR-SDK-HXU-NO-EMPTY-UPDATE**: an update that would write no record (only records 0/1 in the
  package, and those not to be sent) is refused before cmd 1, on every target. It never counts as a
  success, and no cmd 10 goes out for it. A run record names the records written (`records=`).
- **ADR-SDK-HXU-RESET-DISCONNECT**: a disconnect right after cmd 10 is the requested reset. Any
  other fault once cmd 10 has gone out whole (a bus error, no reply) ends with "end sent; the
  unit is resetting", not with a failed update; it is not logged as `update: complete`, so it is
  no evidence. A fault before that, or while cmd 10 is sent, is a failure.
- **ADR-SDK-HXU-FRESH-PORT**: a fresh host port per session (spec 08 §7.2).
- **ADR-SDK-UNIT-WRITE-GATE**: a device write needs, for the same archive SHA-256, a power-cut
  sweep over USB/IP against the reference unit, a complete update against the simulator running
  the unit's firmware, and a power-cut sweep against that simulator, plus the lints, the risk
  flag, a log file, a unit told by its USB identity (`src/usb.rs`) and a typed confirmation (`src/gate.rs`). Both firmware-simulator
  runs count only in the simulator's reference timing mode (`--exact`, read from the
  simulator's `timing mode:` log line via `--sim-log`) and with 0 late synchronous calls (its
  final `timing:` line, recorded by `hxupdate attest-timing` after the simulator ends).

### Device writes: before, during and after

- **Partitions the package leaves alone.** The unit starts normally only if all 16 partitions
  are valid at one version. A package that lacks records needs `--baseline` with the complete
  package the unit runs; on a device the client refuses it otherwise, before any command. After
  the cmd 4 queries, before the first select, each partition without a record must report
  status 1 and the baseline's version, else the client closes the stream and nothing is written.
  A baseline that would leave the unit with mixed versions is refused before the session. A
  damaged partition the package does write (an interrupted update) is no obstacle: it is
  repaired. A damaged one it does not write needs the full vendor package.
  Cmd 4 reports validity and the version word only. The client prints and logs what that leaves
  open: whether the contents equal the baseline's, and which version the panel itself runs (for
  partition 3 only the stored record's version is reported).
- **No long host work with the stream open** (`client::Prepared`). The unit drops a stream
  after about 4 s without an answer to its keep-alive probe. Hashes and chunks are computed before
  the device is opened, so nothing but sending happens between cmd 6 (which zeroes the
  partition's header) and cmd 9. The bytes on the wire are the same.
- **Stop requests** (`signals`). During a device write SIGINT, SIGTERM, SIGHUP and SIGQUIT only
  set a flag; Ctrl-Z is ignored (a suspended client loses the stream). The client reads the flag
  before cmd 2, between the cmd 4 queries, and between records. Before the first record it
  closes the stream, nothing written. Later it finishes the record in progress (cmd 9), closes
  the stream without cmd 10, and lists what is written and what is not. Reasons: from cmd 6 to
  cmd 9 the partition has no valid header, so every other way out (cmd 8, a close, ending the
  program) leaves it invalid; cmd 10 makes the unit do its end-of-update work and reset, which
  belongs to a complete update. The state left is that of a power cut before the next cmd 5 (or
  before cmd 10), which every cut plan covers. A unit that stops answering still ends the wait
  through the reply timeout. SIGKILL ends the client at once.
- **After cmd 10** the unit still writes its memory, resets and rebuilds its presets for several
  minutes: the client tells the user to keep the power on until the normal screen is back. Then the
  user looks at the display first, and then switches the unit off and on. Not an `inspect`: its
  session ends without an update, and a unit can then show "Update failed, please reboot and try
  again", which says nothing about the update before it (§2b).
- **Identity.** The first line of an update log is `client: hxupdate VERSION commit=COMMIT
  binary-sha256=SHA256 wire=DIGEST`. New run records end with `client=COMMIT/SHA256/DIGEST`,
  the client that ran the updates (a sweep's is the one its update logs name; one sweep, one
  client). DIGEST (`build.rs`) is the SHA-256 over every source that can change what the client
  sends: hxupdate and hxpkg without the files that only judge evidence and packages (gate,
  log-cut verifier, sweep driver, linter), their manifests and `Cargo.lock`. A device write
  counts only simulator evidence whose DIGEST is its own: runs of another client, or without
  one, do not count. The commit and the binary are recorded, not compared: a change of the
  gate alone gives another binary that sends the same bytes.
- **Cmd 10 only when asked for.** In update mode cmd 10 is a risk (§2a), and no reply proves normal
  operation (§2b). A device write therefore ends without it: the client closes the stream after the
  last record is verified and reports success, and the user switches the unit off and on. The unit
  may show that the update failed, since its session ended without cmd 10. The state is that of a
  power cut before cmd 10, which every cut plan covers. `--end-command` is the user's word that the
  unit shows its normal screen; cmd 10 is then sent, but not when the USB serial number is `1`. For
  every target it is withheld when a partition was invalid at the start, even if all are valid at
  the end.
- **The way back.** Before the question for the confirmation the client prints the command that
  recovers this very write: update mode with footswitches 6 and 12, the whole package (the baseline
  when the package lacks records), the baseline the unit ran before, the same known-sites file and
  options. The gate judges that recovery too and refuses the write when it would refuse the recovery.
- **What the unit runs.** A device write needs a complete `--baseline`, also for a whole package. A
  package that is its own baseline is equal to it whatever the unit holds, so the client compares
  with the unit: after the cmd 4 queries every valid partition must have the baseline's version, or
  the package's (an interrupted update). Else nothing is written. The version that the panel itself
  runs stays unknown, and the client says so. The model: word 3 of the package's HEAD has to be the
  one seen in the LT's packages (spec 01 §2; that it names the product is UNVERIFIED), the archive has
  to be named in the known-sites file, and the unit has to show the LT's product id. The unit itself
  does not check a package's model (spec 11 §1).
- **Our own firmware on the unit.** (The rescue image is another kind of unit: §4b.) In update mode it shows the test id 1209:0001, the manufacturer
  string `open helix project`, the product string `open helix LT` and bcdDevice 1.02
  (docs/host-usb.md of open-helixlt-firmware); only all four together count, as the id is anybody's (§4b). The client then takes the package of this project that the unit runs as
  `--baseline`, the maker's whole package to install, with `--owner-decides-host-install`, and never sends
  cmd 10. A host image of this project cannot be installed at all before the simulator has shown this
  return through its own update service, with power cuts (`--service-under-test`).
- **The log.** A log that does not take a line stops the update before cmd 2 or before the first cmd
  5. After that the update goes on to its end and the result says that the log is not complete.
- **The computer's sleep** (`awake`) is held off with `systemd-inhibit` or `caffeinate` for the time
  of the write. Where that fails the client refuses on battery, and else asks the user to confirm that
  the sleep is switched off.
- **`inspect` proves little.** Its answers are the same in update mode after a failed update. On a unit
  it says so and ends with status 4, never 0.
- **A damaged host copy.** Records 0/1 stay on the unit by default, so a unit with a damaged copy is
  refused. With `--owner-decides-host-install` and a package whose records 0/1 are the baseline's, the
  client writes the damaged copy alone, if the other one is valid at the package's version.
- The unit is opened only if its ids, release number, strings and serial number are still those
  found before, if the authorization was given for what it runs, and not below USB high speed.

## 1a. Records 0/1: the host firmware and update mode

Records 0/1 hold the host firmware, which provides update mode (spec 08 §7.1). A package that
replaces them replaces the unit's own recovery path, so:

- **hxpkg** refuses to build a package whose records 0/1 are neither identical to the
  `baseline` (the package the unit runs) nor a host image that declares the update service
  (`images::HOST_SERVICE_TAG`, our convention), unless the manifest is `simulator_only`. The
  lint `host-records` flags it.
- **hxupdate** does not send records 0/1 by default; it refuses an update whose host records
  do not already match the unit's version (cmd 4). `--send-host-records` sends them in
  simulator runs; for a device only the gate turns it on.
- **The gate** allows a package that replaces records 0/1 only if the image declares the
  service and has, keyed by the image's SHA-256, simulator evidence in `--exact` with 0 late calls:
  a full package of the maker (named in the known-sites file, else the run does not count, as it shows no
  way back) accepted through that image in update mode
  (`update --usbip … --service-under-test PKG`, target `service-full`) and a power-cut sweep
  of it (`attest-sweep … --service-under-test PKG`, `service-sweep`); and the owner's
  explicit decision (`--owner-decides-host-install`). Until our host image has that evidence,
  our host packages are not installable. The simulator's log has to name the image as the one that
  ran (`host-image: … sha256=…`): for the package update, and for the cut run of every cut. A log that
  names another image, or none (an older simulator, a run from a snapshot), is no evidence.
  Our image may go into record 0 alone: record 1 of a package for a unit must be a vendor host image
  of the known-sites file (§4b).
- A firmware-simulator sweep must cover the sampled cut plan (`gate::required_firmware_cuts`:
  per written record its first, middle and last chunk, plus before cmd 6 and cmd 9), with a
  cut run and a restart log per cut.

## 2. Reference unit

`src/unit.rs` behaves as spec 08 §7.4 and §7.8 describe; how it stores data internally is its
own choice. Where the spec says UNVERIFIED it takes the pessimistic reading and reports it:

- descriptor word count beyond the partition: accepted and recorded as a violation (§7.6 says
  the unit does not bound a write);
- requests longer than 4096 words: recorded as a violation and the session ends (§7.7);
- the start-up loader's choice between records 0 and 1 (spec 02 §4.2) is a parameter:
  fallback on header (default), fallback on CRC, record 0 only. With "record 0 only" a cut
  while record 0 is open leaves no copy that starts; the sweep shows that window and nothing
  else.

## 2a. Seen in the simulator (the maker's firmware 3.80 in update mode)

Simulator evidence, not a recording of a unit.

- The service answers on unit port 0x03EF, opened from host port 0x1001; an open to 0x00EF is
  relayed back out over USB (no route). These are the defaults (`--service-port`, `--client-port` override them).
- Each side counts acknowledged bytes from the S1 of its own open (the unit: 0x200); the client
  takes the peer's base from its open.
- Seen on early simulators: the unit repeated a segment with the same sequence number.
  Not seen since its USB model was corrected (three traced updates, 0 repeats): most likely the same USB model artefact
  as the gaps in the sequence numbers below, not unit behaviour. The client still drops a repeat only if its sequence number
  was already delivered and its bytes are identical to the last message, counts and logs it;
  any other sequence error aborts.
- The client never sends a transfer of exactly 512 bytes: without a zero-length packet it runs
  into the next one (USB 2.0 §5.8.3), and the unit then gets more than spec 08 §6.1's 512
  bytes (seen: a merged 544-byte transfer, after which a unit segment went missing).
- Seen on early simulators: a unit transfer carried bytes after its last message (two
  replies built in one buffer). Not seen since the correction (three traced updates): most likely the same
  artefact. The client ignores such bytes only after at least one complete, length-valid
  message, counts and logs them. A transfer with no valid message, reserved header bits, or a message for another port
  is an error. The message pipe has no checksum (spec 08 §6.1).
- Each cmd 4 makes the unit read the whole partition (about 2.3 MB/s simulated; partition 15
  alone takes minutes). After cmd 2 an update queries all 16 partitions
  (§2b: hxupdate asks cmd 4 only once an update has begun). Simulator only, `update --reduced-inspect`
  queries only partitions 0 and 1 and the partitions the package writes (logged `inspect:
  reduced`, recorded `inspect=reduced`); each written record still gets its own cmd 4 right
  before its select. Such runs qualify only in vendor-representative sweeps.
- Acknowledgement-only segments (flags 0x08) take a sequence number. On
  early simulators the unit's stream appeared to skip sequence numbers (35 then 37;
  19 then 21; 151 then 153). That was a bug in the simulator's lpc43xx USB model, which read
  bulk IN data from memory at the IN token instead of fetching it into the endpoint's TX FIFO
  when the dTD loads (UM10503 §24.10.6.1): a buffer the firmware had rewritten went out twice
  and the message before it never. Since that is fixed, the
  traced subset update (records 2+6, 128 chunks) completes with no gap, no repeat and no
  trailing bytes, also with a client that queues no IN during OUT transfers (the full2
  behaviour) and with one or four queued. So spec 08 §6.2 ("+1 on every message", no
  retransmission) stands. The client stays strict (a gap is an error) and still keeps 16 bulk
  IN transfers queued at all times, also during OUTs (`IN_QUEUE`), as host drivers do; the
  slow-host model (`tests/model.rs`) sizes it for a device that would drop unread
  acknowledgements (depth 2e+1 for e extra acknowledgements per OUT; 16 is over twice e = 3).

- Cmd 10 in update mode: its end-of-update work uses storage that the firmware sets up only in
  normal operation. In the simulator this overwrote the header of partition 0. In a recording of
  one unit in update mode, which it had entered by itself after a failed start, the maker's program sent
  cmd 10 and the unit then started normally. Cmd 10 after
  footswitch update mode on this firmware has not been seen on a unit.

## 2b. Seen on one unit (USB recordings of updates by the maker's own program, and sessions of this client)

"The unit" in this section is that one; others may differ. **The maker's update program**, here and in the
source, is the program on the computer that the maker gives out to update the unit over USB. What is said of
it comes from these recordings.

- Port ids carry the node in the high byte: the USB host is node 0x10, the unit node 0x03
  (host 0x1001, 0x1002, 0x1080 to unit 0x03EF, 0x03F0, 0x03ED). An open from node 0x01 is
  accepted but answered towards that node, not over USB, and the unit's port stays taken
  until power-off. The client uses node 0x10 (`HOST_NODE`); the reference unit ignores opens
  from other nodes.
- The order of the maker's update program: hello, info, cmd 2, cmd 4 for every partition, then select, open,
  chunks and finish per record, then cmd 10 with flag 1 and extra word 0 (recorded in normal operation, and in an update mode after a
  failed start, §2a). Cmd 2 before
  cmd 4 is a choice, not a need: in normal operation the unit answered cmd 4 for record 0 without cmd 2,
  after 11.1 s, with status 1 and the version. In update mode that was not tried on the unit; the
  maker's firmware in the simulator answers there. The client keeps the order: hxupdate asks cmd 4 only once
  an update has begun, and a read-only session sends cmds 1 and 3 only. The reference unit is stricter
  than the real one: it does not answer cmd 4 before cmd 2.
- A host that asks for keep-alive at the open (flags 0x21) has to answer the unit's probes, or the
  unit drops the stream after about 4 s, also while a longer command runs. Seen with that unit in
  sessions of hxupdate that only asked, cmd 4 among them.
- Chunks of 4096 words (16 KiB); the client now uses the same.
- Per record the maker's update program sends select, open, chunks, finish, with no cmd 4 between records
  (all partitions are queried once after cmd 2), and writes the partitions the query reported
  invalid first, then the others in index order. The client does the same (sequence `spec3`);
  only around host copies (records 0/1, when it writes them) it adds its own cmd 4 before the
  select (twin rule) and after the finish (new version confirmed).
- The unit acknowledges 150–200 ms late, and the client's close goes out only after the
  unit has acknowledged everything, so a client that exits at once never closes. The client
  waits for the close handshake (`Session::close_wait`). CLOSE is sent with flags 0x02 (no
  ACK bit), the form the maker's update program uses. In update mode the unit answers it; in normal
  operation it does not answer a close on an update-service stream and keeps the port until
  power-off, so `inspect` on a unit in normal operation needs a power cycle afterwards (the
  tool says so).
- **Update mode or normal operation?** No reply of the update service tells. Hello (`01040404`),
  the 36 bytes of info and the service selection were byte-identical in normal operation and in
  footswitch update mode. What differs: with footswitches 6 and 12 the USB serial number string is
  `1` instead of the unit's own; but update mode after a failed start shows the unit's own number.
  An answered close tells the two apart only after the session is over. A partition reported
  invalid suggests update mode, but all valid does not prove normal operation: a session that
  repaired every record without a reset leaves the unit in update mode. So a serial number `1`
  is a sure sign (the client then never sends cmd 10), and nothing is a sure sign of
  normal operation.
- A late message of an earlier session (an acknowledgement, a close reply) can reach the
  next session's port. Messages for other local ports are ignored and counted (`foreign=` in
  the `pipe:` log line); they do not count as link anomalies.
- In update mode, a session that ends without an update makes the unit report a failed
  update ("Update failed, please reboot and try again"); nothing is written. A power cycle without held
  footswitches then started the unit normally, once (recovery text, item 6).
- The same message and the same normal start followed a run of hxupdate that wrote data records, with
  cmd 10, and a read-only session after it.
- **Never tried on a unit:** a power cycle after an update that was broken off while it wrote. In the
  simulator only.
- Cmd 10 is a write: in the simulator, cmd 2 then cmd 10 with flag 0 made the firmware
  rewrite the first sector many times and write two sectors below auxiliary partition B
  before the reset (whether that loop is a simulator artefact is open). The client sends
  cmd 10 only at the end of a write that succeeded, never after a refusal or in a read-only
  session; a refusal after cmd 2 closes the stream instead.
- A unit on older firmware reports 15 partitions in the info block; the client then refuses
  before cmd 2 (it expects 16). The maker's update program updates such a unit in two parts.

## 3. Choices the spec leaves to the host (`proto::Guesses`, constants)

| item | value | spec |
|---|---|---|
| unit stream port | `0x03EF` (node 0x03, port 0xEF) | §6.1, §7.2; §2b |
| host port | node 0x10 (the USB host), fresh per session: `0x1001 + n` | §6.1, §7.2; §2b |
| selection frame type | 0 | §6.3, §7.2 |
| second frame body | `48 58 00 00` | §7.2 (host choice) |
| request word bits 23–0 | `0xAA` | §7.3 (host choice) |
| descriptor words 1, 5, 6 | 0, 0, 0 | §7.4 (host choice) |
| cmd 10 flag, extra word | 1, 0 | §7.4; §2b |
| cmd 13 | not sent; if asked, leading words 0 | §7.4 |
| largest chunk | min(4096 words, cmd 5 reply word 0 in words) | §7.7; §2b (word 0 = 0x1000 with 4096-word chunks on a unit) |
| stream ack base, first sequence number | 0x100, 1 | §6.2 (UNVERIFIED) |
| reply timeout (wall clock) | base 30 s on a unit (`--reply-timeout`), 30 min in a simulator; cmd 4: partition capacity × 2.1 µs/B × 3, cmds 5 and 9: record size × 2.1 µs/B × 3 (× 100 in a simulator), when larger; then CLOSE at once (unacknowledged data dropped) and end the session | host choice; measured in updates by the maker's own program on one unit: part-info took up to 120.8 s (record 15, the image read whole), select 60.8 s, finish 25.5 s, every other request ≤ 0.34 s |
| stream open flags, keep-alive | `0x21` (open, keep-alive timing), as the maker's update program: the unit then probes every 1 s with a data-less 0x10 segment and drops the stream after about 4 s unanswered; the client answers each probe with its own 0x10 segment, also while a reply is pending. `0x01` (no probes; seen only in the simulator, through a 33 s part-info) stays settable (`Guesses::stream`) | §6.2; §2b |

## 4. Log-cut sweeps (`src/logcut.rs`)

A cut made by the client (`update --sim-cut DESC`, exit 3) replays the update up to the cut,
so a sweep of a large package takes weeks. A log-cut sweep runs the update once and makes
every cut offline from that run's eMMC write log. Only the recovery then runs per cut.
`hxupdate sweep-run` drives such a sweep and writes the results file described below
(`docs/sweep-run.md`).

**Parent run.** One complete update of the package against the firmware simulator, from
power-on: `helixlt-sim run --exact --emmc IMG --emmc-write-log LOG …` and `hxupdate update
--usbip … --log UPD`. The simulator log names its input (`emmc-image: IMG sha256=H`) and the
write log (`emmc-write-log: LOG writes=N sha256=H`). The write log: an 88-byte header (magic
`HXWLOG1\n`, format 1, block size 512, SHA-256 of the input image, simulator commit), then one
536-byte entry per 512-byte block written (seq from 1, time in ps, LBA field, data). LBA bit 63
marks another area (bits 56..62: 1/2 boot partitions, 3 RPMB, 4 bus test, 5 unaligned
user-area write, 6 erase). Let the simulator run until the firmware resets the unit by itself
after cmd 10 (it then stops: `host m4 stopped: ResetRequested`, exit 3). The unit writes its end
phase between the client's exit and that reset; a run stopped by a signal has a write log that
lacks part of it, and the plan would not cut there.

**Plan.** `hxupdate cut-plan PKG --from-write-log LOG --base-image IMG [--density
sample|every|random:K] [--tears LIST] [--with-host]` prints the plan the gate requires
(density `sample`, the default tears).
It has two parts:

- the protocol stage points of the full plan, cut by the client with no write in flight:
  `before-cmd:N` for N = 2, 4, 5, 6, 7, 9, 10, and `abort:R:0`;
- for **every record the update writes**, five writes in its partition (header sector, data
  extent from `hxpkg::partition::MAP`): the header-zeroing write (`hdr-zero`, cmd 6, the first
  write to the header sector), the first, middle (index n/2) and last data write
  (`data-first`, `data-mid`, `data-last`), and the final header write (`hdr-final`, cmd 9,
  the last write to the header sector). The record field is `end` for the cmd 10 end store:
  the user-area writes after the last `hdr-final` that lie outside every record partition
  (`wK`, K the write's index among all of them). With density `sample` these are all end
  writes when there are at most 80 (5 W, W = 16, `END_WINDOW`); else five windows of W
  contiguous end writes: the first W, the last W, and W centred at a quarter, the half and
  three quarters of the list (merged where they overlap). The end of an update may repeat a
  multi-write step many times (a store walked slot by slot, then a flag); a contiguous
  window wider than one step cuts every write position of it, its header write included,
  which scattered points would not.

Each write is cut with every tear mode of the set, by default `old` (the block is lost), `new`
(it lands), `erased` (it reads 0x00, EXT_CSD ERASED_MEM_CONT 0), `partial@4`, `partial@8`,
`partial@12`, `partial@16`, `partial@24`, `partial@256` (bytes 0..N land, the rest stays old)
and `garbage`. The splits below 256 land inside the headers that decide recovery: the first
16 bytes of a partition's header sector and the two 12-byte copy headers of a slot (spec 09
§2.1, §3). `--tears` sets another set, which may also hold `partial-old@N` (bytes 0..N stay
old, the rest lands: the order in which a card programs a sector is unknown). Garbage
carries a seed derived from the package SHA-256, the seq and the mode. One item per (seq,
mode): when roles share a write, the first role names it.

A sweep with an image of ours, which wrote or is installed, needs the set `rescue`: the default and, besides,
`erased-ff` (reads 0xFF; emmc-cut `erased` with `--erased-byte 0xff`), `partial-old@256` and `unreadable`, and at
header sectors and end writes also `partial@13`, `partial@14`, `partial@15` and `partial-old@N` with every N. The plan of
every other sweep is as before. `unreadable` (at `end` writes only at the last cut write to a sector) is made as `garbage` with a seed of its own,
and its recovery runs with the read error of that sector.

A tear whose sector equals that of an earlier tear of the same write gives the same cut
image. The plan leaves it out, and `cut-plan` prints one `# dropped ITEM: same cut image as
ITEM` comment for it after the items. The sectors are computed from `--base-image` and the
log: the old contents are the base's or the last earlier write's, the new ones the logged
data. An identical rewrite thus keeps only `old`, `erased` and `garbage` (fewer when the
sector already reads erased), and zeroing a header drops `erased` and `partial@256`, which
equal `new`. `attest-sweep` prints how many tears its plan left out.
Items are `logcut:RECORD:ROLE:TEAR:at=N[:seed=S]`, and the driver runs `helixlt-sim emmc-cut
--base IMG --log LOG --at N --tear TEAR [--seed S] --out CUT`. In emmc-cut, writes with seq < N
land, write N is torn, and later writes are lost. `every` adds every data write of each record
and every end write; `random:K` adds K seeded data writes per record and K seeded end writes
outside the windows. Both cover the sample.

The plan is refused if the log has a write to a boot partition, RPMB, an unaligned write, or
an erase (bus-test entries are counted and allowed). It is also refused if the log writes a
record partition the update does not write, or if a record lacks header writes enclosing its
data writes. Items for a package of n records: at most 8 stage items + 50 n + 10 E with the
default tears, where E is the number of end-store writes the density keeps (at most 80 with
`sample`), less the tears left out.

**Results line** (`attest-sweep PKG --plan logcut --results FILE --sim-repo DIR`, also with
`--service-under-test PKG` or `--vendor-host PKG`, optionally `--allow-changed FILE`). Stage
items use the stage line below; log cuts use:

    logcut:R:ROLE:TEAR:at=N[:seed=S] kind=logcut parent-log=SIM.LOG parent-update-log=UPD.LOG
      write-log=LOG base-image=IMG cut=EMMC-CUT.OUT sim-log=REC.LOG [sim-log=…]
      update-log=REC-UPD.LOG [update-log=…] final-image=FINAL.IMG
      boot-log=BOOT1.LOG boot-inspect=INSPECT1.LOG boot-image=BOOT1-OUT.IMG
      boot-write-log=BOOT1.WLOG boot2-log=BOOT2.LOG boot2-inspect=INSPECT2.LOG
      boot2-image=BOOT2-OUT.IMG boot2-write-log=BOOT2.WLOG recovered=true|false
      [ignored-log=IGN.LOG ignored-inspect=IGN-INSPECT.LOG ignored-image=IGN-OUT.IMG
       ignored-write-log=IGN.WLOG]
      [boot-shared-from=IMG] [boot2-shared-from=IMG]
      [recovery-pkg=SUB.HXF] [at=N tear=T seed=S verdict=W untouched=OK|N]

**Rows.** A log-cut results file holds exactly one line per plan item, each `kind=logcut` or
`kind=stage`. A line without `kind=` (the classic line) or of another kind, a second line for
one item, and a line for an item outside the plan are refused; so is a line that gives a
single-valued word twice (only `sim-log=` and `update-log=` repeat). A line whose cut is not
recovered (bricked or undecided anywhere, a boot that does not count) is kept and fails the
sweep (`bricks=`, `ok=false`).

`recovery-pkg=` lets the recovery write a smaller package than PKG, so that a sweep fits in a
day. Every record of the sub-package must be byte-identical to PKG's (same version) and one
the sweep's update writes. It must hold the cut record; for an end-store cut, any non-empty
sub-package will do. The last recovery update log must then name the sub-package
(`package: sha256=`) and complete exactly its records. Image-check still runs against the
full PKG, so the records the recovery skipped must already be intact in the final image. The
untouched compare still covers every partition outside PKG's. Without `recovery-pkg=` the
recovery writes PKG. The other bracketed words repeat what the descriptor and logs say, and
must agree with them.
`cut=` is a file holding emmc-cut's provenance line: `emmc-cut base=… log=… at=N lba=0x…
tear=T seed=S|- changed-sectors=C delta-sha256=H erases=E other-area=O out=H`.

**Checks.** A hash mismatch refuses the whole sweep. A failed recovery counts the cut as
unrecovered.

- Parent, checked once (every line names the same one): plain `--exact`, from power-on,
  ended by the firmware's own reset (`host m4 stopped: ResetRequested`; `stopping on signal` or
  no such line is refused) with 0 late; its update log shows cmd 10 and names its client; the write-log line's count and hash match the file; the input image =
  the write log's base = `base-image`'s hash; the write log's simulator commit = the log's; the
  update log names this package (`package: sha256=`) and a complete update
  (`update: complete records=…`) of exactly the records in scope; the plan derives from the log.
- Cut: the provenance's `base=` and `log=` are the parent's; `at`, `tear` and `seed` match the
  descriptor (a partial tear with its split; an older simulator's bare `tear=partial` counts
  as `partial@256`); `lba=` is the write log's at that seq; `erases=0`; `other-area=` matches the log.
  The provenance does not say what an erased sector reads, so an `erased-ff` cut must have another image than
  every other cut of its write.
- Read errors (`run-config: … emmc-read-error=`): every recovery log of an `unreadable` cut names exactly that
  sector (`0xLBA+1:heal:timeout`), and the cut counts as recovered only if the log ends with
  `unreadable-at-end=0`. Only a cut of the end store may leave the sector unreadable, as no recovery writes it: then
  each later start must run with the same error until a log ends with `unreadable-at-end=0`. Any other run with a
  read error is refused.
- Recovery: the first recovery log's `emmc-image` is the cut's `out=`. Each further log starts
  from the previous one's `emmc-out`. The last `emmc-out` is `final-image`'s hash. Every log
  ends `recovered` (`bricked` and `undecided` alike fail the cut). Some log shows the documented
  entry (`update-mode-forced`, FS6+FS12 held at power-on, or `update-mode-bootfail`). For
  `--service-under-test` and `--install-by` the milestone `rescue-service` counts too, only in a run whose log names that
  image as started (`host-image:`): the rescue image serves without held keys. The last
  update log is a complete update of this package that ended with a close acknowledged by both
  sides (`close: closed by both sides`).
  **No cmd 10**: a recovery runs in update mode, where cmd 10 works on stores the unit has not
  set up (§2a). A recovery update log with cmd 10 is refused; the client runs with
  `--no-reset`, and the simulator is then stopped, which is the power cycle.
  Every update log names the parent's client (`client:` line).
  The gate itself runs image-check (every
  record held) and the whole-card compare (below) on `final-image`. `final-image` may be a raw image or an image delta against the parent's input
  image (the simulator's `--emmc-out-delta`, magic `HXDELT1\n`). A delta is read as the full
  image it stands for, and its hash is that image's SHA-256. A delta against another base is
  refused.
  The simulator's verdict rules file (`verdict:` line) defines the milestones. These names
  are a convention of that file, and the log does not identify which rules file was used.
- All logs of one sweep (parent, recovery, boot, and the classic stage items' logs) go through
  the usual rules: **one simulator commit** at or after the minimum, ROM and identity reports,
  plain `--exact`, 0 late, `seq=spec3`, `anom=0`. A parent run from an older commit must run
  again on the sweep's commit.
- Whole-card compare: every sector of the card (the longer of the two images) that differs
  between `base-image` and `final-image` must lie in a written partition (header sector or data
  extent, spec 09 §2.1; image-check covers those; record 14's extent ends where auxiliary volume A
  starts, §2.2: its listed capacity reaches four sectors into that volume, which every normal
  start writes), or hold exactly the parent run's last write
  to that sector (its own end-of-update changes, replayed from the write log), or lie on the
  allow-list (`--allow-changed FILE`: one `0xFIRST[-0xLAST]` per line, recorded as
  `allow=SHA256`), or, for an `end` cut, hold exactly what the cut left (next item)
  or that with the torn mark's header emptied (the item after it). A sector of
  a partition the update does not write must not differ at all, whatever it holds. Any other difference (the user volumes of spec 09 §2.2 included: presets,
  settings) is a stray write and fails the cut; `untouched=` counts such sectors.
  `attest-sweep` prints, per final image, the sectors excused as the parent's, the allowed ones
  and the stray ones, and the same compare for the image its first boot left (shown, not
  judged). A delta final image is compared through its listed sectors.
- What an end cut leaves: without cmd 10 the recovery does not write the end phase again, so
  after an `end` cut a sector may still hold the cut's own content. For each sector the parent
  wrote after its last record, and only there, the gate computes that content from the input
  image, the write log and the tear (the parent's last write to it before the cut, or the torn
  block at the cut write) and accepts exactly it, for that cut only (`cut=` in the printed
  compare). Whether the firmware copes with such a sector is not assumed: the two boots below
  must show it.
- A torn mark: the unit keeps its own mark after an update in a volume of one slot (four sectors
  from `0x2A3677`, the slot format of spec 09 §3: two copy headers of length, sequence and CRC-32
  in the first sector). Cmd 10 sets the mark in the end phase, and every power-on opens the volume
  before it looks at the keys, a recovery's too. If neither copy header is valid and the first is
  not the empty one (length and CRC 0), that power-on writes zeros over the first header, bytes
  0..12 of sector `0x2A3677`, and changes nothing else. So after an `end` cut that left such a
  sector the gate also accepts there exactly the cut's own content with bytes 0..12 zero. Only this
  sector, only in the compare of the final image, only for the cut whose content it is, and only if
  the recovery ran straight from the cut image (no `ignored-…=` start). It is its own class in the
  printed compare (`flag-emptied=0x2a3677`), not `cut=` and not `allowed=`. With a valid header in
  the cut's content nothing is excused: the firmware then sets the mark back or repairs a copy, and
  neither belongs to a recovery that reached update mode at its first power-on.
- Card after the boots: each boot runs with `--emmc-write-log`, and the image it saved must be
  the image it started from with exactly the logged writes (checked sector by sector; else
  refused). It must have changed no sector of any partition, records 0 and 1 included (else not
  recovered). What a boot writes elsewhere (settings, derived data) is the firmware's business
  and cannot be judged without knowing its formats: `attest-sweep` prints how many sectors each
  start wrote, how many of them the parent did not write, and how many changed.
- Keys ignored once: a complete end phase leaves a mark that makes the next start ignore the
  recovery keys and take the mark back. After an `end` cut the first power-on with FS6+FS12
  may therefore start normally. That is neither a brick nor a pass. The line then names that
  start with the `ignored-…=` words: from the cut image, with the DSPs, the keys held, no update
  mode reached, a client served, its image and write log checked like a boot's and no partition
  changed. The recovery starts from the image it left and must reach update mode. Accepted at
  most once per cut and only for `end` cuts; `attest-sweep` prints each such cut and records
  `keys-ignored=N`. Keys ignored at the second power-on too: the line is refused.
- Boots (`boot-log=`, `boot2-log=`; shared by the lines with the same final image): two cold
  boots. The first starts from the final image (`emmc-image` = `final-image`'s hash), the second
  from the image the first one saved (its `emmc-out` = `boot-image=`'s hash). Each from power-on: no snapshot, `run-config:` with
  `dsp=on script=- window=off switches=-`, and `inputs=-` or the SHA-256 of an empty file
  (`switches=` lists only switches held at time 0, so any other inputs file could press one
  later; the parent run must say the same). Each verdict must be `recovered` with
  `normal-boot` and, after it, `service-reply` (the rules file names the simulator's
  `usb-data-in` condition so: the unit sent data to a client). USB attach alone does not
  count. Each boot needs its client session: `hxupdate inspect --usbip … --log INSPECT.LOG
  --sim-log BOOT.LOG` on the running boot (the driver runs the simulator with
  `--verdict-hold`, so that a `stop` recovery does not end the run, and stops it after the
  session). The session log must say `inspect: result=ok` (hello and info answered as this
  protocol says; an inspect does not ask cmd 4, so the installed versions are
  judged by image-check on the final and the first boot's image), and `sim-log: bytes=N
  sha256=H`, the boot log as it was when the session ended: its first N bytes must hash to H
  (else the session belongs to another run: refused) and must already show `normal-boot` and
  `service-reply`. A boot, session or image the line does not name makes the cut not
  recovered; one it names from another image, run or configuration refuses the line.
- Shared starts: a start may stand for every chain that reached the same card. If `boot-log=` or
  `boot2-log=` ran from another image file than the one it stands for (`final-image=`,
  `boot-image=`), the line must name that file (`boot-shared-from=`, `boot2-shared-from=`), and
  it must be the file the log's `emmc-image:` line names. The gate then compares the two files
  itself, length and every sector of the card; equal hash lines are not enough. A shared start
  that is not named, or whose two files differ, refuses the line. Everything else about the start
  is judged as if it were the line's own. `attest-sweep` prints the image each start ran from.
- Shared recoveries: lines whose cuts produced the same image (same `out=`; for example the
  old, new and partial tears of a data write that rewrites identical content) may name the same
  recovery sim, update and boot logs and final image. Each line's provenance is still checked
  on its own. The recovery from one image is the same run whichever cut produced the image, so
  this is exact, not sampling. `attest-sweep` prints how many distinct cut images were
  recovered.
- Reduced inspection: a log-cut recovery may use `update --reduced-inspect` (cmd 4 only for
  the partitions it needs). Its result is judged on the whole final image, by image-check and
  the untouched compare. The parent must use the full inspection.
- Verdict rules: every recovery and boot log names its rules file in `run-config: …
  verdict=<sha256>`, and the whole sweep must use one rules file. `attest-sweep` prints
  `DESC verdict-rules=SHA` per log cut. The milestone names the gate reads (`normal-boot`,
  `service-reply`, `update-mode-forced`, `update-mode-bootfail`, `rescue-service`) are that file's convention.
- Without the DSPs: a recovery or restart log may run with `run-config: dsp=off` (`--no-dsp`)
  only on the FS6+FS12 update-mode path, which is shown equivalent without DSPs. Its switches
  must include FS6 and FS12; it must reach no `update-mode-bootfail` or `normal-boot`
  milestone; and its verdict must be `recovered` (a classic item's cut run is exempt from that
  last rule). The parent and boot logs must run with `dsp=on`. A sweep with such logs needs
  `attest-sweep --no-dsp-evidence PATH`, which names the equivalence evidence and is recorded
  as `nodsp=PATH`. The same rule applies to the classic stage items' logs.

**Stage items in a log-cut sweep** (`before-cmd:N`, `abort:R:0`) should use the stage line
(`kind=stage`). From the cut run's saved image on, it is checked like a log cut:

    before-cmd:9 kind=stage cut-log=CUT.LOG cut-update-log=CUT-UPD.LOG base-image=IMG
      sim-log=REC.LOG [sim-log=…] update-log=REC-UPD.LOG [update-log=…] final-image=FINAL.IMG
      boot-log=… boot-inspect=… boot-image=… boot-write-log=… boot2-log=… boot2-inspect=…
      boot2-image=… boot2-write-log=…
      [recovery-pkg=SUB.HXF] recovered=true|false [untouched=OK|N]

- **Cut run** (`hxupdate update --usbip … --sim-cut DESC`, then the simulator stopped with
  `--emmc-out`). Its log starts from `base-image` (`emmc-image` hash) from power-on: no
  snapshot; `run-config: dsp=on switches=-`; inputs `-` or an empty file. Its update log names
  this package, has no `inspect: reduced`, ends at `SIM-CUT DESC`, and does not complete.
  `base-image` must be the parent's input image (checked when the plan is made).
- **Recovery:** the first recovery log starts from the cut run's `emmc-out`. From there the
  rules are those of log cuts: the image chain to `final-image`, verdicts and the DSP rule,
  the two boots, `recovery-pkg=`, and the gate-run image-check and whole-card compare. The
  log-cut lines are checked first (the compare needs the parent's changes).
- The damaged record is R for `abort:R:K`. For `before-cmd:7` and `before-cmd:9` it is the
  record in progress (the cut update log's last `= record R`). A recovery sub-package must hold
  it; for the other stage points any record will do.
- `recovered=` is combined (AND) with the checks and `untouched=` must agree; neither is taken on trust.

**Classic lines** are refused in a log-cut sweep (above); in `full` and
`vendor-representative` sweeps they read so. Order matters:

    before-cmd:6 recovered=true untouched=OK sim-log=CUT.LOG sim-log=REC.LOG [sim-log=BOOT.LOG]
      update-log=CUT-UPD.LOG update-log=REC-UPD.LOG

The first `sim-log=` is the cut run (from power-on, or with `snapshot=`/`parent-log=`). The
first `update-log=` is the cut run's, and it must use the full inspection. Later update logs
(recoveries) may be `--reduced-inspect`. Later sim logs are the recovery and, optionally, a
boot log. Every sim log must be on the sweep's simulator commit, plain `--exact`, 0 late, with
the ROM and identity reports, and must meet the DSP rule above (a `dsp=off` recovery log must
end `recovered`). The classic line does not chain image hashes or check the boot log's
verdict and `run-config:` the way log-cut lines do: its `recovered=` and `untouched=` are the
harness's word.

The sweep is recorded as `plan=logcut:DIGEST` with `cuts=` the plan size. The device gate
accepts it in place of the full-plan sweep (and as `service-sweep` or `vendor-sweep` evidence).
It cannot recompute that plan without the write log, so the check is done at attestation, like
every other check of the results.

## 4a. Subset packages on a unit

A package without all 16 records is refused for a unit (`lint: error[structure] … simulator
only`) unless all of these hold (`gate::missing_subset`), each reported on its own:

1. `--baseline` is a known complete vendor package: the known-sites file
   (`docs/known-sites.md`) has a `package` entry with the SHA-256 of its archive, and it passes its own checks with all 16 records;
2. every record of the package equals the baseline's record, header and image;
3. the record indices ascend, without a repeat;
4. the partitions the package leaves alone end at the same version (§1). On the unit they must
   be valid and at that version before the first write;
5. the runs file holds a log-cut sweep (§4) of exactly this archive (`firmware-sweep` under the
   package's own hash, attested without `--vendor-host`): exact, 0 late, verified simulator, no
   anomaly, no brick. A sweep recorded for a host image, a representative one included, does not
   count here.

Every other rule of the gate stays: the reference sweep, the complete exact run and the sweep of
the vendor's update mode, the risk flag, the log, the confirmation. The records rewrite what the
unit already holds, so a subset cannot change a unit's version.

The owner may decide to write such a subset although its log-cut sweep is unfinished. The run
record then needs a line of its own kind, `SHA target=owner-accepts-partial-sweep cuts=JUDGED
bricks=0 ok=true plan=partial-logcut:DONE/ALL client=…`, for exactly this archive and wire
digest. It replaces condition 5 and the representative sweep, nothing else: the reference sweep,
the exact complete run and every other condition stay. It is written by hand, never by a sweep,
it never counts as a passed sweep, and the tool says so before the typed confirmation.

## 4b. Record 0 alone: the rescue image and its way back

`hxpkg rescue-package IMAGE --vendor PKG --out-dir DIR` makes three packages from a host image of
ours and the owner's vendor package. `rescue-install.hxf` holds record 0 with our image, whose
header words 0x18 and 0x1C are the vendor's. `rescue-installed.hxf` is the vendor package with that
record 0, i.e. what the unit holds afterwards. `rescue-way-back.hxf` holds the vendor's record 0.
The last two contain vendor firmware.

**The install is refused for every real unit.** The gate writes only the maker's own, unchanged
records (`gate::not_the_makers`), and record 0 of `rescue-install.hxf` is ours. No option, evidence
or known-sites entry passes over that. The rules for a package without all records (§4a) refuse it as
well: they take the baseline's own records only. Simulator runs are not affected. `rescue-way-back.hxf` through
the vendor firmware is refused too: it lacks records, and its baseline is not the maker's.

*For the owner to decide; nothing of it is built.* A rule that lets a rescue image onto a unit would
have to replace that check for one package only, and would have to ask for all of this:

- every pin that this exact image drives, as output or by a peripheral, has a source that says what
  the board has on it, and a list of these pins that is checked against the built image, not against
  its source code;
- the image is named by SHA-256 in a decision of the owner that is kept in the repository, not on the
  command line, so that another build of the same source is refused;
- the package is record 0 alone, over a known complete vendor package, with record 1 the vendor's;
- all evidence below, and the way back shown with this image through its own update service;
- a recovery that needs no firmware is at hand (§3 of the recovery text), as nobody has seen how the
  unit's loader chooses between records 0 and 1.

**What the gate asks for besides** (these refusals come on top of the one above): a known complete
vendor package as the baseline; the same version; the service evidence of exactly this image (§1a);
the owner's decision; header word 0x18 not 0 and equal to the baseline's record 1. For exactly this
archive also a complete run whose line names record 0 as written (`records=0`), and a power-cut sweep
of the install itself, written by the vendor firmware (`install-sweep`): `hxupdate attest-sweep
rescue-install.hxf --install-by VENDOR --plan logcut --results …`, from a sweep configured with
`with-host = true` and `maker = VENDOR`; and the same cuts undone (`install-undo-sweep`, with `--undone`), where every recovery wrote VENDOR
back. The attestation checks that records 0 and 1 of the image the runs started from are
VENDOR's, so the vendor firmware did the writing, and records that host image (`host=`). The gate
compares it with the baseline's record 0. Only the log-cut plan is taken, because only its results
name that image. A cut after record 0 is whole is recovered by the image just installed, whose hash is that
of the package's record 0. Of record 1 the vendor's service reports only that its header is valid, and its
version; its contents are not checked.

**A unit that runs the rescue image.** It is found by its ids 1209:0001 together with its strings
("open helix project", "open helix LT rescue image") and release number 1.02. The ids alone are a
shared test id: any other device with them is named in the message and never opened. Our strings under
the vendor's ids are not a vendor unit either. Our complete firmware in its own update mode has another
product string ("open helix LT") and is another kind of unit (§1).

The rescue image offers its service for 60 s after power-on. With `--wait-for-rescue SECS` all checks
and the typed confirmation come first, then the tool asks for the unit to be switched off and on and
waits for the rescue image, which must be the only unit attached. The authorization is for this kind
of unit only.

**Evidence for the way back.** The gate asks for a `way-back-sweep` of the vendor's package: a log-cut sweep in which
an image of ours did the writing, records 2 to 15, 0, 1 in this order. `attest-sweep VENDOR --plan logcut
--service-under-test RESCUE` records it beside the `service-sweep`. A `firmware-sweep` does not count, because the
vendor's firmware wrote there and the data records alone. For our complete firmware `host=` has to be the baseline's
record 0. For the rescue image any image of ours counts, because another build on the unit must not block the
way back.

Two more sweeps are recorded and asked for nowhere (`docs/sweep-run.md` §8). `maker-way-back-sweep`: the vendor's firmware wrote,
after the rescue image had started it from record 1 (`--started-by RESCUE`). `self-update-sweep`: a rescue image wrote another
one over itself (`--self-update-by OLD`); it is never evidence for a unit with the maker's firmware.

`update --record0-first` (simulator only) writes record 0 before record 1 through the vendor's service, for the second order of
that way back. Its runs are not recorded, and the option is refused with a device.

**Which build.** The rescue image has a diagnostics stream beside the update service (device port 0x03F8,
docs/rescue-diagnostics.md of open-helixlt-firmware, protocol version 2). `inspect` asks it for the build
text (the commit, `+` for changed files) and the SHA-256 of the image as built, and has it read record 0
on the card for its size and CRC-32 (`src/diag.rs`; requests that read). The package
holds the same facts: packaging writes the hash into the image (`hxpkg::images::rescue_programs`).
`inspect --build-of PACKAGE` says "this is the build of this package" only if the hash, the size and the
CRC-32 all agree; else it says that this is not shown, and why, and ends with status 1. The image reports
its own hash, so this finds a mix-up, not a forgery. A write to a unit asks for the hash too and compares it with the
one of the image that wrote the recorded way-back sweep (`programs=` in its run line, from the package given to
`attest-sweep`). If they differ, or one is not known, the tool warns and goes on. No write depends on the build: a
unit with an unknown one, or with diagnostics that do not answer, takes the maker's package all the same.

It takes the maker's whole package and nothing else, with the owner's decision. That package is all the
way back needs: no file that was made for the install. What the unit runs, it says itself:

- its USB identity says that record 0 is the rescue image, so record 0 is always sent;
- cmd 4 reports the version of every partition, which goes to the log ("baseline from the unit"). A
  valid record 3 (the panel firmware) of another version than the package's refuses the update before
  the first select, with the version to look for. The other partitions may have any version, as all of
  them are written; one that is not valid is repaired.

`--baseline` may be left out or name the package itself. Another package of the maker, or
`rescue-installed.hxf`, is judged as a baseline is for every unit (§1); anything else is refused.
Weaker than with a baseline: the panel's version is that of the stored record 3 (cmd 4), not of a panel
image the tool has seen, and what the panel itself runs is not known in either case. Our complete
firmware in update mode still needs the package of ours that it runs (§1).

The evidence is that of §1 for a write by our own update service (the full plan or a log-cut sweep) and
the `vendor-field` entry, and besides, both with the records in the order below:

- the sweep against the reference unit under the rescue image's rules (`update --simulator
  --rescue-unit --sweep`, target `rescue-reference`);
- a complete run against the firmware simulator (`update --usbip ADDR --rescue-unit`).

The order is `client::write_rescue_unit`: records 2 to 15; then cmd 4 for record 0 and, if that is
refused, for record 1; the first one allowed (word 5 = 0) is written and confirmed; then cmd 4 again
for the other. If cmd 4 after cmd 2 allows none of the package's host records the update is refused
before the first write. A host record left over at the end is an error, not a note. At the end cmd 4
has to report record 0 valid, else the update is a failure. So a unit with a valid record 1 gets
record 0 and then record 1; one with an invalid record 1 gets record 1 and then record 0.

Differences from the vendor's service that the client allows for (open-helixlt-firmware,
`ohfw-update/src/service.rs` and `pipe.rs`; read from the source, not tried on a unit):

- Cmd 4 gives status 4 for a header that cannot be read and also for a host copy with a good header
  and bad contents. Word 5 says why a record is refused, and the tool says it in words: 1, the other
  host copy is not valid; 2, record 1 is kept; 3, neither can be read; 4, the partitions were not
  found where they should be. Reason 3 goes away only with an unlock on the diagnostics port, which allows record 0 in the
  next update session of the same connection: a new connection sets the USB configuration again, and that ends the
  unlock. So `hxupdate update` does both itself, if the package is the maker's whole one: the first session ends without
  a write, the tool says what an unlock risks and waits for the phrase `UNLOCK RECORD 0`; then it sends the unlock
  (operation 9) and updates in a second session of that connection. Any other answer, or none, writes nothing. The gate
  and the first confirmation are those of every write. No text advises an unlock by another program. Reason 4 is for every record, so the client looks at word 5 of records
  2 to 15 too, before the first write.
- Cmds 4, 5 and 6 on a host copy may read both copies whole. Each gets the time for both partitions,
  at the rate and margin used for a vendor unit (about 106 s). How long the unit really takes, with
  its retries and slow mode, is not measured.
- Cmd 10 closes the stream without a reply, and does not reset, while record 0 is not valid. On a unit
  this client never sends cmd 10 in this mode (§1). In the simulator it asks cmd 4 for record 0 first. If the stream ends that way all the
  same, the update is a failure, not a lost reply.
- One update session at a time: a second is refused (frame type 3, body FF) while the first had traffic
  in the last 4 s. The client says so and stops; it does not try again by itself.
- After any failure or stop the first advice is to keep the unit switched on and run the command again.
  The rescue image runs from memory, and with record 0 open a power-off can only fall back to
  record 1.

The device filter is tested on descriptor bytes that the firmware's descriptor code gives
(`tests/usb_descriptors.rs`). Not proven: the operating system's device list, opening the device and
the USB transfers against a rescue image, simulated or real.

The reference unit follows the table of the rescue image's design (docs/rescue-image.md §4, revision 4,
in open-helixlt-firmware): `unit::rescue_refusal`. A cut that leaves record 0 open starts the vendor
firmware from record 1, and the same package completes there. Which build of the rescue image the unit
runs is not known: the service evidence (§1a) is for one build.

Before the typed confirmation the tool lists the records it will write and those it will not, and
says when records 0/1 of a package are left out (an image of ours in record 0 then stays). A device
write that would send nothing is refused.
