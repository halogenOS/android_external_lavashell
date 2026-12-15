// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::failure::DrawFailure;
use crate::failure::recorded_counts::count_recorded;
use crate::test_error::TestError;
use crate::test_font::{
    PROBE_FAMILY, TEST_FONT, probe_style, probe_style_at, static_test_faces, test_font,
    variable_beside_static_faces,
};
use lavashell_core::prelude::{
    FeatureTag, FontFeature, FontFeatures, FontWeight, Sp, TextMeasurer, TextSpan,
};
use lavashell_test_fixtures::issued_surface_id;

const LABEL: &str = "Brightness";
const PROPORTIONAL_FIGURES: FeatureTag = lavashell_core::constant!(FeatureTag::try_new(*b"pnum"));

fn counted_by_its_misplaced_span() -> TextStyle<Dp> {
    TextStyle {
        spans: vec![TextSpan {
            range: 0..LABEL.len() + 1,
            weight: None,
            italic: false,
            family: None,
            features: None,
        }],
        ..probe_style()
    }
}

#[test]
fn a_surface_keeps_its_paragraphs_while_other_surfaces_lay_out_text() -> Result<(), TestError> {
    let failures = Failures::default();
    let layouts = || count_recorded(&failures, DrawFailure::MisplacedTextSpan);
    let mut shaper = Shaper::recording_into(&test_font()?, failures.clone())?;
    let (first, others) = (
        issued_surface_id(1)?,
        [issued_surface_id(2)?, issued_surface_id(3)?],
    );
    let label = counted_by_its_misplaced_span();
    let _measured = shaper.surface(first).measure(LABEL, &label, Dp::INFINITY);
    assert_eq!(layouts(), 1);
    for surface in others {
        for frame in 0_u16..3 {
            shaper.start_frame(surface);
            let width = Dp::new(300.0 + f64::from(frame));
            let _other_text = shaper
                .surface(surface)
                .measure("Contrast", &probe_style(), width);
        }
    }
    shaper.start_frame(first);
    let _measured_again = shaper.surface(first).measure(LABEL, &label, Dp::INFINITY);
    assert_eq!(layouts(), 1);
    let _on_another_surface = shaper
        .surface(others[0])
        .measure(LABEL, &label, Dp::INFINITY);
    assert_eq!(layouts(), 2);
    Ok(())
}

#[test]
fn a_text_beyond_what_shaping_addresses_and_used_up_face_ids_count_apart_from_numbers_out_of_range()
{
    let too_long = lavashell_draw_text::TextError::TextTooLong { length: usize::MAX };
    let used_up = lavashell_draw_text::TextError::FaceIdsUsedUp;
    assert_eq!(failure_of(&too_long), DrawFailure::TextTooLong);
    assert_eq!(failure_of(&used_up), DrawFailure::FaceIds);
}

#[test]
fn figures_measured_with_proportional_spacing_turned_on_are_laid_out_again_and_narrower()
-> Result<(), TestError> {
    let mut shaper = Shaper::new(&test_font()?)?;
    let mut surface = shaper.surface(issued_surface_id(1)?);
    let tabular = probe_style();
    let proportional = TextStyle {
        features: [FontFeature::on(PROPORTIONAL_FIGURES)].into(),
        ..tabular.clone()
    };
    let tabular_width = surface.measure("1111", &tabular, Dp::INFINITY).width;
    let proportional_width = surface.measure("1111", &proportional, Dp::INFINITY).width;
    assert!(proportional_width < tabular_width);
    assert_eq!(
        surface.measure("1111", &tabular, Dp::INFINITY).width,
        tabular_width
    );
    Ok(())
}

#[test]
fn a_span_shapes_with_its_own_features_and_otherwise_with_those_of_its_paragraph()
-> Result<(), TestError> {
    let mut shaper = Shaper::new(&test_font()?)?;
    let mut surface = shaper.surface(issued_surface_id(1)?);
    let proportional_features: FontFeatures = [FontFeature::on(PROPORTIONAL_FIGURES)].into();
    let span = |features| TextSpan {
        range: 0..2,
        weight: None,
        italic: false,
        family: None,
        features,
    };
    let tabular = probe_style();
    let proportional = TextStyle {
        features: proportional_features.clone(),
        ..tabular.clone()
    };
    let half_proportional = TextStyle {
        spans: vec![span(Some(proportional_features))],
        ..tabular.clone()
    };
    let inheriting = TextStyle {
        spans: vec![span(None)],
        ..proportional.clone()
    };
    let mut width = |style: &TextStyle<Dp>| surface.measure("1111", style, Dp::INFINITY).width;
    let (tabular_width, proportional_width) = (width(&tabular), width(&proportional));
    let half_width = width(&half_proportional);
    assert!(proportional_width < half_width && half_width < tabular_width);
    assert_eq!(width(&inheriting), proportional_width);
    Ok(())
}

#[test]
fn a_span_with_no_features_shapes_its_text_without_the_features_of_its_paragraph()
-> Result<(), TestError> {
    let mut shaper = Shaper::new(&test_font()?)?;
    let mut surface = shaper.surface(issued_surface_id(1)?);
    let tabular = probe_style();
    let proportional = TextStyle {
        features: [FontFeature::on(PROPORTIONAL_FIGURES)].into(),
        ..tabular.clone()
    };
    let half_proportional = TextStyle {
        spans: vec![TextSpan {
            range: 0..2,
            weight: None,
            italic: false,
            family: None,
            features: Some(FontFeatures::default()),
        }],
        ..proportional.clone()
    };
    let mut width = |style: &TextStyle<Dp>| surface.measure("1111", style, Dp::INFINITY).width;
    let (tabular_width, proportional_width) = (width(&tabular), width(&proportional));
    let half_width = width(&half_proportional);
    assert!(proportional_width < half_width && half_width < tabular_width);
    Ok(())
}

#[test]
fn a_weight_the_variable_face_of_a_family_covers_measures_at_that_weight_beside_static_faces()
-> Result<(), TestError> {
    let at = |value: f64| -> Result<TextStyle<Dp>, TestError> {
        Ok(TextStyle {
            weight: FontWeight::try_new(value)?,
            ..probe_style_at(Sp::new(32.0))
        })
    };
    let width = |fonts: &crate::Fonts, style: &TextStyle<Dp>| -> Result<Dp, TestError> {
        let mut shaper = Shaper::new(fonts)?;
        Ok((shaper.surface(issued_surface_id(1)?))
            .measure(LABEL, style, Dp::INFINITY)
            .width)
    };
    let between_the_static_faces = at(560.0)?;
    let mixed = width(&variable_beside_static_faces()?, &between_the_static_faces)?;
    assert_eq!(mixed, width(&test_font()?, &between_the_static_faces)?);
    let only_static = static_test_faces()?;
    assert!(width(&only_static, &at(400.0)?)? < mixed);
    assert!(mixed < width(&only_static, &at(700.0)?)?);
    Ok(())
}

#[test]
fn a_weight_crossfade_crossfades_spans_without_a_weight_and_keeps_the_weight_of_a_span_in_both_faces()
-> Result<(), TestError> {
    let mut shaper = Shaper::new(&static_test_faces()?)?;
    let mut surface = shaper.surface(issued_surface_id(1)?);
    let own_weight = 0..3;
    let without_weight = 3..6;
    let at = |weight: f64, spans: Vec<TextSpan>| -> Result<TextStyle<Dp>, TestError> {
        Ok(TextStyle {
            weight: FontWeight::try_new(weight)?,
            spans,
            ..probe_style_at(Sp::new(32.0))
        })
    };
    let span = |range, weight| TextSpan {
        range,
        weight,
        italic: false,
        family: None,
        features: None,
    };
    let mut cluster_widths = |style: &TextStyle<Dp>| -> Result<Vec<f64>, TestError> {
        let paragraph = (surface.paragraph(LABEL, style, Dp::INFINITY))
            .ok_or(TestError::Missing("paragraph"))?;
        Ok((paragraph.clusters().iter())
            .map(|cluster| cluster.width().get())
            .collect())
    };
    let regular = cluster_widths(&at(400.0, Vec::new())?)?;
    let bold = cluster_widths(&at(700.0, Vec::new())?)?;
    let spanned = vec![
        span(own_weight.clone(), Some(FontWeight::BOLD)),
        span(without_weight, None),
    ];
    let halfway = cluster_widths(&at(550.0, spanned)?)?;
    assert_eq!(halfway.len(), LABEL.len());
    let rounding_of_the_crossfade_of_two_advances = 1e-9;
    for (index, ((halfway, regular), bold)) in
        halfway.into_iter().zip(regular).zip(bold).enumerate()
    {
        let expected = if own_weight.contains(&index) {
            bold
        } else {
            f64::midpoint(regular, bold)
        };
        assert!(
            (halfway - expected).abs() < rounding_of_the_crossfade_of_two_advances,
            "{halfway} != {expected} at {index}"
        );
    }
    Ok(())
}

#[test]
fn two_shapers_from_cloned_fonts_share_one_font_set_and_shaped_paragraphs() -> Result<(), TestError>
{
    use lavashell_draw_fonts::{FaceFile, FamilyFaces, FontSource, QueryFailure, add_source};
    use lavashell_store::Store;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingSource {
        face: FaceFile,
        family_queries: AtomicUsize,
    }

    impl FontSource for CountingSource {
        fn family_faces(&self, family: &str) -> Result<Vec<FamilyFaces>, QueryFailure> {
            let _queries_before = self.family_queries.fetch_add(1, Ordering::Relaxed);
            if family == "counted" {
                Ok(vec![FamilyFaces {
                    files: vec![self.face.clone()],
                    ..FamilyFaces::default()
                }])
            } else {
                Ok(Vec::new())
            }
        }

        fn fallback_faces(
            &self,
            _character: char,
            _language: Option<&str>,
        ) -> Result<Vec<FaceFile>, QueryFailure> {
            Ok(Vec::new())
        }
    }

    let font_path =
        PathBuf::from(std::env::var_os(TEST_FONT).ok_or(TestError::UnsetVariable(TEST_FONT))?);
    let source = Arc::new(CountingSource {
        face: FaceFile::new(font_path, 0),
        family_queries: AtomicUsize::new(0),
    });
    let mut store = Store::default();
    let cloned = Arc::clone(&source);
    let registered: Arc<dyn FontSource> = cloned;
    add_source(&mut store, registered);
    let view_fonts = crate::create_unregistered_fonts(crate::SystemFonts::registered_in(&store));
    let renderer_fonts = view_fonts.clone();

    let mut view_shaper = Shaper::new(&view_fonts)?;
    let mut renderer_shaper = Shaper::new(&renderer_fonts)?;
    let surface = issued_surface_id(1)?;
    let style = TextStyle {
        family: "counted".to_owned(),
        ..probe_style()
    };

    let from_view = view_shaper
        .surface(surface)
        .paragraph(LABEL, &style, Dp::new(240.0))
        .ok_or(TestError::Missing("view paragraph"))?;
    let queries_after_view = source.family_queries.load(Ordering::Relaxed);
    assert!(queries_after_view > 0);

    let from_renderer = renderer_shaper
        .surface(surface)
        .paragraph(LABEL, &style, Dp::new(240.0))
        .ok_or(TestError::Missing("renderer paragraph"))?;
    assert_eq!(
        source.family_queries.load(Ordering::Relaxed),
        queries_after_view
    );
    assert!(Arc::ptr_eq(&from_view, &from_renderer));
    Ok(())
}

#[test]
fn private_paragraph_does_not_cache_in_surface_text_cache() -> Result<(), TestError> {
    let failures = Failures::default();
    let layouts = || count_recorded(&failures, DrawFailure::MisplacedTextSpan);
    let mut shaper = Shaper::recording_into(&test_font()?, failures.clone())?;
    let surface = issued_surface_id(1)?;
    let style = counted_by_its_misplaced_span();

    let first = shaper
        .surface(surface)
        .private_paragraph(LABEL, &style, Dp::INFINITY)
        .ok_or(TestError::Missing("first private paragraph"))?;
    let second = shaper
        .surface(surface)
        .private_paragraph(LABEL, &style, Dp::INFINITY)
        .ok_or(TestError::Missing("second private paragraph"))?;
    assert_eq!(first.height(), second.height());
    assert_eq!(layouts(), 2);

    let cached = shaper
        .surface(surface)
        .paragraph(LABEL, &style, Dp::INFINITY)
        .ok_or(TestError::Missing("cached paragraph"))?;
    assert_eq!(cached.height(), first.height());
    assert_eq!(layouts(), 3);
    Ok(())
}

#[test]
fn both_shapers_from_cloned_fonts_report_system_font_failures() -> Result<(), TestError> {
    use lavashell_draw_fonts::{FaceFile, FamilyFaces, FontSource, QueryFailure, add_source};
    use lavashell_store::Store;
    use std::path::PathBuf;

    struct FailingSource;

    impl FontSource for FailingSource {
        fn family_faces(&self, _family: &str) -> Result<Vec<FamilyFaces>, QueryFailure> {
            Err(QueryFailure::Unavailable)
        }

        fn fallback_faces(
            &self,
            _character: char,
            _language: Option<&str>,
        ) -> Result<Vec<FaceFile>, QueryFailure> {
            Err(QueryFailure::Unavailable)
        }
    }

    let font_path =
        PathBuf::from(std::env::var_os(TEST_FONT).ok_or(TestError::UnsetVariable(TEST_FONT))?);
    let mut store = Store::default();
    add_source(&mut store, Arc::new(FailingSource));
    let view_fonts = crate::create_unregistered_fonts(crate::SystemFonts::registered_in(&store))
        .file(PROBE_FAMILY, &font_path)?
        .system("fallback", ["missing", PROBE_FAMILY])?;
    let renderer_fonts = view_fonts.clone();
    let other_width_fonts = view_fonts.clone();

    let view_failures = Failures::default();
    let renderer_failures = Failures::default();
    let other_width_failures = Failures::default();
    let mut view_shaper = Shaper::recording_into(&view_fonts, view_failures.clone())?;
    let mut renderer_shaper = Shaper::recording_into(&renderer_fonts, renderer_failures.clone())?;
    let mut other_width_shaper =
        Shaper::recording_into(&other_width_fonts, other_width_failures.clone())?;
    let surface = issued_surface_id(1)?;
    let style = TextStyle {
        family: "fallback".to_owned(),
        ..probe_style()
    };

    let from_view = view_shaper
        .surface(surface)
        .paragraph(LABEL, &style, Dp::new(240.0))
        .ok_or(TestError::Missing("view paragraph"))?;
    let view_count = count_recorded(&view_failures, DrawFailure::SystemFonts);
    assert!(view_count > 0);

    let from_renderer = renderer_shaper
        .surface(surface)
        .paragraph(LABEL, &style, Dp::new(240.0))
        .ok_or(TestError::Missing("renderer paragraph"))?;
    assert!(Arc::ptr_eq(&from_view, &from_renderer));
    assert_eq!(
        count_recorded(&renderer_failures, DrawFailure::SystemFonts),
        view_count
    );

    let from_other_width = other_width_shaper
        .surface(surface)
        .paragraph(LABEL, &style, Dp::INFINITY)
        .ok_or(TestError::Missing("other width paragraph"))?;
    assert!(!Arc::ptr_eq(&from_view, &from_other_width));
    assert_eq!(
        count_recorded(&other_width_failures, DrawFailure::SystemFonts),
        view_count
    );

    let second_renderer_paragraph = renderer_shaper
        .surface(surface)
        .paragraph("Contrast", &style, Dp::new(240.0))
        .ok_or(TestError::Missing("second renderer paragraph"))?;
    assert!(second_renderer_paragraph.height().get() > 0.0);
    assert_eq!(
        count_recorded(&renderer_failures, DrawFailure::SystemFonts),
        view_count
    );
    Ok(())
}

#[test]
fn two_shapers_evict_animated_opened_forgotten_and_dropped_text_while_keeping_retained_text()
-> Result<(), TestError> {
    let view_fonts = test_font()?;
    let renderer_fonts = view_fonts.clone();
    let mut view_shaper = Shaper::new(&view_fonts)?;
    let mut renderer_shaper = Shaper::new(&renderer_fonts)?;
    let surface = issued_surface_id(1)?;
    let second_surface = issued_surface_id(2)?;
    let style = probe_style();

    let retained_from_view = view_shaper
        .surface(surface)
        .paragraph("Static header", &style, Dp::INFINITY)
        .ok_or(TestError::Missing("view static paragraph"))?;
    let retained_from_renderer = renderer_shaper
        .surface(surface)
        .paragraph("Static header", &style, Dp::INFINITY)
        .ok_or(TestError::Missing("renderer static paragraph"))?;
    assert!(Arc::ptr_eq(&retained_from_view, &retained_from_renderer));
    drop(retained_from_view);

    let mut animated_weaks = Vec::new();
    for frame in 0..4_u32 {
        view_shaper.start_frame(surface);
        renderer_shaper.start_frame(surface);
        let tick = format!("Tick {frame}");
        let from_view = view_shaper
            .surface(surface)
            .paragraph(&tick, &style, Dp::INFINITY)
            .ok_or(TestError::Missing("view animated paragraph"))?;
        let from_renderer = renderer_shaper
            .surface(surface)
            .paragraph(&tick, &style, Dp::INFINITY)
            .ok_or(TestError::Missing("renderer animated paragraph"))?;
        assert!(Arc::ptr_eq(&from_view, &from_renderer));
        animated_weaks.push(Arc::downgrade(&from_view));
    }

    for _ in 0..2 {
        view_shaper.start_frame(surface);
        renderer_shaper.start_frame(surface);
    }
    for weak in &animated_weaks {
        assert_eq!(weak.strong_count(), 0);
    }

    let retained_again = renderer_shaper
        .surface(surface)
        .paragraph("Static header", &style, Dp::INFINITY)
        .ok_or(TestError::Missing("retained static paragraph"))?;
    assert!(Arc::ptr_eq(&retained_again, &retained_from_renderer));
    drop(retained_again);
    drop(retained_from_renderer);

    let opened_first = view_shaper
        .opening()
        .paragraph("Opening once", &style, Dp::INFINITY)
        .ok_or(TestError::Missing("opening paragraph"))?;
    let opened_first_weak = Arc::downgrade(&opened_first);
    drop(opened_first);
    assert_eq!(opened_first_weak.weak_count(), 2);

    let opened_second = view_shaper
        .opening()
        .paragraph("Opening replaced", &style, Dp::INFINITY)
        .ok_or(TestError::Missing("replaced opening paragraph"))?;
    assert_eq!(opened_first_weak.strong_count(), 0);
    let opened_second_weak = Arc::downgrade(&opened_second);
    drop(opened_second);
    view_shaper.opened(second_surface);

    let replaced_surface = view_shaper
        .opening()
        .paragraph("Opening overwrite", &style, Dp::INFINITY)
        .ok_or(TestError::Missing("overwrite opening paragraph"))?;
    let replaced_surface_weak = Arc::downgrade(&replaced_surface);
    drop(replaced_surface);
    view_shaper.opened(second_surface);
    assert_eq!(opened_second_weak.strong_count(), 0);

    view_shaper.forget_surface(second_surface);
    assert_eq!(replaced_surface_weak.strong_count(), 0);

    view_shaper.forget_surface(surface);
    renderer_shaper.forget_surface(surface);
    let dropped_with_shaper = view_shaper
        .surface(surface)
        .paragraph("Dropped on shaper drop", &style, Dp::INFINITY)
        .ok_or(TestError::Missing("shaper drop paragraph"))?;
    let dropped_with_shaper_weak = Arc::downgrade(&dropped_with_shaper);
    drop(dropped_with_shaper);
    assert_eq!(dropped_with_shaper_weak.weak_count(), 2);
    drop(view_shaper);
    assert_eq!(dropped_with_shaper_weak.strong_count(), 0);

    let rebuilt = renderer_shaper
        .surface(surface)
        .paragraph("Tick 0", &style, Dp::INFINITY)
        .ok_or(TestError::Missing("rebuilt tick paragraph"))?;
    assert_eq!(Arc::strong_count(&rebuilt), 2);
    Ok(())
}
