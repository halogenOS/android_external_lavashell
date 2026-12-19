// SPDX-License-Identifier: GPL-3.0-only
mod axis_rrect;
mod drawn_quads;
mod field_tiles;
mod fields;
mod geometry;
mod glyphs;
mod gradient;
mod images;
mod layers;
mod leaf_inputs;
mod leaves;
mod needs;
mod outlines;
mod path_mask;
mod path_tile_cache;
mod path_tiles;
mod program;
mod range;
mod runs;
mod shadow;
mod working_space;

use crate::error::{CountedValue, GpuDrawError};
use crate::frame_inputs::{ExternalSamplingKey, ProgramSupport, RootInputs};
use crate::glyph_pages::{MaskUpload, ShadowMaskRender};
use crate::instance_space::{InstanceSpace, LeafHeaderRecords};
use crate::staged_bytes::{MaskStaging, SpaceWrite, StagedBytes};
use crate::steps::{PassClear, PassStart, RootStart, Step};
use crate::uploaded_images::ImageUse;
use axis_rrect::SplitAxisQuads;
use geometry::{ClusteredPassPieces, OpPiece};
use lavashell_draw::{
    AtlasMaskKey, AtlasPlacement, AtlasSlot, BlurKernelKey, ExecutionPlan, ExternalImageId,
    FastHashBuilder, FrameCache, FramesInFlight, GlyphAtlas, GlyphMask, GlyphMaskKey,
    GlyphMaskPixels, OutputColorSpace, PassKind, PixelExtent, PixelRange, PixelRect, Placement,
    RampMaskKey, ShapeArena, ShapeId, TimingLabel,
};
use lavashell_draw_shaders::DualSource;
use lavashell_draw_shaders::records::{InstanceRecord, Words};
use leaf_inputs::LeafInput;
pub(crate) use leaves::PackedLeaf;
use leaves::{LeafOpPiecesScratch, PlacedLeaf};
use outlines::RoundedClipGeometry;
pub use path_tile_cache::PathTileCache;
pub(crate) use range::HEADER_RECORDS;
use range::RangePack;
use runs::PassPieces;
pub use runs::PieceRouting;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
pub use working_space::WorkingSpace;
use working_space::{PreparedSrgbRamps, premultiplied_in, prepare_srgb_working_space};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedSpan {
    pub label: TimingLabel,
    pub steps: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RangeId {
    Frame,
    Leaf(usize),
}

struct OrderEntry {
    range: RangeId,
    instance: u32,
}

pub struct FrameData<Sampling> {
    range: RangePack,
    leaf_range: RangePack,
    leaf_pieces_scratch: LeafOpPiecesScratch<Sampling>,
    leaves: Vec<PlacedLeaf<Sampling>>,
    leaf_headers_scratch: Vec<LeafHeaderRecords>,
    order: Vec<OrderEntry>,
    filtered_clip_scratch: Vec<u32>,
    rounded_clip_geometries: HashMap<ShapeId, RoundedClipGeometry, FastHashBuilder>,
    clip_holes_scratch: Vec<PixelRect>,
    axis_quad_split_scratch: SplitAxisQuads,
    radial_disk_cover_scratch: Vec<PixelRect>,
    op_pieces_scratch: Vec<OpPiece<Sampling>>,
    glyph_quads_scratch: Vec<PixelRect>,
    seen_glyph_masks_scratch: HashSet<GlyphMaskKey, FastHashBuilder>,
    inputs_scratch: Vec<LeafInput<Sampling>>,
    pass_pieces: Option<Box<PassPieces<Sampling>>>,
    clustered_pass_pieces: Option<ClusteredPassPieces<Sampling>>,
    mask_staging: MaskStaging,
    rejected_ramps: FrameCache<RampMaskKey, ()>,
    rejected_srgb_ramps: FrameCache<RampMaskKey, ()>,
    prepared_ramps: PreparedSrgbRamps,
    blur_kernels: FrameCache<BlurKernelKey, Arc<[Words]>>,
    pub instance_order: Vec<u32>,
    pub steps: Vec<Step<Sampling>>,
    pub staged_bytes: StagedBytes,
    pub space_writes: Vec<SpaceWrite>,
    space_blocks: usize,
    pub mask_uploads: Vec<MaskUpload>,
    pub shadow_mask_renders: Vec<ShadowMaskRender>,
    pub image_uses: Vec<ImageUse>,
    pub external_uses: Vec<ExternalImageId>,
    pub timed_spans: Vec<TimedSpan>,
}

pub struct FrameShading<'frame> {
    pub dual_source: DualSource,
    pub programs: &'frame dyn ProgramSupport,
    pub routing: PieceRouting<'frame>,
}

pub struct SurfacePacking<'surface, Sampling, Buffer> {
    pub atlas: &'surface mut GlyphAtlas,
    pub space: &'surface mut InstanceSpace<Sampling, Buffer>,
    pub path_tiles: &'surface mut PathTileCache,
}

struct Packing<'frame, Sampling> {
    data: &'frame mut FrameData<Sampling>,
    target: RangeId,
    atlas: &'frame mut GlyphAtlas,
    path_tiles: &'frame mut PathTileCache,
    shapes: &'frame ShapeArena,
    extent: PixelExtent,
    dual_source: DualSource,
    programs: &'frame dyn ProgramSupport,
    routing: PieceRouting<'frame>,
    root: RootInputs<'frame, Sampling>,
    working_space: WorkingSpace,
    op_used_optional_fallback: bool,
}

impl<Sampling: ExternalSamplingKey> FrameData<Sampling> {
    #[must_use]
    pub fn new(mask_staging: MaskStaging) -> Self {
        Self {
            range: RangePack::default(),
            leaf_range: RangePack::default(),
            leaf_pieces_scratch: LeafOpPiecesScratch::default(),
            leaves: Vec::new(),
            leaf_headers_scratch: Vec::new(),
            order: Vec::new(),
            filtered_clip_scratch: Vec::new(),
            rounded_clip_geometries: HashMap::with_hasher(FastHashBuilder::new()),
            clip_holes_scratch: Vec::new(),
            axis_quad_split_scratch: SplitAxisQuads::default(),
            radial_disk_cover_scratch: Vec::new(),
            op_pieces_scratch: Vec::new(),
            glyph_quads_scratch: Vec::new(),
            seen_glyph_masks_scratch: HashSet::with_hasher(FastHashBuilder::new()),
            inputs_scratch: Vec::new(),
            pass_pieces: None,
            clustered_pass_pieces: None,
            mask_staging,
            rejected_ramps: FrameCache::default(),
            rejected_srgb_ramps: FrameCache::default(),
            prepared_ramps: PreparedSrgbRamps::default(),
            blur_kernels: FrameCache::default(),
            instance_order: Vec::new(),
            steps: Vec::new(),
            staged_bytes: StagedBytes::new(),
            space_writes: Vec::new(),
            space_blocks: 0,
            mask_uploads: Vec::new(),
            shadow_mask_renders: Vec::new(),
            image_uses: Vec::new(),
            external_uses: Vec::new(),
            timed_spans: Vec::new(),
        }
    }

    pub fn prepare_working_space(
        &mut self,
        plan: &ExecutionPlan,
        output_space: OutputColorSpace,
        root_start: RootStart,
        atlas: &GlyphAtlas,
    ) -> Result<WorkingSpace, GpuDrawError> {
        prepare_srgb_working_space(
            plan,
            output_space,
            root_start,
            atlas,
            &mut self.rejected_srgb_ramps,
            &mut self.prepared_ramps,
        )
    }

    pub fn try_place_prepared_ramps(&mut self, atlas: &mut GlyphAtlas) -> bool {
        if self.prepared_ramps.is_empty() {
            return true;
        }
        let masks = (self.prepared_ramps.missing().iter())
            .map(|(key, mask)| (AtlasMaskKey::Ramp(key.clone()), mask));
        let Some(placed) = atlas.try_place_all_optional(self.prepared_ramps.existing(), masks)
        else {
            self.prepared_ramps.clear();
            return false;
        };
        let uploaded = placed
            .into_iter()
            .filter_map(|(key, placement)| match (key, placement) {
                (AtlasMaskKey::Ramp(key), AtlasPlacement::Uploaded(slot)) => Some((key, slot)),
                _ => None,
            })
            .collect();
        self.prepared_ramps.set_uploaded(uploaded);
        true
    }

    pub(crate) fn stage_mask(
        &mut self,
        slot: AtlasSlot,
        mask: &GlyphMask,
    ) -> Result<(), GpuDrawError> {
        let texels = match mask.pixels() {
            GlyphMaskPixels::R8(levels) => levels.as_slice(),
            GlyphMaskPixels::Rgba8(levels) | GlyphMaskPixels::Rgba8Srgb(levels) => {
                bytemuck::cast_slice(levels)
            }
            GlyphMaskPixels::R16F(levels) => bytemuck::cast_slice(levels),
            GlyphMaskPixels::Rgba16F(levels) => bytemuck::cast_slice(levels),
        };
        let staging = self.mask_staging.of(slot.format);
        let size = [slot.width, slot.height];
        let texels = self.staged_bytes.stage_texels(staging, size, texels)?;
        self.mask_uploads.push(MaskUpload { slot, texels });
        Ok(())
    }

    pub fn pack_in_space<Buffer: Clone>(
        &mut self,
        plan: &ExecutionPlan,
        shading: FrameShading<'_>,
        root: RootInputs<'_, Sampling>,
        mut surface: SurfacePacking<'_, Sampling, Buffer>,
        progress: FramesInFlight,
        working_space: WorkingSpace,
    ) -> Result<(), GpuDrawError> {
        let packed = self.pack_frame(plan, shading, root, &mut surface, progress, working_space);
        self.prepared_ramps.clear();
        surface.path_tiles.forget_unused();
        packed
    }

    fn pack_frame<Buffer: Clone>(
        &mut self,
        plan: &ExecutionPlan,
        shading: FrameShading<'_>,
        root: RootInputs<'_, Sampling>,
        surface: &mut SurfacePacking<'_, Sampling, Buffer>,
        progress: FramesInFlight,
        working_space: WorkingSpace,
    ) -> Result<(), GpuDrawError> {
        self.leaves.clear();
        self.order.clear();
        self.rounded_clip_geometries.clear();
        self.instance_order.clear();
        self.steps.clear();
        self.staged_bytes.clear();
        self.space_writes.clear();
        self.mask_uploads.clear();
        self.shadow_mask_renders.clear();
        self.image_uses.clear();
        self.external_uses.clear();
        self.timed_spans.clear();
        self.rejected_ramps.start_frame();
        self.blur_kernels.start_frame();
        if working_space == WorkingSpace::LinearSrgb {
            for (key, slot) in self.prepared_ramps.take_uploaded() {
                let mask = self
                    .prepared_ramps
                    .take_missing(&key)
                    .ok_or(GpuDrawError::MissingSrgbGradientRamp)?;
                self.stage_mask(slot, &mask)?;
            }
        }
        let mut packing = Packing {
            data: self,
            target: RangeId::Frame,
            atlas: &mut *surface.atlas,
            path_tiles: &mut *surface.path_tiles,
            shapes: plan.shapes(),
            extent: plan.extent(),
            dual_source: shading.dual_source,
            programs: shading.programs,
            routing: shading.routing,
            root,
            working_space,
            op_used_optional_fallback: false,
        };
        packing.pack_plan(plan, surface.space, progress)?;
        self.range
            .stage(&mut self.staged_bytes, &mut self.space_writes)?;
        self.space_blocks = self.range.end_block();
        Ok(())
    }

    fn resolve_instance_order(
        &mut self,
        leaves: &[PlacedLeaf<Sampling>],
    ) -> Result<(), GpuDrawError> {
        self.instance_order.reserve(self.order.len());
        let mut cached: Option<(RangeId, u32)> = None;
        for entry in &self.order {
            let first = match cached {
                Some((range, first)) if range == entry.range => first,
                _ => {
                    let first = self.first_instance_of(leaves, entry.range)?;
                    cached = Some((entry.range, first));
                    first
                }
            };
            let instance = (first.checked_add(entry.instance)).ok_or(GpuDrawError::TooLarge {
                value: CountedValue::InstanceCount,
            })?;
            self.instance_order.push(instance);
        }
        Ok(())
    }

    fn time(&mut self, labels: &[TimingLabel], steps: Range<usize>) {
        if steps.is_empty() {
            return;
        }
        for &label in labels {
            match (self.timed_spans.iter_mut()).find(|span| span.label == label) {
                Some(span) => span.steps.end = steps.end,
                None => self.timed_spans.push(TimedSpan {
                    label,
                    steps: steps.clone(),
                }),
            }
        }
    }

    fn first_instance_of(
        &self,
        leaves: &[PlacedLeaf<Sampling>],
        range: RangeId,
    ) -> Result<u32, GpuDrawError> {
        match range {
            RangeId::Frame => self.range.first_instance(),
            RangeId::Leaf(index) => leaves[index].range().first_instance(),
        }
    }

    #[must_use]
    pub fn clear_over_host_pixels(&self) -> Option<(usize, &PassClear)> {
        self.steps.iter().find_map(|step| match step {
            Step::Geometry {
                target,
                start: Some(PassStart::OverHostPixels(clear)),
                ..
            } => Some((*target, clear)),
            _ => None,
        })
    }

    #[must_use]
    pub const fn space_bytes(&self) -> usize {
        self.space_blocks * size_of::<InstanceRecord>()
    }

    #[must_use]
    pub fn uploaded_bytes(&self) -> usize {
        size_of_val(self.instance_order.as_slice()) + self.staged_bytes.len()
    }
}

fn entry_count(length: usize) -> Result<u32, GpuDrawError> {
    u32::try_from(length).map_err(GpuDrawError::range(CountedValue::RecordEntries))
}

fn range_edges(range: &PixelRange) -> [f64; 4] {
    [
        f64::from(range.columns.start),
        f64::from(range.rows.start),
        f64::from(range.columns.end),
        f64::from(range.rows.end),
    ]
}

fn local_edges(range: &PixelRange, placement: Placement) -> [f64; 4] {
    let [x, y] = placement.offset().map(f64::from);
    let [left, top, right, bottom] = range_edges(range);
    [left - x, top - y, right - x, bottom - y]
}

fn order_pieces(
    order: &mut Vec<OrderEntry>,
    pieces: impl IntoIterator<Item = (RangeId, Range<u32>)>,
) -> Result<Range<u32>, GpuDrawError> {
    let first = instance_count(order.len())?;
    order.extend(pieces.into_iter().flat_map(|(range, instances)| {
        instances.map(move |instance| OrderEntry { range, instance })
    }));
    Ok(first..instance_count(order.len())?)
}

fn instance_count(length: usize) -> Result<u32, GpuDrawError> {
    u32::try_from(length).map_err(GpuDrawError::range(CountedValue::InstanceCount))
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    fn pack_plan<Buffer: Clone>(
        &mut self,
        plan: &ExecutionPlan,
        space: &mut InstanceSpace<Sampling, Buffer>,
        progress: FramesInFlight,
    ) -> Result<(), GpuDrawError> {
        self.place_leaves(plan, space)?;
        self.data.range.restart(space.end());
        for pass in plan.passes() {
            let first = self.data.steps.len();
            match pass {
                PassKind::Geometry(geometry) => {
                    self.geometry(geometry, pass.timing_labels(), plan)?;
                }
                PassKind::BackdropBlur(backdrop) => {
                    self.backdrop(backdrop, pass.timing_labels())?;
                }
                PassKind::CompositeTarget(composite) => self.composite(composite)?,
            }
            let steps = first..self.data.steps.len();
            self.data.time(pass.timing_labels(), steps);
        }
        let mut leaves = std::mem::take(&mut self.data.leaves);
        let mut headers = std::mem::take(&mut self.data.leaf_headers_scratch);
        let filled = self.fill_leaf_headers(&leaves, &mut headers);
        let result = match filled {
            Ok(()) => self
                .data
                .resolve_instance_order(&leaves)
                .and_then(|()| self.stage_leaves(&mut leaves, &mut headers, space, progress)),
            Err(failure) => Err(failure),
        };
        headers.clear();
        self.data.leaf_headers_scratch = headers;
        self.data.leaves = leaves;
        result
    }

    fn range(&mut self) -> &mut RangePack {
        match self.target {
            RangeId::Frame => &mut self.data.range,
            RangeId::Leaf(_) => &mut self.data.leaf_range,
        }
    }

    fn range_ref(&self) -> &RangePack {
        match self.target {
            RangeId::Frame => &self.data.range,
            RangeId::Leaf(_) => &self.data.leaf_range,
        }
    }

    fn pack_instances(
        &mut self,
        records: impl IntoIterator<Item = InstanceRecord>,
    ) -> Result<Range<u32>, GpuDrawError> {
        let instances = &mut self.range().instances;
        let first = instance_count(instances.len())?;
        instances.extend(records);
        Ok(first..instance_count(instances.len())?)
    }

    fn order(&mut self, range: RangeId, instances: Range<u32>) -> Result<Range<u32>, GpuDrawError> {
        order_pieces(&mut self.data.order, [(range, instances)])
    }

    fn push_instances(
        &mut self,
        records: impl IntoIterator<Item = InstanceRecord>,
    ) -> Result<Range<u32>, GpuDrawError> {
        let instances = self.pack_instances(records)?;
        self.order(self.target, instances)
    }
}

#[cfg(test)]
pub(crate) mod test_support;
