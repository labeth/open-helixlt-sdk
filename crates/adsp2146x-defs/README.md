# adsp2146x-defs

<!-- ENGMODEL-OWNER-UNIT: FU-SDK-ADSP-DEFS -->
<!-- ENGMODEL-LINKS: IF-SDK-DEFS, DO-SDK-DSP-HEADERS -->

ADSP-2146x SHARC register definitions for C, assembly and Rust, generated from one table.

- `table/adsp2146x.toml`: the single source. Every entry cites its manual page or table.
- `include/adsp2146x.h`: one header for the open toolchain's C compiler (`sharc-cc`) and
  assembler (`sharc-as`, which runs a C-like preprocessor and defines `__ASSEMBLER__`). C-only
  parts (the `p<REG>` volatile pointers, `ADSP_FIELD_VAL`) are under `#ifndef __ASSEMBLER__`.
- `include/adsp2146x.inc`: the same integer symbols as `.equ NAME, value` lines.
- `src/generated.rs`: Rust constants (`reg`, `field`, `code`) and the tables `REGS`, `FIELDSETS`.

Regenerate after editing the table: `cargo run -p adsp2146x-defs --features gen --bin gen`.
`cargo test -p adsp2146x-defs` fails while a generated file is stale.

## Naming

| symbol | meaning |
|---|---|
| `SPICTL` | IOP register address (manual mnemonic) |
| `pSPICTL` | C: `(volatile unsigned int *)` to it |
| `SPICTL_SPIEN` | field mask; `_SHIFT` lsb; `_WIDTH` width (multi-bit fields only) |
| `SPCTL_SLEN` | a field set shared by numbered registers is named without the `x` (SPCTL0..7); field names keep the manual's lowercase `x`/`y`/`n`/`k` placeholders (`SPIFLG_DSxEN`) |
| `MODE1_CBUFEN`, `FLAGS_FLG3O`, `IRPTL_P1I` | core system register bits (PGR appendix A) |
| `SRU_CLK_SRC_*`, `SRU_DAT_SRC_*`, `SRU_FS_SRC_*`, `SRU_PIN_SRC_*`, `SRU_MISC_SRC_*`, `SRU_PBEN_SRC_*` | SRU source codes of groups A–F |
| `PICR_SRC_*` | programmable-interrupt source codes for the PICRx fields |
| `IVN_*` | core interrupt vector number (vector at IVT base + 4·IVN) |

## Coverage

- Registers: all 815 memory-mapped IOP registers of HWR appendix B (addresses, resets,
  descriptions).
- Bit fields: 153 field sets covering 336 registers: HWR appendix A bit tables (system control,
  PMCTL, external port, AMI, SDRAM/DDR2, link ports, PWM, FFT/FIR/IIR, MLB, watchdog, RTC,
  SPORT (SPCTLx, SPCTLNx, SPMCTLx, SPERRCTLx), IDP, ASRC, PCG, S/PDIF, SPI/SPIB, UART, TWI,
  timers) and, for registers without a bit table, the register figures (PICR0–3, SRU_CLK0–4,
  SRU_DAT0–5, SRU_FS0–4, SRU_PIN0–4, SRU_PBEN0–3, SRU2 DPI routing).
- Core: MODE1, MODE2, ASTATx/y, STKYx/y, FLAGS, IRPTL/IMASK, LIRPTL, BRKCTL, EMUSTAT, EEMUSTAT
  bits (PGR appendix A); vector numbers and latch bits (PGR Table B-2, Tables A-12/A-13).
- Codes: SRU groups A–F sources (HWR Tables A-76 to A-81), PICR sources (HWR Table A-6).

Not covered (figures whose text rendering lost the bit ranges, or tables that did not pass the
consistency checks): SRU_CLK5, SRU_DAT6, SRU_EXT_MISCA/B, SRU_MISCx, DPI group sources (HWR
Tables A-112 to A-114), SRCCTLx (A-94, mode-dependent overlapping fields), the second PCG_PWx
table (A-99, one-shot mode), FFT_MACSTAT and DADDRESS (no matching register in appendix B).
DDR2CTL3 and IDP_PP_CTL come from their figures because their tables overlap.
Add them by hand with a citation.

## Errata applied (each noted in the table)

- `SPCTLN5`: HWR p. B-8 lists 0x819 (the address of `SPERRCTL5`); the table uses 0x81B, the
  pattern of every other SPORT pair.
- PICR source 0x02: HWR Table A-6 names it `GPTMR1I` (as 0x0A) but describes it as GP Timer 0;
  the table names it `GPTMR0I`.
- `SRU_PBEN0/1`: the figure labels `PBEN03_I`/`PBEN08_I` "(23–18) (con't)"; the fields follow
  the regular 6-bit layout (PBENn at 6·((n−1) mod 5)), as the figure's bit boxes show.

## How the table was made

Drafted mechanically from a text rendering of the public manuals (`pdftotext -layout`), then
checked: field sets must not overlap and must fit 32 bits; SRU destination fields must follow
the regular 5/6/7-bit layout; register addresses are checked against the manual text when
`ADSP_HWR_TXT` points at it (`tests/table.rs`). The drafting scripts are not part of the SDK.

Sources: ADSP-214xx SHARC Processor Hardware Reference rev 1.1 (HWR) appendices A and B; SHARC
Processor Programming Reference rev 2.4 (PGR) appendix A and Table B-2.
