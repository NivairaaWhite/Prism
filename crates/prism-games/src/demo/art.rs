//! Procedural art for the platformer: every texture is drawn in code, so the demo needs no assets.

use prism::prelude::*;

/// Adds `d` to each RGB channel of the `0xRRGGBBAA` colour `c` (clamped).
fn shade(c: u32, d: i32) -> u32 {
    let ch = |shift: u32| ((c >> shift) & 0xFF) as i32;
    let ok = |shift: u32| (ch(shift) + d).clamp(0, 255) as u8;
    rgba(ok(24), ok(16), ok(8), (c & 0xFF) as u8)
}

pub fn stone_tile() -> Image {
    let base = rgba(0x6B, 0x72, 0x80, 255);
    let mut im = Image::new(16, 16, base);
    let mut rng = Rng::new(11);
    for y in 0..16 {
        for x in 0..16 {
            im.set_pixel(x, y, shade(base, rng.range_int(-7, 7)));
        }
    }
    for x in 0..16 {
        im.set_pixel(x, 0, rgba(0x8A, 0x92, 0xA3, 255));
        im.set_pixel(x, 7, rgba(0x4B, 0x51, 0x5E, 255));
        im.set_pixel(x, 15, rgba(0x4B, 0x51, 0x5E, 255));
    }
    for y in 1..7 {
        im.set_pixel(0, y, rgba(0x4B, 0x51, 0x5E, 255));
    }
    for y in 8..15 {
        im.set_pixel(8, y, rgba(0x4B, 0x51, 0x5E, 255));
    }
    im
}

pub fn dirt_tile() -> Image {
    let mut im = Image::new(16, 16, 0);
    let mut rng = Rng::new(23);
    for y in 0..16 {
        for x in 0..16 {
            im.set_pixel(x, y, shade(rgba(0x6A, 0x45, 0x2C, 255), rng.range_int(-9, 9)));
        }
    }
    for _ in 0..9 {
        let x = rng.range_int(0, 14);
        let y = rng.range_int(0, 14);
        im.fill_rect(x, y, 2, 2, rgba(0x4F, 0x31, 0x1E, 255));
    }
    im
}

pub fn grass_tile() -> Image {
    let mut im = dirt_tile();
    let mut rng = Rng::new(5);
    for x in 0..16 {
        let depth = 3 + rng.range_int(0, 2);
        for y in 0..depth {
            let d = if y == 0 { 22 } else { -y * 14 + rng.range_int(-6, 6) };
            im.set_pixel(x, y, shade(rgba(0x4C, 0xB0, 0x4A, 255), d));
        }
        im.set_pixel(x, depth, rgba(0x2F, 0x6B, 0x2E, 255));
    }
    im
}

/// Only the top 5 rows are opaque: a thin one-way platform.
pub fn plank_tile() -> Image {
    let mut im = Image::new(16, 16, 0);
    for y in 0..5 {
        for x in 0..16 {
            let mut c = rgba(0xB0, 0x76, 0x3F, 255);
            if y == 0 {
                c = rgba(0xD2, 0x98, 0x5C, 255);
            }
            if y == 4 {
                c = rgba(0x7A, 0x4B, 0x28, 255);
            }
            if x == 0 || x == 8 {
                c = rgba(0x7A, 0x4B, 0x28, 255);
            }
            im.set_pixel(x, y, c);
        }
    }
    im.set_pixel(3, 2, rgba(0x55, 0x33, 0x1B, 255));
    im.set_pixel(12, 2, rgba(0x55, 0x33, 0x1B, 255));
    im
}

pub fn crate_texture() -> Image {
    let mut im = Image::new(16, 16, rgba(0xC9, 0x8F, 0x4E, 255));
    for i in 0..16 {
        im.set_pixel(i, i, rgba(0x8A, 0x5A, 0x2B, 255));
        im.set_pixel(15 - i, i, rgba(0x8A, 0x5A, 0x2B, 255));
    }
    let edge = rgba(0x6B, 0x42, 0x1F, 255);
    for i in 0..16 {
        for t in 0..2 {
            im.set_pixel(i, t, edge);
            im.set_pixel(i, 15 - t, edge);
            im.set_pixel(t, i, edge);
            im.set_pixel(15 - t, i, edge);
        }
    }
    im
}

pub fn ball_texture() -> Image {
    const N: i32 = 24;
    let mut im = Image::new(N, N, 0);
    let c = (N - 1) as f32 * 0.5;
    let r = N as f32 * 0.5 - 0.5;
    for y in 0..N {
        for x in 0..N {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            let d = (dx * dx + dy * dy).sqrt();
            if d > r {
                continue;
            }
            let light = 1.0 - clampf((dx * 0.5 + dy * 0.7) / r * 0.5 + 0.5, 0.0, 1.0); // light from the top left
            let v = lerpf(-45.0, 55.0, light) as i32;
            let px = if d > r - 1.5 { rgba(0x8E, 0x1F, 0x2B, 255) } else { shade(rgba(0xE0, 0x45, 0x4F, 255), v) };
            im.set_pixel(x, y, px);
        }
    }
    im
}

/// 6 frames, 12x12: a coin turning around its vertical axis.
pub fn coin_sheet() -> Image {
    let mut im = Image::new(72, 12, 0);
    const RX_OF: [f32; 6] = [5.5, 4.6, 3.0, 1.0, 3.0, 4.6];
    for (f, &rx) in RX_OF.iter().enumerate() {
        for y in 0..12 {
            for x in 0..12 {
                let dx = (x as f32 - 5.5) / maxf(rx, 0.6);
                let dy = (y as f32 - 5.5) / 5.5;
                let d = dx * dx + dy * dy;
                if d > 1.0 {
                    continue;
                }
                let mut c = if d > 0.66 { rgba(0xC4, 0x8A, 0x10, 255) } else { rgba(0xFF, 0xD2, 0x3F, 255) };
                if dx < -0.3 && dy < -0.2 && d < 0.5 {
                    c = rgba(0xFF, 0xF0, 0x9A, 255);
                }
                im.set_pixel(f as i32 * 12 + x, y, c);
            }
        }
    }
    im
}

/// Player sprite sheet: 8 frames of 14x22 -> idle(0,1) run(2..5) jump(6) fall(7).
pub fn player_sheet() -> Image {
    let skin = rgba(0xF1, 0xC2, 0x7D, 255);
    let shirt = rgba(0x2E, 0xA8, 0xFF, 255);
    let shirt_d = rgba(0x1D, 0x7F, 0xCC, 255);
    let pants = rgba(0x2C, 0x3E, 0x70, 255);
    let shoes = rgba(0x1B, 0x1B, 0x2F, 255);
    let hair = rgba(0x3B, 0x2A, 0x20, 255);
    let mut im = Image::new(14 * 8, 22, 0);
    for f in 0..8 {
        let ox = f * 14;
        let bob = i32::from(f == 1);
        let (mut la, mut lb, mut ya, mut yb, mut arm_l, mut arm_r) = (3, 8, 16, 16, 0, 0);
        if (2..=5).contains(&f) {
            // run cycle
            let p = f - 2;
            la = [1, 4, 6, 4][p as usize];
            lb = [8, 6, 3, 6][p as usize];
            ya = if p == 1 { 15 } else { 16 };
            yb = if p == 3 { 15 } else { 16 };
            arm_l = if p == 0 || p == 3 { 2 } else { -2 };
            arm_r = -arm_l;
        } else if f == 6 {
            // jump: tucked legs, arms up
            (la, lb, ya, yb, arm_l, arm_r) = (2, 8, 15, 14, -4, -4);
        } else if f == 7 {
            // fall: legs apart, arms out
            (la, lb, ya, yb, arm_l, arm_r) = (1, 10, 16, 16, -1, -1);
        }
        let mut rect = |x: i32, y: i32, w: i32, h: i32, c: u32| im.fill_rect(ox + x, y, w, h, c);
        rect(la, ya + bob, 3, 5, pants);
        rect(la, ya + 5 + bob, 4, 1, shoes);
        rect(lb, yb + bob, 3, 5, pants);
        rect(lb, yb + 5 + bob, 4, 1, shoes);
        rect(3, 8 + bob, 8, 8, shirt);
        rect(3, 15 + bob, 8, 1, shirt_d);
        rect(1, 9 + bob + arm_l, 2, 5, shirt_d);
        rect(11, 9 + bob + arm_r, 2, 5, shirt_d);
        rect(3, 1 + bob, 8, 7, skin);
        rect(3, 1 + bob, 8, 2, hair);
        rect(2, 1 + bob, 1, 5, hair);
        rect(8, 4 + bob, 2, 2, rgba(0x20, 0x20, 0x30, 255)); // eye (facing right)
    }
    im
}
