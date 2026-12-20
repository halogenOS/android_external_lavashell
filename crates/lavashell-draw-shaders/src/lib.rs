// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

pub mod records;
pub mod shader_codes;
pub mod tiles;

mod bindings;
mod blend_route;
mod entry_point_module;
mod error;
mod fragment_interface;
mod frame_tables;
mod image_declarations;
mod prelude;
mod programs;
mod shader_composer;
mod shader_groups;
mod target;
mod vertex_counts;

pub use bindings::{FRAME_GROUP, ShaderResource, TEXTURE_GROUP, TextureSlot};
pub use blend_route::{AddedBlend, BlendFactor, BlendRoute, Coverage, DualSource, FixedBlend};
pub use entry_point_module::{EntryPointModule, GlslEsSource};
pub use error::DrawShaderError;
pub use frame_tables::{FrameStorage, TEXEL_TABLE_WORDS_PER_TEXEL};
pub use programs::{
    BlurOutput, BlurStep, Brushing, BuiltinProgram, COPY_ENTRY, COVER_VERTEX_ENTRY, DECODE_ENTRY,
    ENCODE_ENTRY, ExternalBrushing, FILL_ENTRY, HALVE_LEVEL_ENTRY, PLACE_LEVEL_ENTRY, Program,
    ProgramBrushing, SHADOW_MASK_ENTRY, ShaderProgram, VS_INDEXED_ENTRY,
};
pub use shader_composer::draw_source;
pub use shader_groups::{
    MenuGroup, MenuGroups, Partition, ShaderFeature, ShaderFeatures, ShaderGroup,
};
pub use target::{ClipY, ConstantsBinding, ShaderTarget};
pub use vertex_counts::{COVER_TRIANGLE_VERTICES, INSTANCE_QUAD_VERTICES};
