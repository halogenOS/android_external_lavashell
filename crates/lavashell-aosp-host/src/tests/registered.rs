// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw_fonts::{FaceStyle, FontSet, SystemFonts};
use lavashell_test_platform::registered_store;
use std::collections::BTreeMap;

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
