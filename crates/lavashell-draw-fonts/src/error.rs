// SPDX-License-Identifier: GPL-3.0-only
use crate::face::FaceFile;
use crate::web_font::{WebFontFormat, write_decompression_failure};
use std::path::PathBuf;
use std::sync::Arc;
use std::{error, fmt, io};

#[derive(Clone, Debug)]
pub enum FontError {
    DecodeFace {
        index: u32,
    },
    DecompressWebFont {
        format: WebFontFormat,
    },
    ReadFaceFile {
        file: FaceFile,
        source: Arc<io::Error>,
    },
    DecodeFaceFile {
        file: FaceFile,
        source: Box<FontError>,
    },
}

#[derive(Clone, Debug)]
pub enum QueryFailure {
    Unavailable,
    Failed,
    NoMatch,
    TypeMismatch,
    MissingValue,
    NotText,
    OutOfMemory,
    FaceIndexOutOfRange { path: PathBuf, index: usize },
}

#[derive(Clone, Debug)]
pub enum FontSourceError {
    ListFamilyFaces {
        family: String,
        cause: QueryFailure,
    },
    ListFallbackFaces {
        character: char,
        cause: QueryFailure,
    },
    ReadSystemFace {
        source: FontError,
    },
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DecodeFace { index } => {
                write!(f, "the bytes do not contain a font face at index {index}")
            }
            Self::DecompressWebFont { format } => write_decompression_failure(*format, f),
            Self::ReadFaceFile { file, .. } => write!(f, "the {file} cannot be read"),
            Self::DecodeFaceFile { file, .. } => {
                write!(f, "the {file} does not contain a font face")
            }
        }
    }
}

impl error::Error for FontError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::ReadFaceFile { source, .. } => Some(source.as_ref()),
            Self::DecodeFaceFile { source, .. } => Some(source.as_ref()),
            Self::DecodeFace { .. } | Self::DecompressWebFont { .. } => None,
        }
    }
}

impl fmt::Display for QueryFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("the font source is not available"),
            Self::Failed => f.write_str("the font source reports that the query failed"),
            Self::NoMatch => f.write_str("the font source finds nothing that matches"),
            Self::TypeMismatch => f.write_str("the font source returns a value of another type"),
            Self::MissingValue => f.write_str("the font source returns a font without a value"),
            Self::NotText => f.write_str("the font source returns a name that is not text"),
            Self::OutOfMemory => f.write_str("the font source runs out of memory"),
            Self::FaceIndexOutOfRange { path, index } => write!(
                f,
                "the font source names face {index} of {}, beyond the range of a face index",
                path.display()
            ),
        }
    }
}

impl error::Error for QueryFailure {}

impl fmt::Display for FontSourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ListFamilyFaces { family, .. } => {
                write!(
                    f,
                    "a font source cannot list the faces in the family {family}"
                )
            }
            Self::ListFallbackFaces { character, .. } => write!(
                f,
                "a font source cannot list the faces that contain U+{:04X}",
                u32::from(*character)
            ),
            Self::ReadSystemFace { .. } => f.write_str("a system font face cannot be read"),
        }
    }
}

impl error::Error for FontSourceError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::ListFamilyFaces { cause, .. } | Self::ListFallbackFaces { cause, .. } => {
                Some(cause)
            }
            Self::ReadSystemFace { source } => Some(source),
        }
    }
}
