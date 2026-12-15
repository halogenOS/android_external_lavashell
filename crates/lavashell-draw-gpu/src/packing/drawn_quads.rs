// SPDX-License-Identifier: GPL-3.0-only
use super::outlines::encloses;
use lavashell_draw::{PixelRect, Placement};
use std::sync::Arc;

const INLINE_QUADS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FewCount {
    Two,
    Three,
    Four,
}

impl FewCount {
    const fn get(self) -> usize {
        match self {
            Self::Two => 2,
            Self::Three => 3,
            Self::Four => 4,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) enum DrawnQuads {
    #[default]
    Empty,
    One(PixelRect),
    Few {
        len: FewCount,
        quads: [PixelRect; INLINE_QUADS],
    },
    Many {
        bounds: PixelRect,
        quads: Arc<[PixelRect]>,
        placement: Placement,
        all_non_empty: bool,
    },
}

pub(super) struct DrawnQuadsIter<'a> {
    quads: &'a [PixelRect],
    index: usize,
    placement: Placement,
}

impl Iterator for DrawnQuadsIter<'_> {
    type Item = PixelRect;

    fn next(&mut self) -> Option<PixelRect> {
        let rect = *self.quads.get(self.index)?;
        self.index += 1;
        Some(if self.placement.offset() == [0, 0] {
            rect
        } else {
            self.placement.device_rect(rect)
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.quads.len().saturating_sub(self.index);
        (remaining, Some(remaining))
    }

    fn fold<B, F>(mut self, mut init: B, mut visit: F) -> B
    where
        F: FnMut(B, Self::Item) -> B,
    {
        let remaining = &self.quads[self.index..];
        self.index = self.quads.len();
        if self.placement.offset() == [0, 0] {
            for &rect in remaining {
                init = visit(init, rect);
            }
        } else {
            for &rect in remaining {
                init = visit(init, self.placement.device_rect(rect));
            }
        }
        init
    }
}

impl ExactSizeIterator for DrawnQuadsIter<'_> {}

fn is_non_empty(rect: &PixelRect) -> bool {
    rect.min_x() < rect.max_x() && rect.min_y() < rect.max_y()
}

impl PartialEq for DrawnQuads {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl DrawnQuads {
    const fn few_two(first: PixelRect, second: PixelRect) -> Self {
        Self::Few {
            len: FewCount::Two,
            quads: [first, second, first, first],
        }
    }

    const fn few_three(first: PixelRect, second: PixelRect, third: PixelRect) -> Self {
        Self::Few {
            len: FewCount::Three,
            quads: [first, second, third, first],
        }
    }

    const fn few_four(
        first: PixelRect,
        second: PixelRect,
        third: PixelRect,
        fourth: PixelRect,
    ) -> Self {
        Self::Few {
            len: FewCount::Four,
            quads: [first, second, third, fourth],
        }
    }

    pub(super) fn from_slice(quads: &[PixelRect]) -> Self {
        match *quads {
            [] => Self::Empty,
            [a] => Self::One(a),
            [a, b] => Self::few_two(a, b),
            [a, b, c] => Self::few_three(a, b, c),
            [a, b, c, d] => Self::few_four(a, b, c, d),
            [first, ref rest @ ..] => {
                let bounds = rest.iter().copied().fold(first, PixelRect::union);
                let all_non_empty = is_non_empty(&first) && rest.iter().all(is_non_empty);
                Self::Many {
                    bounds,
                    quads: Arc::from(quads),
                    placement: Placement::ROOT,
                    all_non_empty,
                }
            }
        }
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::One(_) => 1,
            Self::Few { len, .. } => len.get(),
            Self::Many { quads, .. } => quads.len(),
        }
    }

    pub(super) fn all_non_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::One(rect) => is_non_empty(rect),
            Self::Few { len, quads } => quads[..len.get()].iter().all(is_non_empty),
            Self::Many { all_non_empty, .. } => *all_non_empty,
        }
    }

    pub(super) fn bounds(&self) -> Option<PixelRect> {
        match self {
            Self::Empty => None,
            Self::One(rect) | Self::Many { bounds: rect, .. } => Some(*rect),
            Self::Few { len, quads } => Some(
                quads[1..len.get()]
                    .iter()
                    .copied()
                    .fold(quads[0], PixelRect::union),
            ),
        }
    }

    pub(super) fn iter(&self) -> DrawnQuadsIter<'_> {
        match self {
            Self::Empty => DrawnQuadsIter {
                quads: &[],
                index: 0,
                placement: Placement::ROOT,
            },
            Self::One(rect) => DrawnQuadsIter {
                quads: std::slice::from_ref(rect),
                index: 0,
                placement: Placement::ROOT,
            },
            Self::Few { len, quads } => DrawnQuadsIter {
                quads: &quads[..len.get()],
                index: 0,
                placement: Placement::ROOT,
            },
            Self::Many {
                quads, placement, ..
            } => DrawnQuadsIter {
                quads,
                index: 0,
                placement: *placement,
            },
        }
    }

    pub(super) fn translated_by(&self, placement: Placement) -> Self {
        if placement.offset() == [0, 0] {
            return self.clone();
        }
        match self {
            Self::Empty => Self::Empty,
            Self::One(rect) => Self::One(placement.device_rect(*rect)),
            Self::Few { len, quads } => {
                let first = placement.device_rect(quads[0]);
                let mut placed = [first; INLINE_QUADS];
                for (dst, &src) in placed[1..len.get()].iter_mut().zip(&quads[1..len.get()]) {
                    *dst = placement.device_rect(src);
                }
                Self::Few {
                    len: *len,
                    quads: placed,
                }
            }
            Self::Many {
                bounds,
                quads,
                placement: existing,
                all_non_empty,
            } => {
                if existing.offset() == [0, 0] {
                    Self::Many {
                        bounds: placement.device_rect(*bounds),
                        quads: Arc::clone(quads),
                        placement,
                        all_non_empty: *all_non_empty,
                    }
                } else {
                    Self::Many {
                        bounds: placement.device_rect(*bounds),
                        quads: self
                            .iter()
                            .map(|quad| placement.device_rect(quad))
                            .collect(),
                        placement: Placement::ROOT,
                        all_non_empty: *all_non_empty,
                    }
                }
            }
        }
    }

    pub(super) fn placed_by(&self, placement: Placement) -> Self {
        let Some(clip) = placement.clip().and_then(|clip| clip.bounds()) else {
            return self.translated_by(placement);
        };
        match self {
            Self::Empty => Self::Empty,
            Self::One(rect) => placement
                .device_rect(*rect)
                .intersect(clip)
                .map_or(Self::Empty, Self::One),
            Self::Few { len, quads } => quads[..len.get()]
                .iter()
                .filter_map(|&quad| placement.device_rect(quad).intersect(clip))
                .collect(),
            Self::Many {
                bounds,
                quads,
                placement: existing,
                all_non_empty,
            } => {
                let placed_bounds = placement.device_rect(*bounds);
                if placed_bounds.intersect(clip).is_none() {
                    return Self::Empty;
                }
                if *all_non_empty && encloses(clip, placed_bounds) && existing.offset() == [0, 0] {
                    return Self::Many {
                        bounds: placed_bounds,
                        quads: Arc::clone(quads),
                        placement,
                        all_non_empty: true,
                    };
                }
                self.iter()
                    .filter_map(|quad| placement.device_rect(quad).intersect(clip))
                    .collect()
            }
        }
    }
}

impl FromIterator<PixelRect> for DrawnQuads {
    fn from_iter<I: IntoIterator<Item = PixelRect>>(quads: I) -> Self {
        let mut iter = quads.into_iter();
        let Some(first) = iter.next() else {
            return Self::Empty;
        };
        let Some(second) = iter.next() else {
            return Self::One(first);
        };
        let Some(third) = iter.next() else {
            return Self::few_two(first, second);
        };
        let Some(fourth) = iter.next() else {
            return Self::few_three(first, second, third);
        };
        let Some(fifth) = iter.next() else {
            return Self::few_four(first, second, third, fourth);
        };
        let mut bounds = [first, second, third, fourth]
            .into_iter()
            .fold(fifth, PixelRect::union);
        let mut all_non_empty = [first, second, third, fourth, fifth]
            .iter()
            .all(is_non_empty);
        let mut collected = Vec::with_capacity(INLINE_QUADS + 1 + iter.size_hint().0);
        collected.extend([first, second, third, fourth, fifth]);
        for quad in iter {
            bounds = bounds.union(quad);
            all_non_empty &= is_non_empty(&quad);
            collected.push(quad);
        }
        Self::Many {
            bounds,
            quads: Arc::from(collected),
            placement: Placement::ROOT,
            all_non_empty,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lavashell_draw::{
        AffineTransform, DrawError, FramePlanner, FrameSession, Paint, PixelExtent, PrimitiveOp,
        RetainedLeaf, RoundedRect, WorkingColor,
    };

    #[derive(Debug, thiserror::Error)]
    enum QuadsTestFailure {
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
    ) -> Result<Placement, QuadsTestFailure> {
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
        let placement = plan
            .ops()
            .first()
            .map(PrimitiveOp::placement)
            .ok_or(QuadsTestFailure::MissingPlacement)?;
        assert_eq!(placement.offset(), offset);
        assert_eq!(placement.clip().is_some(), clip.is_some());
        Ok(placement)
    }

    fn reference_placed(quads: &[PixelRect], placement: Placement) -> Vec<PixelRect> {
        quads
            .iter()
            .filter_map(|&quad| placement.visible(quad))
            .collect()
    }

    #[test]
    fn from_slice_and_from_iter_use_inline_storage_up_to_four_quads() -> Result<(), DrawError> {
        let sample = [
            rect(0.0, 0.0, 10.0, 10.0)?,
            rect(20.0, 5.0, 30.0, 15.0)?,
            rect(5.0, 30.0, 25.0, 40.0)?,
            rect(40.0, 10.0, 55.0, 25.0)?,
            rect(60.0, 0.0, 70.0, 50.0)?,
            rect(80.0, 20.0, 95.0, 35.0)?,
        ];
        for len in 0..=sample.len() {
            let slice = &sample[..len];
            let from_slice = DrawnQuads::from_slice(slice);
            let from_iter: DrawnQuads = slice.iter().copied().collect();
            assert_eq!(from_slice, from_iter);
            assert_eq!(from_slice.iter().collect::<Vec<_>>(), slice);
            let expected_bounds = slice.iter().copied().reduce(PixelRect::union);
            assert_eq!(from_slice.bounds(), expected_bounds);
            assert_eq!(from_iter.bounds(), expected_bounds);
            match len {
                0 => assert!(matches!(from_slice, DrawnQuads::Empty)),
                1 => assert!(matches!(from_slice, DrawnQuads::One(_))),
                2 => assert!(matches!(
                    from_slice,
                    DrawnQuads::Few {
                        len: FewCount::Two,
                        ..
                    }
                )),
                3 => assert!(matches!(
                    from_slice,
                    DrawnQuads::Few {
                        len: FewCount::Three,
                        ..
                    }
                )),
                4 => assert!(matches!(
                    from_slice,
                    DrawnQuads::Few {
                        len: FewCount::Four,
                        ..
                    }
                )),
                _ => assert!(matches!(from_slice, DrawnQuads::Many { .. })),
            }
        }
        Ok(())
    }

    #[test]
    fn placed_by_matches_placement_visible_across_all_variants_and_clips()
    -> Result<(), QuadsTestFailure> {
        let quads = [
            rect(0.0, 0.0, 10.0, 10.0)?,
            rect(15.0, 0.0, 25.0, 10.0)?,
            rect(30.0, 0.0, 40.0, 10.0)?,
            rect(45.0, 0.0, 55.0, 10.0)?,
            rect(60.0, 0.0, 70.0, 10.0)?,
            rect(75.0, 0.0, 85.0, 10.0)?,
        ];
        let placements = [
            Placement::ROOT,
            placement_for([12, 8], None)?,
            placement_for([10, 5], Some(rect(0.0, 0.0, 200.0, 200.0)?))?,
            placement_for([10, 5], Some(rect(12.0, 7.0, 52.0, 13.0)?))?,
            placement_for([10, 5], Some(rect(12.0, 7.0, 18.0, 13.0)?))?,
            placement_for([10, 5], Some(rect(300.0, 300.0, 340.0, 340.0)?))?,
        ];
        for len in 0..=quads.len() {
            let source = DrawnQuads::from_slice(&quads[..len]);
            for placement in placements {
                let placed = source.placed_by(placement);
                let expected = reference_placed(&quads[..len], placement);
                assert_eq!(placed.iter().collect::<Vec<_>>(), expected);
                assert_eq!(
                    placed.bounds(),
                    expected.iter().copied().reduce(PixelRect::union)
                );
            }
        }

        let degenerate = [rect(5.0, 5.0, 5.0, 10.0)?, rect(10.0, 10.0, 20.0, 20.0)?];
        let source = DrawnQuads::from_slice(&degenerate);
        let unclipped = placement_for([4, 6], None)?;
        assert_eq!(
            source.placed_by(unclipped).iter().collect::<Vec<_>>(),
            reference_placed(&degenerate, unclipped)
        );
        let clipped = placement_for([4, 6], Some(rect(0.0, 0.0, 100.0, 100.0)?))?;
        assert_eq!(
            source.placed_by(clipped).iter().collect::<Vec<_>>(),
            reference_placed(&degenerate, clipped)
        );
        assert!(matches!(source.placed_by(clipped), DrawnQuads::One(_)));
        Ok(())
    }
}
