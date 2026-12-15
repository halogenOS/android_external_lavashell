// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_draw::{ProgramLayer, ProgramRegisteredTwice};
use lavashell_draw_fonts::{FaceStyle, FontSet, SystemFonts};
use lavashell_renderer::RecordedProgram;
use std::collections::BTreeMap;

#[test]
fn the_store_registers_every_program_the_renderer_records() -> Result<(), ProgramRegisteredTwice> {
    let programs = ProgramLayer::registered_in(&registered_store())?;
    let unregistered: Vec<RecordedProgram> = (RecordedProgram::ALL.into_iter())
        .filter(|program| !program.is_registered_in(&programs))
        .collect();
    assert_eq!(unregistered, []);
    Ok(())
}

#[test]
fn text_in_the_default_family_resolves_to_a_face_through_the_registered_provider() {
    let fonts = FontSet::new(
        BTreeMap::new(),
        SystemFonts::registered_in(&registered_store()),
    );
    let mut seen = fonts.failure_cursor();
    let fallback = fonts.fallback(&[], FaceStyle::default());
    assert_eq!(
        (fallback.len(), fonts.failures_since(&mut seen).len()),
        (1, 0)
    );
}
