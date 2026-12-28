# helixlt-bsp

<!-- ENGMODEL-OWNER-UNIT: FU-SDK-BSP -->
<!-- ENGMODEL-LINKS: IF-SDK-BSP, DO-SDK-BOARD-MAP -->

Board support for the Helix LT from the `open-helixlt` specs (every constant cites its spec
section; every hardware fact is UNVERIFIED on a unit unless the spec says otherwise).

Crate root (`no_std`, no hardware access, host-testable; used by host, panel and tools):

| module | content | spec |
|---|---|---|
| `pins` | host pin map with full SFS values, GPIO port/bit, direction | 02 §8, 03 §2, 07 §1, 10 |
| `panel_pins` | panel MCU pin map | 06 §1.2, §5, §6 |
| `board` | clocks, UART divisors, LCD registers, memory map, image formats, control numbering, DSP/panel timing minimums, DMA channels | 02, 03, 06, 07, 10 |
| `panel_link` | panel messages (READY, input event, LED command), byte receiver with resync, ready-line handshake, ISP reply matching | 06 §2–§4 |
| `dsp_link` | boot-stream walker and checks, LSB-first boot framing, tag 0x3 order | 03 §3 |
| `pedals` | expression pedal scaling (dead band, polarity, taper), CC value, calibration sweep | 10 §3 |
| `ohl` | OHL link protocol endpoint (our own design, docs/link-protocol.md): frames, CRC-32, go-back-N, window, restart, messages | 03 §4 requirements |
| `emmc_map` | 16 firmware partitions, slot volumes, header check, start-up check, write policy | 09 §2–§3 |
| `usb` | device/qualifier/FS/HS configuration descriptors (verbatim), HID report, string descriptors, standard and UAC2 clock requests | 08 §1–§4 |
| `test_pattern` | LCD test pattern in the spec 07 pixel format | 07 §1.3 |

Feature `host` (LPC4350 M4, on `lpc43xx-hal`):

| module | content |
|---|---|
| `host` | `Board::take`: start state first, chosen by us, not checked on a unit (DSP resets held, chip selects high, I2S muted, EXT AMP open, display off, panel in reset), pin mux, console USART2, 1 MHz time base; LCD start |
| `host::dsp` | SPI-slave boot of both DSPs (spec 03 §3.3 sequence and timing), application-ready wait, run-time link: zero-copy GPDMA slot rings carrying OHL (CPU cost: docs/link-protocol.md §7), frame offset following, watchdog with NeedsBoot |
| `host::panel` | panel normal start, handshake, receive with timeout resync, LED commands, with the hold-off (≈ 0.43 s after reset) and pacing found on the panel MCU model |
| `host::emmc` | eMMC bring-up and reads; writes only through the explicit `WritePolicy` (default read-only); partition start-up check |

Safety defaults (REQ-SDK-021) are tested in `host::tests::safe_levels`.

Not covered yet: host-read switch matrix scanner (spec 10 §3.4), ADC pedals, MIDI, ISP
programming client for the panel (the reply matcher exists), USB MSC window (proposed by the
sounds repo).

## Blocking and interrupt latency

The BSP's only critical section: a main-context pass over the panel or MIDI queues
(`service`, `queue`, `try_send`) masks interrupts for at most ≈ 2 µs (16 bytes into the FIFO),
so that it never runs concurrently with the BSP's own USART0/UART1 interrupt handlers
(default feature `uart-irq`, `host::uart_irq`). Those handlers send queued messages as the FIFO
empties and fill the receive rings; nothing else has to be called. Without the feature
(`default-features = false`), call `service()` every few ms or call `usart0_irq`/`uart1_irq` from
your own handlers. The firmware's own critical sections should contain only non-blocking calls:

| call | bound | notes |
|---|---|---|
| `host::dsp::Link::poll` | one receive buffer per call: a 1 KiB copy, frame assembly, CRC (spec 01 §6 polynomial) and the OHL step; worst case the 16-bit realignment search, about 60 µs at 204 MHz (estimate) | must run at least once per frame (≈ 400 µs at 20.4 MHz); late polls lose frames, never corrupt them |
| `MidiPort::service`, `PanelLink::service` | at most 16 bytes into the TX FIFO (UM10503 ch. 40/41, THRE) and the RX FIFO drained, ≈ 2 µs with interrupts masked | only needed without `uart-irq` |
| `MidiPort::queue` / `write_all`, `PanelLink::try_send` | copy into a bounded queue (512 / 256 bytes) and one `service` | a message that does not fit is refused and counted (`tx_dropped`) |
| `HostSwitches::scan` | 6 × 1 µs settle (spec 10 §3.4) | |
| `Adc::read` | one conversion, about 3 µs (11 clocks at 4.3 MHz) | |

Calls that wait by design (never inside a critical section, never in an interrupt handler):
`dsp::boot` / `boot_one` (≈ 150–250 ms per DSP), `PanelLink::start` / `program` / `send_led`
(waits for the handshake up to its timeout), `BoardEmmc` operations (card busy, up to the
card's timeouts; `finish_partition` reads the whole partition back), `Uart::write_byte` /
`flush_blocking` (one byte time or until idle, console use only).
