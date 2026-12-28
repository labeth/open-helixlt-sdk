/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
 * Pins at the start: every DAI and DPI pin an input, except the link's data line to the host.
 *
 * After reset the routing registers tie the output enable of most pins to a peripheral: a serial port
 * that transmits then drives a DAI pin that nobody routed (SPORT1 A: DAI 5). Two outputs that work
 * against each other can damage the board, so all of them are off before a peripheral runs, and only
 * pins that are known to be outputs are turned on afterwards (docs/driven-pins.txt).
 *
 * HWR appendix A: five 6-bit fields per SRU_PBEN (Figures A-86..A-89) and SRU2_PBEN register
 * (Figures A-128..A-130); source 0 is the constant low, which makes the pin an input.
 */
#include <stdint.h>
#include "board_dsp.h"
#include "pins.h"

#define REG(a) (*(volatile unsigned int *)(a))

/* TRLC-LINKS: REQ-SDK-306 */
void pins_init(void)
{
    REG(SRU_PBEN0) = 0u;
    REG(SRU_PBEN1) = 0u;
    REG(SRU_PBEN2) = 0u;
    REG(SRU_PBEN3) = 0u;
    /* DPI 2 is the link's MISO (spec 03 section 1); the SPI port drives it only while selected. */
    REG(SRU2_PBEN0) &= SRU2_PBEN0_DPI_PBEN02_I;
    REG(SRU2_PBEN1) = 0u;
    REG(SRU2_PBEN2) = 0u;
}
