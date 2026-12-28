/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
 * Board wiring seen from a DSP of the Helix LT, for the DSP template.
 *
 * The open-helixlt specs fix only the host side of the DSP link (spec 03 §2): SPI slave on the
 * DSP's boot SPI port, chip select held low for the whole run, a "ready" line the host reads
 * (active low after boot). Which DSP pin drives the ready line, and every DAI pin of the audio
 * path (spec 05 §1: converters and their clocks are on the DSP side), are UNVERIFIED: each is one
 * macro here, so a port to the real board changes only this file.
 *
 * Sources for the register names: adsp2146x.h (ADSP-214xx HWR rev 1.1, PGR rev 2.4).
 */
#ifndef BOARD_DSP_H
#define BOARD_DSP_H

#include "adsp2146x.h"

/* ---- host link (spec 03 §2, §4) ---- */

/* Ready line: core flag pin FLAG3, low = ready. The right pin is not known: spec 03 §2 names FLAG2 or
 * FLAG3 (UNVERIFIED). In runs in the simulator, not measured on a unit, the maker's firmware drives
 * both high at start and then drops only FLAG3. So FLAG2 is driven high at start and stays high:
 * what a low level there does is not known. Same choice as board::dsp_timing::READY_FLAG of
 * helixlt-bsp. */
#define READY_FLAG_VALUE   FLAGS_FLG3
#define READY_FLAG_OUTPUT  FLAGS_FLG3O
#define HIGH_FLAG_VALUE    FLAGS_FLG2
#define HIGH_FLAG_OUTPUT   FLAGS_FLG2O

/* SPI port of the link: the boot SPI port (HWR ch. 24: SPI slave boot uses SPI, not SPIB), on
 * its default DPI routing as left by the boot. */
#define LINK_SPICTL   SPICTL
#define LINK_SPISTAT  SPISTAT
#define LINK_RXSPI    RXSPI
#define LINK_TXSPI    TXSPI
/* SPIHI is routed to P1I at reset (HWR Table A-6). */
#define LINK_IVN      IVN_P1I
#define LINK_IMASK    IRPTL_P1I

/* ---- audio pass-through (spec 05: routing on the DSP side, all UNVERIFIED) ---- */

/* 1 = route and run the SPORT pass-through, 0 = leave the DAI untouched. */
#define AUDIO_ENABLE        1
/* DAI pins (1..20) of the converter interface: bit clock, frame sync (left/right clock), data from the
 * ADC, data to the DAC. Bit clock, frame sync and output are those that spec 05 §1.1 gives for the
 * TDM converter port (UNVERIFIED; that port carries 8 slots, the template passes two). The input is a
 * placeholder: no pin is known. The board drives DAI 1, 4, 7, 9, 10, 11, 16 and 17 (spec 05 §1.1): never
 * make one of them an output. */
#define AUDIO_PIN_SCLK      17
#define AUDIO_PIN_FS        16
#define AUDIO_PIN_DIN       3
#define AUDIO_PIN_DOUT      18
/* 1 = drive AUDIO_PIN_DOUT. 0 as long as no source says that it is an output of the DSP on this board
 * (docs/driven-pins.txt): two outputs that work against each other can damage a unit. */
#define AUDIO_DRIVE_DOUT    0
/* Word length in bits (I2S, spec 05 §3.3 uses 32-bit slots on the USB path). */
#define AUDIO_WORD_BITS     32

#endif /* BOARD_DSP_H */
