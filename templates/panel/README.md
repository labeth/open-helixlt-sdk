# Panel controller template

Hello-world firmware for the Helix LT panel controller (spec 06), in Rust on `lpc40xx-hal` and
`helixlt-bsp`.

What it does:

- clocks 96 MHz from the IRC (spec 06 §1.1); pins per spec 06 §1.2 (`helixlt_bsp::panel_pins`);
- host link on UART0, 250 000 baud, with the ready-line handshake (spec 06 §3): sends `READY` with
  `PANEL_FW_VERSION` (0x0001_0000, this firmware's own numbering) as its first message, then one
  message per input event; applies LED commands (modes 1, 2, 6, 10);
- switches 0–19 and touch sensors 20–31 every 10 ms with the 1 s hold (events 1, 2, 3 / 1, 5, 2),
  encoders sampled every 250 µs and reported every 10 ms, encoder 7 suppressed while switches 8–11
  are pressed (spec 06 §4.2, §5);
- twelve LEDs multiplexed in six 2.15 ms slots on PWM1 (spec 06 §6).

Structure: a 50 µs SysTick interrupt drains the UART receive FIFO, samples the encoders and runs
the LED blink steps and slot switching; the main loop runs the link, the 10 ms scan and the touch
controller (I2C0, 500 µs between bus operations). No allocation, no async.

## Build

`cargo xtask build --only panel` (from the repository root) writes `target/images/panel.bin` (raw
flash image from address 0, vector-table word 7 set so words 0–7 sum to zero), `panel.hdr.bin`
(spec 06 §2.1 header + image, as the host stores it) and `panel.elf`.

Here: `cargo build --release` (LPC407x, `thumbv7em-none-eabi`: the LPC4074 has no FPU,
UM10562 §1.2), or `cargo build --release --no-default-features --features lpc178x --target
thumbv7m-none-eabi`.

## Run

`helixlt-sim run --panel target/images/panel.bin` once the simulator's board has the panel chip
with its Arm core.

## Passing the program on

`rustc.sh`, named in `.cargo/config.toml`, keeps the names of your home directory and of cargo's out of the
program; a build without it leaves them there, with your account's name. A project that lies outside the
home directory still shows its own path. `RUSTC_WRAPPER` in the environment switches the script off. To
be sure, `grep -c "$HOME" FILE` on what you pass on has to print 0.
