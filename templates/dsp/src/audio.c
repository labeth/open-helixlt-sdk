/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
 * Audio pass-through: SPORT0 A receives from the ADC data pin, SPORT1 A transmits to the DAC
 * data pin (its output is off by default, AUDIO_DRIVE_DOUT), both clocked by the external bit clock
 * and frame sync (the DSP is a clock slave).
 * The main loop copies each received word to the transmitter (polled, no interrupt).
 * All pin numbers come from board_dsp.h and are UNVERIFIED (spec 05 §1).
 *
 * SRU programming (HWR appendix A, "DAI Signal Routing Unit Registers"): destination fields
 * take source codes; DAI pin buffer n (1..20) is source code n - 1 in groups A, B and C
 * (Tables A-76, A-77, A-78); pin n's output source is field (n-1) % 4 of SRU_PIN((n-1)/4),
 * 7 bits each (Figures A-79..A-83); its output enable is field (n-1) % 5 of SRU_PBEN((n-1)/5),
 * 6 bits each (Figures A-86..A-89).
 */
#include "board_dsp.h"
#include "audio.h"

#define REG(a) (*(volatile unsigned int *)(a))

/* TRLC-LINKS: REQ-SDK-030 */
static void set_field(uint32_t reg, uint32_t shift, uint32_t width, uint32_t value)
{
    uint32_t m = ((1u << width) - 1u) << shift;
    REG(reg) = (REG(reg) & ~m) | ((value << shift) & m);
}

#if AUDIO_DRIVE_DOUT
static const uint32_t sru_pin_regs[5] = {SRU_PIN0, SRU_PIN1, SRU_PIN2, SRU_PIN3, SRU_PIN4};
static const uint32_t sru_pben_regs[4] = {SRU_PBEN0, SRU_PBEN1, SRU_PBEN2, SRU_PBEN3};

/* TRLC-LINKS: REQ-SDK-030 */
static void pin_output(uint32_t pin, uint32_t pin_src, uint32_t pben_src)
{
    set_field(sru_pin_regs[(pin - 1u) / 4u], 7u * ((pin - 1u) % 4u), 7u, pin_src);
    set_field(sru_pben_regs[(pin - 1u) / 5u], 6u * ((pin - 1u) % 5u), 6u, pben_src);
}
#endif

/* TRLC-LINKS: REQ-SDK-030 */
void audio_start(void)
{
#if AUDIO_ENABLE
    uint32_t spctl;
    /* Clocks and frame syncs of SPORT0 and SPORT1 from the pins (inputs since pins_init). */
    set_field(SRU_CLK0, SRU_CLK0_SPORT0_CLK_I_SHIFT, 5u, AUDIO_PIN_SCLK - 1u);
    set_field(SRU_CLK0, SRU_CLK0_SPORT1_CLK_I_SHIFT, 5u, AUDIO_PIN_SCLK - 1u);
    set_field(SRU_FS0, SRU_FS0_SPORT0_FS_I_SHIFT, 5u, AUDIO_PIN_FS - 1u);
    set_field(SRU_FS0, SRU_FS0_SPORT1_FS_I_SHIFT, 5u, AUDIO_PIN_FS - 1u);
    /* Data: pin -> SPORT0 A in; SPORT1 A out -> pin. */
    set_field(SRU_DAT0, SRU_DAT0_SPORT0_DA_I_SHIFT, 6u, AUDIO_PIN_DIN - 1u);
#if AUDIO_DRIVE_DOUT
    pin_output(AUDIO_PIN_DOUT, SRU_PIN_SRC_SPORT1_DA_O, SRU_PBEN_SRC_SPORT1_DA_PBEN_O);
#endif

    /* I2S mode (OPMODE = 1), external clock and frame sync, word length AUDIO_WORD_BITS
     * (SLEN = bits - 1), channel A enabled (HWR Table A-84). */
    spctl = SPCTL_OPMODE | ADSP_FIELD_VAL(SPCTL_SLEN, SPCTL_SLEN_SHIFT, AUDIO_WORD_BITS - 1u) |
            SPCTL_SPEN_A;
    REG(SPCTL0) = spctl;                 /* receive */
    REG(SPCTL1) = spctl | SPCTL_SPTRAN;  /* transmit */
#endif
}

/* TRLC-LINKS: REQ-SDK-030 */
uint32_t audio_poll(void)
{
#if AUDIO_ENABLE
    /* DXS_A: 00 empty, 10 partly full, 11 full (HWR Table A-84). */
    uint32_t n = 0;
    while (REG(SPCTL0) & SPCTL_DXS_A) {
        REG(TXSP1A) = REG(RXSP0A);
        n++;
    }
    return n;
#else
    return 0;
#endif
}
