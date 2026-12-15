// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::test_error::TestError;
use crate::test_font::{probe_style, test_font};
use lavashell_draw::{FiniteScalar, PositiveScalar};
use lavashell_draw_fonts::FaceStyle;
use lavashell_draw_text::{
    AttributedText, Direction, HorizontalAlignment, ParagraphStyle, TextAttributes,
};
use std::sync::Arc;

fn ask(cache: &mut TextCache, texts: &[&str], layouts: &mut usize) {
    let style = TextStyle::new("sans-serif", 14.sp(), Color::WHITE).resolve_unscaled();
    for text in texts {
        assert!(
            cache
                .paragraph(text, &style, Dp::INFINITY, || {
                    *layouts += 1;
                    None
                })
                .is_none()
        );
    }
}

#[test]
fn a_text_cache_keeps_the_paragraphs_of_the_last_frame_as_the_text_grows_and_shrinks() {
    let mut cache = TextCache::default();
    let mut layouts = 0;
    ask(&mut cache, &["one", "two", "three"], &mut layouts);
    assert_eq!(layouts, 3);
    assert!(!cache.start_frame());
    ask(&mut cache, &["one"], &mut layouts);
    assert_eq!(layouts, 3);
    assert!(cache.start_frame());
    ask(&mut cache, &["one", "two"], &mut layouts);
    assert_eq!(layouts, 4);
}

#[test]
fn a_colour_change_reuses_the_laid_out_paragraph() {
    let mut cache = TextCache::default();
    let white = TextStyle::new("sans-serif", 14.sp(), Color::WHITE).resolve_unscaled();
    let red = TextStyle {
        color: Color::rgb(0x00ff_0000),
        ..white.clone()
    };
    let mut layouts = 0;
    for style in [&white, &red] {
        assert!(
            cache
                .paragraph("Hi", style, Dp::INFINITY, || {
                    layouts += 1;
                    None
                })
                .is_none()
        );
    }
    assert_eq!(layouts, 1);
}

#[test]
fn a_change_of_font_features_lays_the_paragraph_out_again() {
    let mut cache = TextCache::default();
    let plain = TextStyle::new("monospace", 14.sp(), Color::WHITE).resolve_unscaled();
    let tabular = TextStyle {
        features: [FontFeature::on(FeatureTag::TABULAR_FIGURES)].into(),
        ..plain.clone()
    };
    let mut layouts = 0;
    for style in [&plain, &tabular, &plain, &tabular] {
        assert!(
            cache
                .paragraph("0123", style, Dp::INFINITY, || {
                    layouts += 1;
                    None
                })
                .is_none()
        );
    }
    assert_eq!(layouts, 2);
}

#[test]
fn retained_paragraphs_survive_animated_frames_and_sweep_once_dropped() -> Result<(), TestError> {
    let loaded = test_font()?.load(crate::failure::Failures::default())?;
    let font_set = loaded.set();
    let style = probe_style();
    let paragraph_style = ParagraphStyle {
        width: None,
        alignment: HorizontalAlignment::Left,
        direction: Direction::LeftToRight,
        max_lines: None,
        line_height: None,
        ellipsis: None,
    };
    let size = PositiveScalar::new(style.size.get())?;
    let make_paragraph = |text: &str| -> Result<Paragraph, TestError> {
        let attributed = AttributedText::new(
            text,
            TextAttributes {
                families: loaded.families(&style.family),
                style: FaceStyle::default(),
                size,
                letter_spacing: FiniteScalar::ZERO,
                features: Vec::new(),
            },
        );
        Paragraph::layout(font_set, &attributed, &paragraph_style)
            .map_err(|error| crate::text::failure_of(&error).into())
    };

    let mut cache = TextCache::default();
    let mut layouts = 0;
    let mut retained: Vec<Arc<Paragraph>> = Vec::with_capacity(100);
    for index in 0..100_u32 {
        let label = format!("Static paragraph {index}");
        let built = make_paragraph(&label)?;
        let cached = cache
            .paragraph(&label, &style, Dp::INFINITY, || {
                layouts += 1;
                Some(Arc::new(built))
            })
            .ok_or(TestError::Missing("static paragraph"))?;
        retained.push(cached);
    }
    assert_eq!(layouts, 100);

    for frame in 0..10_u32 {
        assert_eq!(cache.start_frame(), frame >= 2);
        let animated = format!("Tick {frame}");
        let built = make_paragraph(&animated)?;
        let ephemeral = cache
            .paragraph(&animated, &style, Dp::INFINITY, || {
                layouts += 1;
                Some(Arc::new(built))
            })
            .ok_or(TestError::Missing("animated paragraph"))?;
        assert_eq!(Arc::strong_count(&ephemeral), 2);
    }
    assert_eq!(layouts, 110);

    assert!(cache.start_frame());
    for (index, kept) in retained.iter().enumerate() {
        let label = format!("Static paragraph {index}");
        let hit = cache
            .paragraph(&label, &style, Dp::INFINITY, || {
                layouts += 1;
                None
            })
            .ok_or(TestError::Missing("cached static paragraph"))?;
        assert!(Arc::ptr_eq(&hit, kept));
    }
    assert_eq!(layouts, 110);

    drop(retained);
    assert!(cache.start_frame());
    assert!(cache.start_frame());
    let first = make_paragraph("Static paragraph 0")?;
    let reloaded = cache
        .paragraph("Static paragraph 0", &style, Dp::INFINITY, || {
            layouts += 1;
            Some(Arc::new(first))
        })
        .ok_or(TestError::Missing("reloaded static paragraph"))?;
    assert_eq!(Arc::strong_count(&reloaded), 2);
    assert_eq!(layouts, 111);
    Ok(())
}

#[test]
fn two_text_caches_sharing_a_paragraph_do_not_retain_each_other_past_unused_frames()
-> Result<(), TestError> {
    let loaded = test_font()?.load(crate::failure::Failures::default())?;
    let style = probe_style();
    let paragraph_style = ParagraphStyle {
        width: None,
        alignment: HorizontalAlignment::Left,
        direction: Direction::LeftToRight,
        max_lines: None,
        line_height: None,
        ellipsis: None,
    };
    let size = PositiveScalar::new(style.size.get())?;
    let attributed = AttributedText::new(
        "Tick 0",
        TextAttributes {
            families: loaded.families(&style.family),
            style: FaceStyle::default(),
            size,
            letter_spacing: FiniteScalar::ZERO,
            features: Vec::new(),
        },
    );
    let shared = Arc::new(
        Paragraph::layout(loaded.set(), &attributed, &paragraph_style)
            .map_err(|error| crate::text::failure_of(&error))?,
    );
    let weak = Arc::downgrade(&shared);
    let mut view_cache = TextCache::default();
    let mut renderer_cache = TextCache::default();

    let from_view = view_cache
        .paragraph("Tick 0", &style, Dp::INFINITY, || Some(Arc::clone(&shared)))
        .ok_or(TestError::Missing("view paragraph"))?;
    let from_renderer = renderer_cache
        .paragraph("Tick 0", &style, Dp::INFINITY, || Some(Arc::clone(&shared)))
        .ok_or(TestError::Missing("renderer paragraph"))?;
    assert!(Arc::ptr_eq(&from_view, &from_renderer));
    drop(shared);
    drop(from_view);
    drop(from_renderer);
    assert_eq!(weak.strong_count(), 2);

    assert!(!view_cache.start_frame());
    assert!(!renderer_cache.start_frame());
    assert_eq!(weak.strong_count(), 2);

    assert!(!view_cache.start_frame());
    assert_eq!(weak.strong_count(), 1);
    assert!(renderer_cache.start_frame());
    assert_eq!(weak.strong_count(), 0);
    assert!(renderer_cache.is_empty());

    assert!(view_cache.start_frame());
    assert!(view_cache.is_empty());
    Ok(())
}
