// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::web_font::decompress_to_sfnt;

#[test]
fn a_woff2_face_loads_as_an_sfnt_that_has_the_weight_axis() -> Result<(), TestError> {
    let woff2 = web_font("dm-sans-latin-wght-normal.woff2")?;
    let sfnt = decompress_to_sfnt(Arc::new(woff2.clone()));
    assert_eq!(
        sfnt.as_ref().map(|sfnt| (**sfnt).as_ref().get(..4)),
        Ok(Some([0, 1, 0, 0].as_slice()))
    );
    let face = FontFace::new(woff2, 0)?;
    let fonts = FontSet::new(
        BTreeMap::from([("web".to_owned(), vec![face])]),
        SystemFonts::default(),
    );
    assert_eq!(
        instance_weight(&fonts, "web", FaceWeight::BOLD),
        Some(FaceWeight::BOLD)
    );
    Ok(())
}

#[test]
fn a_woff_face_loads_as_the_sfnt_it_wraps() -> Result<(), TestError> {
    let sfnt = std::fs::read(&font_paths(VARIABLE_FONT)?[0])?;
    let decompressed = decompress_to_sfnt(Arc::new(woff_of(&sfnt)?));
    assert_eq!(
        decompressed
            .as_ref()
            .map(|decompressed| (**decompressed).as_ref().get(..6)),
        Ok(sfnt.get(..6))
    );
    Ok(())
}

#[test]
fn two_variable_instances_from_one_woff_file_share_one_decompressed_blob() -> Result<(), TestError>
{
    let sfnt = std::fs::read(
        font_paths(VARIABLE_FONT)?
            .first()
            .ok_or(TestError::Missing("variable font path"))?,
    )?;
    let woff_path = std::env::temp_dir().join(format!(
        "lavashell-draw-fonts-web-{}.woff",
        std::process::id()
    ));
    let temp = TempFontFile(woff_path.clone());
    std::fs::write(&temp.0, woff_of(&sfnt)?)?;
    let at_weight = |value: f32| FaceFile {
        settings: vec![AxisSetting {
            axis: AxisTag::WEIGHT,
            value,
        }],
        ..FaceFile::new(woff_path.clone(), 0)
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
    std::fs::remove_file(&temp.0)?;
    let bold = fonts
        .family("bold")
        .and_then(|family| family.instance(FaceStyle::default()))
        .ok_or(TestError::Missing("bold instance"))?;
    assert_ne!(regular.id(), bold.id());
    assert!(std::ptr::eq(blob_pointer(&regular)?, blob_pointer(&bold)?));
    Ok(())
}

#[test]
fn two_variable_instances_from_one_in_memory_woff_share_one_decompressed_blob()
-> Result<(), TestError> {
    let sfnt = std::fs::read(
        font_paths(VARIABLE_FONT)?
            .first()
            .ok_or(TestError::Missing("variable font path"))?,
    )?;
    let woff = FaceBytes::new(woff_of(&sfnt)?);
    let at_weight = |value: f32| FaceFile {
        settings: vec![AxisSetting {
            axis: AxisTag::WEIGHT,
            value,
        }],
        ..FaceFile::in_memory(woff.clone(), 0)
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
fn a_truncated_woff2_face_does_not_decompress() -> Result<(), TestError> {
    let mut woff2 = web_font("dm-sans-latin-wght-normal.woff2")?;
    woff2.truncate(woff2.len() / 2);
    let failure = FontFace::new(woff2, 0).err();
    assert!(matches!(
        failure,
        Some(FontError::DecompressWebFont {
            format: WebFontFormat::Woff2
        })
    ));
    assert_eq!(
        failure.map(|failure| failure.to_string()).as_deref(),
        Some("the WOFF2 data does not decompress to a font")
    );
    Ok(())
}
