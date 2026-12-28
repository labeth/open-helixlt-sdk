# lpc43xx-hal

<!-- ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL -->
<!-- ENGMODEL-LINKS: IF-SDK-HAL, DO-SDK-PERIPHERAL-IO -->

Small blocking drivers for the NXP LPC4350, usable from the Cortex-M4 (`m4`, default) or the
Cortex-M0APP (`m0`). Built on `lpc43xx-pac`; embedded-hal 1.0 and embedded-io traits where they
fit; no executor, no allocation (ADR-SDK-HAL-BLOCKING). Register values cite UM10503 rev 1.7.

| module | coverage | host-tested |
|---|---|---|
| clocks | PLL1 two-step bring-up to 204 MHz, base clocks of spec 02 §3, IDIV, CCU branch enable; `Clocks::assume_loader_state` | PLL1/IDIV/base words and frequencies |
| scu | SFS write/read by (group, pin) | – |
| gpio | DIR/SET/CLR/NOT/PIN; embedded-hal Output/StatefulOutput/Input | – |
| uart | USART0/2/3, UART1: 8N1, divisor from table or search, polled I/O, embedded-io Write | divisor search vs spec 02 §7.1 |
| ssp | SPI master, 4–16-bit frames, mode, spec 03 rate rule, PIO and DMA enable, SpiBus<u16> | rate rule, CR0 |
| gpdma | CONTROL/CONFIG encoders, LLI, start/stop/status per channel | control and config words |
| sdmmc | controller (PIO through the data FIFO) + eMMC driver (spec 09 §1 sequence, JEDEC byte/sector addressing rule) | full init sequence and both addressing modes on a fake card |
| lcd | spec 07 start-up order, base swap on LNBU, power-off | TIMH encoding |
| i2s | spec 05 §3.2 slave set-up, mute/unmute, polled FIFO | – |
| timer | 1 MHz free-running counter on TIMER0/3, DelayNs | – |
| reset | M0APP hold/release (RGU), M0APPMEMMAP, TXEV latch clear, DMB+SEV | – |
| adc | ADC0/1 single conversions (CR/DR of UM10503 ch. 46) | CR word, DR decode |
| usb | USB0 device controller: PLL0USB 480 MHz, PHY power, dQH/dTD, setup trip wire, prime/complete, address, stall; descriptor-agnostic | dQH/dTD layout, token/page words |
| mailbox | the SDK's own M4↔M0 mailbox (layout in the module doc; ADR-SDK-MAILBOX) | ring wrap-around, full, init |

Not yet: iso dTD rings for gap-free USB audio, I2S with GPDMA, IDMAC for SD/MMC, interrupt-driven variants.

Register-level behaviour is verified by running the templates in `open-helixlt-sim`; pure
encoders are unit-tested here.
