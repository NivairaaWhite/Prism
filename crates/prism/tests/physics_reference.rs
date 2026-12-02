//! Bit-for-bit comparison of `prism::physics` and `prism::tilemap` with the original C++ engine.
//!
//! `data/physics_reference.txt` holds a *script* (scenes: bodies, steps, raycasts, tilemaps) and the
//! *transcript* the C++ engine printed when it ran that script. This test runs the same script
//! through the Rust engine and requires an identical transcript: after every simulation step the
//! complete observable state (positions, velocities, contact flags, ground entity, contact and
//! trigger history, debug contacts, every event in delivery order) is folded into a rolling hash,
//! printed every 20 steps and at the end of each `step` command. A single flipped bit anywhere
//! changes every later line, and the first differing line names the scene and the step range.
//!
//! The scenes cover resting stacks, restitution, friction, triggers, layers/masks, one-way
//! platforms, kinematic carriers, tunnelling, circles, 300-body piles, tiny broadphase cells,
//! huge colliders, NaN/infinity repair, degenerate bodies, entity churn and slot reuse, `reset`,
//! raycasts, rect queries and the tilemap loader, collider merging, drawing and hashing.
//!
//! Script grammar (one command per line, `#` starts a comment, floats are 8 hex digits of their
//! IEEE-754 bit pattern, vectors `x,y`; see `Interp::run_line`): `scene`, `config`, `dt`, `spawn`,
//! `set`, `remove`, `destroy`, `step`, `reset`, `raycast`, `query`, `dump`, and for tilemaps
//! `tmap`, `tmdef`, `tmrow`, `tmend`, `tmset`, `tmdefine`, `tmbuild`, `tmdraw`, `tmworld`, `tmcell`.
//!
//! Regenerating: run the script with the C++ reference build (`-ffp-contract=off`) through an
//! interpreter with the same command set and replace the part after `@expected`.

use std::fmt::Write as _;

use prism::camera::Camera2D;
use prism::components::{BodyType, Collider, RigidBody, Shape, Transform, Velocity};
use prism::ecs::{Entity, NULL_ENTITY, World};
use prism::hash::StateHasher;
use prism::physics::{Physics, PhysicsEvent, RayFilter};
use prism::renderer::SpriteInstance;
use prism::tilemap::{TileDef, Tilemap};
use prism::types::{Color, IRect, Rect, Vec2, vec2};

type Kv<'a> = Vec<(&'a str, &'a str)>;

fn bits(f: f32) -> u32 {
    f.to_bits()
}

fn fl(s: &str) -> f32 {
    f32::from_bits(u32::from_str_radix(s, 16).expect("hex float"))
}

fn vc(s: &str) -> Vec2 {
    let (x, y) = s.split_once(',').expect("x,y");
    vec2(fl(x), fl(y))
}

fn int(s: &str) -> i32 {
    s.parse().expect("integer")
}

fn uint(s: &str) -> u32 {
    s.parse().expect("unsigned integer")
}

fn kv_of<'a>(tokens: &[&'a str]) -> Kv<'a> {
    tokens.iter().map(|t| t.split_once('=').unwrap_or((t, ""))).collect()
}

fn get<'a>(kv: &Kv<'a>, key: &str) -> Option<&'a str> {
    kv.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn body_type(s: &str) -> BodyType {
    match s {
        "static" => BodyType::Static,
        "kin" => BodyType::Kinematic,
        _ => BodyType::Dynamic,
    }
}

fn apply_body_keys(rb: &mut RigidBody, kv: &Kv) {
    if let Some(v) = get(kv, "type") {
        rb.body_type = body_type(v);
    }
    if let Some(v) = get(kv, "mass") {
        rb.mass = fl(v);
    }
    if let Some(v) = get(kv, "gscale") {
        rb.gravity_scale = fl(v);
    }
    if let Some(v) = get(kv, "fric") {
        rb.friction = fl(v);
    }
    if let Some(v) = get(kv, "rest") {
        rb.restitution = fl(v);
    }
    if let Some(v) = get(kv, "damp") {
        rb.linear_damping = fl(v);
    }
    if let Some(v) = get(kv, "timer") {
        rb.ignore_one_way_timer = fl(v);
    }
}

fn apply_col_keys(c: &mut Collider, kv: &Kv) {
    if let Some(v) = get(kv, "shape") {
        c.shape = if v == "circle" { Shape::Circle } else { Shape::Box };
    }
    if let Some(v) = get(kv, "half") {
        c.half_extents = vc(v);
    }
    if let Some(v) = get(kv, "r") {
        c.radius = fl(v);
    }
    if let Some(v) = get(kv, "off") {
        c.offset = vc(v);
    }
    if let Some(v) = get(kv, "trig") {
        c.is_trigger = v == "1";
    }
    if let Some(v) = get(kv, "oneway") {
        c.one_way = v == "1";
    }
    if let Some(v) = get(kv, "layer") {
        c.layer = uint(v);
    }
    if let Some(v) = get(kv, "mask") {
        c.mask = uint(v);
    }
}

/// One simulated scene: the world, the physics, the entities created so far (by creation order) and
/// the rolling hash of everything observable.
struct Scene {
    world: World,
    phys: Physics,
    ents: Vec<Entity>,
    dt: f32,
    total: u32,
    events: u64,
    h: u64,
}

impl Scene {
    fn new() -> Scene {
        Scene {
            world: World::new(),
            phys: Physics::default(),
            ents: Vec::new(),
            dt: 1.0 / 60.0,
            total: 0,
            events: 0,
            h: 0xcbf2_9ce4_8422_2325,
        }
    }

    fn mix(&mut self, v: u32) {
        for i in 0..4 {
            self.h ^= u64::from((v >> (8 * i)) & 0xff);
            self.h = self.h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    fn mixf(&mut self, f: f32) {
        self.mix(bits(f));
    }
    fn mix64(&mut self, v: u64) {
        self.mix(v as u32);
        self.mix((v >> 32) as u32);
    }
    fn mixv(&mut self, v: Vec2) {
        self.mixf(v.x);
        self.mixf(v.y);
    }

    fn mix_events(&mut self, events: &[PhysicsEvent]) {
        for ev in events {
            match *ev {
                PhysicsEvent::Collision(c) => {
                    self.mix(1);
                    self.mix64(c.a.pack());
                    self.mix64(c.b.pack());
                    self.mixv(c.normal);
                    self.mixf(c.depth);
                }
                PhysicsEvent::Trigger(t) => {
                    self.mix(2);
                    self.mix64(t.trigger.pack());
                    self.mix64(t.other.pack());
                    self.mix(u32::from(t.entered));
                }
                PhysicsEvent::Fault(f) => {
                    // The engine skips faults whose entity an earlier handler destroyed.
                    if !self.world.alive(f.entity) {
                        continue;
                    }
                    self.mix(3);
                    self.mix64(f.entity.pack());
                }
            }
            self.events += 1;
        }
    }

    fn state(&mut self) {
        for i in 0..self.ents.len() {
            let e = self.ents[i];
            if !self.world.alive(e) {
                self.mix(0xDEAD);
                continue;
            }
            match self.world.get::<Transform>(e).copied() {
                Some(t) => {
                    self.mix(1);
                    self.mixv(t.position);
                    self.mixf(t.rotation);
                    self.mixv(t.prev_position);
                }
                None => self.mix(0),
            }
            match self.world.get::<Velocity>(e).copied() {
                Some(v) => {
                    self.mix(1);
                    self.mixv(v.linear);
                    self.mixf(v.angular);
                }
                None => self.mix(0),
            }
            match self.world.get::<RigidBody>(e).copied() {
                Some(r) => {
                    self.mix(1);
                    self.mix(
                        u32::from(r.on_ground)
                            | u32::from(r.on_ceiling) << 1
                            | u32::from(r.on_wall_left) << 2
                            | u32::from(r.on_wall_right) << 3,
                    );
                    self.mix64(r.ground_entity.pack());
                    self.mixv(r.ground_velocity);
                    self.mixf(r.ignore_one_way_timer);
                }
                None => self.mix(0),
            }
        }
        let mut sh = StateHasher::new();
        self.phys.hash_state(&mut sh);
        self.mix64(sh.value());
        self.mix64(self.phys.body_count() as u64);
        self.mix64(self.phys.faults());
        self.mix64(self.phys.debug_contacts().len() as u64);
        for i in 0..self.phys.debug_contacts().len() {
            let c = self.phys.debug_contacts()[i];
            self.mixv(c.point);
            self.mixv(c.normal);
        }
    }

    fn step(&mut self, n: u32, out: &mut Vec<String>) {
        for i in 0..n {
            self.world.each::<&mut Transform>(|_, t| t.prev_position = t.position);
            let events = self.phys.step(&mut self.world, self.dt);
            self.mix_events(&events);
            self.state();
            self.total += 1;
            if self.total.rem_euclid(20) == 0 && i + 1 != n {
                out.push(format!("chk {} {:016x}", self.total, self.h));
            }
        }
        out.push(format!(
            "step {} {:016x} bodies={} faults={} events={}",
            self.total,
            self.h,
            self.phys.body_count(),
            self.phys.faults(),
            self.events
        ));
    }

    fn ordinal(&self, e: Entity) -> i32 {
        self.ents.iter().position(|&x| x == e).map_or(-1, |i| i as i32)
    }

    fn spawn(&mut self, kv: &Kv) {
        let e = self.world.create();
        self.ents.push(e);
        let ty = get(kv, "type").unwrap_or("dyn");
        let pos = get(kv, "pos").map_or(Vec2::ZERO, vc);
        if get(kv, "notf").is_none() {
            self.world.insert(e, Transform::new(pos));
        }
        if get(kv, "nocol").is_none() {
            let mut c = Collider::default();
            apply_col_keys(&mut c, kv);
            self.world.insert(e, c);
        }
        if get(kv, "norb").is_none() {
            let mut rb = match ty {
                "static" => RigidBody::fixed(0.6),
                "kin" => RigidBody::kinematic(),
                _ => RigidBody::dynamic(1.0),
            };
            apply_body_keys(&mut rb, kv);
            self.world.insert(e, rb);
        }
        if get(kv, "novel").is_none() && (get(kv, "vel").is_some() || ty != "static") {
            let mut v = Velocity::default();
            if let Some(x) = get(kv, "vel") {
                v.linear = vc(x);
            }
            if let Some(x) = get(kv, "ang") {
                v.angular = fl(x);
            }
            self.world.insert(e, v);
        }
    }

    fn set_keys(&mut self, i: usize, kv: &Kv) {
        let e = self.ents[i];
        if let Some(t) = self.world.get_mut::<Transform>(e) {
            if let Some(v) = get(kv, "pos") {
                t.position = vc(v);
            }
            if let Some(v) = get(kv, "prevpos") {
                t.prev_position = vc(v);
            }
            if let Some(v) = get(kv, "rot") {
                t.rotation = fl(v);
            }
        }
        if let Some(v) = self.world.get_mut::<Velocity>(e) {
            if let Some(x) = get(kv, "vel") {
                v.linear = vc(x);
            }
            if let Some(x) = get(kv, "ang") {
                v.angular = fl(x);
            }
        }
        if let Some(rb) = self.world.get_mut::<RigidBody>(e) {
            apply_body_keys(rb, kv);
        }
        if let Some(c) = self.world.get_mut::<Collider>(e) {
            apply_col_keys(c, kv);
        }
    }
}

/// Tilemap definition being assembled by `tmap` / `tmdef` / `tmrow`.
#[derive(Default)]
struct TmBuild {
    ts: f32,
    origin: Vec2,
    z: i32,
    legend: Vec<(char, TileDef)>,
    rows: Vec<String>,
}

fn sprites_line(v: &[SpriteInstance]) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    let mut m = |x: u32| {
        for i in 0..4 {
            h ^= u64::from((x >> (8 * i)) & 0xff);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for s in v {
        m(bits(s.dst.min.x));
        m(bits(s.dst.min.y));
        m(bits(s.dst.max.x));
        m(bits(s.dst.max.y));
        m(bits(s.rotation));
        m(s.src.x as u32);
        m(s.src.y as u32);
        m(s.src.w as u32);
        m(s.src.h as u32);
        m(bits(s.tint.r));
        m(bits(s.tint.g));
        m(bits(s.tint.b));
        m(bits(s.tint.a));
        m(s.texture);
        m(s.blend as u32);
        m(u32::from(s.flip_x));
        m(u32::from(s.flip_y));
    }
    let mut line = format!("draw {} {h:016x}", v.len());
    if let (Some(f), Some(l)) = (v.first(), v.last()) {
        let _ = write!(
            line,
            " first {:08x} {:08x} {:08x} {:08x} tex={} last {:08x} {:08x} {:08x} {:08x}",
            bits(f.dst.min.x),
            bits(f.dst.min.y),
            bits(f.dst.max.x),
            bits(f.dst.max.y),
            f.texture,
            bits(l.dst.min.x),
            bits(l.dst.min.y),
            bits(l.dst.max.x),
            bits(l.dst.max.y)
        );
    }
    line
}

#[derive(Default)]
struct Interp {
    scene: Option<Scene>,
    tm: Tilemap,
    tb: TmBuild,
    tw: World,
    out: Vec<String>,
}

impl Interp {
    fn scene(&mut self) -> &mut Scene {
        self.scene.as_mut().expect("`scene` command first")
    }

    fn run_line(&mut self, line: &str) {
        let t: Vec<&str> = line.split_whitespace().collect();
        match t[0] {
            "scene" => {
                self.scene = Some(Scene::new());
                self.out.push(format!("scene {}", t[1]));
            }
            "config" => {
                let c = &mut self.scene().phys.config;
                c.substeps = int(t[1]);
                c.iterations = int(t[2]);
                c.cell_size = fl(t[3]);
                c.slop = fl(t[4]);
                c.correction = fl(t[5]);
                c.contact_margin = fl(t[6]);
                c.max_speed = fl(t[7]);
                c.restitution_threshold = fl(t[8]);
                c.gravity = vec2(fl(t[9]), fl(t[10]));
            }
            "dt" => self.scene().dt = fl(t[1]),
            "spawn" => self.scene().spawn(&kv_of(&t[1..])),
            "step" => {
                let mut out = std::mem::take(&mut self.out);
                self.scene().step(uint(t[1]), &mut out);
                self.out = out;
            }
            "destroy" => {
                let s = self.scene();
                let e = s.ents[uint(t[1]) as usize];
                s.world.destroy(e);
            }
            "set" => self.scene().set_keys(uint(t[1]) as usize, &kv_of(&t[2..])),
            "remove" => {
                let s = self.scene();
                let e = s.ents[uint(t[1]) as usize];
                match t[2] {
                    "vel" => s.world.remove::<Velocity>(e),
                    "rb" => s.world.remove::<RigidBody>(e),
                    "col" => s.world.remove::<Collider>(e),
                    "tf" => s.world.remove::<Transform>(e),
                    other => panic!("unknown component {other}"),
                }
            }
            "reset" => self.scene().phys.reset(),
            "raycast" => {
                let s = self.scene();
                let ignore = if int(t[7]) < 0 { NULL_ENTITY } else { s.ents[uint(t[7]) as usize] };
                let filter = RayFilter { layer_mask: uint(t[6]), ignore, include_triggers: t[8] == "1" };
                let hit =
                    s.phys.raycast(&s.world, vec2(fl(t[1]), fl(t[2])), vec2(fl(t[3]), fl(t[4])), fl(t[5]), &filter);
                let line = match hit {
                    None => "ray none".to_string(),
                    Some(h) => format!(
                        "ray {} {:08x} {:08x} {:08x} {:08x} {:08x}",
                        s.ordinal(h.entity),
                        bits(h.point.x),
                        bits(h.point.y),
                        bits(h.normal.x),
                        bits(h.normal.y),
                        bits(h.distance)
                    ),
                };
                self.out.push(line);
            }
            "query" => {
                let s = self.scene();
                let area = Rect::new(vec2(fl(t[1]), fl(t[2])), vec2(fl(t[3]), fl(t[4])));
                let r = s.phys.query_rect(&s.world, area, uint(t[5]));
                let mut line = format!("query {}", r.len());
                for e in r {
                    let _ = write!(line, " {}", s.ordinal(e));
                }
                self.out.push(line);
            }
            "dump" => {
                let s = self.scene();
                let i = uint(t[1]) as usize;
                let e = s.ents[i];
                let line = if !s.world.alive(e) {
                    format!("dump {i} dead")
                } else {
                    let mut line = format!("dump {i}");
                    if let Some(tf) = s.world.get::<Transform>(e) {
                        let _ = write!(line, " pos {:08x} {:08x}", bits(tf.position.x), bits(tf.position.y));
                    }
                    if let Some(v) = s.world.get::<Velocity>(e) {
                        let _ = write!(line, " vel {:08x} {:08x}", bits(v.linear.x), bits(v.linear.y));
                    }
                    if let Some(rb) = s.world.get::<RigidBody>(e) {
                        let _ = write!(
                            line,
                            " flags {}{}{}{} ground={}",
                            u8::from(rb.on_ground),
                            u8::from(rb.on_ceiling),
                            u8::from(rb.on_wall_left),
                            u8::from(rb.on_wall_right),
                            s.ordinal(rb.ground_entity)
                        );
                    }
                    line
                };
                self.out.push(line);
            }
            "tmap" => {
                self.tb =
                    TmBuild { ts: fl(t[1]), origin: vec2(fl(t[2]), fl(t[3])), z: int(t[4]), ..Default::default() };
            }
            "tmdef" => {
                let def = TileDef {
                    solid: t[2] == "1",
                    one_way: t[3] == "1",
                    color: Color::new(fl(t[4]), fl(t[5]), fl(t[6]), fl(t[7])),
                    texture: uint(t[8]),
                    src: IRect::new(int(t[9]), int(t[10]), int(t[11]), int(t[12])),
                };
                self.tb.legend.push((t[1].chars().next().expect("legend char"), def));
            }
            "tmrow" => self.tb.rows.push(t.get(1).copied().unwrap_or("").to_string()),
            "tmend" => {
                let tb = std::mem::take(&mut self.tb);
                self.tm = Tilemap::from_ascii(&tb.rows, tb.ts, tb.origin, &tb.legend);
                self.tm.z_index = tb.z;
                let mut h = StateHasher::new();
                self.tm.hash_into(&mut h);
                let b = self.tm.bounds();
                self.out.push(format!(
                    "tm {} {} hash={:016x} bounds {:08x} {:08x} {:08x} {:08x}",
                    self.tm.cols(),
                    self.tm.rows(),
                    h.value(),
                    bits(b.min.x),
                    bits(b.min.y),
                    bits(b.max.x),
                    bits(b.max.y)
                ));
                for y in 0..self.tm.rows() {
                    let mut line = String::from("tmids");
                    for x in 0..self.tm.cols() {
                        let _ = write!(line, " {}", self.tm.tile(x, y));
                    }
                    self.out.push(line);
                }
            }
            "tmset" => self.tm.set(int(t[1]), int(t[2]), uint(t[3]) as u16),
            "tmdefine" => {
                let id = self.tm.define(TileDef { solid: t[1] == "1", one_way: t[2] == "1", ..TileDef::default() });
                self.out.push(format!("tmdefine {id}"));
            }
            "tmbuild" => {
                self.tw.clear();
                let es = self.tm.build_colliders(&mut self.tw, uint(t[1]), fl(t[2]));
                self.out.push(format!("tmcolliders {}", es.len()));
                for e in es {
                    let tf = self.tw.get::<Transform>(e).expect("transform");
                    let c = self.tw.get::<Collider>(e).expect("collider");
                    let rb = self.tw.get::<RigidBody>(e).expect("rigid body");
                    self.out.push(format!(
                        "tmcol {} {} pos {:08x} {:08x} half {:08x} {:08x} one_way={} layer={} fric={:08x} type={} prev={:08x} {:08x}",
                        e.index,
                        e.generation,
                        bits(tf.position.x),
                        bits(tf.position.y),
                        bits(c.half_extents.x),
                        bits(c.half_extents.y),
                        u8::from(c.one_way),
                        c.layer,
                        bits(rb.friction),
                        rb.body_type as i32,
                        bits(tf.prev_position.x),
                        bits(tf.prev_position.y)
                    ));
                }
            }
            "tmdraw" => {
                let mut cam = Camera2D::default();
                cam.viewport = vec2(fl(t[1]), fl(t[2]));
                cam.position = vec2(fl(t[3]), fl(t[4]));
                cam.zoom = fl(t[5]);
                let mut out = Vec::new();
                self.tm.draw_into(&mut out, &cam);
                self.out.push(sprites_line(&out));
            }
            "tmworld" => {
                let (x, y) = self.tm.world_to_tile(vec2(fl(t[1]), fl(t[2])));
                self.out.push(format!("tmworld {x} {y}"));
            }
            "tmcell" => {
                let (x, y) = (int(t[1]), int(t[2]));
                let c = self.tm.tile_center(x, y);
                self.out.push(format!(
                    "tmcell {} solid={} center {:08x} {:08x}",
                    self.tm.tile(x, y),
                    u8::from(self.tm.is_solid(x, y)),
                    bits(c.x),
                    bits(c.y)
                ));
            }
            other => panic!("unknown command `{other}`"),
        }
    }
}

fn run_script(script: &str) -> Vec<String> {
    let mut it = Interp::default();
    for line in script.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        it.run_line(line);
    }
    it.out
}

/// Splits a transcript into `(scene name, lines)`.
fn by_scene(lines: &[String]) -> Vec<(String, Vec<&str>)> {
    let mut scenes: Vec<(String, Vec<&str>)> = Vec::new();
    for l in lines {
        if let Some(name) = l.strip_prefix("scene ") {
            scenes.push((name.to_string(), Vec::new()));
        } else if let Some(last) = scenes.last_mut() {
            last.1.push(l);
        }
    }
    scenes
}

#[test]
fn matches_the_cpp_engine_bit_for_bit() {
    // Windows checkouts may convert the data file to CRLF; the markers below are LF.
    let data = include_str!("data/physics_reference.txt").replace("\r\n", "\n");
    let (_, rest) = data.split_once("\n@script\n").expect("@script marker");
    let (script, expected) = rest.split_once("\n@expected\n").expect("@expected marker");
    let expected: Vec<String> = expected.lines().map(str::to_string).collect();
    let actual = run_script(script);

    let (exp_scenes, act_scenes) = (by_scene(&expected), by_scene(&actual));
    assert!(exp_scenes.len() >= 25, "reference data looks truncated: {} scenes", exp_scenes.len());
    assert_eq!(exp_scenes.len(), act_scenes.len(), "scene count");

    let mut failures = Vec::new();
    for ((name, exp), (_, act)) in exp_scenes.iter().zip(&act_scenes) {
        if exp == act {
            continue;
        }
        let n = exp.iter().zip(act).take_while(|(a, b)| a == b).count();
        failures.push(format!(
            "scene `{name}`: first difference at transcript line {}\n    C++ : {}\n    Rust: {}",
            n + 1,
            exp.get(n).unwrap_or(&"<end>"),
            act.get(n).unwrap_or(&"<end>")
        ));
    }
    assert!(
        failures.is_empty(),
        "{} of {} scenes differ from the C++ engine:\n{}",
        failures.len(),
        exp_scenes.len(),
        failures.join("\n")
    );
}
