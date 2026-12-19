// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod abbreviations;
mod casing;
mod code;
#[cfg(test)]
mod fixtures;
mod languages;
mod latinime;
mod shipping;

use std::path::Path;

use proc_macro2::TokenStream;
use thiserror::Error;

use abbreviations::AbbreviationsError;
pub use abbreviations::NameAliasSource;
use code::{CodeError, quote_shipped_layouts};
use latinime::{LatinIme, ReadError};
use shipping::{ShippingError, shipped_layouts};

#[derive(Debug, Error)]
pub enum GenerateError {
    #[error("cannot read the abbreviations of Unicode characters")]
    Abbreviations(#[from] AbbreviationsError),
    #[error("cannot read the keyboard layouts of LatinIME")]
    Read(#[from] ReadError),
    #[error("cannot choose the keyboard layouts to ship")]
    Shipping(#[from] ShippingError),
    #[error("cannot write the keyboard layouts as code")]
    Code(#[from] CodeError),
}

pub fn shipped_layouts_code(
    latinime: &Path,
    name_aliases: NameAliasSource<'_>,
) -> Result<TokenStream, GenerateError> {
    let abbreviations = name_aliases.read()?;
    let latinime = LatinIme::read(latinime, &abbreviations)?;
    Ok(quote_shipped_layouts(&shipped_layouts(&latinime)?)?)
}
