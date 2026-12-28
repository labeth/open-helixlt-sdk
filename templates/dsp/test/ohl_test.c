/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
 * Test of ohl.c (docs/link-protocol.md): known-answer frame shared with the Rust
 * implementation, and two endpoints over a lossy channel. Built twice by `cargo xtask build`:
 * with the build host's C compiler (prints the result), and with sharc-cc as
 * OHL_TEST_ON_SHARC, run in the SHARC simulator, so that a DSP compiler fault shows here too
 * (the result goes to `ohl_test_result`: 0x600D0000 | failures, `ohl_test_crc` and `ohl_test_sum`). */
#include "../ohl/ohl.h"
#ifndef OHL_TEST_ON_SHARC
#include <stdio.h>
#define REPORT(...) printf(__VA_ARGS__)
#else
#define REPORT(...) ((void)0)
volatile uint32_t ohl_test_result = 0xBAD;
volatile uint32_t ohl_test_crc;
volatile uint32_t ohl_test_sum;
#endif

/* CRC-32 of the known-answer frame words 0..4 (zlib over their little-endian bytes). */
#define OHL_KNOWN_CRC 0xF7BCB8B1u

/* Frame exchanges per lossy run (fewer suffice; kept small for the simulated DSP). */
#ifndef OHL_TEST_STEPS
#define OHL_TEST_STEPS 1500
#endif

static int fails;
#define CHECK(c) do { if (!(c)) { REPORT("FAIL %s:%d %s\n", __FILE__, __LINE__, #c); fails++; } } while (0)

static struct ohl a, b;

/* TRLC-LINKS: REQ-SDK-022 */
static void clear(uint32_t *f)
{
    uint32_t i;
    for (i = 0; i < OHL_FRAME_WORDS; i++)
        f[i] = 0;
}

/* TRLC-LINKS: REQ-SDK-022, REQ-SDK-023 */
static void lossy(int drop_every, int corrupt_every)
{
    uint32_t fa[OHL_FRAME_WORDS], fb[OHL_FRAME_WORDS], buf[64], ty, n, p[40];
    uint32_t sent_a = 0, sent_b = 0, got_a = 0, got_b = 0;
    int t, i;
    ohl_init(&a);
    ohl_init(&b);
    for (t = 0; t < OHL_TEST_STEPS; t++) {
        for (;;) {
            if (sent_a >= 300) break;
            for (i = 0; i < 40; i++) p[i] = sent_a;
            if (!ohl_send(&a, 1, p, 40)) break;
            sent_a++;
        }
        for (;;) {
            if (sent_b >= 300) break;
            for (i = 0; i < 7; i++) p[i] = sent_b + 1000;
            if (!ohl_send(&b, 2, p, 7)) break;
            sent_b++;
        }
        ohl_next_frame(&a, fa);
        ohl_next_frame(&b, fb);
        if (drop_every && t % drop_every == 0) clear(fa);
        else if (corrupt_every && t % corrupt_every == 3) fa[3] ^= 0x10;
        if (drop_every && (t + 1) % drop_every == 0) clear(fb);
        else if (corrupt_every && (t + 1) % corrupt_every == 3) fb[3] ^= 0x10;
        ohl_on_frame(&b, fa);
        ohl_on_frame(&a, fb);
        while (ohl_recv(&b, &ty, buf, 64, &n)) { CHECK(ty == 1 && n == 40 && buf[0] == got_b); got_b++; }
        while (ohl_recv(&a, &ty, buf, 64, &n)) { CHECK(ty == 2 && n == 7 && buf[0] == got_a + 1000); got_a++; }
    }
    CHECK(got_a == 300 && got_b == 300);
}

/* Host halves stream -> raw DSP words at a forced 16-bit phase; every frame must be found. */
static struct ohl rx_ep;
static struct ohl_rx rxf;
static uint32_t raws[97];
static uint32_t halves[3 * 2 * OHL_FRAME_WORDS + 6];

/* TRLC-LINKS: REQ-SDK-022 */
static void phases(void)
{
    uint32_t f[OHL_FRAME_WORDS] = {0};
    const uint32_t pl[3] = {0x00020002u, 0xA5A5A5A5u, 0x0000FFFFu};
    uint32_t phase, k, n, got, raw;
    for (phase = 0; phase < 4; phase++) {
        ohl_init(&rx_ep);
        ohl_rx_init(&rxf);
        n = 0;
        /* Leading noise: `phase` halves (0..3), then three frames of epoch 1. */
        for (k = 0; k < phase; k++)
            halves[n++] = 0x1234u + k;
        for (k = 0; k < 3; k++) {
            uint32_t i;
            ohl_build(f, 0, 1, k, 0, 4, 10 + k, pl, 3);
            for (i = 0; i < OHL_FRAME_WORDS; i++) {
                halves[n++] = f[i] & 0xFFFFu; /* host: bits 15..0 first */
                halves[n++] = f[i] >> 16;
            }
        }
        halves[n++] = 0; /* the stream goes on: the odd phase needs the next half */
        halves[n++] = 0;
        got = 0;
        for (k = 0; k + 1 < n; k += 2) {
            raw = ((uint32_t)halves[k] << 16) | halves[k + 1]; /* DSP: MSB first */
            got += (uint32_t)ohl_rx_push(&rxf, &rx_ep, raw);
        }
        /* Frame 1 (seq 0) adopts the epoch, frames 2 and 3 (seq 1, 2) carry payload. */
        CHECK(got == 3);
        CHECK(rxf.odd == (phase & 1u));
        CHECK(rx_ep.stats.accepted == 2u);
        /* The batch form, fed in uneven chunks, finds the same frames. */
        ohl_init(&rx_ep);
        ohl_rx_init(&rxf);
        got = 0;
        for (k = 0; k + 1 < n;) {
            uint32_t m = 0;
            while (m < 97u && k + 1 < n) {
                raws[m++] = (halves[k] << 16) | halves[k + 1];
                k += 2;
            }
            got += ohl_rx_push_n(&rxf, &rx_ep, raws, m);
        }
        CHECK(got == 3);
        CHECK(rx_ep.stats.accepted == 2u);
    }
}

/* One frame of a host that puts any words into the message stream. */
/* TRLC-LINKS: REQ-SDK-022 */
static int raw_frame(uint32_t *seq, uint32_t count, const uint32_t *words, uint32_t n)
{
    uint32_t f[OHL_FRAME_WORDS] = {0};
    *seq += n > 0u;
    ohl_build(f, OHL_KIND_DATA, a.epoch, *seq, 0, 8, count, words, n);
    return ohl_on_frame(&a, f);
}

/* Whether the next frame of `a` is a fault frame with the code of a broken stream. */
/* TRLC-LINKS: REQ-SDK-024 */
static int tells_fault(void)
{
    uint32_t f[OHL_FRAME_WORDS] = {0};
    ohl_next_frame(&a, f);
    return ohl_valid(f) && f[1] >> 28 == OHL_KIND_FAULT && f[3] == OHL_FAULT_STREAM;
}

static const uint32_t zeros[OHL_MAX_PAYLOAD];

/* The head of a message of `n` words comes in the first frame; the ring begins at `head`. */
/* TRLC-LINKS: REQ-SDK-022 */
static int announce(uint32_t *seq, uint32_t head, uint32_t n)
{
    const uint32_t w = (1u << 16) | n;
    ohl_init(&a);
    a.in_head = head;
    *seq = 0;
    return raw_frame(seq, 1, &w, 1);
}

/* The longest message arrives wherever the ring begins, and may wait; one word more breaks the
 * stream at once. */
/* TRLC-LINKS: REQ-SDK-022, REQ-SDK-024 */
static void message_length(uint32_t head)
{
    static uint32_t sent[OHL_LONGEST], buf[OHL_MAX_MESSAGE];
    uint32_t seq, part, left = OHL_LONGEST, k = 2, ty = 0, n = 0, i;
    for (i = 0; i < OHL_LONGEST; i++) {
        sent[i] = ~i; /* no two words are the same: each has its place in the ring */
        buf[i] = 0u;  /* nothing is left of the last message */
    }
    CHECK(announce(&seq, head, OHL_LONGEST + 1u) == OHL_RX_VIOLATION);
    CHECK(tells_fault());
    CHECK(raw_frame(&seq, 2, zeros, 0) == OHL_RX_VIOLATION);
    CHECK(announce(&seq, head, OHL_LONGEST) == 1);
    while (left > 0u) {
        part = left < OHL_MAX_PAYLOAD ? left : OHL_MAX_PAYLOAD;
        CHECK(raw_frame(&seq, k++, sent + OHL_LONGEST - left, part) == (int)part);
        left -= part;
    }
    for (; k < 2u * OHL_MESSAGE_FRAMES; k++)
        CHECK(raw_frame(&seq, k, zeros, 0) == 0);
    CHECK(!tells_fault());
    CHECK(ohl_recv(&a, &ty, buf, OHL_MAX_MESSAGE, &n) && n == OHL_LONGEST);
    for (i = 0, n = 0; i < OHL_LONGEST; i++)
        n += buf[i] != sent[i];
    CHECK(n == 0u);
}

/* A message of three words, across the end of the ring, into room for `cap`: the rest is left out,
 * its length is still told, and nothing is written behind the room. */
/* TRLC-LINKS: REQ-SDK-022 */
static void short_room(uint32_t cap)
{
    static const uint32_t words[3] = {5u, 6u, 7u};
    uint32_t buf[4] = {9u, 9u, 9u, 9u}, seq, ty = 0, n = 0, i, bad = 0;
    CHECK(announce(&seq, OHL_IN_WORDS - 2u, 3) == 1);
    CHECK(raw_frame(&seq, 2, words, 3) == 3);
    CHECK(ohl_recv(&a, &ty, buf, cap, &n) && n == 3u);
    for (i = 0; i < 4u; i++)
        bad += buf[i] != (i < cap && i < 3u ? words[i] : 9u);
    CHECK(bad == 0u);
    CHECK(!ohl_recv(&a, &ty, buf, cap, &n));
}

/* The host starts a new epoch: the stream is whole again and takes a message. */
/* TRLC-LINKS: REQ-SDK-024 */
static void restart(uint32_t *seq, uint32_t count, const uint32_t *word)
{
    uint32_t f[OHL_FRAME_WORDS] = {0};
    ohl_build(f, OHL_KIND_RESTART, a.epoch + 1u, 0, 0, 8, count, 0, 0);
    CHECK(ohl_on_frame(&a, f) == OHL_RX_RESTARTED);
    CHECK(!tells_fault());
    *seq = 0;
    CHECK(raw_frame(seq, count + 1u, word, 1) == 1);
}

/* A message that lacks one word breaks the stream after OHL_MESSAGE_FRAMES frames and not
 * before; the word then comes too late. */
/* TRLC-LINKS: REQ-SDK-022, REQ-SDK-024 */
static void message_without_end(void)
{
    const uint32_t w = (1u << 16) | 1u;
    uint32_t seq, k;
    CHECK(announce(&seq, 0, 1) == 1);
    for (k = 2; k <= OHL_MESSAGE_FRAMES; k++)
        CHECK(raw_frame(&seq, k, zeros, 0) == 0);
    CHECK(!tells_fault());
    restart(&seq, k, &w); /* its time begins anew */
    k += 2u;
    for (; k <= 2u * OHL_MESSAGE_FRAMES + 1u; k++)
        CHECK(raw_frame(&seq, k, zeros, 0) == 0);
    CHECK(raw_frame(&seq, k, zeros, 0) == OHL_RX_VIOLATION);
    CHECK(raw_frame(&seq, k + 1u, zeros, 1) == OHL_RX_VIOLATION);
    CHECK(tells_fault());
    restart(&seq, k + 2u, &w);
}

/* The payload of a frame that carries no data is not part of the message stream. */
/* TRLC-LINKS: REQ-SDK-022 */
static void other_kinds(void)
{
    uint32_t f[OHL_FRAME_WORDS] = {0};
    ohl_init(&a);
    ohl_build(f, OHL_KIND_FAULT, 0, 1, 0, 8, 1, zeros, 3);
    CHECK(ohl_on_frame(&a, f) == 0);
    CHECK(a.stats.accepted == 0u && a.in_len == 0u);
}

/* CRC-32 by its rule, a bit at a time. */
/* TRLC-LINKS: REQ-SDK-022 */
static uint32_t plain_crc(const uint32_t *w, uint32_t n)
{
    uint32_t c = 0xFFFFFFFFu, i, bit;
    for (i = 0; i < n; i++) {
        c ^= w[i];
        for (bit = 0; bit < 32u; bit++)
            c = (c >> 1) ^ ((c & 1u) != 0u ? 0xEDB88320u : 0u);
    }
    return ~c;
}

/* Each entry of each table by itself: the word leaves one byte in the register, and entry 0 is 0. */
/* TRLC-LINKS: REQ-SDK-022 */
static void checksum_tables(void)
{
    uint32_t shift, byte, w;
    for (shift = 0; shift < 32u; shift += 8u)
        for (byte = 0; byte < 256u; byte++) {
            w = ~(byte << shift);
            CHECK(ohl_crc32_words(&w, 1) == plain_crc(&w, 1));
        }
}

/* The checksums of 0 to all words before the check word of a frame, with contents without a pattern, in one
 * word: the build compares it with the host's side (xtask/src/dsp.rs). */
/* TRLC-LINKS: REQ-SDK-022 */
static uint32_t checksum_lengths(void)
{
    static uint32_t w[OHL_FRAME_WORDS - 1u];
    uint32_t i, crc, sum = 0, s = 1;
    for (i = 0; i < OHL_FRAME_WORDS - 1u; i++) {
        s = s * 1664525u + 1013904223u;
        w[i] = s ^ (s >> 13);
    }
    for (i = 0; i < OHL_FRAME_WORDS; i++) {
        crc = ohl_crc32_words(w, i);
        CHECK(crc == plain_crc(w, i));
        sum = ((sum << 1) | (sum >> 31)) ^ crc;
    }
    return sum;
}

/* TRLC-LINKS: REQ-SDK-022, REQ-SDK-023 */
int main(void)
{
    uint32_t f[OHL_FRAME_WORDS] = {0};
    uint32_t head, sum;
    const uint32_t pl[2] = {0x00020001u, 0x12345678u};
    /* Known answer (same as helixlt_bsp::ohl tests::known_answer). */
    ohl_build(f, 0, 1, 2, 3, 4, 5, pl, 2);
    CHECK(f[1] == 0x01020304u);
    CHECK(f[2] == 0x00050002u);
    CHECK(f[255] == OHL_KNOWN_CRC);
    CHECK(ohl_valid(f));
    f[3] ^= 1u;
    CHECK(!ohl_valid(f));
    checksum_tables();
    sum = checksum_lengths();
    phases();
    for (head = 0; head < OHL_IN_WORDS; head += 73u)
        message_length(head);
    for (head = 0; head <= 4u; head++)
        short_room(head);
    message_without_end();
    other_kinds();
    lossy(0, 0);
    lossy(7, 0);
    lossy(0, 5);
    lossy(3, 11);
#ifdef OHL_TEST_ON_SHARC
    ohl_test_crc = f[255];
    ohl_test_sum = sum;
#else
    REPORT("ohl_test: checksum of all lengths %08lX\n", (unsigned long)sum);
#endif
#ifdef OHL_TEST_ON_SHARC
    ohl_test_result = 0x600D0000u | (uint32_t)fails;
#endif
    if (fails == 0) REPORT("ohl_test: ok\n");
    return fails != 0;
}
