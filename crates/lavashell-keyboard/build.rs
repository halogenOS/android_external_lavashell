// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

use std::process::ExitCode;

use lavashell_build_script::{
    BuildScriptError, PackageVariable, output_directory, rerun_if_changed, run, write_code,
};
use lavashell_keyboard_layout_generator::{GenerateError, NameAliasSource, shipped_layouts_code};
use thiserror::Error;

const LATINIME: PackageVariable = PackageVariable {
    name: "LAVASHELL_LATINIME",
    package: "the LatinIME source of this flake",
};

const UNICODE_NAME_ALIASES: PackageVariable = PackageVariable {
    name: "LAVASHELL_UNICODE_NAME_ALIASES",
    package: "the Unicode name aliases of this flake",
};

#[derive(Debug, Error)]
enum BuildError {
    #[error(transparent)]
    Script(#[from] BuildScriptError),
    #[error(transparent)]
    Generate(#[from] GenerateError),
}

fn main() -> ExitCode {
    run(generate)
}

fn generate() -> Result<(), BuildError> {
    LATINIME.rerun_if_variable_changed();
    UNICODE_NAME_ALIASES.rerun_if_variable_changed();
    let (latinime, name_aliases) = (LATINIME.path()?, UNICODE_NAME_ALIASES.path()?);
    rerun_if_changed(&latinime)?;
    rerun_if_changed(&name_aliases)?;
    let code = shipped_layouts_code(
        &latinime,
        NameAliasSource::UnicodeNameAliases(&name_aliases),
    )?;
    Ok(write_code(output_directory()?.join("layouts.rs"), code)?)
}
