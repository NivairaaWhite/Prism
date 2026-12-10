//! Where files come from, and noticing when they change.
//!
//! An [`AssetSource`] reads a file by name: [`DirSource`] reads loose files from a folder (so a person can edit them
//! while the game runs), [`MemorySource`] holds bytes already in the program (`include_bytes!`, tests), and the
//! `.pak` reader of M5.3 is a third. Names are relative paths with `/` (`sprites/hero.png`); anything that could
//! leave the folder (`..`, a leading `/`, `\`, a drive letter) is refused.
//!
//! [`HotReload`] polls a list of files by modified time and size, so no file-watcher dependency is needed. A file
//! whose modified time is only moments old is also compared by contents (see [`AssetSource::is_fresh`]): a file
//! system's clock has a resolution (about 15 ms on Windows), so two edits close together can share one modified time,
//! and an edit that keeps the size would otherwise never be noticed. It only reports *which* files changed;
//! [`Content`](crate::content::Content) turns that into reloaded data and textures.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::diag::ParseError;
use crate::hash::{FNV_START, fnv1a};

/// The biggest file a source will hand out. A guard against a wrong path, not a limit anyone should meet.
pub const MAX_ASSET_BYTES: u64 = 64 << 20;

/// How long after its modified time a file on disk is still compared by contents. The coarsest clock in common use
/// is FAT's, two seconds; NTFS is about 15 ms, ext4 a few ms. A file older than this is trusted by its stamp.
const FRESH_FOR: Duration = Duration::from_secs(2);

/// Changes whenever a file's contents may have changed: (modified time in nanoseconds, size in bytes).
pub type Stamp = (u64, u64);

pub trait AssetSource {
    /// The file's bytes.
    fn read(&self, name: &str) -> Result<Vec<u8>, ParseError>;

    /// The stamp now, or `None` when the file cannot be read right now (missing, or an editor is mid-save).
    fn stamp(&self, name: &str) -> Option<Stamp>;

    /// True while `stamp` is so recent that a second edit could still carry the same stamp, because a file system's
    /// clock has a resolution. [`HotReload`] compares such a file by its contents ([`fingerprint`](Self::fingerprint))
    /// until the stamp is old enough to trust, and watches an old file by one `stat`. The default, for a source whose
    /// stamp changes on every edit, is never.
    fn is_fresh(&self, _stamp: Stamp) -> bool {
        false
    }

    /// A hash of the file's bytes, or `None` when it cannot be read right now.
    fn fingerprint(&self, name: &str) -> Option<u64> {
        self.read(name).ok().map(|bytes| fnv1a(FNV_START, &bytes))
    }

    fn read_text(&self, name: &str) -> Result<String, ParseError> {
        String::from_utf8(self.read(name)?).map_err(|e| {
            ParseError::whole(
                name,
                format!("is not text: invalid UTF-8 at byte {}", e.utf8_error().valid_up_to()),
                "save the file as UTF-8",
            )
        })
    }
}

/// A source chosen while the program runs (a folder, a pak or the files inside the program) is used the same way.
impl AssetSource for Box<dyn AssetSource> {
    fn read(&self, name: &str) -> Result<Vec<u8>, ParseError> {
        (**self).read(name)
    }

    fn stamp(&self, name: &str) -> Option<Stamp> {
        (**self).stamp(name)
    }

    fn is_fresh(&self, stamp: Stamp) -> bool {
        (**self).is_fresh(stamp)
    }

    fn fingerprint(&self, name: &str) -> Option<u64> {
        (**self).fingerprint(name)
    }
}

/// Refuses names that could reach outside the source.
pub fn check_name(name: &str) -> Result<(), ParseError> {
    let bad = |why: &str| {
        Err(ParseError::whole(
            name,
            format!("is not a valid asset name: {why}"),
            "use a relative path with `/`, like sprites/hero.png",
        ))
    };
    if name.is_empty() {
        return bad("it is empty");
    }
    if name.starts_with('/') || name.contains(['\\', ':', '\0']) {
        return bad("it is absolute or uses \\ or :");
    }
    if name.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return bad("it has an empty, `.` or `..` part");
    }
    Ok(())
}

/// Loose files under one folder.
pub struct DirSource {
    root: PathBuf,
}

impl DirSource {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        DirSource { root: root.into() }
    }
}

impl AssetSource for DirSource {
    fn read(&self, name: &str) -> Result<Vec<u8>, ParseError> {
        check_name(name)?;
        let path = self.root.join(name);
        let fail = |e: std::io::Error| {
            let fix = format!("check that {} exists", path.display());
            ParseError::whole(name, format!("cannot be read: {e}"), fix)
        };
        let len = std::fs::metadata(&path).map_err(fail)?.len();
        if len > MAX_ASSET_BYTES {
            return Err(ParseError::whole(
                name,
                format!("is {len} bytes, more than the limit of {MAX_ASSET_BYTES}"),
                "is it the right file?",
            ));
        }
        std::fs::read(&path).map_err(fail)
    }

    fn stamp(&self, name: &str) -> Option<Stamp> {
        check_name(name).ok()?;
        let meta = std::fs::metadata(self.root.join(name)).ok()?;
        let nanos = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
        Some((u64::try_from(nanos).unwrap_or(u64::MAX), meta.len()))
    }

    /// Modified within [`FRESH_FOR`] of now, or in the future (a clock that was set back counts as fresh too).
    fn is_fresh(&self, stamp: Stamp) -> bool {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        u128::from(stamp.0) + FRESH_FOR.as_nanos() > now
    }
}

/// Files held in memory. Every [`insert`](MemorySource::insert) gives the file a new stamp, so a change is noticed
/// exactly like a change on disk.
#[derive(Default)]
pub struct MemorySource {
    files: BTreeMap<String, (Vec<u8>, u64)>,
    version: u64,
}

impl MemorySource {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds or replaces a file.
    pub fn insert(&mut self, name: &str, bytes: impl Into<Vec<u8>>) -> &mut Self {
        self.version += 1;
        self.files.insert(name.to_owned(), (bytes.into(), self.version));
        self
    }
}

impl AssetSource for MemorySource {
    fn read(&self, name: &str) -> Result<Vec<u8>, ParseError> {
        match self.files.get(name) {
            Some((bytes, _)) => Ok(bytes.clone()),
            None => {
                let names = self.files.keys().map(String::as_str);
                Err(ParseError::whole(name, "is not in this set of files", crate::textfmt::one_of(name, names)))
            }
        }
    }

    fn stamp(&self, name: &str) -> Option<Stamp> {
        self.files.get(name).map(|(bytes, version)| (*version, bytes.len() as u64))
    }
}

/// Polls files for changes. Cheap: one `stat` per watched file, and only every [`interval`](HotReload::interval).
/// (A file modified in the last moments is read too, until its stamp can be trusted: see [`AssetSource::is_fresh`].)
pub struct HotReload {
    watched: Vec<Watched>,
    last_poll: Option<Instant>,
    /// Minimum time between polls (a quarter of a second: an edit shows well inside one second).
    pub interval: Duration,
}

struct Watched {
    name: String,
    stamp: Option<Stamp>,
    /// The stamp was fresh when last looked at, so an edit could have left it unchanged.
    racy: bool,
    /// The contents' hash at that look, kept only while `racy`.
    fingerprint: Option<u64>,
}

impl Default for HotReload {
    fn default() -> Self {
        HotReload { watched: Vec::new(), last_poll: None, interval: Duration::from_millis(250) }
    }
}

impl HotReload {
    /// Starts watching `name`, remembering its stamp now. Watching a name twice does nothing.
    pub fn watch(&mut self, source: &dyn AssetSource, name: &str) {
        if self.is_watching(name) {
            return;
        }
        let stamp = source.stamp(name);
        let racy = stamp.is_some_and(|s| source.is_fresh(s));
        let fingerprint = if racy { source.fingerprint(name) } else { None };
        self.watched.push(Watched { name: name.to_owned(), stamp, racy, fingerprint });
    }

    pub fn is_watching(&self, name: &str) -> bool {
        self.watched.iter().any(|w| w.name == name)
    }

    pub fn is_empty(&self) -> bool {
        self.watched.is_empty()
    }

    /// The files that changed since last time, in the order they were watched: their stamp differs, or they were
    /// too fresh to trust the stamp and their contents differ. A file that cannot be read right now is not reported
    /// (an editor that saves by delete-and-rename passes through that state).
    pub fn changed(&mut self, source: &dyn AssetSource) -> Vec<String> {
        let mut out = Vec::new();
        for w in &mut self.watched {
            let Some(now) = source.stamp(&w.name) else { continue };
            let moved = Some(now) != w.stamp;
            if !moved && !w.racy {
                continue; // the usual case, and the whole cost: an old file with the stamp it had
            }
            // Either the stamp moved, or it is the same but was fresh at the last look, so an edit may hide in it. One
            // more look after the stamp has aged catches an edit made just before it did.
            let fresh = source.is_fresh(now);
            let print = if fresh || w.racy { source.fingerprint(&w.name) } else { None };
            let edited = moved || matches!((w.fingerprint, print), (Some(a), Some(b)) if a != b);
            w.fingerprint = if fresh { print.or(w.fingerprint) } else { None };
            w.racy = fresh;
            w.stamp = Some(now);
            if edited {
                out.push(w.name.clone());
            }
        }
        out
    }

    /// [`changed`](HotReload::changed), but at most once per [`interval`](HotReload::interval) of `now`.
    pub fn poll(&mut self, source: &dyn AssetSource, now: Instant) -> Vec<String> {
        if self.watched.is_empty() || self.last_poll.is_some_and(|t| now.saturating_duration_since(t) < self.interval) {
            return Vec::new();
        }
        self.last_poll = Some(now);
        self.changed(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_leave_the_folder() {
        for ok in ["a.png", "sprites/hero.png", "a/b/c.scene", "a b.txt", "..a", "a.."] {
            assert!(check_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "/etc/passwd", "../x", "a/../b", "a/./b", "a//b", "a/", "C:/x", "a\\b", "a\0b", "."] {
            let e = check_name(bad).expect_err(bad);
            assert!(e.message.contains("not a valid asset name") && e.fix.contains("relative path"), "{bad}: {e}");
        }
        let src = DirSource::new(std::env::temp_dir());
        assert!(src.read("../secret").is_err() && src.stamp("../secret").is_none());
    }

    #[test]
    fn memory_source_reads_and_stamps() {
        let mut m = MemorySource::new();
        m.insert("a.txt", "one").insert("b.txt", b"two".to_vec());
        assert_eq!(m.read_text("a.txt").unwrap(), "one");
        let e = m.read("c.txt").unwrap_err();
        assert!(e.message.contains("not in this set") && e.fix == "did you mean `a.txt`?", "{e}");
        let first = m.stamp("a.txt");
        m.insert("a.txt", "one"); // same bytes, still a new stamp
        assert_ne!(m.stamp("a.txt"), first);
        m.insert("bad.txt", vec![0x66, 0xFF]);
        let e = m.read_text("bad.txt").unwrap_err();
        assert!(e.message.contains("invalid UTF-8 at byte 1"), "{e}");
    }

    #[test]
    fn dir_source_reads_loose_files() {
        let dir = scratch("dir_source");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/a.txt"), "hello").unwrap();
        let src = DirSource::new(&dir);
        assert_eq!(src.read_text("sub/a.txt").unwrap(), "hello");
        assert_eq!(src.stamp("sub/a.txt").map(|s| s.1), Some(5));
        let e = src.read("sub/missing.txt").unwrap_err();
        assert!(e.message.contains("cannot be read") && e.fix.contains("exists"), "{e}");
        assert_eq!(src.stamp("sub/missing.txt"), None);
    }

    #[test]
    fn a_boxed_source_is_a_source() {
        let mut m = MemorySource::new();
        m.insert("a.txt", "one");
        let boxed: Box<dyn AssetSource> = Box::new(m);
        assert_eq!(boxed.read_text("a.txt").unwrap(), "one");
        assert_eq!(boxed.stamp("a.txt").map(|s| s.1), Some(3));
        assert!(boxed.read("b.txt").is_err() && boxed.stamp("b.txt").is_none());
    }

    pub(crate) fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("prism-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn polling_reports_each_change_once_and_is_throttled() {
        let mut m = MemorySource::new();
        m.insert("a", "1").insert("b", "1");
        let mut h = HotReload::default();
        h.watch(&m, "a");
        h.watch(&m, "b");
        h.watch(&m, "b");
        assert!(h.is_watching("a") && !h.is_empty());
        let t0 = Instant::now();
        assert!(h.poll(&m, t0).is_empty(), "nothing changed yet");
        m.insert("b", "22");
        assert!(h.poll(&m, t0 + Duration::from_millis(100)).is_empty(), "too soon after the last poll");
        assert_eq!(h.poll(&m, t0 + Duration::from_millis(300)), ["b"]);
        assert!(h.poll(&m, t0 + Duration::from_millis(900)).is_empty(), "a change is reported once");
        m.insert("a", "x").insert("b", "y");
        assert_eq!(h.changed(&m), ["a", "b"], "in the order they were watched, and `changed` never waits");
        assert!(HotReload::default().poll(&m, t0).is_empty(), "watching nothing costs nothing");
    }

    /// Rewrites `path` with `text` (which must have the same length) and puts its modified time back, which is
    /// what two writes inside one tick of a coarse file-system clock look like (Windows ticks about every 15 ms).
    fn rewrite_in_the_same_tick(path: &std::path::Path, text: &str) {
        let modified = std::fs::metadata(path).unwrap().modified().unwrap();
        std::fs::write(path, text).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(modified).unwrap();
    }

    #[test]
    fn an_edit_in_the_same_clock_tick_with_the_same_size_is_still_seen() {
        let dir = scratch("racy");
        let src = DirSource::new(&dir);
        std::fs::write(dir.join("f.txt"), "red").unwrap();
        let mut h = HotReload::default();
        h.watch(&src, "f.txt");
        let before = src.stamp("f.txt");

        rewrite_in_the_same_tick(&dir.join("f.txt"), "blu");
        assert_eq!(src.stamp("f.txt"), before, "the premise: modified time and size cannot tell the two apart");
        assert_eq!(h.changed(&src), ["f.txt"], "the contents can");
        assert!(h.changed(&src).is_empty(), "and it is reported once");
    }

    /// A source whose stamp never changes, like a very coarse clock, and whose freshness the test decides.
    struct Coarse {
        text: std::cell::RefCell<String>,
        fresh: std::cell::Cell<bool>,
        reads: std::cell::Cell<u32>,
    }

    impl AssetSource for Coarse {
        fn read(&self, _: &str) -> Result<Vec<u8>, ParseError> {
            self.reads.set(self.reads.get() + 1);
            Ok(self.text.borrow().clone().into_bytes())
        }
        fn stamp(&self, _: &str) -> Option<Stamp> {
            Some((7, 3))
        }
        fn is_fresh(&self, _: Stamp) -> bool {
            self.fresh.get()
        }
    }

    #[test]
    fn a_fresh_file_is_compared_by_contents_and_an_old_one_costs_one_stat() {
        let src = Coarse { text: "red".to_owned().into(), fresh: true.into(), reads: 0.into() };
        let edit = |text: &str| *src.text.borrow_mut() = text.to_owned();
        let mut h = HotReload::default();
        h.watch(&src, "f");
        assert_eq!(src.reads.get(), 1, "a fresh file is fingerprinted when it is watched");
        assert!(h.changed(&src).is_empty(), "same stamp, same contents");
        edit("grn");
        assert_eq!(h.changed(&src), ["f"], "same stamp, new contents");
        assert!(h.changed(&src).is_empty(), "reported once");

        // The stamp ages out while an edit is still unseen: the one last look finds it.
        edit("blu");
        src.fresh.set(false);
        assert_eq!(h.changed(&src), ["f"]);

        // Now it is old, so its stamp is trusted and the file is not read at all.
        let reads = src.reads.get();
        edit("pnk");
        assert!(h.changed(&src).is_empty() && h.changed(&src).is_empty());
        assert_eq!(src.reads.get(), reads, "an old file with the stamp it had is one stat, no read");
    }

    #[test]
    fn a_file_that_vanishes_for_a_moment_is_not_a_change() {
        let dir = scratch("vanish");
        let src = DirSource::new(&dir);
        std::fs::write(dir.join("f.txt"), "one").unwrap();
        let mut h = HotReload::default();
        h.watch(&src, "f.txt");
        std::fs::remove_file(dir.join("f.txt")).unwrap();
        assert!(h.changed(&src).is_empty(), "an editor saving by rename passes through here");
        std::fs::write(dir.join("f.txt"), "three").unwrap();
        assert_eq!(h.changed(&src), ["f.txt"], "back with new contents: reported");
        h.watch(&src, "never-existed.txt");
        std::fs::write(dir.join("never-existed.txt"), "x").unwrap();
        assert_eq!(
            h.changed(&src),
            ["never-existed.txt"],
            "a file watched before it exists is reported when it appears"
        );
    }
}
