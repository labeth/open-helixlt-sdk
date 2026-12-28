/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
 * OHL transport on the ADSP-2146x: chained DMA, no per-word interrupt (docs/link-protocol.md §1).
 * The SPI port receives into a ring of OHL_DMA_RX_FRAMES frames, the SPIB port (routed by SRU2
 * to the same DPI pins) transmits from OHL_DMA_TX_FRAMES frames. Call ohl_dma_poll at least
 * once per frame time (≈ 400 µs at 20.4 MHz). SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef OHL_DMA_H
#define OHL_DMA_H

#include "ohl.h"

#ifndef OHL_DMA_RX_FRAMES
#define OHL_DMA_RX_FRAMES 16u
#endif
#ifndef OHL_DMA_TX_FRAMES
#define OHL_DMA_TX_FRAMES 4u
#endif

struct ohl_dma_stats {
    uint32_t rx_words, frames_valid, resyncs, tx_frames;
    uint32_t odd; /* receiver locked to the odd 16-bit phase (host words straddle SPI words) */
};
extern volatile struct ohl_dma_stats ohl_dma_stats;

/* Route SPIB to the link pins, fill the transmit ring from o, start both chains. */
void ohl_dma_start(struct ohl *o);
/* Find received frames (ohl_on_frame) and refill sent transmit buffers (ohl_next_frame). */
void ohl_dma_poll(struct ohl *o);
/* Fatal error: put fault frames {code, pc, detail...} into every transmit buffer and drive the
 * ready line high (docs/link-protocol.md §5). Safe with interrupts off; does not return to the
 * main loop's state. */
void ohl_dma_fault(struct ohl *o, uint32_t code, uint32_t pc);

#endif
