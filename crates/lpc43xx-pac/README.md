# lpc43xx-pac

<!-- ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-PAC -->
<!-- TRLC-LINKS: REQ-SDK-001, REQ-SDK-002 -->
<!-- ENGMODEL-LINKS: IF-SDK-PAC, DO-SDK-REGISTER-ACCESS, FLOW-SDK-CHIP-ACCESS-FROM-SOURCES -->

Register access for the NXP LPC4350 host controller, generated with svd2rust from NXP's public
`LPC43xx.svd` (CMSIS pack Keil.LPC4300_DFP 2.10.2) plus the corrections in `patches/`.

| feature | view |
|---|---|
| `m4` (default) | Cortex-M4F: interrupts of UM10503 Table 75, 3 priority bits |
| `m0` | Cortex-M0APP: interrupts of UM10503 Table 76, 2 priority bits |
| `rt` | vector table / `device.x` of the selected view (cortex-m-rt) |
| `critical-section` | `Peripherals::take()` |

Peripheral addresses are identical from both cores. Enable exactly one view.

## Corrections (`patches/`)

| patch | what | source |
|---|---|---|
| common: SCU | per-pin SFS registers replaced by one array `sfs(32·group + pin)` (the SVD's overlapping arrays had clashing names and lacked SFSP2_13 and SFSP9_3) | UM10503 Tables 187–190 |
| common: enumerations | enumerations removed from 27 fields whose value names repeat (truncated names); raw field access remains | per field, see `patches/common.yaml` |
| common: SDMMC, USB0 | data FIFO register DATA (0x100) and DCCPARAMS (0x124) added | UM10503 Tables 353, 458 |
| m4: cpu | FPU and MPU present | UM10503 §1.2 (MPU, FPU) |
| m4: CREG | inter-core interrupts M0APP (1) and M0SUB (50) added | UM10503 Table 75 |
| m0 | CPU CM0, all interrupts replaced by the M0APP connections | UM10503 Table 76 |

Register offsets of all peripherals were compared with the UM10503 register overview tables
(script outside this repository); apart from the items above they agree. Bit fields are
checked per driver in `lpc43xx-hal` as they are used.

## Where the code is

`src/m4`, `src/m0` and `device-*.x` are not in the repository. `scripts/registers.sh` makes them:
it fetches the pack from its source, checks it (`SVD.sha256` pins the SVD), runs `./regen.sh
LPC43xx.svd` and compares the result with `scripts/registers.sha256`. Run it before the first
build and after a change of `patches/` (then with `--update`). Tools: svd2rust 0.37.1, svdtools
0.5.0, form 0.13.0. The generated code is never edited by hand.

SVD licence: the LPC4300 pack carries no licence file; the SVD itself carries NXP's
standard "illustrative purposes, AS IS" notice. That is why the code made from it is not
distributed here. See `docs/open-questions.md`.
