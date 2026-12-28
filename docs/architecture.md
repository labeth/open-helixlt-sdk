# Architecture

| crate / dir | what |
|---|---|
| `lpc43xx-pac` | register access for the LPC4350 (M4 and M0 views), generated with svd2rust from NXP's public SVD, with fixes recorded |
| `lpc40xx-pac` | the same for the panel MCU (LPC177x/8x and LPC407x/8x) |
| `lpc43xx-hal`, `lpc40xx-hal` | small drivers: clocks, pins, GPIO, UART, SSP, GPDMA, SD/MMC, LCD, I2S, USB device, timers, inter-core mailbox |
| `helixlt-bsp` | board support from the `open-helixlt` specs: pin map, DSP link, panel link, eMMC map, LCD timing, LED/switch numbering, start state (DSP resets held, I2S0 transmitter muted; not checked on a unit) |
| `adsp2146x-defs` | ADSP-2146x register definitions for C and assembly (our toolchain), generated from one table |
| `templates/` | firmware templates: host (Rust, M4 + M0), panel (Rust), DSP (C + asm with our toolchain), each building and running in the simulator |
| `hxpkg` | update-package builder/reader per spec 01 (records, CRCs, the per-record Fletcher pair, MD5), byte-identical rebuild of any package |
| `hxupdate` | USB update and recovery client per spec 08 §6 / the update protocol; simulator first; real unit only through an explicit, logged, confirmed mode |
| `xtask` | one command builds all images → package → runs it in the simulator |

Safety rules for anything that can touch a unit: dry-run is the default; writes need an explicit
flag and confirmation; every write is preceded by a simulator run of the same package; the tool
refuses packages whose panel record version differs from the unit's (spec 06 reflash loop) and
anything touching record 3 unless forced.

## Passing a program on

The compiler puts the paths of the source files into panic messages and debug information, and a home
directory names its owner. The images of `cargo xtask build` and the tools of `cargo xtask tools`
(`target/tools/release/`) have names in place of the directories, and the build fails if one is left. The
host and panel templates bring the setting with them (`rustc.sh`), for a project that starts from one.
