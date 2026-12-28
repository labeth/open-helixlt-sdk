# How to run a log-cut power-cut sweep (`hxupdate sweep-run`)

`hxupdate sweep-run` drives a log-cut sweep against the firmware simulator and writes the
results file that `hxupdate attest-sweep --plan logcut` reads. The rules the results must meet
are in `crates/hxupdate/PROTOCOL.md` §4; this page is about running the sweep.

## 1. What you need

- **The package** you sweep (`PKG.hxf`).
- **One parent run**: a complete update of PKG against the simulator from power-on, with its
  eMMC writes logged:

      helixlt-sim run --exact --emmc BASE.img --inputs EMPTY --usbip 127.0.0.1:3240 \
          --emmc-write-log parent/emmc.wlog --forever > parent/sim.log 2>&1 &
      hxupdate update PKG.hxf --usbip 127.0.0.1:3240 --sim-log parent/sim.log \
          --log parent/update.log
      wait    # the simulator ends by itself: `host m4 stopped: ResetRequested`, exit status 3

  Do not stop the simulator after the update: the unit still writes its end phase until the
  firmware resets it. The driver and the gate refuse a parent run that was stopped by a signal.
  The client must be the one the sweep uses (one sweep is evidence for one client). `BASE.img` is the image the update started
  from; keep it unchanged, every cut is rebuilt from it.
- **The verdict rules** (`helixlt-sim run --verdict RULES`) that classify a boot of your
  firmware: they name the milestones the gate looks for (`update-mode-forced`, `normal-boot`,
  and `service-reply` on the simulator's `usb-data-in` condition: the unit answered a client).
- **The keys file** (`helixlt-sim run --inputs KEYS`) that holds your firmware's recovery keys
  at power-on (the simulator reports them as `run-config: switches=…`).
- The simulator binary on the commit the parent ran on (every log of a sweep must name one
  simulator commit), with `run --verdict-hold` and `run --emmc-write-log` (the driver refuses a
  simulator without them).

The rules and keys depend on the firmware; keep them with the firmware, not in this
repository. The driver takes them as paths.

## 2. The configuration

One `key = value` per line; `#` starts a comment. Relative paths are taken from the
configuration file's directory. Paths may not contain white space (the results file
separates its words with it).

    # the sweep of PKG 1.2
    out = sweep-out
    package = PKG.hxf
    base-image = BASE.img
    write-log = parent/emmc.wlog
    parent-log = parent/sim.log
    parent-update-log = parent/update.log
    rules = /path/to/firmware/verdict.rules
    keys = /path/to/firmware/recovery-keys.txt
    known-sites = /path/to/firmware/known-sites.txt
    sim = nice -n 19 ionice -c3 /path/to/helixlt-sim
    client-args = --service-port 0x1234 --client-port 0x5678
    jobs = 5
    port-base = 3400

| Key | Default | Meaning |
|---|---|---|
| `out` | required | Output directory (created). |
| `package`, `base-image`, `write-log`, `parent-log`, `parent-update-log` | required | The package and the parent run. |
| `rules`, `keys` | required | The verdict rules and the recovery keys file. |
| `known-sites` | required | The known-sites file the sweep will be recorded with (`known-sites.md`). |
| `sim` | required | The simulator command: program and leading words. |
| `client` | this `hxupdate` | The client command. |
| `client-args` | none | Words added to every `update` and `inspect` call (e.g. the USB ports). |
| `jobs` | 2 | Parallel simulator runs; also the number of USB/IP ports used. |
| `port-base` | 3240 | First USB/IP port; ports `port-base` … `port-base + jobs - 1`. Refused inside the range from which the system gives ports to any program's connections (`/proc/sys/net/ipv4/ip_local_port_range`): such a connection keeps a simulator from listening. |
| `export-timeout` | 10800 | Seconds to wait for the device to be exported before giving up on a run. |
| `boot-timeout` | 21600 | Seconds a normal boot may run before it is stopped. |
| `stop-timeout` | 600 | Seconds a simulator may take to stop after SIGTERM before it is killed. |
| `poll` | 2 | Seconds between checks for the export and for finished processes. |
| `with-host` | false | The update writes records 0/1 (as `cut-plan --with-host`); every client call then has the option that sends them. |
| `rescue` | none | A package with the rescue image in record 0, which did the parent's update (§8). Needs `with-host = true`. |
| `undo` | false | An install with the rescue image: the recoveries write the package of `maker` back instead of completing the install (§8). |
| `by-maker` | false | The maker's firmware did the parent's update, started by the image of `rescue` after its time (§8). Needs `--chip-restarts` in `run-args`. |
| `maker` | none | The maker's whole package. Needed for every install of an image of ours, whose writer it names, and for a rescue image that another one writes (§8). |
| `sim-repo` | none | The simulator's repository: the parent's commit is checked against the oldest one allowed before the first run, as `attest-sweep` does at the end. |
| `trial` | false | A test of the driver: a package that `attest-sweep` refuses as no way back to the maker's firmware is taken. |
| `run-args` | none | Options for the unit, added to every simulator run, e.g. the loader's choices (§8). Run the parent with the same. An option that the simulator does not name in its `run-config:` line is refused. |
| `density` | sample | `sample`, `every` or `random:K` (as `cut-plan --density`); the gate needs `sample`. |
| `tears` | `old,new,erased,partial@4,partial@8,partial@12,partial@16,partial@24,partial@256,garbage` | Tear modes per cut write (as `cut-plan --tears`); the gate needs the default, which is `rescue` for a sweep with an image of ours (§8). |
| `any-record` | smallest record | The record a recovery writes when the cut damaged none. |
| `only` | all | Only plan items starting with one of these words (trial runs). |
| `stages` | true | Run the stage items (`before-cmd:N`, `abort:R:0`). |
| `keep-cut-images` | false | Keep cut images after their recoveries. |
| `dsp-fallback` | false | Run a recovery again with the DSPs when it did not end `recovered` without them (see below: off, such a run fails the sweep). |
| `allow-changed` | none | Sector ranges a final image may change besides the records and the parent's own changes (as `attest-sweep --allow-changed`). |
| `images` | auto | `full`, `delta` (base image plus changed sectors), or `auto`: delta when the simulator offers it. |

`hxupdate sweep-run --config FILE [--jobs N]` runs the sweep.

## 3. What it does

1. **Plan**: the log-cut plan of the package from the write log, as `hxupdate cut-plan PKG
   --from-write-log LOG --base-image IMG` prints it (`OUT/plan.txt`). Each cut write is torn
   with every mode of `tears`. The partial splits at 4, 8, 12, 16 and 24 bytes land inside the
   small headers that decide recovery: the first 16 bytes of a partition's header sector
   (magic, version, CRC, size) and the two 12-byte copy headers of a slot (spec 09 §2.1, §3).
   A split at 256 alone never tears them. A tear that leaves the sector as an earlier tear of
   the same write does is the same cut image, so the plan leaves it out. Each one left out is
   recorded at the end of `plan.txt` as `# dropped ITEM: same cut image as ITEM`. For example,
   a data write that rewrites identical content keeps only `old`, `erased` (if the sector is
   not already erased-looking) and `garbage`. Zeroing a header drops `erased` and
   `partial@256`, which equal `new`, and keeps the splits inside the header.
   The end-store cuts (the writes after the last record, outside every record partition)
   follow `density`: with `sample` a long end phase is cut in five windows of 16 contiguous
   writes (the first, the last, and those centred at a quarter, the half and three quarters
   of the end writes; all of them when there are at most 80), so that a cut inside a
   repeated multi-write step hits every write of it. `every` cuts every end write.
2. **Cuts**: `helixlt-sim emmc-cut --erased-byte 0x00` for every `logcut:` item (the plan's
   duplicate check assumes that erased value; `0xff` for the tear `erased-ff`, §8). The provenance line is kept in
   `OUT/cuts/ITEM/cut.prov`. Each distinct cut image is kept once, as `OUT/images/SHA.img`.
   When the simulator offers `emmc-cut --plan`, the cuts are built in batches (one pass over
   the write log per batch: all deltas at once, or 64 full images). A batch that fails is
   retried cut by cut, so one bad cut does not stop the others.
3. **Recoveries**: one per cut image and damaged record. The simulator starts from the cut
   image with the keys held, without the DSPs (`--no-dsp`), with the verdict rules, and exports
   the unit over USB/IP. The client then runs `update OUT/sub/recR.hxf --reduced-inspect
   --no-reset` (no cmd 10 in update mode), and the driver stops the simulator, the power cycle,
   where `recR.hxf` is a package holding only record R, the record the cut damaged. A cut that
   damaged no record (an end-store cut) joins a recovery of the same image. Without one, it
   uses `any-record`. Larger records run first.
   After an end-store cut the unit may ignore the keys once (`PROTOCOL.md` §4, keys ignored
   once): the run without the DSPs then ends `undecided`. The driver makes that power-on again
   with the DSPs, as a normal boot with its session (`OUT/rec/KEY-ignored`). If it started
   normally, the recovery runs from the image it left (`OUT/rec/KEY-second`), and the results
   line names both. If the keys are ignored there too, the gate refuses the line.
4. **Stage items**: `update PKG --sim-cut ITEM` from the base image, with the DSPs and no
   inputs. Then the image the cut run saved is recovered the same way. The record the recovery
   needs is read from the cut run's update log, as the gate reads it.
5. **Boots**: two cold starts per distinct final image (`OUT/boot/SHA/` and its `second/`):
   the DSPs on, an empty inputs file, the verdict rules with `--verdict-hold`. Once the device
   is exported and the boot log shows `normal-boot`, a read-only `inspect --log inspect.log
   --sim-log sim.log` runs; then the driver stops the run (SIGTERM), which writes the verdict.
   Both save the image they leave (`out.img` or `out.delta`) and their writes (`emmc.wlog`); the
   second starts from the first one's image. A start whose input image holds the same card as one
   that already ran and counted is not made again: the driver finds it by the image's hash,
   compares the two images sector by sector, and the results line names the image that start ran
   from (`boot-shared-from=`, `boot2-shared-from=`); the gate makes the same comparison. A boot that never reaches the normal start is stopped after `boot-timeout`.
6. **Results**: `OUT/results.txt`, one line per item, and `OUT/failed.txt`, the items without a
   line and why. Every line is checked with the gate's own code before it is written. A line
   the gate would refuse goes to `failed.txt` with the gate's reason, because one such line
   would refuse the whole file. The driver also records the sweep as `attest-sweep` would, in
   `OUT/check-runs.txt` (without checking the simulator commit against a repository), and
   prints that line.

**The driver's verdict** (`recovered=`): the client's update ended with exit status 0, both
boots of the final image ended `recovered` with `service-reply` after `normal-boot`, and both
sessions exited 0. The gate ANDs it with its own checks (`PROTOCOL.md` §4: the sessions bound
to their boot logs, the image chain between the boots, the whole-card compare). The boot words
name only the files that exist; a missing one makes the cut not recovered. Boot directories of
an older driver (one boot, or no `emmc.wlog`) count as not recovered: delete their `done` files.

**Whole-card compare.** The driver prints, per final image, the sectors outside the written
partitions that differ from the base image: those holding the parent run's own last write
(`parent=`), those holding what the cut left (`cut=`), those on the allow-list (`allowed=`) and stray ones (`unexpected=`, a failed cut);
and the same for the image the first boot left (shown only).

**Without the DSPs.** The gate accepts a recovery without the DSPs only when it ends
`recovered`. By default the driver leaves such a run as it is, so the gate refuses the results
file: a recovery that fails without the DSPs is either a brick or a case where the DSPs matter
to recovery, and both need a look before any sweep counts. With `dsp-fallback = true` the driver
instead runs it again with the DSPs (in `OUT/rec/KEY-dsp`) and logs that it did; that line then
names the DSP run, and the gate counts its outcome, whatever it is.

**Image deltas.** With `images = auto` (the default), the driver asks the simulator
(`run --help`, `emmc-cut --help`) whether it offers deltas (`--emmc-delta`, `--emmc-out-delta`,
`--out-delta`). If it does, every image is stored as a delta against the parent's input image:
cuts (`emmc-cut --out-delta` or `--plan … --delta`), recovery outputs (`run --emmc BASE
--emmc-delta CUT --emmc-out-delta OUT`), stage cut images and final images (`.delta`
instead of `.img`). The boots start from the base plus the final delta. Each hash line still
names the full image, and `attest-sweep` reads a delta `final-image=` against `base-image=`,
so the results lines are the same as with full images. `images = full` turns this off.

**A run that did not finish is no result.** Every simulator run ends with the line that names the image it
saved. Without it (the simulator could not start, crashed, or was killed) the run shows nothing about the
unit: the item goes to `failed.txt` with the simulator's last words, nothing is marked done, and the next
call of the driver runs it again.

**Before the first run.** The driver refuses what the record at the end would refuse whatever the cuts show:

- the parent's logs go through the checks of `attest-sweep` (complete, exact, no late call, the known sites, the
  image that wrote, the options for the unit);
- the packages of `package`, `rescue` and `maker` are those that `attest-sweep` takes for this kind of sweep;
- the client is the build that did the parent's update (not checked with `client =`), and takes `client-args`;
- the verdict rules have the milestones that the results have to show;
- a trial run of 0.1 s from the parent's card (`OUT/trial.log`) with `run-args`, `keys` and `rules`: the simulator
  takes them, is the parent's commit, names the same options for the unit, holds FS6 and FS12, and names the image
  that starts.

These can only show later:

- in every run: a boot-ROM or identity access that the known-sites file does not have, a late call, an address in
  the verdict rules that is never reached;
- in every cut: no recovery, a stray write, a recovery without the DSPs that does not end `recovered`, keys that
  are ignored twice, an unreadable sector that stays so;
- in way back (b): no recovery through the failed start for one kind of damage to record 1;
- a simulator, client, rules file, known-sites file or package that is replaced while the sweep runs, a full disk;
- at `attest-sweep`: no `--no-dsp-evidence`, and without `sim-repo =` a simulator that is too old.

So begin with a few cuts of each kind (`only =`) and read `results.txt`, `failed.txt` and the last lines of the output.
The finished steps count in the whole sweep with the same `out`.

## 4. Resuming and disk

Every finished step leaves a `done` file. Run the same command again to continue after an
interruption: finished cuts, runs and boots are kept. To redo a step, delete its `done` file.
They belong to one set of `run-args` (`OUT/run-args.txt`): with other ones the driver stops and asks for another
`out`. An `out` of an older driver has no such file and counts as made without `run-args`.
A normal start that counted also leaves a `start` file; delete that too to run the start again.

- A cut image is deleted once every recovery that needs it is done (the gate reads only
  `cut.prov`). If a recovery must run again, the driver builds the image again with `emmc-cut`
  and checks that it hashes the same.
- A recovery's saved image is moved to `OUT/finals/SHA.img`. When a later recovery saves the
  same image, its copy is deleted, and the results lines name the one kept. The gate hashes
  each final image once.
- A stage cut run's saved image is deleted once its recovery is done.

## 5. Recording the sweep

    hxupdate attest-sweep PKG.hxf --plan logcut --results OUT/results.txt \
        --sim-repo /path/to/open-helixlt-sim --no-dsp-evidence notes/nodsp.md \
        --known-sites /path/to/firmware/known-sites.txt

`--no-dsp-evidence` names where the equivalence of recoveries without the DSPs is shown.

## 6. The reference sweep

The gate also needs a power-cut sweep against the built-in reference unit (`usbip-reference`).
`hxupdate update --simulator --sweep` makes it in one go, one cut after the other. The driver makes
the same sweep in parallel, and goes on after an interruption:

    kind = reference
    out = reference-out
    package = PKG.hxf
    baseline = FULL.hxf
    runs = runs.txt
    jobs = 4

`baseline` is the complete package on the unit before the update. The uncut update gives the cut
set (`plan.txt`): a cut before every request and inside every chunk, the same as the one-go sweep;
its request and chunk counts must be those of the same update on the in-process model. Every job
has a reference unit of its own, and keeps its threads on one core (`taskset`; without it the sweep
is slower, not different): every transfer passes through four threads that wait for each other. Every cut leaves `OUT/cuts/NAME.txt` with the state after the cut,
whether the second update left exactly the package, the requests and chunks the unit had seen when
the power went, and the unit's violations. A failed cut is a
result too and is not tried again. Only a cut that never began (the server did not take the unit)
has no file and runs again.

The run line goes to `runs` once every planned cut has exactly one result. Every result file names
the program file, the package and the baseline; one of another program file or package, a cut-off
one, and one no planned cut has are refused. So finish a sweep with the `hxupdate` that began it.
`only = request:0 chunk:17` (whole names) makes a trial; it records nothing.

## 7. Testing the driver

`crates/hxupdate/tests/sweep_run.rs` runs the driver on the synthetic package of the log-cut
tests. It uses a stub simulator and client, which is the test binary itself. The stub prints
the documented lines (`run-config:`, `emmc-image:`, `verdict:`, `emmc-out:`, the `emmc-cut`
provenance), answers the USB/IP device-list request, and writes images. The tests check that:

- the results pass `attest-sweep`;
- a second run does nothing;
- a lost `done` file reruns only that recovery, and its reclaimed cut image is built again;
- a unit that ignores the keys once is recovered at the second power-on and counted, one that
  ignores them twice is refused;
- every recovery runs with `--no-reset`, and a parent run stopped by a signal is refused before
  anything runs;
- recoveries that brick, fail or need the DSPs, and a stage cut that does not stop, end where
  the gate expects them.
- the way back from the rescue image is recovered by the service that starts, and refused without the
  image that wrote;
- a simulator that dies, or a port of another program, gives an error and no result.

When a test fails, its folder stays, and the message names it.

## 8. The rescue image: install and way back

**Not approved: a proposal for the reviewers of the test campaign. No run of it was made with the real rescue
image; only the driver is tested, with the stub of §7.** The gate refuses every package with something of ours
for a unit, whatever these sweeps show.

Each sweep needs a card, a parent run and a configuration of its own. `VENDOR.hxf` is the maker's whole package,
`rescue.hxf` the packaged image (record 0 alone), `HOLDS.hxf` the maker's package with the rescue image in record
0 (`rescue-installed.hxf` of `hxpkg rescue-package`). Make the cards with `helixlt-sim mkemmc PACKAGE -o CARD`.

| Sweep | Card made from | `package` | Parent's client options | More keys |
|---|---|---|---|---|
| Install, written by the maker's firmware | `VENDOR.hxf` | `rescue.hxf` | `--send-host-records` | `with-host = true`, `maker = VENDOR.hxf` |
| Way back, record 0 alone (never recorded: not a whole package) | `HOLDS.hxf` | the maker's record 0 | `--rescue-unit` | `with-host = true`, `rescue = rescue.hxf`, `trial = true` |
| Way back, whole package | `HOLDS.hxf` | `VENDOR.hxf` | `--rescue-unit` | `with-host = true`, `rescue = rescue.hxf` |
| Install, undone | `VENDOR.hxf` | `rescue.hxf` | `--send-host-records` (the parent of the row above will do) | `with-host = true`, `undo = true`, `maker = VENDOR.hxf` |
| Way back by the maker's firmware (b), 1 before 0 | `HOLDS.hxf` | `VENDOR.hxf` | `--send-host-records` | `with-host = true`, `rescue = rescue.hxf`, `by-maker = true`, `run-args` with `--chip-restarts 1` |
| The same, 0 before 1 | `HOLDS.hxf` | `VENDOR.hxf` | `--send-host-records --record0-first` | the same |
| Another build of the rescue image | `HOLDS.hxf` | the new `rescue.hxf` | `--rescue-unit` | `with-host = true`, `rescue` = the old one, `maker = VENDOR.hxf` |

    package = VENDOR.hxf
    base-image = holds.img
    with-host = true
    rescue = rescue.hxf
    run-args = --loader check=crc,fallback=on,reg=0x40005000:1,reg=0x40005100:0x80680

- **Who recovers.** As long as the cut card holds the rescue image whole in record 0, that image starts, so the
  recovery runs without held keys (held, they make it start the maker's firmware), with the DSPs, and the client
  has `--rescue-unit`. On every other card the loader takes record 1, the maker's: keys held, no DSPs,
  `--send-host-records`, as in every other sweep. The install has both kinds: from the moment that record 0 is
  whole, the image just installed starts and does the recovery. Every recovery of a sweep with `rescue` writes
  the whole `package` again, as a user would.
- **Who ends a run.** A recovery by the rescue image has `--verdict-hold`: the rules may call it recovered as soon
  as it is on USB, but the run goes on until the client is done and the driver stops it.
- **Tears.** These sweeps have the set `rescue`: the usual ones at every cut write and, besides, `erased-ff` (an
  erased sector that reads 0xFF), `partial-old@256` and `unreadable`; at header sectors and in the end phase also
  `partial@13`, `@14`, `@15` (inside the size field, bytes 12 to 15) and `partial-old@N` for every N of
  `partial@N`. `unreadable` is a sector that gives a read error until it is written again: the recovery alone runs
  with `--emmc-read-error LBA+1:heal:timeout`, and at its end the sector has to be readable. The simulator's
  model of the loader (`--loader`) refuses a copy that it cannot read. A sector of the end phase is not written by a recovery. There the error stays: every
  start after it runs with it too, until one writes the sector, and the maker's normal start has to work
  without it. Of several cut writes to one such sector only the last has the cut.
- **Loader.** What the unit's own loader checks is not known, so each choice is a sweep with an `out` and a parent
  of its own. The `run-config:` line of a run names its options for the unit (`loader=`, `chip-restarts=`,
  `emmc-addressing=` and others). The parent and every other run have to name the same ones, else the sweep is refused, and
  its run line holds them (`options=`). With `--loader` the simulator names the image that started by its CRC-32 in
  the event line, and a newer one by its SHA-256 too; both have to fit. The driver asks only whether record 0 is whole. With a loader that accepts a torn image
  (`check=header`), or none that falls back, the run then shows what happens; it can end as not recovered.
- **Verdict rules.** One file for all runs of a sweep. For a card that ends with the maker's firmware `normal-boot` is
  the maker's normal start; for one that ends with the rescue image it is the start of its service. A sweep with
  `rescue` also needs the milestone `rescue-service`, on the same point of the image that wrote. It counts only in a
  run whose log names that image (`host-image:`). The addresses come from the build of the image, so the rules
  belong to the firmware's repository.
- **An install undone.** The recovery writes the maker's whole package: with `--rescue-unit` through the image just
  installed if that is whole in record 0, else through the maker's update mode with the keys. The final card has
  every record of the maker's package. The cuts are those of the completed install, in a sweep with an `out` of its
  own.
- **Way back (b).** The rescue image serves for 60 s, then the unit starts again and that start runs the maker's
  firmware from record 1. The parent run therefore needs `--chip-restarts 1` and verdict rules with a milestone
  `maker-image` on the first instruction of the maker's firmware; its log has to show both starts from record 0, the
  milestone, and every write after it. What recovers a cut depends on the card:

  | Record 0 | Record 1 | Recovery |
  |---|---|---|
  | the rescue image | valid | the maker's firmware, started in the same way; a run without it is not recovered |
  | the rescue image | damaged | the rescue image within its first 60 s; for at least one cut of each kind of damage only after the start of the maker's firmware failed |
  | anything else | any | the maker's update mode with the keys |

  The kinds of damage are: header zeroed (`erased`, or a tear with no other bytes), erased as 0xFF, mixed (old and new bytes,
  or noise) and unreadable. The driver takes the first cut of each kind for the late recovery, a torn size
  before others, and starts the client only when the simulated time (`--time-file`) is more than 60 s after the second start. The log
  has to show that the unit was still in this start then. The gate refuses a sweep in which a kind that its cuts have
  has no such recovery. A loader that accepts the torn header is a limit of that loader: the cut is
  then not recovered in the sweep, and has to be judged by hand.
- **Another build of the rescue image.** The image that is whole in record 0 recovers, the old or the new. After every
  recovery the client is asked once more, with a package of the maker's record 1 alone; the unit has to refuse it
  (cmd 4, word 5 = 2) and the card has to stay as it is.
- **Parts.** Whole packages make long plans. `only = logcut:0: logcut:1: logcut:4: logcut:end:` cuts the two host records, one
  data record and the end. Its lines are checked one by one, but such a part is never recorded as a sweep.
- **Recording.** The install: `attest-sweep rescue.hxf --plan logcut --install-by VENDOR.hxf`. The way back:
  `attest-sweep VENDOR.hxf --plan logcut --service-under-test rescue.hxf`; every run that was cut has to name the
  rescue image as the one that ran. This records two lines: `service-sweep` for the image, and `way-back-sweep` for
  the package, with the image (`host=`) and the records in the order written. Before a write to a unit that runs an
  image of ours the gate asks for the second one, with records 2 to 15, 0, 1. A sweep of the data records alone, or
  one that the maker's firmware wrote, does not count there. The others are recorded under names of their own, and
  none stands for another:

  | Sweep | Options of `attest-sweep PACKAGE --plan logcut` | Target |
  |---|---|---|
  | Install, undone | `rescue.hxf`, `--install-by VENDOR.hxf --undone` | `install-undo-sweep` |
  | Way back (b), either order | `VENDOR.hxf`, `--started-by rescue.hxf` | `maker-way-back-sweep` |
  | Another build | the new `rescue.hxf`, `--self-update-by` the old one | `self-update-sweep` |

  The gate asks for both install sweeps before an install (which it refuses all the same). It asks for neither of the other two, and
  counts them for no write to a unit. The way back of record 0 alone cannot be recorded: only the
  maker's whole package is a way back. `sweep-run` prints what it checked in the same form at its end.

Not covered: cuts by a reset of the host alone, and a sector that stays unreadable after it is written (`stuck`) or
fails in another way than a time-out; both belong to the scenarios of the firmware's own runner. The refused write
to record 1 shows what the client does with the unit's answer, not what the unit does with a client that ignores it.
