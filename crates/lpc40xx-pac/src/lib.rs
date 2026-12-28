// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-PAC
//! Peripheral access for the NXP LPC408x/407x (feature `lpc407x`, default) and LPC178x/177x
//! (feature `lpc178x`), the part families of the Helix LT panel controller (spec 06 §1).
//!
//! Generated with svd2rust from NXP's public SVD files with the corrections in `patches/`
//! (each citing UM10562 or UM10470); `regen.sh` reproduces `src/lpc407x` and `src/lpc178x`.
//! The selected family's items are re-exported at the crate root.
#![no_std]
#![allow(
    clippy::all,
    non_camel_case_types,
    non_snake_case,
    unused_imports,
    dead_code
)]
#![allow(rustdoc::all, missing_docs)]

#[cfg(all(feature = "lpc407x", feature = "lpc178x"))]
compile_error!("select exactly one of the features `lpc407x` and `lpc178x`");

#[cfg(all(feature = "lpc407x", not(feature = "lpc178x")))]
pub mod lpc407x;
#[cfg(all(feature = "lpc407x", not(feature = "lpc178x")))]
pub use lpc407x::*;

#[cfg(feature = "lpc178x")]
pub mod lpc178x;
#[cfg(feature = "lpc178x")]
pub use lpc178x::*;
