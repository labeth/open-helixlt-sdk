// ENGMODEL-OWNER-UNIT: FU-SDK-ADSP-DEFS
//! ADSP-2146x SHARC register definitions, generated from one table.
//!
//! The table `table/adsp2146x.toml` is the single source. It holds the memory-mapped IOP
//! registers (address, reset, description; ADSP-214xx Hardware Reference rev 1.1, "HWR",
//! appendix B), their bit fields (HWR appendix A tables and register figures), the SRU source
//! codes (HWR Tables A-76 to A-81), the PICR interrupt sources (HWR Table A-6), the core system
//! registers' bit fields and the core interrupt vectors (SHARC Processor Programming Reference
//! rev 2.4, "PGR", appendix A and Table B-2). Every entry carries its citation.
//!
//! Generated from it (`cargo run -p adsp2146x-defs --features gen --bin gen`):
//! - `include/adsp2146x.h`: one header for the open toolchain's C compiler and assembler;
//! - `include/adsp2146x.inc`: the same symbols as `.equ` lines;
//! - this crate's constants ([`reg`], [`field`], [`code`]) and the tables [`REGS`] and
//!   [`FIELDSETS`], for the simulator and host-side tools.
//!
//! Naming: a register's address is its manual mnemonic (`SPICTL`); a field is
//! `<SET>_<FIELD>` holding the mask, with `_SHIFT` and (multi-bit) `_WIDTH`; `<SET>` is the
//! register name, or for a set shared by numbered registers the manual's name without the `x`
//! (`SPCTL_SPEN_A` for SPCTL0..SPCTL7). Manual errata are corrected in the table with an
//! `erratum` note (see README).
#![no_std]

/// One register of the table.
#[derive(Clone, Copy, Debug)]
pub struct RegInfo {
    pub name: &'static str,
    pub addr: u32,
    pub reset: Option<u32>,
    pub desc: &'static str,
    pub cite: &'static str,
}

/// A bit-field set: the registers it applies to and (name, lsb, width) per field.
#[derive(Clone, Copy, Debug)]
pub struct FieldSetInfo {
    pub id: &'static str,
    pub regs: &'static [&'static str],
    pub cite: &'static str,
    pub fields: &'static [(&'static str, u32, u32)],
}

#[rustfmt::skip]
mod generated;
pub use generated::*;

/// The generated C/assembler header (also installed as `include/adsp2146x.h`).
pub const HEADER_H: &str = include_str!("../include/adsp2146x.h");
/// The generated `.equ` include.
pub const INCLUDE_INC: &str = include_str!("../include/adsp2146x.inc");

/// Look up a register by name.
// TRLC-LINKS: REQ-SDK-003
pub fn find_reg(name: &str) -> Option<&'static RegInfo> {
    REGS.iter().find(|r| r.name == name)
}
