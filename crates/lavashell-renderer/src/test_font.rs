// SPDX-License-Identifier: GPL-3.0-only
use crate::test_error::TestError;
use lavashell_core::prelude::*;
use std::ffi::OsString;

pub const TEST_FONT: &str = "LAVASHELL_TEST_FONT";
const STATIC_TEST_FONTS: &str = "LAVASHELL_TEST_STATIC_FONTS";
pub const PROBE_FAMILY: &str = "probe";
const PROBE_SIZE: Sp = Sp::new(13.0);

pub fn test_font() -> Result<crate::Fonts, TestError> {
    Ok(no_system_fonts().file(PROBE_FAMILY, required_variable(TEST_FONT)?)?)
}

#[must_use]
pub fn no_system_fonts() -> crate::Fonts {
    crate::create_unregistered_fonts(crate::SystemFonts::default())
}

pub fn static_test_faces() -> Result<crate::Fonts, TestError> {
    let paths = required_variable(STATIC_TEST_FONTS)?;
    Ok(no_system_fonts().files(PROBE_FAMILY, std::env::split_paths(&paths))?)
}

pub fn variable_beside_static_faces() -> Result<crate::Fonts, TestError> {
    let variable = std::path::PathBuf::from(required_variable(TEST_FONT)?);
    let paths = required_variable(STATIC_TEST_FONTS)?;
    let faces = std::iter::once(variable).chain(std::env::split_paths(&paths));
    Ok(no_system_fonts().files(PROBE_FAMILY, faces)?)
}

#[must_use]
pub fn probe_style_before_scaling() -> TextStyle {
    TextStyle::new(PROBE_FAMILY, PROBE_SIZE, Color::WHITE)
}

#[must_use]
pub fn probe_style() -> TextStyle<Dp> {
    probe_style_at(PROBE_SIZE)
}

#[must_use]
pub fn probe_style_at(size: Sp) -> TextStyle<Dp> {
    probe_style_before_scaling().size(size).resolve_unscaled()
}

pub fn probe_modifier() -> Modifier {
    Modifier::new()
        .font_family(PROBE_FAMILY)
        .font_size(PROBE_SIZE)
}

fn required_variable(name: &'static str) -> Result<OsString, TestError> {
    std::env::var_os(name).ok_or(TestError::UnsetVariable(name))
}
