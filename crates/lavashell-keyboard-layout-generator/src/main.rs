// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use lavashell_build_script::{BuildScriptError, replace_with_code, run};
use lavashell_keyboard_layout_generator::{GenerateError, NameAliasSource, shipped_layouts_code};
use thiserror::Error;

const PREPARSED_UCD_FLAG: &str = "--ppucd";

#[derive(Debug, Error)]
enum CommandError {
    #[error(
        "pass the LatinIME source, the Unicode name aliases and the Rust file to write: \
         [--ppucd] LATINIME_DIRECTORY NAME_ALIASES_FILE OUTPUT_FILE. With --ppucd, \
         NAME_ALIASES_FILE is the ppucd.txt of ICU instead of the NameAliases.txt of Unicode"
    )]
    Usage,
    #[error(transparent)]
    Generate(#[from] GenerateError),
    #[error(transparent)]
    Write(#[from] BuildScriptError),
}

fn main() -> ExitCode {
    run(generate)
}

fn generate() -> Result<(), CommandError> {
    let arguments: Vec<OsString> = env::args_os().skip(1).collect();
    let (latinime, name_aliases, output) = match arguments.as_slice() {
        [flag, latinime, name_aliases, output] if flag == PREPARSED_UCD_FLAG => (
            latinime,
            NameAliasSource::PreparsedUcd(Path::new(name_aliases)),
            output,
        ),
        [latinime, name_aliases, output] => (
            latinime,
            NameAliasSource::UnicodeNameAliases(Path::new(name_aliases)),
            output,
        ),
        _ => return Err(CommandError::Usage),
    };
    let code = shipped_layouts_code(Path::new(latinime), name_aliases)?;
    Ok(replace_with_code(Path::new(output), code)?)
}
