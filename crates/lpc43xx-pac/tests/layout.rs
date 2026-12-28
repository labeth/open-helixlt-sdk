// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-PAC
//! Spot checks of the generated register layout against UM10503 (host-side, no hardware).

use lpc43xx_pac as pac;

fn addr<T>(r: &T) -> usize {
    r as *const T as usize
}

/// Every `(have, want)` pair must agree; a failure names the pair's index.
fn check<T: PartialEq + core::fmt::Debug>(pairs: &[(T, T)]) {
    for (i, (have, want)) in pairs.iter().enumerate() {
        assert_eq!(have, want, "pair {i}");
    }
}

// TRLC-LINKS: REQ-SDK-001, REQ-SDK-002
#[test]
fn scu_sfs_array() {
    // UM10503 Table 187: SFSP3_0 at 0x180, SFSP2_13 at 0x134, SFSPF_11 at 0x7AC. The table
    // prints SFSP9_3 at 0x49C, out of sequence between SFSP9_2 (0x488) and SFSP9_4 (0x490);
    // we follow the 0x80 * group + 4 * pin rule, 0x48C (docs/open-questions.md).
    let scu = unsafe { &*pac::Scu::ptr() };
    check(&[
        (addr(scu.sfs(3 * 32)), 0x4008_6180),
        (addr(scu.sfs(2 * 32 + 13)), 0x4008_6134),
        (addr(scu.sfs(9 * 32 + 3)), 0x4008_648C),
        (addr(scu.sfs(15 * 32 + 11)), 0x4008_67AC),
        // SFSCLK0 at 0xC00 (Table 187).
        (addr(scu.sfsclk_(0)), 0x4008_6C00),
    ]);
}

// TRLC-LINKS: REQ-SDK-001, REQ-SDK-002
#[test]
fn creg_events() {
    // UM10503 Tables 102, 106: M4TXEVENT 0x4004_3130, M0APPTXEVENT 0x4004_3400.
    let creg = unsafe { &*pac::Creg::ptr() };
    assert_eq!(addr(creg.m4txevent()), 0x4004_3130);
    assert_eq!(addr(creg.m0apptxevent()), 0x4004_3400);
    assert_eq!(addr(creg.m0appmemmap()), 0x4004_3404);
}

// TRLC-LINKS: REQ-SDK-001, REQ-SDK-002
#[test]
fn bases() {
    // UM10503 memory map; spec 02 §7.
    check(&[
        (pac::Ssp0::ptr() as usize, 0x4008_3000),
        (pac::Ssp1::ptr() as usize, 0x400C_5000),
        (pac::Usart2::ptr() as usize, 0x400C_1000),
        (pac::Sdmmc::ptr() as usize, 0x4000_4000),
        (pac::Lcd::ptr() as usize, 0x4000_8000),
        (pac::Gpdma::ptr() as usize, 0x4000_2000),
        (pac::GpioPort::ptr() as usize, 0x400F_4000),
    ]);
}

// TRLC-LINKS: REQ-SDK-002
#[cfg(feature = "m4")]
#[test]
fn m4_interrupts() {
    use pac::Interrupt;
    // UM10503 Table 75.
    check(&[
        (Interrupt::M0APP as u16, 1),
        (Interrupt::LCD as u16, 7),
        (Interrupt::SSP0 as u16, 22),
        (Interrupt::USART2 as u16, 26),
        (Interrupt::QEI as u16, 52),
    ]);
    assert_eq!(pac::NVIC_PRIO_BITS, 3);
}

// TRLC-LINKS: REQ-SDK-002
#[cfg(feature = "m0")]
#[test]
fn m0_interrupts() {
    use pac::Interrupt;
    // UM10503 Table 76.
    check(&[
        (Interrupt::M4CORE as u16, 1),
        (Interrupt::USB0 as u16, 8),
        (Interrupt::I2S0_OR_I2S1_OR_QEI as u16, 28),
        (Interrupt::M0SUB as u16, 31),
    ]);
    assert_eq!(pac::NVIC_PRIO_BITS, 2);
}
