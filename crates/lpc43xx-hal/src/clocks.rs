// ENGMODEL-OWNER-UNIT: FU-SDK-LPC43XX-HAL
//! Clock generation (CGU, UM10503 ch. 12) and branch clocks (CCU1/2, ch. 13).
//!
//! The maker's firmware does not program PLL1 (how this was learnt is not recorded): a resident loader
//! leaves it at 204 MHz with the base clocks of spec 02 §3. [`Clocks::assume_loader_state`] records that.
//! [`init_pll1`] brings PLL1 up itself with the two-step sequence UM10503 §12.2.1 requires above 110 MHz.
use crate::pac;
use crate::reg::{rd, rmw, wr};

/// Clock source numbers for CLK_SEL fields (UM10503 Table 138 ff., bits 28..24).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Source {
    Rtc32k = 0x00,
    Irc = 0x01,
    EnetRx = 0x02,
    EnetTx = 0x03,
    GpClkIn = 0x04,
    Crystal = 0x06,
    Pll0Usb = 0x07,
    Pll0Audio = 0x08,
    Pll1 = 0x09,
    IdivA = 0x0C,
    IdivB = 0x0D,
    IdivC = 0x0E,
    IdivD = 0x0F,
    IdivE = 0x10,
}

/// Base clock control word: CLK_SEL 28..24, AUTOBLOCK 11, PD 0 (UM10503 Table 138).
// TRLC-LINKS: REQ-SDK-101, REQ-SDK-010
pub const fn base_clk(src: Source, autoblock: bool, power_down: bool) -> u32 {
    ((src as u32) << 24) | ((autoblock as u32) << 11) | (power_down as u32)
}

/// PLL1 settings: input, multiplier M, pre-divider N, post-divider select PSEL, DIRECT and
/// FBSEL (UM10503 Table 134).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pll1 {
    pub src: Source,
    pub m: u32,
    pub n: u32,
    pub psel: u32,
    pub direct: bool,
    pub fbsel: bool,
}

/// The spec 02 §3 PLL1 settings from the 12 MHz crystal (M = 17, N = 1, PSEL = 0):
/// `direct_fbsel` false is the 102 MHz first step, true the 204 MHz DIRECT mode.
// TRLC-LINKS: REQ-SDK-101
pub const fn pll1_spec(direct_fbsel: bool) -> Pll1 {
    Pll1 {
        src: Source::Crystal,
        m: 17,
        n: 1,
        psel: 0,
        direct: direct_fbsel,
        fbsel: direct_fbsel,
    }
}

/// PLL1_CTRL word (UM10503 Table 134): CLK_SEL 28..24, MSEL 23..16 (M − 1), NSEL 13..12
/// (N − 1), AUTOBLOCK 11, PSEL 9..8, DIRECT 7, FBSEL 6, BYPASS 1, PD 0.
// TRLC-LINKS: REQ-SDK-101
pub const fn pll1_ctrl(p: Pll1) -> u32 {
    ((p.src as u32) << 24)
        | ((p.m - 1) << 16)
        | ((p.n - 1) << 12)
        | (1 << 11)
        | (p.psel << 8)
        | ((p.direct as u32) << 7)
        | ((p.fbsel as u32) << 6)
}

/// PLL1 output and CCO frequencies (Fout, Fcco) for a PLL1_CTRL value (UM10503 §12.7.6.2,
/// P = 2^PSEL): direct: Fout = Fcco = M·Fin/N; integer mode (FBSEL = 1): Fout = M·Fin/N,
/// Fcco = 2P·Fout; non-integer mode (FBSEL = 0): Fcco = M·Fin/N, Fout = Fcco/2P.
// TRLC-LINKS: REQ-SDK-101
pub const fn pll1_freqs(fin: u32, ctrl: u32) -> (u32, u32) {
    let m = ((ctrl >> 16) & 0xFF) + 1;
    let n = ((ctrl >> 12) & 0x3) + 1;
    let direct = ctrl & (1 << 7) != 0;
    let fbsel = ctrl & (1 << 6) != 0;
    let p2 = 2 * (1u32 << ((ctrl >> 8) & 0x3));
    let mfin_n = fin / n * m;
    if direct {
        (mfin_n, mfin_n)
    } else if fbsel {
        (mfin_n, mfin_n * p2)
    } else {
        (mfin_n / p2, mfin_n)
    }
}

/// Legal CCO range, Hz (spec 02 §3: 156–320 MHz).
pub const FCCO_MIN: u32 = 156_000_000;
pub const FCCO_MAX: u32 = 320_000_000;

/// IDIVx control word (UM10503 Tables 135–137): CLK_SEL 28..24, AUTOBLOCK 11, IDIV (divide
/// by IDIV + 1) from bit 2, PD 0.
// TRLC-LINKS: REQ-SDK-010
pub const fn idiv_ctrl(src: Source, divide_by: u32) -> u32 {
    ((src as u32) << 24) | (1 << 11) | ((divide_by - 1) << 2)
}

/// Frequencies of the clocks the drivers need, Hz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clocks {
    pub xtal: u32,
    pub pll1: u32,
    /// BASE_M4_CLK: core, AHB, and the M0APP (same branch).
    pub m4: u32,
    pub apb1: u32,
    pub apb3: u32,
    pub ssp0: u32,
    pub ssp1: u32,
    pub uart: [u32; 4],
    pub sdio: u32,
    pub lcd: u32,
    pub spifi: u32,
}

impl Clocks {
    /// The state spec 02 §3 says the resident loader leaves: everything on PLL1 at 204 MHz,
    /// SPIFI at 102 MHz. Nothing is written.
    // ENGMODEL-LINKS: STATE-SDK-HAL-CLK-AT-204
    // TRLC-LINKS: REQ-SDK-101
    pub const fn assume_loader_state() -> Self {
        let f = 204_000_000;
        Self {
            xtal: 12_000_000,
            pll1: f,
            m4: f,
            apb1: f,
            apb3: f,
            ssp0: f,
            ssp1: f,
            uart: [f; 4],
            sdio: f,
            lcd: f,
            spifi: f / 2,
        }
    }
}

/// Busy-wait approximately `us` microseconds at core clock `hz` (no timer needed; used before
/// timers run). At least `us` µs: each loop iteration takes ≥ 1 cycle.
// TRLC-LINKS: REQ-SDK-101
#[inline(never)]
pub fn spin_us(hz: u32, us: u32) {
    let n = (hz / 1_000_000) as u64 * us as u64;
    for _ in 0..n {
        #[cfg(target_arch = "arm")]
        cortex_m::asm::nop();
        #[cfg(not(target_arch = "arm"))]
        core::hint::spin_loop();
    }
}

/// Time for the crystal oscillator to settle, µs (UM10503 §12.2.1.1).
pub const CRYSTAL_SETTLE_US: u32 = 250;

/// Switch the 12 MHz crystal oscillator on if it is off, as after a reset; true: it was off, and the
/// caller has to wait [`CRYSTAL_SETTLE_US`]. One that runs is not touched: the core may run from it.
///
/// XTAL_OSC_CTRL (UM10503 Table 123): HF (bit 2) is 1 after a reset, for 15 to 25 MHz, and must be 0
/// here, as must BYPASS (bit 1); then, in a write of its own, ENABLE (bit 0) = 0 enables.
// TRLC-LINKS: REQ-SDK-101
pub fn start_crystal(cgu: &pac::cgu::RegisterBlock) -> bool {
    let is_off = rd(cgu.xtal_osc_ctrl()) & 1 != 0;
    if is_off {
        rmw(cgu.xtal_osc_ctrl(), 0b110, 0);
        rmw(cgu.xtal_osc_ctrl(), 1, 0);
    }
    is_off
}

/// Bring up the crystal and PLL1 at 204 MHz and move BASE_M4_CLK to it, per spec 02 §3 and
/// UM10503 §12.2.1 (intermediate 102 MHz step, ≥ 50 µs, then DIRECT). Must run from on-chip
/// memory with the core clock on IRC (12 MHz). `None` if PLL1 does not lock.
// ENGMODEL-LINKS: SM-SDK-HAL-CLK, STATE-SDK-HAL-CLK-IRC, STATE-SDK-HAL-CLK-STEP1, STATE-SDK-HAL-CLK-AT-102
// ENGMODEL-LINKS: STATE-SDK-HAL-CLK-AT-204, TR-SDK-HAL-CLK-START, TR-SDK-HAL-CLK-STEP1, TR-SDK-HAL-CLK-WAIT
// ENGMODEL-LINKS: TR-SDK-HAL-CLK-DIRECT, EVT-SDK-HAL-CLK-START, EVT-SDK-HAL-CLK-PLL1-LOCK, EVT-SDK-HAL-CLK-WAIT
// ENGMODEL-LINKS: EVT-SDK-HAL-CLK-DIRECT
// TRLC-LINKS: REQ-SDK-101
pub fn init_pll1(cgu: &pac::cgu::RegisterBlock) -> Option<Clocks> {
    const IRC: u32 = 12_000_000;
    if start_crystal(cgu) {
        spin_us(IRC, CRYSTAL_SETTLE_US);
    }
    // Step 1 (spec 02 §3): 0x0610_0800, non-integer mode, Fcco 204 MHz, output ÷2 = 102 MHz.
    wr(cgu.pll1_ctrl(), pll1_ctrl(pll1_spec(false)));
    // LOCK (Table 133). Without it the core stays on the IRC.
    if !crate::time::wait(LOCK_LIMIT_US, || rd(cgu.pll1_stat()) & 1 != 0) {
        return None;
    }
    wr(cgu.base_m4_clk(), base_clk(Source::Pll1, true, false));
    spin_us(102_000_000, 50);
    // Step 2: DIRECT: 204 MHz (spec 02 §3: 0x061008C0).
    wr(cgu.pll1_ctrl(), pll1_ctrl(pll1_spec(true)));
    Some(Clocks::assume_loader_state())
}

/// Set the base clocks of spec 02 §3 (all on PLL1 except SPIFI via IDIVA ÷ 2).
// TRLC-LINKS: REQ-SDK-010
pub fn set_spec_base_clocks(cgu: &pac::cgu::RegisterBlock) {
    let pll1 = base_clk(Source::Pll1, true, false);
    wr(cgu.idiva_ctrl(), idiv_ctrl(Source::Pll1, 2));
    wr(cgu.base_spifi_clk(), base_clk(Source::IdivA, true, false));
    for a in [
        cgu.base_apb1_clk().as_ptr() as usize,
        cgu.base_apb3_clk().as_ptr() as usize,
        cgu.base_sdio_clk().as_ptr() as usize,
        cgu.base_ssp0_clk().as_ptr() as usize,
        cgu.base_ssp1_clk().as_ptr() as usize,
        cgu.base_uart0_clk().as_ptr() as usize,
        cgu.base_uart1_clk().as_ptr() as usize,
        cgu.base_uart2_clk().as_ptr() as usize,
        cgu.base_uart3_clk().as_ptr() as usize,
    ] {
        // SAFETY: `a` is one of the CGU BASE_*_CLK registers listed above (their PAC addresses),
        // and PLL1 with autoblock is a valid BASE_x_CLK value (UM10503 Table 155).
        unsafe { crate::reg::wr_abs(a, pll1) };
    }
    // BASE_LCD_CLK = 0x0900_0000: PLL1, no autoblock (spec 07 §1.1).
    wr(cgu.base_lcd_clk(), base_clk(Source::Pll1, false, false));
}

/// CCU branch clock configuration (UM10503 Table 159): RUN bit 0, AUTO bit 1, WAKEUP bit 2.
pub const BRANCH_RUN: u32 = 1 << 0;

/// Limit for PLL1 to lock, µs at 204 MHz: 17 times longer on the 12 MHz the core then runs at.
const LOCK_LIMIT_US: u32 = 1_000;
/// Limit for a branch clock to start, µs.
const BRANCH_LIMIT_US: u32 = 1_000;

/// Enable a branch clock register (`CLK_*_CFG`) and wait until its status shows it running;
/// false if it does not (its base clock is off): the block behind it must then not be touched.
// TRLC-LINKS: REQ-SDK-010
pub fn enable_branch<C, S>(cfg: &pac::generic::Reg<C>, stat: &pac::generic::Reg<S>) -> bool
where
    C: pac::generic::RegisterSpec<Ux = u32>,
    S: pac::generic::RegisterSpec<Ux = u32>,
{
    rmw(cfg, 0, BRANCH_RUN);
    crate::time::wait(BRANCH_LIMIT_US, || rd(stat) & BRANCH_RUN != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-101
    #[test]
    fn spec_values() {
        // spec 02 §3
        assert_eq!(pll1_ctrl(pll1_spec(true)), 0x0610_08C0);
        assert_eq!(pll1_ctrl(pll1_spec(false)), 0x0610_0800);
        // spec 07 §1.1
        assert_eq!(base_clk(Source::Pll1, false, false), 0x0900_0000);
    }

    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-101
    #[test]
    fn pll1_frequencies() {
        assert_eq!(
            pll1_freqs(12_000_000, 0x0610_08C0),
            (204_000_000, 204_000_000)
        );
        assert_eq!(
            pll1_freqs(12_000_000, 0x0610_0800),
            (102_000_000, 204_000_000)
        );
        // The alternative 96 MHz step of spec 02 §3, integer mode: Fcco 192 MHz.
        assert_eq!(
            pll1_freqs(12_000_000, 0x0607_0840),
            (96_000_000, 192_000_000)
        );
        for c in [0x0610_08C0, 0x0610_0800, 0x0607_0840] {
            let (_, cco) = pll1_freqs(12_000_000, c);
            assert!((FCCO_MIN..=FCCO_MAX).contains(&cco));
        }
    }

    // TRLC-LINKS: REQ-SDK-010
    #[test]
    fn idiv() {
        assert_eq!(idiv_ctrl(Source::Pll1, 2), 0x0900_0804);
    }

    // TRLC-LINKS: REQ-SDK-101
    #[test]
    fn a_crystal_that_runs_is_left_alone() {
        // SAFETY: a register block is cells of integers, all-zero is valid.
        let cgu = unsafe { Box::<pac::cgu::RegisterBlock>::new_zeroed().assume_init() };
        for (before, was_off, after) in [(0b101, true, 0), (0b111, true, 0), (0b100, false, 0b100)]
        {
            wr(cgu.xtal_osc_ctrl(), before);
            assert_eq!(start_crystal(&cgu), was_off);
            assert_eq!(rd(cgu.xtal_osc_ctrl()), after);
        }
    }

    /// Registers in RAM: no status bit ever comes.
    // TRLC-LINKS: REQ-SDK-010, REQ-SDK-101
    #[test]
    fn a_clock_that_does_not_start_is_reported() {
        // SAFETY: register blocks are cells of integers, all-zero is valid.
        let cgu = unsafe { Box::<pac::cgu::RegisterBlock>::new_zeroed().assume_init() };
        // SAFETY: as above.
        let ccu = unsafe { Box::<pac::ccu1::RegisterBlock>::new_zeroed().assume_init() };
        assert_eq!(init_pll1(&cgu), None);
        assert!(!enable_branch(
            ccu.clk_m4_usb0_cfg(),
            ccu.clk_m4_usb0_stat()
        ));
        wr(ccu.clk_m4_usb0_cfg(), 0);
        // SAFETY: RAM standing in for the register block.
        unsafe { ccu.clk_m4_usb0_stat().as_ptr().write(BRANCH_RUN) };
        assert!(enable_branch(ccu.clk_m4_usb0_cfg(), ccu.clk_m4_usb0_stat()));
    }
}
