// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! Reset generation (RGU) for the M0APP core and the CREG inter-core event latches.
use crate::pac;
use crate::reg::wr;

/// RESET_CTRL1 bit 24: M0APP_RST (spec 02 §5; UM10503 Table 169).
pub const M0APP_RST: u32 = 1 << 24;

/// Hold the M0APP core in reset.
// TRLC-LINKS: REQ-SDK-115
pub fn hold_m0app(rgu: &pac::rgu::RegisterBlock) {
    wr(rgu.reset_ctrl1(), M0APP_RST);
}

/// Release the M0APP core from reset; it starts from the vector table at CREG M0APPMEMMAP
/// (reset value 0x2000_0000, spec 02 §5).
// TRLC-LINKS: REQ-SDK-115
pub fn release_m0app(rgu: &pac::rgu::RegisterBlock) {
    wr(rgu.reset_ctrl1(), 0);
}

/// Reset the whole chip, on purpose or after a fault, and leave no watchdog running for the
/// next firmware.
///
/// SYSRESETREQ is not enough: it triggers PERIPH_RST only (UM10503 §14.3 remark), which does not
/// reset the WWDT (Table 165). A watchdog once enabled would run on into the next firmware, which
/// may not feed it. A watchdog reset goes through CORE_RST and resets every block, the watchdog
/// itself included (§14.4, §37.7.1). WDTOF is set afterwards, as after a time-out.
///
/// The M0APP is held first, so that nothing drives a peripheral until the reset comes. If the
/// watchdog does not reset the chip, CORE_RST is requested directly (RESET_CTRL0 bit 0).
// ENGMODEL-LINKS: TR-SDK-HAL-WWDT-TIMEOUT, EVT-SDK-HAL-WWDT-TIMEOUT
// TRLC-LINKS: REQ-SDK-118
#[cfg(all(target_arch = "arm", feature = "m4"))]
pub fn chip_reset() -> ! {
    cortex_m::interrupt::disable();
    // SAFETY: fixed MMIO block; the chip does nothing else any more.
    let rgu = unsafe { &*pac::Rgu::ptr() };
    hold_m0app(rgu);
    crate::wwdt::reset_now();
    cortex_m::asm::delay(crate::time::CORE_HZ / 100);
    wr(rgu.reset_ctrl0(), CORE_RST);
    loop {
        cortex_m::asm::nop();
    }
}

/// RESET_CTRL0 bit 0: CORE_RST (UM10503 Table 168).
#[cfg(all(target_arch = "arm", feature = "m4"))]
const CORE_RST: u32 = 1 << 0;

/// Set where the M0APP's address 0 is mapped (CREG M0APPMEMMAP, UM10503 Table 107; bits 31..12).
// TRLC-LINKS: REQ-SDK-115
pub fn set_m0app_memmap(creg: &pac::creg::RegisterBlock, addr: u32) {
    debug_assert_eq!(addr & 0xFFF, 0);
    wr(creg.m0appmemmap(), addr);
}

/// On the M4: clear the event latched by the M0APP's SEV (M0APPTXEVENT bit 0 TXEVCLR: write 0,
/// UM10503 Table 106).
// TRLC-LINKS: REQ-SDK-116
pub fn m4_clear_m0_event(creg: &pac::creg::RegisterBlock) {
    wr(creg.m0apptxevent(), 0);
}

/// On the M0APP: clear the event latched by the M4's SEV (M4TXEVENT bit 0, UM10503 Table 102).
// TRLC-LINKS: REQ-SDK-116
pub fn m0_clear_m4_event(creg: &pac::creg::RegisterBlock) {
    wr(creg.m4txevent(), 0);
}

/// Signal the other core: DMB then SEV (spec 02 §6).
// ENGMODEL-LINKS: IF-SDK-HAL-MAILBOX, FLOW-SDK-HAL-INTER-CORE-MESSAGE
// TRLC-LINKS: REQ-SDK-116
#[inline(always)]
pub fn signal_other_core() {
    cortex_m::asm::dmb();
    cortex_m::asm::sev();
}
