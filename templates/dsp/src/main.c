/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
 * DSP firmware template: hello world for one DSP of the Helix LT.
 *
 * - Sets the core clock (pll.c), brings up the host link: OHL (docs/link-protocol.md in
 *   open-helixlt-sdk, our own protocol) on chained SPI/SPIB DMA (ohl/), and signals ready on
 *   its ready line (spec 03 §2).
 * - Sends hello once the link is up and answers echo requests.
 * - Makes every DAI and DPI pin an input first, except the link's data line (pins.c).
 * - Passes audio from the ADC data pin to the DAC data port (audio.c, pins UNVERIFIED; the output pin
 *   is off by default), except when built with TEMPLATE_NO_AUDIO (the bring-up probe's DSP stream).
 * - Answers a stats request (0x0006) with its link receiver state (0x8006).
 *
 * Built with open-sharc-toolchain by `cargo xtask build --only dsp`; the result boots through
 * the host's SPI boot (spec 03 §3). The same stream is loaded into both DSPs.
 */
#include <sharc.h>
#include "board_dsp.h"
#include "ohl.h"
#include "ohl_dma.h"
#include "audio.h"
#include "pins.h"

void ready_init(void);
void pll_init(void);
void ready_assert(void);

#define TEMPLATE_VERSION 2u

/* "open-helixlt:dsp-template", four characters to a word, the first in the low byte: the mark of this
 * project (hxpkg::images::OWN_MARK), by which hxupdate recognises our own firmware. */
static const volatile uint32_t own_mark[7] = {
    0x6E65706Fu, 0x6C65682Du, 0x746C7869u, 0x7073643Au,
    0x6D65742Du, 0x74616C70u, 0x00000065u};

static struct ohl link;
static uint32_t msg[256];

/* TRLC-LINKS: REQ-SDK-030, REQ-SDK-303 */
int main(void)
{
    uint32_t said_hello = 0, version = TEMPLATE_VERSION, type, n;

    pins_init();
    (void)own_mark[0]; /* keeps it in the program */
    pll_init(); /* 450 MHz core (spec 03 §1) */
    ready_init();
    ohl_init(&link);
    ohl_dma_start(&link);
#ifndef TEMPLATE_NO_AUDIO
    audio_start();
#endif
    ready_assert();
    for (;;) {
        ohl_dma_poll(&link);
        if (!said_hello && link.fresh)
            said_hello = ohl_send(&link, OHL_MSG_HELLO, &version, 1u);
        while (ohl_recv(&link, &type, msg, 256u, &n)) {
            if (type == OHL_MSG_ECHO_REQ)
                ohl_send(&link, OHL_MSG_ECHO_REPLY, msg, n < 256u ? n : 256u);
            if (type == OHL_MSG_STATS_REQ) {
                uint32_t st[5];
                st[0] = version;
                st[1] = ohl_dma_stats.frames_valid;
                st[2] = ohl_dma_stats.resyncs;
                st[3] = ohl_dma_stats.odd;
                st[4] = ohl_dma_stats.rx_words;
                ohl_send(&link, OHL_MSG_STATS, st, 5u);
            }
        }
#ifndef TEMPLATE_NO_AUDIO
        audio_poll();
#endif
    }
    return 0;
}
