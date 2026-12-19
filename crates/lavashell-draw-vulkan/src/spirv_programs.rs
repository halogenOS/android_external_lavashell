// SPDX-License-Identifier: GPL-3.0-only
use crate::FastHashMap;
use crate::error::VulkanDrawError;
use lavashell_actor::ConsistentCell;
use lavashell_draw_shaders::{BlurOutput, Program, ShaderGroup, ShaderProgram, ShaderTarget};
use lavashell_vulkan::{
    Device, ImageSamplerPair, ShaderModule, ShaderPrecision, ShaderStage, ValidatedShaderWords,
};
use std::collections::hash_map::Entry;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum BuiltinProgram {
    Draw(ShaderGroup),
    External,
    Blur(BlurOutput),
    Encode,
    Decode,
    Copy,
    Levels,
    ShadowMask,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CachedWordsKey {
    program: BuiltinProgram,
    target: ShaderTarget,
    stage: ShaderStage,
    entry_point: &'static str,
    combined: Option<ImageSamplerPair>,
    precision: ShaderPrecision,
}

static BUILTIN_WORDS: ConsistentCell<Option<FastHashMap<CachedWordsKey, ValidatedShaderWords>>> =
    ConsistentCell::new(None);

impl BuiltinProgram {
    const fn of(program: ShaderProgram) -> Option<Self> {
        match program {
            ShaderProgram::Draw(group) => Some(Self::Draw(group)),
            ShaderProgram::External => Some(Self::External),
            ShaderProgram::Blur(output) => Some(Self::Blur(output)),
            ShaderProgram::Encode => Some(Self::Encode),
            ShaderProgram::Decode => Some(Self::Decode),
            ShaderProgram::Copy => Some(Self::Copy),
            ShaderProgram::Levels => Some(Self::Levels),
            ShaderProgram::ShadowMask => Some(Self::ShadowMask),
            ShaderProgram::Registered(_) => None,
        }
    }
}

fn cached_words(
    program: &Program,
    stage: ShaderStage,
    entry_point: &'static str,
    combined: Option<ImageSamplerPair>,
    precision: ShaderPrecision,
    build: impl FnOnce() -> Result<ValidatedShaderWords, VulkanDrawError>,
) -> Result<ValidatedShaderWords, VulkanDrawError> {
    let Some(builtin) = BuiltinProgram::of(program.id()) else {
        return build();
    };
    let key = CachedWordsKey {
        program: builtin,
        target: program.target(),
        stage,
        entry_point,
        combined,
        precision,
    };
    let mut cached = None;
    BUILTIN_WORDS.update(|entries| {
        cached = entries.as_ref().and_then(|map| map.get(&key)).cloned();
    });
    if let Some(words) = cached {
        return Ok(words);
    }
    let compiled = build()?;
    let mut stored = None;
    BUILTIN_WORDS.update(|entries| {
        let map = entries.get_or_insert_with(FastHashMap::default);
        stored = Some(match map.entry(key) {
            Entry::Occupied(existing) => existing.get().clone(),
            Entry::Vacant(missing) => missing.insert(compiled.clone()).clone(),
        });
    });
    Ok(stored.unwrap_or(compiled))
}

const fn failed(
    program: &Program,
    entry_point: &'static str,
) -> impl Fn(lavashell_vulkan::Error) -> VulkanDrawError {
    VulkanDrawError::compile(program.id(), entry_point)
}

pub(crate) fn words(
    program: &Program,
    stage: ShaderStage,
    entry_point: &'static str,
) -> Result<ValidatedShaderWords, VulkanDrawError> {
    cached_words(
        program,
        stage,
        entry_point,
        None,
        ShaderPrecision::Full,
        || {
            ValidatedShaderWords::compile(program.module(), stage, entry_point)
                .map_err(|error| failed(program, entry_point)(error.into()))
        },
    )
}

pub(crate) fn stage_module(
    device: &Arc<Device>,
    program: &Program,
    stage: ShaderStage,
    entry_point: &'static str,
) -> Result<ShaderModule, VulkanDrawError> {
    let words = words(program, stage, entry_point)?;
    ShaderModule::new(device, &words).map_err(failed(program, entry_point))
}

pub(crate) fn fragment_words(
    program: &Program,
    entry_point: &'static str,
    precision: ShaderPrecision,
) -> Result<ValidatedShaderWords, VulkanDrawError> {
    match precision {
        ShaderPrecision::Full => words(program, ShaderStage::Fragment, entry_point),
        ShaderPrecision::RelaxedFragmentColor => cached_words(
            program,
            ShaderStage::Fragment,
            entry_point,
            None,
            precision,
            || {
                words(program, ShaderStage::Fragment, entry_point)?
                    .with_precision(precision)
                    .map_err(|error| failed(program, entry_point)(error.into()))
            },
        ),
    }
}

pub(crate) fn fragment_module(
    device: &Arc<Device>,
    program: &Program,
    entry_point: &'static str,
    precision: ShaderPrecision,
) -> Result<ShaderModule, VulkanDrawError> {
    let words = fragment_words(program, entry_point, precision)?;
    ShaderModule::new(device, &words).map_err(failed(program, entry_point))
}

pub(crate) fn combined_words(
    program: &Program,
    entry_point: &'static str,
    pair: ImageSamplerPair,
) -> Result<ValidatedShaderWords, VulkanDrawError> {
    cached_words(
        program,
        ShaderStage::Fragment,
        entry_point,
        Some(pair),
        ShaderPrecision::Full,
        || {
            words(program, ShaderStage::Fragment, entry_point)?
                .combine_image_sampler(pair)
                .map_err(|error| failed(program, entry_point)(error.into()))
        },
    )
}

pub(crate) fn combining_fragment_words(
    program: &Program,
    entry_point: &'static str,
    pair: ImageSamplerPair,
    precision: ShaderPrecision,
) -> Result<ValidatedShaderWords, VulkanDrawError> {
    match precision {
        ShaderPrecision::Full => combined_words(program, entry_point, pair),
        ShaderPrecision::RelaxedFragmentColor => cached_words(
            program,
            ShaderStage::Fragment,
            entry_point,
            Some(pair),
            precision,
            || {
                combined_words(program, entry_point, pair)?
                    .with_precision(precision)
                    .map_err(|error| failed(program, entry_point)(error.into()))
            },
        ),
    }
}

pub(crate) fn combining_fragment_module(
    device: &Arc<Device>,
    program: &Program,
    entry_point: &'static str,
    pair: ImageSamplerPair,
    precision: ShaderPrecision,
) -> Result<ShaderModule, VulkanDrawError> {
    let words = combining_fragment_words(program, entry_point, pair, precision)?;
    ShaderModule::new(device, &words).map_err(failed(program, entry_point))
}

#[cfg(test)]
mod tests;
