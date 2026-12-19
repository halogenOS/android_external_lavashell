// SPDX-License-Identifier: GPL-3.0-only
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::IntoDeserializer;
use serde::de::value::Error as UnknownAliasKind;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AbbreviationsError {
    #[error("cannot read the Unicode name aliases in {}", .file.display())]
    Read { file: PathBuf, source: csv::Error },
    #[error("the Unicode name aliases contain {0}, which is not a code point")]
    CodePoint(String),
    #[error(
        "the preparsed Unicode data gives {code_point} the name alias {entry}, which is not kind=alias"
    )]
    AliasEntry { code_point: String, entry: String },
    #[error(
        "the preparsed Unicode data gives {code_point} a name alias of the unknown kind {kind}"
    )]
    AliasKind {
        code_point: String,
        kind: String,
        source: UnknownAliasKind,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum NameAliasSource<'a> {
    UnicodeNameAliases(&'a Path),
    PreparsedUcd(&'a Path),
}

impl NameAliasSource<'_> {
    pub(crate) fn read(self) -> Result<Abbreviations, AbbreviationsError> {
        match self {
            Self::UnicodeNameAliases(file) => Abbreviations::read(file),
            Self::PreparsedUcd(file) => Abbreviations::read_preparsed_ucd(file),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum AliasKind {
    Correction,
    Control,
    Alternate,
    Figment,
    Abbreviation,
}

#[derive(Deserialize)]
struct NameAlias {
    code_point: String,
    alias: String,
    kind: AliasKind,
}

// https://unicode-org.github.io/icu/design/props/ppucd.html
const PREPARSED_CODE_POINT: &str = "cp";
const PREPARSED_NAME_ALIASES: &str = "Name_Alias=";

pub struct Abbreviations(BTreeMap<char, String>);

impl Abbreviations {
    pub fn read(file: &Path) -> Result<Self, AbbreviationsError> {
        let unreadable = |source| AbbreviationsError::Read {
            file: file.to_path_buf(),
            source,
        };
        let aliases: Vec<NameAlias> = csv::ReaderBuilder::new()
            .delimiter(b';')
            .comment(Some(b'#'))
            .has_headers(false)
            .from_path(file)
            .map_err(unreadable)?
            .into_deserialize()
            .collect::<Result<_, _>>()
            .map_err(unreadable)?;
        Self::of_aliases(aliases)
    }

    pub fn read_preparsed_ucd(file: &Path) -> Result<Self, AbbreviationsError> {
        let unreadable = |source| AbbreviationsError::Read {
            file: file.to_path_buf(),
            source,
        };
        let records = csv::ReaderBuilder::new()
            .delimiter(b';')
            .comment(Some(b'#'))
            .has_headers(false)
            .flexible(true)
            .quoting(false)
            .from_path(file)
            .map_err(unreadable)?
            .into_records();
        let mut aliases = Vec::new();
        for record in records {
            let record = record.map_err(unreadable)?;
            let mut fields = record.iter();
            let (Some(PREPARSED_CODE_POINT), Some(code_point)) = (fields.next(), fields.next())
            else {
                continue;
            };
            let entries = (fields.filter_map(|field| field.strip_prefix(PREPARSED_NAME_ALIASES)))
                .flat_map(|entries| entries.split(','));
            for entry in entries {
                aliases.push(preparsed_alias(code_point, entry)?);
            }
        }
        Self::of_aliases(aliases)
    }

    fn of_aliases(aliases: Vec<NameAlias>) -> Result<Self, AbbreviationsError> {
        let mut abbreviations = BTreeMap::new();
        for alias in aliases {
            if let AliasKind::Abbreviation = alias.kind {
                let character = (u32::from_str_radix(&alias.code_point, 16).ok())
                    .and_then(char::from_u32)
                    .ok_or(AbbreviationsError::CodePoint(alias.code_point))?;
                let _first_abbreviation = abbreviations.entry(character).or_insert(alias.alias);
            }
        }
        Ok(Self(abbreviations))
    }

    pub fn of(&self, text: &str) -> Option<&str> {
        let mut characters = text.chars();
        match (characters.next(), characters.next()) {
            (Some(character), None) => self.0.get(&character).map(String::as_str),
            _ => None,
        }
    }
}

fn preparsed_alias(code_point: &str, entry: &str) -> Result<NameAlias, AbbreviationsError> {
    let (kind, alias) = entry
        .split_once('=')
        .ok_or_else(|| AbbreviationsError::AliasEntry {
            code_point: code_point.to_owned(),
            entry: entry.to_owned(),
        })?;
    let kind = AliasKind::deserialize(kind.into_deserializer()).map_err(|source| {
        AbbreviationsError::AliasKind {
            code_point: code_point.to_owned(),
            kind: kind.to_owned(),
            source,
        }
    })?;
    Ok(NameAlias {
        code_point: code_point.to_owned(),
        alias: alias.to_owned(),
        kind,
    })
}

#[cfg(test)]
mod tests;
