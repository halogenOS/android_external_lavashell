// SPDX-License-Identifier: GPL-3.0-only
use super::{Packing, RangeId};
use crate::error::GpuDrawError;
use crate::frame_inputs::{ExternalSamplingKey, SampledExternal};
use crate::uploaded_images::ImageUse;
use lavashell_draw::{
    AtlasMaskKey, AtlasSlot, ClipStack, DrawError, ExternalImageId, ExternalToneMap, GlyphMaskKey,
    ImageHandle, ImageSource, OutlineClip, ResidentHandle, RoundedRectShape, SampledTransfer,
    ShapeId,
};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum LeafInput<Sampling> {
    ResidentMask {
        handle: ResidentHandle,
        slot: AtlasSlot,
    },
    MissingMask(AtlasMaskKey),
    Image {
        source: ImageSource,
        used: ImageUse,
    },
    Bound {
        image: ExternalImageId,
        transfer: SampledTransfer,
        sampled: Option<SampledExternal<Sampling>>,
        tone_map: ExternalToneMap,
    },
}

impl<'frame, Sampling: ExternalSamplingKey> Packing<'frame, Sampling> {
    fn read(&mut self, input: LeafInput<Sampling>) {
        if let RangeId::Leaf(_) = self.target {
            self.data.inputs_scratch.push(input);
        }
    }

    pub(super) fn shape(&self, id: ShapeId) -> Result<RoundedRectShape, GpuDrawError> {
        self.shapes
            .shape(id)
            .copied()
            .ok_or_else(|| GpuDrawError::from(DrawError::MissingShape))
    }

    pub(super) fn clips_of(&self, clip: ClipStack) -> &'frame [OutlineClip] {
        self.shapes.outline_clips(clip)
    }

    fn record_mask(&mut self, key: AtlasMaskKey) {
        let input = match self.atlas.resident_mask_handle(&key) {
            Some((handle, slot)) => LeafInput::ResidentMask { handle, slot },
            None => LeafInput::MissingMask(key),
        };
        self.data.inputs_scratch.push(input);
    }

    pub(super) fn read_mask(&mut self, key: AtlasMaskKey) {
        if matches!(self.target, RangeId::Leaf(_)) {
            self.record_mask(key);
        }
    }

    pub(super) fn start_glyph_mask_reads(&mut self) {
        if matches!(self.target, RangeId::Leaf(_)) {
            self.data.seen_glyph_masks_scratch.clear();
        }
    }

    pub(super) fn read_glyph_mask(&mut self, key: GlyphMaskKey) {
        if matches!(self.target, RangeId::Leaf(_)) && self.data.seen_glyph_masks_scratch.insert(key)
        {
            self.record_mask(AtlasMaskKey::Glyph(key));
        }
    }

    pub(super) fn read_image(&mut self, source: &ImageSource, used: ImageUse) {
        self.read(LeafInput::Image {
            source: source.clone(),
            used,
        });
    }

    pub(super) fn read_bound(
        &mut self,
        image: &ExternalImageId,
        transfer: SampledTransfer,
        tone_map: ExternalToneMap,
    ) {
        let sampled = self.root.external.sampled(image);
        self.read(LeafInput::Bound {
            image: image.clone(),
            transfer,
            sampled,
            tone_map,
        });
    }

    fn still_reads(&mut self, input: &LeafInput<Sampling>) -> bool {
        match input {
            LeafInput::ResidentMask { handle, slot } => {
                self.atlas.touch_resident(*handle) == Some(*slot)
            }
            LeafInput::MissingMask(key) => self.atlas.resident_mask(key).is_none(),
            LeafInput::Image { source, used } => {
                decoded_handle(source).is_some_and(|handle| *handle == used.handle)
            }
            LeafInput::Bound {
                image,
                transfer,
                sampled,
                tone_map,
            } => {
                self.root.external.sampled(image) == *sampled
                    && ExternalToneMap::for_surface(*transfer, self.root.output_headroom)
                        == *tone_map
            }
        }
    }

    pub(super) fn reads_the_same(&mut self, inputs: &[LeafInput<Sampling>]) -> bool {
        (inputs.iter()).all(|input| self.still_reads(input))
    }

    pub(super) fn use_inputs(&mut self, inputs: &[LeafInput<Sampling>]) {
        for input in inputs {
            match input {
                LeafInput::Image { used, .. } => self.data.image_uses.push(used.clone()),
                LeafInput::Bound { image, .. } => self.data.external_uses.push(image.clone()),
                LeafInput::ResidentMask { .. } | LeafInput::MissingMask(_) => {}
            }
        }
    }
}

fn decoded_handle(source: &ImageSource) -> Option<&ImageHandle> {
    match source {
        ImageSource::Decoded { image, .. } => Some(image),
        ImageSource::External { .. } => None,
    }
}

#[cfg(test)]
mod tests;
