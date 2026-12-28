// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Expression pedal sampling on ADC0 (spec 10 §3.1); scaling in [`crate::pedals`].
use crate::pedals::{position, Calibration, Input};
use lpc43xx_hal::adc::Adc;

/// ADC0 clock divider of the board (spec 10 §1: CLKDIV 46).
pub const ADC0_CLKDIV: u8 = 46;

pub struct Pedals {
    adc: Adc,
    pub cal: [Option<Calibration>; 3],
}

impl Pedals {
    /// Needs the ADC0 branch clock (on after `Board::take`).
    // TRLC-LINKS: REQ-SDK-209
    pub fn new() -> Self {
        Self {
            adc: Adc::adc0(ADC0_CLKDIV),
            cal: [None; 3],
        }
    }

    /// [`Pedals::new`] with the owned ADC0 (`lpc43xx_hal::periph::Adc0::take()`).
    // TRLC-LINKS: REQ-SDK-209
    pub fn own(p: lpc43xx_hal::periph::Adc0) -> Self {
        Self {
            adc: Adc::own(p, ADC0_CLKDIV),
            cal: [None; 3],
        }
    }

    /// Raw 10-bit value of one input.
    // TRLC-LINKS: REQ-SDK-209
    pub fn raw(&mut self, input: Input) -> u16 {
        self.adc.read(input.adc_channel())
    }

    /// Positions 0.0–1.0 of [`Input::ALL`], in that order.
    // TRLC-LINKS: REQ-SDK-209
    pub fn positions(&mut self) -> [f32; 3] {
        let mut out = [0.0; 3];
        for (k, input) in Input::ALL.into_iter().enumerate() {
            let r = self.raw(input);
            out[k] = position(input, r, self.cal[k].as_ref());
        }
        out
    }
}

impl Default for Pedals {
    // TRLC-LINKS: REQ-SDK-209
    fn default() -> Self {
        Self::new()
    }
}
