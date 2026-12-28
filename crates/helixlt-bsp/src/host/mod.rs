// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Host-controller board support (feature `host`, Cortex-M4 view).
//!
//! [`Board::take`] puts every board-controlled output into its start state first, chosen by us and
//! not checked on a unit (REQ-SDK-021): both DSP resets driven low (held), DSP chip selects high, I2S transmitter
//! muted, EXT AMP contacts open, display power off, panel held in reset. Nothing is released
//! until the firmware asks: [`Board::release_dsp`], [`crate::host::panel::PanelLink::start`],
//! [`Board::display_power`].
//!
//! The image runs with the clocks the resident loader set (spec 02 §3, §4.2); the board does not
//! reprogram PLL1 or the EMC.

pub mod dsp;
pub mod emmc;
pub mod midi;
pub mod panel;
pub mod pedals;
pub mod switches;
pub mod uart_irq;

use crate::board::{self, uart as uart_div};
use crate::pins::{self, PinAssign};
use lpc43xx_hal::clocks::Clocks;
use lpc43xx_hal::gpio::Pin;
use lpc43xx_hal::pac;
use lpc43xx_hal::uart::{Divisor, Uart};
use lpc43xx_hal::{reg, scu};

/// The GPIO pin of a pin assignment.
// TRLC-LINKS: REQ-SDK-020
pub fn gpio(p: &PinAssign) -> Pin {
    let g = p.gpio.expect("pin has a GPIO");
    Pin::new(g.port, g.bit)
}

/// UART divisor from the board table (spec 02 §7.1).
// TRLC-LINKS: REQ-SDK-020
pub const fn divisor(d: board::UartDiv) -> Divisor {
    Divisor {
        dl: ((d.dlm as u16) << 8) | d.dll as u16,
        fdr: d.fdr,
    }
}

pub use crate::pins::start_level;

/// The board: owns the pins and the console.
pub struct Board {
    pub clocks: Clocks,
    pub console: Uart,
    pub timer: lpc43xx_hal::timer::MicroTimer,
    /// Branch clocks that did not start (0 on a working board).
    pub stopped_clocks: u8,
}

/// Enable the branch clocks of the blocks the board uses; how many did not start.
// TRLC-LINKS: REQ-SDK-226
fn enable_branches() -> u8 {
    // SAFETY: CCU1/CCU2 are the PAC's fixed MMIO blocks (UM10503 memory map); enabling a branch
    // clock is idempotent.
    let ccu1 = unsafe { &*pac::Ccu1::ptr() };
    // SAFETY: as above.
    let ccu2 = unsafe { &*pac::Ccu2::ptr() };
    use lpc43xx_hal::clocks::enable_branch;
    let mut stopped = 0u8;
    let mut en = |on: bool| stopped += u8::from(!on);
    en(enable_branch(
        ccu1.clk_m4_gpio_cfg(),
        ccu1.clk_m4_gpio_stat(),
    ));
    en(enable_branch(ccu1.clk_m4_scu_cfg(), ccu1.clk_m4_scu_stat()));
    en(enable_branch(
        ccu1.clk_m4_timer0_cfg(),
        ccu1.clk_m4_timer0_stat(),
    ));
    en(enable_branch(
        ccu1.clk_m4_usart0_cfg(),
        ccu1.clk_m4_usart0_stat(),
    ));
    en(enable_branch(
        ccu1.clk_m4_usart2_cfg(),
        ccu1.clk_m4_usart2_stat(),
    ));
    en(enable_branch(
        ccu1.clk_m4_ssp0_cfg(),
        ccu1.clk_m4_ssp0_stat(),
    ));
    en(enable_branch(
        ccu1.clk_m4_ssp1_cfg(),
        ccu1.clk_m4_ssp1_stat(),
    ));
    en(enable_branch(ccu1.clk_m4_dma_cfg(), ccu1.clk_m4_dma_stat()));
    en(enable_branch(ccu1.clk_m4_lcd_cfg(), ccu1.clk_m4_lcd_stat()));
    en(enable_branch(
        ccu1.clk_m4_sdio_cfg(),
        ccu1.clk_m4_sdio_stat(),
    ));
    en(enable_branch(
        ccu1.clk_apb1_i2s_cfg(),
        ccu1.clk_apb1_i2s_stat(),
    ));
    en(enable_branch(
        ccu1.clk_apb3_adc0_cfg(),
        ccu1.clk_apb3_adc0_stat(),
    ));
    en(enable_branch(
        ccu1.clk_m4_uart1_cfg(),
        ccu1.clk_m4_uart1_stat(),
    ));
    en(enable_branch(
        ccu2.clk_apb0_uart1_bus_cfg(),
        ccu2.clk_apb0_uart1_stat(),
    ));
    en(enable_branch(
        ccu2.clk_apb0_usart0_cfg(),
        ccu2.clk_apb0_usart0_stat(),
    ));
    en(enable_branch(
        ccu2.clk_apb2_usart2_cfg(),
        ccu2.clk_apb2_usart2_stat(),
    ));
    en(enable_branch(
        ccu2.clk_apb0_ssp0_cfg(),
        ccu2.clk_apb0_ssp0_stat(),
    ));
    en(enable_branch(
        ccu2.clk_apb2_ssp1_cfg(),
        ccu2.clk_apb2_ssp1_stat(),
    ));
    en(enable_branch(ccu2.clk_sdio_cfg(), ccu2.clk_sdio_stat()));
    stopped
}

/// The board's pins (spec 02 §8): outputs at their start level, inputs, then the LCD pins.
// TRLC-LINKS: REQ-SDK-021, REQ-SDK-226
fn configure_pins() {
    // SAFETY: fixed MMIO block.
    let scu_rb = unsafe { &*pac::Scu::ptr() };
    for p in pins::HOST_PINS {
        configure_pin(&mut Chip(scu_rb), p);
    }
    for &(g, lo, hi, v) in pins::LCD_PIN_RANGES {
        for n in lo..=hi {
            scu::configure(scu_rb, scu::Pin::new(g, n), v);
        }
    }
}

/// The steps of a pin's start, so that a test can see their order.
trait PinSteps {
    /// The GPIO becomes an output that starts with this level.
    fn output(&mut self, p: &PinAssign, high: bool);
    fn input(&mut self, p: &PinAssign);
    /// The pad gets the function and the settings of the board table.
    fn function(&mut self, p: &PinAssign);
}

/// The registers of the chip.
struct Chip<'a>(&'a pac::scu::RegisterBlock);

impl PinSteps for Chip<'_> {
    // TRLC-LINKS: REQ-SDK-226
    fn output(&mut self, p: &PinAssign, high: bool) {
        gpio(p).into_output(high);
    }
    // TRLC-LINKS: REQ-SDK-226
    fn input(&mut self, p: &PinAssign) {
        gpio(p).into_input();
    }
    // TRLC-LINKS: REQ-SDK-226
    fn function(&mut self, p: &PinAssign) {
        scu::configure(self.0, scu::Pin::new(p.group, p.pin), p.scu);
    }
}

/// Outputs: set the start level, then direction, then the pin function, so that no pin drives
/// another level in between. A GPIO without a start level becomes an input.
// TRLC-LINKS: REQ-SDK-021, REQ-SDK-226
fn configure_pin(steps: &mut impl PinSteps, p: &PinAssign) {
    match (p.gpio, start_level(p)) {
        (Some(_), Some(level)) => steps.output(p, level),
        (Some(_), None) => steps.input(p),
        (None, _) => {}
    }
    steps.function(p);
}

impl Board {
    /// Bring the board into its start state and start the console (USART2, 115 200 8N1,
    /// spec 02 §7) and a 1 MHz time base (TIMER0). Call once, first thing after reset.
    ///
    /// Takes the ownership tokens of USART2, TIMER0 and I2S0 (`lpc43xx_hal::periph`); panics if
    /// one is already taken (a second call). [`Board::try_take`] returns `None` instead.
    // ENGMODEL-LINKS: SM-SDK-BSP-BOARD, STATE-SDK-BSP-BOARD-SAFE, EVT-SDK-BSP-BOARD-TAKE, TR-SDK-BSP-BOARD-TAKE, SM-SDK-BSP-DSP, STATE-SDK-BSP-DSP-HELD, STATE-SDK-BSP-PANEL-RESET
    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-226
    pub fn take() -> Self {
        Self::try_take().expect("Board::take: USART2, TIMER0 or I2S0 already taken")
    }

    /// [`Board::take`], or `None` if the board's blocks are already owned.
    // ENGMODEL-LINKS: STATE-SDK-BSP-BOARD-POWER-ON
    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-226
    pub fn try_take() -> Option<Self> {
        use lpc43xx_hal::periph;
        crate::keep_own_mark();
        let taken =
            periph::Usart2::is_taken() || periph::Timer0::is_taken() || periph::I2s0::is_taken();
        if taken {
            return None;
        }
        let (con, tim, i2s) = (
            periph::Usart2::take()?,
            periph::Timer0::take()?,
            periph::I2s0::take()?,
        );
        let clocks = Clocks::assume_loader_state();
        let stopped_clocks = enable_branches();
        configure_pins();
        // I2S transmitter muted until released (spec 05 §3.2 set-up keeps MUTE).
        lpc43xx_hal::i2s::I2s::own(i2s).init_spec05();
        // USART2 pins are not mapped in the specs (spec 02 §8.8): the console is configured at
        // register level only.
        let console = Uart::own(con, divisor(uart_div::USART2_CONSOLE));
        let timer = lpc43xx_hal::timer::MicroTimer::own(tim, clocks.m4);
        Some(Board {
            clocks,
            console,
            timer,
            stopped_clocks,
        })
    }

    /// Release DSP `n` (1 or 2) from reset. Use [`dsp::boot`] instead to boot it.
    // TRLC-LINKS: REQ-SDK-021
    pub fn release_dsp(&self, n: u8) {
        let p = if n == 1 {
            &pins::DSP1_RESET_N
        } else {
            &pins::DSP2_RESET_N
        };
        gpio(p).write(true);
    }

    /// Hold DSP `n` in reset.
    // ENGMODEL-LINKS: EVT-SDK-BSP-DSP-HOLD
    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-024
    pub fn hold_dsp(&self, n: u8) {
        let p = if n == 1 {
            &pins::DSP1_RESET_N
        } else {
            &pins::DSP2_RESET_N
        };
        gpio(p).write(false);
    }

    /// Display power: GPIO5[15], 0 = on (spec 07 §1.4, polarity UNVERIFIED).
    // ENGMODEL-LINKS: EVT-SDK-BSP-DISPLAY-ON, TR-SDK-BSP-BOARD-DISPLAY-SAFE, TR-SDK-BSP-BOARD-DISPLAY-EMMC, TR-SDK-BSP-BOARD-DISPLAY-NORMAL, TR-SDK-BSP-BOARD-DISPLAY-UPDATE
    // TRLC-LINKS: REQ-SDK-021, REQ-SDK-224
    pub fn display_power(&self, on: bool) {
        gpio(&pins::LCD_POWER_OFF).write(!on);
    }

    /// Wait `us` microseconds.
    // TRLC-LINKS: REQ-SDK-226
    pub fn wait_us(&self, us: u32) {
        self.timer.wait_us(us);
    }

    /// Start the LCD per spec 07 §1.2 showing frame buffer `fb`, and switch display power on.
    // TRLC-LINKS: REQ-SDK-224
    pub fn start_lcd(&self, fb: u32) -> lpc43xx_hal::lcd::Lcd {
        self.start_lcd_with(lpc43xx_hal::lcd::Lcd::new(), fb)
    }

    /// [`Board::start_lcd`] with the owned controller (`lpc43xx_hal::periph::Lcd::take()`).
    // TRLC-LINKS: REQ-SDK-224
    pub fn start_lcd_owned(&self, p: lpc43xx_hal::periph::Lcd, fb: u32) -> lpc43xx_hal::lcd::Lcd {
        self.start_lcd_with(lpc43xx_hal::lcd::Lcd::own(p), fb)
    }

    // TRLC-LINKS: REQ-SDK-224
    fn start_lcd_with(&self, lcd: lpc43xx_hal::lcd::Lcd, fb: u32) -> lpc43xx_hal::lcd::Lcd {
        use crate::board::lcd as l;
        let s = lpc43xx_hal::lcd::Setup {
            timing: lpc43xx_hal::lcd::Timing {
                timh: l::TIMH,
                timv: l::TIMV,
                pol: l::POL,
                le: l::LE,
                ctrl: l::CTRL_FORMAT,
            },
            fb,
            intmsk: l::INTMSK_LNBU,
        };
        lcd.init(&s, |ms| self.timer.wait_us(ms * 1000));
        self.display_power(true);
        lcd
    }
}

/// Read back the SFS value of a pin (for start-up self-checks).
// TRLC-LINKS: REQ-SDK-226
pub fn sfs(p: &PinAssign) -> u32 {
    // SAFETY: fixed MMIO block, read only.
    let scu_rb = unsafe { &*pac::Scu::ptr() };
    reg::rd(scu_rb.sfs(scu::sfs_index(p.group, p.pin)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum Step {
        Output(bool),
        Input,
        Function,
    }

    impl PinSteps for Vec<(&'static str, Step)> {
        fn output(&mut self, p: &PinAssign, high: bool) {
            self.push((p.name, Step::Output(high)));
        }
        fn input(&mut self, p: &PinAssign) {
            self.push((p.name, Step::Input));
        }
        fn function(&mut self, p: &PinAssign) {
            self.push((p.name, Step::Function));
        }
    }

    /// `lpc43xx_hal::gpio` sets the level before the direction, and has a test of that.
    // TRLC-LINKS: REQ-SDK-226
    #[test]
    fn each_pin_has_its_level_and_direction_before_its_function() {
        for p in pins::HOST_PINS {
            let mut steps = Vec::new();
            configure_pin(&mut steps, p);
            let first = match (p.gpio, start_level(p)) {
                (Some(_), Some(high)) => Some(Step::Output(high)),
                (Some(_), None) => Some(Step::Input),
                (None, _) => None,
            };
            let want: Vec<_> = first.into_iter().chain([Step::Function]).collect();
            let want: Vec<_> = want.into_iter().map(|s| (p.name, s)).collect();
            assert_eq!(steps, want);
        }
    }

    // TRLC-LINKS: REQ-SDK-020, REQ-SDK-211
    #[test]
    fn divisor_from_table() {
        let d = divisor(uart_div::UART1_MIDI);
        assert_eq!((d.dl, d.fdr), (408, 0x10));
    }
}
