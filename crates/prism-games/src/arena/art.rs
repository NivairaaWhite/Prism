//! Prism Arena: procedural pixel art (no asset files). Everything is drawn at half resolution and
//! shown at 2x, matching the platformer's look. Enemy N of `arena.balance` is drawn by [`make_enemy_sheet`]`(N)`.
//!
//! The renderer rotates sprites, but the player is still drawn once per aiming direction (16
//! frames): the frame nearest the aim angle looks like smooth rotation and keeps the pixel art crisp.

use prism::prelude::*;

use super::data::{PICKUP_KINDS, PickupKind, builtin_rules};

pub const PLAYER_FRAMES: i32 = 16; // aiming directions
pub const PLAYER_PX: i32 = 16; // frame size in art pixels (shown at 2x)
pub const ENEMY_PX: i32 = 24;
pub const ENEMY_FRAMES: i32 = 4; // 0,1 = walk, 2 = hit flash, 3 = wind-up
pub const PICKUP_PX: i32 = 12;
pub const FLOOR_VARIANTS: usize = 4;

// Enemy frames (the clips in data/arena/arena.clips name the same numbers): 0 and 1 walk, 2 flash, 3 wind-up.
pub const EF_WALK1: i32 = 1;
pub const EF_FLASH: i32 = 2;
pub const EF_WINDUP: i32 = 3;

fn rgb(hex: u32) -> u32 {
    rgba((hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255)
}

/// Multiplies RGB, keeps alpha.
fn scale(c: u32, k: f32) -> u32 {
    let ch = |sh: u32| ((((c >> sh) & 0xFF) as f32 * k) as i32).clamp(0, 255) as u8;
    rgba(ch(24), ch(16), ch(8), (c & 0xFF) as u8)
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |sh: u32| {
        let x = ((a >> sh) & 0xFF) as f32;
        let y = ((b >> sh) & 0xFF) as f32;
        ((x + (y - x) * t) as i32).clamp(0, 255) as u8
    };
    rgba(ch(24), ch(16), ch(8), (a & 0xFF) as u8)
}

/// Alpha-blends a colour over what is already there (used for shadows and glows).
fn blend(im: &mut Image, x: i32, y: i32, c: u32) {
    if x < 0 || y < 0 || x >= im.width || y >= im.height {
        return;
    }
    let a = c & 0xFF;
    if a == 255 {
        im.set_pixel(x, y, c);
        return;
    }
    let d = im.get_pixel(x, y);
    let da = d & 0xFF;
    let oa = a + da * (255 - a) / 255;
    if oa == 0 {
        return;
    }
    let ch = |sh: u32| {
        let s = (c >> sh) & 0xFF;
        let t = (d >> sh) & 0xFF;
        ((s * a + t * da * (255 - a) / 255) / oa) as u8
    };
    im.set_pixel(x, y, rgba(ch(24), ch(16), ch(8), oa as u8));
}

fn disc(im: &mut Image, cx: f32, cy: f32, r: f32, c: u32) {
    for y in (cy - r).floor() as i32..=(cy + r).ceil() as i32 {
        for x in (cx - r).floor() as i32..=(cx + r).ceil() as i32 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            if dx * dx + dy * dy <= r * r {
                blend(im, x, y, c);
            }
        }
    }
}

fn ellipse(im: &mut Image, cx: f32, cy: f32, rx: f32, ry: f32, c: u32) {
    for y in (cy - ry).floor() as i32..=(cy + ry).ceil() as i32 {
        for x in (cx - rx).floor() as i32..=(cx + rx).ceil() as i32 {
            let dx = (x as f32 + 0.5 - cx) / rx;
            let dy = (y as f32 + 0.5 - cy) / ry;
            if dx * dx + dy * dy <= 1.0 {
                blend(im, x, y, c);
            }
        }
    }
}

fn ring(im: &mut Image, cx: f32, cy: f32, r_out: f32, r_in: f32, c: u32) {
    for y in (cy - r_out).floor() as i32..=(cy + r_out).ceil() as i32 {
        for x in (cx - r_out).floor() as i32..=(cx + r_out).ceil() as i32 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d2 = dx * dx + dy * dy;
            if d2 <= r_out * r_out && d2 >= r_in * r_in {
                blend(im, x, y, c);
            }
        }
    }
}

fn thick_line(im: &mut Image, x0: f32, y0: f32, x1: f32, y1: f32, half_w: f32, c: u32) {
    let len = maxf(1.0, ((x1 - x0) * (x1 - x0) + (y1 - y0) * (y1 - y0)).sqrt());
    let mut t = 0.0f32;
    while t <= len {
        let k = t / len;
        disc(im, x0 + (x1 - x0) * k, y0 + (y1 - y0) * k, half_w, c);
        t += 0.4;
    }
}

/// Copies `frame` into slot `f` of the horizontal sheet `sheet`.
fn paste(sheet: &mut Image, frame: &Image, f: i32) {
    for y in 0..frame.height {
        for x in 0..frame.width {
            sheet.set_pixel(f * frame.width + x, y, frame.get_pixel(x, y));
        }
    }
}

// ───────────────────────────── player ─────────────────────────────

pub fn make_player_sheet() -> Image {
    let mut im = Image::new(PLAYER_PX * PLAYER_FRAMES, PLAYER_PX, 0);
    for f in 0..PLAYER_FRAMES {
        let mut fr = Image::new(PLAYER_PX, PLAYER_PX, 0);
        let a = TAU * f as f32 / PLAYER_FRAMES as f32;
        let (dx, dy) = (fm::cos(a), fm::sin(a));
        let (cx, cy) = (8.0, 7.5);
        ellipse(&mut fr, cx, cy + 3.2, 5.6, 2.4, rgba(0, 0, 0, 90)); // shadow
        thick_line(&mut fr, cx + dx * 3.0, cy + dy * 3.0, cx + dx * 7.2, cy + dy * 7.2, 1.25, rgb(0x0B2A40)); // barrel outline
        disc(&mut fr, cx, cy, 5.6, rgb(0x0B3D5C)); // body outline
        disc(&mut fr, cx, cy, 4.6, rgb(0x2EA8FF)); // body
        disc(&mut fr, cx - 1.3, cy - 1.5, 2.2, rgb(0x6CC8FF)); // highlight (light from top-left)
        thick_line(&mut fr, cx + dx * 3.0, cy + dy * 3.0, cx + dx * 7.0, cy + dy * 7.0, 0.8, rgb(0xDDE8F2)); // barrel
        disc(&mut fr, cx + dx * 2.3, cy + dy * 2.3, 1.4, rgb(0xE8FBFF)); // visor
        disc(&mut fr, cx + dx * 2.6, cy + dy * 2.6, 0.7, rgb(0x12304A));
        paste(&mut im, &fr, f);
    }
    im
}

// ───────────────────────────── enemies ─────────────────────────────

pub fn make_enemy_sheet(kind: usize) -> Image {
    let def = builtin_rules().enemies[kind];
    let r = def.radius * 0.5; // art pixels
    let base = rgb(def.color.0);
    let outline = scale(base, 0.38);
    let mut im = Image::new(ENEMY_PX * ENEMY_FRAMES, ENEMY_PX, 0);

    for f in 0..ENEMY_FRAMES {
        let mut fr = Image::new(ENEMY_PX, ENEMY_PX, 0);
        let cx = ENEMY_PX as f32 * 0.5;
        let bob = if f == EF_WALK1 { -0.8 } else { 0.0 };
        let cy = ENEMY_PX as f32 * 0.5 - 1.0 + bob;
        let (flash, windup) = (f == EF_FLASH, f == EF_WINDUP);
        let body = if flash {
            rgb(0xFFFFFF)
        } else if windup {
            mix(base, rgb(0xFFFFFF), 0.55)
        } else {
            base
        };
        let edge = if flash {
            rgb(0xFFFFFF)
        } else if windup {
            rgb(0xFFF6B0)
        } else {
            outline
        };
        let dark = scale(base, 0.6);
        let white = rgb(0xFFFFFF);

        ellipse(&mut fr, cx, ENEMY_PX as f32 * 0.5 - 1.0 + r * 0.62, r * 0.95, r * 0.42, rgba(0, 0, 0, 90)); // ground shadow

        match kind {
            0 => {
                // DRONE: round body, little legs, two eyes
                let l = if f == EF_WALK1 { 1.0 } else { 0.0 };
                for i in 0..4 {
                    let ang = PI * 0.15 + i as f32 * PI * 0.23 + l * 0.15;
                    thick_line(
                        &mut fr,
                        cx + fm::cos(ang) * r * 0.7,
                        cy + fm::sin(ang) * r * 0.8,
                        cx + fm::cos(ang) * (r + 1.8),
                        cy + fm::sin(ang) * (r + 1.5),
                        0.45,
                        edge,
                    );
                }
                disc(&mut fr, cx, cy, r + 0.8, edge);
                disc(&mut fr, cx, cy, r, body);
                disc(&mut fr, cx - r * 0.3, cy - r * 0.35, r * 0.35, if flash { body } else { mix(body, white, 0.35) });
                disc(&mut fr, cx - 1.7, cy + 0.4, 1.1, white);
                disc(&mut fr, cx + 1.7, cy + 0.4, 1.1, white);
                disc(&mut fr, cx - 1.7, cy + 0.8, 0.55, rgb(0x200008));
                disc(&mut fr, cx + 1.7, cy + 0.8, 0.55, rgb(0x200008));
            }
            1 => {
                // BRUTE: heavy armoured body with spikes
                for i in 0..8 {
                    let ang = i as f32 * TAU / 8.0 + PI / 8.0;
                    thick_line(
                        &mut fr,
                        cx + fm::cos(ang) * r * 0.8,
                        cy + fm::sin(ang) * r * 0.8,
                        cx + fm::cos(ang) * (r + 1.8),
                        cy + fm::sin(ang) * (r + 1.8),
                        0.9,
                        edge,
                    );
                }
                disc(&mut fr, cx, cy, r + 0.9, edge);
                disc(&mut fr, cx, cy, r, body);
                ring(&mut fr, cx, cy, r * 0.82, r * 0.62, if flash { body } else { dark }); // armour band
                disc(&mut fr, cx - r * 0.3, cy - r * 0.4, r * 0.28, if flash { body } else { mix(body, white, 0.3) });
                let eye = if flash { edge } else { rgb(0xFFE14D) };
                thick_line(&mut fr, cx - 3.2, cy + 0.2, cx - 1.0, cy + 1.2, 0.55, eye); // angry eyes
                thick_line(&mut fr, cx + 3.2, cy + 0.2, cx + 1.0, cy + 1.2, 0.55, eye);
            }
            2 => {
                // GUNNER: eye + two cannon nubs
                let n = if f == EF_WALK1 { 0.9 } else { 0.0 };
                thick_line(&mut fr, cx - r - 0.5 + n, cy + 0.5, cx - r - 2.2 + n, cy + 0.5, 1.0, edge);
                thick_line(&mut fr, cx + r + 0.5 - n, cy + 0.5, cx + r + 2.2 - n, cy + 0.5, 1.0, edge);
                disc(&mut fr, cx, cy, r + 0.8, edge);
                disc(&mut fr, cx, cy, r, body);
                disc(&mut fr, cx - r * 0.35, cy - r * 0.4, r * 0.3, if flash { body } else { mix(body, white, 0.35) });
                disc(&mut fr, cx, cy + 0.3, 2.3, if flash { edge } else { rgb(0xF4FFF8) });
                disc(&mut fr, cx, cy + 0.6, 1.2, if flash { body } else { rgb(0xFF2030) });
            }
            3 => {
                // SPLITTER: a blob made of cells
                let w = if f == EF_WALK1 { 0.6 } else { -0.2 };
                disc(&mut fr, cx, cy, r + 0.9, edge);
                disc(&mut fr, cx, cy, r, body);
                for i in 0..3 {
                    let ang = i as f32 * TAU / 3.0 + PI / 6.0 + w * 0.3;
                    let (ox, oy) = (cx + fm::cos(ang) * r * 0.5, cy + fm::sin(ang) * r * 0.5 + w * 0.3);
                    disc(&mut fr, ox, oy, r * 0.30, if flash { body } else { mix(body, white, 0.4) });
                    disc(&mut fr, ox, oy, r * 0.12, if flash { edge } else { dark });
                }
            }
            _ => {
                // DASHER: a diamond with a centre eye; spikes flex while walking
                let s = if f == EF_WALK1 { 1.4 } else { 0.6 };
                let rr = r + 1.4;
                for y in 0..ENEMY_PX {
                    for x in 0..ENEMY_PX {
                        let dx = (x as f32 + 0.5 - cx).abs();
                        let dy = (y as f32 + 0.5 - cy).abs();
                        if dx + dy <= rr + 0.8 {
                            blend(&mut fr, x, y, edge);
                        }
                    }
                }
                for y in 0..ENEMY_PX {
                    for x in 0..ENEMY_PX {
                        let dx = (x as f32 + 0.5 - cx).abs();
                        let dy = (y as f32 + 0.5 - cy).abs();
                        if dx + dy <= rr {
                            blend(&mut fr, x, y, body);
                        }
                    }
                }
                thick_line(&mut fr, cx, cy - rr, cx, cy - rr - s, 0.5, edge);
                thick_line(&mut fr, cx, cy + rr, cx, cy + rr + s, 0.5, edge);
                thick_line(&mut fr, cx - rr, cy, cx - rr - s, cy, 0.5, edge);
                thick_line(&mut fr, cx + rr, cy, cx + rr + s, cy, 0.5, edge);
                disc(&mut fr, cx, cy, 2.0, if flash { edge } else { rgb(0x2A2200) });
                let pupil = if windup {
                    rgb(0xFF2030)
                } else if flash {
                    body
                } else {
                    rgb(0xFFF6B0)
                };
                disc(&mut fr, cx, cy, 0.9, pupil);
            }
        }
        paste(&mut im, &fr, f);
    }
    im
}

// ───────────────────────────── projectiles, pickups, markers ─────────────────────────────

pub fn make_bullet(friendly: bool) -> Image {
    let mut im = Image::new(8, 8, 0);
    let c = if friendly { rgb(0x4DD2FF) } else { rgb(0xFF6A3D) };
    disc(&mut im, 4.0, 4.0, 3.9, (c & 0xFFFF_FF00) | 70); // soft outer glow
    disc(&mut im, 4.0, 4.0, 3.0, (c & 0xFFFF_FF00) | 170);
    disc(&mut im, 4.0, 4.0, 2.0, rgb(0xFFFFFF));
    im
}

/// Two frames side by side (the second has a brighter rim) so the `Animator` makes it pulse.
pub fn make_pickup(kind: PickupKind) -> Image {
    let col = rgb(builtin_rules().pickups[kind as usize].color.0);
    let mut im = Image::new(PICKUP_PX * 2, PICKUP_PX, 0);
    for f in 0..2 {
        let mut fr = Image::new(PICKUP_PX, PICKUP_PX, 0);
        let c = PICKUP_PX as f32 * 0.5;
        disc(&mut fr, c, c, 5.9, rgba(10, 14, 24, 235));
        ring(&mut fr, c, c, 5.9, 4.7, if f == 1 { mix(col, rgb(0xFFFFFF), 0.5) } else { col });
        let white = rgb(0xFFFFFF);
        match kind {
            PickupKind::Health => {
                // plus
                for i in 3..=8 {
                    fr.set_pixel(i, 5, col);
                    fr.set_pixel(i, 6, col);
                    fr.set_pixel(5, i, col);
                    fr.set_pixel(6, i, col);
                }
            }
            PickupKind::Rapid => {
                // two chevrons
                for i in 0..3 {
                    fr.set_pixel(3 + i, 3 + i, col);
                    fr.set_pixel(3 + i, 8 - i, col);
                    fr.set_pixel(6 + i, 3 + i, col);
                    fr.set_pixel(6 + i, 8 - i, col);
                }
            }
            PickupKind::Spread => {
                // three rays fanning out from one point
                thick_line(&mut fr, 3.2, 6.0, 8.6, 3.0, 0.45, col);
                thick_line(&mut fr, 3.2, 6.0, 9.0, 6.0, 0.45, col);
                thick_line(&mut fr, 3.2, 6.0, 8.6, 9.0, 0.45, col);
            }
            PickupKind::Nova => {
                // ring with centre dot
                ring(&mut fr, c, c, 3.2, 2.0, col);
                for (x, y) in [(5, 5), (6, 5), (5, 6), (6, 6)] {
                    fr.set_pixel(x, y, white);
                }
            }
        }
        paste(&mut im, &fr, f);
    }
    im
}

/// A red targeting ring; the game pulses its size.
pub fn make_spawn_marker() -> Image {
    let mut im = Image::new(16, 16, 0);
    ring(&mut im, 8.0, 8.0, 7.4, 6.0, rgba(255, 70, 90, 230));
    for i in 0..4 {
        let a = i as f32 * TAU / 4.0;
        thick_line(
            &mut im,
            8.0 + fm::cos(a) * 3.0,
            8.0 + fm::sin(a) * 3.0,
            8.0 + fm::cos(a) * 5.0,
            8.0 + fm::sin(a) * 5.0,
            0.5,
            rgba(255, 120, 130, 230),
        );
    }
    disc(&mut im, 8.0, 8.0, 1.0, rgba(255, 200, 205, 240));
    im
}

// ───────────────────────────── tiles ─────────────────────────────

pub fn make_floor_tile(variant: usize) -> Image {
    let mut im = Image::new(16, 16, 0);
    let mut rng = Rng::new(100 + variant as u64);
    for y in 0..16 {
        for x in 0..16 {
            let k = 1.0 + (rng.next01() - 0.5) * 0.07;
            let c = scale(rgb(if x == 0 || y == 0 { 0x242E4A } else { 0x1B2339 }), k);
            im.set_pixel(x, y, c);
        }
    }
    let mark = rgb(0x26314F);
    match variant {
        1 => {
            // small cross
            for i in 6..=9 {
                im.set_pixel(i, 8, mark);
                im.set_pixel(8, i, mark);
            }
        }
        2 => {
            // hatch
            for i in (3..13).step_by(3) {
                im.set_pixel(i, i, mark);
                im.set_pixel(i + 1, i, mark);
            }
        }
        3 => {
            // dots
            for (x, y) in [(4, 4), (11, 4), (4, 11), (11, 11)] {
                im.set_pixel(x, y, mark);
            }
        }
        _ => {}
    }
    im
}

pub fn make_wall_tile() -> Image {
    let mut im = Image::new(16, 16, 0);
    let mut rng = Rng::new(7);
    for y in 0..16 {
        for x in 0..16 {
            let k = 1.0 + (rng.next01() - 0.5) * 0.06;
            let mut c = rgb(0x3E4764);
            if x == 0 || y == 0 {
                c = rgb(0x6A769A); // lit top/left bevel
            } else if x == 15 || y == 15 {
                c = rgb(0x262C42); // shaded bottom/right
            } else if (3..=12).contains(&x) && (3..=12).contains(&y) {
                c = rgb(0x333B56); // inset panel
            }
            im.set_pixel(x, y, scale(c, k));
        }
    }
    for cy in [2, 13] {
        for cx in [2, 13] {
            im.set_pixel(cx, cy, rgb(0x8D99BD)); // rivets
        }
    }
    im
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sheet_has_the_declared_geometry_and_some_ink() {
        let ink = |im: &Image| im.pixels.as_chunks::<4>().0.iter().filter(|p| p[3] != 0).count();
        let p = make_player_sheet();
        assert_eq!((p.width, p.height), (PLAYER_PX * PLAYER_FRAMES, PLAYER_PX));
        assert!(ink(&p) > 500);
        for t in 0..builtin_rules().enemies.len() {
            let s = make_enemy_sheet(t);
            assert_eq!((s.width, s.height), (ENEMY_PX * ENEMY_FRAMES, ENEMY_PX), "enemy {t}");
            assert!(ink(&s) > 400, "enemy {t}");
        }
        for k in [PickupKind::Health, PickupKind::Rapid, PickupKind::Spread, PickupKind::Nova] {
            let s = make_pickup(k);
            assert_eq!((s.width, s.height), (PICKUP_PX * 2, PICKUP_PX));
            assert!(ink(&s) > 100, "{k:?}");
        }
        assert_eq!(make_bullet(true).width, 8);
        assert!(ink(&make_spawn_marker()) > 20);
        for v in 0..FLOOR_VARIANTS {
            assert!(make_floor_tile(v).pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        }
        assert!(make_wall_tile().pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }

    #[test]
    fn art_is_deterministic() {
        assert_eq!(make_player_sheet().hash(), make_player_sheet().hash());
        assert_eq!(make_floor_tile(2).hash(), make_floor_tile(2).hash());
        assert_ne!(make_floor_tile(0).hash(), make_floor_tile(1).hash());
        assert_ne!(make_enemy_sheet(0).hash(), make_enemy_sheet(1).hash());
    }

    /// The pictures live as PNG files in `data/arena/art`; this file draws them once. They must agree.
    /// To change the art, change a generator, run this test with `PRISM_WRITE_ART=1` and commit the new files.
    #[test]
    fn the_png_files_are_the_art_the_generators_make() {
        let mut made: Vec<(String, Image)> =
            vec![("player".into(), make_player_sheet()), ("wall".into(), make_wall_tile())];
        made.extend((0..FLOOR_VARIANTS).map(|v| (format!("floor{v}"), make_floor_tile(v))));
        made.extend((0..builtin_rules().enemies.len()).map(|t| (format!("enemy{t}"), make_enemy_sheet(t))));
        made.extend((0..PICKUP_KINDS.len()).map(|k| (format!("pickup{k}"), make_pickup(PICKUP_KINDS[k]))));
        made.push(("bullet_player".into(), make_bullet(true)));
        made.push(("bullet_enemy".into(), make_bullet(false)));
        made.push(("marker".into(), make_spawn_marker()));
        for (name, img) in made {
            let file = format!("{}/data/arena/art/{name}.png", env!("CARGO_MANIFEST_DIR"));
            if std::env::var_os("PRISM_WRITE_ART").is_some() {
                std::fs::write(&file, img.encode_png().unwrap()).unwrap();
            }
            let on_disk = Image::decode_png(&std::fs::read(&file).unwrap()).unwrap();
            assert_eq!((on_disk.width, on_disk.height, on_disk.hash()), (img.width, img.height, img.hash()), "{name}");
        }
    }

    #[test]
    fn blend_composites_over_transparent_and_opaque() {
        let mut im = Image::new(2, 1, 0);
        blend(&mut im, 0, 0, rgba(255, 0, 0, 128));
        assert_eq!(im.get_pixel(0, 0), rgba(255, 0, 0, 128));
        im.set_pixel(1, 0, rgba(0, 0, 255, 255));
        blend(&mut im, 1, 0, rgba(255, 0, 0, 128));
        let p = im.get_pixel(1, 0);
        assert_eq!(p & 0xFF, 255);
        assert!(
            (p >> 24) > 100 && (p >> 16 & 0xFF) < 5 && (p >> 8 & 0xFF) > 100,
            "red over blue mixes red and blue: {p:08x}"
        );
        blend(&mut im, -1, 0, rgba(1, 2, 3, 4)); // out of range: ignored
        blend(&mut im, 5, 5, rgba(1, 2, 3, 4));
    }
}
