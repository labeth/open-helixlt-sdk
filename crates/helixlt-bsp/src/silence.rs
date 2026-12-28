// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! How long a DSP has been silent, for the watchdog of a link (docs/link-protocol.md §5).

/// A live DSP sends a new count at least this often: KEEPALIVE of docs/link-protocol.md §7.
const KEEPALIVE_US: u32 = 20_000;

/// Calls after a pause that must find nothing fresh before the pause counts: two damaged frames in a
/// row are no sign of a dead DSP.
const CALLS: u8 = 3;

/// Time without a fresh frame. A gap of up to a keepalive interval between two calls counts at once.
/// After a longer one the host has frames to read first, so it counts in full, but only when [`CALLS`]
/// calls have read the link and found nothing fresh either, the last of them a keepalive interval after
/// the end of the gap: a live DSP has sent a new frame by then, and a dead one is found although every
/// pass of the main loop is slow.
#[derive(Clone, Copy)]
pub(crate) struct Silence {
    called_us: u32,
    silent_us: u32,
    unproven: Option<Gap>,
}

/// Time that the host did not serve the link, and when the first call after it was.
#[derive(Clone, Copy)]
struct Gap {
    length_us: u32,
    ended_us: u32,
    /// Calls since then, that one included.
    calls: u8,
}

impl Silence {
    // TRLC-LINKS: REQ-SDK-024
    pub(crate) const fn from(now_us: u32) -> Self {
        Self {
            called_us: now_us,
            silent_us: 0,
            unproven: None,
        }
    }

    /// The silence as of this call while the link starts: nothing is heard yet, and the start needs
    /// calls of its own, so a gap counts as a keepalive interval at most.
    // TRLC-LINKS: REQ-SDK-024
    pub(crate) fn starting(&mut self, now_us: u32) -> u32 {
        let gap = now_us.wrapping_sub(self.called_us).min(KEEPALIVE_US);
        self.called_us = now_us;
        self.silent_us = self.silent_us.saturating_add(gap);
        self.silent_us
    }

    /// The silence as of this call; `heard`: the last call read a fresh frame.
    // TRLC-LINKS: REQ-SDK-024
    pub(crate) fn at(&mut self, now_us: u32, heard: bool) -> u32 {
        if heard {
            *self = Self::from(self.called_us);
        }
        self.prove();
        let gap = now_us.wrapping_sub(self.called_us);
        self.called_us = now_us;
        if let Some(open) = &mut self.unproven {
            open.length_us = open.length_us.saturating_add(gap);
            open.calls = open.calls.saturating_add(1);
        } else if gap > KEEPALIVE_US {
            self.unproven = Some(Gap {
                length_us: gap,
                ended_us: now_us,
                calls: 1,
            });
        } else {
            self.silent_us = self.silent_us.saturating_add(gap);
        }
        self.silent_us
    }

    /// Counts the gap once enough calls read nothing fresh, the last of them late enough after it.
    // TRLC-LINKS: REQ-SDK-024
    fn prove(&mut self) {
        let Some(open) = self.unproven else { return };
        let late = self.called_us.wrapping_sub(open.ended_us) >= KEEPALIVE_US;
        if late && open.calls >= CALLS {
            self.silent_us = self.silent_us.saturating_add(open.length_us);
            self.unproven = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEAD_US: u32 = 100_000;
    /// A pass of the main loop.
    const PASS_US: u32 = 1_000;

    /// The host's side of a link to a DSP that sends until `dies_us`; its DMA then sends the
    /// frames of its ring for ever, of which `ring` were not read yet.
    struct Host {
        silence: Silence,
        read_to: u32,
        heard: bool,
        ring: u32,
    }

    impl Host {
        /// As `LinkMain::process`: a call judges first and then reads one frame.
        fn gives_up(&mut self, start: u32, t: u32, dies_us: u32) -> bool {
            if self.silence.at(start.wrapping_add(t), self.heard) > DEAD_US {
                return true;
            }
            self.heard = t.min(dies_us) > self.read_to;
            if self.heard {
                self.read_to = t.min(dies_us);
            } else if t > dies_us && self.ring > 0 {
                self.heard = true;
                self.ring -= 1;
            }
            false
        }
    }

    /// A main loop with `calls` calls a pass, that stands still for `pause` before pass `only`, or
    /// before every pass.
    #[derive(Clone, Copy, Debug)]
    struct Loop {
        pause: u32,
        only: Option<u32>,
        calls: u32,
    }

    impl Loop {
        /// The time of the call that gives up a DSP that dies at `dies_us`.
        fn finds(self, dies_us: u32, ring: u32) -> Option<u32> {
            let start = 0_u32.wrapping_sub(300_000); // the clock wraps during the run
            let mut host = Host {
                silence: Silence::from(start),
                read_to: 0,
                heard: false,
                ring,
            };
            let mut t = 0;
            (0..2_000).find_map(|pass| {
                let stands = self.only.is_none_or(|only| only == pass);
                let pause = if stands { self.pause } else { 0 };
                t = pause.wrapping_add(PASS_US).wrapping_add(t);
                (0..self.calls)
                    .any(|_| host.gives_up(start, t, dies_us))
                    .then_some(t)
            })
        }
    }

    const PAUSES: [u32; 3] = [DEAD_US, 240_000, 1_000_000];

    // TRLC-LINKS: REQ-SDK-024
    #[test]
    fn a_pause_of_the_host_is_no_silence_of_the_dsp() {
        let loops = |pause| {
            [(1, Some(50)), (3, Some(50)), (1, None), (3, None)].map(|(calls, only)| Loop {
                pause,
                only,
                calls,
            })
        };
        for main_loop in PAUSES.into_iter().flat_map(loops) {
            assert_eq!(main_loop.finds(u32::MAX, 0), None, "{main_loop:?}");
        }
    }

    /// A pause counts once the host has listened for a keepalive interval after it. A frame sent
    /// during the pause is news when it is read, whenever it was sent.
    // TRLC-LINKS: REQ-SDK-024
    #[test]
    fn a_dsp_that_dies_about_a_pause_is_found_soon_after_it() {
        for pause in PAUSES {
            let main_loop = Loop {
                pause,
                only: Some(50),
                calls: 3,
            };
            let ends = 50_000 + pause + PASS_US;
            let before = main_loop.finds(49_500, 0);
            assert_eq!(before, Some(ends + KEEPALIVE_US), "{pause}");
            let during = main_loop.finds(50_000 + pause / 2, 0);
            assert_eq!(during, Some(ends + DEAD_US + PASS_US), "{pause}");
        }
    }

    /// A DSP that is dead with its interrupts, and a pause before every pass: how long a held tone
    /// stands. `ring` frames are still new once each.
    // TRLC-LINKS: REQ-SDK-024
    #[test]
    fn a_dead_dsp_is_found_although_every_pass_is_slow() {
        for pause in PAUSES {
            // (calls a pass, frames left in the ring, passes after the death)
            for (calls, ring, passes) in [(3, 0, 2), (3, 3, 3), (1, 0, 4), (1, 3, 7)] {
                let only = None;
                let found = Loop { pause, only, calls }.finds(pause + PASS_US, ring);
                let expected = (1 + passes) * (pause + PASS_US);
                assert_eq!(found, Some(expected), "{pause} {calls} {ring}");
            }
        }
    }

    /// Two frames in a row that cannot be read after a pause are no sign of a dead DSP, however slow the
    /// passes of the main loop are; three are.
    // TRLC-LINKS: REQ-SDK-024
    #[test]
    fn two_damaged_frames_after_a_pause_are_forgiven() {
        for pause in PAUSES {
            let mut s = Silence::from(0);
            let quiet = [1, 2, 3].map(|n| s.at(n * (pause + 1), false));
            assert_eq!(quiet, [0; 3], "{pause}");
            let mut dead = s;
            assert_eq!(s.at(4 * (pause + 1), true), 0, "{pause}");
            let counted = dead.at(3 * (pause + 1) + 10, false);
            assert_eq!(counted, 3 * (pause + 1) + 10, "{pause}");
        }
    }

    /// With calls no further apart than a keepalive interval it is plain time.
    // TRLC-LINKS: REQ-SDK-024
    #[test]
    fn close_calls_count_in_full() {
        let mut s = Silence::from(5);
        assert_eq!(s.at(20_005, false), 20_000);
        assert_eq!(s.at(20_006, false), 20_001);
        assert_eq!(s.at(20_007, true), 1);
        assert_eq!(s.at(20_010, false), 4);
    }

    // TRLC-LINKS: REQ-SDK-024
    #[test]
    fn a_pause_during_the_start_counts_as_a_keepalive_interval() {
        let mut s = Silence::from(0);
        assert_eq!(s.starting(1_000_000), KEEPALIVE_US);
        assert_eq!(s.starting(1_000_010), KEEPALIVE_US + 10);
    }
}
