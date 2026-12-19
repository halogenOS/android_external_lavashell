// SPDX-License-Identifier: GPL-3.0-only
use crate::DrawError;
use crate::blend::BlendMode;
use crate::color::{SRGB_LINEAR_SLOPE, WorkingColor};
use crate::geometry::{AffineTransform, NormalizedCornerRadii, PixelRect, RoundedRect};
use crate::scalar::{NonNegativeScalar, PositiveScalar};
use crate::shape::RoundedRectShape;
use lavashell_enum_values::enum_with_values;
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_2_SQRT_PI, SQRT_2};

pub const SHADOW_REACH_SIGMAS: f64 = 4.5;
pub(crate) const SHADOW_TAIL_SRGB_STEPS: f64 = 0.25;
const INV_SQRT_2PI: f64 = 0.5 * FRAC_2_SQRT_PI * FRAC_1_SQRT_2;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ShadowInterior {
        Drawn,
        Cut,
    }

    pub const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoundedShadow {
    pub caster: RoundedRect,
    pub sigma: PositiveScalar,
    pub color: WorkingColor,
    pub interior: ShadowInterior,
}

impl RoundedShadow {
    #[must_use]
    pub fn reach(&self, blend: BlendMode) -> f64 {
        let sigmas = if blend == BlendMode::SrcOver {
            shadow_reach_sigmas(self.color)
        } else {
            SHADOW_REACH_SIGMAS
        };
        self.sigma.get() * sigmas
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowParameters {
    rect: PixelRect,
    radii: NormalizedCornerRadii,
    sigma: PositiveScalar,
    reach: f64,
    interior: ShadowInterior,
    local_from_device: AffineTransform,
    bounds: PixelRect,
}

impl ShadowParameters {
    pub(crate) fn lowered(
        shadow: &RoundedShadow,
        transform: AffineTransform,
        blend: BlendMode,
    ) -> Result<(Self, RoundedRectShape), DrawError> {
        let caster = RoundedRectShape::new(shadow.caster, transform)?;
        let reach = shadow.reach(blend);
        let parameters = Self {
            rect: caster.rect(),
            radii: caster.radii(),
            sigma: shadow.sigma,
            reach,
            interior: shadow.interior,
            local_from_device: transform.inverse()?,
            bounds: transform
                .transform_rect_bounds(caster.rect().grown(NonNegativeScalar::new(reach)?)?)?,
        };
        Ok((parameters, caster))
    }

    #[must_use]
    pub const fn sigma(&self) -> PositiveScalar {
        self.sigma
    }

    #[must_use]
    pub const fn reach(&self) -> f64 {
        self.reach
    }

    #[must_use]
    pub const fn integration_reach(&self) -> f64 {
        self.sigma.get() * SHADOW_REACH_SIGMAS
    }

    #[must_use]
    pub const fn interior(&self) -> ShadowInterior {
        self.interior
    }

    #[must_use]
    pub const fn local_from_device(&self) -> AffineTransform {
        self.local_from_device
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }

    #[must_use]
    pub const fn rect(&self) -> PixelRect {
        self.rect
    }

    #[must_use]
    pub const fn radii(&self) -> NormalizedCornerRadii {
        self.radii
    }
}

#[derive(Clone, Copy, Debug)]
enum ShadowReachTarget {
    Fixed(f64),
    DensityThreshold(f64),
}

fn shadow_reach_target(color: WorkingColor) -> ShadowReachTarget {
    let Some([red, green, blue, alpha]) = color.to_srgb_premultiplied() else {
        return ShadowReachTarget::Fixed(SHADOW_REACH_SIGMAS);
    };
    if alpha == 0.0 {
        return ShadowReachTarget::Fixed(0.0);
    }
    let max_channel = red.max(green).max(blue);
    let max_slope = (SRGB_LINEAR_SLOPE * max_channel).max(alpha);
    let quarter_lsb = SHADOW_TAIL_SRGB_STEPS / f64::from(u8::MAX);
    let density_threshold = quarter_lsb / max_slope;
    if density_threshold >= 0.5 {
        return ShadowReachTarget::Fixed(0.0);
    }
    if density_threshold <= normal_tail(SHADOW_REACH_SIGMAS) {
        return ShadowReachTarget::Fixed(SHADOW_REACH_SIGMAS);
    }
    ShadowReachTarget::DensityThreshold(density_threshold)
}

fn normal_tail(x: f64) -> f64 {
    0.5 * libm::erfc(x / SQRT_2)
}

fn normal_tail_error(x: f64, density_threshold: f64) -> f64 {
    if density_threshold > 0.25 {
        (0.5 - density_threshold) - 0.5 * libm::erf(x / SQRT_2)
    } else {
        normal_tail(x) - density_threshold
    }
}

fn initial_normal_quantile(tail_probability: f64) -> f64 {
    let squared_scale = -2.0 * (tail_probability / INV_SQRT_2PI).ln();
    let estimate = if squared_scale > 1.0 {
        (squared_scale - squared_scale.ln()).sqrt()
    } else {
        (0.5 - tail_probability) / INV_SQRT_2PI
    };
    estimate.clamp(0.0, SHADOW_REACH_SIGMAS)
}

fn refine_normal_quantile(x: f64, density_threshold: f64) -> f64 {
    let error = normal_tail_error(x, density_threshold);
    let density = INV_SQRT_2PI * (-0.5 * x * x).exp();
    let newton = error / density;
    (x + newton / (1.0 - 0.5 * x * newton)).clamp(0.0, SHADOW_REACH_SIGMAS)
}

fn solve_normal_quantile_upper_bound(density_threshold: f64) -> f64 {
    let mut reach = initial_normal_quantile(density_threshold);
    let mut previous = None;
    loop {
        let next = refine_normal_quantile(reach, density_threshold);
        let next_bits = next.to_bits();
        if next_bits == reach.to_bits() || previous == Some(next_bits) {
            reach = reach.max(next);
            break;
        }
        previous = Some(reach.to_bits());
        reach = next;
    }
    while reach < SHADOW_REACH_SIGMAS
        && (normal_tail_error(reach, density_threshold) > 0.0
            || normal_tail(reach) > density_threshold)
    {
        reach = reach.next_up();
    }
    reach
}

fn shadow_reach_sigmas(color: WorkingColor) -> f64 {
    match shadow_reach_target(color) {
        ShadowReachTarget::Fixed(reach) => reach,
        ShadowReachTarget::DensityThreshold(density_threshold) => {
            solve_normal_quantile_upper_bound(density_threshold)
        }
    }
}

#[cfg(test)]
mod tests;
