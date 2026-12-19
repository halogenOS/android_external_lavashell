// SPDX-License-Identifier: GPL-3.0-only
use super::atlas::AtlasFormat;
use super::path_raster::rasterize_path_rows;
use super::ramp_mask::RampMaskKey;
use super::{GlyphMask, GlyphMaskKey, GlyphMaskPixels, coverage_byte};
use crate::DrawError;
use crate::color::{SRGB_LINEAR_SLOPE, WorkingColor, nearest_f16_bits};
use crate::geometry::{
    AffineTransform, PixelExtent, PixelRect, pixel_at_or_above, pixel_at_or_below,
};
use crate::path::{FillRule, FlatSegment};
pub(super) use crate::scalar::canonical_bits;
use crate::shadow::SHADOW_TAIL_SRGB_STEPS;
use crate::shape::{
    CanonicalGeometry, CanonicalPath, PathShape, hash_shifted_segments, shifted_coordinate_bits,
};
use lavashell_enum_values::enum_with_values;
use lavashell_ids::FastHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

mod shadow_mask;

pub use shadow_mask::{ShadowMaskKey, ShadowMaskPlan};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AtlasMaskKey {
    Glyph(GlyphMaskKey),
    Path(PathMaskKey),
    Shadow(ShadowMaskKey),
    Ramp(RampMaskKey),
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum MaskPrecision {
        Unorm8,
        Float16,
    }

    pub const ALL;
}

impl MaskPrecision {
    #[must_use]
    pub const fn atlas_format(self) -> AtlasFormat {
        match self {
            Self::Unorm8 => AtlasFormat::R8,
            Self::Float16 => AtlasFormat::R16F,
        }
    }

    #[must_use]
    pub fn for_srgb_shadow(color: WorkingColor) -> Self {
        let Some(channels) = color.to_srgb_premultiplied() else {
            return Self::Float16;
        };
        let brightest = channels[0].max(channels[1]).max(channels[2]);
        if SRGB_LINEAR_SLOPE * brightest * 0.5 <= SHADOW_TAIL_SRGB_STEPS {
            Self::Unorm8
        } else {
            Self::Float16
        }
    }
}

#[derive(Clone, Debug)]
pub struct PathMaskKey {
    precision: MaskPrecision,
    rule: FillRule,
    segments: Arc<[FlatSegment]>,
    origin: [i32; 2],
    extent: [u32; 2],
    content_hash: u64,
}

impl PathMaskKey {
    fn from_segments_hash(
        precision: MaskPrecision,
        rule: FillRule,
        segments: Arc<[FlatSegment]>,
        origin: [i32; 2],
        extent: [u32; 2],
        segments_hash: u64,
    ) -> Self {
        let mut hasher = FastHasher::new();
        precision.hash(&mut hasher);
        rule.hash(&mut hasher);
        extent.hash(&mut hasher);
        hasher.write_u64(segments_hash);
        Self {
            precision,
            rule,
            segments,
            origin,
            extent,
            content_hash: hasher.finish(),
        }
    }

    fn shifted_bits(&self) -> impl Iterator<Item = u64> + '_ {
        shifted_coordinate_bits(&self.segments, self.origin)
    }
}

impl PartialEq for PathMaskKey {
    fn eq(&self, other: &Self) -> bool {
        self.precision == other.precision
            && self.rule == other.rule
            && self.extent == other.extent
            && self.content_hash == other.content_hash
            && ((Arc::ptr_eq(&self.segments, &other.segments) && self.origin == other.origin)
                || (self.segments.len() == other.segments.len()
                    && self.shifted_bits().eq(other.shifted_bits())))
    }
}

impl Eq for PathMaskKey {}

impl Hash for PathMaskKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.content_hash);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathMaskMode {
    Direct,
    Affine { inverse_to_device: AffineTransform },
}

#[derive(Clone, Debug)]
pub struct PathMaskSpec {
    key: PathMaskKey,
    origin: [i32; 2],
    extent: PixelExtent,
    mode: PathMaskMode,
}

fn integer_translation(transform: AffineTransform) -> Option<[i32; 2]> {
    let [m0, m1, m2, m3, tx, ty] = transform.matrix();
    let unit_bits = 1.0_f64.to_bits();
    if m0.to_bits() != unit_bits
        || m1 != 0.0
        || m2 != 0.0
        || m3.to_bits() != unit_bits
        || tx.fract() != 0.0
        || ty.fract() != 0.0
    {
        return None;
    }
    Some([pixel_at_or_below(tx).ok()?, pixel_at_or_below(ty).ok()?])
}

fn canonical_affine_mapping(canonical: &CanonicalPath) -> Option<([i32; 2], AffineTransform)> {
    let origin = canonical.geometry().padded_mask_origin()?;
    let inverse_to_device = canonical.to_device().inverse().ok()?;
    Some((origin, inverse_to_device))
}

impl PathMaskSpec {
    #[must_use]
    pub fn of(path: &PathShape, max_side: u32, precision: MaskPrecision) -> Option<Self> {
        if let Some(canonical) = path.canonical_path() {
            if let Some(offset) = integer_translation(canonical.to_device()) {
                return Self::of_direct(
                    precision,
                    path.rule(),
                    Arc::clone(canonical.shared_segments()),
                    canonical.bounds(),
                    Some(canonical.geometry()),
                    offset,
                    max_side,
                );
            }
            return Self::of_canonical(canonical, precision, path.rule(), max_side);
        }
        Self::of_direct(
            precision,
            path.rule(),
            Arc::clone(path.shared_segments()),
            path.bounds(),
            path.cached_exact_geometry(),
            [0, 0],
            max_side,
        )
    }

    #[must_use]
    pub fn affine_mapping(path: &PathShape) -> Option<([i32; 2], AffineTransform)> {
        let canonical = path.canonical_path()?;
        if integer_translation(canonical.to_device()).is_some() {
            return None;
        }
        canonical_affine_mapping(canonical)
    }

    fn of_direct(
        precision: MaskPrecision,
        rule: FillRule,
        segments: Arc<[FlatSegment]>,
        bounds: PixelRect,
        cached: Option<&CanonicalGeometry>,
        [dx, dy]: [i32; 2],
        max_side: u32,
    ) -> Option<Self> {
        let left = pixel_at_or_below(bounds.min_x()).ok()?;
        let top = pixel_at_or_below(bounds.min_y()).ok()?;
        let right = pixel_at_or_above(bounds.max_x()).ok()?;
        let bottom = pixel_at_or_above(bounds.max_y()).ok()?;
        let width = u32::try_from(i64::from(right) - i64::from(left)).ok()?;
        let height = u32::try_from(i64::from(bottom) - i64::from(top)).ok()?;
        if width == 0 || height == 0 || width > max_side || height > max_side {
            return None;
        }
        let origin = [left.checked_add(dx)?, top.checked_add(dy)?];
        let extent = PixelExtent::new(width, height).ok()?;
        let segments_hash = match cached {
            Some(geometry) => geometry.direct_mask_hash()?,
            None => hash_shifted_segments(&segments, [left, top]),
        };
        let key = PathMaskKey::from_segments_hash(
            precision,
            rule,
            segments,
            [left, top],
            [width, height],
            segments_hash,
        );
        Some(Self {
            key,
            origin,
            extent,
            mode: PathMaskMode::Direct,
        })
    }

    fn of_canonical(
        canonical: &CanonicalPath,
        precision: MaskPrecision,
        rule: FillRule,
        max_side: u32,
    ) -> Option<Self> {
        let bounds = canonical.bounds();
        let left = pixel_at_or_below(bounds.min_x()).ok()?;
        let top = pixel_at_or_below(bounds.min_y()).ok()?;
        let right = pixel_at_or_above(bounds.max_x()).ok()?;
        let bottom = pixel_at_or_above(bounds.max_y()).ok()?;
        let unpadded_width = u32::try_from(i64::from(right) - i64::from(left)).ok()?;
        let unpadded_height = u32::try_from(i64::from(bottom) - i64::from(top)).ok()?;
        if unpadded_width == 0 || unpadded_height == 0 {
            return None;
        }
        let width = unpadded_width.checked_add(2)?;
        let height = unpadded_height.checked_add(2)?;
        if width > max_side || height > max_side {
            return None;
        }
        let extent = PixelExtent::new(width, height).ok()?;
        let (origin, inverse_to_device) = canonical_affine_mapping(canonical)?;
        let segments_hash = canonical.geometry().padded_mask_hash()?;
        let key = PathMaskKey::from_segments_hash(
            precision,
            rule,
            Arc::clone(canonical.shared_segments()),
            origin,
            [width, height],
            segments_hash,
        );
        Some(Self {
            key,
            origin,
            extent,
            mode: PathMaskMode::Affine { inverse_to_device },
        })
    }

    #[must_use]
    pub fn key(&self) -> AtlasMaskKey {
        AtlasMaskKey::Path(self.key.clone())
    }

    #[must_use]
    pub const fn format(&self) -> AtlasFormat {
        self.key.precision.atlas_format()
    }

    #[must_use]
    pub const fn extent(&self) -> PixelExtent {
        self.extent
    }

    #[must_use]
    pub const fn origin(&self) -> [i32; 2] {
        self.origin
    }

    #[must_use]
    pub const fn mode(&self) -> PathMaskMode {
        self.mode
    }

    pub fn rasterize(&self) -> Result<Option<GlyphMask>, DrawError> {
        let [origin_x, origin_y] = self.key.origin.map(f64::from);
        let shifted: Arc<[FlatSegment]> = (self.key.segments.iter())
            .map(|segment| {
                let [start, end] =
                    [segment.start(), segment.end()].map(|[x, y]| [x - origin_x, y - origin_y]);
                FlatSegment::new(start, end)
            })
            .collect::<Result<_, _>>()?;
        let Some(local) = PathShape::of_segments(shifted, self.key.rule)? else {
            return Ok(None);
        };
        let pixels = match self.key.precision {
            MaskPrecision::Unorm8 => {
                GlyphMaskPixels::R8(sample_coverage(self.extent, &local, coverage_byte)?)
            }
            MaskPrecision::Float16 => {
                GlyphMaskPixels::R16F(sample_coverage(self.extent, &local, |value| {
                    Ok(nearest_f16_bits(value))
                })?)
            }
        };
        GlyphMask::new(0, 0, self.extent, pixels).map(Some)
    }
}

fn sample_coverage<T>(
    extent: PixelExtent,
    path: &PathShape,
    mut encode: impl FnMut(f64) -> Result<T, DrawError>,
) -> Result<Vec<T>, DrawError> {
    let mut texels = Vec::with_capacity(extent.pixel_count());
    rasterize_path_rows(path, extent.width(), extent.height(), |row| {
        for &value in row {
            texels.push(encode(value)?);
        }
        Ok(())
    })?;
    Ok(texels)
}

#[cfg(test)]
mod tests;
