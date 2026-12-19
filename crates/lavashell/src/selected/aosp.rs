// SPDX-License-Identifier: GPL-3.0-only
use crate::RunError;
use crate::registered::registered_store;
use lavashell_aosp::{AospSetup, register_drawn_fonts};
use lavashell_runtime::App;

pub use lavashell_aosp::{
    AccessibilityBindingError, AccessibilityEventSink, AccessibleAction, AccessibleActionKind,
    AccessibleActionOutcome, AccessibleChange, AccessibleNode, AccessibleState, AccessibleView,
    FocusKind, LiveRegion, NodeClass, RangeValue, ViewAccessibilityEvents,
    ViewAccessibilityEventsError, accessible_action_of, accessible_view_of, focus_kind_of,
    new_accessibility_node_info,
};
pub use lavashell_aosp::{
    AnchoredSelection, ComposingText, CursorAnchor, CursorUpdates, EditedText, EditorAction,
    EditorSettings, ImeEdit, InitialText, InputClass, InputConnectionId, InputFlag, InputFlags,
    InputMethodControl, NumberFlag, NumberFlags, NumberVariation, TextInputBindingError, TextSlice,
    TextVariation, ViewInputMethod, ViewInputMethodError, WindowRect, begin_batch_edit,
    caps_mode_of, commit_text_of, cursor_updates_of, delete_surrounding_in_code_points_of,
    delete_surrounding_of, editor_action_of, end_batch_edit, extracted_text_object_of,
    fill_editor_info, finish_composing_text, set_composing_region_of, set_composing_text_of,
    set_selection_of, surrounding_text_object_of,
};
pub use lavashell_aosp::{
    AospHost, AospHostError, AppFrames, DrawnFamily, FrameTimeline, HistoricalPositions,
    HostConfiguration, HostDisplay, HostLink, HostScreen, JavaObjectError, LayoutSize,
    MalformedMotion, MotionEvent, NativeWindow, PixelPosition, PresentationTiming, RunEnded,
    SystemPointerIcon, ThemedFamilies, ThemedFamily, ThemedFont, TouchAction, TouchPointer,
    TouchPositions, UnusableDurationScale, animation_speed_of, configuration_of, display_of,
    motion_event_of, pointer_icon_of, window_of_surface,
};
pub use lavashell_aosp::{
    ClipOffer, ClipReader, ClipSet, ClipText, ClipboardAccess, StreamCopy, SystemClipboard,
};
pub use lavashell_aosp::{
    DragControl, DragEventError, DragHandling, DragInput, DragStartId, DragStartOutcome, ViewDrags,
    ViewDragsError, drag_input_of,
};
pub use lavashell_aosp::{KeyEventError, KeyInput, KeyPhase, key_input_of};
pub use lavashell_aosp::{UiThread, UiThreadError};
pub use lavashell_core::frame::{FrameDemand, FrameDueTimes, FrameIntervalIsZero};
pub use lavashell_core::platform::{AnimationSpeed, GestureThresholds};

pub type Platform = lavashell_aosp::Aosp;

pub fn run(app: App, link: HostLink) -> Result<(), RunError> {
    let mut store = registered_store();
    register_drawn_fonts(&mut store, &link);
    lavashell_runtime::run::<Platform>(app, store, |registered| AospSetup::new(link, registered))
        .map_err(RunError)
}
