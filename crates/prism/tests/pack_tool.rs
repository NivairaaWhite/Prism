//! The `prism_pack` program, run the way a person runs it.

use std::path::PathBuf;
use std::process::{Command, Output};

fn tool(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_prism_pack")).args(args).output().expect("prism_pack runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("prism-pack-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("data/art")).unwrap();
    dir
}

#[test]
fn packs_a_folder_checks_it_and_notices_damage() {
    let dir = scratch("tool");
    std::fs::write(dir.join("data/level.scene"), "prism scene 1\n").unwrap();
    std::fs::write(dir.join("data/art/hero.png"), [137, 80, 78, 71]).unwrap();
    let (data, pak) = (dir.join("data"), dir.join("game.pak"));
    let (data, pak) = (data.to_str().unwrap(), pak.to_str().unwrap());

    let out = tool(&["pack", data, pak]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("2 files"), "{}", text(&out.stdout));
    let first = std::fs::read(pak).unwrap();
    assert!(tool(&["pack", data, pak]).status.success());
    assert_eq!(std::fs::read(pak).unwrap(), first, "the same folder packs to the same bytes");

    let out = tool(&["check", pak]);
    let listing = text(&out.stdout);
    assert!(
        out.status.success() && listing.contains("art/hero.png") && listing.contains("every checksum matches"),
        "{listing}"
    );
    assert!(listing.find("art/hero.png") < listing.find("level.scene"), "in name order");

    let mut damaged = first.clone();
    let at = damaged.len() - 12; // inside the last file's data
    damaged[at] ^= 0xFF;
    std::fs::write(pak, damaged).unwrap();
    let out = tool(&["check", pak]);
    assert_eq!(out.status.code(), Some(1));
    let message = text(&out.stderr);
    assert!(message.contains("holds a damaged `level.scene`") && message.contains("fix:"), "{message}");

    let out = tool(&["pack", dir.join("missing").to_str().unwrap(), pak]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("cannot be read"), "{}", text(&out.stderr));
    let out = tool(&[]);
    assert!(!out.status.success() && text(&out.stderr).contains("usage: prism_pack"));
    let _ = std::fs::remove_dir_all(&dir);
}
