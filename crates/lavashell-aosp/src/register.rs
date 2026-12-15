// SPDX-License-Identifier: GPL-3.0-only
use crate::mapped_font_reader::ReadOnlyMappedFontReader;
use lavashell_store::Store;
use std::sync::Arc;

pub fn register(store: &mut Store) {
    lavashell_draw_fonts::add_file_reader(store, Arc::new(ReadOnlyMappedFontReader));
}
