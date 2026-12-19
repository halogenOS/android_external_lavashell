// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use lavashell_build_script::{BuildScriptError, replace_with_code, run};
use lavashell_lucide_generator::{GenerateError, icons_code};
use thiserror::Error;

#[derive(Debug, Error)]
enum CommandError {
    #[error(
        "pass the directory of the icons and the Rust file to write: ICONS_DIRECTORY OUTPUT_FILE"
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
    let mut arguments = env::args_os().skip(1);
    let (Some(icons), Some(output), None) = (arguments.next(), arguments.next(), arguments.next())
    else {
        return Err(CommandError::Usage);
    };
    let code = icons_code(&PathBuf::from(icons))?;
    Ok(replace_with_code(Path::new(&output), code)?)
}
