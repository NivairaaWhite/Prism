//! Grid tilemap: stored as a component (draws at its `z_index` alongside sprites), with a helper
//! that turns solid tiles into a small set of merged static colliders.

use std::collections::BTreeMap;

use crate::camera::Camera2D;
use crate::components::{Collider, RigidBody, Transform};
use crate::ecs::{Entity, World};
use crate::hash::StateHasher;
use crate::renderer::{Renderer, SpriteInstance};
use crate::types::{Color, IRect, Rect, TextureId, Vec2, vec2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileDef {
    /// Fill colour, or tint if a texture is set.
    pub color: Color,
    pub texture: TextureId,
    pub src: IRect,
    pub solid: bool,
    /// Solid from above only; drawn as a thin top strip when untextured.
    pub one_way: bool,
}

impl Default for TileDef {
    fn default() -> Self {
        TileDef { color: Color::WHITE, texture: 0, src: IRect::default(), solid: false, one_way: false }
    }
}

/// A rectangular grid of tile ids (`0` = empty) plus the table of tile types they refer to.
#[derive(Clone, Debug)]
pub struct Tilemap {
    /// World position of the top-left corner.
    pub origin: Vec2,
    /// Draw order among sprites and other tilemaps (default: behind the sprites).
    pub z_index: i32,
    cols: i32,
    rows: i32,
    tile_size: f32,
    tiles: Vec<u16>,
    defs: Vec<TileDef>,
}

impl Default for Tilemap {
    /// An empty 0x0 map.
    fn default() -> Self {
        Tilemap {
            origin: Vec2::ZERO,
            z_index: -10,
            cols: 0,
            rows: 0,
            tile_size: 32.0,
            tiles: Vec::new(),
            defs: Vec::new(),
        }
    }
}

impl Tilemap {
    /// An empty `cols` x `rows` map. Negative sizes count as zero.
    pub fn new(cols: i32, rows: i32, tile_size: f32, origin: Vec2) -> Self {
        let (cols, rows) = (cols.max(0), rows.max(0));
        Tilemap {
            origin,
            z_index: -10,
            cols,
            rows,
            tile_size,
            tiles: vec![0; cols as usize * rows as usize],
            defs: vec![TileDef::default()], // id 0 = empty
        }
    }

    /// Registers a tile type; returns its id (>= 1).
    ///
    /// # Panics
    /// If the map already has 65535 tile types (ids are `u16`).
    pub fn define(&mut self, def: TileDef) -> u16 {
        if self.defs.is_empty() {
            self.defs.push(TileDef::default()); // a `Tilemap::default()` has no id 0 yet
        }
        let id = u16::try_from(self.defs.len()).expect("a tilemap holds at most 65535 tile types");
        self.defs.push(def);
        id
    }

    /// The tile type for `id`; `None` for the empty id 0 and for unknown ids.
    pub fn def(&self, id: u16) -> Option<&TileDef> {
        if id == 0 { None } else { self.defs.get(usize::from(id)) }
    }

    pub fn cols(&self) -> i32 {
        self.cols
    }

    pub fn rows(&self) -> i32 {
        self.rows
    }

    pub fn tile_size(&self) -> f32 {
        self.tile_size
    }

    /// World rectangle covered by the map.
    pub fn bounds(&self) -> Rect {
        Rect::new(self.origin, self.origin + vec2(self.cols as f32 * self.tile_size, self.rows as f32 * self.tile_size))
    }

    #[inline]
    fn index(&self, x: i32, y: i32) -> Option<usize> {
        if x >= 0 && y >= 0 && x < self.cols && y < self.rows {
            Some(y as usize * self.cols as usize + x as usize)
        } else {
            None
        }
    }

    /// The tile id at `(x, y)`; `0` (empty) outside the map.
    pub fn tile(&self, x: i32, y: i32) -> u16 {
        self.index(x, y).map_or(0, |i| self.tiles[i])
    }

    /// Sets a tile; coordinates outside the map are ignored.
    pub fn set(&mut self, x: i32, y: i32, id: u16) {
        if let Some(i) = self.index(x, y) {
            self.tiles[i] = id;
        }
    }

    pub fn is_solid(&self, x: i32, y: i32) -> bool {
        self.def(self.tile(x, y)).is_some_and(|d| d.solid)
    }

    /// World position of the centre of tile `(x, y)`.
    pub fn tile_center(&self, x: i32, y: i32) -> Vec2 {
        self.origin + vec2((x as f32 + 0.5) * self.tile_size, (y as f32 + 0.5) * self.tile_size)
    }

    /// Tile coordinates containing a world point (may be out of range).
    pub fn world_to_tile(&self, p: Vec2) -> (i32, i32) {
        (
            ((p.x - self.origin.x) / self.tile_size).floor() as i32,
            ((p.y - self.origin.y) / self.tile_size).floor() as i32,
        )
    }

    /// Builds a map from text rows (one `char` per tile; short rows are padded with empty tiles).
    /// `legend` maps characters to tile definitions (characters not in the legend are empty). Tile
    /// ids are assigned in ascending character order; a character listed twice keeps its last
    /// definition.
    pub fn from_ascii<S: AsRef<str>>(rows: &[S], tile_size: f32, origin: Vec2, legend: &[(char, TileDef)]) -> Tilemap {
        let width = rows.iter().map(|r| r.as_ref().chars().count()).max().unwrap_or(0);
        let mut tm = Tilemap::new(width as i32, rows.len() as i32, tile_size, origin);

        let sorted: BTreeMap<char, TileDef> = legend.iter().copied().collect();
        let ids: BTreeMap<char, u16> = sorted.into_iter().map(|(ch, def)| (ch, tm.define(def))).collect();

        for (y, row) in rows.iter().enumerate() {
            for (x, ch) in row.as_ref().chars().enumerate() {
                if let Some(&id) = ids.get(&ch) {
                    tm.set(x as i32, y as i32, id);
                }
            }
        }
        tm
    }

    /// Creates static colliders for all solid tiles, merging runs into larger rectangles.
    ///
    /// Maximal horizontal runs per row are found first, then identical runs in consecutive rows
    /// are fused vertically (extending down from a narrow run would carve wide floors into
    /// strips). One-way tiles merge only with one-way tiles. The colliders cover exactly the solid
    /// tiles, never overlap, and are returned in creation order (top to bottom, left to right).
    pub fn build_colliders(&self, world: &mut World, layer: u32, friction: f32) -> Vec<Entity> {
        #[derive(Clone, Copy)]
        struct Run {
            x0: i32,
            x1: i32,
            y0: i32,
            y1: i32,
            one_way: bool,
        }
        // 0 = nothing, 1 = solid, 2 = one-way
        let kind = |x: i32, y: i32| -> u8 {
            match self.def(self.tile(x, y)) {
                Some(d) if d.solid => 1 + u8::from(d.one_way),
                _ => 0,
            }
        };

        let mut runs: Vec<Run> = Vec::new();
        let mut prev_open: Vec<usize> = Vec::new();
        let mut cur_open: Vec<usize> = Vec::new();
        for y in 0..self.rows {
            cur_open.clear();
            let mut x = 0;
            while x < self.cols {
                let k = kind(x, y);
                if k == 0 {
                    x += 1;
                    continue;
                }
                let mut x1 = x;
                while x1 + 1 < self.cols && kind(x1 + 1, y) == k {
                    x1 += 1;
                }
                let one_way = k == 2;
                let above = prev_open
                    .iter()
                    .copied()
                    .find(|&i| runs[i].x0 == x && runs[i].x1 == x1 && runs[i].one_way == one_way);
                match above {
                    Some(i) => {
                        runs[i].y1 = y;
                        cur_open.push(i);
                    }
                    None => {
                        runs.push(Run { x0: x, x1, y0: y, y1: y, one_way });
                        cur_open.push(runs.len() - 1);
                    }
                }
                x = x1 + 1;
            }
            std::mem::swap(&mut prev_open, &mut cur_open);
        }

        let ts = self.tile_size;
        runs.iter()
            .map(|r| {
                let min = self.origin + vec2(r.x0 as f32 * ts, r.y0 as f32 * ts);
                let max = self.origin + vec2((r.x1 + 1) as f32 * ts, (r.y1 + 1) as f32 * ts);
                let e = world.create();
                world.insert(e, Transform::new((min + max) * 0.5));
                world.insert(e, Collider { one_way: r.one_way, layer, ..Collider::boxed((max - min) * 0.5) });
                world.insert(e, RigidBody::fixed(friction));
                e
            })
            .collect()
    }

    /// Draws the visible tiles with one `draw_sprites` call.
    pub fn draw(&self, r: &mut dyn Renderer, cam: &Camera2D) {
        let mut batch = Vec::new();
        self.draw_into(&mut batch, cam);
        if !batch.is_empty() {
            r.draw_sprites(&batch);
        }
    }

    /// Appends this map's visible tiles to a sprite batch (what the engine uses so the world is one
    /// `draw_sprites` call).
    pub fn draw_into(&self, out: &mut Vec<SpriteInstance>, cam: &Camera2D) {
        if self.cols == 0 || self.rows == 0 {
            return;
        }
        let view = cam.visible_rect();
        let ts = self.tile_size;
        let first = |lo: f32, origin: f32| (((lo - origin) / ts).floor() as i32).max(0);
        let (x0, y0) = (first(view.min.x, self.origin.x), first(view.min.y, self.origin.y));
        let x1 = (((view.max.x - self.origin.x) / ts).floor() as i32).min(self.cols - 1);
        let y1 = (((view.max.y - self.origin.y) / ts).floor() as i32).min(self.rows - 1);

        for y in y0..=y1 {
            for x in x0..=x1 {
                let Some(d) = self.def(self.tile(x, y)) else { continue };
                // Edges come from one formula so neighbouring tiles share exact boundaries (no seams).
                let a = cam.world_to_screen(self.origin + vec2(x as f32 * ts, y as f32 * ts));
                let b = cam.world_to_screen(self.origin + vec2((x + 1) as f32 * ts, (y + 1) as f32 * ts));
                let mut s = SpriteInstance { tint: d.color, ..SpriteInstance::default() };
                if d.texture != 0 {
                    s.texture = d.texture;
                    s.src = d.src;
                    s.dst = Rect::new(a, b);
                } else if d.one_way {
                    s.dst = Rect::new(a, vec2(b.x, a.y + (b.y - a.y) * 0.3));
                } else {
                    s.dst = Rect::new(a, b);
                }
                out.push(s);
            }
        }
    }

    /// Feeds the map's simulation-relevant state (geometry, tile ids, which tile types are solid).
    pub fn hash_into(&self, h: &mut StateHasher) {
        h.add_vec2(self.origin);
        h.add_i32(self.cols);
        h.add_i32(self.rows);
        h.add_float(self.tile_size);
        h.add_u16s(&self.tiles);
        for d in &self.defs {
            h.add_u32(u32::from(d.solid) | u32::from(d.one_way) << 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::BlendMode;

    fn solid() -> TileDef {
        TileDef { solid: true, ..TileDef::default() }
    }

    fn one_way() -> TileDef {
        TileDef { solid: true, one_way: true, ..TileDef::default() }
    }

    const ROWS: [&str; 5] = ["..........", "..##......", ".####..=..", "##########", "##########"];

    fn sample() -> Tilemap {
        Tilemap::from_ascii(&ROWS, 16.0, vec2(100.0, 200.0), &[('#', solid()), ('=', one_way())])
    }

    #[test]
    fn colliders_cover_exactly_the_solid_tiles() {
        let tm = sample();
        assert_eq!((tm.cols(), tm.rows()), (10, 5));
        assert!(tm.is_solid(2, 1) && !tm.is_solid(0, 0) && !tm.is_solid(-1, 3) && !tm.is_solid(3, 99));
        assert_eq!(tm.world_to_tile(vec2(100.0 + 16.0 * 3.0 + 1.0, 200.0 + 16.0 * 2.0 + 1.0)), (3, 2));

        let solid_tiles = ROWS.iter().flat_map(|r| r.chars()).filter(|&c| c == '#' || c == '=').count();

        let mut w = World::new();
        let es = tm.build_colliders(&mut w, 1, 0.6);
        assert!(!es.is_empty() && es.len() < solid_tiles); // merged

        let mut area = 0.0_f64;
        let (mut any_one_way, mut all_static, mut overlap) = (false, true, false);
        let mut rects: Vec<Rect> = Vec::new();
        for &e in &es {
            let t = w.get::<Transform>(e).unwrap();
            let c = w.get::<Collider>(e).unwrap();
            any_one_way |= c.one_way;
            all_static &= w.get::<RigidBody>(e).unwrap().body_type == crate::components::BodyType::Static;
            let r = Rect::from_center(t.position, c.half_extents);
            area += f64::from(r.size().x) * f64::from(r.size().y);
            overlap |= rects.iter().any(|o| r.overlaps(o));
            rects.push(r);
        }
        assert!((area - solid_tiles as f64 * 256.0).abs() < 1e-3); // exact coverage...
        assert!(!overlap); // ...without overlap
        assert!(any_one_way && all_static);
        // the two full-width rows merge into a single collider
        assert_eq!(rects.iter().filter(|r| r.size().x > 159.0 && r.size().y > 31.0).count(), 1);
    }

    #[test]
    fn colliders_carry_layer_and_friction_and_use_the_origin() {
        let tm = Tilemap::from_ascii(&["##"], 10.0, vec2(5.0, -5.0), &[('#', solid())]);
        let mut w = World::new();
        let es = tm.build_colliders(&mut w, 4, 0.25);
        assert_eq!(es.len(), 1);
        let e = es[0];
        assert_eq!(w.get::<Transform>(e).unwrap().position, vec2(15.0, 0.0));
        assert_eq!(w.get::<Transform>(e).unwrap().prev_position, vec2(15.0, 0.0));
        let c = w.get::<Collider>(e).unwrap();
        assert_eq!((c.half_extents, c.layer, c.one_way), (vec2(10.0, 5.0), 4, false));
        assert_eq!(w.get::<RigidBody>(e).unwrap().friction, 0.25);
    }

    #[test]
    fn one_way_and_solid_runs_never_merge() {
        let tm = Tilemap::from_ascii(&["#=#", "#=#"], 8.0, Vec2::ZERO, &[('#', solid()), ('=', one_way())]);
        let mut w = World::new();
        let es = tm.build_colliders(&mut w, 1, 0.6);
        assert_eq!(es.len(), 3); // three vertical strips, 2 tiles tall each
        let flags: Vec<bool> = es.iter().map(|&e| w.get::<Collider>(e).unwrap().one_way).collect();
        assert_eq!(flags, [false, true, false]);
        assert!(es.iter().all(|&e| w.get::<Collider>(e).unwrap().half_extents == vec2(4.0, 8.0)));
    }

    #[test]
    fn ids_follow_ascending_character_order() {
        let a = TileDef { color: Color::new(1.0, 0.0, 0.0, 1.0), ..solid() };
        let b = TileDef { color: Color::new(0.0, 1.0, 0.0, 1.0), ..solid() };
        let c = TileDef { color: Color::new(0.0, 0.0, 1.0, 1.0), ..solid() };
        // legend order must not matter
        let tm = Tilemap::from_ascii(&["cab"], 1.0, Vec2::ZERO, &[('c', c), ('a', a), ('b', b)]);
        assert_eq!((tm.tile(0, 0), tm.tile(1, 0), tm.tile(2, 0)), (3, 1, 2));
        assert_eq!(tm.def(1).unwrap().color, a.color);
        assert_eq!(tm.def(3).unwrap().color, c.color);
        assert!(tm.def(0).is_none() && tm.def(4).is_none());
    }

    #[test]
    fn short_rows_are_padded_and_unknown_characters_are_empty() {
        let tm = Tilemap::from_ascii(&["#", "#?#?", ""], 4.0, Vec2::ZERO, &[('#', solid())]);
        assert_eq!((tm.cols(), tm.rows()), (4, 3));
        let ids: Vec<u16> = (0..3).flat_map(|y| (0..4).map(move |x| (x, y))).map(|(x, y)| tm.tile(x, y)).collect();
        assert_eq!(ids, [1, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0]);
        // rows can be Strings or &strs
        let owned: Vec<String> = vec!["#.".into()];
        assert_eq!(Tilemap::from_ascii(&owned, 1.0, Vec2::ZERO, &[('#', solid())]).tile(0, 0), 1);
    }

    #[test]
    fn out_of_range_access_is_harmless() {
        let mut tm = sample();
        let id = tm.define(solid());
        tm.set(-1, 0, id);
        tm.set(0, -1, id);
        tm.set(10, 0, id);
        tm.set(0, 5, id);
        assert_eq!(tm.tile(-1, 0), 0);
        assert_eq!(tm.tile(10, 0), 0);
        assert!(!tm.is_solid(10, 0));
        tm.set(9, 4, id);
        assert_eq!(tm.tile(9, 4), id);
        tm.set(0, 0, 999); // an id with no definition is just empty
        assert!(tm.def(999).is_none() && !tm.is_solid(0, 0));
    }

    #[test]
    fn empty_maps_are_safe() {
        for tm in [Tilemap::default(), Tilemap::new(0, 7, 16.0, Vec2::ZERO), Tilemap::new(-3, -3, 16.0, Vec2::ZERO)] {
            let mut w = World::new();
            assert!(tm.build_colliders(&mut w, 1, 0.6).is_empty());
            let mut out = Vec::new();
            tm.draw_into(&mut out, &Camera2D::default());
            assert!(out.is_empty());
            assert_eq!(tm.tile(0, 0), 0);
        }
        let mut tm = Tilemap::default(); // default map has no id 0 until the first define
        assert_eq!(tm.define(solid()), 1);
        assert!(tm.def(0).is_none() && tm.def(1).is_some());
    }

    #[test]
    fn geometry_helpers() {
        let tm = Tilemap::new(4, 3, 16.0, vec2(10.0, 20.0));
        assert_eq!(tm.bounds(), Rect::new(vec2(10.0, 20.0), vec2(74.0, 68.0)));
        assert_eq!(tm.tile_center(0, 0), vec2(18.0, 28.0));
        assert_eq!(tm.tile_center(3, 2), vec2(66.0, 60.0));
        assert_eq!(tm.world_to_tile(vec2(9.99, 19.99)), (-1, -1));
        assert_eq!(tm.world_to_tile(vec2(10.0, 20.0)), (0, 0));
        assert_eq!(tm.world_to_tile(vec2(73.9, 67.9)), (3, 2));
        assert_eq!(tm.world_to_tile(vec2(74.0, 68.0)), (4, 3));
    }

    #[test]
    fn hash_covers_geometry_tiles_and_solidity() {
        let hash = |tm: &Tilemap| {
            let mut h = StateHasher::new();
            tm.hash_into(&mut h);
            h.value()
        };
        let base = sample();
        assert_eq!(hash(&base), hash(&sample()));
        let mut moved = sample();
        moved.origin.x += 1.0;
        assert_ne!(hash(&base), hash(&moved));
        let mut edited = sample();
        edited.set(0, 0, 1);
        assert_ne!(hash(&base), hash(&edited));
        // z-order is presentation only
        let mut reordered = sample();
        reordered.z_index = 3;
        assert_eq!(hash(&base), hash(&reordered));
        let one_way_as_solid = Tilemap::from_ascii(&ROWS, 16.0, vec2(100.0, 200.0), &[('#', solid()), ('=', solid())]);
        assert_ne!(hash(&base), hash(&one_way_as_solid));
    }

    fn camera(viewport: Vec2, position: Vec2, zoom: f32) -> Camera2D {
        let mut cam = Camera2D::default();
        cam.viewport = viewport;
        cam.position = position;
        cam.zoom = zoom;
        cam
    }

    #[test]
    fn draw_culls_to_the_view_and_shares_edges() {
        let tm = Tilemap::from_ascii(&["####", "####", "####", "####"], 16.0, Vec2::ZERO, &[('#', solid())]);
        // a 20x20 view centred on tile (1,1)'s corner shows the 2x2 tiles around (16,16)
        let out = {
            let mut v = Vec::new();
            tm.draw_into(&mut v, &camera(vec2(20.0, 20.0), vec2(16.0, 16.0), 1.0));
            v
        };
        assert_eq!(out.len(), 4);
        // neighbours use the very same edge value: no seams
        assert_eq!(out[0].dst.max.x, out[1].dst.min.x);
        assert_eq!(out[0].dst.max.y, out[2].dst.min.y);

        let mut all = Vec::new();
        tm.draw_into(&mut all, &camera(vec2(1000.0, 1000.0), Vec2::ZERO, 1.0));
        assert_eq!(all.len(), 16);
        let mut none = Vec::new();
        tm.draw_into(&mut none, &camera(vec2(100.0, 100.0), vec2(5000.0, 0.0), 1.0));
        assert!(none.is_empty());
    }

    #[test]
    fn draw_styles_one_way_strips_and_textures() {
        let defs = [
            ('w', TileDef { color: Color::new(0.5, 0.5, 0.5, 1.0), ..one_way() }),
            ('t', TileDef { texture: 7, src: IRect::new(8, 16, 16, 16), ..solid() }),
            ('f', solid()),
        ];
        let tm = Tilemap::from_ascii(&["wtf"], 10.0, Vec2::ZERO, &defs);
        let mut out = Vec::new();
        tm.draw_into(&mut out, &camera(vec2(64.0, 64.0), vec2(15.0, 5.0), 1.0));
        assert_eq!(out.len(), 3);
        let (strip, tex, flat) = (&out[0], &out[1], &out[2]);
        assert_eq!(strip.texture, 0);
        assert_eq!(strip.tint, Color::new(0.5, 0.5, 0.5, 1.0));
        near_f(strip.dst.max.y - strip.dst.min.y, 3.0); // 30% of the tile height
        assert_eq!(strip.dst.max.x - strip.dst.min.x, 10.0);
        assert_eq!((tex.texture, tex.src), (7, IRect::new(8, 16, 16, 16)));
        assert_eq!(tex.dst.max.y - tex.dst.min.y, 10.0);
        assert_eq!((flat.texture, flat.blend, flat.rotation), (0, BlendMode::Alpha, 0.0));
    }

    fn near_f(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-4, "{a} != {b}");
    }

    #[test]
    fn draw_submits_one_batch_to_the_renderer() {
        use crate::image::Image;
        use crate::input::Input;
        use crate::types::TextureId;

        #[derive(Default)]
        struct Recorder {
            batches: Vec<usize>,
        }
        impl Renderer for Recorder {
            fn name(&self) -> &'static str {
                "recorder"
            }
            fn width(&self) -> i32 {
                64
            }
            fn height(&self) -> i32 {
                64
            }
            fn create_texture(&mut self, _: &Image) -> TextureId {
                1
            }
            fn destroy_texture(&mut self, _: TextureId) {}
            fn update_texture(&mut self, _: TextureId, _: &Image) -> bool {
                false
            }
            fn begin_frame(&mut self, _: Color) {}
            fn end_frame(&mut self) {}
            fn fill_rect(&mut self, _: Rect, _: Color) {}
            fn draw_line(&mut self, _: Vec2, _: Vec2, _: Color) {}
            fn fill_circle(&mut self, _: Vec2, _: f32, _: Color) {}
            fn draw_texture(&mut self, _: TextureId, _: IRect, _: Rect, _: Color, _: bool, _: bool) {}
            fn draw_sprites(&mut self, sprites: &[SpriteInstance]) {
                self.batches.push(sprites.len());
            }
            fn capture(&mut self) -> Option<Image> {
                None
            }
            fn poll_events(&mut self, _: &mut Input) -> bool {
                true
            }
            fn font_texture(&self) -> TextureId {
                0
            }
            fn set_font_texture(&mut self, _: TextureId) {}
        }

        let tm = sample();
        let mut r = Recorder::default();
        tm.draw(&mut r, &camera(vec2(2000.0, 2000.0), vec2(100.0, 200.0), 1.0));
        assert_eq!(r.batches.len(), 1);
        assert_eq!(r.batches[0], 2 + 4 + 1 + 10 + 10); // every solid tile; empty tiles are skipped
        tm.draw(&mut r, &camera(vec2(10.0, 10.0), vec2(9000.0, 9000.0), 1.0));
        assert_eq!(r.batches.len(), 1); // nothing visible: no call at all
    }
}
