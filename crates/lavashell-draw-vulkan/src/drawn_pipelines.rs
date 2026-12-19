// SPDX-License-Identifier: GPL-3.0-only
mod codes;

use crate::FastHashSet;
use crate::device_record::{DeviceRecordKey, RecordReader, Truncated};
use crate::output_encode::OutputTexels;
use crate::pipelines::{PipelineKey, Pipelines, TargetFormat};
use codes::{
    blend_route_codes, blend_route_of_codes, blur_step_code, blur_step_of_code, brushing_code,
    brushing_of_code, is_valid_blend_route, output_texels_code, output_texels_of_code,
    shader_group_bits, shader_group_of_bits, shadow_mask_precision_code,
    shadow_mask_precision_of_code, target_format_code, target_format_of_code,
};
use lavashell_draw::MaskPrecision;
use lavashell_draw_shaders::{BlendRoute, BlurStep, Brushing, Partition, ShaderGroup};
use lavashell_enum_values::FlagSet;
use lavashell_vulkan::RecordedDrawnPipelines;
use std::mem;
use std::num::TryFromIntError;

const MANIFEST_MAGIC: [u8; 4] = *b"LVDP";
const MANIFEST_VERSION: u32 = 1;

const KIND_DRAW: u8 = 1;
const KIND_BLUR: u8 = 2;
const KIND_COPY: u8 = 3;
const KIND_ENCODE: u8 = 4;
const KIND_DECODE: u8 = 5;
const KIND_HALVE_LEVEL: u8 = 6;
const KIND_PLACE_LEVEL: u8 = 7;
const KIND_SHADOW_MASK: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PersistablePipelineKey {
    Draw(Brushing, BlendRoute, ShaderGroup, TargetFormat),
    Blur(BlurStep, TargetFormat),
    Copy(TargetFormat),
    Encode(OutputTexels),
    Decode,
    HalveLevel,
    PlaceLevel,
    ShadowMask(MaskPrecision),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NonPersistablePipelineKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum DrawnPipelinesDefect {
    #[error("the manifest ends before its last field")]
    Truncated,
    #[error("the manifest does not start with the drawn-pipelines header")]
    UnknownMagic,
    #[error(
        "the manifest has format version {version}, where this build reads version \
         {MANIFEST_VERSION}"
    )]
    OtherFormat { version: u32 },
    #[error("the manifest was recorded on another device or driver")]
    RecordedElsewhere,
    #[error("the manifest names pipeline kind {tag}, which this build does not have")]
    UnknownKind { tag: u8 },
    #[error("the manifest names brushing {code}, which this build does not have")]
    UnknownBrushing { code: u8 },
    #[error("the manifest names blend route {code}, which this build does not have")]
    UnknownBlendRoute { code: u8 },
    #[error("the manifest names blend mode {code}, which this build does not have")]
    UnknownBlendMode { code: u8 },
    #[error("the manifest pairs blend route {route} with an unsupported blend mode {mode}")]
    InvalidBlendRoute { route: u8, mode: u8 },
    #[error("the manifest names shader feature bits {bits:#06x}, which this build does not have")]
    UnknownShaderGroup { bits: u16 },
    #[error("the manifest names target format {code}, which this build does not have")]
    UnknownTargetFormat { code: u8 },
    #[error("the manifest names blur step {code}, which this build does not have")]
    UnknownBlurStep { code: u8 },
    #[error("the manifest names output texels {code}, which this build does not have")]
    UnknownOutputTexels { code: u8 },
    #[error("the manifest names shadow mask format {code}, which this build does not have")]
    UnknownShadowMaskFormat { code: u8 },
    #[error("the manifest repeats a pipeline entry")]
    DuplicateKey,
    #[error("the manifest holds {count} bytes after its last entry")]
    TrailingBytes { count: usize },
}

pub(crate) struct DrawnPipelinesStore {
    key: DeviceRecordKey,
    recorded: RecordedDrawnPipelines,
    observed_order: Vec<PersistablePipelineKey>,
    observed: FastHashSet<PersistablePipelineKey>,
    pending_prebuild: Vec<PersistablePipelineKey>,
    dirty: bool,
}

impl From<Truncated> for DrawnPipelinesDefect {
    fn from(Truncated: Truncated) -> Self {
        Self::Truncated
    }
}

impl TryFrom<PipelineKey> for PersistablePipelineKey {
    type Error = NonPersistablePipelineKey;

    fn try_from(key: PipelineKey) -> Result<Self, Self::Error> {
        match key {
            PipelineKey::Draw(brushing, route, group, format) if is_valid_blend_route(route) => {
                Ok(Self::Draw(brushing, route, group, format))
            }
            PipelineKey::Blur(step, format) => Ok(Self::Blur(step, format)),
            PipelineKey::Copy(format) => Ok(Self::Copy(format)),
            PipelineKey::Encode(texels) => Ok(Self::Encode(texels)),
            PipelineKey::Decode => Ok(Self::Decode),
            PipelineKey::HalveLevel => Ok(Self::HalveLevel),
            PipelineKey::PlaceLevel => Ok(Self::PlaceLevel),
            PipelineKey::ShadowMask(format) => Ok(Self::ShadowMask(format)),
            PipelineKey::Draw(..) | PipelineKey::Program(..) | PipelineKey::External(_) => {
                Err(NonPersistablePipelineKey)
            }
        }
    }
}

impl From<PersistablePipelineKey> for PipelineKey {
    fn from(key: PersistablePipelineKey) -> Self {
        match key {
            PersistablePipelineKey::Draw(brushing, route, group, format) => {
                Self::Draw(brushing, route, group, format)
            }
            PersistablePipelineKey::Blur(step, format) => Self::Blur(step, format),
            PersistablePipelineKey::Copy(format) => Self::Copy(format),
            PersistablePipelineKey::Encode(texels) => Self::Encode(texels),
            PersistablePipelineKey::Decode => Self::Decode,
            PersistablePipelineKey::HalveLevel => Self::HalveLevel,
            PersistablePipelineKey::PlaceLevel => Self::PlaceLevel,
            PersistablePipelineKey::ShadowMask(format) => Self::ShadowMask(format),
        }
    }
}

fn is_valid_for_partition(key: PersistablePipelineKey, partition: &Partition) -> bool {
    match key {
        PersistablePipelineKey::Draw(_, _, group, _) => {
            partition.members().iter().any(|menu| menu.group() == group)
        }
        PersistablePipelineKey::Blur(..)
        | PersistablePipelineKey::Copy(_)
        | PersistablePipelineKey::Encode(_)
        | PersistablePipelineKey::Decode
        | PersistablePipelineKey::HalveLevel
        | PersistablePipelineKey::PlaceLevel
        | PersistablePipelineKey::ShadowMask(_) => true,
    }
}

fn write_key(key: PersistablePipelineKey, out: &mut Vec<u8>) {
    match key {
        PersistablePipelineKey::Draw(brushing, route, group, format) => {
            out.push(KIND_DRAW);
            out.push(brushing_code(brushing));
            out.extend(blend_route_codes(route));
            out.extend(shader_group_bits(group).to_le_bytes());
            out.push(target_format_code(format));
        }
        PersistablePipelineKey::Blur(step, format) => {
            out.extend([KIND_BLUR, blur_step_code(step), target_format_code(format)]);
        }
        PersistablePipelineKey::Copy(format) => {
            out.extend([KIND_COPY, target_format_code(format)]);
        }
        PersistablePipelineKey::Encode(texels) => {
            out.extend([KIND_ENCODE, output_texels_code(texels)]);
        }
        PersistablePipelineKey::Decode => out.push(KIND_DECODE),
        PersistablePipelineKey::HalveLevel => out.push(KIND_HALVE_LEVEL),
        PersistablePipelineKey::PlaceLevel => out.push(KIND_PLACE_LEVEL),
        PersistablePipelineKey::ShadowMask(precision) => {
            out.extend([KIND_SHADOW_MASK, shadow_mask_precision_code(precision)]);
        }
    }
}

fn read_key(reader: &mut RecordReader<'_>) -> Result<PersistablePipelineKey, DrawnPipelinesDefect> {
    match reader.byte()? {
        KIND_DRAW => {
            let brushing = brushing_of_code(reader.byte()?)?;
            let route = blend_route_of_codes(reader.bytes()?)?;
            let group = shader_group_of_bits(reader.u16_le()?)?;
            let format = target_format_of_code(reader.byte()?)?;
            Ok(PersistablePipelineKey::Draw(brushing, route, group, format))
        }
        KIND_BLUR => {
            let step = blur_step_of_code(reader.byte()?)?;
            let format = target_format_of_code(reader.byte()?)?;
            Ok(PersistablePipelineKey::Blur(step, format))
        }
        KIND_COPY => Ok(PersistablePipelineKey::Copy(target_format_of_code(
            reader.byte()?,
        )?)),
        KIND_ENCODE => Ok(PersistablePipelineKey::Encode(output_texels_of_code(
            reader.byte()?,
        )?)),
        KIND_DECODE => Ok(PersistablePipelineKey::Decode),
        KIND_HALVE_LEVEL => Ok(PersistablePipelineKey::HalveLevel),
        KIND_PLACE_LEVEL => Ok(PersistablePipelineKey::PlaceLevel),
        KIND_SHADOW_MASK => Ok(PersistablePipelineKey::ShadowMask(
            shadow_mask_precision_of_code(reader.byte()?)?,
        )),
        tag => Err(DrawnPipelinesDefect::UnknownKind { tag }),
    }
}

pub(crate) fn encode_manifest(
    keys: &[PersistablePipelineKey],
    identity: &DeviceRecordKey,
) -> Result<Vec<u8>, TryFromIntError> {
    let count = u32::try_from(keys.len())?;
    let mut manifest = Vec::new();
    manifest.extend(MANIFEST_MAGIC);
    manifest.extend(MANIFEST_VERSION.to_le_bytes());
    identity.write_to(&mut manifest);
    manifest.extend(count.to_le_bytes());
    for &key in keys {
        write_key(key, &mut manifest);
    }
    Ok(manifest)
}

pub(crate) fn decode_manifest(
    bytes: &[u8],
    identity: &DeviceRecordKey,
) -> Result<Vec<PersistablePipelineKey>, DrawnPipelinesDefect> {
    let mut reader = RecordReader::new(bytes);
    if reader.bytes::<4>()? != MANIFEST_MAGIC {
        return Err(DrawnPipelinesDefect::UnknownMagic);
    }
    let version = reader.u32_le()?;
    if version != MANIFEST_VERSION {
        return Err(DrawnPipelinesDefect::OtherFormat { version });
    }
    if DeviceRecordKey::read_from(&mut reader)? != *identity {
        return Err(DrawnPipelinesDefect::RecordedElsewhere);
    }
    let count = reader.u32_le()?;
    let mut keys = Vec::new();
    let mut seen = FastHashSet::default();
    for _ in 0..count {
        let key = read_key(&mut reader)?;
        if !seen.insert(key) {
            return Err(DrawnPipelinesDefect::DuplicateKey);
        }
        keys.push(key);
    }
    match reader.remaining() {
        0 => Ok(keys),
        count => Err(DrawnPipelinesDefect::TrailingBytes { count }),
    }
}

impl DrawnPipelinesStore {
    pub(crate) fn restore(
        key: DeviceRecordKey,
        stored: Option<&[u8]>,
        recorded: RecordedDrawnPipelines,
    ) -> Self {
        let observed_order = match stored {
            Some(bytes) => match decode_manifest(bytes, &key) {
                Ok(keys) => keys,
                Err(defect) => {
                    log::info!(
                        "the draw backend does not prebuild from the stored drawn pipelines \
                         manifest, since it does not apply: {defect}"
                    );
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        let observed = observed_order.iter().copied().collect();
        let pending_prebuild = observed_order.clone();
        Self {
            key,
            recorded,
            observed_order,
            observed,
            pending_prebuild,
            dirty: false,
        }
    }

    pub(crate) fn retain_supported(&mut self, partition: &Partition, pipelines: &Pipelines) {
        self.retain_valid(|key| {
            is_valid_for_partition(key, partition) && pipelines.supports_persistable(key)
        });
    }

    pub(crate) fn retain_for_partition(&mut self, partition: &Partition) {
        self.retain_valid(|key| is_valid_for_partition(key, partition));
    }

    fn retain_valid(&mut self, keep: impl Fn(PersistablePipelineKey) -> bool) {
        let before = self.observed_order.len();
        self.observed_order.retain(|&key| keep(key));
        self.observed.retain(|&key| keep(key));
        self.pending_prebuild.retain(|&key| keep(key));
        if self.observed_order.len() != before {
            self.dirty = true;
        }
    }

    pub(crate) fn take_pending_prebuild(&mut self, pipelines: &Pipelines) -> Vec<PipelineKey> {
        mem::take(&mut self.pending_prebuild)
            .into_iter()
            .map(PipelineKey::from)
            .filter(|&key| !pipelines.is_built(key))
            .collect()
    }

    pub(crate) fn record(
        &mut self,
        keys: &[PipelineKey],
        partition: &Partition,
        pipelines: &Pipelines,
    ) {
        let mut added = false;
        for &key in keys {
            let Ok(persistable) = PersistablePipelineKey::try_from(key) else {
                continue;
            };
            if is_valid_for_partition(persistable, partition)
                && pipelines.supports_persistable(persistable)
                && self.observed.insert(persistable)
            {
                self.observed_order.push(persistable);
                added = true;
            }
        }
        if added || self.dirty {
            self.dirty = false;
            self.publish();
        }
    }

    fn publish(&self) {
        match encode_manifest(&self.observed_order, &self.key) {
            Ok(manifest) => self.recorded.publish(manifest),
            Err(failure) => log::warn!(
                "the draw backend does not keep its drawn pipelines manifest for the next start, \
                 since the count of recorded pipelines is beyond the range of the manifest; the \
                 cause: {failure}"
            ),
        }
    }
}

#[cfg(test)]
mod tests;
