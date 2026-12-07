//! One file that holds a game's data: the `.pak` format, a writer and an [`AssetSource`] that reads it.
//!
//! A pak is the `data/` folder in one file, checksummed, so a damaged download or a half-copied file is refused with a
//! message instead of showing up as a strange picture. Make one with `prism_pack pack DIR OUT.pak`, then either ship it
//! beside the program and open it with [`PakSource::open`], or put it inside the program with
//! `PakSource::from_bytes("game.pak", include_bytes!("game.pak"))`. Both read the same, and [`Content`](crate::content::Content)
//! cannot tell a pak from loose files or from [`MemorySource`](crate::assets::MemorySource).
//!
//! # Format (version 1, all numbers little-endian)
//!
//! | bytes | what |
//! |---|---|
//! | 8 | `PRISMPAK` |
//! | 4 | version, `1` |
//! | 4 | number of files `N` |
//! | per file | `u16` name length, the name (UTF-8, a valid asset name), `u64` offset, `u64` length, `u64` checksum of the file |
//! | the data | every file's bytes, one after another in the order of the index; offsets count from the start of the pak |
//! | 8 | checksum of everything before these eight bytes |
//!
//! Names are strictly ascending (so a name cannot appear twice, and the same folder always packs to the same bytes),
//! and the data has no gaps. The checksum is FNV-1a 64 ([`fnv1a`]): it finds damage, it is not a signature, so a pak is
//! not protected against someone who edits it on purpose.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;

use crate::assets::{AssetSource, MAX_ASSET_BYTES, Stamp, check_name};
use crate::diag::ParseError;
use crate::hash::{FNV_START, fnv1a};
use crate::textfmt::one_of;

pub const VERSION: u32 = 1;
const MAGIC: &[u8; 8] = b"PRISMPAK";
const HEAD: usize = 16; // magic, version, count
const DAMAGED: &str = "copy the file again, or pack the folder again";

fn sum(bytes: &[u8]) -> u64 {
    fnv1a(FNV_START, bytes)
}

/// The pak holding `files` (name, bytes), in any order. `label` is how errors name the pak.
///
/// # Errors
/// A name that is not a valid asset name or is used twice, or a file over [`MAX_ASSET_BYTES`].
pub fn pack(label: &str, mut files: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>, ParseError> {
    files.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(w) = files.windows(2).find(|w| w[0].0 == w[1].0) {
        return Err(ParseError::whole(label, format!("has `{}` twice", w[0].0), "give the files different names"));
    }
    for (name, data) in &files {
        check_name(name)?;
        if data.len() as u64 > MAX_ASSET_BYTES || name.len() > usize::from(u16::MAX) {
            let fix = format!("files may be at most {MAX_ASSET_BYTES} bytes and names {} bytes", u16::MAX);
            return Err(ParseError::whole(label, format!("cannot hold `{name}`: it is too big"), fix));
        }
    }
    let mut out = [&MAGIC[..], &VERSION.to_le_bytes(), &(files.len() as u32).to_le_bytes()].concat();
    let mut offset = HEAD + files.iter().map(|(n, _)| 26 + n.len()).sum::<usize>();
    for (name, data) in &files {
        out.extend((name.len() as u16).to_le_bytes());
        out.extend(name.as_bytes());
        for n in [offset as u64, data.len() as u64, sum(data)] {
            out.extend(n.to_le_bytes());
        }
        offset += data.len();
    }
    files.iter().for_each(|(_, data)| out.extend(data));
    out.extend(sum(&out).to_le_bytes());
    Ok(out)
}

/// Every file under `dir` (and its folders), named relative to it with `/`. Names starting with `.` and symbolic links
/// are left out, so `.git` and `.DS_Store` do not end up in a game.
///
/// # Errors
/// A folder or file that cannot be read, or a name that is not a valid asset name (see [`check_name`]).
pub fn pack_dir(dir: &Path) -> Result<Vec<u8>, ParseError> {
    fn walk(root: &Path, rel: &str, out: &mut Vec<(String, Vec<u8>)>) -> Result<(), ParseError> {
        let here = if rel.is_empty() { root.to_path_buf() } else { root.join(rel) };
        let fail =
            |e: std::io::Error| ParseError::whole(&here.display().to_string(), format!("cannot be read: {e}"), "");
        for entry in std::fs::read_dir(&here).map_err(fail)? {
            let entry = entry.map_err(fail)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let kind = entry.file_type().map_err(fail)?;
            if name.starts_with('.') || kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else {
                let data = std::fs::read(entry.path());
                out.push((
                    path.clone(),
                    data.map_err(|e| ParseError::whole(&path, format!("cannot be read: {e}"), ""))?,
                ));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, "", &mut files)?;
    pack(&dir.display().to_string(), files)
}

/// The files of a pak, checked when it is opened and then read from memory.
pub struct PakSource {
    bytes: Cow<'static, [u8]>,
    files: BTreeMap<String, (usize, usize)>,
}

impl PakSource {
    /// Reads and checks the pak at `path`.
    ///
    /// # Errors
    /// If it cannot be read or is not a good pak (see [`from_bytes`](PakSource::from_bytes)).
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ParseError> {
        let path = path.as_ref();
        let label = path.display().to_string();
        let bytes = std::fs::read(path)
            .map_err(|e| ParseError::whole(&label, format!("cannot be read: {e}"), "check the path"))?;
        Self::from_bytes(&label, bytes)
    }

    /// Checks `bytes`, from `include_bytes!` or a file read earlier; `label` names the pak in errors. Every file's
    /// checksum is verified here, once, so a damaged pak never gets as far as the game.
    ///
    /// # Errors
    /// If it is not a pak, is of a version this engine does not read, or any of its checksums, names or offsets is wrong.
    pub fn from_bytes(label: &str, bytes: impl Into<Cow<'static, [u8]>>) -> Result<Self, ParseError> {
        let bytes = bytes.into();
        let bad = |what: String, fix: &str| ParseError::whole(label, what, fix);
        let num = |at: usize, n: usize| {
            bytes.get(at..at + n).map(|b| b.iter().rev().fold(0u64, |v, &x| v << 8 | u64::from(x)))
        };
        if bytes.len() < HEAD + 8 || bytes[..8] != MAGIC[..] {
            return Err(bad("is not a Prism .pak file".into(), "make one with `prism_pack pack DIR OUT.pak`"));
        }
        let version = num(8, 4).unwrap_or(0);
        if version != u64::from(VERSION) {
            let fix = "pack it again with this version of Prism, or use the Prism it was made for";
            return Err(bad(format!("is pak version {version}, but this Prism reads version {VERSION}"), fix));
        }
        let end = bytes.len() - 8; // the data stops where the trailer starts
        let damaged = |what: &str| bad(format!("is damaged: {what}"), DAMAGED);
        let (mut at, mut index) = (HEAD, Vec::new());
        for _ in 0..num(12, 4).unwrap_or(0) {
            let len = num(at, 2).ok_or_else(|| damaged("the index ends too soon"))? as usize;
            let name = bytes.get(at + 2..at + 2 + len).and_then(|n| std::str::from_utf8(n).ok());
            let (Some(name), Some(offset), Some(size), Some(check)) =
                (name, num(at + 2 + len, 8), num(at + 10 + len, 8), num(at + 18 + len, 8))
            else {
                return Err(damaged("the index ends too soon or has a name that is not text"));
            };
            check_name(name).map_err(|e| damaged(&e.message))?;
            index.push((name, offset, size, check));
            at += 26 + len;
        }
        let (mut files, mut prev, mut next) = (BTreeMap::new(), "", at as u64); // each file starts where the last ended
        for (name, offset, size, expect) in index {
            if name <= prev {
                return Err(damaged(&format!("`{name}` is not in order")));
            }
            if offset != next || offset > end as u64 || size > end as u64 - offset {
                return Err(damaged(&format!("`{name}` is not where the index says")));
            }
            let (offset, size) = (offset as usize, size as usize);
            if sum(&bytes[offset..offset + size]) != expect {
                return Err(bad(format!("holds a damaged `{name}`: its checksum does not match"), DAMAGED));
            }
            files.insert(name.to_owned(), (offset, size));
            (prev, next) = (name, (offset + size) as u64);
        }
        if next != end as u64 || sum(&bytes[..end]) != num(end, 8).unwrap_or(0) {
            return Err(damaged("the whole-file checksum does not match"));
        }
        Ok(PakSource { bytes, files })
    }

    /// The names, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// `(name, size, checksum)` of each file, in order: what `prism_pack check` prints.
    pub fn listing(&self) -> impl Iterator<Item = (&str, usize, u64)> {
        self.files.iter().map(|(n, &(o, s))| (n.as_str(), s, sum(&self.bytes[o..o + s])))
    }
}

impl AssetSource for PakSource {
    fn read(&self, name: &str) -> Result<Vec<u8>, ParseError> {
        match self.files.get(name) {
            Some(&(offset, size)) => Ok(self.bytes[offset..offset + size].to_vec()),
            None => Err(ParseError::whole(name, "is not in this pak", one_of(name, self.names()))),
        }
    }

    /// A pak never changes, so neither does its stamp.
    fn stamp(&self, name: &str) -> Option<Stamp> {
        self.files.get(name).map(|&(_, size)| (0, size as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<(String, Vec<u8>)> {
        [("b/two.txt", "second"), ("a.txt", "first"), ("empty.bin", "")]
            .iter()
            .map(|(n, d)| ((*n).to_owned(), d.as_bytes().to_vec()))
            .collect()
    }

    fn open(bytes: &[u8]) -> Result<PakSource, ParseError> {
        PakSource::from_bytes("t.pak", bytes.to_vec())
    }

    #[test]
    fn packs_in_name_order_and_reads_back() {
        let bytes = pack("t.pak", files()).unwrap();
        let mut shuffled = files();
        shuffled.reverse();
        assert_eq!(pack("t.pak", shuffled).unwrap(), bytes, "the order the files came in does not matter");
        let pak = open(&bytes).unwrap();
        assert_eq!(pak.names().collect::<Vec<_>>(), ["a.txt", "b/two.txt", "empty.bin"]);
        assert_eq!(pak.read_text("b/two.txt").unwrap(), "second");
        assert_eq!(pak.read("empty.bin").unwrap(), b"");
        let e = pak.read("b/tow.txt").unwrap_err();
        assert!(e.message.contains("not in this pak") && e.fix == "did you mean `b/two.txt`?", "{e}");
        assert_eq!(pak.stamp("a.txt"), Some((0, 5)));
        let (name, size, checksum) = pak.listing().next().unwrap();
        assert_eq!((name, size, checksum), ("a.txt", 5, sum(b"first")));
        assert_eq!(open(&pack("t.pak", vec![]).unwrap()).unwrap().names().count(), 0, "an empty pak is fine");
    }

    /// The format is written in the module docs: this builds one by hand from that description and reads it.
    #[test]
    fn the_documented_layout_is_the_real_one() {
        let mut by_hand =
            [&b"PRISMPAK"[..], &1u32.to_le_bytes(), &1u32.to_le_bytes(), &1u16.to_le_bytes(), b"a"].concat();
        let data_at = by_hand.len() as u64 + 24;
        for n in [data_at, 2, sum(b"hi")] {
            by_hand.extend(n.to_le_bytes());
        }
        by_hand.extend(b"hi");
        by_hand.extend(sum(&by_hand).to_le_bytes());
        assert_eq!(pack("t.pak", vec![("a".into(), b"hi".to_vec())]).unwrap(), by_hand);
        assert_eq!(open(&by_hand).unwrap().read("a").unwrap(), b"hi");
    }

    #[test]
    fn a_pak_that_is_not_right_is_refused_with_a_reason() {
        let good = pack("t.pak", files()).unwrap();
        let err = |bytes: &[u8]| open(bytes).err().expect("should be refused").to_string();
        assert!(err(b"hello").contains("is not a Prism .pak file"));
        assert!(err(&good[..good.len() - 1]).contains("damaged"), "cut short");
        assert!(err(&good[..good.len() - 20]).contains("damaged"), "cut short in the data");
        let mut newer = good.clone();
        newer[8] = 2;
        assert!(err(&newer).contains("pak version 2, but this Prism reads version 1"));

        let data_at = HEAD + files().iter().map(|(n, _)| 26 + n.len()).sum::<usize>();
        let mut flipped = good.clone();
        flipped[data_at] ^= 1; // the first byte of a.txt
        let e = err(&flipped);
        assert!(e.contains("holds a damaged `a.txt`") && e.contains("fix: copy the file again"), "{e}");
        let mut flipped = good.clone();
        flipped[HEAD + 2] = b'z'; // a.txt becomes z.txt, which sorts after b/two.txt
        assert!(err(&flipped).contains("`b/two.txt` is not in order"));
        let mut flipped = good.clone();
        flipped[HEAD + 2] ^= 1; // a.txt becomes `.txt, still in order, but the whole-file checksum knows
        assert!(err(&flipped).contains("whole-file checksum"));
        let mut trailer = good.clone();
        *trailer.last_mut().unwrap() ^= 1;
        assert!(err(&trailer).contains("whole-file checksum"));
        let mut extra = good.clone();
        extra.insert(good.len() - 8, 0);
        assert!(err(&extra).contains("damaged"), "bytes the index does not account for");
    }

    #[test]
    fn the_writer_refuses_bad_names() {
        let put = |name: &str| pack("t.pak", vec![(name.to_owned(), vec![])]).err().map(|e| e.to_string());
        assert!(put("../x").unwrap().contains("not a valid asset name"));
        assert!(put("/abs").is_some() && put("a\\b").is_some() && put("").is_some());
        assert!(put("fine/name.png").is_none());
        let twice = pack("t.pak", vec![("a".into(), vec![]), ("a".into(), vec![1])]).unwrap_err();
        assert!(twice.message.contains("`a` twice"), "{twice}");
    }

    #[test]
    fn a_folder_packs_the_same_every_time_and_leaves_out_hidden_files() {
        let dir = std::env::temp_dir().join(format!("prism-pakdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("art/.cache")).unwrap();
        std::fs::write(dir.join("art/hero.png"), "png").unwrap();
        std::fs::write(dir.join("art/.cache/x"), "junk").unwrap();
        std::fs::write(dir.join(".DS_Store"), "junk").unwrap();
        std::fs::write(dir.join("game.scene"), "scene").unwrap();
        let bytes = pack_dir(&dir).unwrap();
        assert_eq!(bytes, pack_dir(&dir).unwrap());
        let pak = open(&bytes).unwrap();
        assert_eq!(pak.names().collect::<Vec<_>>(), ["art/hero.png", "game.scene"]);
        let missing = pack_dir(&dir.join("nope")).unwrap_err();
        assert!(missing.message.contains("cannot be read"), "{missing}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
