/* ENGMODEL-OWNER-UNIT: FU-SDK-ADSP-DEFS
 * Test of adsp2146x_dma.h (HWR p. 3-4): index register values with the upper address bits
 * missing (simulator: low 19 bits) or present still map to the right buffer offset. Built
 * and run on the build host by `cargo test -p adsp2146x-defs` when a C compiler exists. */
#include <stdio.h>
#include "adsp2146x_dma.h"

int main(void)
{
    int fails = 0;
    /* Pretend buffer at 0xC1005 (block 2); offsets 0, 10, 255. */
    const unsigned int base = 0xC1005u;
    const volatile void *b = (const volatile void *)(unsigned long)base;
    unsigned int k;
    for (k = 0; k < 256u; k += 5u) {
        unsigned int full = base + k, low19 = (base + k) & 0x7FFFFu;
        if (dma_index_of(full, b) != k || dma_index_of(low19, b) != k)
            fails++;
        if (!dma_index_eq(low19, (const volatile void *)(unsigned long)(base + k)))
            fails++;
    }
    if (dma_index_eq(base & 0x7FFFFu, (const volatile void *)(unsigned long)(base + 1u)))
        fails++;
    printf("dma_index_test: %s\n", fails ? "FAIL" : "ok");
    return fails != 0;
}
