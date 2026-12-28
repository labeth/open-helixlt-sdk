// ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES
//! Host template, Cortex-M0APP side (spec 02 §5: the M0 runs the USB device):
//!
//! - announces itself on the SDK mailbox and echoes every message the M4 sends, with the
//!   type's top bit set;
//! - once the M4 has sent the unit serial (message [`MSG_SERIAL`], spec 08 §2: no enumeration
//!   before the serial is known), brings up USB0 with the descriptors of spec 08, answers the
//!   standard requests, and loops the message pipe (EP 0x01 → EP 0x81) back;
//! - reports bus reset and configuration to the M4 ([`MSG_USB`]).
#![no_std]
#![no_main]
#![expect(
    clippy::deref_addrof,
    reason = "statics are reached through &raw mut, never through a &mut to a static mut"
)]

use cortex_m_rt::entry;
use helixlt_bsp::usb::{Device, Reply, Setup, Speed, Strings};
use lpc43xx_hal::mailbox::{Dir as MbDir, Mailbox};
use lpc43xx_hal::usb::{Dir, Ep, EpConfig, EpType, Event, Usb0, UsbMem};
use lpc43xx_hal::{pac, reset};

/// Message types of this template (our own numbering).
const MSG_HELLO: u16 = 0x0001;
const MSG_SERIAL: u16 = 0x0010;
const MSG_USB: u16 = 0x0011;
const ECHO_FLAG: u16 = 0x8000;

static mut USB_MEM: UsbMem = UsbMem::new();
#[repr(align(32))]
struct Buf([u8; 512]);
static mut EP0_BUF: Buf = Buf([0; 512]);
static mut PIPE_BUF: Buf = Buf([0; 512]);

struct UsbState {
    usb: Usb0,
    dev: Device,
    strings: Strings<'static>,
    pending_addr: Option<u8>,
    pipe_mps: u16,
}

// TRLC-LINKS: REQ-SDK-300
fn report(mb: &Mailbox, what: &[u8]) {
    let _ = mb.send(MbDir::M0ToM4, MSG_USB, what);
    reset::signal_other_core();
}

impl UsbState {
    // TRLC-LINKS: REQ-SDK-300
    fn ep0(&mut self) -> &'static mut [u8; 512] {
        // SAFETY: EP0_BUF is used only by endpoint 0 of this single-threaded loop.
        unsafe { &mut (*(&raw mut EP0_BUF)).0 }
    }
    // TRLC-LINKS: REQ-SDK-300
    fn pipe(&mut self) -> &'static mut [u8; 512] {
        // SAFETY: PIPE_BUF is used only by the message pipe of this loop.
        unsafe { &mut (*(&raw mut PIPE_BUF)).0 }
    }

    /// Start a transfer; one that is too long for the controller stalls the endpoint, so that the host
    /// sees an error instead of wrong data.
    // TRLC-LINKS: REQ-SDK-300, REQ-SDK-541
    fn start(&mut self, at: Ep, addr: u32, len: usize) {
        if self.usb.start(at, addr, len).is_err() {
            self.usb.stall(at.num, at.dir);
        }
    }

    // TRLC-LINKS: REQ-SDK-300
    fn arm_pipe(&mut self) {
        let a = self.pipe().as_ptr() as u32;
        self.start(Ep::new(1, Dir::Out), a, self.pipe_mps as usize);
    }

    // TRLC-LINKS: REQ-SDK-300
    fn setup(&mut self, raw: [u8; 8], mb: &Mailbox) {
        let s = Setup::parse(&raw);
        let buf = self.ep0();
        let addr = buf.as_ptr() as u32;
        match self.dev.setup(&s, &self.strings, buf) {
            Reply::Data(n) => {
                self.start(Ep::new(0, Dir::In), addr, n);
                self.start(Ep::new(0, Dir::Out), addr, 0); // status stage
            }
            Reply::Receive(n) => {
                self.start(Ep::new(0, Dir::Out), addr, n);
                self.start(Ep::new(0, Dir::In), addr, 0);
            }
            Reply::Stall => self.usb.stall(0, Dir::In),
            Reply::Configure(c) => self.configure(c, addr, mb),
            Reply::Interface(i, alt) => self.set_interface(i, alt, addr),
            r => {
                self.apply(r);
                self.start(Ep::new(0, Dir::In), addr, 0);
            }
        }
    }

    /// What a request without data asks for, before its status stage.
    // TRLC-LINKS: REQ-SDK-300, REQ-SDK-545
    fn apply(&mut self, r: Reply) {
        match r {
            Reply::SetAddress(a) => {
                self.pending_addr = Some(a);
                self.usb.set_address(a); // USBADRA: applied after the status IN
            }
            Reply::Halt { ep, on } => self.halt(ep, on),
            _ => {} // Ack
        }
    }

    /// The host halts or releases the endpoint with address `ep`.
    // TRLC-LINKS: REQ-SDK-300, REQ-SDK-545
    fn halt(&mut self, ep: u8, on: bool) {
        let at = Ep::new(ep & 0xF, if ep & 0x80 != 0 { Dir::In } else { Dir::Out });
        if on {
            self.usb.stall(at.num, at.dir);
        } else {
            self.usb.clear_halt(at);
        }
    }

    /// SET_CONFIGURATION `c` (1: the spec 08 configuration, 0: unconfigured).
    // TRLC-LINKS: REQ-SDK-300
    fn configure(&mut self, c: u8, addr: u32, mb: &Mailbox) {
        let hs = self.dev.speed == Speed::High;
        self.pipe_mps = if hs { 512 } else { 64 };
        if c == 1 {
            self.enable_endpoints(hs);
            self.arm_pipe();
            report(mb, b"configured");
        } else {
            for ep in [1u8, 3, 4, 5] {
                self.usb.disable_ep(ep, Dir::Out);
                self.usb.disable_ep(ep, Dir::In);
            }
        }
        self.start(Ep::new(0, Dir::In), addr, 0);
    }

    /// The message pipe; at high speed also the bulk and interrupt endpoints 4 and 5.
    // TRLC-LINKS: REQ-SDK-300
    fn enable_endpoints(&mut self, hs: bool) {
        self.usb
            .configure_ep(Ep::new(1, Dir::Out), EpConfig::bulk(self.pipe_mps));
        self.usb
            .configure_ep(Ep::new(1, Dir::In), EpConfig::bulk(self.pipe_mps));
        if hs {
            self.usb
                .configure_ep(Ep::new(4, Dir::Out), EpConfig::bulk(512));
            self.usb
                .configure_ep(Ep::new(4, Dir::In), EpConfig::bulk(512));
            self.usb.configure_ep(
                Ep::new(5, Dir::In),
                EpConfig {
                    ty: EpType::Interrupt,
                    ..EpConfig::bulk(8)
                },
            );
        }
    }

    /// SET_INTERFACE: audio streaming alt 1: EP 0x03 OUT / 0x83 IN, iso, 224 bytes (spec 08 §4.2).
    // TRLC-LINKS: REQ-SDK-300
    fn set_interface(&mut self, i: u8, alt: u8, addr: u32) {
        let dir = if i == 2 { Dir::Out } else { Dir::In };
        let streaming = i == 2 || i == 3;
        if streaming && alt == 1 {
            self.usb.configure_ep(
                Ep::new(3, dir),
                EpConfig {
                    ty: EpType::Iso,
                    mult: 1,
                    ..EpConfig::bulk(224)
                },
            );
        } else if streaming {
            self.usb.disable_ep(3, dir);
        }
        self.start(Ep::new(0, Dir::In), addr, 0);
    }

    // TRLC-LINKS: REQ-SDK-300
    fn poll(&mut self, mb: &Mailbox) {
        match self.usb.poll() {
            Event::Reset => self.dev.reset(Speed::Full),
            Event::PortChange { high_speed } => self.port_change(high_speed, mb),
            Event::Setup(raw) => self.setup(raw, mb),
            Event::Complete(bits) => self.complete(bits),
            Event::Suspend | Event::None => {}
        }
    }

    /// Speed is valid once the reset (and chirp) has ended (PCI after URI).
    // TRLC-LINKS: REQ-SDK-300
    fn port_change(&mut self, high_speed: bool, mb: &Mailbox) {
        self.dev.speed = if high_speed { Speed::High } else { Speed::Full };
        report(mb, if high_speed { b"port hs" } else { b"port fs" });
    }

    // TRLC-LINKS: REQ-SDK-300
    fn complete(&mut self, bits: u32) {
        // Message pipe OUT done: send the received bytes back on EP 0x81.
        if bits & (1 << 1) != 0 {
            let (rem, err) = self.usb.remaining(1, Dir::Out);
            let n = (self.pipe_mps as usize).saturating_sub(rem);
            if err == 0 && n > 0 {
                let a = self.pipe().as_ptr() as u32;
                self.start(Ep::new(1, Dir::In), a, n);
            } else {
                self.arm_pipe();
            }
        }
        if bits & (1 << 17) != 0 {
            self.arm_pipe();
        }
        let _ = self.pending_addr.take();
    }
}

// TRLC-LINKS: REQ-SDK-030
#[entry]
fn main() -> ! {
    // SAFETY: both linker scripts leave the top 4 KiB of AHB SRAM to the mailbox.
    let mb = unsafe { Mailbox::at_base() };
    // SAFETY: CREG is a fixed MMIO block; the M0 only clears its own event latch.
    let creg = unsafe { &*pac::Creg::ptr() };
    // The M4 initialises the mailbox before releasing the M0 (spec 02 §5).
    while !mb.is_initialised() {}
    while mb.send(MbDir::M0ToM4, MSG_HELLO, b"M0APP up").is_err() {}
    reset::signal_other_core();
    let mut buf = [0u8; 256];
    let mut usb: Option<UsbState> = None;
    loop {
        reset::m0_clear_m4_event(creg);
        let mut any = echo_messages(&mb, &mut buf, &mut usb);
        if let Some(u) = usb.as_mut() {
            u.poll(&mb);
            any = true;
        }
        if any {
            reset::signal_other_core();
        } else {
            cortex_m::asm::wfe();
        }
    }
}

/// Echo every message from the M4; the first serial message starts USB. True if there was one.
// TRLC-LINKS: REQ-SDK-300
fn echo_messages(mb: &Mailbox, buf: &mut [u8; 256], usb: &mut Option<UsbState>) -> bool {
    let mut any = false;
    while let Ok(Some((ty, n))) = mb.recv(MbDir::M4ToM0, buf) {
        let n = n.min(buf.len());
        let starts_usb = ty == MSG_SERIAL && n == 4 && usb.is_none();
        if starts_usb {
            // Owned once: `usb.is_none()` above, and the token makes it checked.
            let Some(u) = start_usb(buf) else {
                continue;
            };
            *usb = Some(u);
        }
        while mb.send(MbDir::M0ToM4, ty | ECHO_FLAG, &buf[..n]).is_err() {}
        any = true;
    }
    any
}

/// USB0 with the spec 08 descriptors for the unit serial in `buf[0..4]`; None if the USB0
/// token was taken.
// TRLC-LINKS: REQ-SDK-300
fn start_usb(buf: &[u8; 256]) -> Option<UsbState> {
    let serial = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    // SAFETY: USB_MEM is handed to the driver once, here.
    let mem = unsafe { &mut *(&raw mut USB_MEM) };
    let p = lpc43xx_hal::periph::Usb0::take()?;
    let mut u = Usb0::own(p, mem);
    u.connect(false);
    Some(UsbState {
        usb: u,
        dev: Device::new(),
        strings: Strings::sdk_default(serial),
        pending_addr: None,
        pipe_mps: 512,
    })
}

// TRLC-LINKS: REQ-SDK-030
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        cortex_m::asm::wfe();
    }
}
