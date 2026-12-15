// SPDX-License-Identifier: GPL-3.0-only
use crate::packing::drawn_quads::DrawnQuads;
use lavashell_draw::{PixelExtent, PixelRange, PixelRect};
use std::ops::Range;

#[derive(Debug, Default)]
pub(in super::super) struct PassPixelBoxes {
    boxes: Vec<PixelBox>,
    ends: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct PixelBox {
    pub(super) left: u32,
    pub(super) right: u32,
    pub(super) top: u32,
    pub(super) bottom: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PixelBoxQuery<'a> {
    boxes: &'a [PixelBox],
    union: PixelBox,
}

impl<'a> PixelBoxQuery<'a> {
    pub(super) fn from_boxes(boxes: &'a [PixelBox]) -> Option<Self> {
        let (&first, rest) = boxes.split_first()?;
        let union = rest.iter().copied().fold(first, PixelBox::union);
        Some(Self { boxes, union })
    }

    pub(super) const fn boxes(self) -> &'a [PixelBox] {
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
        self.ends.clear();
    }

    pub(in super::super) fn reserve_items(&mut self, count: usize) {
        self.ends.reserve(count);
        self.boxes.reserve(count);
    }

    pub(in super::super) fn push_drawn(&mut self, drawn: &DrawnQuads, extent: PixelExtent) {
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
        self.ends.push(self.boxes.len());
    }

    pub(in super::super) fn push_empty(&mut self) {
        self.ends.push(self.boxes.len());
    }

    pub(in super::super) fn all(&self) -> &[PixelBox] {
        &self.boxes
    }

    pub(in super::super) fn item(&self, index: usize) -> &[PixelBox] {
        let start = index.checked_sub(1).map_or(0, |prev| self.ends[prev]);
        &self.boxes[start..self.ends[index]]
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
