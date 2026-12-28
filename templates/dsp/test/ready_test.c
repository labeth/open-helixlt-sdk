/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
 * Test of src/ready.s in the SHARC simulator (`cargo xtask build --only dsp`), on a bare core whose
 * flag pins are all held low from outside. The ready line must be driven high from the start all
 * the same: a low level tells the host that the link runs. */
#include <stdint.h>
#include "board_dsp.h"

void ready_init(void);
void ready_assert(void);
uint32_t ready_flags(void);

#define OUTPUTS (READY_FLAG_OUTPUT | HIGH_FLAG_OUTPUT)
#define VALUES  (READY_FLAG_VALUE | HIGH_FLAG_VALUE)

/* 0x600D0000 | a bit for each failed check. */
volatile uint32_t ready_test_result = 0xBAD;

/* TRLC-LINKS: REQ-SDK-030 */
int main(void)
{
    uint32_t fails = 0;
    /* The premise: both pins are inputs and read low. */
    if ((ready_flags() & (OUTPUTS | VALUES)) != 0u) fails |= 1u;
    ready_init();
    if ((ready_flags() & (OUTPUTS | VALUES)) != (OUTPUTS | VALUES)) fails |= 2u;
    ready_assert();
    if ((ready_flags() & (OUTPUTS | VALUES)) != (OUTPUTS | HIGH_FLAG_VALUE)) fails |= 4u;
    ready_test_result = 0x600D0000u | fails;
    return fails != 0u;
}
