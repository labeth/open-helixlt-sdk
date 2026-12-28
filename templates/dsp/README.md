# DSP firmware template

Hello-world firmware for one ADSP-21469 of the Helix LT, in C and a little assembly, built with
open-sharc-toolchain and the register header of `crates/adsp2146x-defs`.

What it does:

- Core clock to 450 MHz (`src/pll.c`, spec 03 §1, HWR Listing 23-2).
- Host link: OHL, our own protocol (`docs/link-protocol.md`, spec 03 §4 requirements), in the
  DSP-side library `ohl/`:
  - `ohl/ohl.c`: frames (marker, header, CRC-32), go-back-N retransmission, window, restart
    handshake, message stream; the same rules as `helixlt_bsp::ohl` (Rust, host side);
  - `ohl/ohl_dma.c`: transport with chained DMA and no per-word interrupt: the SPI port receives
    into a 16-frame ring, the SPIB port (routed by SRU2 to the same DPI pins) transmits from a
    4-frame ring; frames are found by marker and CRC; `ohl_dma_fault` puts fault frames into
    every transmit buffer and raises the ready line.
- Ready line (spec 03 §2): FLAG3, driven high at start and low once the link runs
  (`src/ready.s`).
- Messages (SDK types, `ohl/ohl.h`): hello (0x8001, {template version}) once frames arrive;
  echo request 0x0002 answered with 0x8002 and the same payload.
- Audio pass-through (`src/audio.c`): SPORT0 A receives, SPORT1 A transmits, external bit clock
  and frame sync, routed through the SRU from the DAI pins in `include/board_dsp.h`. The output pin is
  off (`AUDIO_DRIVE_DOUT`).
- Pins (`src/pins.c`): every DAI and DPI pin is an input from the start, except the link's MISO.

## Build

`cargo xtask build --only dsp` runs the host test of the protocol library (`test/ohl_test.c`
with the host's `cc`: known-answer frame shared with the Rust implementation, delivery over a
lossy channel), runs it and the ready line test (`test/ready_test.c`: pins held low from outside) in
the SHARC simulator, then compiles `src/` and `ohl/` with sharc-cc / sharc-as, links with crt0 and
libsharc-rt, checks the image with `sharc-loopcheck --strict-dag`, and writes
`target/images/dsp.ldr` (32-bit SPI-slave boot stream, spec 03 §3.1).
The stream is larger than what the host template builds in, so the host boots it from package
record 2 (`cargo xtask run`, or `helixlt-sim run --package target/images/dev.hxf`).

Assembly is built with `sharc-as --strict-dag`. No DAG register (I, M, L, B) may be the data
of a memory access through its own DAG, for loads as well as stores (toolchain
docs/assembler.md rule R1; PGR 9-13, 9-56, 6-15). Save a DAG1 register through a data
register (`R2 = I0; DM(I7, M7) = R2;`), or through a DAG2 pointer.

## Board facts that are not known (all in `include/board_dsp.h`)

- Which DSP pin is the ready line (spec 03 §2: FLAG2 or FLAG3; FLAG3 assumed, FLAG2 held high).
- Every DAI pin of the converter interface, the clock master, word length and format (spec 05
  leaves the DSP-side audio routing open). Placeholders, I2S, 32-bit; no DAI pin is driven.

Sources: open-helixlt spec 03 §1–§4, spec 05; ADSP-214xx HWR rev 1.1 (SPI §16 incl. "Full
Duplex Operation", DMA TCBs Tables 3-14/3-16 and 3-35, SPI chained start 16-26, SRU2/DPI
routing Appendix A, PMCTL Table A-7 and Listing 23-2, SPORT, SRU); PGR rev 2.4.
