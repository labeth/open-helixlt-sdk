// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! USB0 device controller (UM10503 ch. 24), polled, one transfer descriptor per endpoint and
//! direction. Clock set-up: PLL0USB at 480 MHz from the 12 MHz crystal (UM10503 Table 148),
//! BASE_USB0_CLK, the CCU branch and the PHY power (CREG0 USB0PHY).
//!
//! Registers (device mode): USBCMD RS 0, RST 1, SUTW 13, ATDTW 14; USBSTS UI 0, UEI 1, PCI 2,
//! URI 6, SRI 7, SLI 8; DEVICEADDR USBADR 31..25, USBADRA 24; PORTSC1 PFSC 24, PSPD 27..26;
//! USBMODE CM 1..0 (2 = device), SLOM 3; ENDPTCTRLn RXS 0, RXT 3..2, RXR 6, RXE 7, TXS 16,
//! TXT 19..18, TXR 22, TXE 23; ENDPTPRIME/FLUSH/STAT/COMPLETE: OUT endpoint n bit n, IN bit
//! 16 + n.
//!
//! Endpoint queue heads (dQH, 64 bytes, list 2 KiB aligned, OUT then IN per endpoint):
//! capabilities (MULT 31..30, ZLT 29, MPL 26..16, IOS 15), current dTD, next dTD, token,
//! buffer pointers 0..4, reserved, setup buffer (8 bytes). Transfer descriptors (dTD, 32-byte
//! aligned): next (T bit 0), token (TOTAL_BYTES 30..16, IOC 15, status 7..0: ACTIVE 7,
//! HALTED 6, BUFFER_ERR 5, TRANSACTION_ERR 3), buffer pointers 0..4 (pages of 4 KiB).
//!
//! Every wait for the controller ends after a fixed time ([`limit`]).
use crate::pac;
use crate::reg::{rd, rmw, wr};
use crate::time;

/// Time limits, µs.
pub mod limit {
    /// PLL0USB lock, controller reset.
    pub const BRING_UP: u32 = 20_000;
    /// Prime, flush and the trip wires: a few USB clocks, or the packet in progress.
    pub const ENDPOINT: u32 = 1_000;
}

/// What did not start in the bring-up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BringUpError {
    /// PLL0USB does not lock.
    Pll,
    /// The branch clock does not run.
    Clock,
    /// The controller stays in reset.
    Reset,
}

pub const MAX_ENDPOINTS: usize = 6;

/// Endpoint queue head.
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, Default)]
pub struct Dqh {
    pub cap: u32,
    pub current: u32,
    pub next: u32,
    pub token: u32,
    pub buf: [u32; 5],
    _r: u32,
    pub setup: [u32; 2],
    _pad: [u32; 4],
}

/// Transfer descriptor.
#[repr(C, align(32))]
#[derive(Clone, Copy, Debug, Default)]
pub struct Dtd {
    pub next: u32,
    pub token: u32,
    pub buf: [u32; 5],
    _r: u32,
}

/// Queue heads and descriptors; must be in RAM the USB0 DMA can reach (AHB SRAM).
#[repr(C, align(2048))]
pub struct UsbMem {
    pub qh: [Dqh; 2 * MAX_ENDPOINTS],
    pub td: [Dtd; 2 * MAX_ENDPOINTS],
}

impl UsbMem {
    // TRLC-LINKS: REQ-SDK-010
    pub const fn new() -> Self {
        const Q: Dqh = Dqh {
            cap: 0,
            current: 0,
            next: 1,
            token: 0,
            buf: [0; 5],
            _r: 0,
            setup: [0; 2],
            _pad: [0; 4],
        };
        const T: Dtd = Dtd {
            next: 1,
            token: 0,
            buf: [0; 5],
            _r: 0,
        };
        Self {
            qh: [Q; 2 * MAX_ENDPOINTS],
            td: [T; 2 * MAX_ENDPOINTS],
        }
    }
}

impl Default for UsbMem {
    // TRLC-LINKS: REQ-SDK-010
    fn default() -> Self {
        Self::new()
    }
}

/// Direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Out = 0,
    In = 1,
}

/// Endpoint type (ENDPTCTRL RXT/TXT).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EpType {
    Control = 0,
    Iso = 1,
    Bulk = 2,
    Interrupt = 3,
}

/// An endpoint: number (0..=5) and direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ep {
    pub num: u8,
    pub dir: Dir,
}

impl Ep {
    /// Endpoint `num` in direction `dir`.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn new(num: u8, dir: Dir) -> Self {
        Self { num, dir }
    }
}

/// How [`Usb0::configure_ep`] sets up an endpoint: type, max packet size (bytes, 11 bits) and
/// the high-bandwidth multiplier (dQH Mult, isochronous only; 0 otherwise).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EpConfig {
    pub ty: EpType,
    pub max_packet: u16,
    pub mult: u8,
    /// An IN transfer of whole packets ends with an empty packet, so that a host that does not know
    /// the length sees the end. Not for a protocol that tells the length beforehand (mass storage).
    pub empty_end: bool,
}

impl EpConfig {
    /// A bulk endpoint without empty packets at the end of a transfer.
    // TRLC-LINKS: REQ-SDK-010
    pub const fn bulk(max_packet: u16) -> Self {
        Self {
            ty: EpType::Bulk,
            max_packet,
            mult: 0,
            empty_end: false,
        }
    }

    /// The capability word of the queue head (UM10503 Table 499). Bit 29 switches the empty packet
    /// off; on an OUT endpoint it would wait for one, so it stays off there.
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-546
    const fn capabilities(self, dir: Dir) -> u32 {
        let iso = matches!(self.ty, EpType::Iso);
        let empty_end = self.empty_end && matches!(dir, Dir::In);
        let zlt_off = if iso || empty_end { 0 } else { ZLT_OFF };
        ((self.mult as u32 & 3) << 30) | zlt_off | ((self.max_packet as u32 & 0x7FF) << 16)
    }
}

// TRLC-LINKS: REQ-SDK-010
const fn bit(ep: u8, dir: Dir) -> u32 {
    match dir {
        Dir::Out => 1 << ep,
        Dir::In => 1 << (16 + ep),
    }
}

/// ENDPTCTRL enable bit of a direction: RXE or TXE.
// TRLC-LINKS: REQ-SDK-010
const fn enable_bit(dir: Dir) -> u32 {
    match dir {
        Dir::Out => 1 << 7,
        Dir::In => 1 << 23,
    }
}

/// `dsb`, on a build host nothing.
// TRLC-LINKS: REQ-SDK-010
#[inline(always)]
fn dsb() {
    #[cfg(target_arch = "arm")]
    cortex_m::asm::dsb();
}

pub mod token {
    pub const ACTIVE: u32 = 1 << 7;
    pub const HALTED: u32 = 1 << 6;
    pub const ERRORS: u32 = (1 << 6) | (1 << 5) | (1 << 3);
    pub const IOC: u32 = 1 << 15;
}

/// Bus events from [`Usb0::poll`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    None,
    /// Bus reset started (URI). The speed is not known yet: it follows as [`Event::PortChange`]
    /// when the reset (and the high-speed chirp) ends.
    Reset,
    /// Port change (PCI) after a reset: PORTSC1.PSPD now gives the speed (UM10503 ch. 24).
    PortChange {
        high_speed: bool,
    },
    /// SETUP packet on endpoint 0.
    Setup([u8; 8]),
    /// Transfers completed: ENDPTCOMPLETE bits (OUT n = bit n, IN n = bit 16 + n).
    Complete(u32),
    Suspend,
}

/// dQH capabilities bit ZLT: no empty packet after a whole number of packets.
const ZLT_OFF: u32 = 1 << 29;

/// The transfer is longer than one descriptor carries ([`max_transfer`]): nothing was started. The
/// caller splits it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

/// The status flags of OTGSC, bits 22..16 (UM10503 Table 487).
const OTGSC_FLAGS: u32 = 0x7F << 16;

/// Why [`Usb0::start`] did not start a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartError {
    /// See [`TooLong`].
    TooLong,
    /// The endpoint is not enabled ([`Usb0::is_enabled`]), or the controller does not take it.
    NotReady,
}

/// The longest transfer from or into a buffer at `addr`: a descriptor points to five pages of 4 KiB,
/// and the first counts from `addr` on (UM10503 Table 503: at most 0x5000 bytes, for an aligned
/// buffer).
// TRLC-LINKS: REQ-SDK-541
pub const fn max_transfer(addr: u32) -> usize {
    0x5000 - (addr & 0xFFF) as usize
}

impl Dtd {
    /// The descriptor of an active transfer of `len` bytes at `addr` (page 0 carries the offset) that
    /// reports its end. The only way to make one: the length field would silently cut a longer
    /// transfer, 32 KiB to nothing.
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-110, REQ-SDK-541
    const fn new(addr: u32, len: usize) -> Result<Self, TooLong> {
        if len > max_transfer(addr) {
            return Err(TooLong);
        }
        let page = addr & !0xFFF;
        Ok(Self {
            next: 1,
            token: ((len as u32) << 16) | token::IOC | token::ACTIVE,
            buf: [
                addr,
                page.wrapping_add(0x1000),
                page.wrapping_add(0x2000),
                page.wrapping_add(0x3000),
                page.wrapping_add(0x4000),
            ],
            _r: 0,
        })
    }
}

/// The USB0 device controller.
pub struct Usb0 {
    rb: &'static pac::usb0::RegisterBlock,
    mem: &'static mut UsbMem,
}

impl Usb0 {
    /// Bring up PLL0USB (480 MHz), BASE_USB0_CLK, the branch clock and the PHY; reset the
    /// controller into device mode with EP0 set up (max packet 64). Not yet connected (RS = 0).
    /// Panics if a step does not end in time ([`Usb0::try_own`] returns the error instead).
    // TRLC-LINKS: REQ-SDK-010
    pub fn own(p: crate::periph::Usb0, mem: &'static mut UsbMem) -> Self {
        Self::try_own(p, mem).expect("USB0 bring-up")
    }
    /// [`Usb0::own`] without the token (marks it taken).
    // TRLC-LINKS: REQ-SDK-010
    pub fn new(mem: &'static mut UsbMem) -> Self {
        Self::try_new(mem).expect("USB0 bring-up")
    }
    /// [`Usb0::own`], or what did not start.
    // TRLC-LINKS: REQ-SDK-010
    pub fn try_own(
        _p: crate::periph::Usb0,
        mem: &'static mut UsbMem,
    ) -> Result<Self, BringUpError> {
        Self::bring_up(mem)
    }
    /// [`Usb0::new`], or what did not start.
    // TRLC-LINKS: REQ-SDK-010
    pub fn try_new(mem: &'static mut UsbMem) -> Result<Self, BringUpError> {
        crate::periph::Usb0::mark();
        Self::bring_up(mem)
    }
    // TRLC-LINKS: REQ-SDK-010
    fn bring_up(mem: &'static mut UsbMem) -> Result<Self, BringUpError> {
        // SAFETY: (this and the three below) the PAC's fixed MMIO address of the block (UM10503 memory map, checked by lpc43xx-pac tests/layout.rs); shared references to its registers are sound, every access is volatile. Exclusive use of the peripheral is a convention of the caller (docs/unsafe-audit.md).
        let cgu = unsafe { &*pac::Cgu::ptr() };
        // SAFETY: as above.
        let ccu1 = unsafe { &*pac::Ccu1::ptr() };
        // SAFETY: as above.
        let creg = unsafe { &*pac::Creg::ptr() };
        // SAFETY: as above.
        let rb = unsafe { &*pac::Usb0::ptr() };
        Self::start_clocks(cgu, ccu1, creg)?;
        Self::reset_controller(rb, mem)
    }

    // TRLC-LINKS: REQ-SDK-010
    fn start_clocks(
        cgu: &pac::cgu::RegisterBlock,
        ccu1: &pac::ccu1::RegisterBlock,
        creg: &pac::creg::RegisterBlock,
    ) -> Result<(), BringUpError> {
        if crate::clocks::start_crystal(cgu) {
            time::wait(crate::clocks::CRYSTAL_SETTLE_US, || false);
        }
        // PLL0USB (UM10503 §12.7.4.5 steps, Table 148 values for a 12 MHz input; CTRL bits
        // Table 125: PD 0, DIRECTI 2, DIRECTO 3, CLKEN 4, AUTOBLOCK 11, CLK_SEL 28..24).
        const CTRL_BASE: u32 = (0x06 << 24) | (1 << 11) | (1 << 3) | (1 << 2);
        wr(cgu.pll0usb_ctrl(), CTRL_BASE | 1);
        wr(cgu.pll0usb_mdiv(), 0x0616_7FFA);
        wr(cgu.pll0usb_np_div(), 0x0030_2062);
        wr(cgu.pll0usb_ctrl(), CTRL_BASE);
        if !time::wait(limit::BRING_UP, || rd(cgu.pll0usb_stat()) & 1 != 0) {
            return Err(BringUpError::Pll);
        }
        wr(cgu.pll0usb_ctrl(), CTRL_BASE | (1 << 4));
        // BASE_USB0_CLK = PLL0USB (source 0x07), autoblock.
        wr(
            cgu.base_usb0_clk(),
            crate::clocks::base_clk(crate::clocks::Source::Pll0Usb, true, false),
        );
        if !crate::clocks::enable_branch(ccu1.clk_m4_usb0_cfg(), ccu1.clk_m4_usb0_stat()) {
            return Err(BringUpError::Clock);
        }
        // CREG0 bit 5 USB0PHY: 0 = PHY powered (UM10503 Table 94).
        rmw(creg.creg0(), 1 << 5, 0);
        Ok(())
    }

    /// Controller reset, then device mode with setup lockout off.
    // ENGMODEL-LINKS: SM-SDK-HAL-USB, STATE-SDK-HAL-USB-DETACHED, IF-SDK-HAL-USB0, FLOW-SDK-HAL-USB-DEVICE
    // TRLC-LINKS: REQ-SDK-010
    fn reset_controller(
        rb: &'static pac::usb0::RegisterBlock,
        mem: &'static mut UsbMem,
    ) -> Result<Self, BringUpError> {
        wr(rb.usbcmd_d(), 1 << 1);
        if !time::wait(limit::BRING_UP, || rd(rb.usbcmd_d()) & (1 << 1) == 0) {
            return Err(BringUpError::Reset);
        }
        wr(rb.usbmode_d(), 2 | (1 << 3));
        // OTGSC bit 3 OT must be 1 in device mode: the pull-down on DM (UM10503 Table 487). The
        // flags of the register clear on a 1, so they are written as 0.
        rmw(rb.otgsc(), OTGSC_FLAGS, 1 << 3);
        *mem = UsbMem::new();
        mem.qh[0].cap = (64 << 16) | (1 << 15); // EP0 OUT: MPL 64, IOS
        mem.qh[1].cap = 64 << 16; // EP0 IN
        wr(rb.endpointlistaddr(), mem.qh.as_ptr() as u32);
        wr(rb.usbintr_d(), 0);
        Ok(Self { rb, mem })
    }

    /// Connect (RS = 1, pull-up on). With `full_speed_only`, PORTSC1.PFSC forces FS.
    // ENGMODEL-LINKS: STATE-SDK-HAL-USB-ATTACHED, TR-SDK-HAL-USB-CONNECT, EVT-SDK-HAL-USB-CONNECT
    // TRLC-LINKS: REQ-SDK-010
    pub fn connect(&mut self, full_speed_only: bool) {
        if full_speed_only {
            rmw(self.rb.portsc1_d(), 0, 1 << 24);
        }
        rmw(self.rb.usbcmd_d(), 0, 1);
    }

    // ENGMODEL-LINKS: TR-SDK-HAL-USB-DISCONNECT-ATTACHED, TR-SDK-HAL-USB-DISCONNECT-DEFAULT, TR-SDK-HAL-USB-DISCONNECT-ADDRESSED, EVT-SDK-HAL-USB-DISCONNECT
    // TRLC-LINKS: REQ-SDK-010
    pub fn disconnect(&mut self) {
        rmw(self.rb.usbcmd_d(), 1, 0);
    }

    // TRLC-LINKS: REQ-SDK-010
    fn is_high_speed(&self) -> bool {
        (rd(self.rb.portsc1_d()) >> 26) & 3 == 2
    }

    /// Poll for one event.
    // ENGMODEL-LINKS: EVT-SDK-HAL-USB-BUS-RESET, EVT-SDK-HAL-USB-SETUP, IF-SDK-HAL-USB0, DO-SDK-HAL-USB-TRANSFER
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-108, REQ-SDK-109
    pub fn poll(&mut self) -> Event {
        let sts = rd(self.rb.usbsts_d());
        if sts & (1 << 6) != 0 {
            wr(self.rb.usbsts_d(), 1 << 6);
            self.bus_reset();
            return Event::Reset;
        }
        if sts != 0 {
            wr(
                self.rb.usbsts_d(),
                sts & ((1 << 0) | (1 << 1) | (1 << 2) | (1 << 7) | (1 << 8)),
            );
        }
        if sts & (1 << 2) != 0 {
            return Event::PortChange {
                high_speed: self.is_high_speed(),
            };
        }
        if rd(self.rb.endptsetupstat()) & 1 != 0 {
            return Event::Setup(self.read_setup());
        }
        let c = rd(self.rb.endptcomplete());
        if c != 0 {
            wr(self.rb.endptcomplete(), c);
            return Event::Complete(c);
        }
        if sts & (1 << 8) != 0 {
            return Event::Suspend;
        }
        Event::None
    }

    // ENGMODEL-LINKS: STATE-SDK-HAL-USB-DEFAULT, TR-SDK-HAL-USB-RESET-ATTACHED, TR-SDK-HAL-USB-RESET-DEFAULT, TR-SDK-HAL-USB-RESET-ADDRESSED
    // TRLC-LINKS: REQ-SDK-108
    fn bus_reset(&mut self) {
        wr(self.rb.endptsetupstat(), rd(self.rb.endptsetupstat()));
        wr(self.rb.endptcomplete(), rd(self.rb.endptcomplete()));
        // A primed endpoint that stays so is cancelled by the flush.
        time::wait(limit::ENDPOINT, || rd(self.rb.endptprime()) == 0);
        self.flush(0xFFFF_FFFF);
        wr(self.rb.deviceaddr(), 0);
        for ep in 1..MAX_ENDPOINTS {
            self.ep_ctrl_write(ep as u8, 0);
        }
    }

    /// Cancel the primed transfers of the endpoint bits `b`.
    // TRLC-LINKS: REQ-SDK-010
    fn flush(&self, b: u32) {
        // The controller refuses to flush an endpoint in the middle of a packet, and ENDPTSTAT then
        // still shows it: again (UM10503 §24.10.11.5).
        time::wait(limit::ENDPOINT, || {
            wr(self.rb.endptflush(), b);
            time::wait(limit::ENDPOINT, || rd(self.rb.endptflush()) & b == 0);
            rd(self.rb.endptstat()) & b == 0
        });
    }

    /// Read the SETUP packet with the setup trip wire (UM10503 ch. 24 setup packet handling).
    // ENGMODEL-LINKS: TR-SDK-HAL-USB-SETUP-DEFAULT, TR-SDK-HAL-USB-SETUP-ADDRESSED
    // TRLC-LINKS: REQ-SDK-109
    fn read_setup(&mut self) -> [u8; 8] {
        wr(self.rb.endptsetupstat(), 1);
        let mut s = [0; 2];
        time::wait(limit::ENDPOINT, || {
            rmw(self.rb.usbcmd_d(), 0, 1 << 13);
            // SAFETY: `&raw const` of fields of our own `&'static mut UsbMem` (valid, aligned);
            // volatile because the controller writes the setup buffer (UM10503 §23.10.4).
            let s0 = unsafe { core::ptr::read_volatile(&raw const self.mem.qh[0].setup[0]) };
            // SAFETY: as above.
            let s1 = unsafe { core::ptr::read_volatile(&raw const self.mem.qh[0].setup[1]) };
            s = [s0, s1];
            rd(self.rb.usbcmd_d()) & (1 << 13) != 0
        });
        rmw(self.rb.usbcmd_d(), 1 << 13, 0);
        // A new setup cancels pending EP0 transfers.
        self.flush(bit(0, Dir::Out) | bit(0, Dir::In));
        let mut b = [0u8; 8];
        b[..4].copy_from_slice(&s[0].to_le_bytes());
        b[4..].copy_from_slice(&s[1].to_le_bytes());
        b
    }

    /// Set the device address with USBADRA: it takes effect after the next IN status stage.
    // ENGMODEL-LINKS: STATE-SDK-HAL-USB-ADDRESSED, TR-SDK-HAL-USB-ADDRESS, EVT-SDK-HAL-USB-SET-ADDRESS
    // TRLC-LINKS: REQ-SDK-010
    pub fn set_address(&mut self, addr: u8) {
        wr(self.rb.deviceaddr(), ((addr as u32) << 25) | (1 << 24));
    }

    // TRLC-LINKS: REQ-SDK-010
    fn ep_ctrl_write(&self, ep: u8, v: u32) {
        match ep {
            0 => wr(self.rb.endptctrl0(), v),
            1 => wr(self.rb.endptctrl1(), v),
            2 => wr(self.rb.endptctrl2(), v),
            3 => wr(self.rb.endptctrl3(), v),
            4 => wr(self.rb.endptctrl4(), v),
            _ => wr(self.rb.endptctrl5(), v),
        }
    }

    // TRLC-LINKS: REQ-SDK-010
    fn ep_ctrl_rmw(&self, ep: u8, clear: u32, set: u32) {
        match ep {
            0 => rmw(self.rb.endptctrl0(), clear, set),
            1 => rmw(self.rb.endptctrl1(), clear, set),
            2 => rmw(self.rb.endptctrl2(), clear, set),
            3 => rmw(self.rb.endptctrl3(), clear, set),
            4 => rmw(self.rb.endptctrl4(), clear, set),
            _ => rmw(self.rb.endptctrl5(), clear, set),
        }
    }

    /// Whether endpoint `at` may be primed. Endpoint 0 always is enabled; another one is not
    /// after a bus reset until the host configures the device again, and priming it then never
    /// ends.
    // TRLC-LINKS: REQ-SDK-010
    pub fn is_enabled(&self, at: Ep) -> bool {
        let v = match at.num {
            0 => return true,
            1 => rd(self.rb.endptctrl1()),
            2 => rd(self.rb.endptctrl2()),
            3 => rd(self.rb.endptctrl3()),
            4 => rd(self.rb.endptctrl4()),
            _ => rd(self.rb.endptctrl5()),
        };
        v & enable_bit(at.dir) != 0
    }

    /// Whether an answer on endpoint 0 that is a whole number of packets ends with an empty packet:
    /// only if it is shorter than the host asked for. The other endpoints have
    /// [`EpConfig::empty_end`].
    // TRLC-LINKS: REQ-SDK-010
    pub fn answer_with_empty_end(&mut self, on: bool) {
        let cap = &mut self.mem.qh[Dir::In as usize].cap;
        if on {
            *cap &= !ZLT_OFF;
        } else {
            *cap |= ZLT_OFF;
        }
    }

    /// Enable endpoint `at` (1..=5, either direction) as `cfg` says (data toggle reset).
    // ENGMODEL-LINKS: TR-SDK-HAL-USB-ENABLE-DEFAULT, TR-SDK-HAL-USB-ENABLE-ADDRESSED, EVT-SDK-HAL-USB-ENABLE-EP
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-546
    pub fn configure_ep(&mut self, at: Ep, cfg: EpConfig) {
        let Ep { num: ep, dir } = at;
        let ty = cfg.ty;
        let i = 2 * ep as usize + dir as usize;
        self.mem.qh[i] = Dqh {
            cap: cfg.capabilities(dir),
            next: 1,
            ..Dqh::default()
        };
        let (shift_t, en, rst) = match dir {
            Dir::Out => (2, 1 << 7, 1 << 6),
            Dir::In => (18, 1 << 23, 1 << 22),
        };
        let mask = (3 << shift_t) | en | rst | if dir == Dir::Out { 1 } else { 1 << 16 };
        // the other direction may not stay of the control type, its value after a reset (§24.6.24)
        let (other, shift_o) = match dir {
            Dir::Out => (Dir::In, 18),
            Dir::In => (Dir::Out, 2),
        };
        let (clear, set) = if self.is_enabled(Ep::new(ep, other)) {
            (0, 0)
        } else {
            (3 << shift_o, (EpType::Bulk as u32) << shift_o)
        };
        self.ep_ctrl_rmw(ep, mask | clear, ((ty as u32) << shift_t) | en | rst | set);
    }

    /// Disable an endpoint direction.
    // ENGMODEL-LINKS: TR-SDK-HAL-USB-DISABLE-DEFAULT, TR-SDK-HAL-USB-DISABLE-ADDRESSED, EVT-SDK-HAL-USB-DISABLE-EP
    // TRLC-LINKS: REQ-SDK-010
    pub fn disable_ep(&mut self, ep: u8, dir: Dir) {
        self.ep_ctrl_rmw(ep, enable_bit(dir), 0);
        self.flush(bit(ep, dir));
    }

    /// Stall endpoint 0 (both directions; cleared by the next SETUP) or another endpoint.
    // TRLC-LINKS: REQ-SDK-010
    pub fn stall(&mut self, ep: u8, dir: Dir) {
        let s = if ep == 0 {
            1 | (1 << 16)
        } else if dir == Dir::Out {
            1
        } else {
            1 << 16
        };
        self.ep_ctrl_rmw(ep, 0, s);
    }

    /// Release endpoint `at` (1..=5) after [`Usb0::stall`], for the host's CLEAR_FEATURE of
    /// ENDPOINT_HALT: its data toggle starts anew, as the host's does (UM10503 p. 686). A transfer
    /// started while it was stalled now goes on.
    // TRLC-LINKS: REQ-SDK-545
    pub fn clear_halt(&mut self, at: Ep) {
        let (stall, toggle_reset) = match at.dir {
            Dir::Out => (1, 1 << 6),
            Dir::In => (1 << 16, 1 << 22),
        };
        self.ep_ctrl_rmw(at.num, stall, toggle_reset);
    }

    /// Start a transfer on endpoint `at` from/into the buffer at `addr` of `len` bytes, at most
    /// [`max_transfer`]; the buffer must stay valid until completion. After an error nothing moves.
    // ENGMODEL-LINKS: DO-SDK-HAL-USB-TRANSFER
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-541
    pub fn start(&mut self, at: Ep, addr: u32, len: usize) -> Result<(), StartError> {
        if !self.is_enabled(at) {
            return Err(StartError::NotReady);
        }
        let Ep { num: ep, dir } = at;
        let i = 2 * ep as usize + dir as usize;
        let td = &mut self.mem.td[i];
        *td = Dtd::new(addr, len).map_err(|TooLong| StartError::TooLong)?;
        let td_addr = td as *const Dtd as u32;
        self.mem.qh[i].next = td_addr;
        self.mem.qh[i].token &= !(token::ACTIVE | token::HALTED);
        dsb();
        let b = bit(ep, dir);
        wr(self.rb.endptprime(), b);
        if !time::wait(limit::ENDPOINT, || rd(self.rb.endptprime()) & b == 0) {
            return Err(StartError::NotReady);
        }
        Ok(())
    }

    /// Whether the transfer on `ep`/`dir` is still active.
    // TRLC-LINKS: REQ-SDK-010
    pub fn busy(&self, ep: u8, dir: Dir) -> bool {
        // SAFETY: volatile read of a descriptor the controller updates.
        let t = unsafe {
            core::ptr::read_volatile(&raw const self.mem.td[2 * ep as usize + dir as usize].token)
        };
        t & token::ACTIVE != 0
    }

    /// Bytes not transferred of the last transfer (for OUT: requested − received) and its
    /// error bits.
    // TRLC-LINKS: REQ-SDK-010
    pub fn remaining(&self, ep: u8, dir: Dir) -> (usize, u32) {
        // SAFETY: as in `busy`.
        let t = unsafe {
            core::ptr::read_volatile(&raw const self.mem.td[2 * ep as usize + dir as usize].token)
        };
        (((t >> 16) & 0x7FFF) as usize, t & token::ERRORS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn layouts() {
        assert_eq!(size_of::<Dqh>(), 64);
        assert_eq!(size_of::<Dtd>(), 32);
        assert_eq!(align_of::<UsbMem>(), 2048);
        assert_eq!(core::mem::offset_of!(Dqh, setup), 0x28);
    }

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn words() {
        let td = Dtd::new(0x2000_8123, 64).unwrap();
        assert_eq!(td.token, (64 << 16) | (1 << 15) | (1 << 7));
        assert_eq!(
            td.buf,
            [
                0x2000_8123,
                0x2000_9000,
                0x2000_A000,
                0x2000_B000,
                0x2000_C000
            ]
        );
        assert_eq!(bit(3, Dir::In), 1 << 19);
    }

    /// Registers in RAM: what is written stays, so no self-clearing bit ever clears.
    fn dead<T>() -> &'static mut T {
        // SAFETY: only used for PAC register blocks (cells of integers): all-zero is valid.
        Box::leak(unsafe { Box::<T>::new_zeroed().assume_init() })
    }
    fn usb() -> Usb0 {
        Usb0 {
            rb: dead::<pac::usb0::RegisterBlock>(),
            mem: Box::leak(Box::new(UsbMem::new())),
        }
    }

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn a_dead_controller_is_reported_in_time() {
        let t = time::Deadline::after_us(0);
        let cgu = dead::<pac::cgu::RegisterBlock>();
        let (ccu1, creg) = (dead::<pac::ccu1::RegisterBlock>(), dead());
        assert_eq!(Usb0::start_clocks(cgu, ccu1, creg), Err(BringUpError::Pll));
        // SAFETY: RAM standing in for the register block (`dead`), one thread.
        unsafe { cgu.pll0usb_stat().as_ptr().write(1) };
        assert_eq!(
            Usb0::start_clocks(cgu, ccu1, creg),
            Err(BringUpError::Clock)
        );
        let mem = Box::leak(Box::new(UsbMem::new()));
        let r = Usb0::reset_controller(dead(), mem).map(|_| ());
        assert_eq!(r, Err(BringUpError::Reset));
        let mut u = usb();
        // SAFETY: as above.
        unsafe { u.rb.endptprime().as_ptr().write(2) };
        u.bus_reset();
        u.read_setup();
        u.disable_ep(1, Dir::In);
        assert_eq!(
            u.start(Ep::new(0, Dir::In), 0, 8),
            Err(StartError::NotReady)
        );
        assert!(t.elapsed_us() < 100_000, "{} us", t.elapsed_us());
    }

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn a_disabled_endpoint_is_never_primed() {
        let mut u = usb();
        let mut q = TdQueue::<2>::new();
        let bulk = EpConfig::bulk(512);
        let t = Transfer {
            ep: 1,
            dir: Dir::Out,
            addr: 0,
            len: 512,
            mult_o: 0,
        };
        let at = Ep::new(1, Dir::Out);
        for enabled in [false, true] {
            if enabled {
                u.configure_ep(at, bulk);
            }
            wr(u.rb.endptprime(), 0);
            // the register stays as written, so the prime never ends
            assert_eq!(u.start(at, 0, 512), Err(StartError::NotReady));
            assert_eq!(rd(u.rb.endptprime()) != 0, enabled);
            let want = if enabled {
                Ok(())
            } else {
                Err(QueueError::NotReady)
            };
            assert_eq!(u.queue(&mut q, t), want);
        }
        u.bus_reset();
        assert!(!u.is_enabled(at));
    }

    /// UM10503 §24.6.24: the unused direction of an endpoint in use is not of the control type.
    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn an_unused_direction_is_no_control_endpoint() {
        for (dir, unused) in [(Dir::Out, 0x3 << 18), (Dir::In, 0x3 << 2)] {
            let mut u = usb();
            u.configure_ep(Ep::new(1, dir), EpConfig::bulk(512));
            assert_ne!(rd(u.rb.endptctrl1()) & unused, 0);
        }
        // one in use keeps its type, whatever is configured beside it
        let mut u = usb();
        let interrupt = EpConfig {
            ty: EpType::Interrupt,
            ..EpConfig::bulk(64)
        };
        u.configure_ep(Ep::new(1, Dir::In), interrupt);
        u.configure_ep(Ep::new(1, Dir::Out), EpConfig::bulk(512));
        assert_eq!(rd(u.rb.endptctrl1()) >> 18 & 3, EpType::Interrupt as u32);
    }

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn empty_end_of_an_answer() {
        let mut u = usb();
        u.mem.qh[1].cap = ZLT_OFF | 64 << 16;
        u.answer_with_empty_end(true);
        assert_eq!(u.mem.qh[1].cap, 64 << 16);
        u.answer_with_empty_end(false);
        assert_eq!(u.mem.qh[1].cap, ZLT_OFF | 64 << 16);
    }

    // TRLC-LINKS: REQ-SDK-541
    #[test]
    fn a_transfer_longer_than_its_descriptor_is_refused() {
        let carried = |addr, len| Dtd::new(addr, len).map(|td| (td.token >> 16) as usize);
        for len in [0, 1, 512, 16 * 1024, 20 * 1024] {
            assert_eq!(carried(0x287A_0000, len), Ok(len));
        }
        for len in [20 * 1024 + 1, 32 * 1024, 64 * 1024, 1 << 20, usize::MAX] {
            assert_eq!(carried(0x287A_0000, len), Err(TooLong));
        }
        // the first page counts from the buffer's start
        assert_eq!(carried(0x287A_0FFF, 16 * 1024 + 1), Ok(16 * 1024 + 1));
        assert_eq!(carried(0x287A_0FFF, 16 * 1024 + 2), Err(TooLong));
    }

    // TRLC-LINKS: REQ-SDK-546
    #[test]
    fn only_an_in_endpoint_that_wants_it_sends_an_empty_end() {
        const NO_EMPTY_PACKET: u32 = 1 << 29;
        let plain = EpConfig::bulk(512);
        let wants = EpConfig {
            empty_end: true,
            ..plain
        };
        assert_eq!(plain.capabilities(Dir::In), NO_EMPTY_PACKET | 512 << 16);
        assert_eq!(wants.capabilities(Dir::In), 512 << 16);
        assert_eq!(wants.capabilities(Dir::Out), NO_EMPTY_PACKET | 512 << 16);
        let iso = EpConfig {
            ty: EpType::Iso,
            mult: 1,
            ..EpConfig::bulk(256)
        };
        assert_eq!(iso.capabilities(Dir::In), 1 << 30 | 256 << 16);
    }
}

/// A queue of transfer descriptors on one endpoint direction, for gap-free streaming (UAC2
/// isochronous packets every microframe, or back-to-back bulk). dTDs are appended with the
/// ATDTW procedure of UM10503 §24.10.11.3 and retired in order once inactive (§24.10.11.4).
/// The queue memory must be reachable by the USB0 DMA (AHB SRAM) and must not move.
#[repr(C, align(32))]
pub struct TdQueue<const N: usize> {
    td: [Dtd; N],
    /// Buffer address and requested length per slot.
    meta: [(u32, u16); N],
    head: usize,
    len: usize,
}

impl<const N: usize> Default for TdQueue<N> {
    // TRLC-LINKS: REQ-SDK-110
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> TdQueue<N> {
    // ENGMODEL-LINKS: SM-SDK-HAL-TDQ, STATE-SDK-HAL-TDQ-EMPTY
    // TRLC-LINKS: REQ-SDK-110
    pub const fn new() -> Self {
        const T: Dtd = Dtd {
            next: 1,
            token: 0,
            buf: [0; 5],
            _r: 0,
        };
        Self {
            td: [T; N],
            meta: [(0, 0); N],
            head: 0,
            len: 0,
        }
    }

    // ENGMODEL-LINKS: STATE-SDK-HAL-TDQ-FULL
    // TRLC-LINKS: REQ-SDK-111
    pub fn is_full(&self) -> bool {
        self.len == N
    }

    // TRLC-LINKS: REQ-SDK-110
    pub fn pending(&self) -> usize {
        self.len
    }
}

/// A retired transfer: buffer address, bytes requested, bytes not transferred, error bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retired {
    pub addr: u32,
    pub len: u16,
    pub remaining: u16,
    pub errors: u32,
}

/// One transfer to queue: endpoint, direction, buffer address and length, and for isochronous
/// IN the packets per microframe (dTD MultO, 1–3; 0 otherwise).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub ep: u8,
    pub dir: Dir,
    pub addr: u32,
    pub len: usize,
    pub mult_o: u8,
}

/// Why [`Usb0::queue`] refused a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueError {
    /// Try again after [`Usb0::retire`].
    Full,
    /// See [`TooLong`].
    TooLong,
    /// The endpoint is not enabled ([`Usb0::is_enabled`]).
    NotReady,
}

impl Usb0 {
    /// Append transfer `t` to `q` (the queue of `t.ep`/`t.dir`), if the endpoint is enabled, there
    /// is room and one descriptor carries it.
    // ENGMODEL-LINKS: STATE-SDK-HAL-TDQ-PARTIAL, TR-SDK-HAL-TDQ-FIRST, TR-SDK-HAL-TDQ-APPEND, TR-SDK-HAL-TDQ-FILL
    // ENGMODEL-LINKS: TR-SDK-HAL-TDQ-REFUSE, EVT-SDK-HAL-TDQ-QUEUE, IF-SDK-HAL-USB0, DO-SDK-HAL-USB-TRANSFER
    // TRLC-LINKS: REQ-SDK-110, REQ-SDK-111, REQ-SDK-541
    pub fn queue<const N: usize>(
        &mut self,
        q: &mut TdQueue<N>,
        t: Transfer,
    ) -> Result<(), QueueError> {
        if !self.is_enabled(Ep::new(t.ep, t.dir)) {
            return Err(QueueError::NotReady);
        }
        if q.is_full() {
            return Err(QueueError::Full);
        }
        let mut td = Dtd::new(t.addr, t.len).map_err(|TooLong| QueueError::TooLong)?;
        td.token |= (t.mult_o as u32 & 3) << 10;
        let slot = (q.head + q.len) % N;
        q.td[slot] = td;
        q.meta[slot] = (t.addr, t.len as u16);
        let td_addr = &raw const q.td[slot] as u32;
        let b = bit(t.ep, t.dir);
        let i = 2 * t.ep as usize + t.dir as usize;
        let was_empty = q.len == 0;
        q.len += 1;
        dsb();
        if !was_empty {
            // Linked list not empty: link, then the ATDTW check.
            let last = (slot + N - 1) % N;
            q.td[last].next = td_addr;
            if self.still_running(b) {
                return Ok(());
            }
        }
        // Linked list empty (or the endpoint ran dry): point the dQH at this dTD and prime.
        self.mem.qh[i].next = td_addr;
        self.mem.qh[i].token &= !(token::ACTIVE | token::HALTED);
        dsb();
        wr(self.rb.endptprime(), b);
        Ok(())
    }

    /// Take back everything in `q`, the queue of endpoint `at`: after a bus reset, which ends the
    /// transfers without completing them, or to stop a stream. The next transfer starts anew.
    // TRLC-LINKS: REQ-SDK-110, REQ-SDK-108
    pub fn cancel<const N: usize>(&mut self, q: &mut TdQueue<N>, at: Ep) {
        self.flush(bit(at.num, at.dir));
        q.len = 0;
    }

    /// After linking a dTD: whether endpoint bit `b` is still primed or active (ATDTW
    /// procedure, UM10503 §24.10.11.3), so the controller will reach the new dTD.
    // TRLC-LINKS: REQ-SDK-110
    fn still_running(&self, b: u32) -> bool {
        dsb();
        if rd(self.rb.endptprime()) & b != 0 {
            return true;
        }
        let mut stat = 0;
        time::wait(limit::ENDPOINT, || {
            rmw(self.rb.usbcmd_d(), 0, 1 << 14);
            stat = rd(self.rb.endptstat()) & b;
            rd(self.rb.usbcmd_d()) & (1 << 14) != 0
        });
        rmw(self.rb.usbcmd_d(), 1 << 14, 0);
        stat != 0
    }

    /// Retire the oldest finished transfer of `q`, if any.
    // ENGMODEL-LINKS: TR-SDK-HAL-TDQ-RETIRE, TR-SDK-HAL-TDQ-DRAIN, TR-SDK-HAL-TDQ-RETIRE-FULL, EVT-SDK-HAL-TDQ-RETIRE
    // TRLC-LINKS: REQ-SDK-110
    pub fn retire<const N: usize>(&mut self, q: &mut TdQueue<N>) -> Option<Retired> {
        if q.len == 0 {
            return None;
        }
        // SAFETY: volatile read of a descriptor the controller updates.
        let t = unsafe { core::ptr::read_volatile(&raw const q.td[q.head].token) };
        if t & token::ACTIVE != 0 {
            return None;
        }
        let (addr, len) = q.meta[q.head];
        q.head = (q.head + 1) % N;
        q.len -= 1;
        Some(Retired {
            addr,
            len,
            remaining: ((t >> 16) & 0x7FFF) as u16,
            errors: t & token::ERRORS,
        })
    }
}
