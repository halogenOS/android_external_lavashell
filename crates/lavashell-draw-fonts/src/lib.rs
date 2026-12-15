// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod axis;
mod error;
mod face;
mod family;
mod generic;
mod matching;
mod set;
mod source;
mod web_font;

pub use axis::{AxisSetting, AxisTag};
pub use error::{FontError, FontSourceError, QueryFailure};
pub use face::{FaceBytes, FaceData, FaceFile, FaceId, FontFace, FontInstance, SharedFontBytes};
pub use family::FontFamily;
pub use generic::{GenericFamily, UnknownGenericFamily};
pub use matching::{FaceStyle, FaceWeight, Slope};
pub use set::{FailureCursor, FontSet};
pub use source::{
    BindingPlace, BindingStrength, FamilyBinding, FamilyFaces, FontFileReader, FontSource,
    SystemFonts, add_file_reader, add_source,
};
pub use web_font::WebFontFormat;

#[cfg(test)]
mod tests;
