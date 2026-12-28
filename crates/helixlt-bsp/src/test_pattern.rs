// ENGMODEL-OWNER-UNIT: FU-SDK-BSP
//! LCD test pattern in the frame-buffer format of spec 07 §1.3 (RGB555, bit 15 zero).

use crate::board::lcd::{rgb555, HEIGHT, WIDTH};

/// Eight vertical colour bars over the top three quarters, a grey ramp below, and a one-pixel
/// white border, so that geometry, colour order and bit depth can be checked by eye.
// TRLC-LINKS: REQ-SDK-225
pub fn pixel(x: usize, y: usize) -> u16 {
    let first_row_or_column = x == 0 || y == 0;
    let last_row_or_column = x == WIDTH - 1 || y == HEIGHT - 1;
    if first_row_or_column || last_row_or_column {
        return rgb555(255, 255, 255);
    }
    if y < HEIGHT * 3 / 4 {
        const BARS: [(u8, u8, u8); 8] = [
            (255, 255, 255),
            (255, 255, 0),
            (0, 255, 255),
            (0, 255, 0),
            (255, 0, 255),
            (255, 0, 0),
            (0, 0, 255),
            (0, 0, 0),
        ];
        let (r, g, b) = BARS[x * 8 / WIDTH];
        rgb555(r, g, b)
    } else {
        let v = (x * 32 / WIDTH) as u8 * 8;
        rgb555(v, v, v)
    }
}

/// Fill a frame buffer of `WIDTH × HEIGHT` pixels.
// TRLC-LINKS: REQ-SDK-225
pub fn fill(fb: &mut [u16]) {
    assert_eq!(fb.len(), WIDTH * HEIGHT);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            fb[y * WIDTH + x] = pixel(x, y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // TRLC-LINKS: REQ-SDK-225
    #[test]
    fn corners_and_bars() {
        assert_eq!(pixel(0, 0), 0x7FFF);
        assert_eq!(pixel(WIDTH * 5 / 8 + 1, 10), 0x7C00); // red: bits 14..10
        assert_eq!(pixel(WIDTH * 6 / 8 + 1, 10), 0x001F); // blue: bits 4..0
        assert_eq!(pixel(WIDTH * 3 / 8 + 1, 10), 0x03E0); // green
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                assert_eq!(pixel(x, y) & 0x8000, 0);
            }
        }
    }
}
