# Open questions

What only a real unit can answer, ranked by harm and with the least risky way to find out:
[unknown-on-a-unit.md](unknown-on-a-unit.md).

## lpc43xx-pac / lpc43xx-hal / helixlt-bsp / templates/host / xtask

- UM10503 rev 1.7 Table 187 prints SFSP9_3 at offset 0x49C, out of sequence (SFSP9_2 0x488,
  SFSP9_4 0x490). The SDK uses 0x48C (0x80·group + 4·pin, the SVD agrees). Check on silicon or a
  later manual revision. GPIO4[15] (P9_3, spec 02 §8.8) depends on it.
- The Keil.LPC4300_DFP pack has no licence file; LPC43xx.svd carries NXP's "illustrative
  purposes, AS IS" notice. So neither the file nor the code made from it is in this repository;
  `scripts/registers.sh` fetches the pack from its public source and makes the code locally.

- USART2 (console) and USART3 pins are not mapped in spec 02 §8.8; `host::Board::take` configures
  the console at register level only. A unit needs the SCU functions for its TX/RX pins.
- Panel link timing beyond spec 06, from panel-MCU model runs: hold-off ≈ 0.43 s after reset
  before the first host message, message pacing, touch ≥ 70 ms, ISP echo interleaving, PWM
  brightness saturating with MCR = 0. Implemented/documented in `helixlt-bsp` (`host::panel`
  `Config`, `panel_link::isp`) and `lpc40xx-hal::pwm`; spec 06 should state them once verified.
- Byte order of the `.ldr` file the open toolchain writes vs. "stream words" of spec 03: the
  BSP's `host::dsp::boot` takes stream words; the template loader must convert accordingly.

- USB strings: spec 08 §2 lists the maker's manufacturer and product strings; the SDK default
  (`helixlt_bsp::usb::Strings::sdk_default`) uses neutral names. VID/PID and all descriptor
  bytes are kept verbatim. Whether host software needs the maker's strings is open.
- USB speed: in the simulator the device enumerated at full speed (PORTSC1.PSPD read != 2 after
  bus reset) although the USB/IP side reported high speed: check the HS handshake path.
- DSP ready line: which DSP pin the host reads is not known (spec 03 §2: FLAG2 or FLAG3, UNVERIFIED),
  nor what else sits on the two pins. In runs in the simulator, not measured on a unit, the maker's
  firmware drives both pins high at start, drops only FLAG3 when it is ready and keeps FLAG2 high. So
  `templates/dsp` signals ready on FLAG3 and keeps FLAG2 high (board_dsp.h). If the line is FLAG2
  after all, the host reports that the DSP is not ready, holds the DSPs in reset and starts no
  link (`cargo xtask link-test` checks this). At the first contact with a unit: measure both pins
  before own DSP code drives either.
- Tag 0x3 (16-bit init) payload: spec 03 §3.2 rotates the halves for the streams of the maker's package;
  open-sharc-toolchain's sharc-ldr packs per the ADI loader manual and must not be rotated.
  `host::dsp::boot` takes `Tag3Order` for this.
- Unit serial number source (spec 11) is not read by the template: the M4 passes 0 to the M0.
- I2S0 and GPDMA: I2S0's DMA requests are muxed onto GPDMA peripheral lines 9/10 together with
  SSP0 (UM10503 Table 97, DMAMUXPER9/10), which carries the DSP 1 link. USB audio on I2S0 is
  therefore FIFO-interrupt driven (spec 05 §3.2 agrees); the HAL offers DMA only for boards
  without the SSP0 link.
- DSP link word alignment: in the simulator the DSP template's transmit frames arrive one
  32-bit word early on DSP 1 and offset by one 16-bit frame on DSP 2 (the DSP SPI slave keeps
  its word counter across the boot with chip select held low, spec 03 §2). The host follows the
  offset in both directions (OHL frames are found by marker and CRC, docs/link-protocol.md §1). Real-unit behaviour
  of the SPI slave word boundary after boot is UNVERIFIED.
- DSP ready line level before boot (spec 03 §2: UNVERIFIED): an early run of the maker's DSP
  boot stream in the simulator had FLAG2 and FLAG3 low right after the stream; a later one had
  FLAG2 high all the time. The host relies on neither: it waits per DSP for the application's
  high→low (`host::dsp::wait_application_ready`).

- open-sharc-toolchain sharc-cc (seen in November 2026): an `if/else` whose else-branch ends a
  hardware `DO … UNTIL LCE` loop body compiles to a jump past the loop's last instruction,
  leaving the loop after one pass. It broke the DSP's run-time CRC table (every OHL frame
  invalid in both directions). `ohl.c` now uses a constant table. Fixed in the toolchain,
  with a DO-loop verifier; `cargo xtask build` uses toolchain main, so no action.

## adsp2146x-defs / templates/dsp

- HWR p. B-8 gives SPCTLN5 the address 0x819, the same as SPERRCTL5; the table uses 0x81B (the
  pattern of every other SPORT pair). Needs a check against a newer HWR revision or silicon.
- HWR Table A-6 names PICR source code 0x02 `GPTMR1I` (also used for 0x0A) while describing it as
  GP Timer 0; the table calls it `GPTMR0I`.
- HWR Figures A-86/A-87 label `PBEN03_I`/`PBEN08_I` as bits 23–18 "(con't)"; the bit boxes and
  every other SRU register follow the regular 6-bit layout, which the table uses.
- DSP-side audio wiring (spec 05 §1): spec 05 §1.1 gives DAI pins, clock master, format and word
  length, all UNVERIFIED; the converter-input (ADC) pins are not known. The template
  names the clock pins and the output of the TDM port (DAI 17, 16, 18) and a placeholder for the input,
  and drives none of them (`templates/dsp/include/board_dsp.h`).
- Link word order (spec 03 §2.1 SPI settings, docs/link-protocol.md §1): the DSP library runs
  its SPI with 32-bit MSB-first words, so the host's half-word order (bits 15..0 first) arrives
  half-swapped and is restored by `ohl_dma.c`; confirm on a unit.

## lpc40xx-pac / lpc40xx-hal / templates/panel

- The Keil.LPC4000_DFP pack (LPC408x_7x.svd) has no licence file (the LPC1700 pack with
  LPC178x7x.svd is Apache-2.0); both SVDs carry NXP's "AS IS" notice. Handled as the
  LPC43xx PAC: made locally, not distributed.
- Spec 06 §1.2 gives IOCON 0xB0 for P0.12 and P0.23, which are type A pins whose bit 5 is
  reserved, "only zero should be written" (UM10562 Table 84, UM10470 Table 84); the reset value
  0x1B0 has the bit set as well. The BSP writes 0x90 (digital, pull-up). Needs a
  correction of the specification or a confirmation.
- UM10562 port tables give type I pins (P0.27, P0.28, P5.2, P5.3) reset value 0, the SVD 0x80;
  the PAC follows the manual.
- UM10470 Table 8 gives FLASHCFG reset 0 for the LPC178x, UM10562 Table 48 gives 0x303A for the
  LPC408x and spec 06 §1.1 relies on 0x303A (FLASHTIM 3); the LPC178x PAC keeps the SVD's 0.
- The default panel target is `thumbv7em-none-eabi` (no FPU instructions), because the LPC4074
  has no FPU (UM10562 §1.2) and the exact part is unverified (spec 06 §1).
- Blink step and slot length are tick multiples of 50 µs: 0.90 ms (spec "about 0.9 ms") and
  2.15 ms (spec 2.16 ms).
## hxpkg / hxupdate

- What spec 08 §7 marks UNVERIFIED. Which parts were compared with USB recordings of one unit stands in
  `crates/hxupdate/PROTOCOL.md` §2b, the choices that hxupdate makes as the host in §3.
- How the start-up loader chooses between records 0 and 1, and whether it checks CRCs (spec 02
  §4.2, R1). The sweep shows that with a "record 0 only" loader a cut while record 0 is open
  leaves no copy that starts.
- Whether the unit bounds a write by the partition capacity (spec 08 §7.6 says it does not; the
  linter refuses oversize images and the model reports them).
- Behaviour for chunks over 4096 words (spec 08 §7.7; the client never sends them).
- Whether the unit accepts packages with fewer than 16 records (lint `incomplete` warns; §7.6
  says a package update writes every partition).
- The update service of firmware before 2.82 (PID 0x4244) is not analysed: hxupdate refuses such units.
- Our host image's update service: packages that replace records 0/1 stay "not installable"
  until the host firmware's image declares the service and has the simulator evidence (PROTOCOL.md §1a).
