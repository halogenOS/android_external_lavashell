// SPDX-License-Identifier: GPL-3.0-only
use super::effect_layer::{self, PreparedEffectLayer};
use super::opacity;
use super::{
    BridgeError, TransformMapping, clip_rect, pixel_rect, rounded_rect, transform_mapping,
};
use crate::source_filters::SourceFilters;
use crate::stretch::{StretchParameters, StretchProgram};
use lavashell_core::prelude::BlendMode;
use lavashell_core::scene::Affine;
use lavashell_core::scene::tree::{EdgeStretch, GroupScope, GroupValues};
use lavashell_draw::{
    AffineTransform, BlendMode as DrawBlendMode, Group, LeafDraft, PixelRect, RoundedRect,
    UnitInterval,
};

pub(crate) enum PreparedGroup {
    Collapsed,
    Shown(Box<ShownGroup>),
}

pub(crate) struct ShownGroup {
    transform: AffineTransform,
    clip: Option<RoundedRect>,
    opacity: Option<Group>,
    stretch: Option<PreparedStretch>,
    scope: Option<PreparedScope>,
    child_clip: Option<PixelRect>,
}

struct PreparedStretch {
    group: Group,
    bounds: PixelRect,
}

enum PreparedStretchState {
    Inactive,
    ClippedOut,
    Active(PreparedStretch),
}

enum PreparedScope {
    Clip(RoundedRect),
    Effect(PreparedEffectLayer),
}

impl ShownGroup {
    pub(crate) const fn has_filter(&self) -> bool {
        self.stretch.is_some()
            || matches!(
                &self.scope,
                Some(PreparedScope::Effect(effect)) if effect.group.program.is_some()
            )
    }

    pub(crate) const fn child_clip(&self) -> Option<PixelRect> {
        self.child_clip
    }

    pub(crate) fn record(&self, leaf: &mut LeafDraft, inside: impl FnOnce(&mut LeafDraft)) {
        leaf.transformed(self.transform, |moved| {
            let record_inner = |shown: &mut LeafDraft| {
                let record_scope = |faded: &mut LeafDraft| {
                    let record_body = |scoped: &mut LeafDraft| match &self.scope {
                        None => inside(scoped),
                        Some(PreparedScope::Clip(clip)) => scoped.clipped(*clip, inside),
                        Some(PreparedScope::Effect(effect)) => {
                            scoped.grouped(effect.group.clone(), |layer| {
                                layer.clipped(effect.bounds, inside);
                            });
                        }
                    };
                    match &self.stretch {
                        Some(stretch) => faded.clipped(stretch.bounds, |clipped| {
                            clipped.grouped(stretch.group.clone(), record_body);
                        }),
                        None => record_body(faded),
                    }
                };
                match &self.opacity {
                    Some(group) => shown.grouped(group.clone(), record_scope),
                    None => record_scope(shown),
                }
            };
            match self.clip {
                Some(clip) => moved.clipped(clip, record_inner),
                None => record_inner(moved),
            }
        });
    }
}

pub(crate) fn prepare_group(
    values: &GroupValues,
    output: Affine,
    incoming_clip: Option<PixelRect>,
    surface_extent: PixelRect,
    source_filters: &SourceFilters,
) -> Result<PreparedGroup, BridgeError> {
    let transform = match transform_mapping(values.transform)? {
        TransformMapping::Shown(transform) => transform,
        TransformMapping::Collapsed => return Ok(PreparedGroup::Collapsed),
    };
    let TransformMapping::Shown(output_transform) = transform_mapping(output)? else {
        return Ok(PreparedGroup::Collapsed);
    };
    let clip = values.clip.map(rounded_rect).transpose()?;
    let mut current_clip = match clip {
        Some(clip) => {
            let bounds = output_transform.transform_rect_bounds(clip.rect)?;
            incoming_clip.and_then(|active| active.intersect(bounds))
        }
        None => incoming_clip,
    };
    let opacity = opacity::prepare(values.opacity)?;
    if opacity.is_some() {
        current_clip = current_clip.map(|_| surface_extent);
    }
    let stretch = match values.stretch {
        Some(stretch) => match prepare_stretch(stretch, output_transform, current_clip)? {
            PreparedStretchState::Inactive => None,
            PreparedStretchState::ClippedOut => return Ok(PreparedGroup::Collapsed),
            PreparedStretchState::Active(prepared) => {
                current_clip = Some(surface_extent);
                Some(prepared)
            }
        },
        None => None,
    };
    let pixels_per_dp = output.stretch();
    let scope = match values.scope.as_deref() {
        None => None,
        Some(GroupScope::Clip { rect, corners }) => {
            let clip = clip_rect(*rect, *corners)?;
            let bounds = output_transform.transform_rect_bounds(clip.rect)?;
            current_clip = current_clip.and_then(|active| active.intersect(bounds));
            Some(PreparedScope::Clip(clip))
        }
        Some(GroupScope::Effect {
            bounds,
            blur,
            filter,
        }) => {
            let effect = effect_layer::prepare(
                source_filters,
                *bounds,
                BlendMode::SourceOver,
                *blur,
                filter.as_ref(),
                |sigma| sigma * pixels_per_dp,
            )?;
            let bounds = output_transform.transform_rect_bounds(effect.bounds)?;
            current_clip = current_clip.and_then(|_| surface_extent.intersect(bounds));
            Some(PreparedScope::Effect(effect))
        }
    };
    Ok(PreparedGroup::Shown(Box::new(ShownGroup {
        transform,
        clip,
        opacity,
        stretch,
        scope,
        child_clip: current_clip,
    })))
}

fn prepare_stretch(
    stretch: EdgeStretch,
    device_from_local: AffineTransform,
    active_clip: Option<PixelRect>,
) -> Result<PreparedStretchState, BridgeError> {
    if !(stretch.is_active()
        && stretch.bounds.width.get() > 0.0
        && stretch.bounds.height.get() > 0.0)
    {
        return Ok(PreparedStretchState::Inactive);
    }
    let local_bounds = pixel_rect(stretch.bounds)?;
    let device_bounds = device_from_local.transform_rect_bounds(local_bounds)?;
    let Some(valid_device_bounds) = active_clip.and_then(|clip| clip.intersect(device_bounds))
    else {
        return Ok(PreparedStretchState::ClippedOut);
    };
    let local_from_device = device_from_local.inverse()?;
    let parameters = StretchParameters::new(
        local_from_device,
        device_from_local,
        local_bounds,
        [stretch.x, stretch.y],
        valid_device_bounds,
    )?;
    let group = Group {
        opacity: UnitInterval::ONE,
        blend: DrawBlendMode::SrcOver,
        blur: None,
        program: Some(StretchProgram::call(parameters).into()),
    };
    Ok(PreparedStretchState::Active(PreparedStretch {
        group,
        bounds: local_bounds,
    }))
}
