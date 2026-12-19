// SPDX-License-Identifier: GPL-3.0-only
use super::hull::{convex_hull_of_segments, hull_transformed_bounds};
use crate::DrawError;
use crate::geometry::{AffineTransform, PixelRect, pixel_at_or_below};
use crate::path::{FillRule, FlatSegment};
use crate::scalar::{canonical_bits, require_finite};
use lavashell_ids::FastHasher;
use std::hash::Hasher;
use std::sync::{Arc, OnceLock};

#[derive(Debug)]
pub(crate) struct CanonicalGeometry {
    segments: Arc<[FlatSegment]>,
    bounds: PixelRect,
    min_segment_span: f64,
    convex_hull: OnceLock<Option<Box<[[f64; 2]]>>>,
    direct_mask_hash: OnceLock<u64>,
    padded_mask_hash: OnceLock<u64>,
    raw_segments_hash: OnceLock<u64>,
}

impl CanonicalGeometry {
    pub(crate) fn from_segments(
        segments: Arc<[FlatSegment]>,
    ) -> Result<Option<Arc<Self>>, DrawError> {
        if segments.is_empty() {
            return Ok(None);
        }
        let mut min_span = f64::INFINITY;
        let bounds = PixelRect::bounding((segments.iter()).flat_map(|segment| {
            let start = segment.start();
            let end = segment.end();
            let span = (end[0] - start[0]).abs().max((end[1] - start[1]).abs());
            min_span = min_span.min(span);
            [start, end].map(|[x, y]| (x, y))
        }))?;
        Ok(Some(Arc::new(Self {
            segments,
            bounds,
            min_segment_span: min_span,
            convex_hull: OnceLock::new(),
            direct_mask_hash: OnceLock::new(),
            padded_mask_hash: OnceLock::new(),
            raw_segments_hash: OnceLock::new(),
        })))
    }

    #[must_use]
    pub(crate) const fn shared_segments(&self) -> &Arc<[FlatSegment]> {
        &self.segments
    }

    #[must_use]
    pub(crate) const fn bounds(&self) -> PixelRect {
        self.bounds
    }

    pub(crate) fn transformed_bounds(
        &self,
        to_device: AffineTransform,
    ) -> Result<Option<PixelRect>, DrawError> {
        if let Some(bounds) = translated_bounds(self.bounds, self.min_segment_span, to_device)? {
            return Ok(Some(bounds));
        }
        let hull = self
            .convex_hull
            .get_or_init(|| convex_hull_of_segments(&self.segments))
            .as_deref();
        if let Some(hull) = hull
            && let Some(bounds) =
                hull_transformed_bounds(hull, self.bounds, self.min_segment_span, to_device)?
        {
            return Ok(Some(bounds));
        }
        validated_transformed_bounds(&self.segments, to_device)
    }

    #[must_use]
    pub(crate) fn direct_mask_origin(&self) -> Option<[i32; 2]> {
        Some([
            pixel_at_or_below(self.bounds.min_x()).ok()?,
            pixel_at_or_below(self.bounds.min_y()).ok()?,
        ])
    }

    #[must_use]
    pub(crate) fn direct_mask_hash(&self) -> Option<u64> {
        let origin = self.direct_mask_origin()?;
        Some(
            *self
                .direct_mask_hash
                .get_or_init(|| hash_shifted_segments(&self.segments, origin)),
        )
    }

    #[must_use]
    pub(crate) fn padded_mask_origin(&self) -> Option<[i32; 2]> {
        let [left, top] = self.direct_mask_origin()?;
        Some([left.checked_sub(1)?, top.checked_sub(1)?])
    }

    #[must_use]
    pub(crate) fn padded_mask_hash(&self) -> Option<u64> {
        let origin = self.padded_mask_origin()?;
        Some(
            *self
                .padded_mask_hash
                .get_or_init(|| hash_shifted_segments(&self.segments, origin)),
        )
    }

    #[must_use]
    pub(crate) fn raw_segments_hash(&self) -> u64 {
        *self
            .raw_segments_hash
            .get_or_init(|| hash_raw_segments(&self.segments))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CanonicalPath {
    geometry: Arc<CanonicalGeometry>,
    to_device: AffineTransform,
}

impl PartialEq for CanonicalPath {
    fn eq(&self, other: &Self) -> bool {
        self.to_device == other.to_device
            && (Arc::ptr_eq(&self.geometry, &other.geometry)
                || (self.geometry.bounds == other.geometry.bounds
                    && (Arc::ptr_eq(&self.geometry.segments, &other.geometry.segments)
                        || self.geometry.segments == other.geometry.segments)))
    }
}

impl CanonicalPath {
    pub(crate) const fn new(geometry: Arc<CanonicalGeometry>, to_device: AffineTransform) -> Self {
        Self {
            geometry,
            to_device,
        }
    }

    #[must_use]
    pub(crate) fn geometry(&self) -> &CanonicalGeometry {
        &self.geometry
    }

    #[must_use]
    pub(crate) fn shared_segments(&self) -> &Arc<[FlatSegment]> {
        self.geometry.shared_segments()
    }

    #[must_use]
    pub(crate) fn bounds(&self) -> PixelRect {
        self.geometry.bounds()
    }

    #[must_use]
    pub(crate) const fn to_device(&self) -> AffineTransform {
        self.to_device
    }

    #[must_use]
    pub(crate) fn same_local_geometry(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.geometry, &other.geometry)
    }
}

#[derive(Clone, Debug)]
enum PathGeometry {
    Exact(Arc<[FlatSegment]>),
    CachedExact(Arc<CanonicalGeometry>),
    Transformed {
        canonical: CanonicalPath,
        materialized: Arc<OnceLock<Arc<[FlatSegment]>>>,
    },
}

impl PathGeometry {
    fn exact_segments(&self) -> Option<&Arc<[FlatSegment]>> {
        match self {
            Self::Exact(segments) => Some(segments),
            Self::CachedExact(geometry) => Some(geometry.shared_segments()),
            Self::Transformed { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PathShape {
    geometry: PathGeometry,
    rule: FillRule,
    bounds: PixelRect,
}

impl PartialEq for PathShape {
    fn eq(&self, other: &Self) -> bool {
        if self.rule != other.rule || self.bounds != other.bounds {
            return false;
        }
        match (&self.geometry, &other.geometry) {
            (
                PathGeometry::Transformed {
                    canonical: left, ..
                },
                PathGeometry::Transformed {
                    canonical: right, ..
                },
            ) => left == right,
            (left, right) => left
                .exact_segments()
                .zip(right.exact_segments())
                .is_some_and(|(left, right)| Arc::ptr_eq(left, right) || left == right),
        }
    }
}

fn translated_bounds(
    local_bounds: PixelRect,
    min_segment_span: f64,
    to_device: AffineTransform,
) -> Result<Option<PixelRect>, DrawError> {
    let [m0, m1, m2, m3, tx, ty] = to_device.matrix();
    let unit = 1.0_f64.to_bits();
    if m0.to_bits() != unit || m1 != 0.0 || m2 != 0.0 || m3.to_bits() != unit {
        return Ok(None);
    }
    let min_x = local_bounds.min_x() + tx;
    let min_y = local_bounds.min_y() + ty;
    let max_x = local_bounds.max_x() + tx;
    let max_y = local_bounds.max_y() + ty;
    let max_coord = min_x
        .abs()
        .max(max_x.abs())
        .max(min_y.abs())
        .max(max_y.abs());
    if !max_coord.is_finite() || 2.0 * max_coord * f64::EPSILON >= min_segment_span {
        return Ok(None);
    }
    PixelRect::from_edges(min_x, min_y, max_x, max_y).map(Some)
}

pub(super) fn validated_transformed_bounds(
    segments: &[FlatSegment],
    to_device: AffineTransform,
) -> Result<Option<PixelRect>, DrawError> {
    if segments.is_empty() {
        return Ok(None);
    }
    let mut has_non_degenerate = false;
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for segment in segments {
        let [sx, sy] = segment.start();
        let [ex, ey] = segment.end();
        let (x0, y0) = to_device.apply(sx, sy);
        let (x1, y1) = to_device.apply(ex, ey);
        require_finite([x0, y0, x1, y1]).map_err(|_not_finite| DrawError::GeometryOverflow)?;
        if (x0, y0) != (x1, y1) {
            has_non_degenerate = true;
            min_x = min_x.min(x0).min(x1);
            min_y = min_y.min(y0).min(y1);
            max_x = max_x.max(x0).max(x1);
            max_y = max_y.max(y0).max(y1);
        }
    }
    if !has_non_degenerate {
        return Ok(None);
    }
    PixelRect::from_edges(min_x, min_y, max_x, max_y).map(Some)
}

fn transform_validated_segments(
    segments: &[FlatSegment],
    transform: AffineTransform,
) -> Arc<[FlatSegment]> {
    let mut transformed = Vec::with_capacity(segments.len());
    for segment in segments {
        let [sx, sy] = segment.start();
        let [ex, ey] = segment.end();
        let (x0, y0) = transform.apply(sx, sy);
        let (x1, y1) = transform.apply(ex, ey);
        if (x0, y0) != (x1, y1) {
            transformed.push(FlatSegment::from_finite([x0, y0], [x1, y1]));
        }
    }
    transformed.into()
}

pub(crate) fn shifted_coordinate_bits(
    segments: &[FlatSegment],
    origin: [i32; 2],
) -> impl Iterator<Item = u64> + '_ {
    let [origin_x, origin_y] = origin.map(f64::from);
    (segments.iter()).flat_map(move |segment| {
        let [start_x, start_y] = segment.start();
        let [end_x, end_y] = segment.end();
        [
            start_x - origin_x,
            start_y - origin_y,
            end_x - origin_x,
            end_y - origin_y,
        ]
        .map(canonical_bits)
    })
}

pub(crate) fn hash_shifted_segments(segments: &[FlatSegment], origin: [i32; 2]) -> u64 {
    let mut hasher = FastHasher::new();
    hasher.write_usize(segments.len());
    for bits in shifted_coordinate_bits(segments, origin) {
        hasher.write_u64(bits);
    }
    hasher.finish()
}

#[must_use]
pub fn hash_raw_segments(segments: &[FlatSegment]) -> u64 {
    let mut hasher = FastHasher::new();
    hasher.write_usize(segments.len());
    for segment in segments {
        for coord in segment.start().into_iter().chain(segment.end()) {
            hasher.write_u64(coord.to_bits());
        }
    }
    hasher.finish()
}

impl PathShape {
    pub(crate) fn of_segments(
        segments: Arc<[FlatSegment]>,
        rule: FillRule,
    ) -> Result<Option<Self>, DrawError> {
        if segments.is_empty() {
            return Ok(None);
        }
        let bounds = PixelRect::bounding(
            (segments.iter())
                .flat_map(|segment| [segment.start(), segment.end()].map(|[x, y]| (x, y))),
        )?;
        Ok(Some(Self {
            geometry: PathGeometry::Exact(segments),
            rule,
            bounds,
        }))
    }

    pub(crate) fn from_cached_exact(geometry: Arc<CanonicalGeometry>, rule: FillRule) -> Self {
        let bounds = geometry.bounds();
        Self {
            geometry: PathGeometry::CachedExact(geometry),
            rule,
            bounds,
        }
    }

    pub(crate) const fn from_validated_canonical(
        canonical: CanonicalPath,
        materialized: Arc<OnceLock<Arc<[FlatSegment]>>>,
        bounds: PixelRect,
        rule: FillRule,
    ) -> Self {
        Self {
            geometry: PathGeometry::Transformed {
                canonical,
                materialized,
            },
            rule,
            bounds,
        }
    }

    #[must_use]
    pub(crate) const fn canonical_path(&self) -> Option<&CanonicalPath> {
        match &self.geometry {
            PathGeometry::Exact(..) | PathGeometry::CachedExact(..) => None,
            PathGeometry::Transformed { canonical, .. } => Some(canonical),
        }
    }

    #[must_use]
    pub(crate) fn cached_exact_geometry(&self) -> Option<&CanonicalGeometry> {
        match &self.geometry {
            PathGeometry::CachedExact(geometry) => Some(geometry),
            PathGeometry::Exact(..) | PathGeometry::Transformed { .. } => None,
        }
    }

    #[must_use]
    pub fn precomputed_segments_hash(&self) -> Option<u64> {
        self.cached_exact_geometry()
            .map(CanonicalGeometry::raw_segments_hash)
    }

    #[must_use]
    pub fn same_canonical_local_geometry(&self, other: &Self) -> bool {
        if self.rule != other.rule {
            return false;
        }
        match (&self.geometry, &other.geometry) {
            (
                PathGeometry::Transformed {
                    canonical: left, ..
                },
                PathGeometry::Transformed {
                    canonical: right, ..
                },
            ) => left.same_local_geometry(right),
            (
                PathGeometry::Exact(..) | PathGeometry::CachedExact(..),
                PathGeometry::Exact(..)
                | PathGeometry::CachedExact(..)
                | PathGeometry::Transformed { .. },
            )
            | (
                PathGeometry::Transformed { .. },
                PathGeometry::Exact(..) | PathGeometry::CachedExact(..),
            ) => false,
        }
    }

    #[must_use]
    pub fn segments(&self) -> &[FlatSegment] {
        self.shared_segments()
    }

    #[must_use]
    pub fn shared_segments(&self) -> &Arc<[FlatSegment]> {
        match &self.geometry {
            PathGeometry::Exact(segments) => segments,
            PathGeometry::CachedExact(geometry) => geometry.shared_segments(),
            PathGeometry::Transformed {
                canonical,
                materialized,
            } => materialized.get_or_init(|| {
                transform_validated_segments(canonical.shared_segments(), canonical.to_device)
            }),
        }
    }

    #[must_use]
    pub const fn rule(&self) -> FillRule {
        self.rule
    }

    #[must_use]
    pub const fn bounds(&self) -> PixelRect {
        self.bounds
    }
}
