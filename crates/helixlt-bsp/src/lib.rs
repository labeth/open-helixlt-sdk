// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Board support for the Helix LT, from the `open-helixlt` specifications.
//!
//! The crate root holds board facts and link protocols as plain `no_std` data and logic, usable
//! by host firmware, panel firmware, the DSP-side tools and host-side tests alike:
//!
//! - [`pins`]: host pin map (spec 02 §8, spec 03 §2)
//! - [`board`]: clocks, UART divisors, LCD timing, memory map, timing minimums
//! - [`panel_link`]: host ↔ panel messages and handshake (spec 06 §3, §4)
//! - [`dsp_link`]: DSP boot stream and run-time link framing (spec 03 §3–§6)
//! - [`emmc_map`]: eMMC sector map and partition checks (spec 09 §2)
//! - [`usb`]: USB descriptors and control requests (spec 08)
//! - [`test_pattern`]: LCD test pattern (spec 07 §1.3 pixel format)
//! - `host` (feature `host`): board bring-up with start levels chosen by us and the link drivers
//!
//! Start state (REQ-SDK-021), chosen by us, not checked on a unit: DSP resets held low, the host's
//! I2S0 transmitter muted, eMMC read-only, until the firmware releases them explicitly. What the
//! analogue outputs do while the DSPs are in reset is recorded nowhere.
//!
//! Every hardware fact here is UNVERIFIED on a unit unless the spec says otherwise.
#![cfg_attr(not(test), no_std)]

pub mod board;
pub mod controls;
pub mod dsp_link;
pub mod emmc_map;
pub mod ohl;
pub mod panel_isp;
pub mod panel_link;
pub mod panel_pins;
pub mod pedals;
pub mod pins;
#[cfg(any(feature = "host", test))]
mod silence;
pub mod test_pattern;
pub mod txring;
pub mod usb;
pub mod usb_msc;

/// The mark of this project in every program built from it (`hxpkg::images::OWN_MARK`): with it
/// `hxupdate` recognises our own firmware.
static OWN_PROGRAM: [u8; 24] = *b"open-helixlt:own-program";

/// Keep the mark in the program: call it once at the start.
// TRLC-LINKS: REQ-SDK-517
pub fn keep_own_mark() {
    core::hint::black_box(&OWN_PROGRAM);
}

/// Host-controller drivers (feature `host`).
#[cfg(feature = "host")]
pub mod host;
