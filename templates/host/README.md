# Host firmware template (LPC4350, Cortex-M4 + Cortex-M0APP)

Hello-world firmware for the host controller, in Rust, on `helixlt-bsp` (feature `host`),
`lpc43xx-hal` and `lpc43xx-pac`. Build with `cargo xtask build` (or `--only host`); run in the
simulator with `cargo xtask run`.

| step | what | spec |
|---|---|---|
| 1 | board into its start state (chosen by us, not checked on a unit): DSP resets held, DSP chip selects high, I2S transmitter muted, EXT AMP open, display off, panel in reset | REQ-SDK-021 |
| 2 | console on USART2 (115 200 8N1) | spec 02 §7 |
| 3 | LCD test pattern (colour bars, grey ramp, border) in SDRAM, LCD started | spec 07 §1 |
| 4 | SDK mailbox initialised, M0APP released, hello + echo exchanged | ADR-SDK-MAILBOX, spec 02 §5–6 |
| 5 | panel started, READY awaited, LED 0 blinked red three times through LED commands (with the hold-off and pacing of `host::panel::Config`) | spec 06 |
| 6 | DSP stream from package record 2 (or built in when ≤ 96 KiB): both DSPs booted over SPI, OHL links started on GPDMA at the spec 03 §2.1 rate, hello received and echo (0x0002 → 0x8002) answered by both | spec 03, docs/link-protocol.md |

Each step prints `host-template: <step>: ok | skipped (...) | FAIL <reason>`, then
`host-template: done failures=N`. With feature `semihosting-exit` (set by `cargo xtask run`)
the simulator exits with N; never enable it for a unit.

Layout (`m4/memory.x`, `m0/memory.x`): M4 code and vectors in local SRAM bank 1
(0x1000_0000), data and stack in bank 2 above the loader's 0x280 bytes, frame buffers at
0x2800_0000 (SDRAM, set up by the resident loader), M0 image at 0x2000_0000 (embedded in the M4
ELF), mailbox at 0x2000_F000. Outputs: `target/images/host.elf` (all load segments) and
`host.img` (spec 02 §4.1 image, checked with hxpkg).

## Bring-up probe (`probe/`)

**Do not run it on a unit** (`docs/bringup-probe.md` says why). A separate image that writes no stored
memory, meant for a first look at a real unit later (owner decision): it reports pins,
clocks, SDRAM size, switch idle levels, ADC0 channels and the DSP ready line and link phase over
USB (vendor interface, pid.codes test ID) and the console. What it touches, the risk analysis and
the recovery path: `docs/bringup-probe.md`. Build and run in
the simulator: `cargo xtask probe --sim`.

## Link test

`cargo xtask link-test` builds the `link-test` variant (DSP boot and links only, links started
at 400 ms) and runs it in a reduced simulated board with `--link-slip` on both DSPs; it runs in
CI.

## Passing the program on

`rustc.sh`, named in `.cargo/config.toml`, keeps the names of your home directory and of cargo's out of the
program; a build without it leaves them there, with your account's name. A project that lies outside the
home directory still shows its own path. `RUSTC_WRAPPER` in the environment switches the script off. To
be sure, `grep -c "$HOME" FILE` on what you pass on has to print 0.
