/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
 * OHL, the open-helixlt host <-> DSP link protocol: DSP side (docs/link-protocol.md in
 * open-helixlt-sdk; our own design for spec 03 §4). Plain C99, no hardware access: the transport
 * (ohl_dma.c) moves frames. Behaviour matches helixlt_bsp::ohl::Endpoint (Rust, host side).
 * SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef OHL_H
#define OHL_H

#include <stdint.h>

#define OHL_FRAME_WORDS   256u
#define OHL_MARKER        0x4F484C31u    /* "OHL1" */
#define OHL_MAX_PAYLOAD   (OHL_FRAME_WORDS - 5u)
#define OHL_MAX_MESSAGE   1024u
#define OHL_MESSAGE_FRAMES 1024u  /* valid frames in which a message has to arrive */
#define OHL_RETAIN        4u
#define OHL_RETX_FRAMES   16u

#define OHL_KIND_DATA     0u
#define OHL_KIND_FAULT    1u
#define OHL_KIND_RESTART  2u

/* SDK message types (docs/link-protocol.md §4); bit 15 = DSP -> host. */
#define OHL_MSG_HELLO       0x8001u
#define OHL_MSG_ECHO_REQ    0x0002u
#define OHL_MSG_ECHO_REPLY  0x8002u
#define OHL_MSG_FAULT       0x8004u
#define OHL_MSG_STATS_REQ   0x0006u /* -> 0x8006 {version, frames_valid, resyncs, odd, rx_words} */
#define OHL_MSG_STATS       0x8006u

#ifndef OHL_OUT_WORDS
#define OHL_OUT_WORDS 2048u
#endif
#ifndef OHL_IN_WORDS
#define OHL_IN_WORDS 2048u
#endif
/* The longest message that is sure to arrive: the window has to stay open until it is whole. */
#define OHL_LONGEST (OHL_IN_WORDS - OHL_MAX_PAYLOAD < OHL_MAX_MESSAGE ? OHL_IN_WORDS - OHL_MAX_PAYLOAD : OHL_MAX_MESSAGE)

/* Results of ohl_on_frame. */
#define OHL_RX_OK         0
#define OHL_RX_INVALID   (-1)
#define OHL_RX_REPEAT    (-2)
#define OHL_RX_RESTARTED (-3)
/* The host broke the message stream (docs/link-protocol.md §4): ohl_next_frame builds fault
 * frames with OHL_FAULT_STREAM until the host restarts the link. */
#define OHL_RX_VIOLATION (-4)
#define OHL_FAULT_STREAM 0x4F484C02u

struct ohl_stats {
    uint32_t frames_rx, invalid, lost, accepted, duplicates, retransmits, frames_tx, repeats,
        restarts;
};

struct ohl {
    uint32_t epoch, restart_pending, tx_count;
    uint32_t next_seq, acked, resend, resend_on, stall, peer_window, max_window, rx_seq;
    uint32_t last_count, have_count, fresh;
    uint32_t ret_seq[OHL_RETAIN], ret_len[OHL_RETAIN];
    uint32_t ret_data[OHL_RETAIN][OHL_MAX_PAYLOAD];
    uint32_t out[OHL_OUT_WORDS], out_head, out_len;
    uint32_t in[OHL_IN_WORDS], in_head, in_len;
    uint32_t waits;  /* valid frames since the first word of the next message came */
    uint32_t broken; /* the host broke the message stream */
    struct ohl_stats stats;
};

/* Frame finder for a 32-bit word stream from the host (docs/link-protocol.md §1). The host
 * sends each link word as two 16-bit frames, bits 15..0 first; a DSP SPI port assembling 32-bit
 * words MSB first receives them half-swapped, and if the port was enabled between the two
 * halves of a host word, every received word straddles two link words. The finder looks for
 * the marker at both 16-bit phases and follows the one it found. */
struct ohl_rx {
    uint32_t frame[OHL_FRAME_WORDS];
    uint32_t have;  /* words in frame; 0 = searching for the marker */
    uint32_t prev;  /* previous raw word */
    uint32_t odd;   /* 1: link words straddle received words */
    uint32_t resyncs, frames_valid;
};
void ohl_rx_init(struct ohl_rx *r);
/* Push one received 32-bit word (as the SPI port assembled it). Returns 1 when a valid frame
 * was completed and handed to ohl_on_frame(o, ...). */
int ohl_rx_push(struct ohl_rx *r, struct ohl *o, uint32_t raw);
/* The same for n consecutive words (one call per DMA chunk: the words of a locked frame are
 * copied in one loop). Returns the number of valid frames completed. */
uint32_t ohl_rx_push_n(struct ohl_rx *r, struct ohl *o, const volatile uint32_t *raw, uint32_t n);

uint32_t ohl_crc32_words(const uint32_t *w, uint32_t n);
/* Frame helpers. */
void ohl_build(uint32_t *f, uint32_t kind, uint32_t epoch, uint32_t seq, uint32_t ack,
               uint32_t window, uint32_t count, const uint32_t *payload, uint32_t len);
/* 1 if f is a valid frame (marker, length, CRC). */
int ohl_valid(const uint32_t *f);

void ohl_init(struct ohl *o);
/* Queue a message {type, words}; 0 if it does not fit. */
int ohl_send(struct ohl *o, uint32_t type, const uint32_t *payload, uint32_t n);
/* Next complete message: returns 1 and sets *type and *n, or 0 when no message is complete.
 * It copies at most cap words into buf, but *n is the message's full length, which can exceed
 * cap (a message may span frames). If *n > cap, only the first cap words are in buf: the caller
 * must drop the message or handle the truncation, never read buf beyond cap (see
 * open-helixlt-firmware dsp/engine/link_rx.h). The message is consumed either way. Messages of
 * type 0 are skipped. */
int ohl_recv(struct ohl *o, uint32_t *type, uint32_t *buf, uint32_t cap, uint32_t *n);
/* Process one received frame: payload words accepted (>= 0) or OHL_RX_*. */
int ohl_on_frame(struct ohl *o, const uint32_t *f);
/* Build the next frame to send. */
void ohl_next_frame(struct ohl *o, uint32_t *f);
/* Build a fault frame {code, pc, detail...}. */
void ohl_fault_frame(struct ohl *o, uint32_t *f, const uint32_t *detail, uint32_t n);

#endif
