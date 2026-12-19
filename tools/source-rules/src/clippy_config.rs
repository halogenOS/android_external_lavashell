// SPDX-License-Identifier: GPL-3.0-only
use crate::error::Error;
use crate::findings::{Finding, Report};
use crate::repository_files::{FileKind, RepositoryFile};
use serde::Deserialize;
use std::ffi::OsStr;
use std::fmt;
use std::path::Path;

pub const ROOT_CONFIGURATION: &str = "clippy.toml";
const HIDDEN_CONFIGURATION: &str = ".clippy.toml";
const DISALLOWED_TYPES: &str = "disallowed-types";
const CARGO_DIRECTORY: &str = ".cargo";
const CARGO_CONFIG_TOML: &str = "config.toml";
const CARGO_CONFIG_LEGACY: &str = "config";

pub const PERMITTED_NESTED_CRATES: &[&str] = &[
    "crates/lavashell-actor",
    "crates/lavashell-aosp",
    "crates/lavashell-aosp-host",
    "crates/lavashell-bevy",
    "crates/lavashell-draw-fonts",
    "crates/lavashell-draw-text",
    "crates/lavashell-platform",
    "crates/lavashell-test-ash",
    "crates/lavashell-test-platform",
    "crates/lavashell-test-vulkan",
    "tools/build-layers/projection-refresh",
    "tools/process-scope",
];

#[derive(Debug, PartialEq, Eq)]
pub enum ClippyConfigRule {
    MissingRootConfiguration,
    NestedNotPermitted,
    NestedDiffersFromRoot,
    StalePermittedCrate,
    ClippyConfDirOverride,
}

impl fmt::Display for ClippyConfigRule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::MissingRootConfiguration => "add clippy.toml at the root of the repository",
            Self::NestedNotPermitted => {
                "remove this nested clippy configuration; only permitted crates may define a crate-local clippy.toml"
            }
            Self::NestedDiffersFromRoot => {
                "keep this nested clippy.toml identical to the root clippy.toml except omitting disallowed-types"
            }
            Self::StalePermittedCrate => {
                "remove this crate from PERMITTED_NESTED_CRATES or add its clippy.toml"
            }
            Self::ClippyConfDirOverride => {
                "remove CLIPPY_CONF_DIR from Cargo [env]; Clippy must read each crate's repository clippy.toml"
            }
        })
    }
}

#[derive(Deserialize)]
struct CargoConfig {
    #[serde(default)]
    env: CargoEnv,
}

#[derive(Default, Deserialize)]
struct CargoEnv {
    #[serde(rename = "CLIPPY_CONF_DIR")]
    clippy_conf_dir: Option<toml::Value>,
}

fn is_clippy_configuration(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name == OsStr::new(ROOT_CONFIGURATION) || name == OsStr::new(HIDDEN_CONFIGURATION)
    })
}

fn is_cargo_configuration(path: &Path) -> bool {
    let matches_name = path.file_name().is_some_and(|name| {
        name == OsStr::new(CARGO_CONFIG_TOML) || name == OsStr::new(CARGO_CONFIG_LEGACY)
    });
    let in_cargo_directory = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == OsStr::new(CARGO_DIRECTORY));
    matches_name && in_cargo_directory
}

fn read_file_text(file: &RepositoryFile) -> Result<std::borrow::Cow<'_, str>, Error> {
    match &file.kind {
        Some(FileKind::Source { text, .. }) => Ok(std::borrow::Cow::Borrowed(text.as_str())),
        Some(
            FileKind::Blueprint { .. }
            | FileKind::Shader { .. }
            | FileKind::Patch { .. }
            | FileKind::PatternList { .. }
            | FileKind::Document
            | FileKind::Data,
        )
        | None => std::fs::read_to_string(&file.path)
            .map(std::borrow::Cow::Owned)
            .map_err(|source| Error::ReadSource {
                path: file.path.clone(),
                source,
            }),
    }
}

fn parse_configuration(file: &RepositoryFile) -> Result<toml::Table, Error> {
    let text = read_file_text(file)?;
    toml::from_str(text.as_ref()).map_err(|source| Error::ReadClippyConfig {
        path: file.path.clone(),
        source,
    })
}

fn parse_cargo_configuration(file: &RepositoryFile) -> Result<CargoConfig, Error> {
    let text = read_file_text(file)?;
    toml::from_str(text.as_ref()).map_err(|source| Error::ReadManifest {
        path: file.path.clone(),
        source,
    })
}

pub fn clippy_config_report(files: &[RepositoryFile], root: &Path) -> Result<Report, Error> {
    let configs: Vec<_> = files
        .iter()
        .filter(|file| is_clippy_configuration(&file.path))
        .collect();
    let cargo_configs: Vec<_> = files
        .iter()
        .filter(|file| is_cargo_configuration(&file.path))
        .collect();
    let mut findings = Vec::new();
    for file in &cargo_configs {
        let parsed = parse_cargo_configuration(file)?;
        if parsed.env.clippy_conf_dir.is_some() {
            findings.push(Finding {
                path: file.path.clone(),
                line: None,
                rule: ClippyConfigRule::ClippyConfDirOverride.into(),
            });
        }
    }
    let root_path = root.join(ROOT_CONFIGURATION);
    let Some(root_file) = configs.iter().find(|file| file.path == root_path) else {
        findings.push(Finding {
            path: root_path,
            line: None,
            rule: ClippyConfigRule::MissingRootConfiguration.into(),
        });
        return Ok(Report {
            checked: (configs.len() + cargo_configs.len()).max(1),
            findings,
        });
    };
    let mut expected_nested = parse_configuration(root_file)?;
    drop(expected_nested.remove(DISALLOWED_TYPES));
    for directory in PERMITTED_NESTED_CRATES {
        let expected_path = root.join(directory).join(ROOT_CONFIGURATION);
        if !configs.iter().any(|file| file.path == expected_path) {
            findings.push(Finding {
                path: expected_path,
                line: None,
                rule: ClippyConfigRule::StalePermittedCrate.into(),
            });
        }
    }
    for file in &configs {
        if file.path == root_path {
            continue;
        }
        let permitted = PERMITTED_NESTED_CRATES
            .iter()
            .any(|directory| file.path == root.join(directory).join(ROOT_CONFIGURATION));
        if !permitted {
            findings.push(Finding {
                path: file.path.clone(),
                line: None,
                rule: ClippyConfigRule::NestedNotPermitted.into(),
            });
        }
        if parse_configuration(file)? != expected_nested {
            findings.push(Finding {
                path: file.path.clone(),
                line: None,
                rule: ClippyConfigRule::NestedDiffersFromRoot.into(),
            });
        }
    }
    Ok(Report {
        checked: configs.len() + cargo_configs.len(),
        findings,
    })
}
