//! Where an example game's data files come from: inside the program, a folder, or a `.pak`.

use prism::assets::{AssetSource, DirSource, MemorySource};
use prism::diag::ParseError;
use prism::pak::PakSource;

/// A list of the files in `data/FOLDER` of this crate, compiled into the program:
/// `embed!("platformer": "level.txt", "art/coin.png")` is a `&[(&str, &[u8])]` for [`open`].
macro_rules! embed {
    ($folder:literal: $($name:literal),+ $(,)?) => {
        &[$(($name, include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/data/", $folder, "/", $name)) as &[u8])),+]
    };
}
pub(crate) use embed;

/// The files of a game: `data` is `None` for the ones inside the program, a `.pak` file, or a folder (the one place
/// edits are picked up while the game runs).
///
/// # Errors
/// If the `.pak` cannot be read or is damaged.
pub fn open(data: Option<&str>, inside: &[(&str, &[u8])]) -> Result<Box<dyn AssetSource>, ParseError> {
    Ok(match data {
        Some(pak) if pak.ends_with(".pak") => Box::new(PakSource::open(pak)?),
        Some(dir) => Box::new(DirSource::new(dir)),
        None => {
            let mut files = MemorySource::new();
            for &(name, bytes) in inside {
                files.insert(name, bytes);
            }
            Box::new(files)
        }
    })
}
