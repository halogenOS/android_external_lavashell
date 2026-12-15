// SPDX-License-Identifier: GPL-3.0-only
use super::WebFontFormat;
use crate::face::SharedFontBytes;
use std::fmt;
use std::sync::Arc;
use wuff::WuffErr;

pub(crate) fn decompress_to_sfnt(data: SharedFontBytes) -> Result<SharedFontBytes, WebFontFormat> {
    let bytes = (*data).as_ref();
    let Some(format) = WebFontFormat::of(bytes) else {
        return Ok(data);
    };
    let decompressed = match format {
        WebFontFormat::Woff => wuff::decompress_woff1(bytes),
        WebFontFormat::Woff2 => wuff::decompress_woff2(bytes),
    };
    decompressed
        .map(|sfnt| {
            let shared: SharedFontBytes = Arc::new(sfnt);
            shared
        })
        .map_err(|WuffErr::GenericError| format)
}

pub(crate) fn write_decompression_failure(
    format: WebFontFormat,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    write!(f, "the {format} data does not decompress to a font")
}
