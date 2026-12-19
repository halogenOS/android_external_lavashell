// SPDX-License-Identifier: GPL-3.0-only
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::{fs, io, process};

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};

use crate::{BuildScriptError, write};

pub fn write_code(file: PathBuf, code: TokenStream) -> Result<(), BuildScriptError> {
    let mut text = String::new();
    push_code(&mut text, code);
    write(file, text)
}

pub fn replace_with_code(output: &Path, code: TokenStream) -> Result<(), BuildScriptError> {
    let staging = staging_file(output)?;
    write_code(staging.clone(), code)
        .and_then(|()| {
            fs::rename(&staging, output).map_err(|source| BuildScriptError::Replace {
                file: output.to_owned(),
                source,
            })
        })
        .map_err(|failure| match fs::remove_file(&staging) {
            Ok(()) => failure,
            Err(removal) if removal.kind() == io::ErrorKind::NotFound => failure,
            Err(removal) => BuildScriptError::StagingLeft {
                staging,
                removal,
                source: Box::new(failure),
            },
        })
}

fn staging_file(output: &Path) -> Result<PathBuf, BuildScriptError> {
    let name = output
        .file_name()
        .ok_or_else(|| BuildScriptError::OutputNotFile(output.to_owned()))?;
    let mut staging = OsString::from(".");
    staging.push(name);
    staging.push(format!(".{}.tmp", process::id()));
    Ok(output.with_file_name(staging))
}

fn push_code(text: &mut String, code: TokenStream) {
    for token in code {
        match token {
            TokenTree::Group(group) => {
                let (open, close) = match group.delimiter() {
                    Delimiter::Parenthesis => ("(", ") "),
                    Delimiter::Brace => ("{", "} "),
                    Delimiter::Bracket => ("[", "] "),
                    Delimiter::None => ("", ""),
                };
                text.push_str(open);
                push_code(text, group.stream());
                text.push_str(close);
            }
            TokenTree::Punct(punct) => {
                text.push(punct.as_char());
                match (punct.as_char(), punct.spacing()) {
                    (',' | ';', _) => text.push('\n'),
                    (_, Spacing::Alone) => text.push(' '),
                    (_, Spacing::Joint) => {}
                }
            }
            TokenTree::Ident(ident) => {
                text.push_str(&ident.to_string());
                text.push(' ');
            }
            TokenTree::Literal(literal) => {
                push_literal(text, &literal.to_string());
                text.push(' ');
            }
        }
    }
}

fn push_literal(text: &mut String, literal: &str) {
    if !literal.bytes().all(|byte| byte.is_ascii_digit()) {
        text.push_str(literal);
        return;
    }
    for (index, digit) in literal.char_indices() {
        if index > 0 && (literal.len() - index).is_multiple_of(3) {
            text.push('_');
        }
        text.push(digit);
    }
}

#[cfg(test)]
mod tests;
