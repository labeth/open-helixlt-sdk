/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
 * Core clock: CLKIN 25 MHz × 18 ÷ 2 = 450 MHz (spec 03 §1: PLL multiplier 18, divider 2;
 * CLKIN UNVERIFIED). Before this the core runs at the reset PLL setting from the CLK_CFG
 * pins (150 MHz in the simulator).
 *
 * VCO programming, first method of HWR §23 "Multiplier and Post Divider Programming Model"
 * (Listing 23-2): set PLLM/PLLD with DIVEN, enter bypass with DIVEN clear, wait 4096 CLKIN
 * cycles for lock, leave bypass, wait 15 core cycles. PMCTL fields: HWR Table A-7
 * (PLLM 5–0: VCO = 2·PLLM·CLKIN with INDIV = 0; PLLD 7–6: 00 = ÷2; DIVEN bit 9; PLLBP bit 15).
 */
#include "board_dsp.h"

#define REG(a) (*(volatile unsigned int *)(a))

/* TRLC-LINKS: REQ-SDK-030 */
void pll_init(void)
{
    unsigned int v = REG(PMCTL);
    v &= ~(PMCTL_PLLM | PMCTL_PLLD | PMCTL_INDIV);
    v |= ADSP_FIELD_VAL(PMCTL_PLLM, PMCTL_PLLM_SHIFT, 18) | PMCTL_DIVEN; /* PLLD 00 = ÷2 */
    REG(PMCTL) = v;
    v |= PMCTL_PLLBP;
    v &= ~PMCTL_DIVEN;
    REG(PMCTL) = v;
    /* ≥ 4096 CLKIN cycles: in bypass the core runs from CLKIN, one or more cycles per pass. */
    for (volatile int i = 0; i < 4096; i++) {
    }
    /* Leave bypass from the value written above rather than re-reading PMCTL as Listing 23-2
     * does (the re-read returned the old PLLM in the simulator; the written value is the
     * same on hardware). */
    v &= ~(PMCTL_PLLBP | PMCTL_DIVEN);
    REG(PMCTL) = v;
    for (volatile int i = 0; i < 15; i++) {
    }
}
