// ENGMODEL-OWNER-UNIT: FU-SDK-LPC40XX-HAL
//! PWM1 as six single-edge colour channels (UM10562 chapter 26, register overview Table 554;
//! values of spec 06 §6).
//!
//! Brightness is UNVERIFIED: with MCR = 0 (no reset of the counter on MR0 match) a panel-MCU
//! model run shows the channels saturating rather than dimming per UM10562; duty values other
//! than 0 and full scale are not known to dim until checked with a scope on a unit.

use crate::pac;

/// PWM1 set up as in spec 06 §6: PR = 2, MCR = 0, MR0 = 0xFF, PCR = 0x7E00 (outputs 1–6 enabled,
/// single edge), LER = 0x7F, TCR = 0x09 (counter and PWM mode on): 96 MHz / 3 / 256 = 125 kHz.
// TRLC-LINKS: REQ-SDK-010
pub struct Pwm1 {
    pwm: pac::Pwm1,
}

pub const PR: u32 = 2;
pub const PERIOD: u32 = 0xFF;
pub const PCR_OUTPUTS_1_6: u32 = 0x7E00;
pub const LER_ALL: u32 = 0x7F;
pub const TCR_RUN: u32 = 0x09;
/// LER bits for MR1..MR6.
pub const LER_1_6: u32 = 0x7E;

impl Pwm1 {
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "svd2rust `bits` writes of the cited register values"
    )]
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-136
    pub fn new(pwm: pac::Pwm1) -> Self {
        // SAFETY: register values of spec 06 §6, each defined by UM10562 Table 554 registers.
        unsafe {
            pwm.pr().write(|w| w.bits(PR));
            pwm.mcr().write(|w| w.bits(0));
            pwm.mr0().write(|w| w.bits(PERIOD));
            pwm.pcr().write(|w| w.bits(PCR_OUTPUTS_1_6));
            pwm.ler().write(|w| w.bits(LER_ALL));
            pwm.tcr().write(|w| w.bits(TCR_RUN));
        }
        Self { pwm }
    }

    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "svd2rust `bits` writes of the cited register values"
    )]
    // TRLC-LINKS: REQ-SDK-136
    fn set_matches(&mut self, m: [u32; 6]) {
        // SAFETY: match registers take any 32-bit count.
        unsafe {
            self.pwm.mr1().write(|w| w.bits(m[0]));
            self.pwm.mr2().write(|w| w.bits(m[1]));
            self.pwm.mr3().write(|w| w.bits(m[2]));
            self.pwm.mr4().write(|w| w.bits(m[3]));
            self.pwm.mr5().write(|w| w.bits(m[4]));
            self.pwm.mr6().write(|w| w.bits(m[5]));
            self.pwm.ler().write(|w| w.bits(LER_1_6));
        }
    }

    /// Step 1 of a slot (spec 06 §6): all channels 0, latch, stop and reset the counter.
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "svd2rust `bits` writes of the cited register values"
    )]
    // ENGMODEL-LINKS: FLOW-SDK-HAL-PANEL-INPUT-AND-LEDS
    // TRLC-LINKS: REQ-SDK-136
    pub fn blank(&mut self) {
        self.set_matches([0; 6]);
        // SAFETY: TCR 0 stops the counter; TC accepts any count.
        unsafe {
            self.pwm.tcr().write(|w| w.bits(0));
            self.pwm.tc().write(|w| w.bits(0));
        }
    }

    /// Step 3 of a slot: load MR1..MR6 for PWM outputs 1..6, latch, start.
    // ENGMODEL-LINKS: FLOW-SDK-HAL-PANEL-INPUT-AND-LEDS, DO-SDK-HAL-LED-COMMAND
    // TRLC-LINKS: REQ-SDK-136
    pub fn show(&mut self, duty: [u8; 6]) {
        self.set_matches(duty.map(|d| d as u32));
        // SAFETY: TCR_RUN = counter enable + PWM mode (UM10562 Table 554 TCR).
        unsafe { self.pwm.tcr().write(|w| w.bits(TCR_RUN)) };
    }

    // TRLC-LINKS: REQ-SDK-010
    pub fn free(self) -> pac::Pwm1 {
        self.pwm
    }
}
