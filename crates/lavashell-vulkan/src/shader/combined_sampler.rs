// SPDX-License-Identifier: GPL-3.0-only
use super::{ShaderBinding, ShaderInterface};
use crate::DescriptorKind;
use rspirv::binary::{Assemble, ParseState};
use rspirv::dr::{Instruction, Module, Operand, load_words};
use rspirv::spirv::{Decoration, Op, StorageClass, Word};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResourceSlot {
    pub set: u32,
    pub binding: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageSamplerPair {
    pub image: ResourceSlot,
    pub sampler: ResourceSlot,
}

#[derive(Debug, thiserror::Error)]
pub enum CombineSamplerError {
    #[error("cannot read the SPIR-V words of the shader")]
    Read(#[source] ParseState),
    #[error("the SPIR-V words of the shader have no header")]
    Header,
    #[error("the shader uses no {role:?} at binding {} of set {}", slot.binding, slot.set)]
    Missing { slot: ResourceSlot, role: PairRole },
    #[error("the variable at binding {} of set {} is no {role:?}", slot.binding, slot.set)]
    Pointee { slot: ResourceSlot, role: PairRole },
    #[error(
        "{op:?} uses the image or the sampler of the pair other than by sampling the one with the other"
    )]
    OtherUse { op: Op },
    #[error("the shader never samples the image of the pair with its sampler")]
    NeverSampled,
    #[error("the SPIR-V words of the shader use every id")]
    IdBound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairRole {
    Image,
    Sampler,
}

struct PairVariables {
    image: Word,
    image_type: Word,
    sampler: Word,
}

struct Loads {
    image: BTreeSet<Word>,
    sampler: BTreeSet<Word>,
}

impl ShaderInterface {
    pub(super) fn combine(&mut self, pair: ImageSamplerPair) -> Result<(), CombineSamplerError> {
        let image_index = self.position_of(pair.image, PairRole::Image)?;
        let sampler_index = self.position_of(pair.sampler, PairRole::Sampler)?;
        self.bindings[image_index].kind = DescriptorKind::CombinedImageSampler;
        let _separate_sampler = self.bindings.remove(sampler_index);
        Ok(())
    }

    fn position_of(
        &self,
        slot: ResourceSlot,
        role: PairRole,
    ) -> Result<usize, CombineSamplerError> {
        let used = ShaderBinding {
            set: slot.set,
            binding: slot.binding,
            kind: role.kind(),
        };
        (self.bindings.iter().position(|binding| *binding == used))
            .ok_or(CombineSamplerError::Missing { slot, role })
    }
}

impl PairRole {
    const fn kind(self) -> DescriptorKind {
        match self {
            Self::Image => DescriptorKind::SampledImage,
            Self::Sampler => DescriptorKind::Sampler,
        }
    }

    const fn type_op(self) -> Op {
        match self {
            Self::Image => Op::TypeImage,
            Self::Sampler => Op::TypeSampler,
        }
    }
}

pub(super) fn combine_words(
    words: &[u32],
    pair: ImageSamplerPair,
) -> Result<Vec<u32>, CombineSamplerError> {
    let mut module = load_words(words).map_err(CombineSamplerError::Read)?;
    let (image, image_type) = variable_at(&module, pair.image, PairRole::Image)?;
    let (sampler, _sampler_type_is_only_checked) =
        variable_at(&module, pair.sampler, PairRole::Sampler)?;
    let variables = PairVariables {
        image,
        image_type,
        sampler,
    };
    let loads = Loads::of(&module, &variables);
    let sampled_type = (module.types_global_values.iter())
        .find(|instruction| {
            instruction.class.opcode == Op::TypeSampledImage
                && instruction.operands.first() == Some(&Operand::IdRef(variables.image_type))
        })
        .and_then(|instruction| instruction.result_id)
        .ok_or(CombineSamplerError::NeverSampled)?;
    require_only_sampling(&module, &variables, &loads, sampled_type)?;
    declare_combined_image(&mut module, pair.image, variables.image, sampled_type)?;
    remove_sampler(&mut module, variables.sampler);
    rewrite_functions(&mut module, &variables, &loads, sampled_type);
    Ok(module.assemble())
}

fn decorated(module: &Module, id: Word, decoration: Decoration) -> Option<u32> {
    (module.annotations.iter()).find_map(|instruction| match instruction.operands.as_slice() {
        [
            Operand::IdRef(target),
            Operand::Decoration(found),
            Operand::LiteralBit32(value),
        ] if instruction.class.opcode == Op::Decorate && *target == id && *found == decoration => {
            Some(*value)
        }
        _ => None,
    })
}

fn pointee(module: &Module, variable: Word) -> Option<Word> {
    let pointer_type = (module.types_global_values.iter())
        .find(|instruction| instruction.result_id == Some(variable))?
        .result_type?;
    (module.types_global_values.iter())
        .find(|instruction| instruction.result_id == Some(pointer_type))
        .and_then(|pointer| match pointer.operands.as_slice() {
            [
                Operand::StorageClass(StorageClass::UniformConstant),
                Operand::IdRef(pointee),
            ] if pointer.class.opcode == Op::TypePointer => Some(*pointee),
            _ => None,
        })
}

fn variable_at(
    module: &Module,
    slot: ResourceSlot,
    role: PairRole,
) -> Result<(Word, Word), CombineSamplerError> {
    let variable = (module.types_global_values.iter())
        .filter(|instruction| instruction.class.opcode == Op::Variable)
        .filter_map(|instruction| instruction.result_id)
        .find(|id| {
            decorated(module, *id, Decoration::DescriptorSet) == Some(slot.set)
                && decorated(module, *id, Decoration::Binding) == Some(slot.binding)
        })
        .ok_or(CombineSamplerError::Missing { slot, role })?;
    (pointee(module, variable))
        .filter(|pointee| {
            (module.types_global_values.iter()).any(|instruction| {
                instruction.result_id == Some(*pointee)
                    && instruction.class.opcode == role.type_op()
            })
        })
        .map(|pointee| (variable, pointee))
        .ok_or(CombineSamplerError::Pointee { slot, role })
}

fn function_instructions(module: &Module) -> impl Iterator<Item = &Instruction> {
    module
        .functions
        .iter()
        .flat_map(rspirv::dr::Function::all_inst_iter)
}

fn ids_used(instruction: &Instruction) -> impl Iterator<Item = Word> + '_ {
    (instruction.result_type.into_iter())
        .chain(instruction.operands.iter().filter_map(Operand::id_ref_any))
}

impl Loads {
    fn of(module: &Module, variables: &PairVariables) -> Self {
        let loads_of = |variable: Word| {
            (function_instructions(module))
                .filter(|instruction| {
                    instruction.class.opcode == Op::Load
                        && instruction.operands.first() == Some(&Operand::IdRef(variable))
                })
                .filter_map(|instruction| instruction.result_id)
                .collect()
        };
        Self {
            image: loads_of(variables.image),
            sampler: loads_of(variables.sampler),
        }
    }

    fn holds(&self, instruction: &Instruction) -> bool {
        (instruction.result_id)
            .is_some_and(|id| self.image.contains(&id) || self.sampler.contains(&id))
    }

    fn samples_pair(&self, instruction: &Instruction, sampled_type: Word) -> bool {
        instruction.class.opcode == Op::SampledImage
            && instruction.result_type == Some(sampled_type)
            && matches!(
                instruction.operands.as_slice(),
                [Operand::IdRef(image), Operand::IdRef(sampler)]
                    if self.image.contains(image) && self.sampler.contains(sampler)
            )
    }
}

fn require_only_sampling(
    module: &Module,
    variables: &PairVariables,
    loads: &Loads,
    sampled_type: Word,
) -> Result<(), CombineSamplerError> {
    let pair_ids = [variables.image, variables.sampler];
    let mut sampled = false;
    for instruction in function_instructions(module).filter(|instruction| !loads.holds(instruction))
    {
        let touches_pair = ids_used(instruction).any(|id| {
            pair_ids.contains(&id) || loads.image.contains(&id) || loads.sampler.contains(&id)
        });
        if !touches_pair {
            continue;
        }
        if !loads.samples_pair(instruction, sampled_type) {
            return Err(CombineSamplerError::OtherUse {
                op: instruction.class.opcode,
            });
        }
        sampled = true;
    }
    sampled
        .then_some(())
        .ok_or(CombineSamplerError::NeverSampled)
}

fn declare_combined_image(
    module: &mut Module,
    slot: ResourceSlot,
    image: Word,
    sampled_type: Word,
) -> Result<(), CombineSamplerError> {
    let header = module.header.as_mut().ok_or(CombineSamplerError::Header)?;
    let pointer = header.bound;
    header.bound = pointer.checked_add(1).ok_or(CombineSamplerError::IdBound)?;
    let globals = &mut module.types_global_values;
    let position_of = |globals: &[Instruction], id| {
        (globals.iter()).position(|instruction| instruction.result_id == Some(id))
    };
    let image_at = position_of(globals, image).ok_or(CombineSamplerError::Missing {
        slot,
        role: PairRole::Image,
    })?;
    let mut variable = globals.remove(image_at);
    variable.result_type = Some(pointer);
    let sampled_at = position_of(globals, sampled_type).ok_or(CombineSamplerError::NeverSampled)?;
    let pointer_type = Instruction::new(
        Op::TypePointer,
        None,
        Some(pointer),
        vec![
            Operand::StorageClass(StorageClass::UniformConstant),
            Operand::IdRef(sampled_type),
        ],
    );
    globals.insert(sampled_at + 1, variable);
    globals.insert(sampled_at + 1, pointer_type);
    Ok(())
}

fn remove_sampler(module: &mut Module, sampler: Word) {
    let names_sampler =
        |instruction: &Instruction| instruction.operands.first() == Some(&Operand::IdRef(sampler));
    module
        .annotations
        .retain(|instruction| !names_sampler(instruction));
    module
        .debug_names
        .retain(|instruction| !names_sampler(instruction));
    (module.types_global_values).retain(|instruction| instruction.result_id != Some(sampler));
    for entry_point in &mut module.entry_points {
        (entry_point.operands).retain(|operand| *operand != Operand::IdRef(sampler));
    }
}

fn rewrite_functions(
    module: &mut Module,
    variables: &PairVariables,
    loads: &Loads,
    sampled_type: Word,
) {
    let blocks = (module.functions.iter_mut()).flat_map(|function| function.blocks.iter_mut());
    for block in blocks {
        block.instructions = std::mem::take(&mut block.instructions)
            .into_iter()
            .filter(|instruction| !loads.holds(instruction))
            .map(|instruction| {
                if loads.samples_pair(&instruction, sampled_type) {
                    Instruction::new(
                        Op::Load,
                        instruction.result_type,
                        instruction.result_id,
                        vec![Operand::IdRef(variables.image)],
                    )
                } else {
                    instruction
                }
            })
            .collect();
    }
}

#[cfg(test)]
mod tests;
