// SPDX-License-Identifier: GPL-3.0-only

use crate::bridge::{
    self, BridgeError, GradientPaints, LeafPlacement, PreparedGroup, Recording, ShownGroup,
    TransformMapping,
};
use crate::cached_paths::CachedPaths;
use crate::decoded_images::DecodedImages;
use crate::effect_registry::EffectRegistry;
use crate::failure::{DrawFailure, Failures};
use crate::packet_cache::{CacheKey, PacketCache, RecordedScale, SurfacePacketCache};
use crate::paint::StreamFrames;
use crate::shader_fills::ShaderFills;
use crate::source_filters::SourceFilters;
use crate::text::TextPainting;
use lavashell_core::geometry::{Point, Rect};
use lavashell_core::retained::Extent;
use lavashell_core::scene::Affine;
use lavashell_core::scene::tree::{
    ImageLeaf, LeafContent, NamespaceId, NodeKey, Packet, PaintVisitor, PlacedGroup, PlacedLeaf,
    Presented, VisibleArea,
};
use lavashell_core::surface::SurfaceId;
use lavashell_core::units::Dp;
use lavashell_draw::{AffineTransform, LeafDraft, PixelExtent, PixelRect, RetainedLeaf};

enum Planned<'a> {
    Group {
        group: Box<ShownGroup>,
        children: usize,
    },
    FailedGroup(BridgeError),
    Retained(RetainedLeaf),
    TransformedRetained {
        transform: AffineTransform,
        leaf: RetainedLeaf,
    },
    Recorded {
        content: LeafContent<'a>,
        placement: LeafPlacement,
    },
}

pub(crate) struct PlannedSteps<'a>(Vec<Planned<'a>>);

impl PlannedSteps<'_> {
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LeafRecorder<'r> {
    pub surface: SurfaceId,
    pub failures: &'r Failures,
    pub streams: &'r StreamFrames,
    pub effects: &'r EffectRegistry,
    pub source_filters: &'r SourceFilters,
    pub shader_fills: &'r ShaderFills,
    pub text: &'r TextPainting,
    pub images: &'r DecodedImages,
    pub paths: &'r CachedPaths,
    pub gradients: &'r GradientPaints,
}

impl LeafRecorder<'_> {
    pub fn record_steps(self, steps: &PlannedSteps<'_>, leaf: &mut LeafDraft) {
        self.record_slice(&steps.0, leaf);
    }

    fn record_slice(self, mut steps: &[Planned<'_>], leaf: &mut LeafDraft) {
        while let Some((step, rest)) = steps.split_first() {
            match step {
                Planned::Group { group, children } => {
                    let (body, after) = rest.split_at(*children);
                    group.record(leaf, |inner| self.record_slice(body, inner));
                    steps = after;
                }
                Planned::FailedGroup(failure) => {
                    self.failures.record_caused(failure.failure(), failure);
                    steps = rest;
                }
                Planned::Retained(retained) => {
                    leaf.place_retained(retained);
                    steps = rest;
                }
                Planned::TransformedRetained {
                    transform,
                    leaf: retained,
                } => {
                    leaf.transformed(*transform, |inner| inner.place_retained(retained));
                    steps = rest;
                }
                Planned::Recorded { content, placement } => {
                    Recording::new(self, *placement).record_content(*content, leaf);
                    steps = rest;
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct GroupState {
    step: Option<usize>,
    output: Affine,
    scope_clip: Option<PixelRect>,
    visible: Option<VisibleArea>,
    in_filter: bool,
    skip_children: bool,
}

struct Walk<'p, 'a> {
    recorder: LeafRecorder<'p>,
    surface_extent: PixelRect,
    output: Affine,
    scope_clip: Option<PixelRect>,
    visible: Option<VisibleArea>,
    pixel: Dp,
    in_filter: bool,
    skip_children: bool,
    cache: SurfacePacketCache<'p>,
    steps: Vec<Planned<'a>>,
}

#[derive(Clone, Copy)]
pub(crate) struct PlanViewport {
    pub dp_to_output: Affine,
    pub output_transform: AffineTransform,
    pub extent: PixelExtent,
    pub root_clip: Option<PixelRect>,
}

pub(crate) fn plan<'a>(
    recorder: LeafRecorder<'_>,
    tree: Presented<'a>,
    viewport: PlanViewport,
    cache: &mut PacketCache,
    capacity: usize,
) -> PlannedSteps<'a> {
    let (visible, pixel) = visible_viewport(
        viewport.extent,
        viewport.output_transform,
        viewport.dp_to_output,
    )
    .map_or((None, Dp::ZERO), |(visible, pixel)| (Some(visible), pixel));
    let mut walk = Walk {
        recorder,
        surface_extent: PixelRect::from_extent(viewport.extent),
        output: viewport.dp_to_output,
        scope_clip: viewport.root_clip,
        visible,
        pixel,
        in_filter: false,
        skip_children: false,
        cache: cache.surface(recorder.surface),
        steps: Vec::with_capacity(capacity),
    };
    tree.paint_order().walk(&mut walk);
    let Walk {
        steps, mut cache, ..
    } = walk;
    cache.retain_live(|key| tree.contains_node(key));
    PlannedSteps(steps)
}

fn visible_viewport(
    extent: PixelExtent,
    dp_to_output: AffineTransform,
    scene_to_output: Affine,
) -> Option<(VisibleArea, Dp)> {
    let scene = dp_to_output
        .inverse()
        .ok()?
        .transform_rect_bounds(PixelRect::from_extent(extent))
        .ok()?;
    let pixel = Dp::new(scene_to_output.inverse()?.stretch());
    if !pixel.is_finite() {
        return None;
    }
    let rect = Rect::new(
        Dp::new(scene.min_x()),
        Dp::new(scene.min_y()),
        Dp::new(scene.width()),
        Dp::new(scene.height()),
    );
    Some((VisibleArea::new(rect), pixel))
}

impl<'a> Walk<'_, 'a> {
    fn push_recorded(&mut self, content: LeafContent<'a>, placement: LeafPlacement) {
        self.steps.push(Planned::Recorded { content, placement });
    }

    fn retain(
        &mut self,
        key: NodeKey,
        cache_key: &CacheKey<'_>,
        placement: LeafPlacement,
        record: impl FnOnce(&Recording<'_>, &mut LeafDraft),
    ) -> Option<RetainedLeaf> {
        if let Some(cached) = self.cache.leaf(key, cache_key, placement) {
            return Some(cached);
        }
        let recording = Recording::new(self.recorder, placement);
        let recorded = match self.cache.resident_id(key) {
            Some(resident_id) => RetainedLeaf::record_with_resident_id(resident_id, |draft| {
                record(&recording, draft);
            }),
            None => RetainedLeaf::record(|draft| record(&recording, draft)),
        };
        let retained = match recorded {
            Ok(retained) => retained,
            Err(failure) => {
                (self.recorder.failures).record_caused(DrawFailure::of(&failure), &failure);
                return None;
            }
        };
        let recorded_scale = if recording.depends_on_scale() {
            RecordedScale::PixelsPerDp(placement.pixels_per_dp)
        } else {
            RecordedScale::Any
        };
        let paragraphs = recording.into_retained_paragraphs();
        (self.cache).keep(key, cache_key, recorded_scale, retained.clone(), paragraphs);
        Some(retained)
    }
}

impl<'a> PaintVisitor<'a> for Walk<'_, 'a> {
    type Saved = GroupState;

    fn group(&mut self, mut group: PlacedGroup) -> GroupState {
        let saved = GroupState {
            step: None,
            output: self.output,
            scope_clip: self.scope_clip,
            visible: self.visible,
            in_filter: self.in_filter,
            skip_children: self.skip_children,
        };
        if self.skip_children {
            return saved;
        }
        let original_transform = group.values.transform;
        let mut output = self.output.then(original_transform);
        if group.snaps_translation {
            let snapped = snap_translation_to_pixels(original_transform, output);
            if snapped != original_transform {
                group.values.transform = snapped;
                output = self.output.then(snapped);
            }
        }
        match bridge::prepare_group(
            &group.values,
            output,
            self.scope_clip,
            self.surface_extent,
            self.recorder.source_filters,
        ) {
            Ok(PreparedGroup::Collapsed) => {
                self.skip_children = true;
                saved
            }
            Ok(PreparedGroup::Shown(shown)) => {
                self.output = output;
                self.scope_clip = shown.child_clip();
                if shown.has_filter() {
                    self.in_filter = true;
                } else {
                    self.visible = self.visible.map(|visible| {
                        visible.enter_group(
                            group.values.clip,
                            group.values.scope.as_deref(),
                            group.world,
                        )
                    });
                }
                let start = self.steps.len();
                self.steps.push(Planned::Group {
                    group: shown,
                    children: 0,
                });
                GroupState {
                    step: Some(start),
                    ..saved
                }
            }
            Err(failure) => {
                self.steps.push(Planned::FailedGroup(failure));
                self.skip_children = true;
                saved
            }
        }
    }

    fn graft(&mut self, _: NodeKey, _: NamespaceId) -> GroupState {
        GroupState {
            step: None,
            output: self.output,
            scope_clip: self.scope_clip,
            visible: self.visible,
            in_filter: self.in_filter,
            skip_children: self.skip_children,
        }
    }

    fn leaf(&mut self, leaf: PlacedLeaf<'a>) {
        if self.skip_children {
            return;
        }
        let world = self.output;
        match bridge::transform_mapping(world) {
            Ok(TransformMapping::Collapsed) => {
                return;
            }
            Ok(TransformMapping::Shown(_)) => {
                if !self.in_filter
                    && !matches!(leaf.content, LeafContent::Stream(_))
                    && let Some(visible) = self.visible
                    && let Some(extent @ Extent::Within(_)) = leaf.content.painted_extent()
                    && visible
                        .show_extent(extent, leaf.world, self.pixel)
                        .is_none()
                {
                    return;
                }
            }
            Err(_reported_where_the_frame_composes_it) => {}
        }
        let placement = LeafPlacement {
            pixels_per_dp: world.stretch(),
        };
        let cacheable = match leaf.content {
            LeafContent::Packet(packet) if packet.footprint().cacheable => {
                CacheableLeaf::Packet(packet)
            }
            LeafContent::Image(image) => CacheableLeaf::Image(image),
            LeafContent::Packet(_) | LeafContent::Stream(_) => {
                self.cache.stats.uncached_leaves += 1;
                self.push_recorded(leaf.content, placement);
                return;
            }
        };
        if !self.cache.is_enabled() {
            self.cache.stats.cache_misses += 1;
            self.push_recorded(leaf.content, placement);
            return;
        }
        let cache_key = match cacheable {
            CacheableLeaf::Packet(packet) => {
                if let Some(outer) = packet.outer_rigid_transform()
                    && let Ok(TransformMapping::Shown(transform)) =
                        bridge::transform_mapping(outer.transform())
                {
                    let cache_key = CacheKey::InnerCommands {
                        generation: packet.generation(),
                        commands: packet.commands(),
                        outer,
                    };
                    if let Some(retained) =
                        self.retain(leaf.key, &cache_key, placement, |recording, draft| {
                            recording.record_commands(outer.commands(), draft);
                        })
                    {
                        self.steps.push(Planned::TransformedRetained {
                            transform,
                            leaf: retained,
                        });
                    }
                    return;
                }
                CacheKey::Packet {
                    generation: packet.generation(),
                    commands: packet.commands(),
                }
            }
            CacheableLeaf::Image(image) => CacheKey::Image(image),
        };
        if let Some(retained) = self.retain(leaf.key, &cache_key, placement, |recording, draft| {
            recording.record_content(leaf.content, draft);
        }) {
            self.steps.push(Planned::Retained(retained));
        }
    }

    fn exit(&mut self, saved: GroupState) {
        self.output = saved.output;
        self.scope_clip = saved.scope_clip;
        self.visible = saved.visible;
        self.in_filter = saved.in_filter;
        self.skip_children = saved.skip_children;
        if let Some(start) = saved.step {
            let children = self.steps.len() - start - 1;
            if children == 0
                && matches!(
                    self.steps.get(start),
                    Some(Planned::Group { group, .. }) if !group.has_filter()
                )
            {
                self.steps.truncate(start);
                return;
            }
            if let Some(Planned::Group { children: slot, .. }) = self.steps.get_mut(start) {
                *slot = children;
            }
        }
    }
}

fn snap_translation_to_pixels(transform: Affine, output: Affine) -> Affine {
    let unit = 1.0_f64.to_bits();
    let is_pure_translation = transform.xx.to_bits() == unit
        && transform.xy == 0.0
        && transform.yx == 0.0
        && transform.yy.to_bits() == unit;
    let is_axis_aligned_output =
        output.xy == 0.0 && output.yx == 0.0 && output.xx != 0.0 && output.yy != 0.0;
    if !is_pure_translation || !is_axis_aligned_output {
        return transform;
    }
    let tx = (transform.translation.x.get() * output.xx).round() / output.xx;
    let ty = (transform.translation.y.get() * output.yy).round() / output.yy;
    if tx.is_finite() && ty.is_finite() {
        Affine::translate(Point::new(Dp::new(tx), Dp::new(ty)))
    } else {
        transform
    }
}

enum CacheableLeaf<'a> {
    Packet(&'a Packet),
    Image(&'a ImageLeaf),
}

#[cfg(test)]
mod tests;
