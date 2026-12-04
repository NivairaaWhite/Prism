//! Prism Arena: game data. Everything here is plain data or a pure function with no dependency on
//! the engine's `World`/`Renderer`, so it can be tested in isolation and changed without touching
//! game logic:
//!
//! * to add an enemy:  add a row to [`ENEMIES`] (and a row to the art in `art.rs`)
//! * to add a pickup:  add a [`PickupKind`] + a row to [`PICKUPS`], handle it in `PlayScene::collect`
//! * to add a map:     write an ASCII file and pass `--map file.txt` (`#` wall, `.` floor,
//!   `P` player start, `S` enemy spawn point; validated on load)

use std::fs;

use prism::diag::{ParseError, column_of};
use prism::prelude::*;

pub const TILE: f32 = 32.0;

/// Collision layers. Each entity's collider has one layer and a mask of the layers it reacts to.
pub mod layer {
    pub const WALL: u32 = 1;
    pub const PLAYER: u32 = 2;
    pub const ENEMY: u32 = 4;
    pub const PLAYER_BULLET: u32 = 8;
    pub const ENEMY_BULLET: u32 = 16;
    pub const PICKUP: u32 = 32;
}

// ───────────────────────────── enemies ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behavior {
    /// Run straight at the player.
    Chase,
    /// Hold a distance, strafe, shoot when there is a clear line of sight.
    Kite,
    /// Approach, telegraph, dash in a straight line, recover.
    Charge,
}

#[derive(Clone, Copy, Debug)]
pub struct EnemyDef {
    pub behavior: Behavior,
    pub radius: f32,
    pub hp: f32,
    pub speed: f32,
    pub accel: f32,
    pub mass: f32,
    pub contact_damage: f32,
    pub score: i32,
    /// What it costs in a wave's budget.
    pub cost: i32,
    /// First wave it can appear in.
    pub min_wave: i32,
    /// Relative likelihood once allowed.
    pub weight: i32,
    /// `0xRRGGBB`, used for particles.
    pub color: u32,
    pub drop_chance: f32,
    // Kite
    pub keep_distance: f32,
    pub fire_interval: f32,
    pub bullet_speed: f32,
    pub bullet_damage: f32,
    // Charge
    pub windup: f32,
    pub dash_speed: f32,
    pub dash_time: f32,
    pub recover: f32,
    /// Death: spawns `split_into` enemies of type `split_type`.
    pub split_into: i32,
    pub split_type: usize,
}

impl EnemyDef {
    const BASE: EnemyDef = EnemyDef {
        behavior: Behavior::Chase,
        radius: 0.0,
        hp: 0.0,
        speed: 0.0,
        accel: 0.0,
        mass: 0.0,
        contact_damage: 0.0,
        score: 0,
        cost: 0,
        min_wave: 0,
        weight: 0,
        color: 0,
        drop_chance: 0.0,
        keep_distance: 0.0,
        fire_interval: 0.0,
        bullet_speed: 0.0,
        bullet_damage: 0.0,
        windup: 0.0,
        dash_speed: 0.0,
        dash_time: 0.0,
        recover: 0.0,
        split_into: 0,
        split_type: 0,
    };
}

/// The index of a row is the enemy's type id (also the index of its art in `art.rs`).
pub const ENEMIES: [EnemyDef; 5] = [
    EnemyDef {
        behavior: Behavior::Chase,
        radius: 10.0,
        hp: 2.0,
        speed: 150.0,
        accel: 900.0,
        mass: 0.6,
        contact_damage: 8.0,
        score: 10,
        cost: 1,
        min_wave: 1,
        weight: 10,
        color: 0xFF4D5E,
        drop_chance: 0.06,
        ..EnemyDef::BASE
    },
    EnemyDef {
        behavior: Behavior::Chase,
        radius: 18.0,
        hp: 14.0,
        speed: 70.0,
        accel: 500.0,
        mass: 5.0,
        contact_damage: 20.0,
        score: 60,
        cost: 5,
        min_wave: 3,
        weight: 4,
        color: 0xB05CFF,
        drop_chance: 0.25,
        ..EnemyDef::BASE
    },
    EnemyDef {
        behavior: Behavior::Kite,
        radius: 12.0,
        hp: 5.0,
        speed: 110.0,
        accel: 700.0,
        mass: 1.0,
        contact_damage: 6.0,
        score: 35,
        cost: 3,
        min_wave: 2,
        weight: 6,
        color: 0x4DFF88,
        drop_chance: 0.15,
        keep_distance: 230.0,
        fire_interval: 1.7,
        bullet_speed: 300.0,
        bullet_damage: 10.0,
        ..EnemyDef::BASE
    },
    EnemyDef {
        behavior: Behavior::Chase,
        radius: 15.0,
        hp: 7.0,
        speed: 90.0,
        accel: 600.0,
        mass: 2.0,
        contact_damage: 12.0,
        score: 40,
        cost: 4,
        min_wave: 4,
        weight: 4,
        color: 0xFF9F1C,
        drop_chance: 0.10,
        split_into: 3,
        split_type: 0,
        ..EnemyDef::BASE
    },
    EnemyDef {
        behavior: Behavior::Charge,
        radius: 12.0,
        hp: 6.0,
        speed: 100.0,
        accel: 800.0,
        mass: 1.2,
        contact_damage: 18.0,
        score: 50,
        cost: 4,
        min_wave: 5,
        weight: 3,
        color: 0xFFE14D,
        drop_chance: 0.15,
        windup: 0.55,
        dash_speed: 520.0,
        dash_time: 0.35,
        recover: 0.7,
        ..EnemyDef::BASE
    },
];
pub const ENEMY_TYPES: usize = ENEMIES.len();

// ───────────────────────────── pickups ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickupKind {
    Health,
    Rapid,
    Spread,
    Nova,
}

pub const PICKUP_KINDS: [PickupKind; 4] = [PickupKind::Health, PickupKind::Rapid, PickupKind::Spread, PickupKind::Nova];

#[derive(Clone, Copy, Debug)]
pub struct PickupDef {
    pub color: u32,
    /// Seconds of effect (0 = instant).
    pub duration: f32,
    pub weight: i32,
}

pub const PICKUPS: [PickupDef; 4] = [
    PickupDef { color: 0x4DFF88, duration: 0.0, weight: 6 },
    PickupDef { color: 0xFFE14D, duration: 10.0, weight: 4 },
    PickupDef { color: 0x4DD2FF, duration: 10.0, weight: 4 },
    PickupDef { color: 0xFF4DD2, duration: 0.0, weight: 2 },
];

impl PickupKind {
    pub fn def(self) -> &'static PickupDef {
        &PICKUPS[self as usize]
    }
}

// ───────────────────────────── tuning ─────────────────────────────

#[derive(Clone, Copy, Debug)]
pub struct Tuning {
    pub player_radius: f32,
    pub player_hp: f32,
    pub player_speed: f32,
    pub player_accel: f32,
    pub fire_interval: f32,
    pub bullet_speed: f32,
    pub bullet_damage: f32,
    pub bullet_life: f32,
    pub bullet_radius: f32,
    pub dash_speed: f32,
    pub dash_time: f32,
    pub dash_cooldown: f32,
    pub dash_invuln: f32,
    pub hurt_invuln: f32,
    /// Alive + telegraphed; further spawns wait their turn.
    pub max_enemies: i32,
    /// Upper bound on how many enemies one wave contains.
    pub max_wave_units: i32,
    /// Calm between waves.
    pub intermission: f32,
    pub pickup_life: f32,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            player_radius: 11.0,
            player_hp: 100.0,
            player_speed: 230.0,
            player_accel: 2600.0,
            fire_interval: 0.14,
            bullet_speed: 780.0,
            bullet_damage: 1.0,
            bullet_life: 1.1,
            bullet_radius: 4.5,
            dash_speed: 560.0,
            dash_time: 0.14,
            dash_cooldown: 0.9,
            dash_invuln: 0.3,
            hurt_invuln: 0.7,
            max_enemies: 60,
            max_wave_units: 36,
            intermission: 2.5,
            pickup_life: 10.0,
        }
    }
}

// ───────────────────────────── waves ─────────────────────────────

/// The budget a wave spends on enemies.
pub fn wave_budget(wave: i32, difficulty: f32) -> i32 {
    let w = wave.max(1) as f32;
    (((4.0 + 3.0 * w + 0.25 * w * w) * maxf(0.1, difficulty)) as i32).max(1)
}

/// Spends a wave's budget on enemy types, returned in spawn order. Deterministic for a given `Rng`
/// state. Guarantees: never empty, only types whose `min_wave` has been reached, and the sum of the
/// costs never exceeds the budget (except for the single forced fallback unit when even the
/// cheapest allowed type does not fit).
#[allow(dead_code)] // by-value convenience; the game itself plans into a reused list
pub fn plan_wave(wave: i32, difficulty: f32, max_units: i32, rng: &mut Rng) -> Vec<usize> {
    let mut plan = Vec::new();
    plan_wave_into(wave, difficulty, max_units, rng, &mut plan);
    plan
}

/// [`plan_wave`] into a caller-owned list (cleared first), so planning a wave reuses the list's allocation.
pub fn plan_wave_into(wave: i32, difficulty: f32, max_units: i32, rng: &mut Rng, plan: &mut Vec<usize>) {
    plan.clear();
    let mut budget = wave_budget(wave, difficulty);
    let limit = max_units.max(1) as usize;
    while plan.len() < limit {
        let mut total = 0;
        let mut candidates = [0usize; ENEMY_TYPES];
        let mut n = 0;
        for (t, def) in ENEMIES.iter().enumerate() {
            if def.min_wave <= wave && def.cost <= budget && def.weight > 0 {
                candidates[n] = t;
                n += 1;
                total += def.weight;
            }
        }
        if n == 0 {
            break;
        }
        let mut pick = rng.range_int(0, total - 1);
        let mut chosen = candidates[n - 1];
        for &c in &candidates[..n] {
            pick -= ENEMIES[c].weight;
            if pick < 0 {
                chosen = c;
                break;
            }
        }
        plan.push(chosen);
        budget -= ENEMIES[chosen].cost;
    }
    if plan.is_empty() {
        plan.push(0);
    }
}

// ───────────────────────────── maps ─────────────────────────────

#[derive(Clone, Debug, Default)]
pub struct ArenaMap {
    pub rows: Vec<String>,
    pub cols: i32,
    pub nrows: i32,
    pub player: Vec2,
    pub spawns: Vec<Vec2>,
}

pub fn default_map_rows() -> Vec<String> {
    const ROWS: [&str; 28] = [
        "############################################",
        "#..........................................#",
        "#.S...................S..................S.#",
        "#..........................................#",
        "#...##................................##...#",
        "#..........................................#",
        "#........##......................##........#",
        "#........##......................##........#",
        "#........##......................##........#",
        "#..........................................#",
        "#.................########.................#",
        "#..........................................#",
        "#.............#..............#.............#",
        "#.............#..............#.............#",
        "#.S...........#.......P......#...........S.#",
        "#.............#..............#.............#",
        "#..........................................#",
        "#.................########.................#",
        "#..........................................#",
        "#........##......................##........#",
        "#........##......................##........#",
        "#........##......................##........#",
        "#..........................................#",
        "#...##................................##...#",
        "#..........................................#",
        "#.S...................S..................S.#",
        "#..........................................#",
        "############################################",
    ];
    ROWS.iter().map(|r| (*r).to_owned()).collect()
}

/// Validates the rows and builds the map. The error says which row/column is wrong, so a
/// hand-written map fails loudly instead of misbehaving mid-game.
///
/// # Errors
/// A human-readable description of the first problem found (message only; see [`parse_map_in`] for the
/// located form with a suggested fix).
pub fn parse_map<S: AsRef<str>>(rows: &[S]) -> Result<ArenaMap, String> {
    parse_map_in("map", rows).map_err(|e| e.message)
}

/// Like [`parse_map`], but the error carries `file`, the row and column of the problem and a suggested fix.
///
/// # Errors
/// The first problem found, as a [`ParseError`] (`file:row:column: message` and a `fix:` line).
pub fn parse_map_in<S: AsRef<str>>(file: &str, rows: &[S]) -> Result<ArenaMap, ParseError> {
    const MIN: usize = 12;
    const MAX: usize = 200;
    let nrows = rows.len();
    if !(MIN..=MAX).contains(&nrows) {
        let fix = if nrows < MIN {
            format!("add {} more row(s); the border rows are solid '#' walls", MIN - nrows)
        } else {
            format!("remove {} row(s)", nrows - MAX)
        };
        return Err(ParseError::whole(file, format!("map must have {MIN}..{MAX} rows (has {nrows})"), fix));
    }
    let cols = rows[0].as_ref().len();
    if !(MIN..=MAX).contains(&cols) {
        return Err(ParseError::new(
            file,
            1,
            0,
            format!("map must be {MIN}..{MAX} columns wide (row 1 has {cols})"),
            "make the first row 12 to 200 characters wide; every other row must match it",
        ));
    }

    let mut m = ArenaMap {
        rows: rows.iter().map(|r| r.as_ref().to_owned()).collect(),
        cols: cols as i32,
        nrows: nrows as i32,
        ..ArenaMap::default()
    };
    let (mut players, mut px, mut py) = (0, 0, 0);
    let mut extra_player: Option<(usize, usize)> = None;
    for (y, row_text) in rows.iter().enumerate() {
        let row_text = row_text.as_ref();
        let row = row_text.as_bytes();
        if row.len() != cols {
            let fix = if row.len() < cols {
                format!("add {} more tile(s) to the end of row {}", cols - row.len(), y + 1)
            } else {
                format!("remove {} tile(s) from the end of row {}", row.len() - cols, y + 1)
            };
            return Err(ParseError::new(
                file,
                y + 1,
                column_of(row_text, row.len()),
                format!("row {} is {} columns wide, expected {cols}", y + 1, row.len()),
                fix,
            ));
        }
        for (x, &c) in row.iter().enumerate() {
            let where_ = format!("row {}, column {}", y + 1, x + 1);
            let at = column_of(row_text, x);
            if !matches!(c, b'#' | b'.' | b'P' | b'S') {
                let shown = row_text[x..].chars().next().unwrap_or(c as char);
                return Err(ParseError::new(
                    file,
                    y + 1,
                    at,
                    format!("{where_}: unknown tile '{shown}' (use # . P S)"),
                    "use # for wall, . for floor, P for the player start and S for an enemy spawn",
                ));
            }
            let border = x == 0 || y == 0 || x == cols - 1 || y == nrows - 1;
            if border && c != b'#' {
                return Err(ParseError::new(
                    file,
                    y + 1,
                    at,
                    format!("{where_}: the border must be solid wall so nothing can leave the arena"),
                    "change this tile to #",
                ));
            }
            let centre = vec2((x as f32 + 0.5) * TILE, (y as f32 + 0.5) * TILE);
            if c == b'P' {
                players += 1;
                if players == 1 {
                    px = x;
                    py = y;
                } else if extra_player.is_none() {
                    extra_player = Some((x, y));
                }
                m.player = centre;
            } else if c == b'S' {
                m.spawns.push(centre);
            }
        }
    }
    if players != 1 {
        let message = format!("the map needs exactly one 'P' (player start), found {players}");
        return Err(match extra_player {
            Some((x, y)) => ParseError::new(
                file,
                y + 1,
                column_of(rows[y].as_ref(), x),
                message,
                format!("keep one 'P' (the first is at row {}, column {}) and change this one to '.'", py + 1, px + 1),
            ),
            None => ParseError::whole(file, message, "put a 'P' on a floor tile where the player should start"),
        });
    }
    if m.spawns.len() < 2 {
        return Err(ParseError::whole(
            file,
            format!("the map needs at least two 'S' (enemy spawn) tiles, found {}", m.spawns.len()),
            "put 'S' on two or more floor tiles away from the player start",
        ));
    }

    // Every spawn must be reachable from the player's start, or its enemies would be stuck behind
    // a wall and the wave could never be cleared.
    let bytes: Vec<&[u8]> = rows.iter().map(|r| r.as_ref().as_bytes()).collect();
    let mut seen = vec![false; cols * nrows];
    let mut stack = vec![(px, py)];
    seen[py * cols + px] = true;
    while let Some((x, y)) = stack.pop() {
        let neighbours = [(x + 1, y), (x.wrapping_sub(1), y), (x, y + 1), (x, y.wrapping_sub(1))];
        for (nx, ny) in neighbours {
            if nx >= cols || ny >= nrows {
                continue; // also catches the wrapped-around "negative" coordinates
            }
            let j = ny * cols + nx;
            if seen[j] || bytes[ny][nx] == b'#' {
                continue;
            }
            seen[j] = true;
            stack.push((nx, ny));
        }
    }
    for (y, row) in bytes.iter().enumerate() {
        for (x, &c) in row.iter().enumerate() {
            if c == b'S' && !seen[y * cols + x] {
                return Err(ParseError::new(
                    file,
                    y + 1,
                    column_of(rows[y].as_ref(), x),
                    format!("the spawn at row {}, column {} cannot be reached from the player start", y + 1, x + 1),
                    "open a path of '.' tiles from the player start to it, or move the spawn out of the walled-off area",
                ));
            }
        }
    }
    Ok(m)
}

/// Reads a map file into rows (`\r\n` tolerated, trailing blank lines ignored).
///
/// # Errors
/// If the file cannot be read or has no rows (message only; see [`load_map`]).
#[allow(dead_code)] // the command line uses the located `load_map`; kept for callers that want a plain message
pub fn load_map_file(path: &str) -> Result<Vec<String>, String> {
    load_map(path).map_err(|e| e.message)
}

/// Like [`load_map_file`], with the file name and a suggested fix in the error.
///
/// # Errors
/// If the file cannot be read or has no rows.
pub fn load_map(path: &str) -> Result<Vec<String>, ParseError> {
    let bytes = fs::read(path).map_err(|e| {
        ParseError::whole(
            path,
            format!("cannot open map file ({e})"),
            "check the path given to --map and that the file is readable",
        )
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let mut rows: Vec<String> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned()).collect();
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    if rows.is_empty() {
        return Err(ParseError::whole(
            path,
            "map file is empty",
            "write the arena as rows of # . P S characters, for example the one in maps/crossroads.txt",
        ));
    }
    Ok(rows)
}

// ───────────────────────────── pathfinding ─────────────────────────────

/// A distance map from one target tile to every walkable tile (breadth-first, so one build serves
/// any number of enemies). [`direction`](Self::direction) says which way to step to get closer.
/// Diagonal steps never cut a wall corner. Rebuild it only when the target changes tile.
#[derive(Clone, Debug)]
pub struct FlowField {
    cols: i32,
    rows: i32,
    tx: i32,
    ty: i32,
    dist: Vec<i32>,
    /// Breadth-first frontier, kept between builds so rebuilding the field does not allocate.
    queue: Vec<usize>,
}

impl Default for FlowField {
    fn default() -> Self {
        FlowField { cols: 0, rows: 0, tx: -1, ty: -1, dist: Vec::new(), queue: Vec::new() }
    }
}

impl FlowField {
    fn idx(&self, x: i32, y: i32) -> usize {
        y as usize * self.cols as usize + x as usize
    }

    pub fn build(&mut self, m: &ArenaMap, tx: i32, ty: i32) {
        self.cols = m.cols;
        self.rows = m.nrows;
        // Tiles outside the rows' text count as walls.
        let solid = |x: i32, y: i32| m.rows[y as usize].as_bytes().get(x as usize).is_none_or(|&c| c == b'#');
        self.dist.clear();
        self.dist.resize(self.cols as usize * self.rows as usize, -1);
        self.queue.clear();
        self.tx = -1;
        self.ty = -1;
        if tx < 0 || ty < 0 || tx >= self.cols || ty >= self.rows || solid(tx, ty) {
            return;
        }
        self.tx = tx;
        self.ty = ty;
        let start = self.idx(tx, ty);
        self.queue.push(start);
        self.dist[start] = 0;
        let mut head = 0;
        while head < self.queue.len() {
            let i = self.queue[head];
            head += 1;
            let (x, y) = (i as i32 % self.cols, i as i32 / self.cols);
            for (nx, ny) in [(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)] {
                if nx < 0 || ny < 0 || nx >= self.cols || ny >= self.rows {
                    continue;
                }
                let j = self.idx(nx, ny);
                if solid(nx, ny) || self.dist[j] >= 0 {
                    continue;
                }
                self.dist[j] = self.dist[i] + 1;
                self.queue.push(j);
            }
        }
    }

    pub fn target_x(&self) -> i32 {
        self.tx
    }

    pub fn target_y(&self) -> i32 {
        self.ty
    }

    /// Steps to the target through open tiles; -1 for walls, unreachable tiles and out-of-range.
    pub fn at(&self, x: i32, y: i32) -> i32 {
        if x < 0 || y < 0 || x >= self.cols || y >= self.rows || self.dist.is_empty() {
            -1
        } else {
            self.dist[self.idx(x, y)]
        }
    }

    /// Unit vector from `pos` toward the centre of the best neighbouring tile. Zero when already
    /// on the target tile, when there is no path, or when `pos` is not on an open tile.
    pub fn direction(&self, pos: Vec2) -> Vec2 {
        if self.tx < 0 {
            return Vec2::ZERO;
        }
        let (x, y) = ((pos.x / TILE).floor() as i32, (pos.y / TILE).floor() as i32);
        let here = self.at(x, y);
        if here <= 0 {
            return Vec2::ZERO;
        }
        let (mut best, mut bx, mut by) = (here, 0, 0);
        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let d = self.at(x + dx, y + dy);
                if d < 0 {
                    continue;
                }
                if dx != 0 && dy != 0 && (self.at(x + dx, y) < 0 || self.at(x, y + dy) < 0) {
                    continue; // would clip a wall corner
                }
                if d < best {
                    best = d;
                    bx = dx;
                    by = dy;
                }
            }
        }
        if best == here {
            return Vec2::ZERO;
        }
        let goal = vec2(((x + bx) as f32 + 0.5) * TILE, ((y + by) as f32 + 0.5) * TILE);
        (goal - pos).normalized()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wraps `interior` in a wall border.
    fn room(interior: &[&str]) -> Vec<String> {
        let w = interior[0].len();
        let wall = "#".repeat(w + 2);
        let mut v = vec![wall.clone()];
        v.extend(interior.iter().map(|r| format!("#{r}#")));
        v.push(wall);
        v
    }

    fn open_room() -> Vec<String> {
        room(&[
            "............",
            ".S........S.",
            "............",
            "............",
            "............",
            "......P.....",
            "............",
            "............",
            "............",
            "............",
        ])
    }

    #[test]
    fn enemy_table_is_consistent() {
        for (i, d) in ENEMIES.iter().enumerate() {
            assert!(d.radius > 0.0 && d.hp > 0.0 && d.speed > 0.0 && d.accel > 0.0 && d.mass > 0.0, "enemy {i}");
            assert!(d.cost > 0 && d.weight > 0 && d.min_wave >= 1, "enemy {i}");
            assert!((0.0..=1.0).contains(&d.drop_chance), "enemy {i}");
            match d.behavior {
                Behavior::Kite => {
                    assert!(d.keep_distance > 0.0 && d.fire_interval > 0.0 && d.bullet_speed > 0.0, "enemy {i}")
                }
                Behavior::Charge => {
                    assert!(d.windup > 0.0 && d.dash_speed > 0.0 && d.dash_time > 0.0 && d.recover > 0.0, "enemy {i}")
                }
                Behavior::Chase => {}
            }
            if d.split_into > 0 {
                assert!(d.split_type < ENEMY_TYPES && d.split_type != i, "enemy {i} would split into itself forever");
            }
        }
        for (k, def) in PICKUPS.iter().enumerate() {
            assert_eq!(PICKUP_KINDS[k].def().color, def.color, "PICKUP_KINDS[{k}] must index PICKUPS[{k}]");
            assert!(def.weight > 0 && def.color <= 0xFF_FFFF);
        }
    }

    #[test]
    fn wave_budget_grows_and_respects_difficulty() {
        let mut prev = 0;
        for w in 1..30 {
            let b = wave_budget(w, 1.0);
            assert!(b >= prev, "wave {w}");
            prev = b;
        }
        assert!(wave_budget(5, 2.0) > wave_budget(5, 1.0));
        assert_eq!(wave_budget(0, 1.0), wave_budget(1, 1.0), "wave numbers below 1 count as wave 1");
        assert!(wave_budget(1, 0.0) >= 1, "a zero difficulty still plans something");
        assert!(wave_budget(1, -5.0) >= 1);
    }

    #[test]
    fn plan_wave_obeys_its_guarantees() {
        for wave in 1..=40 {
            for difficulty in [0.25, 1.0, 4.0] {
                let mut rng = Rng::new(1000 + wave as u64);
                let plan = plan_wave(wave, difficulty, 36, &mut rng);
                assert!(!plan.is_empty() && plan.len() <= 36);
                let mut cost = 0;
                for &t in &plan {
                    assert!(ENEMIES[t].min_wave <= wave || t == 0, "type {t} too early in wave {wave}");
                    cost += ENEMIES[t].cost;
                }
                assert!(cost <= wave_budget(wave, difficulty).max(1) || plan.len() == 1, "wave {wave} overspent");
            }
        }
    }

    #[test]
    fn plan_wave_is_deterministic_and_honours_the_unit_cap() {
        let a = plan_wave(9, 1.0, 36, &mut Rng::new(5));
        let b = plan_wave(9, 1.0, 36, &mut Rng::new(5));
        assert_eq!(a, b);
        assert_eq!(plan_wave(30, 4.0, 3, &mut Rng::new(5)).len(), 3);
        assert_eq!(plan_wave(30, 4.0, 0, &mut Rng::new(5)).len(), 1, "a cap below 1 still allows one unit");
    }

    #[test]
    fn early_waves_only_contain_drones() {
        let plan = plan_wave(1, 1.0, 36, &mut Rng::new(3));
        assert!(plan.iter().all(|&t| t == 0));
    }

    #[test]
    fn the_built_in_map_is_valid() {
        let m = parse_map(&default_map_rows()).expect("default map");
        assert_eq!((m.cols, m.nrows), (44, 28));
        assert_eq!(m.spawns.len(), 8);
        assert_eq!(m.player, vec2(22.5 * TILE, 14.5 * TILE));
    }

    #[test]
    fn map_validation_names_the_problem() {
        let ok = open_room();
        assert!(parse_map(&ok).is_ok());

        let too_few: Vec<String> = ok[..5].to_vec();
        assert!(parse_map(&too_few).unwrap_err().contains("rows"));

        let mut ragged = ok.clone();
        ragged[3].push('.');
        assert!(parse_map(&ragged).unwrap_err().starts_with("row 4 is 15 columns wide, expected 14"));

        let mut bad_tile = ok.clone();
        bad_tile[4] = bad_tile[4].replace('.', "x");
        let e = parse_map(&bad_tile).unwrap_err();
        assert!(e.contains("row 5, column 2") && e.contains("unknown tile 'x'"), "{e}");

        let mut open_border = ok.clone();
        open_border[0] = open_border[0].replacen('#', ".", 1);
        assert!(parse_map(&open_border).unwrap_err().contains("border"));

        let mut no_player = ok.clone();
        no_player[6] = no_player[6].replace('P', ".");
        assert!(parse_map(&no_player).unwrap_err().contains("exactly one 'P'"));

        let mut two_players = ok.clone();
        two_players[7] = two_players[7].replacen('.', "P", 1);
        assert!(parse_map(&two_players).unwrap_err().contains("found 2"));

        let mut one_spawn = ok.clone();
        one_spawn[2] = one_spawn[2].replace('S', ".");
        assert!(parse_map(&one_spawn).unwrap_err().contains("at least two 'S'"));
    }

    #[test]
    fn unreachable_spawns_are_rejected() {
        let walled = room(&[
            "....#.......",
            ".S..#.....S.",
            "....#.......",
            "....#.......",
            "....#.......",
            "....#.P.....",
            "....#.......",
            "....#.......",
            "....#.......",
            "....#.......",
        ]);
        let e = parse_map(&walled).unwrap_err();
        assert!(e.contains("row 3, column 3") && e.contains("cannot be reached"), "{e}");
    }

    #[test]
    fn map_files_tolerate_crlf_and_trailing_blank_lines() {
        let dir = std::env::temp_dir().join(format!("prism_arena_map_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.txt");
        let text = open_room().join("\r\n") + "\r\n\r\n\r\n";
        std::fs::write(&path, text).unwrap();
        let rows = load_map_file(path.to_str().unwrap()).unwrap();
        assert_eq!(rows, open_room());
        assert!(parse_map(&rows).is_ok());

        std::fs::write(&path, "\n\n").unwrap();
        assert!(load_map_file(path.to_str().unwrap()).unwrap_err().contains("is empty"));
        assert!(load_map_file(dir.join("missing.txt").to_str().unwrap()).unwrap_err().contains("cannot open"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn flow_field_distances_and_directions() {
        let m = parse_map(&open_room()).unwrap();
        let mut f = FlowField::default();
        f.build(&m, 7, 6);
        assert_eq!((f.target_x(), f.target_y()), (7, 6));
        assert_eq!(f.at(7, 6), 0);
        assert_eq!(f.at(8, 6), 1);
        assert_eq!(f.at(0, 0), -1, "walls have no distance");
        assert_eq!(f.at(-1, 3), -1);
        assert_eq!(f.at(99, 3), -1);
        // From the left of the target the best step is to the right.
        let d = f.direction(vec2(2.5 * TILE, 6.5 * TILE));
        assert!(d.x > 0.99 && d.y.abs() < 1e-5, "{d:?}");
        // On the target tile there is nothing to do.
        assert_eq!(f.direction(vec2(7.5 * TILE, 6.5 * TILE)), Vec2::ZERO);
    }

    #[test]
    fn flow_field_routes_around_walls_and_never_cuts_corners() {
        let m = parse_map(&room(&[
            "............",
            ".S........S.",
            "....######..",
            "............",
            "............",
            "......P.....",
            "............",
            "............",
            "............",
            "............",
        ]))
        .unwrap();
        let mut f = FlowField::default();
        f.build(&m, 3, 9); // below-left of the wall
        // An enemy directly above the wall must not head straight down into it.
        let d = f.direction(vec2(6.5 * TILE, 2.5 * TILE));
        assert!(d.y.abs() < 0.9 || d.x.abs() > 0.1, "{d:?}");
        let here = f.at(6, 2);
        assert!(here > 0);
        // Walking the field always ends on the target.
        let mut p = vec2(6.5 * TILE, 2.5 * TILE);
        for _ in 0..200 {
            let d = f.direction(p);
            if d == Vec2::ZERO {
                break;
            }
            p += d * 6.0;
        }
        assert_eq!(((p.x / TILE) as i32, (p.y / TILE) as i32), (3, 9));
    }

    #[test]
    fn flow_field_with_a_wall_target_has_no_directions() {
        let m = parse_map(&open_room()).unwrap();
        let mut f = FlowField::default();
        f.build(&m, 0, 0);
        assert_eq!(f.target_x(), -1);
        assert_eq!(f.direction(vec2(100.0, 100.0)), Vec2::ZERO);
        f.build(&m, -3, 2);
        assert_eq!(f.target_x(), -1);
    }
}
