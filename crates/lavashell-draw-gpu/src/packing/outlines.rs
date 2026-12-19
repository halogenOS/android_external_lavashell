// SPDX-License-Identifier: GPL-3.0-only
mod clips;

use super::geometry::rect_area;
use super::needs::PieceNeeds;
use super::{Packing, entry_count};
use crate::error::GpuDrawError;
use crate::frame_inputs::ExternalSamplingKey;
use crate::word_space::{narrow_to_f32, rect_edges};
pub(super) use clips::{
    BoxClipCoverage, ClipLists, ClipRegion, PackedClip, PlacementClipShape, RoundedClipGeometry,
    box_clip_coverage,
};
use lavashell_draw::{
    ConvexOutline, DrawError, OutlineEdge, OutlinePiece, PathShape, PixelRect, RoundedRectShape,
    ShapeId,
};
use lavashell_draw_shaders::ShaderFeature;
use lavashell_draw_shaders::records::{CountedRecordHeader, OutlinePieceRecord, Words};
use lavashell_draw_shaders::shader_codes::{ShaderCode, ShapeKind};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PackedOutline {
    pub(super) at: u32,
    bounds: [f32; 4],
    fill: OutlineFill,
    pub(super) hole: Option<PixelRect>,
    inscribed_bands: [Option<PixelRect>; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutlineFill {
    Sharp,
    Rounded,
}

impl PackedOutline {
    pub(super) fn filled_within(self, quads: &[PixelRect]) -> Result<Words, DrawError> {
        match self.fill {
            OutlineFill::Sharp => rect_shape_words_for(self.at, self.bounds, quads),
            OutlineFill::Rounded => Ok([ShapeKind::RoundedRect.code(), self.at, 0, 0]),
        }
    }

    pub(super) fn rect_shape_words_within(self, quads: &[PixelRect]) -> Result<Words, DrawError> {
        rect_shape_words_for(self.at, self.bounds, quads)
    }

    pub(super) fn is_rounded(self) -> bool {
        self.fill == OutlineFill::Rounded
    }

    pub(super) fn fill_needs(self) -> PieceNeeds {
        match self.fill {
            OutlineFill::Sharp => PieceNeeds::default(),
            OutlineFill::Rounded => PieceNeeds::regions(ShaderFeature::Edges, 1),
        }
    }

    pub(super) fn interior_pixels(self, within: PixelRect) -> Result<Option<PixelRect>, DrawError> {
        let [first, second] = self.inscribed_bands;
        let candidates = [
            first.map(inner_pixels).transpose()?.flatten(),
            second.map(inner_pixels).transpose()?.flatten(),
            self.hole,
        ];
        Ok(candidates
            .into_iter()
            .flatten()
            .filter_map(|rect| rect.intersect(within))
            .max_by(|a, b| rect_area(*a).total_cmp(&rect_area(*b))))
    }
}

fn inner_pixels(rect: PixelRect) -> Result<Option<PixelRect>, DrawError> {
    let min_x = rect.min_x().ceil();
    let min_y = rect.min_y().ceil();
    let max_x = rect.max_x().floor();
    let max_y = rect.max_y().floor();
    (min_x < max_x && min_y < max_y)
        .then(|| PixelRect::from_edges(min_x, min_y, max_x, max_y))
        .transpose()
}

fn piece_record(piece: &OutlinePiece) -> Result<OutlinePieceRecord, GpuDrawError> {
    let (low, high) = piece.rows();
    let (side, x, tail) = match piece.edge() {
        OutlineEdge::Line(line) => {
            let (x, y) = line.point();
            (0.0, x, [y, line.dx_dy(), 0.0, 0.0])
        }
        OutlineEdge::Ellipse(branch) => {
            let (center_x, center_y) = branch.center();
            (
                branch.side().sign(),
                center_x,
                [center_y, branch.slope(), branch.width(), branch.reach()],
            )
        }
    };
    Ok(OutlinePieceRecord {
        rows_side_x: narrow_to_f32([low, high, side, x])?,
        tail: narrow_to_f32(tail)?,
    })
}

struct OutlineLayout {
    header: CountedRecordHeader,
    bands: [[f32; 4]; 2],
    band_count: usize,
    inscribed_bands: [Option<PixelRect>; 2],
}

impl OutlineLayout {
    fn of(shape: &RoundedRectShape, outline: &ConvexOutline) -> Result<Self, GpuDrawError> {
        let inscribed_bands = shape.inscribed_bands()?;
        let mut bands = [[0.0_f32; 4]; 2];
        let mut band_count = 0;
        for band in inscribed_bands.into_iter().flatten() {
            bands[band_count] = narrow_to_f32(rect_edges(band))?;
            band_count += 1;
        }
        let header = CountedRecordHeader {
            bounds: narrow_to_f32(rect_edges(outline.bounds()))?,
            count: [
                entry_count(outline.pieces().len())?,
                entry_count(band_count)?,
                0,
                0,
            ],
        };
        Ok(Self {
            header,
            bands,
            band_count,
            inscribed_bands,
        })
    }

    fn bands(&self) -> &[[f32; 4]] {
        &self.bands[..self.band_count]
    }

    fn fill(&self) -> OutlineFill {
        outline_fill(self.header.bounds, self.bands())
    }
}

fn outline_fill(bounds: [f32; 4], bands: &[[f32; 4]]) -> OutlineFill {
    let bounds = bounds.map(f32::to_bits);
    match bands {
        [band] if band.map(f32::to_bits) == bounds => OutlineFill::Sharp,
        _ => OutlineFill::Rounded,
    }
}

pub(super) fn rect_shape_words_for(
    at: u32,
    bounds: [f32; 4],
    quads: &[PixelRect],
) -> Result<Words, DrawError> {
    let mut full_pixel = !quads.is_empty() && bounds[0] < bounds[2] && bounds[1] < bounds[3];
    for &quad in quads {
        let edges = narrow_to_f32(rect_edges(quad))?;
        let covered = edges.iter().all(|edge| edge.fract() == 0.0)
            && edges[0] < edges[2]
            && edges[1] < edges[3]
            && bounds[0] <= edges[0]
            && bounds[1] <= edges[1]
            && edges[2] <= bounds[2]
            && edges[3] <= bounds[3];
        if !covered {
            full_pixel = false;
            break;
        }
    }
    Ok([ShapeKind::Rect.code(), at, u32::from(full_pixel), 0])
}

pub(super) fn rect_is_integer_covered(shape: Words) -> bool {
    shape[0] == ShapeKind::Rect.code() && shape[2] != 0
}

pub(super) fn encloses(outer: PixelRect, inner: PixelRect) -> bool {
    outer.min_x() <= inner.min_x()
        && outer.min_y() <= inner.min_y()
        && inner.max_x() <= outer.max_x()
        && inner.max_y() <= outer.max_y()
}

pub(super) fn encloses_any(bands: [Option<PixelRect>; 2], rect: PixelRect) -> bool {
    bands.into_iter().flatten().any(|band| encloses(band, rect))
}

impl<Sampling: ExternalSamplingKey> Packing<'_, Sampling> {
    pub(super) fn outline(&mut self, id: ShapeId) -> Result<PackedOutline, GpuDrawError> {
        if let Some(&packed) = self.range_ref().outline_at.get(&id) {
            self.range().mark_reused_geometry_record();
            return Ok(packed);
        }
        let shape = self.shape(id)?;
        let outline = ConvexOutline::of(&shape);
        let layout = OutlineLayout::of(&shape, &outline)?;
        let at = self.range().words.push(&layout.header)?;
        for piece in outline.pieces() {
            let record = piece_record(piece)?;
            self.range().words.append_record(&record)?;
        }
        for band in layout.bands() {
            self.range().words.append_record(band)?;
        }
        let packed = PackedOutline {
            at,
            bounds: layout.header.bounds,
            fill: layout.fill(),
            hole: super::geometry::covered_hole(&shape),
            inscribed_bands: layout.inscribed_bands,
        };
        self.range().outline_at.extend([(id, packed)]);
        Ok(packed)
    }

    pub(super) fn rings(&mut self, ids: &[ShapeId]) -> Result<u32, GpuDrawError> {
        if let [ring] = ids {
            return Ok(self.outline(*ring)?.at);
        }
        let outlines: Vec<ConvexOutline> = (ids.iter())
            .map(|id| Ok(ConvexOutline::of(&self.shape(*id)?)))
            .collect::<Result<_, GpuDrawError>>()?;
        let bounds = (outlines.iter())
            .map(ConvexOutline::bounds)
            .reduce(PixelRect::union)
            .map_or(Ok([0.0; 4]), |bounds| narrow_to_f32(rect_edges(bounds)))?;
        let pieces = (outlines.iter())
            .flat_map(|outline| outline.pieces().iter())
            .map(piece_record)
            .collect::<Result<Vec<_>, GpuDrawError>>()?;
        let header = CountedRecordHeader {
            bounds,
            count: [entry_count(pieces.len())?, 0, 0, 0],
        };
        let at = self.range().words.push(&header)?;
        for piece in &pieces {
            self.range().words.append_record(piece)?;
        }
        Ok(at)
    }

    pub(super) fn path(&mut self, path: &PathShape) -> Result<u32, GpuDrawError> {
        let tiles = self.path_tiles.tiles_of(path)?;
        tiles.push_records(&mut self.range().words)
    }
}

#[cfg(test)]
mod tests;
