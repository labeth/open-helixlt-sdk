# Bring-up probe

> **Do not run this on a unit**, by no way: no update package, no debug port, no USB boot ROM. It drives
> pins of the host controller and of both DSPs. For none of them is it recorded how it is known that the
> pin is an output of that chip on this board (`not recorded` in docs/driven-pins.txt), and two outputs
> that work against each other can damage a unit. It has run in the simulator only, and the simulator
> does not show such damage.
>
> This note goes when every pin the probe drives has a source in docs/driven-pins.txt, each statement
> in section 2 has one too, and the owner has decided. Until then `cargo xtask probe` builds it for the
> simulator only, and `hxupdate` refuses a package that holds it.

`templates/host/probe` is meant to be the first image that runs on a real unit. It surveys the board,
has no code that writes the eMMC or a flash, and reports what it finds as text on the console (USART2)
and over USB. Each item answers an open real-unit question from `docs/open-questions.md` or from the
specs' UNVERIFIED notes.

Build: `cargo xtask probe --sim` builds the probe with the DSP probe stream built in and runs it in the
simulator (see "Simulator scenario" below). Without `--sim` it ends with the reason above. The image is
`target/images/probe-sim.elf` / `probe-sim.img`, in the host-image format of spec 02 §4.1.

## 1. What it reports

| key | what | answers |
|---|---|---|
| `loader.sfs.G` | SCU pin function byte of all 16 × 32 pins, as the resident loader left them (read before the board is touched) | console pins (USART2/USART3 unmapped, spec 02 §8), anything else the loader set up |
| `loader.gpioN` | GPIO DIR and PIN of ports 0–7, as left by the loader | board ID straps, pull-up levels of unused inputs |
| `loader.usartN` | UART LCR and FDR of USART0/UART1/USART2/USART3 as left by the loader | which UART the loader uses (the console) |
| `cgu.*` | PLL0USB, PLL1, IDIVA, base clocks M4/USB0/SPIFI (raw), and the clocks the SDK derived | clock and PLL setup (spec 02 §3) |
| `emc.*`, `sdram.size_mib` | EMC control and CS0 dynamic config/RAS-CAS (raw), and the SDRAM size from an alias probe | SDRAM size (spec 02 §2: "at least 8 MiB", UNVERIFIED) |
| `switch.idle_scans` | 8 scans of the host-read switches with nothing pressed (bit *i* = switch 32 + *i*) | switch idle levels, the mux wiring (spec 10 §3.4) |
| `adc0.mean8` | mean of 8 conversions on each ADC0 channel 0–7 | pedal channel order (spec 10 §3.1): move one pedal at a time and compare runs |
| `dsp.ready_in_reset`, `dsp.boot` | both ready inputs with the DSPs in reset, the result of booting the probe DSP stream (application ready = FLAG3 high then low), and the ready inputs afterwards | the DSP ready pin and its level (spec 03 §2, open question "ready line") |
| `dspN.link`, `dspN.dsp_side` | OHL link state: the host's 16-bit frame offset, the DSP receiver's 16-bit phase (`odd_phase`) and both sides' counters | link word order and phase on the real board (docs/link-protocol.md §1) |

The DSP stream is `templates/dsp` built with `TEMPLATE_NO_AUDIO`. It sets the 450 MHz core clock,
runs OHL and answers echo and stats requests, and never routes or drives a DAI pin.

## 2. What it touches

"Expected" is what we conclude from the named source. None of it was tried on a unit.

| resource | access | what is known |
|---|---|---|
| eMMC, SPIFI flash, OTP, EEPROM | no access in the probe's code, not even a read | read in the code; expected that nothing stored changes |
| panel controller | held in reset from the start; never programmed, no ISP | no source for what the panel does while it stays in reset |
| audio | the host's I2S0 transmitter is muted and both DSPs are held in reset; the DSP stream routes no DAI pin | what the analogue outputs do meanwhile is recorded nowhere |
| EXT AMP, display | EXT AMP outputs low, display power output high | expected open and off; both levels are UNVERIFIED (spec 10 §4, spec 07 §1.4) |
| DSPs | reset, SPI-slave boot of the probe stream (spec 03 §3.3), held in reset again at the end | the stream has no code that writes a memory outside the DSP; the boot was tried in the simulator only |
| ready line | FLAG2 and FLAG3 of both DSPs driven high, then FLAG3 low | in runs in the simulator, not measured on a unit, the maker's firmware does the same |
| host switch mux | the select lines are driven through the values 0-5 (spec 02 §8.6) | the origin of the pins is not recorded |
| P1_4 | driven high (spec 02 §8.7: high in normal operation) | purpose not known |
| ADC0 | software-started conversions | the probe only reads the results |
| SDRAM (volatile) | 4 words written at 0, 8, 16 and 32 MiB and restored (nothing at or above 64 MiB); the DSP stream is copied to the start | the probe itself runs from local SRAM (memory.x) |
| USB0 | device with a vendor interface; bulk IN 0x81 returns the report, OUT 0x01 is ignored | tried in the simulator only |
| SCU, GPIO, CGU, EMC, UART registers | read; `Board::take` then sets up every pin of the SDK's pin table | the start levels are chosen by us, not checked on a unit |

## 3. USB identity (owner decision)

The probe enumerates as VID 0x1209 / PID 0x0001. That is a **pid.codes test ID, for testing
only**. Before any release, the owner must choose and request an own PID (a pid.codes
application, pending) or another ID. Strings: "open-helixlt", "bring-up probe", serial "0".
Class 0xFF (vendor). No vendor protocol is used.

## 4. Risk analysis

| risk | likelihood | effect | mitigation |
|---|---|---|---|
| the probe image replaces the vendor firmware in records 0/1, and with it the vendor update mode, which is provided by records 0/1 (spec 08 §7.1, §7.8) | **certain** if it is installed by a normal update | the unit runs only the probe; the vendor update mode is gone | **do not install it as records 0 and 1**; see §5 |
| the loader runs record 1 when record 0 fails, or the reverse (UNVERIFIED, spec 02 §4.2) | unknown | a mixed install (probe in record 0, vendor in record 1) may never reach the vendor copy | avoid mixed installs until the loader's choice is known |
| a pin assumed to be an input is an output on the board, or the reverse | not known (the pin table comes from the pin set-up of the maker's firmware, spec 02 §8.8; per pin no origin is recorded) | two outputs work against each other, which can damage the unit | none yet: this is why the probe must not run on a unit |
| the DSP boot pins differ on the unit | not known | the DSP does not boot (reported as `dsp.boot: not ready`), and other pins than meant are driven | none yet, as above |
| SDRAM size probe on a CS0 window that does not alias | not known | `sdram.size_mib: 64` reported | the probe writes only 4 words below 64 MiB and restores them |
| USB enumeration fails | not known | no USB report | the same text is on the console (USART2, 115 200 8N1; pins UNVERIFIED) |

## 5. Ways to run it later, and recovery

None of these may be used now (see the note at the top).

1. **Debugger load into RAM.** Load and start the probe through the LPC4350 debug port (SWD/JTAG), if
   the board exposes it. The probe lives in local SRAM only and has no code that writes a stored
   memory, so a power cycle is expected to bring back the vendor firmware; not tried.
2. **Not installed by an update.** A normal update writes records 0 and 1, and the vendor update
   mode lives in those records (spec 08 §7.1). Installing the probe that way removes the
   recovery path. This is excluded until either the loader's record choice is known, or the
   probe gains a chain-load of the vendor copy (below).
3. **Possible later (owner decision):** a probe in record 0 that, after the report or with
   footswitches 6 and 12 held, reads the vendor image from record 1 and starts it exactly as the
   loader would (spec 02 §4.2: read, check, copy the sections, jump with the M0 held). Read-only
   again, and the vendor update mode stays reachable through record 1. Not built: the loader's
   own fallback and CRC check are still UNVERIFIED (spec 02 §4.2), and the update's version check
   (spec 09 §2.1) would see the mixed versions.

Recovery: power off. With (1) the vendor firmware is expected to start again, because nothing stored was
written; not tried. Whether the vendor update tool still works after a unit entered update mode is
expected for the same reason, and not tried either.

## 6. Simulator scenario

`cargo xtask probe --sim` builds the DSP streams and the probe with `semihosting-exit`, then runs it in
helixlt-sim (host plus both DSPs, no panel image, no eMMC image). The scenario passes when the
console report ends with `probe: end`, the DSP boot reads `ok`, and both DSPs answer the stats
request. The simulated board answers the survey with the model's values, not the unit's, so it
tests the probe and not the board facts. A USB client (USB/IP, `--usbip`) can read the same
report from bulk IN 0x81.

## 7. What keeps the vendor recovery path (all installs)

These points are from the specifications and apply to every package, not only to the probe. Nothing
here was tried on a unit.

1. **The resident loader is in no package, and nothing in this repository writes it.** It sits in the SPIFI NOR
   flash, sets up the clocks, the SDRAM and the eMMC, and starts the host image from record 0 or
   record 1 (spec 02 §4.2). By the specifications
   the update service writes only the 16 eMMC partitions, not the loader and not the user-data
   volumes (spec 02 §4.2, spec 08 §7.8; UNVERIFIED on a unit). Which copy the loader
   starts when one is invalid, and whether it checks the image CRC, is UNVERIFIED (spec 02 §4.2).
2. **Update mode lives in the host firmware, in records 0 and 1** (one image, two copies,
   spec 01 §5, spec 09 §2.1). It is entered when the start-up check fails, or when footswitches
   6 and 12 are held at power-on (spec 08 §7.1). That check also needs the panel controller to
   report keys, and a record 3 whose panel version differs blocks both the normal start and
   update mode (spec 08 §7.8, spec 06 §2.1).
3. **The start-up check:** all 16 partition headers must be valid (magic, `size ≠ 0`,
   `size ≤ capacity`), and every version field must equal partition 0's. Otherwise the unit
   enters update mode (spec 09 §2.1). The check reads headers only; no CRC is checked.
4. **So the vendor update mode survives an install only if records 0 and 1 keep the vendor host
   image.** The package must then leave records 0/1 alone, and every record it writes must carry
   the version of the installed vendor records 0/1. Otherwise the versions differ and the
   vendor firmware stays in update mode and runs nothing else; that it takes a package again there is
   expected from spec 08 §7, not tried by us. Note
   that anything that replaces the host firmware itself (our firmware, the probe) replaces
   records 0/1 by definition. After such an install, the only update mode is the one our own
   firmware provides. It must offer the spec 08 §7 service with the §7.8 guarantees, or the
   unit can be brought back only by means outside the eMMC (debug port; the LPC4350 ISP boot
   modes, unexplored and UNVERIFIED).
5. **How the SDK tools keep records 0/1**:
   - `hxpkg build` cannot make a package without records 0/1. A manifest lists records 0, 1,
     2, … in index order with no gaps (spec 01 §4), and a subset is refused.
   - The vendor-preserving form is all 16 records, with records 0/1 byte-identical to the
     package the unit runs (the baseline). hxupdate then leaves them untouched and writes
     only records 2–15.
   - hxupdate never sends records 0/1 by default. It refuses an update whose host records do
     not match the unit's version (cmd 4).
   - `--send-host-records` is for simulator runs. For a unit it is enabled only through the
     gate, and only when all of these hold: the image declares the spec 08 §7 service
     (`hxpkg::images::HOST_SERVICE_TAG`); there is simulator evidence for that image's MD5
     (a vendor package accepted through it in update mode, plus a power-cut sweep, all
     `--exact` with 0 late calls); and the owner has decided to do it.
   - hxpkg's `host-records` lint and build rule refuse records 0/1 that are neither the
     baseline nor such a declared image, unless the package is `simulator_only`.
   - `devpkg` (`cargo xtask build`) puts our host image in records 0/1. That is fine for the
     simulator, and refused for a unit until the image has the declaration and the evidence.
6. **Consequences for installing the probe.** Not by an update package. The probe has
   no update service, so installing it as records 0/1 leaves no update mode on the unit. Keeping
   records 0/1 and adding the probe elsewhere is not possible: the loader starts only records
   0/1.
