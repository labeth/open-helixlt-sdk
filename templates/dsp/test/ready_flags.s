// ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
// For ready_test.c: the FLAGS register as the core reads it (a pin that is an input reads as its
// level, PGR Table A-5).
.section .text
.global _ready_flags

_ready_flags:
    R0 = FLAGS;
    // C ABI return, as in src/ready.s.
    I12 = DM(M7, I6);
    JUMP (M14, I12) (DB);
    NOP;
    RFRAME;
