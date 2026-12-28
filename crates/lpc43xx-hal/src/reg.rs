// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! Raw 32-bit register access on top of the PAC's register addresses: exactly one volatile bus
//! access per call, whatever the register's declared access in the SVD.
use crate::pac::generic::{Reg, RegisterSpec};

/// Read a register.
// TRLC-LINKS: REQ-SDK-010
#[inline(always)]
pub fn rd<R: RegisterSpec<Ux = u32>>(r: &Reg<R>) -> u32 {
    // SAFETY: `as_ptr` is the register's MMIO address; a volatile read has no side effect beyond
    // what the hardware defines for that register.
    unsafe { core::ptr::read_volatile(r.as_ptr()) }
}

/// Write a register.
// TRLC-LINKS: REQ-SDK-010
#[inline(always)]
pub fn wr<R: RegisterSpec<Ux = u32>>(r: &Reg<R>, v: u32) {
    // SAFETY: as for `rd`; callers pass values the cited manual table allows.
    unsafe { core::ptr::write_volatile(r.as_ptr(), v) }
}

/// Read-modify-write: `(old & !clear) | set`.
// TRLC-LINKS: REQ-SDK-010
#[inline(always)]
pub fn rmw<R: RegisterSpec<Ux = u32>>(r: &Reg<R>, clear: u32, set: u32) {
    wr(r, (rd(r) & !clear) | set);
}

/// Raw read at an absolute address (registers the SVD lacks).
///
/// # Safety
/// `addr` must be the address of a readable 32-bit register (or 4-aligned device memory) that
/// exists on the LPC43xx, per UM10503, with its clock running; reading it must have no side
/// effect the caller does not intend.
// TRLC-LINKS: REQ-SDK-010
#[inline(always)]
pub unsafe fn rd_abs(addr: usize) -> u32 {
    // SAFETY: the caller's contract above.
    unsafe { core::ptr::read_volatile(addr as *const u32) }
}

/// Raw write at an absolute address.
///
/// # Safety
/// As for [`rd_abs`], for a writable register, and `v` must be a value the register allows.
// TRLC-LINKS: REQ-SDK-010
#[inline(always)]
pub unsafe fn wr_abs(addr: usize, v: u32) {
    // SAFETY: the caller's contract above.
    unsafe { core::ptr::write_volatile(addr as *mut u32, v) }
}
