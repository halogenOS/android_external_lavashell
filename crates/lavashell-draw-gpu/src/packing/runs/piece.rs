// SPDX-License-Identifier: GPL-3.0-only
use super::super::RangeId;
use super::super::drawn_quads::DrawnQuads;
use crate::frame_inputs::ExternalSamplingKey;
use crate::glyph_pages::AtlasPage;
use crate::steps::{ImageTexture, Shading};
use lavashell_draw::{PixelRect, Placement, ProgramId};
use lavashell_draw_shaders::{
    Brushing, Coverage, ExternalBrushing, ProgramBrushing, ShaderFeatures, ShaderGroup,
};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(in crate::packing) struct PlacedDrawn<'a> {
    pub(in crate::packing) quads: &'a DrawnQuads,
    pub(in crate::packing) placement: Placement,
    pub(in crate::packing) encloses_box: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::packing) enum PieceBlend {
    #[default]
    Batch,
    Overwrite,
}

#[derive(Clone, Debug)]
pub(in crate::packing) struct RunPiece<Sampling> {
    pub(in crate::packing) coverage: Coverage,
    pub(in crate::packing) blend: PieceBlend,
    pub(in crate::packing) source: PieceSource<Sampling>,
    pub(in crate::packing) drawn_bounds: Option<PixelRect>,
    pub(in crate::packing) range: RangeId,
    pub(in crate::packing) instances: Range<u32>,
    pub(in crate::packing) needs: ShaderFeatures,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::packing) enum PieceSource<Sampling> {
    Brushed {
        mask: Option<AtlasPage>,
        image: Option<ImageTexture<Sampling>>,
    },
    Program(ProgramId),
}

impl<Sampling> PieceSource<Sampling> {
    pub(super) fn clear_textures(&mut self) {
        if let Self::Brushed { mask, image } = self {
            *mask = None;
            *image = None;
        }
    }
}

impl<Sampling: ExternalSamplingKey> PieceSource<Sampling> {
    pub(in crate::packing) fn shading(&self, group: ShaderGroup) -> Shading<Sampling> {
        match self {
            Self::Program(program) => Shading::Program(*program, ProgramBrushing::Covered),
            Self::Brushed { mask, image } => match image {
                Some(ImageTexture::External { sampling, .. }) => {
                    let brushing = if mask.is_some() {
                        ExternalBrushing::GlyphImage
                    } else {
                        ExternalBrushing::Image
                    };
                    Shading::External(brushing, *sampling)
                }
                Some(ImageTexture::Atlas(..)) => {
                    let brushing = if mask.is_some() {
                        Brushing::GlyphRamp
                    } else {
                        Brushing::Ramp
                    };
                    Shading::Built(brushing, group)
                }
                Some(ImageTexture::Uploaded(..)) => {
                    Shading::Built(Brushing::sampling(mask.is_some(), true), group)
                }
                None => Shading::Built(Brushing::sampling(mask.is_some(), false), group),
            },
        }
    }

    pub(super) fn take_textures(&mut self) -> (Option<AtlasPage>, Option<ImageTexture<Sampling>>) {
        match self {
            Self::Brushed { mask, image } => (mask.take(), image.take()),
            Self::Program(_) => (None, None),
        }
    }
}
