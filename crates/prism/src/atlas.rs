//! Runtime texture atlas: packs many small images into a few large textures so sprites that used
//! to need one texture each share one and the renderer can draw them in a single batch.
//!
//! ```
//! use prism::prelude::*;
//!
//! let mut builder = AtlasBuilder::new(AtlasOptions::default());
//! builder.add("coin", &Image::new(8, 8, rgba(255, 220, 0, 255)));
//! builder.add("gem", &Image::new(12, 10, rgba(0, 200, 255, 255)));
//! let atlas = builder.build(None); // pass `Some(&mut renderer)` to upload the pages
//!
//! let mut sprite = Sprite::default();
//! assert!(atlas.apply(&mut sprite, "coin", false)); // sets texture + source rectangle (+ size)
//! assert_eq!((sprite.size.x, sprite.size.y), (8.0, 8.0));
//! ```
//!
//! Packing is MaxRects (best short side fit) over inputs sorted by size then name, so the layout is
//! a pure function of the inputs: the same images always land in the same places, whatever order
//! they were added in (useful for tests and for reproducible builds). Every image gets a border of
//! `padding` pixels filled by repeating its edge pixels ("extrusion"), so rotated or scaled sprites
//! never pick up a neighbour's colours. A sprite sheet packed into an atlas keeps working when the
//! [`Animator`](crate::animation::Animator)'s `origin_x`/`origin_y` are set to the region's `src.x`/`src.y`.

use std::collections::{BTreeMap, HashSet};

use crate::components::Sprite;
use crate::hash::StateHasher;
use crate::image::Image;
use crate::renderer::Renderer;
use crate::types::{IRect, TextureId, vec2};

/// Smallest and largest page edge an atlas accepts (`max_size` is clamped into this range).
const MAX_SIZE_RANGE: (i32, i32) = (16, 16384);
/// Largest extruded border (`padding` is clamped into `0..=MAX_PADDING`).
const MAX_PADDING: i32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasOptions {
    /// Largest page edge (clamped to 16..=16384); more pages are created when everything does not fit.
    pub max_size: i32,
    /// Extruded border around each image (pixels, clamped to 0..=8).
    pub padding: i32,
    /// Round page sizes up to a square power of two; otherwise pages are cropped to the used area.
    pub power_of_two: bool,
}

impl Default for AtlasOptions {
    fn default() -> Self {
        AtlasOptions { max_size: 2048, padding: 1, power_of_two: true }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AtlasRegion {
    /// Page texture (`0` when the atlas was built without a renderer).
    pub texture: TextureId,
    /// Where the image sits in that page (without padding).
    pub src: IRect,
    pub page: usize,
}

/// The result of [`AtlasBuilder::build`]: packed pages plus the name -> region table.
#[derive(Debug, Default)]
pub struct Atlas {
    // A BTreeMap, not a HashMap: iteration order is part of what `names` and `layout_hash` promise.
    regions: BTreeMap<String, AtlasRegion>,
    pages: Vec<Image>,
    textures: Vec<TextureId>,
}

impl Atlas {
    pub fn find(&self, name: &str) -> Option<&AtlasRegion> {
        self.regions.get(name)
    }

    /// Points a sprite at a region: texture, source rectangle (and size, unless `keep_size`).
    /// `false` (the sprite is untouched) if the name is unknown.
    pub fn apply(&self, sprite: &mut Sprite, name: &str, keep_size: bool) -> bool {
        let Some(r) = self.find(name) else { return false };
        sprite.texture = r.texture;
        sprite.src = r.src;
        if !keep_size {
            sprite.size = vec2(r.src.w as f32, r.src.h as f32);
        }
        true
    }

    pub fn region_count(&self) -> usize {
        self.regions.len()
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// The CPU copy of page `i`. Panics if `i >= page_count()`.
    pub fn page_image(&self, i: usize) -> &Image {
        &self.pages[i]
    }

    /// The texture page `i` was uploaded as (`0` if built without a renderer). Panics if `i >= page_count()`.
    pub fn page_texture(&self, i: usize) -> TextureId {
        self.textures[i]
    }

    /// Every region name, sorted (byte order).
    pub fn names(&self) -> Vec<String> {
        self.regions.keys().cloned().collect()
    }

    /// Hash of the layout (names + positions + page sizes): identical inputs give identical hashes.
    pub fn layout_hash(&self) -> u64 {
        let mut h = StateHasher::new();
        h.add_u64(self.pages.len() as u64);
        for p in &self.pages {
            h.add_i32(p.width);
            h.add_i32(p.height);
        }
        for (name, r) in &self.regions {
            h.add_bytes(name.as_bytes());
            h.add_i32(r.page as i32);
            h.add_i32(r.src.x);
            h.add_i32(r.src.y);
            h.add_i32(r.src.w);
            h.add_i32(r.src.h);
        }
        h.value()
    }
}

/// Collects named images, then packs them with [`build`](Self::build).
#[derive(Debug, Default)]
pub struct AtlasBuilder {
    opt: AtlasOptions,
    items: Vec<(String, Image)>,
    names: HashSet<String>,
}

impl AtlasBuilder {
    pub fn new(opt: AtlasOptions) -> Self {
        let opt = AtlasOptions {
            max_size: opt.max_size.clamp(MAX_SIZE_RANGE.0, MAX_SIZE_RANGE.1),
            padding: opt.padding.clamp(0, MAX_PADDING),
            power_of_two: opt.power_of_two,
        };
        AtlasBuilder { opt, items: Vec::new(), names: HashSet::new() }
    }

    /// `false` (and the image is not added) if it is empty, the name is empty or a duplicate, the
    /// pixel buffer does not match the size, or it can never fit a page.
    pub fn add(&mut self, name: &str, img: &Image) -> bool {
        if img.is_empty() || name.is_empty() {
            return false;
        }
        let (pad, max) = (i64::from(self.opt.padding), i64::from(self.opt.max_size));
        if i64::from(img.width) + 2 * pad > max || i64::from(img.height) + 2 * pad > max {
            return false;
        }
        if img.pixels.len() as u64 != img.width as u64 * img.height as u64 * 4 {
            return false;
        }
        if !self.names.insert(name.to_owned()) {
            return false;
        }
        self.items.push((name.to_owned(), img.clone()));
        true
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// Packs everything and uploads the pages to `renderer` (pass `None` to pack without uploading;
    /// the regions' textures are then `0`).
    pub fn build(&self, mut renderer: Option<&mut dyn Renderer>) -> Atlas {
        let pad = self.opt.padding;
        let max = self.opt.max_size;

        // Deterministic order: largest first, then by name (names are unique, so the order is total).
        let mut order: Vec<usize> = (0..self.items.len()).collect();
        order.sort_by(|&a, &b| {
            let (ia, ib) = (&self.items[a].1, &self.items[b].1);
            let (ma, mb) = (ia.width.max(ia.height), ib.width.max(ib.height));
            mb.cmp(&ma).then(ib.height.cmp(&ia.height)).then_with(|| self.items[a].0.cmp(&self.items[b].0))
        });

        let mut pages: Vec<PackedPage> = Vec::new();
        let mut remaining = order;
        while !remaining.is_empty() {
            // smallest page edge that could plausibly hold everything left, growing until it does (or max)
            let mut area = 0i64;
            let (mut widest, mut tallest) = (0, 0);
            for &i in &remaining {
                let im = &self.items[i].1;
                let (w, h) = (im.width + 2 * pad, im.height + 2 * pad);
                area += i64::from(w) * i64::from(h);
                widest = widest.max(w);
                tallest = tallest.max(h);
            }
            let mut edge = 16;
            while i64::from(edge) * i64::from(edge) < area && edge < max {
                edge <<= 1;
            }
            edge = edge.max(next_pow2(widest)).max(next_pow2(tallest)).min(max);

            let mut placed = Vec::new();
            let mut left = Vec::new();
            loop {
                let mut bin = Bin::new(edge, edge);
                placed.clear();
                left.clear();
                for &i in &remaining {
                    let im = &self.items[i].1;
                    match bin.place(im.width + 2 * pad, im.height + 2 * pad) {
                        Some(r) => placed.push((i, r)),
                        None => left.push(i),
                    }
                }
                if left.is_empty() || edge >= max {
                    break;
                }
                edge = (edge * 2).min(max); // did not fit: try a bigger page before spilling over
            }
            if placed.is_empty() {
                break; // cannot happen (`add` rejects images that never fit); avoids looping forever
            }
            let (mut w, mut h) = (edge, edge);
            if !self.opt.power_of_two {
                // crop to the used area
                w = placed.iter().map(|(_, r)| r.x + r.w).fold(1, i32::max);
                h = placed.iter().map(|(_, r)| r.y + r.h).fold(1, i32::max);
            }
            pages.push((placed, w, h));
            remaining = left;
        }

        let mut atlas = Atlas::default();
        for (pi, (placed, w, h)) in pages.into_iter().enumerate() {
            let mut page = Image::new(w, h, 0);
            for &(item, r) in &placed {
                let src = &self.items[item].1;
                // blit with an extruded border: every padded pixel copies the nearest source pixel
                for y in 0..r.h {
                    let sy = (y - pad).clamp(0, src.height - 1) as usize;
                    for x in 0..r.w {
                        let sx = (x - pad).clamp(0, src.width - 1) as usize;
                        let from = (sy * src.width as usize + sx) * 4;
                        let to = ((r.y + y) as usize * w as usize + (r.x + x) as usize) * 4;
                        page.pixels[to..to + 4].copy_from_slice(&src.pixels[from..from + 4]);
                    }
                }
            }
            let texture = renderer.as_mut().map_or(0, |r| r.create_texture(&page));
            for &(item, r) in &placed {
                let (name, img) = &self.items[item];
                let region =
                    AtlasRegion { texture, src: IRect::new(r.x + pad, r.y + pad, img.width, img.height), page: pi };
                atlas.regions.insert(name.clone(), region);
            }
            atlas.pages.push(page);
            atlas.textures.push(texture);
        }
        atlas
    }
}

/// One packed page: `(item index, padded rectangle)` placements, then the page width and height.
type PackedPage = (Vec<(usize, PackRect)>, i32, i32);

#[derive(Clone, Copy, Debug)]
struct PackRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// MaxRects bin: free rectangles, best-short-side-fit placement.
struct Bin {
    free: Vec<PackRect>,
}

impl Bin {
    fn new(w: i32, h: i32) -> Bin {
        Bin { free: vec![PackRect { x: 0, y: 0, w, h }] }
    }

    fn place(&mut self, w: i32, h: i32) -> Option<PackRect> {
        let (mut best_short, mut best_long) = (1 << 30, 1 << 30);
        let mut best = PackRect { x: 0, y: 0, w: 0, h: 0 };
        let mut found = false;
        for f in &self.free {
            if w > f.w || h > f.h {
                continue;
            }
            let (lw, lh) = (f.w - w, f.h - h);
            let (short_side, long_side) = (lw.min(lh), lw.max(lh));
            // best short side, then best long side, then top-most, then left-most
            if short_side < best_short
                || (short_side == best_short && long_side < best_long)
                || (short_side == best_short
                    && long_side == best_long
                    && (f.y < best.y || (f.y == best.y && f.x < best.x)))
            {
                best = PackRect { x: f.x, y: f.y, w, h };
                best_short = short_side;
                best_long = long_side;
                found = true;
            }
        }
        if !found {
            return None;
        }
        // split every free rectangle that the new one overlaps
        let mut next: Vec<PackRect> = Vec::with_capacity(self.free.len() + 4);
        for &f in &self.free {
            if best.x >= f.x + f.w || best.x + best.w <= f.x || best.y >= f.y + f.h || best.y + best.h <= f.y {
                next.push(f);
                continue;
            }
            if best.x > f.x {
                next.push(PackRect { x: f.x, y: f.y, w: best.x - f.x, h: f.h });
            }
            if best.x + best.w < f.x + f.w {
                next.push(PackRect { x: best.x + best.w, y: f.y, w: f.x + f.w - best.x - best.w, h: f.h });
            }
            if best.y > f.y {
                next.push(PackRect { x: f.x, y: f.y, w: f.w, h: best.y - f.y });
            }
            if best.y + best.h < f.y + f.h {
                next.push(PackRect { x: f.x, y: best.y + best.h, w: f.w, h: f.y + f.h - best.y - best.h });
            }
        }
        // drop rectangles contained in another (of two identical ones, the earlier survives)
        self.free.clear();
        for (i, a) in next.iter().enumerate() {
            let inside = next.iter().enumerate().any(|(j, b)| {
                let contained = a.x >= b.x && a.y >= b.y && a.x + a.w <= b.x + b.w && a.y + a.h <= b.y + b.h;
                i != j && contained && (a.x != b.x || a.y != b.y || a.w != b.w || a.h != b.h || j < i)
            });
            if !inside {
                self.free.push(*a);
            }
        }
        Some(best)
    }
}

fn next_pow2(v: i32) -> i32 {
    let mut p = 1;
    while p < v {
        p <<= 1;
    }
    p
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::animation::Animator;
    use crate::software_renderer::SoftwareRenderer;
    use crate::types::{Color, Rect, Vec2, vec2};

    /// The LCG the C++ tests use, so the same synthetic sizes come out.
    struct AtlasRng(u64);

    impl AtlasRng {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as u32
        }
        fn range(&mut self, a: i32, b: i32) -> i32 {
            a + (self.next() % (b - a + 1) as u32) as i32
        }
    }

    fn coloured(w: i32, h: i32, seed: u32) -> Image {
        let mut im = Image::new(w, h, 0);
        for y in 0..h {
            for x in 0..w {
                let v = seed.wrapping_mul(2_654_435_761).wrapping_add(((x * 31 + y * 17) as u32).wrapping_mul(40503));
                im.set_pixel(x, y, v | 0xFF);
            }
        }
        im
    }

    fn pixels_equal(page: &Image, r: IRect, src: &Image) -> bool {
        r.w == src.width
            && r.h == src.height
            && (0..r.h).all(|y| (0..r.w).all(|x| page.get_pixel(r.x + x, r.y + y) == src.get_pixel(x, y)))
    }

    fn apart(p: IRect, q: IRect) -> bool {
        p.x + p.w <= q.x || q.x + q.w <= p.x || p.y + p.h <= q.y || q.y + q.h <= p.y
    }

    /// Records uploads and draws `draw_texture` with nearest-neighbour sampling into its own frame:
    /// just enough of a renderer to compare drawing through an atlas with drawing the original.
    #[derive(Default)]
    struct MockRenderer {
        textures: Vec<Image>,
        frame: Image,
        font: TextureId,
    }

    impl MockRenderer {
        fn new(w: i32, h: i32) -> Self {
            MockRenderer { frame: Image::new(w, h, 0), ..Default::default() }
        }
    }

    impl Renderer for MockRenderer {
        fn name(&self) -> &'static str {
            "mock"
        }
        fn width(&self) -> i32 {
            self.frame.width
        }
        fn height(&self) -> i32 {
            self.frame.height
        }
        fn create_texture(&mut self, img: &Image) -> TextureId {
            self.textures.push(img.clone());
            self.textures.len() as TextureId
        }
        fn destroy_texture(&mut self, _id: TextureId) {}
        fn update_texture(&mut self, id: TextureId, img: &Image) -> bool {
            match self.textures.get_mut((id as usize).wrapping_sub(1)) {
                Some(t) if !img.is_empty() => {
                    *t = img.clone();
                    true
                }
                _ => false,
            }
        }
        fn begin_frame(&mut self, _clear: Color) {
            self.frame = Image::new(self.frame.width, self.frame.height, 0x0000_00FF);
        }
        fn end_frame(&mut self) {}
        fn fill_rect(&mut self, _r: Rect, _c: Color) {}
        fn draw_line(&mut self, _a: Vec2, _b: Vec2, _c: Color) {}
        fn fill_circle(&mut self, _center: Vec2, _radius: f32, _c: Color) {}
        fn draw_texture(&mut self, tex: TextureId, src: IRect, dst: Rect, _tint: Color, flip_x: bool, flip_y: bool) {
            let t = &self.textures[tex as usize - 1];
            let src = if src.w == 0 { IRect::new(0, 0, t.width, t.height) } else { src };
            let (x0, y0, x1, y1) = (dst.min.x as i32, dst.min.y as i32, dst.max.x as i32, dst.max.y as i32);
            for py in y0..y1 {
                for px in x0..x1 {
                    let mut u = (px - x0) * src.w / (x1 - x0);
                    let mut v = (py - y0) * src.h / (y1 - y0);
                    if flip_x {
                        u = src.w - 1 - u;
                    }
                    if flip_y {
                        v = src.h - 1 - v;
                    }
                    self.frame.set_pixel(px, py, t.get_pixel(src.x + u, src.y + v));
                }
            }
        }
        fn capture(&mut self) -> Option<Image> {
            Some(self.frame.clone())
        }
        fn font_texture(&self) -> TextureId {
            self.font
        }
        fn set_font_texture(&mut self, id: TextureId) {
            self.font = id;
        }
    }

    #[test]
    fn packs_many_images_without_overlap_and_keeps_pixels() {
        let mut g = AtlasRng(1);
        let mut b = AtlasBuilder::new(AtlasOptions::default());
        let mut imgs = Vec::new();
        for i in 0..200 {
            imgs.push(coloured(g.range(3, 60), g.range(3, 60), i));
            assert!(b.add(&format!("img{i}"), &imgs[i as usize]));
        }
        let a = b.build(None);
        assert_eq!(a.region_count(), 200);
        assert!(a.page_count() >= 1);
        // every region lies inside its page, none overlaps another (padding included), pixels are intact
        let mut by_page: Vec<Vec<IRect>> = vec![Vec::new(); a.page_count()];
        for (i, img) in imgs.iter().enumerate() {
            let r = a.find(&format!("img{i}")).expect("region");
            let page = a.page_image(r.page);
            assert!(r.src.x >= 1 && r.src.y >= 1 && r.src.x + r.src.w < page.width && r.src.y + r.src.h < page.height);
            assert!(pixels_equal(page, r.src, img), "img{i}");
            by_page[r.page].push(IRect::new(r.src.x - 1, r.src.y - 1, r.src.w + 2, r.src.h + 2));
        }
        for rects in &by_page {
            for (i, p) in rects.iter().enumerate() {
                for q in &rects[i + 1..] {
                    assert!(apart(*p, *q), "{p:?} overlaps {q:?}");
                }
            }
        }
    }

    #[test]
    fn packing_is_dense() {
        let mut b = AtlasBuilder::new(AtlasOptions::default());
        for i in 0..64 {
            b.add(&format!("t{i}"), &coloured(30, 30, i)); // 64 tiles of 32x32 padded
        }
        let a = b.build(None);
        assert_eq!(a.page_count(), 1);
        assert!(a.page_image(0).width <= 256 && a.page_image(0).height <= 256); // exactly 8x8 tiles of 32
    }

    #[test]
    fn layout_is_deterministic_and_independent_of_insertion_order() {
        let mut g = AtlasRng(5);
        let items: Vec<(String, Image)> =
            (0..80).map(|i| (format!("n{i}"), coloured(g.range(2, 40), g.range(2, 40), i))).collect();
        let (mut a1, mut a2) = (AtlasBuilder::default(), AtlasBuilder::default());
        for (n, im) in &items {
            a1.add(n, im);
        }
        for (n, im) in items.iter().rev() {
            a2.add(n, im);
        }
        let (l1, l2) = (a1.build(None), a2.build(None));
        assert_eq!(l1.layout_hash(), l2.layout_hash());
        assert_eq!(l1.layout_hash(), a1.build(None).layout_hash(), "building twice gives the same layout");
        assert_eq!(l1.page_image(0).hash(), l2.page_image(0).hash());
    }

    #[test]
    fn spills_to_more_pages_when_max_size_is_small() {
        let mut b = AtlasBuilder::new(AtlasOptions { max_size: 64, ..Default::default() });
        for i in 0..20 {
            assert!(b.add(&format!("s{i}"), &coloured(30, 30, i)));
        }
        let a = b.build(None);
        assert!(a.page_count() >= 5); // 4 padded 32x32 tiles fit a 64x64 page
        let pages: BTreeSet<usize> = (0..20).map(|i| a.find(&format!("s{i}")).expect("region").page).collect();
        assert_eq!(pages.len(), a.page_count());
        for p in 0..a.page_count() {
            assert!(a.page_image(p).width <= 64 && a.page_image(p).height <= 64);
        }
    }

    #[test]
    fn rejects_bad_input() {
        let mut b = AtlasBuilder::new(AtlasOptions { max_size: 64, ..Default::default() });
        assert!(!b.add("empty", &Image::default()));
        assert!(!b.add("", &coloured(4, 4, 1)));
        assert!(!b.add("huge", &coloured(80, 8, 1))); // wider than a page
        assert!(!b.add("huge", &coloured(63, 8, 1))); // fits only without the 1-pixel border
        assert!(b.add("fits", &coloured(62, 62, 1)));
        assert!(b.add("ok", &coloured(4, 4, 1)));
        assert!(!b.add("ok", &coloured(5, 5, 2))); // duplicate name
        let torn = Image { width: 4, height: 4, pixels: vec![0; 10] };
        assert!(!b.add("torn", &torn)); // pixel buffer does not match the size
        let negative = Image { width: -4, height: 4, pixels: Vec::new() };
        assert!(!b.add("negative", &negative));
        assert_eq!(b.count(), 2);
        let none = AtlasBuilder::default().build(None);
        assert!(none.region_count() == 0 && none.page_count() == 0);
        assert_eq!(none.names(), Vec::<String>::new());
    }

    #[test]
    fn extrudes_edges_into_the_padding() {
        let mut b = AtlasBuilder::default(); // padding 1
        let mut im = Image::new(2, 2, 0);
        im.set_pixel(0, 0, 0xFF00_00FF);
        im.set_pixel(1, 0, 0x00FF_00FF);
        im.set_pixel(0, 1, 0x0000_FFFF);
        im.set_pixel(1, 1, 0xFFFF_FFFF);
        b.add("q", &im);
        let a = b.build(None);
        let r = a.find("q").expect("region");
        let p = a.page_image(0);
        assert_eq!(p.get_pixel(r.src.x - 1, r.src.y - 1), 0xFF00_00FF); // corner repeats the corner texel
        assert_eq!(p.get_pixel(r.src.x + 2, r.src.y - 1), 0x00FF_00FF);
        assert_eq!(p.get_pixel(r.src.x - 1, r.src.y + 2), 0x0000_FFFF);
        assert_eq!(p.get_pixel(r.src.x + 2, r.src.y + 2), 0xFFFF_FFFF);
        assert_eq!(p.get_pixel(r.src.x - 1, r.src.y), 0xFF00_00FF); // left edge
        assert_eq!(p.get_pixel(r.src.x - 2, r.src.y), 0, "outside the border stays transparent");
    }

    #[test]
    fn padding_zero_and_clamping() {
        // no border: tiles touch
        let mut b = AtlasBuilder::new(AtlasOptions { padding: 0, ..Default::default() });
        for i in 0..4 {
            assert!(b.add(&format!("t{i}"), &coloured(16, 16, i)));
        }
        let a = b.build(None);
        assert_eq!((a.page_count(), a.page_image(0).width), (1, 32));

        // padding above 8 is clamped to 8, below 0 to 0
        let mut b = AtlasBuilder::new(AtlasOptions { padding: 99, max_size: 24, power_of_two: true });
        assert!(!b.add("big", &coloured(9, 2, 1)), "9 + 2*8 > 24");
        assert!(b.add("exact", &coloured(8, 2, 1)), "8 + 2*8 == 24 fits");
        assert!(b.add("small", &coloured(2, 2, 1)), "2 + 2*8 <= 24");
        let a = b.build(None);
        let r = a.find("small").expect("region");
        assert_eq!((r.src.x, r.src.y), (8, 8), "the border is 8, not 99");
        let mut b = AtlasBuilder::new(AtlasOptions { padding: -5, ..Default::default() });
        b.add("n", &coloured(3, 3, 1));
        assert_eq!(b.build(None).find("n").map(|r| (r.src.x, r.src.y)), Some((0, 0)));

        // max_size is clamped into 16..=16384: 1 becomes 16, 99999 becomes 16384
        let mut b = AtlasBuilder::new(AtlasOptions { max_size: 1, padding: 0, power_of_two: true });
        assert!(b.add("fits", &coloured(16, 16, 1)));
        assert!(!b.add("wide", &coloured(17, 1, 1)));
        let mut b = AtlasBuilder::new(AtlasOptions { max_size: 99_999, padding: 0, power_of_two: true });
        assert!(b.add("wide", &coloured(16_384, 1, 1)));
        assert!(!b.add("wider", &coloured(16_385, 1, 1)));
    }

    #[test]
    fn pages_are_cropped_unless_power_of_two() {
        let build = |power_of_two| {
            let mut b = AtlasBuilder::new(AtlasOptions { power_of_two, ..Default::default() });
            b.add("a", &coloured(20, 10, 1));
            b.build(None)
        };
        let (pow2, cropped) = (build(true), build(false));
        assert_eq!((pow2.page_image(0).width, pow2.page_image(0).height), (32, 32));
        assert_eq!((cropped.page_image(0).width, cropped.page_image(0).height), (22, 12));
        let r = cropped.find("a").expect("region");
        assert!(pixels_equal(cropped.page_image(0), r.src, &coloured(20, 10, 1)));
    }

    #[test]
    fn names_are_sorted_by_byte_order() {
        let mut b = AtlasBuilder::default();
        for n in ["b", "é", "a", "B", "a2", "10", "9", "字"] {
            assert!(b.add(n, &coloured(4, 4, 1)));
        }
        let names = b.build(None).names();
        assert_eq!(names, ["10", "9", "B", "a", "a2", "b", "é", "字"]);
    }

    #[test]
    fn upload_creates_one_texture_per_page_in_order() {
        let mut r = MockRenderer::new(8, 8);
        let mut b = AtlasBuilder::new(AtlasOptions { max_size: 64, ..Default::default() });
        for i in 0..10 {
            b.add(&format!("s{i}"), &coloured(30, 30, i));
        }
        let a = b.build(Some(&mut r));
        assert!(a.page_count() >= 3);
        assert_eq!(r.textures.len(), a.page_count(), "one upload per page");
        for (p, uploaded) in r.textures.iter().enumerate() {
            assert_eq!(a.page_texture(p), p as TextureId + 1, "ids come from the renderer, in page order");
            assert_eq!(uploaded, a.page_image(p), "the uploaded pixels are the page");
        }
        for n in a.names() {
            let reg = a.find(&n).expect("region");
            assert_eq!(reg.texture, a.page_texture(reg.page), "{n}");
        }
        // without a renderer nothing is uploaded and every texture id is 0
        let plain = b.build(None);
        assert!((0..plain.page_count()).all(|p| plain.page_texture(p) == 0));
        assert!(plain.names().iter().all(|n| plain.find(n).expect("region").texture == 0));
        assert_eq!(r.textures.len(), a.page_count(), "build(None) leaves the renderer alone");
    }

    #[test]
    fn drawing_matches_drawing_the_original_texture() {
        let mut r = MockRenderer::new(96, 64);
        let mut b = AtlasBuilder::default();
        let (a, c) = (coloured(13, 9, 1), coloured(7, 11, 2));
        b.add("a", &a);
        b.add("c", &c);
        let atlas = b.build(Some(&mut r));
        let (ta, tc) = (r.create_texture(&a), r.create_texture(&c));
        let mut draw = |use_atlas: bool| {
            r.begin_frame(Color::default());
            let mut go = |name: &str, plain: TextureId, dst: Rect, fx: bool| {
                let reg = atlas.find(name).expect("region");
                let white = Color::WHITE;
                if use_atlas {
                    r.draw_texture(reg.texture, reg.src, dst, white, fx, false);
                } else {
                    r.draw_texture(plain, IRect::default(), dst, white, fx, false);
                }
            };
            go("a", ta, Rect::new(vec2(5.0, 5.0), vec2(40.0, 30.0)), false); // scaled
            go("c", tc, Rect::new(vec2(50.0, 10.0), vec2(57.0, 21.0)), true); // 1:1, flipped
            go("a", ta, Rect::new(vec2(60.0, 30.0), vec2(73.0, 39.0)), false); // 1:1
            r.capture().expect("frame").hash()
        };
        let through_atlas = draw(true);
        assert_eq!(through_atlas, draw(false));
        assert_ne!(through_atlas, Image::new(96, 64, 0x0000_00FF).hash(), "something was drawn");
    }

    /// The same check against the real rasteriser.
    #[test]
    fn drawing_through_the_software_renderer_matches_the_original_texture() {
        let mut r = SoftwareRenderer::new(96, 64);
        let mut b = AtlasBuilder::default();
        let (a, c) = (coloured(13, 9, 1), coloured(7, 11, 2));
        b.add("a", &a);
        b.add("c", &c);
        let atlas = b.build(Some(&mut r));
        let (ta, tc) = (r.create_texture(&a), r.create_texture(&c));
        let mut draw = |use_atlas: bool| {
            r.begin_frame(Color::default());
            let mut go = |name: &str, plain: TextureId, dst: Rect, fx: bool| {
                let reg = atlas.find(name).expect("region");
                let white = Color::WHITE;
                if use_atlas {
                    r.draw_texture(reg.texture, reg.src, dst, white, fx, false);
                } else {
                    r.draw_texture(plain, IRect::default(), dst, white, fx, false);
                }
            };
            go("a", ta, Rect::new(vec2(5.0, 5.0), vec2(40.0, 30.0)), false);
            go("c", tc, Rect::new(vec2(50.0, 10.0), vec2(57.0, 21.0)), true);
            go("a", ta, Rect::new(vec2(60.0, 30.0), vec2(73.0, 39.0)), false);
            r.capture().expect("frame").hash()
        };
        assert_eq!(draw(true), draw(false));
    }

    #[test]
    fn apply_sets_sprite_and_animator_origin_offsets_the_grid() {
        let mut b = AtlasBuilder::default();
        b.add("pad", &coloured(20, 20, 3));
        b.add("sheet", &coloured(32, 16, 4)); // 2 frames of 16x16
        let a = b.build(None);
        let mut s = Sprite::default();
        assert!(a.apply(&mut s, "sheet", false));
        assert_eq!((s.size.x, s.size.y), (32.0, 16.0));
        let sheet = a.find("sheet").expect("region").src;
        assert_eq!((s.texture, s.src), (a.page_texture(0), sheet));

        let before = (s.texture, s.src, s.size);
        assert!(!a.apply(&mut s, "missing", false));
        assert_eq!((s.texture, s.src, s.size), before, "an unknown name leaves the sprite alone");

        let mut keep = Sprite { size: vec2(64.0, 64.0), ..Sprite::default() };
        assert!(a.apply(&mut keep, "pad", true));
        assert_eq!((keep.size.x, keep.size.y), (64.0, 64.0), "keep_size leaves the size");
        assert_eq!(keep.src, a.find("pad").expect("region").src);

        let an = Animator {
            columns: 2,
            frame_w: 16,
            frame_h: 16,
            origin_x: sheet.x,
            origin_y: sheet.y,
            frame: 1,
            ..Animator::default()
        };
        assert_eq!(an.source_rect(), IRect::new(sheet.x + 16, sheet.y, 16, 16));
        let plain = Animator { columns: 2, frame: 3, ..Animator::default() }; // default origin keeps the old behaviour
        let f = plain.source_rect();
        assert_eq!((f.x, f.y), (16, 16));
    }
}
