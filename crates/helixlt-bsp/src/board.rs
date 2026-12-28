// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Board constants: clocks, UART divisors, LCD timing, memory map, peripheral use, control
//! numbering. Each value cites its spec section.

/// Crystal (spec 02 §3, UNVERIFIED).
pub const XTAL_HZ: u32 = 12_000_000;
/// PLL1 / CPU / AHB / APB / SSP / UART / SDIO / LCD base clocks (spec 02 §3).
pub const PLL1_HZ: u32 = 204_000_000;
/// SPIFI base clock (spec 02 §3).
pub const SPIFI_HZ: u32 = 102_000_000;
/// PLL1_CTRL for 204 MHz direct, and the intermediate step (spec 02 §3).
pub const PLL1_CTRL_204: u32 = 0x0610_08C0;
pub const PLL1_CTRL_102_STEP: u32 = 0x0610_0800;
/// SysTick reload for a 10 µs tick at 204 MHz (spec 02 §3).
pub const SYSTICK_RELOAD_10US: u32 = 0x7F7;
/// BASE_LCD_CLK value (spec 07 §1.1).
pub const BASE_LCD_CLK: u32 = 0x0900_0000;

/// UART divisor triple (spec 02 §7.1): (DLM, DLL, FDR).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UartDiv {
    pub baud: u32,
    pub dlm: u8,
    pub dll: u8,
    pub fdr: u8,
}

impl UartDiv {
    /// Achieved baud at `pclk` (UM10503 ch. 39, FDR: PCLK / (16 · DL · (1 + DIVADD/MUL))).
    // TRLC-LINKS: REQ-SDK-020
    pub fn achieved(&self, pclk: u32) -> f64 {
        let dl = (self.dlm as u32) << 8 | self.dll as u32;
        let mul = (self.fdr >> 4) as f64;
        let add = (self.fdr & 0xF) as f64;
        pclk as f64 / (16.0 * dl as f64 * (1.0 + add / mul))
    }
}

/// UART divisors at 204 MHz (spec 02 §7.1).
pub mod uart {
    use super::UartDiv;
    pub const USART0_PANEL: UartDiv = UartDiv {
        baud: 250_000,
        dlm: 0,
        dll: 51,
        fdr: 0x10,
    };
    pub const USART0_PANEL_ISP: UartDiv = UartDiv {
        baud: 57_600,
        dlm: 0,
        dll: 161,
        fdr: 0x83,
    };
    pub const UART1_MIDI: UartDiv = UartDiv {
        baud: 31_250,
        dlm: 1,
        dll: 152,
        fdr: 0x10,
    };
    pub const USART2_CONSOLE: UartDiv = UartDiv {
        baud: 115_200,
        dlm: 0,
        dll: 83,
        fdr: 0x31,
    };
    pub const USART3_LINK: UartDiv = UartDiv {
        baud: 230_400,
        dlm: 0,
        dll: 31,
        fdr: 0xEB,
    };
}

/// LCD controller values (spec 07 §1.2).
pub mod lcd {
    pub const WIDTH: usize = 800;
    pub const HEIGHT: usize = 480;
    pub const BYTES_PER_PIXEL: usize = 2;
    pub const FRAME_BYTES: usize = WIDTH * HEIGHT * BYTES_PER_PIXEL;
    pub const TIMH: u32 = 0x5727_2FC4;
    pub const TIMV: u32 = 0x0000_09DF;
    pub const POL: u32 = 0x031F_1805;
    pub const LE: u32 = 0;
    /// CTRL format bits before enabling (spec 07 §1.2 start-up).
    pub const CTRL_FORMAT: u32 = 0x0001_0128;
    pub const CTRL_LCDEN: u32 = 1 << 0;
    pub const CTRL_LCDPWR: u32 = 1 << 11;
    pub const CTRL_FULL: u32 = 0x0001_0929;
    pub const INTMSK_LNBU: u32 = 0x04;
    /// Wait between LcdEn and LcdPwr, ms.
    pub const POWER_ON_DELAY_MS: u32 = 100;
    /// Pixel: bit 15 unused, 14..10 R, 9..5 G, 4..0 B (spec 07 §1.3).
    // TRLC-LINKS: REQ-SDK-020, REQ-SDK-225
    pub const fn rgb555(r: u8, g: u8, b: u8) -> u16 {
        (((r as u16) >> 3) << 10) | (((g as u16) >> 3) << 5) | ((b as u16) >> 3)
    }
}

/// Memory map (spec 02 §2).
pub mod mem {
    pub const LOCAL_SRAM1: u32 = 0x1000_0000;
    pub const LOCAL_SRAM1_SIZE: u32 = 128 * 1024;
    pub const LOCAL_SRAM2: u32 = 0x1008_0000;
    pub const LOCAL_SRAM2_SIZE: u32 = 72 * 1024;
    /// Loader state at the start of local SRAM bank 2 (spec 02 §2, UNVERIFIED whether reusable).
    pub const LOADER_STATE_BYTES: u32 = 0x280;
    pub const AHB_SRAM: u32 = 0x2000_0000;
    pub const AHB_SRAM_SIZE: u32 = 64 * 1024;
    pub const SDRAM: u32 = 0x2800_0000;
    /// Minimum SDRAM size (spec 02 §2, UNVERIFIED).
    pub const SDRAM_MIN_SIZE: u32 = 8 * 1024 * 1024;
    /// M0 initial SP of the reference layout (spec 02 §5); our templates choose their own.
    pub const M0_IMAGE: u32 = AHB_SRAM;
}

/// Host-firmware image format (spec 02 §4.1).
pub mod image {
    pub const MAGIC: u32 = 0x230B_0C5E;
    pub const HEADER_FORMAT: u32 = 2;
    pub const HEADER_LEN: u32 = 0x34;
    pub const SECTION_HEADER_LEN: u32 = 12;
}

/// Panel firmware image header (spec 06 §2.1).
pub mod panel_image {
    pub const MAGIC: u32 = 0x3132_3334;
    pub const HEADER_LEN: usize = 0x10;
}

/// Control numbering (spec 06 §4–§7, spec 10 §3.4).
pub mod controls {
    /// Footswitch LED rings, indices 0..=11 (spec 06 §6).
    pub const LEDS: u8 = 12;
    /// Panel GPIO switches 0..=19, touch sensors 20..=31 (spec 06 §5.1).
    pub const PANEL_SWITCHES: u8 = 20;
    pub const TOUCH_FIRST: u8 = 20;
    /// Host-read footswitch contacts 32..=43 and toe switch 44 (spec 06 §7, spec 10 §3.4).
    pub const HOST_FOOTSWITCH_FIRST: u8 = 32;
    pub const HOST_TOE: u8 = 44;
    pub const ENCODERS: u8 = 8;
    /// Hold time in 10 ms samples (spec 06 §4.2).
    pub const HOLD_SAMPLES: u32 = 100;
    /// Settling time after changing the switch mux select lines, µs (spec 02 §8.6).
    pub const MUX_SETTLE_US: u32 = 1;
}

/// DSP boot timing minimums (spec 03 §3.3), µs.
pub mod dsp_timing {
    pub const CS_HIGH_SETTLE_US: u32 = 500;
    pub const RESET_LOW_US: u32 = 10_000;
    pub const RESET_LOW_COLD_US: u32 = 100_000;
    pub const AFTER_RESET_RELEASE_US: u32 = 10_000;
    pub const CS_LOW_SETUP_US: u32 = 2;
    pub const AFTER_KERNEL_US: u32 = 10_000;
    pub const AFTER_STREAM_US: u32 = 50;
    pub const READY_POLL_US: u32 = 100;
    pub const READY_MAX_POLLS: u32 = 10_001;
    /// DSP core flag that drives the ready line (spec 03 §2: FLAG2 or FLAG3, UNVERIFIED).
    /// FLAG3 is the one the maker's firmware drops when it is ready, seen in runs in the simulator,
    /// not measured. templates/dsp uses the same flag.
    pub const READY_FLAG: u8 = 3;
}

/// Panel start-up timing (spec 06 §2.3, §2.4), ms.
pub mod panel_timing {
    pub const RESET_LOW_MS: u32 = 70;
    pub const AFTER_RESET_MS: u32 = 70;
    pub const READ_TIMEOUT_MS: u32 = 50;
    pub const ISP_RESET_MS: u32 = 700;
}

/// GPDMA channel and request assignment for the DSP links (spec 02 §7).
pub mod dma {
    pub const SSP0_RX_CH: u8 = 0;
    pub const SSP1_RX_CH: u8 = 1;
    pub const SSP0_TX_CH: u8 = 2;
    pub const SSP1_TX_CH: u8 = 3;
    pub const SSP0_RX_REQ: u8 = 9;
    pub const SSP0_TX_REQ: u8 = 10;
    pub const SSP1_RX_REQ: u8 = 11;
    pub const SSP1_TX_REQ: u8 = 12;
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-020
    #[test]
    fn uart_errors_as_spec() {
        for (d, err_pct) in [
            (uart::USART0_PANEL, 0.0),
            (uart::USART0_PANEL_ISP, -0.009),
            (uart::UART1_MIDI, 0.0),
            (uart::USART2_CONSOLE, 0.009),
            (uart::USART3_LINK, -0.034),
        ] {
            let e = (d.achieved(PLL1_HZ) / d.baud as f64 - 1.0) * 100.0;
            assert!((e - err_pct).abs() < 0.001, "{:?}: {e}", d);
        }
    }

    // TRLC-LINKS: REQ-SDK-020, REQ-SDK-224
    #[test]
    fn lcd_fields() {
        // TIMH: PPL = 16·(PPL+1) → bits 7..2 = 800/16 − 1 = 49 (UM10503 ch. 28, LCD_TIMH).
        assert_eq!((lcd::TIMH >> 2) & 0x3F, 800 / 16 - 1);
        assert_eq!(lcd::TIMV & 0x3FF, 479);
        assert_eq!(
            lcd::CTRL_FORMAT | lcd::CTRL_LCDEN | lcd::CTRL_LCDPWR,
            lcd::CTRL_FULL
        );
        assert_eq!(lcd::FRAME_BYTES, 0xBB800);
    }
}
