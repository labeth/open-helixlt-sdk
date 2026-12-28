// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! Host-read switches (spec 02 §8.6, spec 10 §3.4): a 3-bit multiplexer select (GPIO7[23],
//! GPIO2[0], GPIO7[22]), two active-low sense lines (GPIO4[0]: switch i, GPIO6[0]: switch
//! i + 6, for select i = 0..5) and the toe switch (GPIO6[2]), 1 µs settling after each select.
use super::gpio;
use crate::controls::SwitchTracker;
use crate::panel_link::{InputEvent, SwitchValue};
use crate::pins;
use lpc43xx_hal::timer::MicroTimer;

/// First event index of the host-read switches (spec 06 §7).
pub const FIRST_INDEX: u8 = crate::board::controls::HOST_FOOTSWITCH_FIRST;

pub struct HostSwitches {
    pub tracker: SwitchTracker<13>,
}

impl Default for HostSwitches {
    // TRLC-LINKS: REQ-SDK-208
    fn default() -> Self {
        Self::new()
    }
}

impl HostSwitches {
    // TRLC-LINKS: REQ-SDK-208
    pub const fn new() -> Self {
        Self {
            tracker: SwitchTracker::new(),
        }
    }

    /// Raw scan: bit i = switch 32 + i pressed (bits 0–11 footswitches, bit 12 toe).
    // TRLC-LINKS: REQ-SDK-208
    pub fn scan(timer: &MicroTimer) -> u16 {
        let sel = [
            gpio(&pins::SW_SEL0),
            gpio(&pins::SW_SEL1),
            gpio(&pins::SW_SEL2),
        ];
        let (a, b) = (gpio(&pins::SW_SENSE_A), gpio(&pins::SW_SENSE_B));
        let mut levels = [(true, true); 6];
        for (i, l) in levels.iter_mut().enumerate() {
            for (k, p) in sel.iter().enumerate() {
                p.write(i & (1 << k) != 0);
            }
            timer.wait_us(crate::board::controls::MUX_SETTLE_US);
            *l = (a.read(), b.read());
        }
        decode(&levels, gpio(&pins::SW_TOE).read())
    }

    /// Scan and turn changes into events (call every 10 ms, spec 06 §4.2 timing).
    // TRLC-LINKS: REQ-SDK-207, REQ-SDK-208
    pub fn poll(&mut self, timer: &MicroTimer, mut emit: impl FnMut(InputEvent)) {
        let now = Self::scan(timer) as u32;
        self.tracker.sample(now, |i, value: SwitchValue| {
            emit(InputEvent::Switch {
                index: FIRST_INDEX + i,
                value,
            })
        });
    }
}

/// Pressed-switch bits from the sense levels (spec 10 §3.4, spec 02 §8.6): `levels[i]` = (A, B)
/// read with select = i; all lines active low. Bit i = A low at select i, bit i + 6 = B low,
/// bit 12 = toe low.
// TRLC-LINKS: REQ-SDK-208
pub fn decode(levels: &[(bool, bool); 6], toe: bool) -> u16 {
    let mut bits = 0u16;
    for (i, &(a, b)) in levels.iter().enumerate() {
        if !a {
            bits |= 1 << i;
        }
        if !b {
            bits |= 1 << (i + 6);
        }
    }
    if !toe {
        bits |= 1 << 12;
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pins::{sfs, Dir};

    // TRLC-LINKS: REQ-SDK-208
    #[test]
    fn decode_follows_spec_10() {
        // Idle: every line high (pulled up) = nothing pressed.
        assert_eq!(decode(&[(true, true); 6], true), 0);
        for i in 0..6 {
            let mut l = [(true, true); 6];
            l[i].0 = false;
            assert_eq!(decode(&l, true), 1 << i, "A at select {i}");
            let mut l = [(true, true); 6];
            l[i].1 = false;
            assert_eq!(decode(&l, true), 1 << (i + 6), "B at select {i}");
        }
        assert_eq!(decode(&[(true, true); 6], false), 1 << 12);
        assert_eq!(decode(&[(false, false); 6], false), 0x1FFF);
    }

    // TRLC-LINKS: REQ-SDK-020, REQ-SDK-208
    #[test]
    fn sense_lines_pulled_up() {
        // UM10503 SFS: EPUN = 0 enables the pull-up, EPD = 0 no pull-down, EZI = input buffer.
        // An open switch must read high on the board itself, whatever an undriven input does.
        for p in [pins::SW_SENSE_A, pins::SW_SENSE_B, pins::SW_TOE] {
            assert_eq!(p.dir, Dir::In, "{}", p.name);
            assert_eq!(p.scu & sfs::EPUN, 0, "{}: pull-up", p.name);
            assert_eq!(p.scu & sfs::EPD, 0, "{}: no pull-down", p.name);
            assert_ne!(p.scu & sfs::EZI, 0, "{}: input buffer", p.name);
        }
        let g = |p: pins::PinAssign| p.gpio.map(|g| (g.port, g.bit));
        for (p, port_bit) in [
            (pins::SW_SENSE_A, (4, 0)),
            (pins::SW_SENSE_B, (6, 0)),
            (pins::SW_TOE, (6, 2)),
            (pins::SW_SEL0, (7, 23)),
            (pins::SW_SEL1, (2, 0)),
            (pins::SW_SEL2, (7, 22)),
        ] {
            assert_eq!(g(p), Some(port_bit), "{}", p.name);
        }
    }
}
