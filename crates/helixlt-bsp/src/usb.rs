// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! USB device descriptors (spec 08 §1–§4) and the standard/class control-request handling the
//! board's USB function needs. Pure logic: the USB0 driver (lpc43xx-hal `usb`) moves the bytes.
//!
//! The descriptor bytes are the interoperation literals of spec 08, assembled in the order of
//! its tables (that the maker's device sends them in exactly this order is UNVERIFIED).
//! String descriptors are supplied by the firmware ([`Strings`]); the SDK default uses neutral
//! names, the maker's strings are listed in spec 08 §2.

/// Device descriptor (spec 08 §1).
pub const DEVICE: [u8; 18] = [
    0x12, 0x01, 0x00, 0x02, 0xef, 0x02, 0x01, 0x40, 0x41, 0x0e, 0x4a, 0x42, 0x00, 0x02, 0x01, 0x02,
    0x03, 0x01,
];
/// Device qualifier (spec 08 §1).
pub const QUALIFIER: [u8; 10] = [0x0a, 0x06, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x01, 0x00];

/// Full-speed configuration: message pipe only (spec 08 §3).
pub const CONFIG_FS: [u8; 32] = [
    0x09, 0x02, 0x20, 0x00, 0x01, 0x01, 0x00, 0xc0, 0x32, //
    0x09, 0x04, 0x00, 0x00, 0x02, 0xff, 0x00, 0x00, 0x04, //
    0x07, 0x05, 0x81, 0x02, 0x40, 0x00, 0x00, //
    0x07, 0x05, 0x01, 0x02, 0x40, 0x00, 0x00,
];

/// High-speed configuration (spec 08 §4), 0x130 bytes.
pub const CONFIG_HS: [u8; 304] = [
    // configuration: total 0x130, 6 interfaces, value 1, self-powered, 100 mA
    0x09, 0x02, 0x30, 0x01, 0x06, 0x01, 0x00, 0xc0, 0x32, // interface 0: message pipe
    0x09, 0x04, 0x00, 0x00, 0x02, 0xff, 0x00, 0x00, 0x04, //
    0x07, 0x05, 0x81, 0x02, 0x00, 0x02, 0x00, //
    0x07, 0x05, 0x01, 0x02, 0x00, 0x02, 0x00, // interface association: interfaces 1–4
    0x08, 0x0b, 0x01, 0x04, 0x01, 0x00, 0x20, 0x00, // interface 1: audio control (§4.1)
    0x09, 0x04, 0x01, 0x00, 0x00, 0x01, 0x01, 0x20, 0x06, //
    0x09, 0x24, 0x01, 0x00, 0x02, 0x0a, 0x2e, 0x00, 0x00, //
    0x08, 0x24, 0x0a, 0x10, 0x01, 0x00, 0x00, 0x00, //
    0x11, 0x24, 0x02, 0x20, 0x01, 0x02, 0x40, 0x10, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x0c, 0x24, 0x03, 0x40, 0x01, 0x03, 0x20, 0x20, 0x10, 0x00, 0x00, 0x00,
    // interface 2: audio streaming OUT (§4.2)
    0x09, 0x04, 0x02, 0x00, 0x00, 0x01, 0x02, 0x20, 0x00, //
    0x09, 0x04, 0x02, 0x01, 0x01, 0x01, 0x02, 0x20, 0x00, //
    0x10, 0x24, 0x01, 0x20, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x06, 0x24, 0x02, 0x01, 0x04, 0x18, //
    0x07, 0x05, 0x03, 0x05, 0xe0, 0x00, 0x01, //
    0x08, 0x25, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, // interface 3: audio streaming IN
    0x09, 0x04, 0x03, 0x00, 0x00, 0x01, 0x02, 0x20, 0x00, //
    0x09, 0x04, 0x03, 0x01, 0x01, 0x01, 0x02, 0x20, 0x00, //
    0x10, 0x24, 0x01, 0x40, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x06, 0x24, 0x02, 0x01, 0x04, 0x18, //
    0x07, 0x05, 0x83, 0x25, 0xe0, 0x00, 0x01, //
    0x08, 0x25, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
    // interface 4: MIDI streaming (§4.3)
    0x09, 0x04, 0x04, 0x00, 0x02, 0x01, 0x03, 0x00, 0x07, //
    0x07, 0x24, 0x01, 0x00, 0x01, 0x3d, 0x00, //
    0x06, 0x24, 0x02, 0x01, 0x01, 0x00, //
    0x06, 0x24, 0x02, 0x02, 0x02, 0x00, //
    0x09, 0x24, 0x03, 0x01, 0x03, 0x01, 0x02, 0x01, 0x00, //
    0x09, 0x24, 0x03, 0x02, 0x04, 0x01, 0x01, 0x01, 0x00, //
    0x09, 0x05, 0x04, 0x02, 0x00, 0x02, 0x00, 0x00, 0x00, //
    0x05, 0x25, 0x01, 0x01, 0x01, //
    0x09, 0x05, 0x84, 0x02, 0x00, 0x02, 0x00, 0x00, 0x00, //
    0x05, 0x25, 0x01, 0x01, 0x03, // interface 5: HID keyboard (§4.4)
    0x09, 0x04, 0x05, 0x00, 0x01, 0x03, 0x00, 0x00, 0x00, //
    0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x25, 0x00, //
    0x07, 0x05, 0x85, 0x03, 0x08, 0x00, 0x08,
];

/// HID report descriptor (spec 08 §4.4), 37 bytes.
pub const HID_REPORT: [u8; 37] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x19, 0x00, 0x29, 0x66, 0x15, 0x00, 0x25, 0x66, 0x75, 0x08,
    0x95, 0x01, 0x81, 0x00, 0xc0,
];

/// HID interface number.
pub const HID_INTERFACE: u16 = 5;
/// Audio clock source entity (spec 08 §4.1); 48 kHz fixed (UNVERIFIED rate).
pub const CLOCK_ID: u8 = 0x10;
pub const SAMPLE_RATE: u32 = 48_000;

/// Strings 1..=8 of spec 08 §2, chosen by the firmware. Index 3 is the serial number: the
/// device must not enumerate before it is known (spec 08 §2, spec 11).
#[derive(Clone, Copy, Debug)]
pub struct Strings<'a> {
    pub manufacturer: &'a str,
    pub product: &'a str,
    pub serial: u32,
    pub msg_pipe: &'a str,
    pub audio: &'a str,
    pub audio_control: &'a str,
    pub midi: &'a str,
    pub empty: &'a str,
}

impl Strings<'static> {
    /// Neutral defaults of the SDK (spec 08 §2 lists the maker's strings).
    // TRLC-LINKS: REQ-SDK-220
    pub const fn sdk_default(serial: u32) -> Self {
        Self {
            manufacturer: "open-helixlt",
            product: "open-helixlt device",
            serial,
            msg_pipe: "Msg Pipe",
            audio: "Audio",
            audio_control: "Audio Control",
            midi: "MIDI",
            empty: "Empty",
        }
    }
}

/// Serial string: the 32-bit serial in decimal, right-aligned in 10 characters (spec 08 §2).
// TRLC-LINKS: REQ-SDK-220
pub fn serial_text(serial: u32) -> [u8; 10] {
    let mut out = [b' '; 10];
    let mut v = serial;
    let mut i = 10;
    loop {
        i -= 1;
        out[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    out
}

/// Build a string descriptor (UTF-16LE, ASCII input) into `buf`; returns its length.
// TRLC-LINKS: REQ-SDK-220
pub fn string_descriptor(s: &[u8], buf: &mut [u8]) -> usize {
    let n = (2 + 2 * s.len()).min(buf.len()).min(254);
    buf[0] = n as u8;
    buf[1] = 0x03;
    for (i, &c) in s.iter().enumerate().take((n - 2) / 2) {
        buf[2 + 2 * i] = c;
        buf[3 + 2 * i] = 0;
    }
    n
}

/// A SETUP packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    // ENGMODEL-LINKS: DO-SDK-BSP-USB-CONTROL
    // TRLC-LINKS: REQ-SDK-220
    pub fn parse(b: &[u8; 8]) -> Self {
        Self {
            request_type: b[0],
            request: b[1],
            value: u16::from_le_bytes([b[2], b[3]]),
            index: u16::from_le_bytes([b[4], b[5]]),
            length: u16::from_le_bytes([b[6], b[7]]),
        }
    }
    // TRLC-LINKS: REQ-SDK-220
    pub fn is_in(&self) -> bool {
        self.request_type & 0x80 != 0
    }
}

/// Bus speed after reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Full,
    High,
}

/// What the driver must do with a control request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Send these bytes (already truncated to wLength), then the status stage.
    Data(usize),
    /// No data stage; acknowledge with a zero-length status.
    Ack,
    /// Set the device address after the status stage (USB 2.0 §9.4.6).
    SetAddress(u8),
    /// Configuration selected (0 = unconfigured): configure or disable the endpoints, then ack.
    Configure(u8),
    /// Alternate setting selected for an interface: (interface, alt), then ack.
    Interface(u8, u8),
    /// Data OUT stage of `n` bytes expected, then ack (class requests that carry data).
    Receive(usize),
    /// Stall the endpoint with this address (`on`) or release it and restart its data toggle, then
    /// ack.
    Halt {
        ep: u8,
        on: bool,
    },
    Stall,
}

/// The endpoints of the configuration (see [`CONFIG_HS`]) as OUT n = bit n, IN n = bit 16 + n.
const ENDPOINTS: u32 = 1 << 1 | 1 << 3 | 1 << 4 | (1 << 1 | 1 << 3 | 1 << 4 | 1 << 5) << 16;

/// The bit of the endpoint with address `index` in [`ENDPOINTS`], 0 for one that is not there.
// TRLC-LINKS: REQ-SDK-545
const fn halt_bit(index: u16) -> u32 {
    let shift = (index & 0xF) + if index & 0x80 != 0 { 16 } else { 0 };
    1 << shift & ENDPOINTS
}

/// Control-endpoint state of the device function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub speed: Speed,
    pub configuration: u8,
    /// Alternate settings of interfaces 2 and 3.
    pub alt: [u8; 2],
    /// Endpoints that the host halted (bit n: OUT n, bit 16 + n: IN n).
    halted: u32,
}

impl Default for Device {
    // ENGMODEL-LINKS: STATE-SDK-BSP-USB-UNCONFIGURED
    // TRLC-LINKS: REQ-SDK-220
    fn default() -> Self {
        Self::new()
    }
}

impl Device {
    // ENGMODEL-LINKS: SM-SDK-BSP-USB, STATE-SDK-BSP-USB-UNCONFIGURED
    // TRLC-LINKS: REQ-SDK-220
    pub const fn new() -> Self {
        Self {
            speed: Speed::High,
            configuration: 0,
            alt: [0; 2],
            halted: 0,
        }
    }

    /// Bus reset at `speed`.
    // ENGMODEL-LINKS: EVT-SDK-BSP-USB-RESET, TR-SDK-BSP-USB-RESET-CONFIGURED, TR-SDK-BSP-USB-RESET-UNCONFIGURED
    // TRLC-LINKS: REQ-SDK-220
    pub fn reset(&mut self, speed: Speed) {
        *self = Self {
            speed,
            ..Self::new()
        };
    }

    /// Handle a SETUP packet; data for an IN stage is written to `buf`.
    // ENGMODEL-LINKS: IF-SDK-BSP-USB-DEVICE, DO-SDK-BSP-USB-CONTROL, FLOW-SDK-BSP-USB-DRIVE
    // TRLC-LINKS: REQ-SDK-220
    pub fn setup(&mut self, s: &Setup, strings: &Strings, buf: &mut [u8]) -> Reply {
        let mut c = Control { s, strings, buf };
        match (s.request_type >> 5) & 3 {
            0 if s.is_in() => self.standard_in(&mut c),
            0 => self.standard_out(s),
            1 => class(&mut c),
            _ => Reply::Stall,
        }
    }

    /// Standard device-to-host requests.
    // TRLC-LINKS: REQ-SDK-220
    fn standard_in(&self, c: &mut Control) -> Reply {
        match c.s.request {
            // GET_STATUS: self-powered (configuration attributes 0xC0).
            0x00 => match c.recip() {
                0 => c.data(&[1, 0]),
                2 => c.data(&[(self.halted & halt_bit(c.s.index) != 0) as u8, 0]),
                _ => c.data(&[0, 0]),
            },
            0x06 => self.get_descriptor(c),
            0x08 => c.data(&[self.configuration]),
            0x0A if c.recip() == 1 => self.get_interface(c),
            _ => Reply::Stall,
        }
    }

    /// Standard host-to-device requests.
    // TRLC-LINKS: REQ-SDK-220
    fn standard_out(&mut self, s: &Setup) -> Reply {
        match s.request {
            0x01 | 0x03 if s.request_type & 0x1F == 2 => self.endpoint_halt(s),
            // CLEAR_FEATURE / SET_FEATURE of the device (remote wakeup): accepted.
            0x01 | 0x03 => Reply::Ack,
            0x05 => Reply::SetAddress((s.value & 0x7F) as u8),
            0x09 => self.set_configuration(s.value),
            0x0B if s.request_type & 0x1F == 1 => self.set_interface(s),
            _ => Reply::Stall,
        }
    }

    /// CLEAR_FEATURE / SET_FEATURE ENDPOINT_HALT (USB 2.0 §9.4.5). Endpoint 0 has no halt of its own.
    // TRLC-LINKS: REQ-SDK-220, REQ-SDK-545
    fn endpoint_halt(&mut self, s: &Setup) -> Reply {
        let bit = halt_bit(s.index);
        if s.value != 0 || (bit == 0 && s.index & 0x7F != 0) {
            return Reply::Stall;
        }
        if bit == 0 {
            return Reply::Ack;
        }
        let on = s.request == 0x03;
        self.halted = self.halted & !bit | if on { bit } else { 0 };
        let [ep, _] = s.index.to_le_bytes();
        Reply::Halt { ep, on }
    }

    /// The configuration descriptor of the current speed (`other`: of the other speed).
    // TRLC-LINKS: REQ-SDK-220
    fn config(&self, other: bool) -> &'static [u8] {
        if (self.speed == Speed::High) != other {
            &CONFIG_HS
        } else {
            &CONFIG_FS
        }
    }

    /// Descriptors sent as stored: device, configuration, qualifier, HID report (`hid`: the
    /// request is for the keyboard interface).
    // TRLC-LINKS: REQ-SDK-220
    fn stored_descriptor(&self, ty: u8, hid: bool) -> Option<&'static [u8]> {
        match ty {
            0x01 => Some(&DEVICE),
            0x02 => Some(self.config(false)),
            0x06 => Some(&QUALIFIER),
            0x22 if hid => Some(&HID_REPORT),
            _ => None,
        }
    }

    /// GET_DESCRIPTOR.
    // TRLC-LINKS: REQ-SDK-220
    fn get_descriptor(&self, c: &mut Control) -> Reply {
        let (ty, idx) = ((c.s.value >> 8) as u8, c.s.value as u8);
        let hid = c.recip() == 1 && c.s.index == HID_INTERFACE;
        if let Some(d) = self.stored_descriptor(ty, hid) {
            return c.data(d);
        }
        match ty {
            0x07 => {
                // Other-speed configuration: the other table with descriptor type 7.
                let r = c.data(self.config(true));
                if let Reply::Data(2..) = r {
                    c.buf[1] = 0x07;
                }
                r
            }
            0x03 => c.string(idx),
            _ => Reply::Stall,
        }
    }

    /// SET_CONFIGURATION.
    // ENGMODEL-LINKS: STATE-SDK-BSP-USB-CONFIGURED, EVT-SDK-BSP-USB-CONFIGURE, EVT-SDK-BSP-USB-UNCONFIGURE, TR-SDK-BSP-USB-CONFIGURE, TR-SDK-BSP-USB-RECONFIGURE, TR-SDK-BSP-USB-UNCONFIGURE, TR-SDK-BSP-USB-STAY-UNCONFIGURED
    // TRLC-LINKS: REQ-SDK-220
    fn set_configuration(&mut self, value: u16) -> Reply {
        match value {
            0 | 1 => {
                self.configuration = value as u8;
                self.alt = [0; 2];
                self.halted = 0;
                Reply::Configure(value as u8)
            }
            _ => Reply::Stall,
        }
    }

    /// GET_INTERFACE.
    // TRLC-LINKS: REQ-SDK-220
    fn get_interface(&self, c: &mut Control) -> Reply {
        match c.s.index {
            2 | 3 => c.data(&[self.alt[c.s.index as usize - 2]]),
            0..=5 => c.data(&[0]),
            _ => Reply::Stall,
        }
    }

    /// SET_INTERFACE.
    // ENGMODEL-LINKS: EVT-SDK-BSP-USB-SET-ALT, TR-SDK-BSP-USB-SET-ALT-CONFIGURED, TR-SDK-BSP-USB-SET-ALT-UNCONFIGURED
    // TRLC-LINKS: REQ-SDK-220
    fn set_interface(&mut self, s: &Setup) -> Reply {
        match (s.index, s.value) {
            (2 | 3, 0 | 1) => {
                self.alt[s.index as usize - 2] = s.value as u8;
                self.halted &= !(halt_bit(0x03) | halt_bit(0x83));
                Reply::Interface(s.index as u8, s.value as u8)
            }
            (0..=5, 0) => Reply::Interface(s.index as u8, 0),
            _ => Reply::Stall,
        }
    }
}

/// A control request being answered: the SETUP packet, the strings and the IN data buffer.
struct Control<'a, 'b> {
    s: &'a Setup,
    strings: &'a Strings<'b>,
    buf: &'a mut [u8],
}

impl Control<'_, '_> {
    /// Recipient (bmRequestType bits 4..0).
    // TRLC-LINKS: REQ-SDK-220
    fn recip(&self) -> u8 {
        self.s.request_type & 0x1F
    }

    /// `src` as IN data, truncated to wLength and the buffer.
    // TRLC-LINKS: REQ-SDK-220
    fn data(&mut self, src: &[u8]) -> Reply {
        let n = src.len().min(self.s.length as usize).min(self.buf.len());
        self.buf[..n].copy_from_slice(&src[..n]);
        Reply::Data(n)
    }

    /// String descriptor `idx` (0: the language list).
    // TRLC-LINKS: REQ-SDK-220
    fn string(&mut self, idx: u8) -> Reply {
        let mut tmp = [0u8; 64];
        let st = self.strings;
        let n = match idx {
            0 => {
                tmp[..4].copy_from_slice(&[4, 3, 0x09, 0x04]);
                4
            }
            3 => string_descriptor(&serial_text(st.serial), &mut tmp),
            1..=8 => {
                let t = [
                    st.manufacturer,
                    st.product,
                    "",
                    st.msg_pipe,
                    st.audio,
                    st.audio_control,
                    st.midi,
                    st.empty,
                ][idx as usize - 1];
                string_descriptor(t.as_bytes(), &mut tmp)
            }
            _ => return Reply::Stall,
        };
        self.data(&tmp[..n])
    }
}

/// UAC2 (class, interface recipient, entity in index high byte): clock source
/// sampling-frequency control (CS 1): CUR (0x01) and RANGE (0x02); HID SET_IDLE (0x0A) on the
/// keyboard interface: accepted.
// TRLC-LINKS: REQ-SDK-220
fn class(c: &mut Control) -> Reply {
    let s = c.s;
    let clock_in = s.is_in() && (s.index >> 8) as u8 == CLOCK_ID && (s.value >> 8) == 1;
    if clock_in {
        return clock_request(c);
    }
    let hid_idle = s.request == 0x0A && !s.is_in() && s.index == HID_INTERFACE;
    if hid_idle {
        Reply::Ack
    } else {
        Reply::Stall
    }
}

/// A sampling-frequency request (IN) of the clock source.
// TRLC-LINKS: REQ-SDK-220
fn clock_request(c: &mut Control) -> Reply {
    match c.s.request {
        0x01 => c.data(&SAMPLE_RATE.to_le_bytes()),
        0x02 => {
            let mut r = [0u8; 14];
            r[0..2].copy_from_slice(&1u16.to_le_bytes());
            for k in 0..2 {
                r[2 + 4 * k..6 + 4 * k].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
            }
            c.data(&r)
        }
        _ => Reply::Stall,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GET_STATUS, SET_FEATURE and CLEAR_FEATURE (ENDPOINT_HALT) of endpoint 1 IN.
    const HALTED: [u8; 8] = [0x82, 0, 0, 0, 0x81, 0, 2, 0];
    const SET_HALT: [u8; 8] = [2, 3, 0, 0, 0x81, 0, 0, 0];
    const CLEAR_HALT: [u8; 8] = [2, 1, 0, 0, 0x81, 0, 0, 0];

    /// The reply to a request, and the first byte of its data.
    fn ask(d: &mut Device, raw: [u8; 8]) -> (Reply, u8) {
        let mut buf = [0xFF; 8];
        let r = d.setup(&Setup::parse(&raw), &Strings::sdk_default(1), &mut buf);
        (r, buf[0])
    }

    // TRLC-LINKS: REQ-SDK-545
    #[test]
    fn endpoint_halt_is_set_told_and_released() {
        let mut d = Device::new();
        let reply = |on| Reply::Halt { ep: 0x81, on };
        let steps = [HALTED, SET_HALT, HALTED, CLEAR_HALT, HALTED].map(|raw| ask(&mut d, raw));
        let told = [steps[0], steps[2], steps[4]];
        assert_eq!(told, [0, 1, 0].map(|on| (Reply::Data(2), on)));
        assert_eq!([steps[1].0, steps[3].0], [true, false].map(reply));
        // a new configuration releases all
        ask(&mut d, SET_HALT);
        ask(&mut d, [0, 9, 1, 0, 0, 0, 0, 0]);
        assert_eq!(ask(&mut d, HALTED), (Reply::Data(2), 0));
    }

    // TRLC-LINKS: REQ-SDK-545
    #[test]
    fn only_endpoints_that_are_there_can_be_halted() {
        let mut d = Device::new();
        // CLEAR_FEATURE: the other direction, endpoint 0, one that is not there, another feature
        for (feature, ep, want) in [
            (0, 1, Reply::Halt { ep: 1, on: false }),
            (0, 0, Reply::Ack),
            (0, 2, Reply::Stall),
            (1, 1, Reply::Stall),
        ] {
            assert_eq!(ask(&mut d, [2, 1, feature, 0, ep, 0, 0, 0]).0, want);
        }
    }

    fn walk(cfg: &[u8]) -> Vec<(u8, u8)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < cfg.len() {
            out.push((cfg[i], cfg[i + 1]));
            i += cfg[i] as usize;
        }
        assert_eq!(i, cfg.len());
        out
    }

    // TRLC-LINKS: REQ-SDK-220
    #[test]
    fn config_lengths() {
        assert_eq!(
            u16::from_le_bytes([CONFIG_HS[2], CONFIG_HS[3]]) as usize,
            CONFIG_HS.len()
        );
        assert_eq!(
            u16::from_le_bytes([CONFIG_FS[2], CONFIG_FS[3]]) as usize,
            CONFIG_FS.len()
        );
        let d = walk(&CONFIG_HS);
        // 6 interfaces; 2 and 3 have two alternate settings.
        assert_eq!(d.iter().filter(|x| x.1 == 4).count(), 8);
        let ifaces: std::collections::BTreeSet<u8> = {
            let mut s = std::collections::BTreeSet::new();
            let mut i = 0;
            while i < CONFIG_HS.len() {
                if CONFIG_HS[i + 1] == 4 {
                    s.insert(CONFIG_HS[i + 2]);
                }
                i += CONFIG_HS[i] as usize;
            }
            s
        };
        assert_eq!(ifaces.len(), usize::from(CONFIG_HS[4]));
        // AC class-specific total 46 (spec 08 §4.1 header wTotalLength).
        let ac_start = CONFIG_HS
            .windows(3)
            .position(|w| w == [0x09, 0x24, 0x01])
            .unwrap();
        assert_eq!(9 + 8 + 17 + 12, 46);
        assert_eq!(CONFIG_HS[ac_start + 6], 0x2e);
        assert_eq!(
            HID_REPORT.len(),
            CONFIG_HS[CONFIG_HS.len() - 7 - 2] as usize
        );
    }

    /// A host side for enumeration tests: the device, its strings and an IN buffer.
    struct Host {
        d: Device,
        st: Strings<'static>,
        buf: [u8; 512],
    }

    impl Host {
        fn new() -> Self {
            Self {
                d: Device::new(),
                st: Strings::sdk_default(1234),
                buf: [0u8; 512],
            }
        }

        /// GET_DESCRIPTOR of type `ty`, index `idx`, wLength `len`.
        fn get(&mut self, ty: u16, idx: u16, len: u16) -> Reply {
            self.request(Setup {
                request_type: 0x80,
                request: 6,
                value: ty << 8 | idx,
                index: 0,
                length: len,
            })
        }

        fn request(&mut self, s: Setup) -> Reply {
            self.d.setup(&s, &self.st, &mut self.buf)
        }
    }

    /// Device and configuration descriptors at high speed, and the other-speed one.
    fn check_descriptors(h: &mut Host) {
        assert_eq!(h.get(1, 0, 64), Reply::Data(18));
        assert_eq!(&h.buf[..18], &DEVICE);
        assert_eq!(h.get(2, 0, 9), Reply::Data(9));
        assert_eq!(h.get(2, 0, 0xFFFF), Reply::Data(304));
        let other = h.get(7, 0, 0xFFFF);
        assert_eq!((other, h.buf[1]), (Reply::Data(32), 7));
    }

    /// The serial string: right-aligned decimal in UTF-16LE.
    fn check_serial_string(h: &mut Host) {
        assert_eq!(h.get(3, 3, 255), Reply::Data(22));
        assert_eq!(&h.buf[2..10], &[b' ', 0, b' ', 0, b' ', 0, b' ', 0]);
        assert_eq!(&h.buf[14..22], &[b'1', 0, b'2', 0, b'3', 0, b'4', 0]);
    }

    /// SET_ADDRESS, SET_CONFIGURATION, SET_INTERFACE.
    fn check_set_requests(h: &mut Host) {
        for (request_type, request, value, index, want) in [
            (0, 5, 7, 0, Reply::SetAddress(7)),
            (0, 9, 1, 0, Reply::Configure(1)),
            (1, 11, 1, 3, Reply::Interface(3, 1)),
        ] {
            let s = Setup {
                request_type,
                request,
                value,
                index,
                length: 0,
            };
            assert_eq!(h.request(s), want);
        }
    }

    // TRLC-LINKS: REQ-SDK-220
    #[test]
    fn enumeration() {
        let mut h = Host::new();
        check_descriptors(&mut h);
        check_serial_string(&mut h);
        check_set_requests(&mut h);
        h.d.reset(Speed::Full);
        assert_eq!(h.get(2, 0, 0xFFFF), Reply::Data(32));
        assert_eq!(h.get(0x22, 0, 0xFF), Reply::Stall); // wrong recipient
    }

    // TRLC-LINKS: REQ-SDK-220
    #[test]
    fn serial() {
        assert_eq!(&serial_text(0), b"         0");
        assert_eq!(&serial_text(u32::MAX), b"4294967295");
    }
}
