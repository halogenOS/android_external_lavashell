// SPDX-License-Identifier: GPL-3.0-only
mod crossfade;
mod geometry;
mod layout;

use crate::failure::Failures;
use crate::fonts::LoadedFonts;
use crate::text_cache::TextCache;
use lavashell_core::prelude::{Dp, TextStyle};
use lavashell_core::surface::SurfaceId;
use lavashell_draw_text::Paragraph;
pub(crate) use layout::failure_of;
use std::collections::HashMap;
use std::sync::Arc;

pub struct Shaper {
    fonts: LoadedFonts,
    surfaces: HashMap<SurfaceId, TextCache>,
    opening: TextCache,
    failures: Failures,
}

pub struct SurfaceText<'s> {
    fonts: &'s LoadedFonts,
    failures: &'s Failures,
    paragraphs: &'s mut TextCache,
}

impl Shaper {
    pub fn new(registry: &crate::Fonts) -> Result<Self, crate::Error> {
        Self::recording_into(registry, Failures::default())
    }

    pub(super) fn recording_into(
        registry: &crate::Fonts,
        failures: Failures,
    ) -> Result<Self, crate::Error> {
        Ok(Self {
            fonts: registry.load(failures.clone())?,
            surfaces: HashMap::new(),
            opening: TextCache::default(),
            failures,
        })
    }

    pub fn surface(&mut self, surface: SurfaceId) -> SurfaceText<'_> {
        SurfaceText {
            fonts: &self.fonts,
            failures: &self.failures,
            paragraphs: self.surfaces.entry(surface).or_default(),
        }
    }

    pub fn opening(&mut self) -> SurfaceText<'_> {
        let previous = std::mem::take(&mut self.opening);
        self.drop_and_sweep(Some(previous));
        SurfaceText {
            fonts: &self.fonts,
            failures: &self.failures,
            paragraphs: &mut self.opening,
        }
    }

    pub fn opened(&mut self, surface: SurfaceId) {
        let replaced = self
            .surfaces
            .insert(surface, std::mem::take(&mut self.opening));
        self.drop_and_sweep(replaced);
    }

    pub fn start_frame(&mut self, surface: SurfaceId) {
        if self
            .surfaces
            .get_mut(&surface)
            .is_some_and(TextCache::start_frame)
        {
            self.fonts.paragraphs().sweep();
        }
    }

    pub fn forget_surface(&mut self, surface: SurfaceId) {
        let removed = self.surfaces.remove(&surface);
        self.drop_and_sweep(removed);
    }

    fn drop_and_sweep(&self, cache: Option<TextCache>) {
        let Some(cache) = cache else {
            return;
        };
        let had_paragraphs = !cache.is_empty();
        drop(cache);
        if had_paragraphs {
            self.fonts.paragraphs().sweep();
        }
    }
}

impl Drop for Shaper {
    fn drop(&mut self) {
        let surfaces = std::mem::take(&mut self.surfaces);
        let opening = std::mem::take(&mut self.opening);
        let had_paragraphs =
            !opening.is_empty() || surfaces.values().any(|cache| !cache.is_empty());
        drop((surfaces, opening));
        if had_paragraphs {
            self.fonts.paragraphs().sweep();
        }
    }
}

impl SurfaceText<'_> {
    pub(super) fn paragraph(
        &mut self,
        text: &str,
        style: &TextStyle<Dp>,
        width: Dp,
    ) -> Option<Arc<Paragraph>> {
        let Self {
            fonts,
            failures,
            paragraphs,
        } = self;
        paragraphs.paragraph(text, style, width, || {
            layout::lay_out_cached(fonts, failures, text, style, width)
        })
    }

    pub(super) fn private_paragraph(
        &self,
        text: &str,
        style: &TextStyle<Dp>,
        width: Dp,
    ) -> Option<Paragraph> {
        layout::lay_out_uncached(self.fonts, self.failures, text, style, width)
    }
}

#[cfg(test)]
mod tests;
