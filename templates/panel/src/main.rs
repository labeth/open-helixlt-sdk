// ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
//! Hello-world panel controller firmware (spec 06).
//!
//! - Clocks 96 MHz from the IRC (spec 06 §1.1), pins per spec 06 §1.2.
//! - Host link on UART0 at 250 000 baud with the ready-line handshake (spec 06 §3); sends READY
//!   with [`PANEL_FW_VERSION`] first (§4.1), then input events (§4.2); applies LED commands (§4.3).
//! - Switches 0–19 and touch sensors 20–31 sampled every 10 ms with hold detection; encoders
//!   sampled every 250 µs and reported every 10 ms; encoder 7 suppressed while any of switches
//!   8–11 is pressed (§4.2, §5).
//! - LEDs multiplexed in six slots on PWM1 (§6).
//!
//! Structure: a 50 µs SysTick interrupt does the timing-critical work (draining the UART receive
//! FIFO, encoder sampling, LED blink steps and slot switching); the main loop does the link,
//! the 10 ms scan and the touch controller. No dynamic allocation, no async.
#![no_std]
#![no_main]

use core::cell::RefCell;
use cortex_m::peripheral::syst::SystClkSource;
use cortex_m_rt::{entry, exception};
use critical_section::Mutex;
use embedded_hal::delay::DelayNs;
use helixlt_bsp::panel_link::{
    self as link, Handshake, InputEvent, Message, Receiver, SwitchValue,
};
use helixlt_bsp::panel_pins as pins;
use lpc40xx_hal::clocks::{self, pconp};
use lpc40xx_hal::delay::CycleDelay;
use lpc40xx_hal::gpio::Pin;
use lpc40xx_hal::i2c::{self, I2c0};
use lpc40xx_hal::input::{Encoder, StepMode, Switch, SwitchEvent};
use lpc40xx_hal::led_mux::{LedCommand, LedEngine, SLOTS};
use lpc40xx_hal::pwm::Pwm1;
use lpc40xx_hal::qt2120::{self, Qt2120};
use lpc40xx_hal::uart::{Divisor, Uart0};
use lpc40xx_hal::{iocon, pac};

/// Firmware version reported in READY (spec 06 §4.1). This firmware's own numbering: major in
/// bits 31..16, minor in 15..0. `cargo xtask` reads this symbol to write the image header.
#[no_mangle]
#[used]
pub static PANEL_FW_VERSION: u32 = 0x0001_0000;

const CCLK: u32 = 96_000_000;
const TICK_US: u32 = 50;
/// Encoder sampling every 250 µs (spec 06 §4.2).
const ENC_TICKS: u32 = 250 / TICK_US;
/// Blink step of about 0.9 ms (spec 06 §4.3).
const BLINK_TICKS: u32 = 18;
/// LED slot of 2.16 ms (spec 06 §6): 43 ticks = 2.15 ms.
const SLOT_TICKS: u32 = 43;
/// Switch/touch scan and encoder report every 10 ms (spec 06 §4.2).
const SCAN_TICKS: u32 = 10_000 / TICK_US;
/// Receive timeout 50 ms (spec 06 §2.3 step 4).
const RX_TIMEOUT_TICKS: u32 = 50_000 / TICK_US;
/// Hold time in samples (spec 06 §4.2).
const HOLD: u32 = 100;
/// Touch sensor t is bit B[t] of K (spec 06 §5.2).
const TOUCH_BIT: [u8; 12] = [5, 4, 3, 2, 1, 0, 6, 7, 8, 9, 10, 11];

// TRLC-LINKS: REQ-SDK-030
const fn pin(p: pins::Pin) -> Pin {
    Pin::new(p.port, p.pin)
}

/// State shared with the SysTick handler.
struct Shared {
    ticks: u32,
    uart: Uart0,
    rx: [u8; 256],
    rx_head: u8,
    rx_tail: u8,
    rx_overflow: u32,
    encoders: [Encoder; 8],
    leds: LedEngine,
    pwm: Pwm1,
    slot: usize,
}

static SHARED: Mutex<RefCell<Option<Shared>>> = Mutex::new(RefCell::new(None));

// TRLC-LINKS: REQ-SDK-301
fn encoder_pins(i: usize) -> (Pin, Pin) {
    let (a, b, _) = pins::ENCODERS[i];
    (pin(a), pin(b))
}

// TRLC-LINKS: REQ-SDK-301, REQ-SDK-302
#[exception]
fn SysTick() {
    critical_section::with(|cs| {
        let mut g = SHARED.borrow_ref_mut(cs);
        let Some(s) = g.as_mut() else { return };
        s.tick();
    });
}

impl Shared {
    // TRLC-LINKS: REQ-SDK-301, REQ-SDK-302
    fn tick(&mut self) {
        self.ticks = self.ticks.wrapping_add(1);
        self.drain_rx();
        if self.ticks.is_multiple_of(ENC_TICKS) {
            self.sample_encoders();
        }
        if self.ticks.is_multiple_of(BLINK_TICKS) {
            self.leds.step();
        }
        if self.ticks.is_multiple_of(SLOT_TICKS) {
            self.next_slot();
        }
    }

    /// Drain the receive FIFO into the ring (16-byte FIFO, 40 µs per byte at 250 kbaud).
    // TRLC-LINKS: REQ-SDK-301, REQ-SDK-302
    fn drain_rx(&mut self) {
        while let Some(b) = self.uart.try_read() {
            if self.rx_head.wrapping_add(1) == self.rx_tail {
                self.rx_overflow += 1;
            } else {
                self.rx[self.rx_head as usize] = b;
                self.rx_head = self.rx_head.wrapping_add(1);
            }
        }
    }

    // TRLC-LINKS: REQ-SDK-301
    fn sample_encoders(&mut self) {
        for (i, e) in self.encoders.iter_mut().enumerate() {
            let (a, b) = encoder_pins(i);
            e.sample(a.read(), b.read());
        }
    }

    /// Slot sequence of spec 06 §6: blank and stop, select the row, load and start.
    // TRLC-LINKS: REQ-SDK-302
    fn next_slot(&mut self) {
        self.slot = (self.slot + 1) % SLOTS;
        self.pwm.blank();
        for (bit, &(p, _)) in pins::ROW_SELECT.iter().enumerate() {
            pin(p).write(self.slot & (1 << bit) != 0);
        }
        let duty = self.leds.slot_duty(self.slot);
        self.pwm.show(duty);
    }
}

// TRLC-LINKS: REQ-SDK-301
fn ticks() -> u32 {
    critical_section::with(|cs| SHARED.borrow_ref(cs).as_ref().map_or(0, |s| s.ticks))
}

// TRLC-LINKS: REQ-SDK-301
fn pop_rx() -> Option<u8> {
    critical_section::with(|cs| {
        let mut g = SHARED.borrow_ref_mut(cs);
        let s = g.as_mut()?;
        if s.rx_tail == s.rx_head {
            return None;
        }
        let b = s.rx[s.rx_tail as usize];
        s.rx_tail = s.rx_tail.wrapping_add(1);
        Some(b)
    })
}

// TRLC-LINKS: REQ-SDK-301
fn send_bytes(bytes: &[u8]) {
    for &b in bytes {
        while !critical_section::with(|cs| {
            SHARED
                .borrow_ref_mut(cs)
                .as_mut()
                .is_some_and(|s| s.uart.try_write(b))
        }) {}
    }
}

/// Event queue in order of occurrence (spec 06 §4.2).
struct Queue {
    buf: [Option<InputEvent>; 64],
    head: usize,
    len: usize,
    dropped: u32,
}

impl Queue {
    // TRLC-LINKS: REQ-SDK-301
    const fn new() -> Self {
        Self {
            buf: [None; 64],
            head: 0,
            len: 0,
            dropped: 0,
        }
    }
    // ENGMODEL-LINKS: TR-TPL-PANEL-DROP, TR-TPL-PANEL-DROP-PENDING
    // TRLC-LINKS: REQ-SDK-301
    fn push(&mut self, e: InputEvent) {
        if self.len == self.buf.len() {
            self.dropped += 1;
            return;
        }
        self.buf[(self.head + self.len) % self.buf.len()] = Some(e);
        self.len += 1;
    }
    // TRLC-LINKS: REQ-SDK-301
    fn peek(&self) -> Option<InputEvent> {
        if self.len == 0 {
            None
        } else {
            self.buf[self.head]
        }
    }
    // TRLC-LINKS: REQ-SDK-301
    fn pop(&mut self) {
        if self.len > 0 {
            self.head = (self.head + 1) % self.buf.len();
            self.len -= 1;
        }
    }
}

// TRLC-LINKS: REQ-SDK-301
fn switch_value(e: SwitchEvent) -> SwitchValue {
    match e {
        SwitchEvent::Pressed => SwitchValue::Pressed,
        SwitchEvent::Released => SwitchValue::Released,
        SwitchEvent::ReleasedNoHold => SwitchValue::ReleasedNoHold,
        SwitchEvent::Held => SwitchValue::Held,
    }
}

// TRLC-LINKS: REQ-SDK-030
fn configure_pins(io: &pac::Iocon) {
    let w = cfg!(feature = "lpc407x");
    for p in [pins::UART0_TXD, pins::UART0_RXD] {
        iocon::set(io, Pin::new(p.port, p.pin), pins::UART0_IOCON);
    }
    for p in [pins::I2C0_SDA, pins::I2C0_SCL] {
        iocon::set(io, Pin::new(p.port, p.pin), pins::I2C0_IOCON);
    }
    for p in pins::SWITCHES {
        iocon::set(io, Pin::new(p.port, p.pin), pins::switch_iocon(p, w));
    }
    for (a, b, _) in pins::ENCODERS {
        iocon::set(io, Pin::new(a.port, a.pin), pins::encoder_iocon(a, w));
        iocon::set(io, Pin::new(b.port, b.pin), pins::encoder_iocon(b, w));
    }
    for p in pins::PWM1_OUTPUTS {
        iocon::set(io, Pin::new(p.port, p.pin), pins::PWM1_IOCON);
    }
    for (p, v) in pins::ROW_SELECT {
        iocon::set(io, Pin::new(p.port, p.pin), v);
    }
    let le = pins::LED_ENABLE;
    iocon::set(io, Pin::new(le.port, le.pin), pins::LED_ENABLE_IOCON);
    // P3.0, P2.10, P3.23, P0.29 keep their reset IOCON values (spec 06 §1.2).
}

// TRLC-LINKS: REQ-SDK-030
// ENGMODEL-LINKS: SM-SDK-TPL-PANEL, STATE-TPL-PANEL-INIT, TR-TPL-PANEL-START, EVT-TPL-PANEL-STARTED
// TRLC-LINKS: REQ-SDK-301
#[entry]
fn main() -> ! {
    helixlt_bsp::keep_own_mark();
    let dp = pac::Peripherals::take().unwrap();
    let cp = cortex_m::Peripherals::take().unwrap();
    let clk = clocks::init_96mhz(
        &dp.syscon,
        pconp::GPIO | pconp::UART0 | pconp::I2C0 | pconp::PWM1,
    );
    let mut delay = CycleDelay::new(clk.cclk);
    configure_pins(&dp.iocon);

    // Lines and outputs (spec 06 §1.2).
    let ready = pin(pins::PANEL_READY).into_output(true);
    let host_ready = pin(pins::HOST_READY).into_input();
    let mut touch_reset = init_outputs(&mut delay);
    let switches = pins::SWITCHES.map(|p| pin(p).into_input());
    for i in 0..8 {
        let (a, b) = encoder_pins(i);
        a.into_input();
        b.into_input();
    }

    let uart = Uart0::new(dp.uart0, Divisor::PANEL_LINK_96MHZ);
    let pwm = Pwm1::new(dp.pwm1);
    let bus = I2c0::new(dp.i2c0, i2c::half_period(clk.pclk, 400_000), 20_000);
    let mut touch = Qt2120::new(bus, pins::TOUCH_I2C_ADDR, 500);
    let touch_ok = touch
        .init(&mut delay, &mut touch_reset, qt2120::DEFAULT_THRESHOLD)
        .is_ok();
    share(uart, pwm);
    start_systick(cp.SYST);

    let mut panel = Panel {
        ready,
        host_ready,
        switches,
        touch,
        touch_ok,
        delay,
        tx: Handshake::new(),
        rx_hs: Handshake::new(),
        rx: Receiver::new(),
        queue: Queue::new(),
        sw: [Switch::new(HOLD); 32],
        out: [0u8; link::HEADER_LEN + link::MAX_PAYLOAD],
        pending: None,
        last_scan: 0,
        last_rx: 0,
    };
    panel.run()
}

/// Row selects low, LED enable after 10 µs, touch controller reset released; the touch reset
/// pin.
// TRLC-LINKS: REQ-SDK-030
// TRLC-LINKS: REQ-SDK-302
fn init_outputs(delay: &mut CycleDelay) -> Pin {
    for (p, _) in pins::ROW_SELECT {
        pin(p).into_output(false);
    }
    let led_en = pin(pins::LED_ENABLE).into_output(false);
    delay.delay_us(10);
    led_en.write(true);
    pin(pins::TOUCH_RESET_N).into_output(true)
}

/// Hand the UART, the PWM and the encoders to the SysTick handler.
// TRLC-LINKS: REQ-SDK-030
fn share(uart: Uart0, pwm: Pwm1) {
    let encoders = pins::ENCODERS.map(|(_, _, s)| {
        Encoder::new(match s {
            pins::Steps::Full => StepMode::Full,
            pins::Steps::Single => StepMode::Single,
        })
    });
    critical_section::with(|cs| {
        SHARED.borrow(cs).replace(Some(Shared {
            ticks: 0,
            uart,
            rx: [0; 256],
            rx_head: 0,
            rx_tail: 0,
            rx_overflow: 0,
            encoders,
            leds: LedEngine::new(),
            pwm,
            slot: 0,
        }));
    });
}

// TRLC-LINKS: REQ-SDK-030
fn start_systick(mut syst: cortex_m::peripheral::SYST) {
    syst.set_clock_source(SystClkSource::Core);
    syst.set_reload(CCLK / 1_000_000 * TICK_US - 1);
    syst.clear_current();
    syst.enable_interrupt();
    syst.enable_counter();
}

/// The main loop's state: link to the host, 10 ms scan, touch controller.
struct Panel {
    ready: Pin,
    host_ready: Pin,
    switches: [Pin; pins::SWITCHES.len()],
    touch: Qt2120<I2c0>,
    touch_ok: bool,
    delay: CycleDelay,
    tx: Handshake,
    rx_hs: Handshake,
    rx: Receiver,
    queue: Queue,
    sw: [Switch; 32],
    out: [u8; link::HEADER_LEN + link::MAX_PAYLOAD],
    pending: Option<Message>,
    last_scan: u32,
    last_rx: u32,
}

impl Panel {
    // ENGMODEL-LINKS: STATE-TPL-PANEL-READY-PENDING, STATE-TPL-PANEL-RUNNING
    // TRLC-LINKS: REQ-SDK-301
    fn run(&mut self) -> ! {
        // Allow the host one message (spec 06 §3.2), then send READY as the first message (§4.1).
        self.ready.write(self.rx_hs.begin_receive());
        // SAFETY: a plain read of an immutable static; volatile so the stored value is what is sent.
        let version = unsafe { core::ptr::read_volatile(&PANEL_FW_VERSION) };
        self.pending = Some(Message::Ready { version });

        self.last_scan = ticks();
        self.last_rx = ticks();
        loop {
            let now = ticks();
            self.receive(now);
            // 10 ms scan.
            if now.wrapping_sub(self.last_scan) >= SCAN_TICKS {
                self.last_scan = now;
                self.scan();
            }
            self.send();
        }
    }

    /// Receive: one granted message at a time; a timeout drops a partial frame without
    /// granting again (spec 06 §3.2).
    // ENGMODEL-LINKS: TR-TPL-PANEL-LED, TR-TPL-PANEL-LED-PENDING, EVT-TPL-PANEL-LED-COMMAND
    // TRLC-LINKS: REQ-SDK-301, REQ-SDK-302
    fn receive(&mut self, now: u32) {
        while let Some(b) = pop_rx() {
            self.last_rx = now;
            let Some(f) = self.rx.push(b) else {
                continue;
            };
            if let Ok(Message::Led(c)) = Message::decode(f.ty, f.payload) {
                apply_led(c);
            }
            self.ready.write(self.rx_hs.begin_receive());
        }
        if self.rx.in_frame() && now.wrapping_sub(self.last_rx) > RX_TIMEOUT_TICKS {
            self.rx.timeout();
        }
    }

    // ENGMODEL-LINKS: TR-TPL-PANEL-QUEUE, TR-TPL-PANEL-QUEUE-PENDING, EVT-TPL-PANEL-INPUT
    // TRLC-LINKS: REQ-SDK-301
    fn scan(&mut self) {
        let mut pressed = [false; 32];
        for (i, p) in self.switches.iter().enumerate() {
            pressed[i] = !p.read(); // active low (spec 06 §5.1)
        }
        self.read_touch(&mut pressed);
        for (i, s) in self.sw.iter_mut().enumerate() {
            for e in s.sample(pressed[i]).into_iter().flatten() {
                self.queue.push(InputEvent::Switch {
                    index: i as u8,
                    value: switch_value(e),
                });
            }
        }
        self.queue_encoders();
    }

    /// Touch sensors 20–31; a failed read turns the touch controller off.
    // TRLC-LINKS: REQ-SDK-301
    fn read_touch(&mut self, pressed: &mut [bool; 32]) {
        if !self.touch_ok {
            return;
        }
        match self.touch.read_keys(&mut self.delay) {
            Ok(k) => {
                for (t, &bit) in TOUCH_BIT.iter().enumerate() {
                    pressed[20 + t] = k & (1 << bit) != 0;
                }
            }
            Err(_) => self.touch_ok = false,
        }
    }

    /// Encoder steps since the last scan; encoder 7 suppressed while any of switches 8–11 is
    /// pressed.
    // TRLC-LINKS: REQ-SDK-301
    fn queue_encoders(&mut self) {
        let inhibit7 = (8..=11).any(|i| self.sw[i].is_pressed());
        for (i, &c) in take_encoder_counts().iter().enumerate() {
            let suppressed = i == 7 && inhibit7;
            if c != 0 && !suppressed {
                self.queue.push(InputEvent::Encoder {
                    index: i as u8,
                    steps: c,
                });
            }
        }
    }

    /// Send one message when the host's ready line allows it (spec 06 §3.2).
    // ENGMODEL-LINKS: TR-TPL-PANEL-SEND-READY, TR-TPL-PANEL-SEND-EVENT, EVT-TPL-PANEL-HOST-GRANT
    // TRLC-LINKS: REQ-SDK-301
    fn send(&mut self) {
        if self.pending.is_none() {
            self.pending = self.queue.peek().map(Message::Input);
            self.pop_pending();
        }
        let Some(m) = self.pending else {
            return;
        };
        if self.tx.may_send(self.host_ready.read()) {
            let n = m.encode(&mut self.out);
            send_bytes(&self.out[..n]);
            self.tx.sent();
            self.pending = None;
        }
    }

    /// The queued event just taken as pending leaves the queue.
    // TRLC-LINKS: REQ-SDK-301
    fn pop_pending(&mut self) {
        if self.pending.is_some() {
            self.queue.pop();
        }
    }
}

// TRLC-LINKS: REQ-SDK-302
fn apply_led(c: link::LedCommand) {
    critical_section::with(|cs| {
        if let Some(s) = SHARED.borrow_ref_mut(cs).as_mut() {
            s.leds
                .command(c.index, LedCommand::new(c.mode as u8, c.period, c.colour));
        }
    });
}

// TRLC-LINKS: REQ-SDK-301
fn take_encoder_counts() -> [i32; 8] {
    critical_section::with(|cs| {
        let mut g = SHARED.borrow_ref_mut(cs);
        let s = g.as_mut().unwrap();
        core::array::from_fn::<i32, 8, _>(|i| s.encoders[i].take())
    })
}

// TRLC-LINKS: REQ-SDK-030
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    cortex_m::asm::bkpt();
    loop {
        cortex_m::asm::wfi();
    }
}
