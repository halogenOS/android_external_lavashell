// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

pub mod register;

mod blank_texture;
mod blend_state;
mod device_record;
mod draw;
mod drawn_pipelines;
mod error;
mod external_layouts;
mod external_sampling;
mod frame_path;
mod frame_root;
mod frame_slots;
mod frame_texture_sets;
mod glyph_atlas_host;
mod glyph_pages;
mod instance_buffer;
mod level_generation;
mod output_encode;
mod pipeline_compiler;
mod pipelines;
mod program_modules;
mod recorder;
mod render_target;
mod resources;
mod sampled_state;
mod shader_calibration;
mod shader_routing;
mod shadow_masks;
mod spirv_programs;
mod staged_uploads;
mod steps;
mod surface_state;
mod target_copy;
#[cfg(test)]
mod test_device;
mod texture_slots;
mod uploaded_images;

pub use error::{BackendStep, VulkanDrawError};

use draw::DrawResources;
use drawn_pipelines::DrawnPipelinesStore;
use lavashell_actor::Outlet;
use lavashell_draw::ProgramLayer;
use lavashell_draw_shaders::Partition;
use lavashell_ids::{FastHashBuilder, SurfaceKey};
use lavashell_vulkan::{PipelineCache, ShaderProbes};
use pipelines::Pipelines;
use render_target::RenderSurface;
use shader_calibration::CalibrationStore;
use shader_routing::ShaderRouting;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub const BACKEND_NAME: &str = "vulkan";

pub(crate) type FastHashMap<K, V> = HashMap<K, V, FastHashBuilder>;
pub(crate) type FastHashSet<T> = HashSet<T, FastHashBuilder>;

#[derive(Default)]
pub(crate) struct BackendStores<'a> {
    pub(crate) pipeline_cache: Option<Outlet<Vec<u8>>>,
    pub(crate) calibration: Option<(CalibrationStore, Option<&'a [u8]>, ShaderProbes)>,
    pub(crate) drawn_pipelines: Option<DrawnPipelinesStore>,
}

pub struct VulkanDrawBackend {
    resources: DrawResources,
    renders: FastHashMap<SurfaceKey, RenderSurface>,
}

impl VulkanDrawBackend {
    pub(crate) fn with_stores(
        cache: PipelineCache,
        programs: &ProgramLayer,
        stores: BackendStores<'_>,
    ) -> Result<Self, VulkanDrawError> {
        let pipelines = Pipelines::new(cache, programs)?;
        let routing = match stores.calibration {
            Some((store, record, probes)) => ShaderRouting::calibrating(store, record, probes),
            None => ShaderRouting::asynchronous(Arc::new(Partition::specialized())),
        };
        let routing = match stores.drawn_pipelines {
            Some(drawn_pipelines) => routing.with_drawn_pipelines(drawn_pipelines, &pipelines),
            None => routing,
        };
        Self::routed(pipelines, routing, stores.pipeline_cache)
    }

    pub(crate) fn probing(pipelines: Pipelines) -> Result<Self, VulkanDrawError> {
        Self::routed(
            pipelines,
            ShaderRouting::fixed(Arc::new(Partition::specialized())),
            None,
        )
    }

    fn routed(
        pipelines: Pipelines,
        routing: ShaderRouting,
        pipeline_cache: Option<Outlet<Vec<u8>>>,
    ) -> Result<Self, VulkanDrawError> {
        Ok(Self {
            resources: DrawResources::new(pipelines, routing, pipeline_cache)?,
            renders: FastHashMap::default(),
        })
    }

    pub(crate) fn route_by(&mut self, partition: Arc<Partition>) {
        self.resources.routing.route_by(partition);
    }

    pub(crate) const fn pipelines(&self) -> &Pipelines {
        &self.resources.pipelines
    }

    fn retire_surface(&mut self, surface: &SurfaceKey) {
        let _released_with_its_output: Option<RenderSurface> = self.renders.remove(surface);
    }
}
