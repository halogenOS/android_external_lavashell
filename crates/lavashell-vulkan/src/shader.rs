// SPDX-License-Identifier: GPL-3.0-only
use crate::error::next_step_after;
use crate::{DescriptorKind, Device, DeviceFeature, Error, Features};
use ash::vk;
use lavashell_enum_values::FlagSet;
use lavashell_enum_values::flag_set;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use naga::back::spv;
use naga::compact::{KeepUnused, compact};
use naga::proc::{BoundsCheckPolicies, BoundsCheckPolicy};
use naga::valid::{
    Capabilities, FunctionInfo, ModuleInfo, ValidationError, ValidationFlags, Validator,
};
use naga::{
    AddressSpace, Binding, Expression, Function, Handle, ImageClass, ImageDimension, Module,
    ScalarKind, StorageAccess, Type, TypeInner, WithSpan,
};
use std::collections::BTreeSet;
use std::ffi::{CString, NulError};
use std::sync::Arc;

mod combined_sampler;
mod relaxed_precision;
#[cfg(test)]
mod tests;

pub use combined_sampler::{CombineSamplerError, ImageSamplerPair, PairRole, ResourceSlot};
pub use relaxed_precision::RelaxPrecisionError;

flag_set!(pub enum ShaderStage in ShaderStages { Vertex, Fragment } pub const ALL;);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderPrecision {
    Full,
    RelaxedFragmentColor,
}

#[derive(Debug, thiserror::Error)]
pub enum ShaderError {
    #[error("the shader module fails validation")]
    Validate(#[source] Box<WithSpan<ValidationError>>),
    #[error("the entry point name contains a zero byte")]
    EntryPointName(#[source] NulError),
    #[error("the module lacks a {stage:?} entry point named {name:?}")]
    EntryPoint { stage: ShaderStage, name: String },
    #[error(
        "the shader declares binding {binding} of set {set} with a resource outside read-only storage buffers, 2D sampled images and samplers"
    )]
    Resource { set: u32, binding: u32 },
    #[error(
        "the function {function:?} loads an image at unsigned vector coordinates, which the SPIR-V writer bounds with an invalid constant"
    )]
    UnsignedImageLoadCoordinates { function: Option<String> },
    #[error("cannot write the shader as SPIR-V")]
    WriteSpirv(#[source] spv::Error),
    #[error("cannot combine the image and the sampler of the pair")]
    CombineSampler(#[source] CombineSamplerError),
    #[error("cannot relax the fragment color precision of the shader")]
    RelaxPrecision(#[source] RelaxPrecisionError),
    #[error("cannot create a shader module")]
    CreateModule(#[source] vk::Result),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShaderBinding {
    pub(crate) set: u32,
    pub(crate) binding: u32,
    pub(crate) kind: DescriptorKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShaderInterface {
    pub(crate) bindings: Vec<ShaderBinding>,
    pub(crate) push_constant_size: Option<u32>,
    pub(crate) inputs: BTreeSet<u32>,
    pub(crate) outputs: BTreeSet<u32>,
}

#[derive(Clone, Copy)]
pub(crate) struct StageInterface<'shader> {
    pub(crate) stage: ShaderStage,
    pub(crate) interface: &'shader ShaderInterface,
}

#[derive(Clone)]
struct ValidatedShaderData {
    words: Vec<u32>,
    stage: ShaderStage,
    entry_point: CString,
    interface: ShaderInterface,
    needs: Features,
}

#[derive(Clone)]
pub struct ValidatedShaderWords {
    data: Arc<ValidatedShaderData>,
}

pub struct ShaderModule {
    device: Arc<Device>,
    handle: vk::ShaderModule,
    stage: ShaderStage,
    entry_point: CString,
    interface: ShaderInterface,
}

impl ShaderStage {
    const fn naga(self) -> naga::ShaderStage {
        match self {
            Self::Vertex => naga::ShaderStage::Vertex,
            Self::Fragment => naga::ShaderStage::Fragment,
        }
    }

    pub(crate) const fn flags(self) -> vk::ShaderStageFlags {
        match self {
            Self::Vertex => vk::ShaderStageFlags::VERTEX,
            Self::Fragment => vk::ShaderStageFlags::FRAGMENT,
        }
    }
}

impl ShaderStages {
    pub(crate) fn flags(self) -> vk::ShaderStageFlags {
        (self.iter())
            .map(ShaderStage::flags)
            .fold(vk::ShaderStageFlags::empty(), |all, flags| all | flags)
    }
}

impl ValidatedShaderWords {
    pub fn compile(
        module: &Module,
        stage: ShaderStage,
        entry_point: &str,
    ) -> Result<Self, ShaderError> {
        let name = CString::new(entry_point).map_err(ShaderError::EntryPointName)?;
        let mut module = module.clone();
        retain_entry_point(&mut module, stage, entry_point)?;
        let full_info = validate(&module)?;
        refuse_unsigned_image_load_coordinates(&module, &full_info)?;
        compact(&mut module, KeepUnused::No);
        let module = &module;
        let info = validate(module)?;
        let interface = interface(module, &info, 0)?;
        let pipeline = spv::PipelineOptions {
            shader_stage: stage.naga(),
            entry_point: entry_point.to_owned(),
        };
        let words = spv::write_vec(module, &info, &spirv_options(), Some(&pipeline))
            .map_err(ShaderError::WriteSpirv)?;
        Ok(Self {
            data: Arc::new(ValidatedShaderData {
                words,
                stage,
                entry_point: name,
                needs: needed_features(module, 0, &interface),
                interface,
            }),
        })
    }

    #[must_use]
    pub fn words(&self) -> &[u32] {
        &self.data.words
    }

    pub(crate) fn stage_interface(&self) -> StageInterface<'_> {
        StageInterface {
            stage: self.data.stage,
            interface: &self.data.interface,
        }
    }

    pub fn combine_image_sampler(self, pair: ImageSamplerPair) -> Result<Self, ShaderError> {
        let combine = |error| ShaderError::CombineSampler(error);
        let mut interface = self.data.interface.clone();
        interface.combine(pair).map_err(combine)?;
        let words = combined_sampler::combine_words(&self.data.words, pair).map_err(combine)?;
        Ok(Self {
            data: Arc::new(ValidatedShaderData {
                words,
                stage: self.data.stage,
                entry_point: self.data.entry_point.clone(),
                interface,
                needs: self.data.needs,
            }),
        })
    }

    pub fn with_precision(self, precision: ShaderPrecision) -> Result<Self, ShaderError> {
        match precision {
            ShaderPrecision::Full => Ok(self),
            ShaderPrecision::RelaxedFragmentColor => {
                if self.data.stage != ShaderStage::Fragment {
                    return Err(ShaderError::RelaxPrecision(
                        RelaxPrecisionError::NotFragmentShader,
                    ));
                }
                let words = relaxed_precision::relax_fragment_color_words(&self.data.words)
                    .map_err(ShaderError::RelaxPrecision)?;
                Ok(Self {
                    data: Arc::new(ValidatedShaderData {
                        words,
                        stage: self.data.stage,
                        entry_point: self.data.entry_point.clone(),
                        interface: self.data.interface.clone(),
                        needs: self.data.needs,
                    }),
                })
            }
        }
    }
}

impl ShaderModule {
    pub fn new(device: &Arc<Device>, shader: &ValidatedShaderWords) -> Result<Self, Error> {
        device
            .physical_device()
            .require_version(vk::API_VERSION_1_1)?;
        let enabled = device.features();
        if let Some(feature) = shader
            .data
            .needs
            .iter()
            .find(|feature| !enabled.contains(*feature))
        {
            return Err(Error::FeatureNotEnabled(feature));
        }
        let info = vk::ShaderModuleCreateInfo::default().code(&shader.data.words);
        // SAFETY: ash 0.38 offers vkCreateShaderModule only as an unsafe function. The device exists as long as its
        // `Arc` and offers Vulkan 1.1, which accepts SPIR-V 1.3. naga wrote the words as SPIR-V 1.3 from a module that
        // passed every validation of naga. `combine_image_sampler` changes them only where the one image of its pair
        // is sampled with the one sampler of its pair, which it replaces by a load of the image as a combined image
        // sampler, and refuses words that use either otherwise. `with_precision` adds only core SPIR-V 1.0
        // `RelaxedPrecision` decorations on numeric fragment color values and fragment output or local variables. The
        // device enabled each feature that the module needs, which includes robust buffer access for every module that
        // reads a storage buffer, so the storage buffer reads that naga wrote without bounds checks cannot reach memory
        // outside the bound range. Robust buffer access does not cover images, so naga clamps every image load into the
        // image it reads.
        let handle = unsafe { device.ash().create_shader_module(&info, None) }
            .map_err(ShaderError::CreateModule)?;
        Ok(Self {
            device: device.clone(),
            handle,
            stage: shader.data.stage,
            entry_point: shader.data.entry_point.clone(),
            interface: shader.data.interface.clone(),
        })
    }

    #[must_use]
    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    #[must_use]
    pub fn stage(&self) -> ShaderStage {
        self.stage
    }

    pub(crate) fn stage_interface(&self) -> StageInterface<'_> {
        StageInterface {
            stage: self.stage,
            interface: &self.interface,
        }
    }

    pub(crate) fn stage_info(&self) -> vk::PipelineShaderStageCreateInfo<'_> {
        vk::PipelineShaderStageCreateInfo::default()
            .stage(self.stage.flags())
            .module(self.handle)
            .name(&self.entry_point)
    }
}

impl Drop for ShaderModule {
    fn drop(&mut self) {
        // SAFETY: ash 0.38 offers vkDestroyShaderModule only as an unsafe function. The module belongs to the device. A
        // pipeline needs a module only while it is created, so the destruction of the module does not affect it.
        unsafe { self.device.ash().destroy_shader_module(self.handle, None) };
    }
}

impl NamesNextStep for ShaderError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::CreateModule(result) => next_step_after(*result),
            Self::Validate(_)
            | Self::EntryPointName(_)
            | Self::EntryPoint { .. }
            | Self::Resource { .. }
            | Self::UnsignedImageLoadCoordinates { .. }
            | Self::WriteSpirv(_)
            | Self::CombineSampler(_)
            | Self::RelaxPrecision(_) => NextStep::ReportTheFailure,
        }
    }
}

fn retain_entry_point(
    module: &mut Module,
    stage: ShaderStage,
    entry_point: &str,
) -> Result<(), ShaderError> {
    module
        .entry_points
        .retain(|entry| entry.name == entry_point && entry.stage == stage.naga());
    if module.entry_points.is_empty() {
        return Err(ShaderError::EntryPoint {
            stage,
            name: entry_point.to_owned(),
        });
    }
    Ok(())
}

fn validate(module: &Module) -> Result<ModuleInfo, ShaderError> {
    let capabilities = Capabilities::PUSH_CONSTANT | Capabilities::DUAL_SOURCE_BLENDING;
    Validator::new(ValidationFlags::all(), capabilities)
        .validate(module)
        .map_err(|error| ShaderError::Validate(Box::new(error)))
}

fn interface(
    module: &Module,
    info: &ModuleInfo,
    index: usize,
) -> Result<ShaderInterface, ShaderError> {
    let function_info = info.get_entry_point(index);
    let used = (module.global_variables.iter())
        .filter(|(handle, _)| !function_info[*handle].is_empty())
        .map(|(_, variable)| variable)
        .collect::<Vec<_>>();
    let bindings = (used.iter())
        .filter_map(|variable| {
            variable
                .binding
                .as_ref()
                .map(|resource| (resource, variable))
        })
        .map(|(resource, variable)| {
            let (set, binding) = (resource.group, resource.binding);
            (descriptor_kind(variable.space, &module.types[variable.ty].inner))
                .map(|kind| ShaderBinding { set, binding, kind })
                .ok_or(ShaderError::Resource { set, binding })
        })
        .collect::<Result<_, _>>()?;
    let push_constant_size = (used.iter())
        .filter(|variable| variable.space == AddressSpace::PushConstant)
        .map(|variable| module.types[variable.ty].inner.size(module.to_ctx()))
        .max();
    let function = &module.entry_points[index].function;
    let inputs = (function.arguments.iter())
        .flat_map(|argument| bindings_of(module, argument.binding.as_ref(), argument.ty))
        .filter_map(location)
        .collect();
    let outputs = outputs(module, index).filter_map(location).collect();
    Ok(ShaderInterface {
        bindings,
        push_constant_size,
        inputs,
        outputs,
    })
}

fn refuse_unsigned_image_load_coordinates(
    module: &Module,
    info: &ModuleInfo,
) -> Result<(), ShaderError> {
    let mut functions = (module.functions.iter())
        .map(|(handle, function)| (function, &info[handle]))
        .chain(
            (module.entry_points.iter().enumerate())
                .map(|(index, entry)| (&entry.function, info.get_entry_point(index))),
        );
    let unsigned = |function_info: &FunctionInfo, coordinate: Handle<Expression>| {
        matches!(
            function_info[coordinate].ty.inner_with(&module.types),
            TypeInner::Vector { scalar, .. } if scalar.kind == ScalarKind::Uint
        )
    };
    let loads_unsigned = |(function, function_info): &(&Function, &FunctionInfo)| {
        (function.expressions.iter()).any(|(_, expression)| match *expression {
            Expression::ImageLoad { coordinate, .. } => unsigned(function_info, coordinate),
            _ => false,
        })
    };
    match functions.find(loads_unsigned) {
        Some((function, _)) => Err(ShaderError::UnsignedImageLoadCoordinates {
            function: function.name.clone(),
        }),
        None => Ok(()),
    }
}

fn needed_features(module: &Module, index: usize, interface: &ShaderInterface) -> Features {
    let dual_source = outputs(module, index).any(|binding| {
        matches!(
            binding,
            Binding::Location {
                blend_src: Some(_),
                ..
            }
        )
    });
    let reads_storage_buffers =
        (interface.bindings.iter()).any(|binding| binding.kind == DescriptorKind::StorageBuffer);
    Features::new(
        (dual_source.then_some(DeviceFeature::DualSourceBlending))
            .into_iter()
            .chain(reads_storage_buffers.then_some(DeviceFeature::RobustBufferAccess)),
    )
}

fn outputs(module: &Module, index: usize) -> impl Iterator<Item = &Binding> {
    (module.entry_points[index].function.result.iter())
        .flat_map(|result| bindings_of(module, result.binding.as_ref(), result.ty))
}

fn bindings_of<'m>(
    module: &'m Module,
    binding: Option<&'m Binding>,
    ty: Handle<Type>,
) -> Vec<&'m Binding> {
    match (binding, &module.types[ty].inner) {
        (Some(binding), _) => vec![binding],
        (None, TypeInner::Struct { members, .. }) => members
            .iter()
            .filter_map(|member| member.binding.as_ref())
            .collect(),
        (None, _) => Vec::new(),
    }
}

fn location(binding: &Binding) -> Option<u32> {
    match binding {
        Binding::Location { location, .. } => Some(*location),
        Binding::BuiltIn(_) => None,
    }
}

fn descriptor_kind(space: AddressSpace, inner: &TypeInner) -> Option<DescriptorKind> {
    match (space, inner) {
        (AddressSpace::Storage { access }, _) if !access.contains(StorageAccess::STORE) => {
            Some(DescriptorKind::StorageBuffer)
        }
        (
            AddressSpace::Handle,
            TypeInner::Image {
                dim: ImageDimension::D2,
                arrayed: false,
                class: ImageClass::Sampled { multi: false, .. },
            },
        ) => Some(DescriptorKind::SampledImage),
        (AddressSpace::Handle, TypeInner::Sampler { comparison: false }) => {
            Some(DescriptorKind::Sampler)
        }
        _ => None,
    }
}

fn spirv_options() -> spv::Options<'static> {
    spv::Options {
        lang_version: (1, 3),
        bounds_check_policies: BoundsCheckPolicies {
            index: BoundsCheckPolicy::Restrict,
            buffer: BoundsCheckPolicy::Unchecked,
            image_load: BoundsCheckPolicy::Restrict,
            binding_array: BoundsCheckPolicy::Restrict,
        },
        flags: spv::WriterFlags::empty(),
        force_loop_bounding: false,
        ..spv::Options::default()
    }
}
