# lpc40xx-hal

<!-- ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL -->
<!-- ENGMODEL-LINKS: IF-SDK-HAL-LPC40XX -->

Small blocking drivers for the Helix LT panel controller (NXP LPC408x/407x, feature `lpc407x`,
default; LPC178x/177x, feature `lpc178x`), on `lpc40xx-pac`, with embedded-hal 1.0 traits.

| module | what | source |
|---|---|---|
| `clocks` | IRC → PLL0, CCLK = PCLK = 96 MHz in the order of spec 06 §1.1; PCONP | UM10562 §3.3, §3.10, Tables 11, 16 |
| `iocon` | full IOCON value per port/pin | UM10562 §7.4, Tables 76–90 |
| `gpio` | `Pin`: `InputPin`, `OutputPin`, `StatefulOutputPin` | UM10562 Tables 93–99 |
| `uart` | UART0 8N1, FIFOs, fractional divider with the manual's validity rules; `embedded_hal_nb::serial` | UM10562 §18.6.11, Tables 387, 400 |
| `i2c` | I2C0 master, `embedded_hal::i2c::I2c`, bounded waits | UM10562 ch. 22, Tables 491–495, 507, 508 |
| `qt2120` | AT42QT2120-compatible touch controller start-up and key read | spec 06 §5.2 |
| `pwm` | PWM1 six-channel LED drive, slot blank/show | spec 06 §6, UM10562 Table 554 |
| `delay` | SysTick busy-wait and cycle-count `DelayNs` | Armv7-M ARM §B3.3 |
| `input` | switch events with hold, quadrature decoding (pure logic, tested) | spec 06 §4.2, §5.3 |
| `led_mux` | LED modes, synchronised/free blinking, slot duties (pure logic, tested) | spec 06 §4.3, §6 |

Not modelled: interrupts-driven or DMA operation, I2C slave mode, other UARTs, timers other than
SysTick, ADC, flash IAP (the panel is reprogrammed from the host through the ROM loader). No async
(the panel firmware is a deterministic superloop with a SysTick tick).

Tests: `cargo test -p lpc40xx-hal` runs the pure-logic and divisor checks on the host; the
register drivers are exercised by `templates/panel` in the simulator.
