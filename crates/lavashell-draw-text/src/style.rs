// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw::{NonNegativeScalar, PositiveScalar};
use std::num::NonZeroUsize;
use unicode_bidi::Level;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HorizontalAlignment {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Direction {
    #[default]
    LeftToRight,
    RightToLeft,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParagraphStyle {
    pub width: Option<NonNegativeScalar>,
    pub alignment: HorizontalAlignment,
    pub direction: Direction,
    pub line_height: Option<PositiveScalar>,
    pub max_lines: Option<NonZeroUsize>,
    pub ellipsis: Option<String>,
}

impl Direction {
    pub(crate) fn of_level(level: Level) -> Self {
        if level.is_rtl() {
            Self::RightToLeft
        } else {
            Self::LeftToRight
        }
    }

    pub(crate) fn level(self) -> Level {
        match self {
            Self::LeftToRight => Level::ltr(),
            Self::RightToLeft => Level::rtl(),
        }
    }
}
