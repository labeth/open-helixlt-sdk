# lpc40xx-pac

<!-- ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-PAC -->
<!-- ENGMODEL-LINKS: IF-SDK-PAC-LPC40XX, DO-SDK-SVD -->

Register access for the Helix LT panel controller, an NXP LPC408x/407x or LPC178x/177x part (spec 06
§1; the exact part is unverified). Feature `lpc407x` (default) or `lpc178x` selects the family;
its items are re-exported at the crate root. `rt` adds the interrupt vector table for cortex-m-rt,
`critical-section` adds `Peripherals::take()`.

## Generation

`src/lpc407x`, `src/lpc178x` and `device-*.x` are not in the repository: `scripts/registers.sh`
fetches the packs, checks them and makes the code (before the first build, and with `--update`
after a change of `patches/`). It calls
`./regen.sh <LPC408x_7x.svd> <LPC178x7x.svd>`, which rebuilds `src/lpc407x/` and `src/lpc178x/` from
NXP's SVD files and the patches in `patches/`, then `rustfmt`s them. Tools: svd2rust 0.37.1
(`-m --field-names-for-enums --target cortex-m`), svdtools 0.5.0, form 0.13.0.

| file | source | sha256 |
|---|---|---|
| `LPC408x_7x.svd` (v0.9) | CMSIS pack Keil.LPC4000_DFP 2.2.2, `SVD/` | see `svd.sha256` |
| `LPC178x7x.svd` | CMSIS pack Keil.LPC1700_DFP 2.7.2, `SVD/` | see `svd.sha256` |

Packs: <https://www.keil.com/pack/>. The SVD files are not in this repository. The LPC1700 pack
is distributed under the Apache-2.0 licence (its `LICENSE`); the LPC4000 pack carries no licence
file, and both SVD files carry NXP's "supplied AS IS" notice. The generated code describes register
layouts (facts of the parts, as in the user manuals) but is not distributed here, because the terms
of the LPC4000 pack are not stated; see `docs/open-questions.md`.

## Patches (each cites the user manual)

The IOCON types and reset values were compared pin by pin with UM10562 and UM10470 §7.4.

| patch | what |
|---|---|
| `common.yaml` | drop `RESERVED` pseudo-fields (some overlap real fields); PWM MR0–MR6 as seven registers (UM10562 Table 554, UM10470 Table 558); GPDMA channel `CONFIG%s` → `CCONFIG%s` (collided with DMACConfig; UM10562 Table 693, UM10470 Table 691); drop enumerated values whose names are truncated duplicates (SYSCON SCS, USBCLKSEL, RTC CCR, UART4 LSR/SYNCCTRL, CAN1 ICR, EMC DynamicReadConfig) |
| `syscon-lpc407x.yaml` | `PCONP0` → `PCONP`; reset values FLASHCFG 0x303A, CCLKSEL 1, PCLKSEL 4, PBOOST 3 (UM10562 Tables 9, 48) |
| `syscon-lpc178x.yaml` | PLL register names as in the LPC408x crate (`PLLCON%s` …); reset values CCLKSEL 1, PCLKSEL 4 (UM10470 Table 8) |
| `iocon-lpc407x.yaml` | 28 IOCON registers whose fields or reset value differ from the pin's IOCON type (types D/A/I/W, UM10562 §7.4 Tables 76–81 and 82–90): e.g. P0_12/P0_13/P0_23–P0_25/P1_30/P1_31 had only FUNC (type A), P1_14/P1_16/P1_17 type W (ADMODE, FILTR), P2_10–P2_13 had only FUNC (type D) |
| `iocon-lpc178x.yaml` | the same check against UM10470 (22 registers; P1_14/16/17 are type D on these parts) |

## Coverage

All peripherals of both SVDs. Checked against the manuals for the registers the panel firmware
uses (spec 06): SYSCON clocks/PLL0/PCONP, IOCON (every pin), GPIO, UART0, I2C0, PWM1. Other
peripherals are as NXP's SVD describes them, unchecked.
