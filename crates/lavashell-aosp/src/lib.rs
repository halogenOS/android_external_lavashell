// SPDX-License-Identifier: GPL-3.0-only

#![cfg(target_os = "android")]

mod accessibility_jni;
mod aosp;
mod clip_jni;
mod clip_stream_jni;
mod clipboard_jni;
mod display_frames;
mod drag_jni;
mod dynamic_symbols;
mod hardware_buffer;
mod host;
mod host_jni;
mod java_object_error;
mod key_event_jni;
mod mapped_font_reader;
mod motion_jni;
mod ndk_api;
mod performance_hints;
mod pointer_icon_jni;
mod presentation;
pub mod register;
mod surface_jni;
mod text_input_jni;
mod theme_fonts_jni;
mod ui_thread;

pub use accessibility_jni::{
    AccessibilityBindingError, ViewAccessibilityEvents, ViewAccessibilityEventsError,
    accessible_action_of, accessible_view_of, focus_kind_of, new_accessibility_node_info,
};
pub use aosp::{Aosp, AospSetup, register_drawn_fonts};
pub use clipboard_jni::SystemClipboard;
pub use drag_jni::{DragEventError, ViewDrags, ViewDragsError, drag_input_of};
pub use hardware_buffer::{HardwareBufferMemory, PropertiesError};
pub use host::{
    AospHost, AospStreams, AppFrames, Error, FrameTimeline, HostLink, HostScreen, NativeWindow,
    SurfaceStream, run_on_streams,
};
pub use host_jni::{animation_speed_of, configuration_of, display_of};
pub use java_object_error::JavaObjectError;
pub use key_event_jni::{KeyEventError, key_input_of};
pub use lavashell_aosp_host::{
    AccessibilityEventSink, AccessibleAction, AccessibleActionKind, AccessibleActionOutcome,
    AccessibleChange, AccessibleNode, AccessibleState, AccessibleView, FocusKind, LiveRegion,
    NodeClass, RangeValue,
};
pub use lavashell_aosp_host::{
    AnchoredSelection, ComposingText, CursorAnchor, CursorUpdates, EditedText, EditorAction,
    EditorSettings, ImeEdit, InitialText, InputClass, InputConnectionId, InputFlag, InputFlags,
    InputMethodControl, NumberFlag, NumberFlags, NumberVariation, TextSlice, TextVariation,
    WindowRect,
};
pub use lavashell_aosp_host::{
    AospError, AospHostError, BufferSizes, BufferSizesError, DisplayFramesError, DrawnFamily,
    HistoricalPositions, HostConfiguration, HostDisplay, KeyInput, KeyPhase, LayoutSize,
    MotionEvent, PixelPosition, PresentationTiming, RunEnded, StreamFormat, SystemPointerIcon,
    ThemedFamilies, ThemedFamily, ThemedFont, TouchAction, TouchPointer, TouchPositions,
    UnusableDurationScale, WatchError,
};
pub use lavashell_aosp_host::{
    ClipOffer, ClipReader, ClipSet, ClipText, ClipboardAccess, PipeError, StreamCopy,
};
pub use lavashell_aosp_host::{
    DragControl, DragHandling, DragInput, DragStartId, DragStartOutcome,
};
pub use motion_jni::{MalformedMotion, motion_event_of};
pub use pointer_icon_jni::pointer_icon_of;
pub use presentation::AospPresentation;
pub use surface_jni::{surface_of_window, window_of_surface};
pub use text_input_jni::{
    TextInputBindingError, ViewInputMethod, ViewInputMethodError, begin_batch_edit, caps_mode_of,
    commit_text_of, cursor_updates_of, delete_surrounding_in_code_points_of, delete_surrounding_of,
    editor_action_of, end_batch_edit, extracted_text_object_of, fill_editor_info,
    finish_composing_text, set_composing_region_of, set_composing_text_of, set_selection_of,
    surrounding_text_object_of,
};
pub use ui_thread::{UiThread, UiThreadError};
