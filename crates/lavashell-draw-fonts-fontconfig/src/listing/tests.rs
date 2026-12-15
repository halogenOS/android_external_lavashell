// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_draw_fonts::{
    AxisTag, FaceId, FaceStyle, FaceWeight, FontError, FontFace, FontInstance, FontSet, Slope,
    SystemFonts,
};
use lavashell_store::Store;
use lavashell_test_fixtures::child_test::{self, ChildTestError};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const NO_FONT_MAPS: char = '\u{10FFFD}';
const STATIC_FONTS: &str = "LAVASHELL_TEST_STATIC_FONTS";
const VARIABLE_FONT: &str = "LAVASHELL_TEST_FONT";
const WEB_FONT_PACKAGES: &str = "LAVASHELL_EXAMPLE_NODE_MODULES";
const LATIN_ONLY_FONT: &str = "@fontsource-variable/dm-sans/files/dm-sans-latin-wght-normal.woff2";
const CYRILLIC: char = '\u{416}';

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error(transparent)]
    Query(#[from] QueryFailure),
    #[error(transparent)]
    Fontconfig(#[from] FontconfigError),
    #[error(transparent)]
    Font(#[from] FontError),
    #[error(transparent)]
    Read(#[from] std::io::Error),
    #[error(transparent)]
    ChildTest(#[from] ChildTestError),
    #[error("fontconfig cannot start")]
    Start,
    #[error("the development shell does not set {0}")]
    UnsetVariable(&'static str),
    #[error("the test font path {0} names no file")]
    NoFileName(PathBuf),
    #[error("fontconfig lists a face that lies in no file")]
    InMemory,
    #[error("fontconfig lists no family {0}")]
    Unlisted(&'static str),
}

fn files_of(family: &str) -> Result<Vec<FaceFile>, TestError> {
    Ok(FontconfigFonts
        .family_faces(family)?
        .into_iter()
        .next()
        .map(|faces| faces.files)
        .unwrap_or_default())
}

#[test]
fn the_sans_serif_family_of_the_configuration_has_faces_that_decode() -> Result<(), TestError> {
    let files = files_of("sans-serif")?;
    assert_ne!(files, []);
    for file in &files {
        let _decoded_face_is_not_needed = FontFace::new(
            std::fs::read(file.path().ok_or(TestError::InMemory)?)?,
            file.index,
        )?;
    }
    Ok(())
}

#[test]
fn a_name_that_is_not_text_is_not_listed() -> Result<(), TestError> {
    assert!(FontconfigFonts.family_faces("sans\0serif")?.is_empty());
    Ok(())
}

#[test]
fn a_configured_alias_lists_the_family_it_binds_and_an_unbound_name_lists_the_default_family()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let bound = files_of("Bound Sans")?;
        assert_ne!(bound, []);
        assert_eq!(files_of("Aliased Sans")?, bound);
        assert_eq!(files_of("Unbound Sans")?, files_of("Unnamed Default Sans")?);
        return Ok(());
    }
    run_with_configuration("aliases.xml")
}

#[test]
fn an_alias_bound_to_exactly_the_default_family_draws_before_the_next_requested_family_and_an_unbound_name_after_it()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fontconfig = Fontconfig::new().ok_or(TestError::Start)?;
        let mut unnamed = Pattern::new(&fontconfig)?;
        assert_eq!(
            unnamed.font_match()?.get_string(FC_FAMILY)?,
            "Unnamed Default Sans"
        );
        let fonts = registered_font_set();
        let bound_sans = first_drawn_face(&fonts, &["Bound Sans"]);
        let default_sans = first_drawn_face(&fonts, &["Unnamed Default Sans"]);
        assert_ne!(bound_sans, default_sans);
        assert_eq!(
            first_drawn_face(&fonts, &["Default Alias Sans", "Bound Sans"]),
            default_sans
        );
        assert_eq!(
            first_drawn_face(&fonts, &["Unbound Sans", "Bound Sans"]),
            bound_sans
        );
        return Ok(());
    }
    run_with_configuration("aliases.xml")
}

#[test]
fn an_alias_of_sans_serif_that_the_appended_sans_serif_of_every_list_hides_draws_before_serif()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        let sans_serif = first_drawn_face(&fonts, &["Unnamed Default Sans"]);
        assert_ne!(first_drawn_face(&fonts, &["serif"]), sans_serif);
        assert_eq!(
            first_drawn_face(&fonts, &["Sans-Serif Alias", "serif"]),
            sans_serif
        );
        return Ok(());
    }
    run_with_configuration("aliases.xml")
}

fn registered_font_set() -> FontSet {
    let mut store = Store::default();
    crate::register::register(&mut store);
    FontSet::new(BTreeMap::new(), SystemFonts::registered_in(&store))
}

fn first_drawn_face(fonts: &FontSet, families: &[&str]) -> Option<FaceId> {
    let mut seen = fonts.failure_cursor();
    let found = fonts.fallback(families, FaceStyle::default());
    assert_eq!(fonts.failures_since(&mut seen).len(), 0);
    found.first().map(FontInstance::id)
}

fn face_drawing(fonts: &FontSet, character: char, families: &[&str]) -> Option<FaceId> {
    let mut seen = fonts.failure_cursor();
    let found = fonts.face_for(character, families, FaceStyle::default());
    assert_eq!(fonts.failures_since(&mut seen).len(), 0);
    found.as_ref().map(FontInstance::id)
}

#[test]
fn a_weakly_bound_alias_draws_after_the_strongly_requested_families_and_before_the_default_family()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        let bound_sans = first_drawn_face(&fonts, &["Bound Sans"]);
        let default_sans = first_drawn_face(&fonts, &["Unnamed Default Sans"]);
        assert_ne!(bound_sans, default_sans);
        assert_eq!(
            first_drawn_face(&fonts, &["Weak Alias", "Unnamed Default Sans"]),
            default_sans
        );
        assert_eq!(first_drawn_face(&fonts, &["Weak Alias"]), bound_sans);
        return Ok(());
    }
    run_with_configuration("aliases.xml")
}

#[test]
fn an_alias_bound_only_at_the_end_of_the_list_draws_after_the_next_requested_family_and_before_the_default_family()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        let bound_sans = first_drawn_face(&fonts, &["Bound Sans"]);
        let default_sans = first_drawn_face(&fonts, &["Unnamed Default Sans"]);
        assert_ne!(bound_sans, default_sans);
        assert_eq!(
            first_drawn_face(&fonts, &["Defaulting Sans", "Unnamed Default Sans"]),
            default_sans
        );
        assert_eq!(first_drawn_face(&fonts, &["Defaulting Sans"]), bound_sans);
        assert_eq!(
            first_drawn_face(&fonts, &["Unbound Sans", "Defaulting Sans"]),
            bound_sans
        );
        return Ok(());
    }
    run_with_configuration("aliases.xml")
}

#[test]
fn a_weak_alias_appended_after_the_family_every_list_gets_draws_the_default_family()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        let default_sans = first_drawn_face(&fonts, &["Unnamed Default Sans"]);
        assert_ne!(first_drawn_face(&fonts, &["Bound Sans"]), default_sans);
        assert_eq!(
            first_drawn_face(&fonts, &["Late Defaulting Sans"]),
            default_sans
        );
        return Ok(());
    }
    run_with_configuration("aliases.xml")
}

#[test]
fn a_strong_alias_appended_after_the_list_draws_before_a_weak_alias_in_the_list()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        let bound_sans = first_drawn_face(&fonts, &["Bound Sans"]);
        assert_ne!(
            first_drawn_face(&fonts, &["Weak Default Alias"]),
            bound_sans
        );
        assert_eq!(
            first_drawn_face(&fonts, &["Weak Default Alias", "Strong Defaulting Sans"]),
            bound_sans
        );
        return Ok(());
    }
    run_with_configuration("aliases.xml")
}

#[test]
fn a_family_an_alias_appends_strongly_binds_although_every_list_gets_it_weakly()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        let default_sans = first_drawn_face(&fonts, &["Unnamed Default Sans"]);
        assert_ne!(first_drawn_face(&fonts, &["sans-serif"]), default_sans);
        assert_eq!(
            first_drawn_face(&fonts, &["Strong Defaulting Sans"]),
            default_sans
        );
        return Ok(());
    }
    run_with_configuration("strongly-defaulting.xml")
}

#[test]
fn an_installed_family_whose_configuration_prefers_another_family_draws_the_preferred_family()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let preferred = files_of("Preferred Sans")?;
        assert_ne!(preferred, []);
        assert_eq!(files_of("Installed Sans")?, preferred);
        return Ok(());
    }
    run_with_configuration("preferring.xml")
}

#[test]
fn an_installed_family_whose_configuration_weakly_prefers_another_family_draws_its_own_faces()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let installed = files_of("Installed Sans")?;
        assert_ne!(installed, []);
        assert_ne!(installed, files_of("Preferred Sans")?);
        return Ok(());
    }
    run_with_configuration("weakly-preferring.xml")
}

#[test]
fn a_generic_family_without_installed_faces_does_not_draw_the_family_appended_after_the_list()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        assert_eq!(
            first_drawn_face(&fonts, &["cursive", "Bound Sans"]),
            first_drawn_face(&fonts, &["Bound Sans"])
        );
        return Ok(());
    }
    run_with_configuration("aliases.xml")
}

#[test]
fn a_family_prepended_to_every_list_draws_for_every_name_and_list() -> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        let prepended = first_drawn_face(&fonts, &["Prepended Sans"]);
        assert_ne!(prepended, None);
        for name in ["Aliased Sans", "Bound Sans", "Unbound Sans", "sans-serif"] {
            assert_eq!(first_drawn_face(&fonts, &[name]), prepended);
        }
        assert_eq!(
            first_drawn_face(&fonts, &["Unbound Sans", "Bound Sans"]),
            prepended
        );
        return Ok(());
    }
    run_with_latin_only_font("prepending.xml")
}

#[test]
fn a_family_every_list_gets_keeps_the_family_a_name_binds_behind_it_for_characters_it_lacks()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        let prepended = first_drawn_face(&fonts, &["Prepended Sans"]);
        assert_eq!(face_drawing(&fonts, 'a', &["Bound Sans"]), prepended);
        let bound_cyrillic = face_drawing(&fonts, CYRILLIC, &["Bound Sans"]);
        assert_ne!(bound_cyrillic, None);
        assert_ne!(bound_cyrillic, prepended);
        assert_ne!(
            bound_cyrillic,
            face_drawing(&fonts, CYRILLIC, &["Prepended Sans"])
        );
        return Ok(());
    }
    run_with_latin_only_font("prepending.xml")
}

#[test]
fn a_family_every_name_gets_after_it_in_the_list_draws_after_the_requested_family()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        let appended = first_drawn_face(&fonts, &["Appended Sans"]);
        let bound_sans = first_drawn_face(&fonts, &["Bound Sans"]);
        assert_ne!(appended, bound_sans);
        assert_eq!(
            first_drawn_face(&fonts, &["Bound Sans", "Unbound Sans"]),
            bound_sans
        );
        assert_eq!(
            first_drawn_face(&fonts, &["Unbound Sans", "Bound Sans"]),
            appended
        );
        return Ok(());
    }
    run_with_configuration("appending-in-list.xml")
}

#[test]
fn a_strong_family_appended_to_every_list_draws_before_a_weakly_bound_family()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        let fonts = registered_font_set();
        let appended = first_drawn_face(&fonts, &["Appended Sans"]);
        let bound_sans = first_drawn_face(&fonts, &["Bound Sans"]);
        assert_ne!(appended, bound_sans);
        assert_eq!(first_drawn_face(&fonts, &["Weak Alias"]), appended);
        assert_eq!(first_drawn_face(&fonts, &["Unbound Sans"]), appended);
        assert_eq!(
            first_drawn_face(&fonts, &["Unbound Sans", "Bound Sans"]),
            bound_sans
        );
        return Ok(());
    }
    run_with_configuration("strongly-appending.xml")
}

#[test]
fn a_variable_font_listed_with_its_named_instances_draws_every_weight_its_axis_covers_at_that_weight()
-> Result<(), TestError> {
    if child_test::running_as_child() {
        const FAMILY: &str = "Variable Sans";
        let files = files_of(FAMILY)?;
        assert!(files.iter().any(|file| file.named_instance.is_none()));
        assert!(files.iter().any(|file| file.named_instance.is_some()));
        let fonts = registered_font_set();
        let family = fonts.family(FAMILY).ok_or(TestError::Unlisted(FAMILY))?;
        assert!(
            (family.face_weights(Slope::Upright).iter())
                .any(|weights| weights.start() < weights.end())
        );
        for wanted in [FaceWeight::NORMAL, FaceWeight::new(560.0)] {
            let instance = family.instance(FaceStyle {
                weight: wanted,
                ..FaceStyle::default()
            });
            let drawn = instance.as_ref().and_then(|instance| {
                let set = (instance.location().iter())
                    .find(|setting| setting.axis == AxisTag::WEIGHT)
                    .map(|setting| setting.value);
                let axis_default = (instance.font().axes().iter())
                    .find(|axis| axis.tag().to_be_bytes() == AxisTag::WEIGHT.0)
                    .map(|axis| axis.default_value());
                set.or(axis_default)
            });
            assert_eq!(drawn, Some(wanted.value()));
        }
        return Ok(());
    }
    let variable =
        std::env::var_os(VARIABLE_FONT).ok_or(TestError::UnsetVariable(VARIABLE_FONT))?;
    run_with_fonts("variable-family.xml", vec![PathBuf::from(variable)])
}

fn run_with_configuration(file: &str) -> Result<(), TestError> {
    run_with_fonts(file, static_fonts()?)
}

fn run_with_latin_only_font(file: &str) -> Result<(), TestError> {
    let packages =
        std::env::var_os(WEB_FONT_PACKAGES).ok_or(TestError::UnsetVariable(WEB_FONT_PACKAGES))?;
    let latin_only = PathBuf::from(packages).join(LATIN_ONLY_FONT);
    run_with_fonts(
        file,
        static_fonts()?.into_iter().chain([latin_only]).collect(),
    )
}

fn run_with_fonts(file: &str, fonts: Vec<PathBuf>) -> Result<(), TestError> {
    let fonts = linked_fonts(fonts)?;
    let configuration = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/listing/tests")
        .join(file);
    child_test::run_in_child(|command| {
        command
            .current_dir(fonts.path())
            .env("FONTCONFIG_FILE", configuration)
    })?;
    Ok(())
}

fn static_fonts() -> Result<Vec<PathBuf>, TestError> {
    let paths = std::env::var_os(STATIC_FONTS).ok_or(TestError::UnsetVariable(STATIC_FONTS))?;
    Ok(std::env::split_paths(&paths).collect())
}

fn linked_fonts(paths: Vec<PathBuf>) -> Result<TempDir, TestError> {
    let directory = tempfile::tempdir()?;
    for path in paths {
        let name = (path.file_name()).ok_or_else(|| TestError::NoFileName(path.clone()))?;
        std::os::unix::fs::symlink(&path, directory.path().join(name))?;
    }
    Ok(directory)
}

#[test]
fn a_character_lists_faces_that_decode_and_a_character_no_font_maps_lists_none()
-> Result<(), TestError> {
    let covering = FontconfigFonts.fallback_faces('a', Some("en"))?;
    let first = covering.first().ok_or(TestError::Start)?;
    let _the_first_face_decodes = FontFace::new(
        std::fs::read(first.path().ok_or(TestError::InMemory)?)?,
        first.index,
    )?;
    assert_eq!(FontconfigFonts.fallback_faces(NO_FONT_MAPS, None)?, []);
    Ok(())
}

#[test]
fn the_face_index_splits_into_the_face_and_the_named_instance() {
    assert_eq!(face_and_instance((3 << 16) | 2), (2, Some(2)));
    assert_eq!(face_and_instance(0), (0, None));
}
