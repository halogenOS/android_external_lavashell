// SPDX-License-Identifier: GPL-3.0-only
use crate::packing::drawn_quads::DrawnQuads;
use crate::packing::outlines::encloses;
use lavashell_draw::{PixelExtent, PixelRange, PixelRect, Placement};
use std::ops::Range;

#[derive(Clone, Copy, Debug)]
struct ItemSlice {
    end: usize,
    union: Option<PixelBox>,
}

#[derive(Debug, Default)]
pub(in super::super) struct PassPixelBoxes {
    boxes: Vec<PixelBox>,
    items: Vec<ItemSlice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct PixelBox {
    pub(super) left: u32,
    pub(super) right: u32,
    pub(super) top: u32,
    pub(super) bottom: u32,
}

#[derive(Clone, Copy, Debug)]
pub(in super::super) struct PixelBoxQuery<'a> {
    boxes: &'a [PixelBox],
    union: PixelBox,
}

impl<'a> PixelBoxQuery<'a> {
    pub(in super::super) fn from_boxes(boxes: &'a [PixelBox]) -> Option<Self> {
        let (&first, rest) = boxes.split_first()?;
        let union = rest.iter().copied().fold(first, PixelBox::union);
        Some(Self { boxes, union })
    }

    pub(in super::super) const fn boxes(self) -> &'a [PixelBox] {
        self.boxes
    }

    pub(super) const fn union(self) -> PixelBox {
        self.union
    }
}

pub(in super::super) fn common_pixels(one: &PixelRange, other: &PixelRange) -> Option<PixelRange> {
    let common = |one: &Range<u32>, other: &Range<u32>| {
        let common = one.start.max(other.start)..one.end.min(other.end);
        (!common.is_empty()).then_some(common)
    };
    Some(PixelRange {
        columns: common(&one.columns, &other.columns)?,
        rows: common(&one.rows, &other.rows)?,
    })
}

impl PassPixelBoxes {
    pub(in super::super) fn clear(&mut self) {
        self.boxes.clear();
        self.items.clear();
    }

    fn finish_item(&mut self, start: usize) {
        let union = PixelBoxQuery::from_boxes(&self.boxes[start..]).map(PixelBoxQuery::union);
        self.items.push(ItemSlice {
            end: self.boxes.len(),
            union,
        });
    }

    fn push_drawn(&mut self, drawn: &DrawnQuads, extent: PixelExtent) {
        let start = self.boxes.len();
        match drawn {
            DrawnQuads::Empty => {}
            DrawnQuads::One(rect) => {
                if let Some(pixels) = PixelBox::from_rect(*rect, extent) {
                    self.boxes.push(pixels);
                }
            }
            DrawnQuads::Many { bounds, .. } if PixelBox::from_rect(*bounds, extent).is_none() => {}
            DrawnQuads::Few { .. } | DrawnQuads::Many { .. } => {
                self.boxes.reserve(drawn.len());
                self.boxes.extend(
                    drawn
                        .iter()
                        .filter_map(|rect| PixelBox::from_rect(rect, extent)),
                );
            }
        }
        self.finish_item(start);
    }

    pub(in super::super) fn push_placed_drawn(
        &mut self,
        drawn: &DrawnQuads,
        placement: Placement,
        encloses_box: bool,
        extent: PixelExtent,
    ) -> Option<PixelRect> {
        let clip = if encloses_box {
            None
        } else {
            placement.clip().and_then(|clip| clip.bounds())
        };
        if let Some(clip) = clip {
            self.push_clipped_drawn(drawn, placement, clip, extent)
        } else {
            self.push_translated_drawn(drawn, placement, extent)
        }
    }

    fn push_translated_drawn(
        &mut self,
        drawn: &DrawnQuads,
        placement: Placement,
        extent: PixelExtent,
    ) -> Option<PixelRect> {
        if placement.offset() == [0, 0] {
            self.push_drawn(drawn, extent);
            return drawn.bounds();
        }
        let start = self.boxes.len();
        let bounds = match drawn {
            DrawnQuads::Empty => None,
            DrawnQuads::One(rect) => {
                let placed = placement.device_rect(*rect);
                if let Some(pixels) = PixelBox::from_rect(placed, extent) {
                    self.boxes.push(pixels);
                }
                Some(placed)
            }
            DrawnQuads::Few { .. } => {
                self.boxes.reserve(drawn.len());
                let mut bounds: Option<PixelRect> = None;
                for rect in drawn.iter() {
                    let placed = placement.device_rect(rect);
                    bounds = Some(match bounds {
                        Some(existing) => existing.union(placed),
                        None => placed,
                    });
                    if let Some(pixels) = PixelBox::from_rect(placed, extent) {
                        self.boxes.push(pixels);
                    }
                }
                bounds
            }
            DrawnQuads::Many { bounds, .. } => {
                let placed_bounds = placement.device_rect(*bounds);
                if PixelBox::from_rect(placed_bounds, extent).is_some() {
                    self.boxes.reserve(drawn.len());
                    self.boxes.extend(drawn.iter().filter_map(|rect| {
                        PixelBox::from_rect(placement.device_rect(rect), extent)
                    }));
                }
                Some(placed_bounds)
            }
        };
        self.finish_item(start);
        bounds
    }

    fn push_clipped_drawn(
        &mut self,
        drawn: &DrawnQuads,
        placement: Placement,
        clip: PixelRect,
        extent: PixelExtent,
    ) -> Option<PixelRect> {
        let start = self.boxes.len();
        let offset_is_zero = placement.offset() == [0, 0];
        let place = |rect: PixelRect| {
            if offset_is_zero {
                rect
            } else {
                placement.device_rect(rect)
            }
        };
        let bounds = match drawn {
            DrawnQuads::Empty => None,
            DrawnQuads::One(rect) => {
                let clipped = place(*rect).intersect(clip);
                if let Some(clipped) = clipped
                    && let Some(pixels) = PixelBox::from_rect(clipped, extent)
                {
                    self.boxes.push(pixels);
                }
                clipped
            }
            DrawnQuads::Few { .. } => {
                self.boxes.reserve(drawn.len());
                let mut bounds: Option<PixelRect> = None;
                for rect in drawn.iter() {
                    if let Some(clipped) = place(rect).intersect(clip) {
                        bounds = Some(match bounds {
                            Some(existing) => existing.union(clipped),
                            None => clipped,
                        });
                        if let Some(pixels) = PixelBox::from_rect(clipped, extent) {
                            self.boxes.push(pixels);
                        }
                    }
                }
                bounds
            }
            DrawnQuads::Many {
                bounds,
                placement: existing,
                all_non_empty,
                ..
            } => {
                let placed_bounds = place(*bounds);
                if let Some(clipped_bounds) = placed_bounds.intersect(clip) {
                    if *all_non_empty
                        && encloses(clip, placed_bounds)
                        && existing.offset() == [0, 0]
                    {
                        if PixelBox::from_rect(placed_bounds, extent).is_some() {
                            self.boxes.reserve(drawn.len());
                            self.boxes.extend(
                                drawn
                                    .iter()
                                    .filter_map(|rect| PixelBox::from_rect(place(rect), extent)),
                            );
                        }
                        Some(placed_bounds)
                    } else {
                        let visible_in_extent =
                            PixelBox::from_rect(clipped_bounds, extent).is_some();
                        if visible_in_extent {
                            self.boxes.reserve(drawn.len());
                        }
                        let mut union_bounds: Option<PixelRect> = None;
                        for rect in drawn.iter() {
                            if let Some(clipped) = place(rect).intersect(clip) {
                                union_bounds = Some(match union_bounds {
                                    Some(existing_bounds) => existing_bounds.union(clipped),
                                    None => clipped,
                                });
                                if visible_in_extent
                                    && let Some(pixels) = PixelBox::from_rect(clipped, extent)
                                {
                                    self.boxes.push(pixels);
                                }
                            }
                        }
                        union_bounds
                    }
                } else {
                    None
                }
            }
        };
        self.finish_item(start);
        bounds
    }

    pub(in super::super) fn push_boxes(&mut self, boxes: &[PixelBox]) {
        let start = self.boxes.len();
        self.boxes.extend_from_slice(boxes);
        self.finish_item(start);
    }

    pub(in super::super) fn push_empty(&mut self) {
        self.items.push(ItemSlice {
            end: self.boxes.len(),
            union: None,
        });
    }

    pub(in super::super) const fn item_count(&self) -> usize {
        self.items.len()
    }

    pub(in super::super) fn piece_unions(&self) -> impl Iterator<Item = PixelBox> + '_ {
        self.items.iter().filter_map(|item| item.union)
    }

    pub(in super::super) fn item(&self, index: usize) -> &[PixelBox] {
        let start = index.checked_sub(1).map_or(0, |prev| self.items[prev].end);
        &self.boxes[start..self.items[index].end]
    }

    pub(in super::super) fn item_query(&self, index: usize) -> Option<PixelBoxQuery<'_>> {
        let union = self.items[index].union?;
        Some(PixelBoxQuery {
            boxes: self.item(index),
            union,
        })
    }
}

impl PixelBox {
    pub(in super::super) fn from_rect(rect: PixelRect, extent: PixelExtent) -> Option<Self> {
        rect.pixel_range(extent)
            .map(|pixels| Self::from_range(&pixels))
    }

    pub(super) const fn from_range(pixels: &PixelRange) -> Self {
        Self {
            left: pixels.columns.start,
            right: pixels.columns.end,
            top: pixels.rows.start,
            bottom: pixels.rows.end,
        }
    }

    pub(super) fn longest_side(self) -> u32 {
        let width = self.right.saturating_sub(self.left);
        let height = self.bottom.saturating_sub(self.top);
        width.max(height)
    }

    pub(in super::super) fn pixel_count(self) -> u64 {
        u64::from(self.right.saturating_sub(self.left))
            * u64::from(self.bottom.saturating_sub(self.top))
    }

    pub(super) fn overlaps(self, other: Self) -> bool {
        self.intersection(other).is_some()
    }

    pub(super) const fn encloses(self, other: Self) -> bool {
        self.left <= other.left
            && self.right >= other.right
            && self.top <= other.top
            && self.bottom >= other.bottom
    }

    pub(super) fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            right: self.right.max(other.right),
            top: self.top.min(other.top),
            bottom: self.bottom.max(other.bottom),
        }
    }

    pub(super) fn intersection(self, other: Self) -> Option<Self> {
        let left = self.left.max(other.left);
        let right = self.right.min(other.right);
        let top = self.top.max(other.top);
        let bottom = self.bottom.min(other.bottom);
        (left < right && top < bottom).then_some(Self {
            left,
            right,
            top,
            bottom,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lavashell_draw::{
        AffineTransform, DrawError, FramePlanner, FrameSession, Paint, PrimitiveOp, RetainedLeaf,
        RoundedRect, WorkingColor,
    };

    #[derive(Debug, thiserror::Error)]
    enum PixelBoxTestFailure {
        #[error(transparent)]
        Draw(#[from] DrawError),
        #[error("expected a planned op with placement")]
        MissingPlacement,
    }

    fn rect(left: f64, top: f64, right: f64, bottom: f64) -> Result<PixelRect, DrawError> {
        PixelRect::from_edges(left, top, right, bottom)
    }

    fn placement_for(
        offset: [i32; 2],
        clip: Option<PixelRect>,
    ) -> Result<Placement, PixelBoxTestFailure> {
        let probe = RoundedRect::sharp(rect(-512.0, -512.0, 512.0, 512.0)?);
        let paint = Paint::solid(WorkingColor::from_srgb_u8(255, 255, 255, 255));
        let leaf = RetainedLeaf::record(|leaf| leaf.fill_rounded_rect(probe, paint))?;
        let mut session = FrameSession::default();
        let mut draft = session.begin(PixelExtent::new(512, 512)?);
        let shift = AffineTransform::translation(f64::from(offset[0]), f64::from(offset[1]))?;
        draft.draw(|frame| {
            let place = |inner: &mut lavashell_draw::LeafDraft| {
                inner.transformed(shift, |moved| moved.place_retained(&leaf));
            };
            match clip {
                Some(clip_rect) => frame.clipped(RoundedRect::sharp(clip_rect), place),
                None => place(frame),
            }
        });
        let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        plan.ops()
            .first()
            .map(PrimitiveOp::placement)
            .ok_or(PixelBoxTestFailure::MissingPlacement)
    }

    fn assert_matches_reference(
        source: &DrawnQuads,
        placement: Placement,
        unclipped_same_offset: Placement,
        encloses_box: bool,
        extent: PixelExtent,
    ) {
        let mut actual = PassPixelBoxes::default();
        let actual_bounds = actual.push_placed_drawn(source, placement, encloses_box, extent);

        let expected_quads = if encloses_box {
            source.placed_by(unclipped_same_offset)
        } else {
            source.placed_by(placement)
        };
        let mut expected = PassPixelBoxes::default();
        expected.push_drawn(&expected_quads, extent);

        assert_eq!(actual_bounds, expected_quads.bounds());
        assert_eq!(actual.item_count(), 1);
        assert_eq!(actual.item(0), expected.item(0));
        assert_eq!(actual.boxes, expected.boxes);
        assert!(actual.piece_unions().eq(expected.piece_unions()));
        assert_eq!(
            actual.item_query(0).map(PixelBoxQuery::union),
            expected.item_query(0).map(PixelBoxQuery::union)
        );
    }

    #[test]
    fn push_placed_drawn_matches_placed_by_and_translated_across_variants_clips_and_extents()
    -> Result<(), PixelBoxTestFailure> {
        let quads = [
            rect(0.0, 0.0, 10.0, 10.0)?,
            rect(15.0, 0.0, 25.0, 10.0)?,
            rect(30.0, 0.0, 40.0, 10.0)?,
            rect(45.0, 0.0, 55.0, 10.0)?,
            rect(60.0, 0.0, 70.0, 10.0)?,
            rect(75.0, 0.0, 85.0, 10.0)?,
        ];
        let cases = [
            (Placement::ROOT, Placement::ROOT),
            (placement_for([12, 8], None)?, placement_for([12, 8], None)?),
            (
                placement_for([0, 0], Some(rect(0.0, 0.0, 200.0, 200.0)?))?,
                Placement::ROOT,
            ),
            (
                placement_for([0, 0], Some(rect(12.0, 2.0, 52.0, 8.0)?))?,
                Placement::ROOT,
            ),
            (
                placement_for([10, 5], Some(rect(0.0, 0.0, 200.0, 200.0)?))?,
                placement_for([10, 5], None)?,
            ),
            (
                placement_for([10, 5], Some(rect(12.0, 7.0, 52.0, 13.0)?))?,
                placement_for([10, 5], None)?,
            ),
            (
                placement_for([10, 5], Some(rect(12.0, 7.0, 18.0, 13.0)?))?,
                placement_for([10, 5], None)?,
            ),
            (
                placement_for([10, 5], Some(rect(300.0, 300.0, 340.0, 340.0)?))?,
                placement_for([10, 5], None)?,
            ),
            (
                placement_for([150, 150], Some(rect(140.0, 140.0, 260.0, 200.0)?))?,
                placement_for([150, 150], None)?,
            ),
            (
                placement_for([150, 150], Some(rect(170.0, 152.0, 210.0, 158.0)?))?,
                placement_for([150, 150], None)?,
            ),
        ];
        let extents = [
            PixelExtent::new(200, 200)?,
            PixelExtent::new(50, 50)?,
            PixelExtent::new(10, 10)?,
        ];

        for len in 0..=quads.len() {
            let source = DrawnQuads::from_slice(&quads[..len]);
            for (placement, unclipped) in cases {
                for extent in extents {
                    assert_matches_reference(&source, placement, unclipped, false, extent);
                    assert_matches_reference(&source, placement, unclipped, true, extent);
                }
            }
        }

        let pre_shifted_many =
            DrawnQuads::from_slice(&quads).placed_by(placement_for([7, 3], None)?);
        assert!(matches!(pre_shifted_many, DrawnQuads::Many { .. }));
        for (placement, unclipped) in cases {
            for extent in extents {
                assert_matches_reference(&pre_shifted_many, placement, unclipped, false, extent);
                assert_matches_reference(&pre_shifted_many, placement, unclipped, true, extent);
            }
        }
        Ok(())
    }

    #[test]
    fn push_placed_drawn_handles_degenerate_rects_across_all_variants()
    -> Result<(), PixelBoxTestFailure> {
        let degenerate_sets: &[&[PixelRect]] = &[
            &[rect(5.0, 5.0, 5.0, 10.0)?],
            &[rect(5.0, 5.0, 5.0, 10.0)?, rect(10.0, 10.0, 20.0, 20.0)?],
            &[
                rect(5.0, 5.0, 5.0, 10.0)?,
                rect(10.0, 10.0, 20.0, 20.0)?,
                rect(25.0, 10.0, 35.0, 10.0)?,
                rect(40.0, 10.0, 50.0, 20.0)?,
                rect(60.0, 10.0, 70.0, 20.0)?,
            ],
            &[
                rect(5.0, 5.0, 5.0, 10.0)?,
                rect(15.0, 5.0, 15.0, 10.0)?,
                rect(25.0, 5.0, 25.0, 10.0)?,
                rect(35.0, 5.0, 35.0, 10.0)?,
                rect(45.0, 5.0, 45.0, 10.0)?,
            ],
        ];
        let extent = PixelExtent::new(120, 120)?;
        let cases = [
            (Placement::ROOT, Placement::ROOT),
            (placement_for([4, 6], None)?, placement_for([4, 6], None)?),
            (
                placement_for([4, 6], Some(rect(0.0, 0.0, 100.0, 100.0)?))?,
                placement_for([4, 6], None)?,
            ),
            (
                placement_for([4, 6], Some(rect(12.0, 12.0, 48.0, 28.0)?))?,
                placement_for([4, 6], None)?,
            ),
        ];
        for rects in degenerate_sets {
            let source = DrawnQuads::from_slice(rects);
            for (placement, unclipped) in cases {
                assert_matches_reference(&source, placement, unclipped, false, extent);
                assert_matches_reference(&source, placement, unclipped, true, extent);
            }
        }
        Ok(())
    }

    #[test]
    fn push_boxes_copies_slice_and_tracks_item_boundaries() -> Result<(), DrawError> {
        let extent = PixelExtent::new(100, 100)?;
        let mut source = PassPixelBoxes::default();
        let quads =
            DrawnQuads::from_slice(&[rect(0.0, 0.0, 10.0, 10.0)?, rect(20.0, 30.0, 40.0, 50.0)?]);
        let bounds = source.push_placed_drawn(&quads, Placement::ROOT, true, extent);
        assert_eq!(bounds, Some(rect(0.0, 0.0, 40.0, 50.0)?));

        let mut target = PassPixelBoxes::default();
        target.push_empty();
        target.push_boxes(source.item(0));
        assert_eq!(target.item_count(), 2);
        assert_eq!(target.item(0), []);
        assert_eq!(target.item(1), source.item(0));
        assert!(target.item_query(0).is_none());
        assert_eq!(
            target.item_query(1).map(PixelBoxQuery::union),
            Some(PixelBox {
                left: 0,
                right: 40,
                top: 0,
                bottom: 50,
            })
        );
        assert_eq!(
            target.piece_unions().collect::<Vec<_>>(),
            vec![PixelBox {
                left: 0,
                right: 40,
                top: 0,
                bottom: 50,
            }]
        );
        Ok(())
    }
}
