// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! `hxupdate`: USB update and recovery client for the Helix LT.
//!
//! Layers: [`pipe`] (message pipe, spec 08 §6), [`proto`] (update service, spec 08 §7),
//! [`client`] (inspect / update), [`transport`] (in-process model, simulator over USB/IP,
//! real device). [`unit`] and [`simdev`] are a reference model of the unit's update side,
//! used for tests and for power-cut sweeps without the firmware simulator.
//! [`diag`] asks a rescue image which build it is.
//! [`gate`] holds the safety rules every write to a real unit must pass, [`known`] what the user
//! has to tell it about the unit's firmware; [`logcut`] checks
//! power cuts made offline from a simulator run's eMMC write log.

pub mod awake;
pub mod client;
pub mod diag;
pub mod gate;
pub mod identity;
pub mod image;
pub mod known;
pub mod logcut;
pub mod pipe;
pub mod proto;
pub mod recovery;
pub mod signals;
pub mod simdev;
pub mod simserve;
pub mod sweep;
pub mod sweeprun;
pub mod testpkg;
pub mod transport;
pub mod unit;
pub mod units;
pub mod untouched;
pub mod usb;
pub mod usbip_transport;
