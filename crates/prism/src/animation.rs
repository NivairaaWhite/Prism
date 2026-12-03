//! Sprite-sheet animation. An [`Animator`] drives the `src` rectangle of the entity's [`Sprite`]
//! from a regular grid of equally sized frames.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use crate::components::Sprite;
use crate::ecs::World;
use crate::types::{IRect, minf};

#[derive(Clone, Debug, PartialEq)]
pub struct AnimClip {
    pub name: String,
    /// Inclusive frame indices (row-major in the grid).
    pub first: i32,
    pub last: i32,
    pub fps: f32,
    pub looping: bool,
}

impl AnimClip {
    pub fn new(name: &str, first: i32, last: i32, fps: f32, looping: bool) -> Self {
        AnimClip { name: name.to_owned(), first, last, fps, looping }
    }
}

/// The clips of one or many [`Animator`]s. Cloning is a reference-count bump, so a game that spawns many
/// animated entities builds its clips once and hands every spawn the same set without allocating; the first
/// edit of a shared set (`push`, `clear`, writing through `DerefMut`) gives that animator its own copy. An empty
/// set holds nothing, so `Animator::default()` does not allocate either.
///
/// It reads like a slice (`len`, `iter`, indexing, `get`, `is_empty`) and can be built from a `Vec`.
#[derive(Clone, Debug, Default)]
pub struct Clips(Option<Arc<Vec<AnimClip>>>);

impl Clips {
    pub fn new() -> Self {
        Clips(None)
    }

    pub fn push(&mut self, clip: AnimClip) {
        Arc::make_mut(self.0.get_or_insert_with(Default::default)).push(clip);
    }

    /// Removes every clip. Other animators sharing this set keep theirs.
    pub fn clear(&mut self) {
        self.0 = None;
    }
}

impl PartialEq for Clips {
    fn eq(&self, other: &Clips) -> bool {
        **self == **other
    }
}

impl Deref for Clips {
    type Target = [AnimClip];
    fn deref(&self) -> &[AnimClip] {
        self.0.as_deref().map_or(&[], |v| v.as_slice())
    }
}

impl DerefMut for Clips {
    fn deref_mut(&mut self) -> &mut [AnimClip] {
        match &mut self.0 {
            Some(v) => Arc::make_mut(v).as_mut_slice(),
            None => &mut [],
        }
    }
}

impl From<Vec<AnimClip>> for Clips {
    fn from(v: Vec<AnimClip>) -> Self {
        if v.is_empty() { Clips(None) } else { Clips(Some(Arc::new(v))) }
    }
}

impl FromIterator<AnimClip> for Clips {
    fn from_iter<I: IntoIterator<Item = AnimClip>>(iter: I) -> Self {
        iter.into_iter().collect::<Vec<_>>().into()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Animator {
    pub clips: Clips,
    /// Frames per row in the sheet.
    pub columns: i32,
    pub frame_w: i32,
    pub frame_h: i32,
    /// Where the sheet starts inside its texture: `0, 0` for a stand-alone sheet; set it to the
    /// sheet's `AtlasRegion::src.x/y` when the sheet was packed into an atlas.
    pub origin_x: i32,
    pub origin_y: i32,

    /// Index of the playing clip, or `-1` before the first `play`.
    pub current: i32,
    pub time: f32,
    /// Current frame index in the sheet.
    pub frame: i32,
    pub finished: bool,
}

impl Default for Animator {
    fn default() -> Self {
        Animator {
            clips: Clips::new(),
            columns: 1,
            frame_w: 16,
            frame_h: 16,
            origin_x: 0,
            origin_y: 0,
            current: -1,
            time: 0.0,
            frame: 0,
            finished: false,
        }
    }
}

impl Animator {
    pub fn add_clip(&mut self, clip: AnimClip) {
        self.clips.push(clip);
    }

    /// Switches clips; does nothing if already playing it. Unknown names are ignored.
    pub fn play(&mut self, name: &str) {
        self.play_inner(name, false);
    }

    /// Like [`play`](Self::play) but rewinds even if the clip is already playing.
    pub fn restart(&mut self, name: &str) {
        self.play_inner(name, true);
    }

    fn play_inner(&mut self, name: &str, restart: bool) {
        if let Some(i) = self.clips.iter().position(|c| c.name == name) {
            self.play_index(i, restart);
        }
    }

    fn play_index(&mut self, i: usize, restart: bool) {
        let i = i as i32;
        if i != self.current || restart {
            self.current = i;
            self.time = 0.0;
            self.finished = false;
        }
    }

    /// Name of the playing clip, or `""`.
    pub fn current_name(&self) -> &str {
        usize::try_from(self.current).ok().and_then(|i| self.clips.get(i)).map_or("", |c| c.name.as_str())
    }

    pub fn advance(&mut self, dt: f32) {
        if self.clips.is_empty() {
            return;
        }
        if self.current < 0 {
            self.play_index(0, false);
        }
        if self.current >= self.clips.len() as i32 {
            self.current = 0; // clips were edited after play()
        }
        let c = &self.clips[self.current as usize];
        if !self.finished && dt.is_finite() && dt > 0.0 {
            self.time += dt;
        }
        let n = (c.last - c.first + 1).max(1);
        let pos = self.time * c.fps;
        let mut idx = if pos.is_finite() && pos > 0.0 { minf(pos, 1.0e9) as i32 } else { 0 };
        if c.looping {
            idx %= n;
        } else if idx >= n {
            idx = n - 1;
            self.finished = true;
        }
        self.frame = c.first + idx;
    }

    /// Source rectangle of the current frame. A zero or negative column count counts as one.
    pub fn source_rect(&self) -> IRect {
        let cols = if self.columns > 0 { self.columns } else { 1 };
        let f = self.frame.max(0);
        IRect::new(
            self.origin_x + (f % cols) * self.frame_w,
            self.origin_y + (f / cols) * self.frame_h,
            self.frame_w,
            self.frame_h,
        )
    }
}

/// Advances every [`Animator`] and writes the resulting source rect into its [`Sprite`].
pub fn update_animations(world: &mut World, dt: f32) {
    world.each::<(&mut Animator, &mut Sprite)>(|_, (a, s)| {
        a.advance(dt);
        if !a.clips.is_empty() {
            s.src = a.source_rect();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet() -> Animator {
        let mut a = Animator { columns: 4, frame_w: 10, frame_h: 20, origin_x: 100, ..Default::default() };
        a.add_clip(AnimClip::new("run", 2, 5, 10.0, true));
        a.add_clip(AnimClip::new("jump", 6, 7, 10.0, false));
        a
    }

    #[test]
    fn loops_and_maps_frames_to_grid_cells() {
        let mut a = sheet();
        a.play("run");
        a.advance(0.0);
        assert_eq!(a.frame, 2);
        assert_eq!(a.source_rect(), IRect::new(120, 0, 10, 20));
        a.advance(0.25);
        assert_eq!(a.frame, 4);
        a.advance(0.2); // 0.45s * 10 fps = frame index 4 -> wraps to 0
        assert_eq!(a.frame, 2);
        a.play("jump");
        a.advance(0.15);
        assert_eq!(a.frame, 7); // 0.15 s * 10 fps = index 1 of a 2-frame clip starting at 6
        assert_eq!(a.source_rect(), IRect::new(100 + 3 * 10, 20, 10, 20));
    }

    #[test]
    fn one_shot_clips_finish_on_the_last_frame() {
        let mut a = sheet();
        a.play("jump");
        a.advance(5.0);
        assert!(a.finished);
        assert_eq!(a.frame, 7);
        a.advance(1.0);
        assert_eq!(a.frame, 7);
        a.play("jump"); // already playing: no rewind
        assert!(a.finished);
        a.restart("jump");
        assert!(!a.finished && a.time == 0.0);
        assert_eq!(a.current_name(), "jump");
    }

    #[test]
    fn shared_clips_copy_on_write() {
        let set: Clips = vec![AnimClip::new("a", 0, 1, 4.0, true), AnimClip::new("b", 2, 3, 4.0, false)].into();
        let mut one = Animator { clips: set.clone(), ..Default::default() };
        let two = Animator { clips: set.clone(), ..Default::default() };
        assert!(Arc::ptr_eq(one.clips.0.as_ref().unwrap(), two.clips.0.as_ref().unwrap()), "cloning shares the clips");
        one.clips[0].fps = 99.0; // writing gives `one` its own copy
        assert_eq!(one.clips[0].fps, 99.0);
        assert_eq!(two.clips[0].fps, 4.0);
        assert_eq!(set[0].fps, 4.0);
        let mut three = Animator { clips: set.clone(), ..Default::default() };
        three.clips.clear(); // clearing one animator leaves the others alone
        assert!(three.clips.is_empty());
        assert_eq!(two.clips.len(), 2);
        three.add_clip(AnimClip::new("c", 0, 0, 1.0, true));
        assert_eq!(three.clips.len(), 1);
        assert_eq!(set.len(), 2);
    }

    #[test]
    fn tolerates_degenerate_input() {
        let mut a = Animator { columns: 0, ..Default::default() };
        a.advance(1.0); // no clips: nothing happens
        a.add_clip(AnimClip::new("x", 3, 1, f32::NAN, true)); // reversed range, NaN fps
        a.advance(f32::NAN);
        a.advance(-1.0);
        assert_eq!(a.frame, 3);
        assert_eq!(a.source_rect(), IRect::new(0, 3 * 16, 16, 16), "zero columns count as a single column");
        a.clips.clear();
        a.current = 5; // clips edited after play(): no out-of-range access
        a.advance(1.0);
        a.add_clip(AnimClip::new("y", 0, 0, 1.0, true));
        a.advance(1.0);
        assert_eq!(a.current, 0);
        a.play("missing");
        assert_eq!(a.current_name(), "y");
    }
}
