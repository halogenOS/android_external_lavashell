// SPDX-License-Identifier: GPL-3.0-only

mod accessibility;
mod animator_scale;
mod buffer_importer;
mod buffer_sampling;
mod buffer_sizes;
mod clip;
mod clipboard;
mod display_frame_requests;
mod drag;
mod drawn_families;
mod error;
mod fenced_image;
mod gestures;
mod host;
mod input;
mod key_input;
mod layout_direction;
mod layout_size;
mod native_api;
mod native_window;
mod output;
mod pointer_icon;
mod presentation_timing;
mod scroll_factors;
mod scroll_physics;
mod settings;
mod streams;
mod surface_stream;
mod system_colors;
mod text_input;
mod theme_fonts;
mod window_rect;

pub use accessibility::{
    AccessibilityEventSink, AccessibleAction, AccessibleActionKind, AccessibleActionOutcome,
    AccessibleChange, AccessibleNode, AccessibleState, AccessibleView, FocusKind, LiveRegion,
    NodeClass, RangeValue,
};
pub use animator_scale::{AnimatorScaleReading, UnusableDurationScale};
pub use buffer_sizes::{BufferSizes, BufferSizesError};
pub use clip::{ClipOffer, ClipReader, ClipText, StreamCopy};
pub use clipboard::{ClipSet, ClipboardAccess};
pub use display_frame_requests::{
    DisplayFrameRequests, DisplayFramesError, NextFrameCallback, RequestedDisplayFrames,
    display_frame_requests,
};
pub use drag::{DragControl, DragHandling, DragInput, DragStartId, DragStartOutcome};
pub use error::Error;
pub use gestures::GestureReading;
pub use host::arrivals::{Arrivals, Arrived, Senders, polled_mailbox};
pub use host::{
    AospBackend, AospError, AospHost, AospHostError, AospLinks, AppFrames, DisplayFrameDelivery,
    FrameTimeline, HostLink, HostScreen, PipeError, RunEnded, WatchError, aosp_backend,
    run_on_streams,
};
pub use input::{
    HistoricalPositions, MotionEvent, MouseAction, MousePosition, PixelPosition, TouchAction,
    TouchPointer, TouchPositions, mouse_motion,
};
pub use key_input::{KeyInput, KeyPhase};
pub use layout_direction::LayoutDirectionReading;
pub use layout_size::LayoutSize;
pub use native_api::{
    BufferDescription, BufferUsage, CropRect, FencedImage, ForeignImports, FrameListener,
    ImageQueues, NativeApi, RemovalListener,
};
pub use native_window::NativeWindow;
pub use output::{DisplayReading, HostDisplay};
pub use pointer_icon::SystemPointerIcon;
pub use presentation_timing::PresentationTiming;
pub use scroll_factors::{ScrollFactorReading, ScrollFactors, UnusableScrollFactors};
pub use scroll_physics::ScrollPhysicsReading;
pub use settings::{ConfigurationReading, HostConfiguration};
pub use streams::AospStreams;
pub use surface_stream::{StreamFormat, SurfaceStream};
pub use system_colors::SystemColorsReading;
pub use text_input::{
    AnchoredSelection, ComposingText, CursorAnchor, CursorUpdates, EditedText, EditorAction,
    EditorSettings, ImeEdit, InitialText, InputClass, InputConnectionId, InputFlag, InputFlags,
    InputMethodControl, NumberFlag, NumberFlags, NumberVariation, TextSlice, TextVariation,
};
pub use theme_fonts::{
    AppearanceFont, DrawnFamily, DrawnStyle, ProbeStyle, TextAppearance, ThemeFontProbe,
    ThemedFamilies, ThemedFamily, ThemedFont, face_file, read_themed_families,
};
pub use window_rect::WindowRect;

#[cfg(test)]
mod tests;
