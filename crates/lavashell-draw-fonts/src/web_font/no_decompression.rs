// SPDX-License-Identifier: GPL-3.0-only
use super::WebFontFormat;
use crate::face::SharedBytes;
use std::fmt;

pub(crate) fn decompress_to_sfnt(data: SharedBytes) -> Result<SharedBytes, WebFontFormat> {
    WebFontFormat::of((*data).as_ref()).map_or(Ok(data), Err)
}

pub(crate) fn write_decompression_failure(
    format: WebFontFormat,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    write!(
        f,
        "this build does not include {format} web font decompression"
    )
}
