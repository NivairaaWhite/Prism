//! Prism Arena: game data. Everything here is plain data or a pure function with no dependency on
//! the engine's `World`/`Renderer`, so it can be tested in isolation and changed without touching
//! game logic:
//!
//! * to add an enemy:  add a block to `data/arena/arena.balance` and a picture `art/enemyN.png` (see [`Rules`])
//! * to add a pickup:  add a [`PickupKind`] and a `pickup` line to `arena.balance`, handle it in `PlayScene::collect`
//! * to add a map:     write an ASCII file and pass `--map file.txt` (`#` wall, `.` floor,
//!   `P` player start, `S` enemy spawn point; validated on load)

use std::fs;

use prism::diag::{ParseError, column_of};
use prism::impl_load;
use prism::prelude::*;
use prism::textfmt::{Doc, Fields, Pair, Tok, Value, expect_words};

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Behavior {
    /// Run straight at the player.
    #[default]
    Chase,
    /// Hold a distance, strafe, shoot when there is a clear line of sight.
    Kite,
    /// Approach, telegraph, dash in a straight line, recover.
    Charge,
}

#[derive(Clone, Copy, Debug, Default)]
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
    /// Used for particles.
    pub color: Rgb,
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

// ───────────────────────────── pickups ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickupKind {
    Health,
    Rapid,
    Spread,
    Nova,
}

pub const PICKUP_KINDS: [PickupKind; 4] = [PickupKind::Health, PickupKind::Rapid, PickupKind::Spread, PickupKind::Nova];

/// What `arena.balance` calls each kind, in the order of [`PICKUP_KINDS`].
const PICKUP_NAMES: [&str; 4] = ["health", "rapid", "spread", "nova"];

#[derive(Clone, Copy, Debug, Default)]
pub struct PickupDef {
    pub color: Rgb,
    /// Seconds of effect (0 = instant).
    pub duration: f32,
    pub weight: i32,
}

// ───────────────────────────── tuning ─────────────────────────────

#[derive(Clone, Copy, Debug, Default)]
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

// ───────────────────────────── the numbers: arena.balance ─────────────────────────────

/// The most kinds of enemy a balance file may define (each needs its own `art/enemyN.png`).
pub const MAX_ENEMY_KINDS: usize = 16;

/// A colour written `#RRGGBB`, kept as `0xRRGGBB`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb(pub u32);

impl Value for Rgb {
    const EXPECTED: &'static str = "a colour, #RRGGBB";
    const EXAMPLE: &'static str = "#FFB703";
    fn parse(s: &str) -> Option<Rgb> {
        let hex = s.strip_prefix('#')?;
        (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| Rgb(u32::from_str_radix(hex, 16).unwrap_or(0)))
    }
}

impl Value for Behavior {
    const EXPECTED: &'static str = "chase, kite or charge";
    const EXAMPLE: &'static str = "chase";
    fn parse(s: &str) -> Option<Behavior> {
        Some(match s {
            "chase" => Behavior::Chase,
            "kite" => Behavior::Kite,
            "charge" => Behavior::Charge,
            _ => return None,
        })
    }
}

impl_load!(Tuning {
    player_radius,
    player_hp,
    player_speed,
    player_accel,
    fire_interval,
    bullet_speed,
    bullet_damage,
    bullet_life,
    bullet_radius,
    dash_speed,
    dash_time,
    dash_cooldown,
    dash_invuln,
    hurt_invuln,
    max_enemies,
    max_wave_units,
    intermission,
    pickup_life,
});

impl_load!(EnemyDef {
    behavior,
    radius,
    hp,
    speed,
    accel,
    mass,
    contact_damage,
    score,
    cost,
    min_wave,
    weight,
    color,
    drop_chance,
    keep_distance,
    fire_interval,
    bullet_speed,
    bullet_damage,
    windup,
    dash_speed,
    dash_time,
    recover,
    split_into,
});

impl_load!(PickupDef { color, duration, weight });

/// Every number the game plays by: the contents of `arena.balance`.
#[derive(Clone, Debug)]
pub struct Rules {
    pub tuning: Tuning,
    /// Row N is enemy kind N, drawn by `art/enemyN.png`.
    pub enemies: Vec<EnemyDef>,
    /// Indexed by `PickupKind as usize`.
    pub pickups: Vec<PickupDef>,
}

/// What an enemy's numbers must satisfy: the setting at fault and what is wrong with it.
fn check_enemy(d: &EnemyDef) -> Result<(), (&'static str, &'static str)> {
    for (key, v) in [("radius", d.radius), ("hp", d.hp), ("speed", d.speed), ("accel", d.accel), ("mass", d.mass)] {
        if v <= 0.0 {
            return Err((key, "must be more than 0"));
        }
    }
    if d.cost < 1 || d.weight < 1 || d.min_wave < 1 {
        return Err(("cost", "must be at least 1, and so must weight and min_wave"));
    }
    if !(0.0..=1.0).contains(&d.drop_chance) {
        return Err(("drop_chance", "must be from 0 to 1"));
    }
    match d.behavior {
        Behavior::Kite if d.keep_distance <= 0.0 || d.fire_interval <= 0.0 || d.bullet_speed <= 0.0 => {
            Err(("behavior", "kite needs keep_distance, fire_interval and bullet_speed above 0"))
        }
        Behavior::Charge if d.windup <= 0.0 || d.dash_speed <= 0.0 || d.dash_time <= 0.0 || d.recover <= 0.0 => {
            Err(("behavior", "charge needs windup, dash_speed, dash_time and recover above 0"))
        }
        _ => Ok(()),
    }
}

impl Rules {
    /// Reads a balance file. Every mistake is reported with its place and a fix; nothing is guessed (a missing tuning
    /// number is an error, not a zero).
    ///
    /// # Errors
    /// A [`ParseError`] for the first problem found.
    pub fn parse(file: &str, text: &str) -> Result<Rules, ParseError> {
        let doc = Doc::parse(file, text, &[("balance", 1)])?;
        let blocks = doc.blocks()?;
        let names: Vec<&str> = blocks
            .iter()
            .filter(|(h, _)| h.toks[0].text == "enemy")
            .filter_map(|(h, _)| h.toks.get(1).map(|t| t.text.as_str()))
            .collect();
        let content = Content::new(); // only because `Load` asks for one
        let (mut tuning, mut enemies) = (None, Vec::new());
        let mut pickups: [Option<PickupDef>; 4] = [None; 4];
        for (head, lines) in &blocks {
            let word = &head.toks[0];
            // the block's settings may follow its name on the same line, and continue on indented lines under it
            let named = if word.text == "tuning" { 1 } else { 2 };
            if head.toks.len() < named {
                expect_words(head, named, &format!("{} NAME", word.text))?;
            }
            let toks: Vec<Tok> = head.toks[named.min(head.toks.len())..]
                .iter()
                .chain(lines.iter().flat_map(|l| &l.toks))
                .cloned()
                .collect();
            let pairs = Pair::parse_all(&toks)?;
            match word.text.as_str() {
                "tuning" => {
                    let mut f = Fields::new("tuning", word, &pairs);
                    let t = Tuning::load(&mut f, &content)?;
                    f.finish()?;
                    let t_values = [
                        t.player_radius,
                        t.player_hp,
                        t.player_speed,
                        t.player_accel,
                        t.fire_interval,
                        t.bullet_speed,
                        t.bullet_damage,
                        t.bullet_life,
                        t.bullet_radius,
                        t.dash_speed,
                        t.dash_time,
                        t.dash_cooldown,
                        t.dash_invuln,
                        t.hurt_invuln,
                        t.max_enemies as f32,
                        t.max_wave_units as f32,
                        t.intermission,
                        t.pickup_life,
                    ];
                    if t_values.iter().any(|&v| v <= 0.0) {
                        return Err(word.error(
                            "a number of tuning is missing or not above 0",
                            "give every setting a value above 0 (see the other games' files)",
                        ));
                    }
                    if tuning.replace(t).is_some() {
                        return Err(word.error("there is more than one tuning block", "keep one"));
                    }
                }
                "enemy" => {
                    let mut f = Fields::new("enemy", word, &pairs);
                    let mut d = EnemyDef::load(&mut f, &content)?;
                    if let Some(target) = f.word("split_type") {
                        let Some(kind) = names.iter().position(|n| *n == target.text) else {
                            return Err(target.error(
                                format!("there is no enemy named '{}'", target.text),
                                prism::textfmt::one_of(&target.text, names.iter().copied()),
                            ));
                        };
                        d.split_type = kind;
                    }
                    f.finish()?;
                    if let Err((key, why)) = check_enemy(&d) {
                        return Err(f.error_at(
                            key,
                            format!("enemy {}: {key} {why}", head.toks[1].text),
                            "change the number",
                        ));
                    }
                    if d.split_into > 0 && d.split_type == enemies.len() {
                        return Err(f.error_at("split_type", "an enemy cannot split into itself", "name another kind"));
                    }
                    enemies.push(d);
                }
                "pickup" => {
                    let name = &head.toks[1];
                    let Some(k) = PICKUP_NAMES.iter().position(|n| *n == name.text) else {
                        return Err(name.error(
                            format!("'{}' is not a kind of pickup", name.text),
                            prism::textfmt::one_of(&name.text, PICKUP_NAMES),
                        ));
                    };
                    let mut f = Fields::new("pickup", word, &pairs);
                    let p = PickupDef::load(&mut f, &content)?;
                    f.finish()?;
                    if p.weight < 1 {
                        return Err(f.error_at("weight", "must be at least 1", "give the pickup a weight"));
                    }
                    pickups[k] = Some(p);
                }
                other => {
                    let fix = prism::textfmt::one_of(other, ["tuning", "enemy", "pickup"]);
                    return Err(word.error(format!("'{other}' is not a block this file has"), fix));
                }
            }
        }
        let missing = |what: &str| ParseError::whole(file, format!("has no {what}"), format!("add a {what} block"));
        let tuning = tuning.ok_or_else(|| missing("tuning"))?;
        if enemies.is_empty() || enemies.len() > MAX_ENEMY_KINDS {
            return Err(ParseError::whole(
                file,
                format!("has {} enemy blocks", enemies.len()),
                format!("define 1 to {MAX_ENEMY_KINDS}"),
            ));
        }
        let mut found = Vec::new();
        for (k, p) in pickups.iter().enumerate() {
            found.push(p.ok_or_else(|| missing(&format!("`pickup {}` line", PICKUP_NAMES[k])))?);
        }
        Ok(Rules { tuning, enemies, pickups: found })
    }
}

/// The arena's own numbers, the file the game starts from (for tests).
#[cfg(test)]
pub fn builtin_rules() -> Rules {
    Rules::parse("arena.balance", include_str!("../../data/arena/arena.balance")).unwrap_or_else(|e| panic!("{e}"))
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
pub fn plan_wave(enemies: &[EnemyDef], wave: i32, difficulty: f32, max_units: i32, rng: &mut Rng) -> Vec<usize> {
    let mut plan = Vec::new();
    plan_wave_into(enemies, wave, difficulty, max_units, rng, &mut plan);
    plan
}

/// [`plan_wave`] into a caller-owned list (cleared first), so planning a wave reuses the list's allocation.
pub fn plan_wave_into(
    enemies: &[EnemyDef],
    wave: i32,
    difficulty: f32,
    max_units: i32,
    rng: &mut Rng,
    plan: &mut Vec<usize>,
) {
    plan.clear();
    let mut budget = wave_budget(wave, difficulty);
    let limit = max_units.max(1) as usize;
    while plan.len() < limit {
        let mut total = 0;
        let mut candidates = [0usize; MAX_ENEMY_KINDS];
        let mut n = 0;
        for (t, def) in enemies.iter().enumerate() {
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
            pick -= enemies[c].weight;
            if pick < 0 {
                chosen = c;
                break;
            }
        }
        plan.push(chosen);
        budget -= enemies[chosen].cost;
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

/// Which frame of the player's sheet (`frames` of them, frame 0 aiming right, then clockwise) shows aiming at `angle`.
pub fn player_frame_for(angle: f32, frames: i32) -> i32 {
    let f = (angle / (TAU / frames as f32)).round() as i32;
    f.rem_euclid(frames)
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

    /// The arena's own map, the file the game starts from.
    fn default_map_rows() -> Vec<String> {
        include_str!("../../data/arena/default.map").lines().map(str::to_owned).collect()
    }

    #[test]
    fn player_frames_wrap_around() {
        assert_eq!(player_frame_for(0.0, 16), 0);
        assert_eq!(player_frame_for(PI, 16), 8);
        assert_eq!(player_frame_for(-PI * 0.5, 16), 12);
        assert_eq!(player_frame_for(TAU, 16), 0);
        assert_eq!(player_frame_for(-0.01, 16), 0);
        for k in -40..40 {
            assert!((0..16).contains(&player_frame_for(k as f32 * 0.37, 16)));
        }
    }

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

    /// The file as it is, with `from` changed to `to` once.
    fn edited(from: &str, to: &str) -> String {
        let text = include_str!("../../data/arena/arena.balance");
        assert!(text.contains(from), "{from}");
        text.replacen(from, to, 1)
    }

    fn error_of(text: &str) -> String {
        Rules::parse("arena.balance", text).expect_err("should be refused").to_string()
    }

    #[test]
    fn the_balance_file_is_consistent() {
        let r = builtin_rules();
        assert_eq!(r.enemies.len(), 5);
        assert_eq!(r.pickups.len(), 4);
        assert_eq!(r.enemies[0].behavior, Behavior::Chase);
        assert_eq!(r.enemies[2].behavior, Behavior::Kite);
        assert_eq!(r.enemies[4].behavior, Behavior::Charge);
        assert_eq!((r.enemies[3].split_into, r.enemies[3].split_type), (3, 0), "the splitter breaks into drones");
        assert_eq!(r.enemies[0].color, Rgb(0xFF4D5E));
        assert_eq!(PICKUP_KINDS[PickupKind::Rapid as usize], PickupKind::Rapid);
        assert_eq!(
            (r.pickups[PickupKind::Rapid as usize].color, r.pickups[PickupKind::Rapid as usize].duration),
            (Rgb(0xFFE14D), 10.0)
        );
        assert_eq!((r.tuning.player_hp, r.tuning.max_enemies), (100.0, 60));
    }

    #[test]
    fn a_bad_balance_file_is_refused_with_its_place_and_a_fix() {
        let e = error_of(&edited("hp=14", "hp=0"));
        assert!(
            e.contains("arena.balance:") && e.contains("enemy brute") && e.contains("hp") && e.contains("more than 0"),
            "{e}"
        );
        let e = error_of(&edited("split_type=drone", "split_type=drone2"));
        assert!(e.contains("no enemy named 'drone2'") && e.contains("did you mean `drone`"), "{e}");
        let e = error_of(&edited("split_type=drone", "split_type=splitter"));
        assert!(e.contains("cannot split into itself"), "{e}");
        let e = error_of(&edited("keep_distance=230", "keep_distence=230"));
        assert!(e.contains("unknown setting 'keep_distence'") && e.contains("did you mean `keep_distance`"), "{e}");
        let e = error_of(&edited("color=#FF4D5E", "color=red"));
        assert!(e.contains("color must be a colour, #RRGGBB, found 'red'"), "{e}");
        let e = error_of(&edited("pickup nova ", "pickup nuva "));
        assert!(e.contains("'nuva' is not a kind of pickup") && e.contains("did you mean `nova`"), "{e}");
        let e = error_of(&edited("behavior=kite", "behavior=hide"));
        assert!(e.contains("'hide' is not") || e.contains("must be chase, kite or charge"), "{e}");
        let e = error_of(&edited("player_hp=100", "player_hq=100"));
        assert!(e.contains("unknown setting 'player_hq'"), "{e}");
        let e = error_of(&edited("  player_radius=11 ", "  "));
        assert!(e.contains("tuning") && e.contains("missing"), "{e}");
        let e = error_of("prism balance 1\n");
        assert!(e.contains("has no tuning"), "{e}");
        let e = error_of("prism balance 1\nboss x\n");
        assert!(e.contains("'boss' is not a block this file has"), "{e}");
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
                let enemies = builtin_rules().enemies;
                let mut rng = Rng::new(1000 + wave as u64);
                let plan = plan_wave(&enemies, wave, difficulty, 36, &mut rng);
                assert!(!plan.is_empty() && plan.len() <= 36);
                let mut cost = 0;
                for &t in &plan {
                    assert!(enemies[t].min_wave <= wave || t == 0, "type {t} too early in wave {wave}");
                    cost += enemies[t].cost;
                }
                assert!(cost <= wave_budget(wave, difficulty).max(1) || plan.len() == 1, "wave {wave} overspent");
            }
        }
    }

    #[test]
    fn plan_wave_is_deterministic_and_honours_the_unit_cap() {
        let enemies = builtin_rules().enemies;
        let a = plan_wave(&enemies, 9, 1.0, 36, &mut Rng::new(5));
        let b = plan_wave(&enemies, 9, 1.0, 36, &mut Rng::new(5));
        assert_eq!(a, b);
        assert_eq!(plan_wave(&enemies, 30, 4.0, 3, &mut Rng::new(5)).len(), 3);
        assert_eq!(plan_wave(&enemies, 30, 4.0, 0, &mut Rng::new(5)).len(), 1, "a cap below 1 still allows one unit");
    }

    #[test]
    fn early_waves_only_contain_drones() {
        let plan = plan_wave(&builtin_rules().enemies, 1, 1.0, 36, &mut Rng::new(3));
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

    /// The pictures are files an artist can repaint, so no test pins their pixels. What must hold is their geometry:
    /// `arena.clips` cuts the sheets into frames of a fixed size, and the game draws one picture per enemy kind.
    #[test]
    fn the_arena_art_files_have_the_sheet_geometry_the_clips_expect() {
        let size = |name: &str| {
            let file = format!("{}/data/arena/art/{name}.png", env!("CARGO_MANIFEST_DIR"));
            let img = prism::image::Image::decode_png(&std::fs::read(&file).unwrap_or_else(|e| panic!("{file}: {e}")))
                .unwrap();
            (img.width, img.height)
        };
        assert_eq!(size("player"), (16 * 16, 16), "16 aiming directions of 16x16");
        for t in 0..builtin_rules().enemies.len() {
            assert_eq!(size(&format!("enemy{t}")), (4 * 24, 24), "enemy{t}: walk, walk, hit flash, wind-up");
            let name = format!("art/enemy{t}.png");
            assert!(super::super::FILES.iter().any(|(n, _)| *n == name), "add {name} to FILES in arena/mod.rs");
        }
        for k in 0..PICKUP_KINDS.len() {
            assert_eq!(size(&format!("pickup{k}")), (2 * 12, 12), "pickup{k}: two frames of 12x12");
        }
        for v in 0..4 {
            assert_eq!(size(&format!("floor{v}")), (16, 16), "floor{v}");
        }
        for tile in ["wall", "marker"] {
            assert_eq!(size(tile), (16, 16), "{tile}");
        }
        assert_eq!(size("bullet_player"), (8, 8));
        assert_eq!(size("bullet_enemy"), (8, 8));
    }

    /// Sounds are files like the pictures: what must hold is that they decode, are mono and audible without clipping,
    /// and are compiled in (listed in `FILES`), so the program plays the same with and without `--data`.
    #[test]
    fn the_sound_files_decode_and_are_all_embedded() {
        let dir = format!("{}/data/arena/sfx", env!("CARGO_MANIFEST_DIR"));
        let mut count = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let sound = prism::audio::Sound::decode_wav(&name, &std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(sound.channels(), 1, "{name} is mono: the mixer pans it");
            let longest = if name == "music.wav" { 12.0 } else { 1.0 };
            assert!((0.04..=longest).contains(&sound.seconds()), "{name} lasts {} s", sound.seconds());
            let peak = sound.samples().iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!((3000..32767).contains(&peak), "{name}: audible but not clipped, peak {peak}");
            assert!(super::super::FILES.iter().any(|(n, _)| *n == format!("sfx/{name}")), "sfx/{name} is not in FILES");
            count += 1;
        }
        assert_eq!(count, 9, "{dir} holds the sounds the game loads");
    }
}
