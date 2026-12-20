// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

pub mod bitmap_glyph_fonts;
pub mod child_test;
mod frames;
mod input;
mod local_report;
mod platform;
mod private_text;
mod scene;
mod scene_tree;
mod stretch;
mod surface;
pub mod test_bus;
pub mod test_portal;
mod text;

pub use frames::{FrameFailure, WithoutFailures, failure_causes};
pub use input::{finger_at_millis, input_time_at_millis, press_and_release_at};
pub use local_report::{ReportReading, Reported, read_report};
pub use platform::{
    DOUBLE_PRESS, LONG_PRESS, REPEAT_DELAY, REPEAT_INTERVAL, facts, system_palettes,
};
pub use private_text::{PrivateTextEncodingError, private_text};
pub use scene::RecordedScene;
pub use scene_tree::{insert, show_all, tree_of_leaves, tree_with_leaf};
pub use stretch::{StretchReference, stretch_sample_point};
pub use surface::issued_surface_id;
pub use text::NoText;
