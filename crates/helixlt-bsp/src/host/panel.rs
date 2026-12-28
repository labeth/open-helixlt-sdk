// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Host side of the panel link (spec 06 §2.3, §3, §4) over USART0 and the two ready lines.
//!
//! Polled: call [`PanelLink::poll`] often (at least every 100 µs while a message is arriving at
//! 250 000 baud; the UART FIFO holds 16 bytes ≈ 640 µs).
//!
//! Timing requirements (UNVERIFIED on a unit), enforced here through [`Config`]:
//!
//! - **Hold-off after READY** (spec 06 §2.3 step 5): wait at least 0.5 s after the ready
//!   message before the first message to the panel; the maker's panel firmware, run in the simulator, accepts host
//!   messages only once its touch start-up is done (up to ≈ 0.45 s after reset), and an earlier
//!   20-byte LED command overflows its 16-byte UART FIFO. The driver sends nothing until
//!   [`Config::ready_holdoff_us`] after READY.
//! - **Pacing:** at most one message per [`Config::min_gap_us`], so a panel that services its
//!   UART from a slower loop is never flooded.
//! - **Touch** (spec 06 §5.2): a touch must last about 70 ms before it is reported; UI code
//!   must not rely on shorter touches.
use super::uart_irq;
use super::{divisor, gpio};
use crate::board::{panel_timing as t, uart as uart_div};
use crate::panel_link::{
    DecodeError, Handshake, LedCommand, LinkWatch, Message, Pacing, Receiver, HEADER_LEN,
    MAX_PAYLOAD,
};
use crate::pins;
use lpc43xx_hal::timer::MicroTimer;
use lpc43xx_hal::uart::{Port, Uart};

/// Link state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Panel held in reset.
    Reset,
    /// Waiting for the READY message.
    WaitReady,
    Running {
        version: u32,
    },
}

/// A start of the panel under way: since when.
#[derive(Clone, Copy)]
enum Starting {
    /// Reset is held low.
    Held(u32),
    /// Reset is released; our ready line still has to stay high.
    Released(u32),
}

/// Counters for reporting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub rx_messages: u32,
    pub rx_dropped: u32,
    pub rx_timeouts: u32,
    pub tx_messages: u32,
    /// Messages refused because the transmit queue was full.
    pub tx_dropped: u32,
    /// Starts of the panel that [`PanelLink::poll`] began by itself.
    pub restarts: u32,
}

/// Timing configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// No message is sent until this long after the READY message (default 500 ms, spec 06
    /// §2.3 step 5).
    pub ready_holdoff_us: u32,
    /// Minimum time between the starts of two sent messages (default 2 ms).
    pub min_gap_us: u32,
}

impl Default for Config {
    // TRLC-LINKS: REQ-SDK-203
    fn default() -> Self {
        Self {
            ready_holdoff_us: 500_000,
            min_gap_us: 2_000,
        }
    }
}

pub struct PanelLink {
    pub config: Config,
    pacing: Pacing,
    uart: Uart,
    rx: Receiver,
    hs: Handshake,
    watch: LinkWatch,
    starting: Option<Starting>,
    /// A read is in progress (own line already inverted for it).
    reading: bool,
    last_byte_us: u32,
    pub state: State,
    pub stats: Stats,
}

impl PanelLink {
    /// One pass of the USART0 queues (`host::uart_irq`): queued bytes into the FIFO, received
    /// bytes into the ring. With the default feature `uart-irq` the BSP's USART0 interrupt does
    /// this by itself; call it only when polling (feature off), at least every few ms (the
    /// panel's inter-byte timeout is 50 ms, spec 06 §3.2). [`PanelLink::poll`] calls it too.
    // TRLC-LINKS: REQ-SDK-212
    pub fn service(&mut self) {
        uart_irq::kick(Port::Usart0);
    }

    /// Kept for compatibility: the receive interrupt is enabled by `new` (feature `uart-irq`).
    // TRLC-LINKS: REQ-SDK-212
    pub fn enable_rx_interrupt(&self) {
        self.uart.set_rx_interrupt(true);
    }

    // TRLC-LINKS: REQ-SDK-212
    fn ring_pop(&mut self) -> Option<u8> {
        uart_irq::PANEL_RX.pop()
    }

    /// Bytes queued for sending and not yet in the FIFO.
    // TRLC-LINKS: REQ-SDK-212
    pub fn tx_pending(&self) -> usize {
        uart_irq::PANEL_TX.len()
    }

    /// Configure USART0 (250 000 8N1), hold the panel in reset.
    // ENGMODEL-LINKS: SM-SDK-BSP-PANEL, STATE-SDK-BSP-PANEL-RESET
    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-204
    pub fn new() -> Self {
        Self::with_uart(Uart::new(Port::Usart0, divisor(uart_div::USART0_PANEL)))
    }

    /// [`Self::new`] with the owned USART0 (`lpc43xx_hal::periph::Usart0::take()`).
    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-204
    pub fn own(p: lpc43xx_hal::periph::Usart0) -> Self {
        Self::with_uart(Uart::own(p, divisor(uart_div::USART0_PANEL)))
    }

    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-204
    fn with_uart(uart: Uart) -> Self {
        gpio(&pins::PANEL_RESET_N).write(false);
        Self {
            config: Config::default(),
            pacing: Pacing::default(),
            uart,
            rx: Receiver::new(),
            hs: Handshake::new(),
            watch: LinkWatch::new(0),
            starting: None,
            reading: false,
            last_byte_us: 0,
            state: State::Reset,
            stats: Stats::default(),
        }
        .with_irq()
    }

    // TRLC-LINKS: REQ-SDK-212
    fn with_irq(self) -> Self {
        while uart_irq::PANEL_RX.pop().is_some() {}
        uart_irq::enable(Port::Usart0);
        self
    }

    /// Reprogram the panel through its ROM bootloader (spec 06 §2.4), then do the normal start
    /// and check the reported version. The image is checked first (spec 06 §2.1: magic,
    /// length, checksum, code protection, reported version); `perm` is simulator-only.
    // ENGMODEL-LINKS: IF-SDK-BSP-PANEL-ISP, DO-SDK-BSP-PANEL-IMAGE, FLOW-SDK-BSP-PANEL-LINK
    // TRLC-LINKS: REQ-SDK-205, REQ-SDK-206
    pub fn program(
        &mut self,
        timer: &MicroTimer,
        req: IspRequest<'_>,
    ) -> Result<(), crate::panel_isp::IspError> {
        use crate::panel_isp::{check_image, program, IspError};
        let img = check_image(req.hdr_image, req.reported_version)?;
        let host_ready = gpio(&pins::PANEL_HOST_READY);
        let reset = gpio(&pins::PANEL_RESET_N);
        // Step 1: P2.10 low through reset enters the bootloader.
        host_ready.write(false);
        reset.write(false);
        timer.wait_us(t::ISP_RESET_MS * 1000);
        // The ISP talks to the ROM byte by byte: interrupt-driven queues off meanwhile.
        uart_irq::disable(Port::Usart0);
        self.uart.set_divisor(divisor(uart_div::USART0_PANEL_ISP));
        self.uart.drain_rx();
        reset.write(true);
        timer.wait_us(t::ISP_RESET_MS * 1000);
        let mut io = UartIsp {
            uart: &self.uart,
            timer,
            timeout_us: 200_000,
        };
        let r = program(&mut io, &img, req.perm);
        // Back to the link rate and the normal start (step 5), whatever happened.
        self.uart.set_divisor(divisor(uart_div::USART0_PANEL));
        while uart_irq::PANEL_RX.pop().is_some() {}
        uart_irq::enable(Port::Usart0);
        r?;
        self.start(timer);
        let t0 = timer.now_us();
        while !matches!(self.state, State::Running { .. }) {
            let _ = self.poll(timer);
            if timer.now_us().wrapping_sub(t0) > 1_500_000 {
                return Err(IspError::Protocol("no READY after programming"));
            }
        }
        match self.state {
            State::Running { version } if version == img.version => Ok(()),
            State::Running { version } => Err(IspError::VersionMismatch {
                header: img.version,
                reported: version,
            }),
            _ => Err(IspError::Protocol("state")),
        }
    }

    /// Normal start (spec 06 §2.3): reset low 70 ms, host-ready high, release, 70 ms. Waits for it;
    /// [`Self::restart`] does not.
    // ENGMODEL-LINKS: STATE-SDK-BSP-PANEL-WAIT-READY, EVT-SDK-BSP-PANEL-START, TR-SDK-BSP-PANEL-START, TR-SDK-BSP-PANEL-RESTART-WAITING, TR-SDK-BSP-PANEL-RESTART-RUNNING, IF-SDK-BSP-PANEL-LINK, FLOW-SDK-BSP-PANEL-LINK
    // TRLC-LINKS: REQ-SDK-204
    pub fn start(&mut self, timer: &MicroTimer) {
        self.restart(timer);
        while let Some(step) = self.starting {
            self.start_step(step, timer.now_us());
        }
    }

    /// Begin a start of the panel and return at once: [`Self::poll`] goes on with it, 140 ms in all.
    /// Until READY nothing is sent; afterwards the caller sends its LED state again.
    // ENGMODEL-LINKS: EVT-SDK-BSP-PANEL-START
    // TRLC-LINKS: REQ-SDK-204, REQ-SDK-227
    pub fn restart(&mut self, timer: &MicroTimer) {
        gpio(&pins::PANEL_RESET_N).write(false);
        self.state = State::Reset;
        self.starting = Some(Starting::Held(timer.now_us()));
    }

    // ENGMODEL-LINKS: EVT-SDK-BSP-PANEL-RELEASE, TR-SDK-BSP-PANEL-RELEASE
    // TRLC-LINKS: REQ-SDK-204, REQ-SDK-227
    fn start_step(&mut self, step: Starting, now: u32) {
        let over = |since: u32, ms: u32| now.wrapping_sub(since) >= ms * 1000;
        match step {
            Starting::Held(since) if over(since, t::RESET_LOW_MS) => self.release(now),
            Starting::Released(since) if over(since, t::AFTER_RESET_MS) => self.starting = None,
            _ => {}
        }
    }

    /// Let the panel run, with everything about its last run forgotten. Our ready line is high first,
    /// and stays so for 70 ms: a low one would start the panel's bootloader (spec 06 §2.4).
    // TRLC-LINKS: REQ-SDK-204
    fn release(&mut self, now: u32) {
        self.uart.drain_rx();
        while self.ring_pop().is_some() {}
        gpio(&pins::PANEL_HOST_READY).write(true);
        self.hs = Handshake::new();
        self.watch = LinkWatch::new(now);
        self.rx = Receiver::new();
        self.reading = false;
        gpio(&pins::PANEL_RESET_N).write(true);
        self.pacing.started(now);
        self.starting = Some(Starting::Released(now));
        self.state = State::WaitReady;
    }

    /// Whether both sides wait for each other ([`LinkWatch`]). The panel's line counts once the hold-off
    /// after READY is over.
    // ENGMODEL-LINKS: EVT-SDK-BSP-PANEL-LOST, TR-SDK-BSP-PANEL-LOST-WAITING, TR-SDK-BSP-PANEL-LOST-RUNNING
    // TRLC-LINKS: REQ-SDK-227
    fn lost(&mut self, now: u32) -> bool {
        let running = matches!(self.state, State::Running { .. });
        self.pass_pacing(now);
        let fits = (running && !self.pacing.is_held_off()).then(|| self.may_send());
        self.watch.lost(fits, now)
    }

    /// Whether the panel runs and may be read; goes on with a start that is under way, and begins one
    /// when the link is out of step.
    // TRLC-LINKS: REQ-SDK-204, REQ-SDK-227
    fn may_read(&mut self, timer: &MicroTimer, now: u32) -> bool {
        if let Some(step) = self.starting {
            self.start_step(step, now);
            return false;
        }
        if self.state == State::Reset {
            return false;
        }
        let lost = self.lost(now);
        if lost {
            self.stats.restarts += 1;
            self.restart(timer);
        }
        !lost
    }

    /// Receive progress; returns a message when one completes. Unknown or malformed messages
    /// are counted and dropped (spec 06 §4). A READY after start-up sets the state back to
    /// `Running` with the new version (the caller should resend its LED state). A link on which both
    /// sides wait for each other is started again; the state is `Reset` and `WaitReady` meanwhile.
    // ENGMODEL-LINKS: IF-SDK-BSP-PANEL-LINK, DO-SDK-BSP-PANEL-MESSAGE
    // TRLC-LINKS: REQ-SDK-201, REQ-SDK-202, REQ-SDK-203
    pub fn poll(&mut self, timer: &MicroTimer) -> Option<Message> {
        let now = timer.now_us();
        if !self.may_read(timer, now) {
            return None;
        }
        if !self.reading {
            // Receiver: invert own ready line immediately before reading a message.
            let lvl = self.hs.begin_receive();
            gpio(&pins::PANEL_HOST_READY).write(lvl);
            self.reading = true;
            self.last_byte_us = now;
        }
        self.service();
        while let Some(b) = self.ring_pop() {
            self.last_byte_us = now;
            if let Some(f) = self.rx.push(b) {
                let decoded = Message::decode(f.ty, f.payload);
                return self.received(decoded, now);
            }
        }
        // Timeout: discard a partial frame, keep waiting without inverting again (§3.2).
        if self.rx.in_frame() && now.wrapping_sub(self.last_byte_us) > t::READ_TIMEOUT_MS * 1000 {
            self.rx.timeout();
            self.watch.broke_off();
            self.stats.rx_timeouts += 1;
        }
        None
    }

    /// A complete message (decoded or not) received at `now`.
    // ENGMODEL-LINKS: STATE-SDK-BSP-PANEL-RUNNING, EVT-SDK-BSP-PANEL-READY, EVT-SDK-BSP-PANEL-MESSAGE, TR-SDK-BSP-PANEL-READY, TR-SDK-BSP-PANEL-READY-AGAIN, TR-SDK-BSP-PANEL-MESSAGE-WAITING, TR-SDK-BSP-PANEL-MESSAGE-RUNNING
    // TRLC-LINKS: REQ-SDK-201, REQ-SDK-204
    fn received(&mut self, decoded: Result<Message, DecodeError>, now: u32) -> Option<Message> {
        self.reading = false;
        let Ok(m) = decoded else {
            self.stats.rx_dropped += 1;
            return None;
        };
        self.stats.rx_messages += 1;
        if let Message::Ready { version } = m {
            self.state = State::Running { version };
            self.pacing.started(now);
            // the panel has just started, perhaps by itself
            self.hs.peer_started();
            self.watch.sent();
        }
        Some(m)
    }

    /// May a message be sent now (peer's ready line at the expected level)?
    // TRLC-LINKS: REQ-SDK-203
    pub fn may_send(&self) -> bool {
        self.hs.may_send(gpio(&pins::PANEL_READY).read())
    }

    /// Whether the hold-off and pacing of [`Config`] allow a message at `now`.
    // ENGMODEL-LINKS: EVT-SDK-BSP-PANEL-HOLDOFF, TR-SDK-BSP-PANEL-HOLDOFF
    // TRLC-LINKS: REQ-SDK-203
    pub fn paced(&mut self, now: u32) -> bool {
        self.pass_pacing(now);
        self.pacing.may_send()
    }

    // TRLC-LINKS: REQ-SDK-203
    fn pass_pacing(&mut self, now: u32) {
        let c = self.config;
        self.pacing.pass(now, (c.ready_holdoff_us, c.min_gap_us));
    }

    /// Queue a message if the state, the hold-off/pacing and the handshake allow; returns
    /// whether it was queued. Up to 16 bytes go into the FIFO at once; the BSP's USART0
    /// interrupt sends the rest as the FIFO empties (feature `uart-irq`, default), well inside
    /// the panel's 50 ms inter-byte timeout (spec 06 §3.2). When polling (feature off), call
    /// [`PanelLink::service`] at least every few ms. An LED command is 20 bytes.
    // ENGMODEL-LINKS: EVT-SDK-BSP-PANEL-SEND, TR-SDK-BSP-PANEL-SEND, DO-SDK-BSP-PANEL-MESSAGE
    // TRLC-LINKS: REQ-SDK-203, REQ-SDK-213
    pub fn try_send(&mut self, timer: &MicroTimer, m: &Message) -> bool {
        let now = timer.now_us();
        if !matches!(self.state, State::Running { .. }) || !self.paced(now) || !self.may_send() {
            return false;
        }
        let mut buf = [0u8; HEADER_LEN + MAX_PAYLOAD];
        let n = m.encode(&mut buf);
        if !uart_irq::PANEL_TX.push(&buf[..n]) {
            self.stats.tx_dropped += 1;
            return false;
        }
        self.pacing.sent(now);
        self.service();
        self.hs.sent();
        self.watch.sent();
        self.stats.tx_messages += 1;
        true
    }

    /// Send an LED command, waiting up to `wait.timeout_us` for the handshake (polling receive
    /// meanwhile, messages received during the wait are returned through `on_rx`).
    // TRLC-LINKS: REQ-SDK-203
    pub fn send_led(
        &mut self,
        wait: Deadline<'_>,
        cmd: LedCommand,
        mut on_rx: impl FnMut(Message),
    ) -> bool {
        let timer = wait.timer;
        let t0 = timer.now_us();
        loop {
            if self.try_send(timer, &Message::Led(cmd)) {
                self.flush_tx();
                return true;
            }
            if let Some(m) = self.poll(timer) {
                on_rx(m);
            }
            if timer.now_us().wrapping_sub(t0) > wait.timeout_us {
                return false;
            }
        }
    }

    /// Polling build: a waiting helper lets the whole message out (≈ 1 ms). With `uart-irq`
    /// the USART0 interrupt does it.
    // TRLC-LINKS: REQ-SDK-212
    #[inline]
    fn flush_tx(&mut self) {
        #[cfg(not(feature = "uart-irq"))]
        while !uart_irq::PANEL_TX.is_empty() {
            self.service();
        }
    }
}

/// A bounded wait: the timer and the budget in µs.
#[derive(Clone, Copy)]
pub struct Deadline<'a> {
    pub timer: &'a MicroTimer,
    pub timeout_us: u32,
}

/// What [`PanelLink::program`] writes: a spec 06 §2.1 image (header + flash bytes), the
/// version the firmware reports if the caller can tell (see [`crate::panel_isp::check_image`])
/// and the permission (simulator only).
#[derive(Clone, Copy, Debug)]
pub struct IspRequest<'a> {
    pub hdr_image: &'a [u8],
    pub reported_version: Option<u32>,
    pub perm: crate::panel_isp::Permission,
}

impl Default for PanelLink {
    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-204
    fn default() -> Self {
        Self::new()
    }
}

/// The ISP byte transport over USART0 with a receive timeout.
struct UartIsp<'a> {
    uart: &'a Uart,
    timer: &'a MicroTimer,
    timeout_us: u32,
}

impl crate::panel_isp::IspIo for UartIsp<'_> {
    // TRLC-LINKS: REQ-SDK-205
    fn send(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.uart.write_byte(b);
        }
    }
    // TRLC-LINKS: REQ-SDK-205
    fn recv(&mut self) -> Option<u8> {
        let t0 = self.timer.now_us();
        loop {
            if let Some(Ok(b)) = self.uart.try_read() {
                return Some(b);
            }
            if self.timer.now_us().wrapping_sub(t0) > self.timeout_us {
                return None;
            }
        }
    }
}
