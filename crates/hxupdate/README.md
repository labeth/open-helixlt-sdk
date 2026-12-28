# hxupdate

<!-- ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE -->
<!-- ENGMODEL-LINKS: IF-SDK-USB-UPDATE, IF-SDK-UPDATE-CLI, FLOW-SDK-UPDATE-UNIT, DO-SDK-UPDATE-LOG -->

USB update and recovery client for the Helix LT. Simulator first: before the tool writes a
package to a unit, that package must have passed power-cut sweeps in the simulator (below).

**This public version does not write to a real unit.** `update --device` is refused before anything
else, with every option, and the USB link gives no right to write (`WRITES_TO_A_UNIT` in
`crates/hxupdate/src/usb.rs`). The switch is there because this tool is not proven on real units, and
a failed update can make one unusable. Whoever changes the source can build it back; then the risk is
theirs. `inspect` and every simulator run work as described.

## Modes

    hxupdate recovery                                   # recovery instructions
    hxupdate inspect [--simulator | --usbip ADDR | --device --i-understand-the-risks]   # cmds 1, 3
    hxupdate image-check IMAGE PKG                      # host side: the image holds every record
    hxupdate update PKG [--baseline PKG] --simulator [--sweep] [--loader fallback|fallback-crc|record0-only]
    hxupdate update PKG --usbip ADDR --sim-log SIM.LOG [--sim-cut DESC] [--reduced-inspect] [--service-under-test HOSTPKG]
    hxupdate attest-timing PKG --sim-log SIM.LOG --sim-repo DIR --known-sites FILE [--snapshot F --parent-log L]
    hxupdate cut-plan PKG [--kind full|vendor-representative] [--with-host]
    hxupdate cut-plan PKG --from-write-log LOG [--base-image IMG] [--density sample|every|random:K] [--with-host]
    hxupdate attest-sweep PKG --results FILE --sim-repo DIR --known-sites FILE [--service-under-test HOSTPKG | --plan vendor-representative --vendor-host PKG]
    hxupdate attest-sweep PKG --plan logcut --results FILE --sim-repo DIR --known-sites FILE [--service-under-test HOSTPKG | --vendor-host PKG]
    hxupdate update PKG --device --i-understand-the-risks --log FILE --known-sites FILE [--baseline PKG]
                        [--unit-panel-version 0x…] [--force-record3] [--owner-decides-host-install]
                        [--wait-for-rescue SECS]

- `inspect` sends only cmds 1 and 3 (hxupdate asks cmd 4 only once an update has begun) and
  closes the stream with a handshake; on a unit in normal operation, power-cycle it afterwards
  (PROTOCOL.md §2b). An update sends hello, info, cmd 2, cmd 4 for the partitions, then the
  records, then cmd 10; a refusal after cmd 2 writes nothing and sends no cmd 10.
- `--simulator` runs the reference unit behind the simulator's own USB stack; `--sweep` cuts
  power before **every request and inside every chunk** of the update, restarts, checks that
  the unit is recoverable over USB, recovers, and checks the result.
- Records 0/1 (host firmware, with update mode) are not sent unless allowed (`PROTOCOL.md` §1a).
- Every request has a wall-clock reply timeout (`--reply-timeout SECS`; default 30 s with
  `--device`, 30 min with a simulator; part-info, select and finish get more, sized from the
  partition or record, `PROTOCOL.md` §3), counted whatever else arrives meanwhile. After it the
  client sends its CLOSE at once, waits at most 10 s for the answer, and exits with
  `no reply: …`. The USB/IP transport polls through a worker thread, so a device that NAKs
  every IN transfer cannot block the client.
- Runs are recorded (`$XDG_STATE_HOME/hxupdate/runs.txt`), with the client's commit and binary
  SHA-256 and its wire digest (`client=`); the device gate counts only simulator
  evidence of a client with its own wire digest (`PROTOCOL.md` §1).
- During a device write, Ctrl-C (or a closed terminal) stops the client after the record in
  progress, with no partition half-written; it then says what the unit holds and what to do
  (`PROTOCOL.md` §1).
- A package without all 16 records needs `--baseline` with the complete package the unit runs.
  Before the first write the unit must report every partition the package leaves alone as valid
  and at the baseline's version (`PROTOCOL.md` §1).

## What a device write requires (`src/gate.rs`)

This is for a version built with writing switched on (above).

All of these, for the archive SHA-256 being written (the authorization is bound to it). The
evidence of points 3 to 5 has to come from a client that sends exactly what this one sends (its
wire digest, `PROTOCOL.md` §1). **No such evidence comes with this repository: until you have made
the simulator runs with the client you use, for the package you want to write, the gate refuses
every write to a real unit.** Only `inspect` works on a unit without it.

**For now the gate also refuses every package that is not the maker's own and unchanged**, with or
without the evidence, and no option passes over that: firmware of this project may drive pins that
the board drives too (docs/publication-blockers.md, "Before anything is installed"). The maker's package
is recognised by the SHA-256 of its archive, a `package` entry of the known-sites file; a package
with some of the records passes if each is byte for byte that of such a package, given as
`--baseline`. A record that holds the mark of this project (`open-helixlt:`, constant data in every
program built from it since the mark was introduced) is refused even if the file names the package;
an older program of ours is refused as long as the file does not name it. To put the maker's firmware
back you can also use the maker's own update program. The points below are what the maker's package
has to meet as well.

1. risk flag, a log file (every request and reply is logged), an interactive typed
   confirmation `WRITE <sha256 prefix>`, exactly one unit attached, PID `0e41:424a`
   (`0e41:4244`, older firmware, is refused), or this project's firmware in update mode, which takes only
   the maker's whole package (`PROTOCOL.md` §4b);
2. lints clean in device context: checksums, kinds, sizes, word counts, panel version equal to
   the baseline's, record 3 unchanged unless forced, records 0/1 identical to the baseline's unless the
   host-install conditions below hold;
3. a reference-unit sweep over USB/IP (`update --simulator --sweep`, or in parallel and resumable
   `sweep-run` with `kind = reference`, docs/sweep-run.md §6): cuts before every
   request and inside every chunk, none unrecoverable;
4. a complete update against the simulator running the unit's firmware, plain `--exact` (not
   `--exact --speculate`, whose runs are not byte-identical), 0 late calls and 0 late signals
   (`attest-timing`), default command sequence (not `--sim-fast`);
5. a power-cut sweep against that firmware simulator (`attest-sweep`) on a defined cut plan
   (`cut-plan`), recorded with the plan's kind and digest; every cut recovered, all logs plain
   `--exact` and finished, 0 late calls and signals, default sequence; per cut the cut run and
   the restart simulator logs, a final start showing the host copies and written partitions
   valid, and `untouched=OK` from `hxupdate emmc-compare PARENT RESULT --written …` (every
   partition not written byte-identical to the parent image after the recovery; a stray write
   fails the cut, a cut without the check is refused). A sweep missing any plan item is
   refused. Which plan depends on the host image whose update mode does the
   write (the unit's: the baseline's record 0):
   - **our own update service** (the image declares it): the **full plan** of this archive
     (`--kind full`), recorded for the archive SHA-256:
     - a cut before the first cmd 2, 4, 5, 6, 7, 9 and 10 of the write phase;
     - a cut before cmd 8: chunk 0 of the first record fails its checksum three times
       (`abort:R:0`) and the client aborts;
     - a cut inside the first and inside the last chunk of every record written;
     - a cut inside 20 further chunks (`RANDOM_CUTS`), chosen from the archive SHA-256 (all
       remaining chunks if fewer);
   - **the vendor's update mode** (the image does not declare ours): a **representative plan**
     (`--kind vendor-representative`, 15 cuts), on any package (a subset package is enough),
     recorded for the SHA-256 of that vendor host image (`attest-sweep --plan
     vendor-representative --vendor-host PKG`):
     - a cut before the first cmd 2, 4, 5, 6, 7, 9 and 10, and the `abort:R:0` case (cmd 8);
     - a cut inside the first and the last chunk of two records: the largest, and the
       smallest with at least two chunks (of another kind if there is one);
     - a cut inside 3 middle chunks of the large record (`VENDOR_RANDOM_CUTS`);

   - **or a log-cut sweep** (`--plan logcut`, `PROTOCOL.md` §4), which replaces either plan's
     chunk sampling. One complete update runs with the simulator's eMMC write log. Each cut is
     made offline from that log (`helixlt-sim emmc-cut`) at the header-zeroing write, the first,
     middle and last data write, and the final header write of every record written, plus the
     cmd 10 end-store writes (all of them up to 80, else five windows of 16 contiguous ones),
     each torn old, new, erased, partial at bytes 4, 8, 12, 16, 24 and 256, and garbage, less the tears that give the same image as another. The stage points
     (`before-cmd:N`, `abort:R:0`) stay client cuts. The gate checks the hash chain from the parent
     run to each cut image and on to the final image. It runs image-check and the untouched
     compare itself and requires the simulator's verdict `recovered` after the documented
     recovery entry. The parent runs until the firmware's own reset; recoveries run without
     cmd 10 (`--no-reset`); the card must be sound after two normal starts. Recorded as `plan=logcut:DIGEST`.

   - For a **unit that runs an image of ours** only a log-cut sweep of the vendor's whole package that such
     an image wrote counts (`way-back-sweep`, `PROTOCOL.md` §4b), with the harder tears of §4.

   Why two plans: a sweep of the vendor's update mode tests the vendor's code, not ours
   (this repository records no update of a unit with it), and in plain `--exact` each cut costs a cut run plus a complete
   recovery update (hours each at today's simulator speed), so the full plan per package would
   take weeks. The representative plan still cuts at every command type and inside a small and
   a large record. The real evidence for our firmware's update service comes from that service
   itself: the host-level oracle with a cut at every write, the formal model, and its own
   simulator sweeps on the full plan (`service-sweep` requires the full kind). `--speculate`
   runs never count until they are byte-identical to plain `--exact`. A run started from a
   snapshot (`--load-snapshot`) counts only with its origin (`attest-timing --snapshot FILE
   --parent-log LOG`, or `snapshot=`/`parent-log=` in a sweep's results line): the parent run
   started from power-on, plain `--exact`, the same simulator commit, finished with 0 late, and
   saved that snapshot (time and size); recorded as `snap=SNAPSHOT_SHA256/PARENT_LOG_SHA256`.
   Snapshots of unknown origin or another commit never count;
   The complete update (4), full-plan sweeps and `service-full` runs must use the full
   16-partition inspection before cmd 2; only vendor-representative sweep cuts may use
   `--reduced-inspect` (simulator only, recorded `inspect=reduced`).
   Every firmware-simulator log must carry the simulator's `rom:` report and its per-site
   report (`rom_read:` lines, `rom_sites=N end`) with no write to the unmodelled host boot ROM
   and every read at a site of the known-sites file (`--known-sites`, `docs/known-sites.md`: same
   master, pc, core and ROM address, within its count and time). The groups must add up to the `rom:` reads; a run that touched ROM or
   loader contents the simulator does not model is refused (a cmd 10 in update mode does).
   Every firmware-simulator log (and a snapshot's parent log) must also carry the simulator's
   `ident:` report and its per-site report (`ident_site:` lines, `ident_sites=N end`, no
   `dropped=`), with only read commands (0xBD, 0xB5, 0xB9, 0xBE) and only sites of
   the known-sites file, each with its exact count and time where it has them. The sites must add up to the `ident:`
   line's `unsupported=` and `reads=`; anything else, a missing or cut-off report included, is
   refused.
   Every firmware-simulator run must use the client's current command sequence (`seq=spec2`,
   `gate::SEQUENCE`; runs with an older sequence never count) and needs 0 absorbed link
   anomalies (`anom=0`: repeats the
   client dropped and transfers with trailing bytes it ignored, from the update log's `pipe:`
   line): the simulator with the corrected USB model produces neither. On a unit they are handled, logged and
   reported to the user, never silent.
   Every firmware-simulator run counts only from a simulator at or after the gate's minimum
   commit (`MIN_SIM_COMMIT`, raised whenever a simulator fidelity fix lands): its logs name
   `simulator commit: <40 hex>` (no `-dirty`), `attest-timing`/`attest-sweep --sim-repo DIR`
   check with git that it descends from the minimum, and the run is recorded as
   `sim=COMMIT@MIN/KNOWN_SITES_SHA256`; after the minimum is raised, or with another known-sites
   file, older records no longer count. While a
   known fidelity fix is still to land (`SIM_MIN_PROVISIONAL`), attestations are recorded as
   `sim=COMMIT@MIN~provisional/…` and never qualify: the final evidence runs again on the
   raised minimum;
6. if records 0/1 change: the image declares the spec 08 §7 service, has `service-full` and
   `service-sweep` evidence (exact, 0 late) for its SHA-256, and the owner decided
   (`--owner-decides-host-install`). One exception, for the way back: a **known vendor host
   image** (a `host` entry of the known-sites file, SHA-256 of the record 0/1 image) does not
   declare our service; its update service counts only with a recorded update on a unit. For it the
   gate takes a `vendor-field` evidence entry (`hxupdate attest-field-update PKG --source
   WHERE`: field evidence, not a simulator run) instead of the simulator evidence, and still
   needs the owner's decision. Without this exception the tool could install our firmware but
   never put the unit's own firmware back. Records 0/1 that equal the baseline's are not sent: the unit
   has to report its copies valid at that version (it does not report their contents). With the
   owner's decision a single damaged copy is written, and the other is left alone;
7. the way back: the same checks pass for the package that a recovery would install (the package
   itself, or the whole baseline when it lacks records). The client shows the command for it before
   it asks for the confirmation.

## Coverage

| area | status | source |
|---|---|---|
| message pipe transfer layer, stream (window, seq, ack, close, abort) | done | spec 08 §6.1–6.2 |
| service selection, raw update commands 1–10, 13, states, chunk status rules | done | spec 08 §7.2–7.4 |
| reference unit: partition map, open/finish effects, chunk rules, twin rule, idle/active states, start-up checks, panel reflash loop, loader policies | done | spec 08 §7.4, §7.8; spec 09 §2.1; spec 06 §2 |
| power cuts before every request / inside every chunk, model and USB/IP | done | — |
| transports: in-process, USB/IP (sim `usbip::client`), nusb (real unit, gated) | done; nusb run on one unit (below) | — |
| fuzzing: unit side, client side, decoders | done | — |
| run against the maker's firmware in the simulator | done (PROTOCOL.md §2a); the maker's package is not in this repository | — |

The update protocol was learnt by static analysis and in the simulator, and compared with USB recordings of
the maker's own program updating one unit. hxupdate has read from that unit and has once written the maker's
own, unchanged data records to it. It has never written a host firmware to a unit, and no firmware of this
project has run on one. One run on one unit proves nothing for others. For one command to a real unit our
records do not say which program sent it. Client choices and ADRs: `PROTOCOL.md`.
