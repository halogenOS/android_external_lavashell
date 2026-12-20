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
}

struct PreparedStretch {
    group: Group,
    bounds: PixelRect,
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
    source_filters: &SourceFilters,
) -> Result<PreparedGroup, BridgeError> {
    let transform = match transform_mapping(values.transform)? {
        TransformMapping::Shown(transform) => transform,
        TransformMapping::Collapsed => return Ok(PreparedGroup::Collapsed),
    };
    let clip = values.clip.map(rounded_rect).transpose()?;
    let opacity = opacity::prepare(values.opacity)?;
    let stretch = values
        .stretch
        .map(|stretch| prepare_stretch(stretch, output))
        .transpose()?
        .flatten();
    let pixels_per_dp = output.stretch();
    let scope = match values.scope.as_deref() {
        None => None,
        Some(GroupScope::Clip { rect, corners }) => {
            Some(PreparedScope::Clip(clip_rect(*rect, *corners)?))
        }
        Some(GroupScope::Effect {
            bounds,
            blur,
            filter,
        }) => Some(PreparedScope::Effect(effect_layer::prepare(
            source_filters,
            *bounds,
            BlendMode::SourceOver,
            *blur,
            filter.as_ref(),
            |sigma| sigma * pixels_per_dp,
        )?)),
    };
    Ok(PreparedGroup::Shown(Box::new(ShownGroup {
        transform,
        clip,
        opacity,
        stretch,
        scope,
    })))
}

fn prepare_stretch(
    stretch: EdgeStretch,
    output: Affine,
) -> Result<Option<PreparedStretch>, BridgeError> {
    if !(stretch.is_active()
        && stretch.bounds.width.get() > 0.0
        && stretch.bounds.height.get() > 0.0)
    {
        return Ok(None);
    }
    let TransformMapping::Shown(output_transform) = transform_mapping(output)? else {
        return Ok(None);
    };
    let local_bounds = pixel_rect(stretch.bounds)?;
    let device_bounds = output_transform.transform_rect_bounds(local_bounds)?;
    if !(device_bounds.width() > 0.0 && device_bounds.height() > 0.0) {
        return Ok(None);
    }
    let parameters = StretchParameters::new(
        [device_bounds.min_x(), device_bounds.min_y()],
        [device_bounds.width(), device_bounds.height()],
        [stretch.x, stretch.y],
    )?;
    let group = Group {
        opacity: UnitInterval::ONE,
        blend: DrawBlendMode::SrcOver,
        blur: None,
        program: Some(StretchProgram::call(parameters).into()),
    };
    Ok(Some(PreparedStretch {
        group,
        bounds: local_bounds,
    }))
}
