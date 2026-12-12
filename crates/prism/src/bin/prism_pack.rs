//! `prism_pack`: puts a game's data folder into one checksummed `.pak` file, and checks one.
//!
//! ```text
//! prism_pack pack DIR OUT.pak    write every file under DIR into OUT.pak
//! prism_pack check FILE.pak      verify every checksum and list the files
//! ```
//!
//! Packing the same folder twice gives the same bytes. The format is described in `prism::pak`.

use prism::pak::{PakSource, pack_dir};
use std::process::ExitCode;

const USAGE: &str = "usage: prism_pack pack DIR OUT.pak | prism_pack check FILE.pak";

fn run(args: &[&str]) -> Result<(), String> {
    match args {
        ["pack", dir, out] => {
            let bytes = pack_dir(dir.as_ref()).map_err(|e| e.to_string())?;
            let size = bytes.len();
            let pak = PakSource::from_bytes(out, bytes.clone()).map_err(|e| e.to_string())?; // never write one we cannot read
            std::fs::write(out, bytes)
                .map_err(|e| format!("{out}: cannot be written: {e}\n  fix: check the folder exists"))?;
            println!("wrote {out}: {} files, {size} bytes", pak.names().count());
            Ok(())
        }
        ["check", file] => {
            let pak = PakSource::open(file).map_err(|e| e.to_string())?;
            for (name, size, checksum) in pak.listing() {
                println!("{checksum:016x} {size:>9} {name}");
            }
            println!("{file}: ok, {} files, every checksum matches", pak.names().count());
            Ok(())
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(1)
        }
    }
}
