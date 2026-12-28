// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! Real USB device backend (nusb). Opening a device needs a [`gate::Authorization`], which
//! only the safety gate can create; listing devices is read-only and opens nothing.

use std::fmt;
use std::time::Duration;

use nusb::transfer::{Buffer, Bulk, In, Out};
use nusb::MaybeFuture;

use crate::gate::Authorization;
use crate::transport::{Target, Transport, TransportError};

/// Whether this build may write to a real unit. The public version may not: this tool is not proven on
/// real units, and a failed update can make one unusable. Whoever changes this can build it back;
/// then the risk is theirs. Reading (`inspect`) and the simulator do not depend on it.
pub const WRITES_TO_A_UNIT: bool = false;

/// The refusal of a write while [`WRITES_TO_A_UNIT`] is off.
pub const NO_WRITES: &str = "\
This public version does not write to a real unit. The switch is there because this tool is not proven \
on real units, and a failed update can make one unusable. Whoever changes the source can build it \
back (WRITES_TO_A_UNIT in crates/hxupdate/src/usb.rs); then the risk is theirs.";

/// USB vendor id of the unit (spec 08 §1).
pub const VID: u16 = 0x0E41;
/// Product id with 3.x firmware (spec 08 §1).
pub const PID: u16 = 0x424A;
/// Product id with firmware before 2.82 (public kernel quirk lists). The update service of
/// that firmware is not analysed: writes to such a unit are refused.
pub const PID_OLD: u16 = 0x4244;
/// Vendor and product id of this project's own firmware (docs/host-usb.md of
/// open-helixlt-firmware): a test id that any open project may use, so [`OWN_MAKER`] and
/// [`OWN_PRODUCT`] count too.
pub const OWN_ID: (u16, u16) = (0x1209, 0x0001);
/// Manufacturer string of this project's own firmware.
pub const OWN_MAKER: &str = "open helix project";
/// Product string of this project's own firmware.
pub const OWN_PRODUCT: &str = "open helix LT";
/// Product string of the rescue image: the same ids, maker and release number as the whole firmware
/// in update mode (`host/fw/rescue-m0` of open-helixlt-firmware).
pub const RESCUE_PRODUCT: &str = "open helix LT rescue image";
/// bcdDevice of this project's own firmware in update mode; its other modes have no update pipe.
pub const OWN_UPDATE_MODE: u16 = 0x0102;

/// What a device on the bus shows of itself, before it is opened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    pub id: (u16, u16),
    /// bcdDevice.
    pub version: u16,
    pub maker: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
}

/// Which firmware a unit runs, as far as its USB descriptors tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Identity {
    /// The maker's, 3.x.
    Maker,
    /// The maker's, before 2.82.
    MakerOld,
    /// This project's own whole firmware, in update mode.
    OwnUpdate,
    /// This project's rescue image: in record 0 alone, beside the maker's firmware in record 1.
    Rescue,
    /// This project's own, in another mode.
    Own,
    /// An id that a unit can have, with strings that do not go with it: another project's device,
    /// or this project's firmware under the maker's id. Never a unit.
    Unclear,
}

impl Identity {
    /// The unit that `s` belongs to; `None`: no unit.
    // TRLC-LINKS: REQ-SDK-514, REQ-SDK-525
    pub fn of(s: &Shown) -> Option<Self> {
        let maker = s.maker.as_deref() == Some(OWN_MAKER);
        let rescue = s.product.as_deref() == Some(RESCUE_PRODUCT);
        let product = rescue || s.product.as_deref() == Some(OWN_PRODUCT);
        match s.id {
            (VID, PID | PID_OLD) if maker || product => Some(Self::Unclear),
            (VID, PID) => Some(Self::Maker),
            (VID, PID_OLD) => Some(Self::MakerOld),
            OWN_ID if !(maker && product) => Some(Self::Unclear),
            OWN_ID if s.version == OWN_UPDATE_MODE && rescue => Some(Self::Rescue),
            OWN_ID if s.version == OWN_UPDATE_MODE => Some(Self::OwnUpdate),
            // the rescue image has no other mode
            OWN_ID if rescue => Some(Self::Unclear),
            OWN_ID => Some(Self::Own),
            _ => None,
        }
    }

    /// This project's update service answers, with its own order for records 0/1
    /// ([`crate::client::Options::rescue_unit`]).
    // TRLC-LINKS: REQ-SDK-525
    pub fn own_service(self) -> bool {
        matches!(self, Self::OwnUpdate | Self::Rescue)
    }

    /// Why this tool does not talk to such a unit; `None`: it does.
    // TRLC-LINKS: REQ-SDK-514, REQ-SDK-525
    pub fn refusal(self) -> Option<String> {
        match self {
            Self::Maker | Self::OwnUpdate | Self::Rescue => None,
            Self::MakerOld => Some(format!(
                "the unit enumerates as {VID:04x}:{PID_OLD:04x} (firmware before 2.82): its update \
                 service is not analysed; update it with the vendor's tool first"
            )),
            Self::Own => Some(
                "the unit runs firmware of this project outside update mode: switch it off and hold \
                 footswitches 6 and 12 while switching it on"
                    .into(),
            ),
            Self::Unclear => {
                Some("the device is not a unit this tool knows: its USB strings name neither".into())
            }
        }
    }
}

/// A unit found on the bus (nothing opened).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub bus: String,
    pub address: u8,
    pub identity: Identity,
    pub shown: Shown,
}

impl Found {
    /// The device at this place, if it is one that [`Identity::of`] names.
    // TRLC-LINKS: REQ-SDK-514, REQ-SDK-525
    pub fn new(bus: &str, address: u8, shown: Shown) -> Option<Self> {
        Some(Self {
            bus: bus.into(),
            address,
            identity: Identity::of(&shown)?,
            shown,
        })
    }
}

impl fmt::Display for Found {
    // TRLC-LINKS: REQ-SDK-514
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self.identity {
            Identity::Maker => "unit with the vendor firmware",
            Identity::MakerOld => "unit with vendor firmware before 2.82",
            Identity::OwnUpdate => "unit in the update mode of this project's firmware",
            Identity::Rescue => "unit with the rescue image",
            Identity::Own => "unit with this project's firmware outside update mode",
            Identity::Unclear => "unrecognized device",
        };
        let (vid, pid) = self.shown.id;
        write!(
            f,
            "{what} ({vid:04x}:{pid:04x}, bus {} address {})",
            self.bus, self.address
        )
    }
}

// TRLC-LINKS: REQ-SDK-514, REQ-SDK-525
fn found(d: &nusb::DeviceInfo) -> Option<Found> {
    let s = |x: Option<&str>| x.map(str::to_string);
    let shown = Shown {
        id: (d.vendor_id(), d.product_id()),
        version: d.device_version(),
        maker: s(d.manufacturer_string()),
        product: s(d.product_string()),
        serial: s(d.serial_number()),
    };
    Found::new(d.bus_id(), d.device_address(), shown)
}

/// List attached units by what they show of themselves. Opens no device.
// TRLC-LINKS: REQ-SDK-514, REQ-SDK-525
pub fn list() -> Result<Vec<Found>, String> {
    let it = nusb::list_devices().wait().map_err(|e| e.to_string())?;
    Ok(it.filter_map(|d| found(&d)).collect())
}

/// Bulk pipe of interface 0 on a physical unit.
pub struct UsbTransport {
    out_ep: nusb::Endpoint<Bulk, Out>,
    in_ep: nusb::Endpoint<Bulk, In>,
    /// Opened with a write authorization.
    may_write: bool,
    /// Longest a `recv` waits for an IN completion (the transfer stays queued after it).
    pub timeout: Duration,
    /// Longest an OUT transfer may take before it is cancelled.
    pub send_timeout: Duration,
    /// The client's wall-clock reply timeout ([`Transport::reply_timeout`]).
    pub reply_timeout: Duration,
}

/// Open the unit `which` and claim interface 0. Requires an authorization from
/// [`crate::gate`]; the read-only `inspect` path gets one with
/// [`crate::gate::Authorization::read_only`].
// ENGMODEL-LINKS: IF-SDK-USB-UPDATE
// TRLC-LINKS: REQ-SDK-051, REQ-SDK-500
pub fn open(which: &Found, auth: &Authorization) -> Result<UsbTransport, String> {
    if !auth.for_unit(which.identity) {
        return Err(format!("not authorized for a {which}"));
    }
    // the same device still: place, ids, version and strings
    let info = nusb::list_devices()
        .wait()
        .map_err(|e| e.to_string())?
        .find(|d| found(d).as_ref() == Some(which))
        .ok_or("unit no longer attached (or another one is in its place)")?;
    // Below high speed a packet is 64 bytes, and the client's rule that every OUT transfer ends
    // with a short packet (`pipe::MAX_OUT_TRANSFER`) does not hold.
    if matches!(info.speed(), Some(nusb::Speed::Low | nusb::Speed::Full)) {
        return Err("the unit is connected below USB high speed: use another port or cable".into());
    }
    let dev = info.open().wait().map_err(|e| e.to_string())?;
    let intf = dev.claim_interface(0).wait().map_err(|e| e.to_string())?;
    let out_ep = intf
        .endpoint::<Bulk, Out>(0x01)
        .map_err(|e| e.to_string())?;
    let in_ep = intf.endpoint::<Bulk, In>(0x81).map_err(|e| e.to_string())?;
    Ok(UsbTransport {
        out_ep,
        in_ep,
        may_write: WRITES_TO_A_UNIT && auth.can_write(),
        timeout: Duration::from_millis(200),
        send_timeout: Duration::from_secs(5),
        reply_timeout: crate::transport::default_reply_timeout(Target::Device),
    })
}

// TRLC-LINKS: REQ-SDK-504, REQ-SDK-510
fn map(e: nusb::transfer::TransferError) -> TransportError {
    match e {
        nusb::transfer::TransferError::Disconnected => TransportError::Disconnected,
        nusb::transfer::TransferError::Cancelled => TransportError::Timeout,
        other => TransportError::Other(other.to_string()),
    }
}

impl UsbTransport {
    /// Keep [`crate::usbip_transport::IN_QUEUE`] IN transfers queued (see `UsbIpTransport`).
    // TRLC-LINKS: REQ-SDK-500
    fn ensure_in(&mut self) {
        while self.in_ep.pending() < crate::usbip_transport::IN_QUEUE {
            self.in_ep.submit(Buffer::new(512));
        }
    }
}

impl Transport for UsbTransport {
    // TRLC-LINKS: REQ-SDK-051
    fn target(&self) -> Target {
        Target::Device
    }

    // TRLC-LINKS: REQ-SDK-051
    fn may_write(&self) -> bool {
        self.may_write
    }

    // TRLC-LINKS: REQ-SDK-504
    fn reply_timeout(&self) -> Duration {
        self.reply_timeout
    }

    // TRLC-LINKS: REQ-SDK-500
    fn send(&mut self, t: &[u8]) -> Result<(), TransportError> {
        // One IN transfer stays queued while the OUT runs (see `UsbIpTransport`).
        self.ensure_in();
        let mut b = Buffer::new(t.len());
        b.extend_from_slice(t);
        let c = self.out_ep.transfer_blocking(b, self.send_timeout);
        c.status.map_err(map)
    }

    // TRLC-LINKS: REQ-SDK-500
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        self.ensure_in();
        // On a timeout the transfer stays queued (nusb: cancel-safe) and is read next time.
        let Some(c) = self.in_ep.wait_next_complete(self.timeout) else {
            return Ok(None);
        };
        self.ensure_in();
        match c.status {
            Ok(()) => Ok(Some(c.buffer.into_vec()[..c.actual_len].to_vec())),
            Err(nusb::transfer::TransferError::Cancelled) => Ok(None),
            Err(e) => Err(map(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-514, REQ-SDK-525
    #[test]
    fn a_unit_is_known_by_what_it_shows() {
        let of = |id, version, maker: Option<&str>, product: Option<&str>| {
            Identity::of(&Shown {
                id,
                version,
                maker: maker.map(str::to_string),
                product: product.map(str::to_string),
                serial: None,
            })
        };
        let own = |id, version| of(id, version, Some(OWN_MAKER), Some(OWN_PRODUCT));
        let (new, old) = ((0x0E41, 0x424A), (0x0E41, 0x4244));
        for text in [None, Some("another maker")] {
            assert_eq!(of(new, 0x0100, text, text), Some(Identity::Maker));
            assert_eq!(of(old, 0x0100, text, text), Some(Identity::MakerOld));
            // the test id is anybody's: both strings count
            for (maker, product) in [
                (text, text),
                (Some(OWN_MAKER), text),
                (text, Some(OWN_PRODUCT)),
            ] {
                assert_eq!(of(OWN_ID, 0x0102, maker, product), Some(Identity::Unclear));
            }
            // our firmware under the maker's id is no unit of the maker's
            for id in [new, old] {
                assert_eq!(
                    of(id, 0x0102, Some(OWN_MAKER), text),
                    Some(Identity::Unclear)
                );
                assert_eq!(
                    of(id, 0x0102, text, Some(OWN_PRODUCT)),
                    Some(Identity::Unclear)
                );
            }
        }
        assert_eq!(own(OWN_ID, 0x0102), Some(Identity::OwnUpdate));
        for version in [0x0100, 0x0101, 0x0103] {
            assert_eq!(own(OWN_ID, version), Some(Identity::Own));
        }
        let rescue = |id, version| of(id, version, Some(OWN_MAKER), Some(RESCUE_PRODUCT));
        assert_eq!(rescue(OWN_ID, 0x0102), Some(Identity::Rescue));
        for (id, version) in [
            (OWN_ID, 0x0100),
            (OWN_ID, 0x0101),
            (new, 0x0102),
            (old, 0x0102),
        ] {
            assert_eq!(rescue(id, version), Some(Identity::Unclear));
        }
        assert_eq!(
            of(OWN_ID, 0x0102, Some("another maker"), Some(RESCUE_PRODUCT)),
            Some(Identity::Unclear)
        );
        assert_eq!(rescue((0x1209, 0x0002), 0x0102), None);
        // the maker makes other devices
        for id in [(0x0E41, 0x0001), (0x1209, 0x424A), (0x1209, 0x0002)] {
            assert_eq!(own(id, 0x0102), None);
        }
        let talks = |i: Identity| i.refusal().is_none();
        assert!([Identity::Maker, Identity::OwnUpdate, Identity::Rescue].map(talks) == [true; 3]);
        assert!(!talks(Identity::MakerOld) && !talks(Identity::Own) && !talks(Identity::Unclear));
    }
}
