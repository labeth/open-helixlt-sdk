// ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
// Ready line to the host (spec 03 §2: active low after boot), on a core FLAG pin chosen in
// board_dsp.h. FLAGS bits: FLGn value, FLGnO output select (PGR Table A-5).
#include "board_dsp.h"

.section .text
.global _ready_init
.global _ready_assert

// Make both flags outputs, driving high (not ready). HIGH_FLAG stays high. While a flag is an input,
// FLAGS reads as the pin's level, so a "bit set" of the output select would write that level back as
// the value: with the line low, the pin would drive low (ready) from here on. Hence the select is
// written from a register that still holds the value 1.
_ready_init:
    R0 = FLAGS;
    R1 = (READY_FLAG_VALUE | HIGH_FLAG_VALUE);
    R0 = R0 OR R1;
    FLAGS = R0;
    R1 = (READY_FLAG_OUTPUT | HIGH_FLAG_OUTPUT);
    R0 = R0 OR R1;
    FLAGS = R0;
    // C ABI return (open-sharc-toolchain docs/abi.md, "Return sequence"): the caller used
    // CJUMP, which does not push the PC stack, so RTS must not be used here.
    I12 = DM(M7, I6);
    JUMP (M14, I12) (DB);
    NOP;
    RFRAME;

// Drive the ready flag low: the host may start the link.
_ready_assert:
    bit clr flags READY_FLAG_VALUE;
    // C ABI return (open-sharc-toolchain docs/abi.md, "Return sequence"): the caller used
    // CJUMP, which does not push the PC stack, so RTS must not be used here.
    I12 = DM(M7, I6);
    JUMP (M14, I12) (DB);
    NOP;
    RFRAME;
