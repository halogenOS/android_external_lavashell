// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw::{AtlasFormat, DrawError, ImageId, ScalarError};
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::num::TryFromIntError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountedValue {
    FrameDataWords,
    BufferBytes,
    DescriptorSets,
    InstanceCount,
    RecordEntries,
    BlurLevels,
    PixelCoordinate,
    DrawnPixelCells,
    DrawnRuns,
    TimedSpans,
}

#[derive(Debug, thiserror::Error)]
pub enum GpuDrawError {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error("{value:?} is outside the integer range the backend uses")]
    OutOfRange {
        value: CountedValue,
        #[source]
        source: TryFromIntError,
    },
    #[error("{value:?} is larger than the backend can count")]
    TooLarge { value: CountedValue },
    #[error("a draw samples the {format:?} atlas page {page}, which the surface does not hold")]
    AtlasPageNotHeld { format: AtlasFormat, page: usize },
    #[error("a draw samples the image {image:?}, which the frame does not hold")]
    ImageNotHeld { image: ImageId },
    #[error(
        "the frame reads what lies below a layer, but its surface does not have an image to compose it in"
    )]
    ReadWithoutView,
    #[error(
        "the frame reads its destination, but its surface does not have an image to copy it into"
    )]
    ReadWithoutCopy,
    #[error("a buffer of {requested} bytes exceeds the {limit} bytes the device binds at once")]
    BufferBeyondLimit { requested: u64, limit: u64 },
    #[error(
        "the staged bytes cannot hold texels of {texel_bytes} bytes as the texel type of {written_bytes} bytes the caller writes"
    )]
    StagedTexelLayout {
        texel_bytes: usize,
        written_bytes: usize,
    },
    #[error("{written_bytes} bytes of texels do not fill the staged region of {size:?} texels")]
    StagedTexelCount {
        size: [u32; 2],
        written_bytes: usize,
    },
    #[error("the linear sRGB path received a color outside the sRGB gamut")]
    OutOfSrgbGamutColor,
    #[error("the linear sRGB path encountered a gradient without a rasterized ramp mask")]
    MissingSrgbGradientRamp,
}

impl GpuDrawError {
    pub fn range(value: CountedValue) -> impl Fn(TryFromIntError) -> Self {
        move |source| Self::OutOfRange { value, source }
    }

    #[must_use]
    pub fn into_draw_error(self, backend: &'static str) -> DrawError {
        match self {
            Self::Draw(failure) => failure,
            failure => DrawError::BackendFailed {
                backend,
                failure: ErasedFailure::of(failure),
            },
        }
    }
}

impl From<ScalarError> for GpuDrawError {
    fn from(failure: ScalarError) -> Self {
        Self::Draw(failure.into())
    }
}

impl NamesNextStep for GpuDrawError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Draw(failure) => failure.next_step(),
            Self::BufferBeyondLimit { .. } => NextStep::ChangeTheScene,
            Self::OutOfRange { .. }
            | Self::TooLarge { .. }
            | Self::AtlasPageNotHeld { .. }
            | Self::ImageNotHeld { .. }
            | Self::ReadWithoutView
            | Self::ReadWithoutCopy
            | Self::StagedTexelLayout { .. }
            | Self::StagedTexelCount { .. }
            | Self::OutOfSrgbGamutColor
            | Self::MissingSrgbGradientRamp => NextStep::ReportTheFailure,
        }
    }
}
