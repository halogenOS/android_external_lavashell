// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::set::ChainedFamily;
use lavashell_store::Store;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const VARIABLE_FONT: &str = "LAVASHELL_TEST_FONT";
const STATIC_FONTS: &str = "LAVASHELL_TEST_STATIC_FONTS";
const WEB_FONT_PACKAGES: &str = "LAVASHELL_EXAMPLE_NODE_MODULES";
const NO_FONT_MAPS: char = '\u{10FFFD}';
const WOFF_HEADER: usize = 44;
const WOFF_TABLE_ENTRY: usize = 20;
const SFNT_HEADER: usize = 12;
const SFNT_TABLE_RECORD: usize = 16;
const TTC_HEADER: usize = 12;

#[derive(Debug, thiserror::Error)]
enum TestError {
    #[error("the development shell does not set {0}")]
    UnsetVariable(&'static str),
    #[error("the test font is not an sfnt font")]
    NotAnSfnt,
    #[error("the test does not produce {0}")]
    Missing(&'static str),
    #[error(transparent)]
    Font(#[from] FontError),
    #[error(transparent)]
    Read(#[from] std::io::Error),
    #[error(transparent)]
    Number(#[from] std::num::TryFromIntError),
}

#[derive(Default)]
struct ListedFaces {
    families: BTreeMap<&'static str, Vec<FamilyFaces>>,
    covering: Vec<FaceFile>,
    fallback_queries: AtomicUsize,
}

struct FailingSource;

impl FontSource for ListedFaces {
    fn family_faces(&self, family: &str) -> Result<Vec<FamilyFaces>, QueryFailure> {
        Ok(self.families.get(family).cloned().unwrap_or_default())
    }

    fn fallback_faces(&self, _: char, _: Option<&str>) -> Result<Vec<FaceFile>, QueryFailure> {
        let _queries_before = self.fallback_queries.fetch_add(1, Ordering::Relaxed);
        Ok(self.covering.clone())
    }
}

impl FontSource for FailingSource {
    fn family_faces(&self, _: &str) -> Result<Vec<FamilyFaces>, QueryFailure> {
        Err(QueryFailure::Unavailable)
    }

    fn fallback_faces(&self, _: char, _: Option<&str>) -> Result<Vec<FaceFile>, QueryFailure> {
        Err(QueryFailure::Unavailable)
    }
}

fn font_paths(variable: &'static str) -> Result<Vec<PathBuf>, TestError> {
    let paths = std::env::var_os(variable).ok_or(TestError::UnsetVariable(variable))?;
    Ok(std::env::split_paths(&paths).collect())
}

fn face_files(variable: &'static str) -> Result<Vec<FaceFile>, TestError> {
    Ok((font_paths(variable)?.into_iter())
        .map(|path| FaceFile::new(path, 0))
        .collect())
}

fn listed(files: Vec<FaceFile>) -> FamilyFaces {
    FamilyFaces {
        files,
        ..FamilyFaces::default()
    }
}

fn read_faces(variable: &'static str) -> Result<Vec<FontFace>, TestError> {
    (font_paths(variable)?.into_iter())
        .map(|path| Ok(FontFace::new(std::fs::read(path)?, 0)?))
        .collect()
}

fn registered(name: &str, variable: &'static str) -> Result<FontSet, TestError> {
    let families = BTreeMap::from([(name.to_owned(), read_faces(variable)?)]);
    Ok(FontSet::new(families, SystemFonts::default()))
}

fn system_fonts(source: impl FontSource + 'static) -> SystemFonts {
    let mut store = Store::default();
    add_source(&mut store, Arc::new(source));
    SystemFonts::registered_in(&store)
}

fn weighing(weight: FaceWeight) -> FaceStyle {
    FaceStyle {
        weight,
        ..FaceStyle::default()
    }
}

fn drawn_weight(instance: &FontInstance) -> FaceWeight {
    let variations = (instance.location().iter()).map(|setting| {
        skrifa::font::Variation::new(skrifa::Tag::new(&setting.axis.0), setting.value)
    });
    FaceWeight::new(
        skrifa::font::attribute::Attributes::from_variations(&instance.font(), variations)
            .weight
            .value(),
    )
}

fn instance_weight(fonts: &FontSet, family: &str, weight: FaceWeight) -> Option<FaceWeight> {
    let found = fonts.family(family)?;
    found.instance(weighing(weight)).as_ref().map(drawn_weight)
}

fn web_font(file: &str) -> Result<Vec<u8>, TestError> {
    let packages =
        std::env::var_os(WEB_FONT_PACKAGES).ok_or(TestError::UnsetVariable(WEB_FONT_PACKAGES))?;
    Ok(std::fs::read(
        PathBuf::from(packages)
            .join("@fontsource-variable/dm-sans/files")
            .join(file),
    )?)
}

fn be32(value: usize) -> Result<[u8; 4], TestError> {
    Ok(u32::try_from(value)?.to_be_bytes())
}

fn woff_of(sfnt: &[u8]) -> Result<Vec<u8>, TestError> {
    let font = skrifa::FontRef::new(sfnt).map_err(|_not_an_sfnt| TestError::NotAnSfnt)?;
    let records = font.table_directory().table_records();
    let mut entries = Vec::new();
    let mut tables = Vec::new();
    for record in records {
        let start = usize::try_from(record.offset())?;
        let table = sfnt
            .get(start..start + usize::try_from(record.length())?)
            .ok_or(TestError::NotAnSfnt)?;
        let offset = WOFF_HEADER + WOFF_TABLE_ENTRY * records.len() + tables.len();
        entries.extend(record.tag().to_be_bytes());
        entries.extend(be32(offset)?);
        entries.extend(be32(table.len())?);
        entries.extend(be32(table.len())?);
        entries.extend(record.checksum().to_be_bytes());
        tables.extend(table);
        tables.resize(tables.len().next_multiple_of(4), 0);
    }
    let sfnt_size = SFNT_HEADER + SFNT_TABLE_RECORD * records.len() + tables.len();
    let mut woff = b"wOFF".to_vec();
    woff.extend(sfnt.get(..4).ok_or(TestError::NotAnSfnt)?);
    woff.extend(be32(WOFF_HEADER + entries.len() + tables.len())?);
    woff.extend(u16::try_from(records.len())?.to_be_bytes());
    woff.extend([0, 0]);
    woff.extend(be32(sfnt_size)?);
    woff.extend([0, 1, 0, 0]);
    woff.extend([0; 20]);
    woff.extend(entries);
    woff.extend(tables);
    Ok(woff)
}

#[test]
fn a_family_instances_a_variable_face_at_the_requested_weight() -> Result<(), TestError> {
    let fonts = registered("probe", VARIABLE_FONT)?;
    let family = fonts.family("probe");
    let instance = family.and_then(|family| family.instance(weighing(FaceWeight::new(550.0))));
    assert_eq!(
        instance.as_ref().map(drawn_weight),
        Some(FaceWeight::new(550.0))
    );
    let location = instance.as_ref().map(FontInstance::location);
    assert!(
        location.is_some_and(|location| location.contains(&AxisSetting {
            axis: AxisTag::WEIGHT,
            value: 550.0
        }))
    );
    Ok(())
}

#[test]
fn the_font_of_an_instance_draws_at_the_location_of_the_instance() -> Result<(), TestError> {
    let fonts = registered("probe", VARIABLE_FONT)?;
    let family = fonts.family("probe");
    let advance = |weight| {
        let font = (family.as_ref())
            .and_then(|family| family.instance(weighing(FaceWeight::new(weight))))
            .map(|instance| instance.font())?;
        let glyph = font.charmap().map_unicode('W')?;
        Some(font.glyph_metrics().h_advance(glyph))
    };
    let (regular, heavy) = (advance(400.0), advance(800.0));
    assert!(regular.is_some() && heavy.is_some());
    assert!(regular < heavy, "{regular:?} {heavy:?}");
    Ok(())
}

#[test]
fn an_instance_at_the_default_weight_of_a_variable_face_leaves_the_weight_axis_unset()
-> Result<(), TestError> {
    let data = std::fs::read(
        font_paths(VARIABLE_FONT)?
            .first()
            .ok_or(TestError::Missing("variable font path"))?,
    )?;
    let font = skrifa::FontRef::new(&data).map_err(|_not_an_sfnt| TestError::NotAnSfnt)?;
    let default_weight = (skrifa::MetadataProvider::axes(&font)
        .get_by_tag(skrifa::Tag::new(&AxisTag::WEIGHT.0)))
    .map(|axis| axis.default_value())
    .ok_or(TestError::Missing("weight axis"))?;
    let fonts = registered("probe", VARIABLE_FONT)?;
    let family = fonts.family("probe");
    let instance =
        family.and_then(|family| family.instance(weighing(FaceWeight::new(default_weight))));
    assert_eq!(
        instance.as_ref().map(drawn_weight),
        Some(FaceWeight::new(default_weight))
    );
    assert!(
        (instance.iter().flat_map(FontInstance::location))
            .all(|setting| setting.axis != AxisTag::WEIGHT)
    );
    Ok(())
}

#[test]
fn static_faces_match_the_closest_weight() -> Result<(), TestError> {
    let fonts = registered("probe", STATIC_FONTS)?;
    let weight = |wanted| instance_weight(&fonts, "probe", wanted);
    assert_eq!(weight(FaceWeight::MEDIUM), Some(FaceWeight::NORMAL));
    assert_eq!(weight(FaceWeight::new(600.0)), Some(FaceWeight::BOLD));
    assert_eq!(weight(FaceWeight::new(300.0)), Some(FaceWeight::NORMAL));
    let family = fonts.family("probe");
    assert!(
        (family.and_then(|family| family.instance(FaceStyle::default())))
            .is_some_and(|face| face.location().is_empty())
    );
    Ok(())
}

#[test]
fn a_face_keeps_the_axis_settings_its_file_lists() -> Result<(), TestError> {
    let bold = AxisSetting {
        axis: AxisTag::WEIGHT,
        value: 700.0,
    };
    let files = (face_files(VARIABLE_FONT)?.into_iter())
        .map(|file| FaceFile {
            settings: vec![bold],
            ..file
        })
        .collect();
    let source = ListedFaces {
        families: BTreeMap::from([("probe", vec![listed(files)])]),
        ..ListedFaces::default()
    };
    let fonts = FontSet::new(BTreeMap::new(), system_fonts(source));
    let family = fonts.family("probe");
    let instance = family.and_then(|family| family.instance(FaceStyle::default()));
    assert_eq!(instance.as_ref().map(drawn_weight), Some(FaceWeight::BOLD));
    let weights: Vec<_> = (instance.iter().flat_map(FontInstance::location))
        .filter(|setting| setting.axis == AxisTag::WEIGHT)
        .collect();
    assert_eq!(weights, [&bold]);
    Ok(())
}

#[test]
fn a_face_its_file_lists_as_italic_answers_italic_requests_and_not_upright_ones()
-> Result<(), TestError> {
    let files = (face_files(VARIABLE_FONT)?.into_iter())
        .flat_map(|file| {
            [Slope::Italic, Slope::Upright].map(|slope| FaceFile {
                slope: Some(slope),
                ..file.clone()
            })
        })
        .collect();
    let source = ListedFaces {
        families: BTreeMap::from([("probe", vec![listed(files)])]),
        ..ListedFaces::default()
    };
    let fonts = FontSet::new(BTreeMap::new(), system_fonts(source));
    let family = fonts.family("probe");
    let answer_for = |slope| {
        (family.as_ref())
            .and_then(|family| {
                family.instance(FaceStyle {
                    slope,
                    ..FaceStyle::default()
                })
            })
            .map(|instance| instance.id())
    };
    assert_eq!(answer_for(Slope::Italic), Some(FaceId::system(0)));
    assert_eq!(answer_for(Slope::Upright), Some(FaceId::system(1)));
    Ok(())
}

fn at_weight(file: &FaceFile, weight: f32) -> FaceFile {
    FaceFile {
        settings: vec![AxisSetting {
            axis: AxisTag::WEIGHT,
            value: weight,
        }],
        ..file.clone()
    }
}

fn listed_family(faces: FamilyFaces) -> FontSet {
    let source = ListedFaces {
        families: BTreeMap::from([("probe", vec![faces])]),
        ..ListedFaces::default()
    };
    FontSet::new(BTreeMap::new(), system_fonts(source))
}

fn weights(values: &[f32]) -> Vec<std::ops::RangeInclusive<FaceWeight>> {
    (values.iter())
        .map(|&value| FaceWeight::new(value)..=FaceWeight::new(value))
        .collect()
}

#[test]
fn a_variable_face_listed_beside_its_named_weights_shows_every_weight_its_axis_covers()
-> Result<(), TestError> {
    let named_without_the_default = [100.0, 200.0, 300.0, 500.0, 600.0, 700.0, 800.0, 900.0];
    let master = face_files(VARIABLE_FONT)?
        .into_iter()
        .next()
        .ok_or(TestError::UnsetVariable(VARIABLE_FONT))?;
    let files = std::iter::once(master.clone())
        .chain(named_without_the_default.map(|weight| at_weight(&master, weight)))
        .collect();
    let fonts = listed_family(listed(files));
    let family = fonts.family("probe");
    let shown = family
        .as_ref()
        .map(|family| family.face_weights(Slope::Upright));
    let mut expected = vec![FaceWeight::new(100.0)..=FaceWeight::new(900.0)];
    expected.extend(weights(&named_without_the_default));
    assert_eq!(shown, Some(expected));
    for wanted in [FaceWeight::NORMAL, FaceWeight::new(560.0)] {
        let instance = (family.as_ref()).and_then(|family| family.instance(weighing(wanted)));
        assert_eq!(
            instance
                .as_ref()
                .map(|instance| (instance.id(), drawn_weight(instance))),
            Some((FaceId::system(0), wanted))
        );
    }
    let at_560 = (family.as_ref())
        .and_then(|family| family.instance(weighing(FaceWeight::new(560.0))))
        .map(|instance| instance.location().to_vec());
    assert!(
        at_560.is_some_and(|location| location.contains(&AxisSetting {
            axis: AxisTag::WEIGHT,
            value: 560.0
        }))
    );
    Ok(())
}

#[test]
fn the_weights_a_family_shows_for_a_slope_come_from_the_faces_matched_for_that_slope()
-> Result<(), TestError> {
    let files = face_files(VARIABLE_FONT)?;
    let italic_bold = files.iter().map(|file| FaceFile {
        slope: Some(Slope::Italic),
        ..at_weight(file, FaceWeight::BOLD.value())
    });
    let upright = files.iter().map(|file| FaceFile {
        slope: Some(Slope::Upright),
        ..file.clone()
    });
    let fonts = listed_family(listed(italic_bold.chain(upright).collect()));
    let family = fonts.family("probe");
    let shown = |slope| family.as_ref().map(|family| family.face_weights(slope));
    assert_eq!(
        shown(Slope::Upright),
        Some(vec![FaceWeight::new(100.0)..=FaceWeight::new(900.0)])
    );
    assert_eq!(shown(Slope::Italic), Some(weights(&[700.0])));
    assert_eq!(shown(Slope::Oblique), Some(weights(&[700.0])));
    Ok(())
}

#[test]
fn a_family_held_at_one_weight_shows_only_that_weight() -> Result<(), TestError> {
    let fonts = listed_family(FamilyFaces {
        weight: Some(FaceWeight::BOLD),
        ..listed(face_files(VARIABLE_FONT)?)
    });
    let family = fonts.family("probe");
    assert_eq!(
        family.map(|family| family.face_weights(Slope::Upright)),
        Some(weights(&[700.0]))
    );
    Ok(())
}

#[test]
fn fallback_draws_the_named_families_in_order_then_the_default_family() -> Result<(), TestError> {
    let source = ListedFaces {
        families: BTreeMap::from([(
            GenericFamily::SansSerif.name(),
            vec![listed(face_files(VARIABLE_FONT)?)],
        )]),
        ..ListedFaces::default()
    };
    let registered = BTreeMap::from([("probe".to_owned(), read_faces(STATIC_FONTS)?)]);
    let fonts = FontSet::new(registered, system_fonts(source));
    let fallback = fonts.fallback(&["missing", "probe"], weighing(FaceWeight::new(600.0)));
    let weights: Vec<_> = fallback.iter().map(drawn_weight).collect();
    assert_eq!(weights, [FaceWeight::BOLD]);
    assert!(matches!(
        fonts.fallback_chain(&["missing", "probe"]).as_slice(),
        [ChainedFamily::Registered(_), ChainedFamily::Listed(_)]
    ));
    assert_eq!(fonts.family("missing").map(|_| ()), None);
    let fallback = fonts.fallback(&["sans-serif", "probe"], weighing(FaceWeight::BOLD));
    let bold = AxisSetting {
        axis: AxisTag::WEIGHT,
        value: FaceWeight::BOLD.value(),
    };
    assert!((fallback.first()).is_some_and(|first| first.location().contains(&bold)));
    Ok(())
}

#[test]
fn a_family_two_names_bind_is_chained_once() -> Result<(), TestError> {
    let source = ListedFaces {
        families: BTreeMap::from([
            ("first", vec![listed(face_files(VARIABLE_FONT)?)]),
            ("second", vec![listed(face_files(VARIABLE_FONT)?)]),
        ]),
        ..ListedFaces::default()
    };
    let fonts = FontSet::new(BTreeMap::new(), system_fonts(source));
    assert_eq!(fonts.fallback_chain(&["first", "second"]).len(), 1);
    Ok(())
}

#[test]
fn fallback_chains_strong_families_then_weak_ones_each_by_place_then_the_default_family()
-> Result<(), TestError> {
    let tiers = [
        (
            "strong before",
            100.0,
            BindingStrength::Strong,
            BindingPlace::BeforeEveryList,
        ),
        (
            "strong in",
            200.0,
            BindingStrength::Strong,
            BindingPlace::InList,
        ),
        (
            "strong after",
            300.0,
            BindingStrength::Strong,
            BindingPlace::AfterList,
        ),
        (
            "strong at end",
            400.0,
            BindingStrength::Strong,
            BindingPlace::AtEndOfEveryList,
        ),
        (
            "weak before",
            500.0,
            BindingStrength::Weak,
            BindingPlace::BeforeEveryList,
        ),
        (
            "weak in",
            600.0,
            BindingStrength::Weak,
            BindingPlace::InList,
        ),
        (
            "weak after",
            700.0,
            BindingStrength::Weak,
            BindingPlace::AfterList,
        ),
        (
            "weak at end",
            800.0,
            BindingStrength::Weak,
            BindingPlace::AtEndOfEveryList,
        ),
    ];
    let families = (tiers.iter())
        .map(|&(name, weight, strength, place)| {
            let files = (face_files(VARIABLE_FONT)?.into_iter())
                .map(|file| FaceFile {
                    settings: vec![AxisSetting {
                        axis: AxisTag::WEIGHT,
                        value: weight,
                    }],
                    ..file
                })
                .collect();
            let faces = FamilyFaces {
                binding: FamilyBinding { strength, place },
                ..listed(files)
            };
            Ok((name, vec![faces]))
        })
        .collect::<Result<_, TestError>>()?;
    let source = ListedFaces {
        families,
        ..ListedFaces::default()
    };
    let registered = BTreeMap::from([(
        GenericFamily::SansSerif.name().to_owned(),
        read_faces(STATIC_FONTS)?,
    )]);
    let fonts = FontSet::new(registered, system_fonts(source));
    let requested: Vec<_> = tiers.iter().rev().map(|&(name, ..)| name).collect();
    let chain = fonts.fallback_chain(&requested);
    let bindings: Vec<_> = chain.iter().map(ChainedFamily::binding).collect();
    let tier_bindings =
        (tiers.iter()).map(|&(_, _, strength, place)| FamilyBinding { strength, place });
    let expected: Vec<_> = tier_bindings.chain([FamilyBinding::default()]).collect();
    assert_eq!(bindings, expected);
    Ok(())
}

#[test]
fn a_character_the_first_family_maps_reads_no_family_behind_it() -> Result<(), TestError> {
    let missing = |file: &str| {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(file);
        listed(vec![FaceFile::new(path, 0)])
    };
    let weakly_bound = FamilyFaces {
        binding: FamilyBinding {
            strength: BindingStrength::Weak,
            place: BindingPlace::InList,
        },
        ..missing("missing-weakly-bound.ttf")
    };
    let source = ListedFaces {
        families: BTreeMap::from([
            (
                "bound",
                vec![listed(face_files(VARIABLE_FONT)?), weakly_bound],
            ),
            (
                GenericFamily::SansSerif.name(),
                vec![missing("missing-default.ttf")],
            ),
        ]),
        ..ListedFaces::default()
    };
    let fonts = FontSet::new(BTreeMap::new(), system_fonts(source));
    let mut seen = fonts.failure_cursor();
    let mapped = fonts.face_for('a', &["bound"], FaceStyle::default());
    assert!(mapped.is_some());
    assert_eq!(fonts.failures_since(&mut seen).len(), 0);
    let unmapped = fonts.face_for(NO_FONT_MAPS, &["bound"], FaceStyle::default());
    assert!(unmapped.is_none());
    assert_eq!(fonts.failures_since(&mut seen).len(), 2);
    Ok(())
}

#[test]
fn a_failing_source_returns_its_failure_once_and_the_registered_family() -> Result<(), TestError> {
    let registered = BTreeMap::from([("probe".to_owned(), read_faces(STATIC_FONTS)?)]);
    let fonts = FontSet::new(registered, system_fonts(FailingSource));
    let mut seen = fonts.failure_cursor();
    let fallback = fonts.fallback(&["missing", "probe"], FaceStyle::default());
    assert_eq!(fallback.len(), 1);
    assert!(matches!(
        fonts.failures_since(&mut seen).as_slice(),
        [
            FontSourceError::ListFamilyFaces { family: missing, cause: QueryFailure::Unavailable },
            FontSourceError::ListFamilyFaces { family: default, .. },
        ] if missing == "missing" && default == "sans-serif"
    ));
    let again = fonts.fallback(&["missing", "probe"], FaceStyle::default());
    assert_eq!((again.len(), fonts.failures_since(&mut seen).len()), (1, 0));
    Ok(())
}

#[test]
fn a_character_no_listed_family_maps_comes_from_the_faces_a_source_lists_for_it()
-> Result<(), TestError> {
    let source = Arc::new(ListedFaces {
        covering: face_files(VARIABLE_FONT)?,
        ..ListedFaces::default()
    });
    let mut store = Store::default();
    let cloned = Arc::clone(&source);
    let registered: Arc<dyn FontSource> = cloned;
    add_source(&mut store, registered);
    let fonts = FontSet::new(BTreeMap::new(), SystemFonts::registered_in(&store));
    let style = weighing(FaceWeight::BOLD);
    let covering = fonts.face_for('a', &["missing"], style);
    assert_eq!(covering.as_ref().map(drawn_weight), Some(FaceWeight::BOLD));
    assert!(fonts.face_for('a', &["missing"], style).is_some());
    assert!(fonts.face_for(NO_FONT_MAPS, &["missing"], style).is_none());
    assert!(fonts.face_for(NO_FONT_MAPS, &["missing"], style).is_none());
    assert_eq!(source.fallback_queries.load(Ordering::Relaxed), 2);
    Ok(())
}

#[test]
fn a_listed_family_that_maps_the_character_answers_before_the_sources() -> Result<(), TestError> {
    let fonts = registered("probe", STATIC_FONTS)?;
    let listed = fonts.face_for('a', &["probe"], FaceStyle::default());
    let probe = fonts.family("probe");
    let first = probe.and_then(|family| family.instance(FaceStyle::default()));
    assert_eq!(listed.map(|face| face.id()), first.map(|face| face.id()));
    Ok(())
}

#[test]
fn a_registered_face_and_the_system_face_read_from_its_file_have_different_ids()
-> Result<(), TestError> {
    let files = face_files(STATIC_FONTS)?;
    let source = ListedFaces {
        families: BTreeMap::from([("listed", vec![listed(files)])]),
        ..ListedFaces::default()
    };
    let registered = BTreeMap::from([("probe".to_owned(), read_faces(STATIC_FONTS)?)]);
    let fonts = FontSet::new(registered, system_fonts(source));
    let first_id = |family: &str| {
        (fonts.family(family))
            .and_then(|family| family.instance(FaceStyle::default()))
            .map(|instance| instance.id())
    };
    let (probe, listed) = (first_id("probe"), first_id("listed"));
    assert!(probe.is_some() && listed.is_some());
    assert_ne!(probe, listed);
    assert_eq!(first_id("listed"), listed);
    Ok(())
}

#[test]
fn a_family_no_source_lists_is_absent_and_a_face_file_that_is_no_font_is_reported() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let source = ListedFaces {
        families: BTreeMap::from([("manifest", vec![listed(vec![FaceFile::new(manifest, 0)])])]),
        ..ListedFaces::default()
    };
    let fonts = FontSet::new(BTreeMap::new(), system_fonts(source));
    let mut seen = fonts.failure_cursor();
    assert!(fonts.family("absent").is_none());
    assert!(fonts.family("manifest").is_none());
    assert!(matches!(
        fonts.failures_since(&mut seen).as_slice(),
        [FontSourceError::ReadSystemFace {
            source: FontError::DecodeFaceFile { .. }
        }]
    ));
    assert!(matches!(
        FontFace::new(b"no font".to_vec(), 0),
        Err(FontError::DecodeFace { index: 0 })
    ));
}

#[test]
fn generic_families_read_back_from_their_names() {
    assert_eq!(
        "sans-serif".parse::<GenericFamily>(),
        Ok(GenericFamily::SansSerif)
    );
    assert_eq!(
        "Sans Serif".parse::<GenericFamily>(),
        Err(UnknownGenericFamily)
    );
}

#[test]
fn a_face_listed_in_memory_loads_and_equal_bytes_listed_twice_share_one_id() -> Result<(), TestError>
{
    let bytes = std::fs::read(&font_paths(VARIABLE_FONT)?[0])?;
    let in_memory = || {
        listed(vec![FaceFile::in_memory(
            FaceBytes::new(bytes.as_slice()),
            0,
        )])
    };
    let source = ListedFaces {
        families: BTreeMap::from([
            ("first", vec![in_memory()]),
            ("second", vec![in_memory()]),
            ("file", vec![listed(face_files(VARIABLE_FONT)?)]),
        ]),
        ..ListedFaces::default()
    };
    let fonts = FontSet::new(BTreeMap::new(), system_fonts(source));
    let first_id = |family: &str| {
        (fonts.family(family))
            .and_then(|family| family.instance(FaceStyle::default()))
            .map(|instance| instance.id())
    };
    let (first, second, file) = (first_id("first"), first_id("second"), first_id("file"));
    assert!(first.is_some() && file.is_some());
    assert_eq!(first, second);
    assert_ne!(first, file);
    Ok(())
}

#[test]
fn a_face_that_is_no_font_is_reported_as_the_font_file_or_the_font_in_memory_it_lies_in() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let no_font = FaceFile::in_memory(FaceBytes::new(b"no font".as_slice()), 0);
    let source = ListedFaces {
        families: BTreeMap::from([
            ("no font", vec![listed(vec![no_font])]),
            (
                "manifest",
                vec![listed(vec![FaceFile::new(manifest.clone(), 0)])],
            ),
        ]),
        ..ListedFaces::default()
    };
    let fonts = FontSet::new(BTreeMap::new(), system_fonts(source));
    let mut seen = fonts.failure_cursor();
    let mut reported = |family: &str| -> Vec<String> {
        assert!(fonts.family(family).is_none());
        (fonts.failures_since(&mut seen).iter())
            .map(|failure| match failure {
                FontSourceError::ReadSystemFace { source } => source.to_string(),
                other => other.to_string(),
            })
            .collect()
    };
    assert_eq!(
        reported("no font"),
        ["the font of 7 bytes in memory (face 0) does not contain a font face"]
    );
    assert_eq!(
        reported("manifest"),
        [format!(
            "the font file {} (face 0) does not contain a font face",
            manifest.display()
        )]
    );
}

fn blob_pointer(instance: &FontInstance) -> Result<*const u8, TestError> {
    match instance.font().source() {
        skrifa::font::Source::Blob(blob) => Ok(blob.as_ref().as_ptr()),
        skrifa::font::Source::TableFunction(_) => Err(TestError::Missing("blob-backed font")),
    }
}

fn two_face_ttc_of(sfnt: &[u8]) -> Result<Vec<u8>, TestError> {
    let face_count: usize = 2;
    let header_len = TTC_HEADER + face_count * size_of::<u32>();
    let font = skrifa::FontRef::new(sfnt)
        .ok()
        .ok_or(TestError::NotAnSfnt)?;
    let num_tables = usize::from(font.table_directory().num_tables());
    let mut shifted = sfnt.to_vec();
    for table in 0..num_tables {
        let offset_at = SFNT_HEADER + table * SFNT_TABLE_RECORD + 8;
        let bytes: [u8; 4] = shifted
            .get(offset_at..offset_at + 4)
            .ok_or(TestError::NotAnSfnt)?
            .try_into()
            .ok()
            .ok_or(TestError::NotAnSfnt)?;
        let adjusted = u32::from_be_bytes(bytes)
            .checked_add(u32::try_from(header_len)?)
            .ok_or(TestError::NotAnSfnt)?;
        if let Some(slot) = shifted.get_mut(offset_at..offset_at + 4) {
            slot.copy_from_slice(&adjusted.to_be_bytes());
        }
    }
    let mut ttc = Vec::with_capacity(header_len + shifted.len());
    ttc.extend(b"ttcf");
    ttc.extend([0, 1, 0, 0]);
    ttc.extend(be32(face_count)?);
    ttc.extend(std::iter::repeat_n(be32(header_len)?, face_count).flatten());
    ttc.extend(shifted);
    Ok(ttc)
}

struct TempFontFile(PathBuf);

impl Drop for TempFontFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!(
                "cannot remove temporary font file {}: {error}",
                self.0.display()
            );
        }
    }
}

#[test]
fn two_variable_instances_from_one_file_path_share_one_blob() -> Result<(), TestError> {
    let path = font_paths(VARIABLE_FONT)?
        .into_iter()
        .next()
        .ok_or(TestError::Missing("variable font path"))?;
    let at_weight = |value: f32| FaceFile {
        settings: vec![AxisSetting {
            axis: AxisTag::WEIGHT,
            value,
        }],
        ..FaceFile::new(path.clone(), 0)
    };
    let source = ListedFaces {
        families: BTreeMap::from([
            ("regular", vec![listed(vec![at_weight(400.0)])]),
            ("bold", vec![listed(vec![at_weight(700.0)])]),
        ]),
        ..ListedFaces::default()
    };
    let fonts = FontSet::new(BTreeMap::new(), system_fonts(source));
    let regular = fonts
        .family("regular")
        .and_then(|family| family.instance(FaceStyle::default()))
        .ok_or(TestError::Missing("regular instance"))?;
    let bold = fonts
        .family("bold")
        .and_then(|family| family.instance(FaceStyle::default()))
        .ok_or(TestError::Missing("bold instance"))?;
    assert_ne!(regular.id(), bold.id());
    assert!(std::ptr::eq(blob_pointer(&regular)?, blob_pointer(&bold)?));
    Ok(())
}

#[test]
fn two_collection_indices_from_one_ttc_file_share_one_blob() -> Result<(), TestError> {
    let sfnt = std::fs::read(
        font_paths(VARIABLE_FONT)?
            .first()
            .ok_or(TestError::Missing("variable font path"))?,
    )?;
    let ttc_path = std::env::temp_dir().join(format!(
        "lavashell-draw-fonts-collection-{}.ttc",
        std::process::id()
    ));
    let temp = TempFontFile(ttc_path.clone());
    std::fs::write(&temp.0, two_face_ttc_of(&sfnt)?)?;
    let source = ListedFaces {
        families: BTreeMap::from([
            (
                "first",
                vec![listed(vec![FaceFile::new(ttc_path.clone(), 0)])],
            ),
            ("second", vec![listed(vec![FaceFile::new(ttc_path, 1)])]),
        ]),
        ..ListedFaces::default()
    };
    let fonts = FontSet::new(BTreeMap::new(), system_fonts(source));
    let first = fonts
        .family("first")
        .and_then(|family| family.instance(FaceStyle::default()))
        .ok_or(TestError::Missing("first collection instance"))?;
    let second = fonts
        .family("second")
        .and_then(|family| family.instance(FaceStyle::default()))
        .ok_or(TestError::Missing("second collection instance"))?;
    assert_ne!(first.id(), second.id());
    assert!(std::ptr::eq(blob_pointer(&first)?, blob_pointer(&second)?));
    Ok(())
}

#[test]
fn concurrent_fallback_failures_for_one_face_file_record_once_without_dropping()
-> Result<(), TestError> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let source = ListedFaces {
        covering: vec![FaceFile::new(manifest, 0)],
        ..ListedFaces::default()
    };
    let fonts = Arc::new(FontSet::new(BTreeMap::new(), system_fonts(source)));
    let barrier = Arc::new(std::sync::Barrier::new(4));
    let handles: Vec<_> = ['a', 'a', 'b', 'c']
        .into_iter()
        .map(|character| {
            let fonts = Arc::clone(&fonts);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let _arrived = barrier.wait();
                assert!(
                    fonts
                        .face_for(character, &["missing"], FaceStyle::default())
                        .is_none()
                );
                let mut seen = fonts.failure_cursor();
                assert_eq!(fonts.failures_since(&mut seen).len(), 1);
            })
        })
        .collect();
    for handle in handles {
        handle
            .join()
            .ok()
            .ok_or(TestError::Missing("worker thread result"))?;
    }
    let mut seen = fonts.failure_cursor();
    assert!(matches!(
        fonts.failures_since(&mut seen).as_slice(),
        [FontSourceError::ReadSystemFace {
            source: FontError::DecodeFaceFile { .. }
        }]
    ));
    Ok(())
}

#[test]
fn concurrent_loads_of_different_instances_from_one_file_share_one_blob() -> Result<(), TestError> {
    let path = font_paths(VARIABLE_FONT)?
        .into_iter()
        .next()
        .ok_or(TestError::Missing("variable font path"))?;
    let at_weight = |value: f32| FaceFile {
        settings: vec![AxisSetting {
            axis: AxisTag::WEIGHT,
            value,
        }],
        ..FaceFile::new(path.clone(), 0)
    };
    let source = ListedFaces {
        families: BTreeMap::from([
            ("light", vec![listed(vec![at_weight(300.0)])]),
            ("regular", vec![listed(vec![at_weight(400.0)])]),
            ("medium", vec![listed(vec![at_weight(500.0)])]),
            ("bold", vec![listed(vec![at_weight(700.0)])]),
        ]),
        ..ListedFaces::default()
    };
    let fonts = Arc::new(FontSet::new(BTreeMap::new(), system_fonts(source)));
    let barrier = Arc::new(std::sync::Barrier::new(4));
    let handles: Vec<_> = ["light", "regular", "medium", "bold"]
        .into_iter()
        .map(|family| {
            let fonts = Arc::clone(&fonts);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let _arrived = barrier.wait();
                let instance = fonts
                    .family(family)
                    .and_then(|loaded| loaded.instance(FaceStyle::default()))
                    .ok_or(TestError::Missing("concurrent instance"))?;
                Ok::<_, TestError>(instance)
            })
        })
        .collect();
    let mut instances = Vec::with_capacity(handles.len());
    for handle in handles {
        let instance = handle
            .join()
            .ok()
            .ok_or(TestError::Missing("worker thread result"))??;
        instances.push(instance);
    }
    let first_pointer = blob_pointer(&instances[0])?;
    for instance in &instances[1..] {
        assert!(std::ptr::eq(first_pointer, blob_pointer(instance)?));
    }
    Ok(())
}

mod file_reader;

#[cfg_attr(feature = "web-fonts", path = "tests/web_fonts.rs")]
#[cfg_attr(not(feature = "web-fonts"), path = "tests/without_web_fonts.rs")]
mod web_fonts;
