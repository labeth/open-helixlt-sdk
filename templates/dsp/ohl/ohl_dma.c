/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
 * OHL chained-DMA transport (see ohl_dma.h).
 *
 * Pins (spec 03 §1): MOSI DPI P01, MISO DPI P02, SCK DPI P03, SPIDS DPI P04, routed to the SPI
 * port by the boot. SPIB goes to the same pins through SRU2 (HWR Appendix A, DPI signal
 * routing): SRU2_INPUT0 SPIB_MOSI_I (24–20) = DPI_PB01_O (0x2); SRU2_INPUT1 SPIB_CLK_I (9–5)
 * = DPI_PB03_O (0x4), SPIB_DS_I (4–0) = DPI_PB04_O (0x5); SRU2_PIN0 DPI_PB02_I (11–6) =
 * SPIB_MISO_O (0x1C); SRU2_PBEN0 DPI_PBEN02_I (11–6) = SPIBMISO_PBEN_O (0x11).
 *
 * DMA: TCBs {CP, IC, IM, II} (HWR Table 3-16); a chain pointer holds the address of the next
 * TCB's II word (Table 3-14). A chained SPI DMA takes its first block from II/IM/C and CP
 * points to the second TCB (HWR 3-35, 16-26). Progress is read from IISPI / IISPIB through
 * dma_index_of (adsp2146x_dma.h): index registers do not hold full addresses (HWR p. 3-4).
 * Received frames are found by marker and CRC, whatever word the DMA started on.
 */
#include <sharc.h>
#include "board_dsp.h"
#include "adsp2146x_dma.h"
#include "ohl_dma.h"

#define REG(a) (*(volatile unsigned int *)(a))
#define N OHL_FRAME_WORDS
#define RXW (OHL_DMA_RX_FRAMES * N)

volatile struct ohl_dma_stats ohl_dma_stats;

static volatile uint32_t rx_ring[RXW];
static volatile uint32_t tx_ring[OHL_DMA_TX_FRAMES][N];
static volatile uint32_t rx_tcb[OHL_DMA_RX_FRAMES][4];
static volatile uint32_t tx_tcb[OHL_DMA_TX_FRAMES][4];

static uint32_t rd;          /* next ring word to parse */
static struct ohl_rx rx;     /* frame finder (both 16-bit phases, ohl.h) */
static uint32_t tx_done;     /* next transmit buffer to refill once sent */

#define SPICTL_LINK (SPICTL_SPIEN | SPICTL_CLKPL | SPICTL_CPHASE | SPICTL_MSBF | \
                     ADSP_FIELD_VAL(SPICTL_WL, SPICTL_WL_SHIFT, 2) | \
                     ADSP_FIELD_VAL(SPICTL_TIMOD, SPICTL_TIMOD_SHIFT, 2))

/* TRLC-LINKS: REQ-SDK-022, REQ-SDK-030 */
static void set_field(unsigned int reg, unsigned int shift, unsigned int width, unsigned int v)
{
    unsigned int m = ((1u << width) - 1u) << shift;
    REG(reg) = (REG(reg) & ~m) | ((v << shift) & m);
}

/* TRLC-LINKS: REQ-SDK-022, REQ-SDK-030 */
static uint32_t tx_current(void)
{
    uint32_t off = dma_index_of(REG(IISPIB), &tx_ring[0][0]);
    return (off / N) % OHL_DMA_TX_FRAMES;
}

/* TRLC-LINKS: REQ-SDK-022, REQ-SDK-030 */
void ohl_dma_start(struct ohl *o)
{
    uint32_t i;
    set_field(SRU2_INPUT0, 20, 5, 0x2);
    set_field(SRU2_INPUT1, 5, 5, 0x4);
    set_field(SRU2_INPUT1, 0, 5, 0x5);
    set_field(SRU2_PIN0, 6, 6, 0x1C);
    set_field(SRU2_PBEN0, 6, 6, 0x11);

    for (i = 0; i < OHL_DMA_TX_FRAMES; i++)
        ohl_next_frame(o, (uint32_t *)tx_ring[i]);
    for (i = 0; i < OHL_DMA_RX_FRAMES; i++) {
        rx_tcb[i][0] = (uint32_t)&rx_tcb[(i + 1u) % OHL_DMA_RX_FRAMES][3];
        rx_tcb[i][1] = N;
        rx_tcb[i][2] = 1;
        rx_tcb[i][3] = (uint32_t)&rx_ring[i * N];
    }
    for (i = 0; i < OHL_DMA_TX_FRAMES; i++) {
        tx_tcb[i][0] = (uint32_t)&tx_tcb[(i + 1u) % OHL_DMA_TX_FRAMES][3];
        tx_tcb[i][1] = N;
        tx_tcb[i][2] = 1;
        tx_tcb[i][3] = (uint32_t)&tx_ring[i][0];
    }
    /* Receive: SPI slave, DMA, chained (the boot leaves SPIDMAC enabled: clear it first). */
    REG(SPIDMAC) = 0;
    REG(SPICTL) = 0;
    REG(IISPI) = rx_tcb[0][3];
    REG(IMSPI) = 1;
    REG(CSPI) = N;
    REG(SPICTL) = SPICTL_LINK;
    REG(CPSPI) = (uint32_t)&rx_tcb[1][3];
    REG(SPIDMAC) = SPIDMAC_SPIDEN | SPIDMAC_SPIRCV | SPIDMAC_SPICHEN;
    /* Transmit: SPIB slave, DMA, chained. */
    REG(SPIDMACB) = 0;
    REG(SPICTLB) = 0;
    REG(IISPIB) = tx_tcb[0][3];
    REG(IMSPIB) = 1;
    REG(CSPIB) = N;
    REG(SPICTLB) = SPICTL_LINK;
    REG(CPSPIB) = (uint32_t)&tx_tcb[1][3];
    REG(SPIDMACB) = SPIDMAC_SPIDEN | SPIDMAC_SPICHEN;
    rd = 0;
    ohl_rx_init(&rx);
    tx_done = 0;
}

/* TRLC-LINKS: REQ-SDK-022, REQ-SDK-030 */
void ohl_dma_poll(struct ohl *o)
{
    uint32_t wr = dma_index_of(REG(IISPI), &rx_ring[0]);
    uint32_t cur;
    if (wr >= RXW)
        wr = 0;
    /* New words in at most two chunks (ring wrap). */
    while (rd != wr) {
        uint32_t n = (wr > rd ? wr : RXW) - rd;
        ohl_rx_push_n(&rx, o, &rx_ring[rd], n);
        ohl_dma_stats.rx_words += n;
        rd = (rd + n) % RXW;
    }
    ohl_dma_stats.frames_valid = rx.frames_valid;
    ohl_dma_stats.resyncs = rx.resyncs;
    ohl_dma_stats.odd = rx.odd;
    /* Refill, in chain order, every buffer SPIB has finished (all before the current one). */
    cur = tx_current();
    while (tx_done != cur) {
        ohl_next_frame(o, (uint32_t *)tx_ring[tx_done]);
        ohl_dma_stats.tx_frames++;
        tx_done = (tx_done + 1u) % OHL_DMA_TX_FRAMES;
    }
}

/* TRLC-LINKS: REQ-SDK-024, REQ-SDK-030 */
void ohl_dma_fault(struct ohl *o, uint32_t code, uint32_t pc)
{
    uint32_t d[2], i;
    d[0] = code;
    d[1] = pc;
    for (i = 0; i < OHL_DMA_TX_FRAMES; i++)
        ohl_fault_frame(o, (uint32_t *)tx_ring[i], d, 2);
    __builtin_sysreg_bit_set(SYSREG_FLAGS, READY_FLAG_VALUE); /* ready line high: fault */
}
