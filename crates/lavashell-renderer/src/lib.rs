// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod backdrop_region;
mod bridge;
mod cached_paths;
mod damage;
mod decoded_images;
pub mod effect_registry;
mod error;
mod failure;
mod fonts;
mod gpu_timing;
mod input_region;
mod packet_cache;
pub mod paint;
mod plan;
mod program_registrations;
mod recorded_programs;
pub mod register;
mod renderer_implementations;
mod shader_fills;
mod shaders;
mod source_filters;
mod stream;
mod stretch;
mod surface_cells;
mod surface_paint;
pub mod text;
mod text_cache;

pub use backdrop_region::{BackdropCellsError, backdrop_cells};
pub use damage::DamageMode;
pub use error::{Error, FailureList, FontRegistrationError, MultipleFailures};
pub use failure::{DrawFailure, DrawFailures, DrawingFailure};
pub use fonts::{FontOrigin, Fonts, RegisteredFont, create_unregistered_fonts};
pub use gpu_timing::FrameTiming;
pub use input_region::{InputCellsError, OutlineError, input_cells, outline_path};
pub use lavashell_draw_fonts::SystemFonts;
pub use packet_cache::PacketCaching;
pub use paint::{Painter, StreamFrames, StreamRejection, SurfaceFrame, UnsampledFormat};
pub use recorded_programs::RecordedProgram;
pub use renderer_implementations::{
    RendererFailure, RendererImplementation, RendererTarget, SharedRendererImplementation,
    add_renderer, select_renderer,
};
pub use shaders::Shaders;
pub use stream::{
    BoundImport, BufferQueue, CompletionStatus, Completions, FrameDevice, FrameImporter,
    FrameSampler, FrameSource, ImportHandBack, Latch, LatchAccess, LatchedFrames, ProducedFrame,
    Sampling, Stream, StreamBackend, Taken, UNBOUND_FRAMES,
};
pub use stretch::{StretchParameters, StretchProgram};
pub use surface_cells::CellExtentError;
pub use surface_paint::{FramePlanError, FrameRequest, SceneFrame, SurfaceContents, SurfacePaint};

#[cfg(test)]
mod test_error;
#[cfg(test)]
mod test_font;
#[cfg(test)]
mod test_pixels;
#[cfg(test)]
mod test_programs;
#[cfg(test)]
mod test_scenes;
#[cfg(test)]
mod test_shapes;
#[cfg(test)]
mod test_surfaces;
