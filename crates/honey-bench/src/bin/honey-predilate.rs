//! Writes pre-dilated copies of static TrueType fonts for Chromium and Electron.
//!
//! Usage: honey-predilate [--light-text] OUTPUT_DIR FONT.ttf...

use honey_core::predilate::{predilate, PredilateError, Target};
use std::{path::Path, process::ExitCode};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    let light = args.next_if(|a| a == "--light-text").is_some();
    let target = if light { Target::LightText } else { Target::General };
    let Some(dir) = args.next() else {
        eprintln!("Uso: honey-predilate [--light-text] DIRECTORIO FUENTE.ttf...");
        return ExitCode::from(2);
    };
    let mut written = 0;
    for font in args {
        let font = Path::new(&font);
        let Some(file) = font.file_name() else { continue };
        let result = match std::fs::read(font).map(|data| predilate(&data, target)) {
            Ok(Ok(data)) => std::fs::write(Path::new(&dir).join(file), data).map_err(|e| e.to_string()),
            // Variable, CFF and collection files are expected next to the static ones.
            Ok(Err(PredilateError::Unsupported)) => continue,
            Ok(Err(e)) => Err(format!("{e:?}")),
            Err(e) => Err(e.to_string()),
        };
        match result {
            Ok(()) => written += 1,
            Err(e) => eprintln!("omitida {}: {e}", font.display()),
        }
    }
    println!("{written}");
    if written > 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
