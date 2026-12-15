// SPDX-License-Identifier: GPL-3.0-only
use crate::attributes::{AttributedText, TextAttributes};
use crate::error::MisplacedSpan;
use lavashell_draw::UnitInterval;
use std::iter::{Chain, Once};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextLayers<T> {
    Single(T),
    Crossfade {
        from: T,
        to: T,
        progress: UnitInterval,
    },
}

#[derive(Clone, Debug)]
pub struct CrossfadedText<'t> {
    from: AttributedText<'t>,
    to: AttributedText<'t>,
    progress: UnitInterval,
}

impl<T> TextLayers<T> {
    #[must_use]
    pub fn as_ref(&self) -> TextLayers<&T> {
        match self {
            Self::Single(layer) => TextLayers::Single(layer),
            Self::Crossfade { from, to, progress } => TextLayers::Crossfade {
                from,
                to,
                progress: *progress,
            },
        }
    }

    pub(crate) fn as_mut(&mut self) -> TextLayers<&mut T> {
        match self {
            Self::Single(layer) => TextLayers::Single(layer),
            Self::Crossfade { from, to, progress } => TextLayers::Crossfade {
                from,
                to,
                progress: *progress,
            },
        }
    }

    pub(crate) fn map<U>(self, mut convert: impl FnMut(T) -> U) -> TextLayers<U> {
        match self {
            Self::Single(layer) => TextLayers::Single(convert(layer)),
            Self::Crossfade { from, to, progress } => TextLayers::Crossfade {
                from: convert(from),
                to: convert(to),
                progress,
            },
        }
    }

    pub fn try_map<U, E>(
        self,
        mut convert: impl FnMut(T) -> Result<U, E>,
    ) -> Result<TextLayers<U>, E> {
        Ok(match self {
            Self::Single(layer) => TextLayers::Single(convert(layer)?),
            Self::Crossfade { from, to, progress } => TextLayers::Crossfade {
                from: convert(from)?,
                to: convert(to)?,
                progress,
            },
        })
    }

    pub(crate) fn first(&self) -> &T {
        match self {
            Self::Single(layer) | Self::Crossfade { from: layer, .. } => layer,
        }
    }

    pub(crate) fn blended(&self, value: impl Fn(&T) -> f64) -> f64 {
        match self {
            Self::Single(layer) => value(layer),
            Self::Crossfade { from, to, progress } => crossfade(value(from), value(to), *progress),
        }
    }
}

impl<T> IntoIterator for TextLayers<T> {
    type Item = T;
    type IntoIter = Chain<Once<T>, std::option::IntoIter<T>>;

    fn into_iter(self) -> Self::IntoIter {
        let (first, second) = match self {
            Self::Single(layer) => (layer, None),
            Self::Crossfade { from, to, .. } => (from, Some(to)),
        };
        std::iter::once(first).chain(second)
    }
}

impl<'t> CrossfadedText<'t> {
    #[must_use]
    pub fn new(
        text: &'t str,
        from: TextAttributes,
        to: TextAttributes,
        progress: UnitInterval,
    ) -> Self {
        Self {
            from: AttributedText::new(text, from),
            to: AttributedText::new(text, to),
            progress,
        }
    }

    pub fn add_span(
        &mut self,
        range: Range<usize>,
        from: TextAttributes,
        to: TextAttributes,
    ) -> Result<(), MisplacedSpan> {
        self.from.add_span(range.clone(), from)?;
        self.to.add_span(range, to)
    }

    pub(crate) fn layers(&self) -> TextLayers<&AttributedText<'t>> {
        let Self { from, to, progress } = self;
        TextLayers::Crossfade {
            from,
            to,
            progress: *progress,
        }
    }
}

pub(crate) fn crossfade(from: f64, to: f64, progress: UnitInterval) -> f64 {
    from + (to - from) * progress.get()
}

#[cfg(test)]
mod tests;
