// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

pub use lavashell_components as components;
pub use lavashell_keyboard as keyboard;
pub use lavashell_materials as materials;
pub use lavashell_runtime::{Capability, SetupError};

#[cfg(any(target_os = "android", target_os = "linux", target_arch = "wasm32"))]
mod registered;
#[cfg(any(target_os = "android", target_os = "linux", target_arch = "wasm32"))]
pub use registered::system_fonts;
mod run_error;

#[cfg_attr(target_os = "android", path = "selected/aosp.rs")]
#[cfg_attr(target_os = "linux", path = "selected/linux.rs")]
#[cfg_attr(target_arch = "wasm32", path = "selected/web.rs")]
#[cfg_attr(
    not(any(target_os = "android", target_os = "linux", target_arch = "wasm32")),
    path = "selected/unsupported.rs"
)]
mod selected;

pub use run_error::RunError;
pub use selected::*;

pub mod errors {
    pub use lavashell_error_chain::message_chain;
    pub use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
}

pub mod event_loop {
    pub use lavashell_actor::{EventLoop, Flow, TimedEventLoop, TimedFlow, Timeout};
    pub use lavashell_platform::{EventLoopPlatform, ServedOnEventLoop};
    pub use lavashell_runtime::run_on_event_loop;
}

pub mod frame_report {
    pub use lavashell_core::frame::{
        FrameMetrics, FrameStage, GpuFrameTime, PresentationFlag, PresentationFlags, RenderStats,
        ThreadCpuClockError,
    };
    pub use lavashell_core::view::ViewStats;
    pub use lavashell_renderer::{
        DrawFailure, DrawFailures, DrawingFailure, FrameTiming, StreamRejection, UnsampledFormat,
    };
    pub use lavashell_runtime::frame_report::{FrameReport, Submission};
}

pub mod shaders {
    pub use lavashell_core::effects::{ShaderFill, ShaderFillId, SourceFilter, SourceFilterId};
    pub use lavashell_draw::{
        Pod, Program, ProgramError, ProgramId, ProgramReads, ReadsCoverage, ReadsLayer,
        ScalarError, Zeroable, narrow_f64_to_f32,
    };
}

pub mod prelude {
    pub use crate::Platform;
    pub use lavashell_actor::Closed;
    pub use lavashell_components::{
        LazyItem, LazyItems, LazyLayout, LazyList, LazyListStats, Selection, UiExt,
    };
    pub use lavashell_core::accessibility::{
        AccessibilityAction, AccessibilityTree, AccessibleNode, AccessibleState, AccessibleText,
        AccessibleTextRun, AccessibleValue, ActionError, ActionKind, ActionKinds, ActionOutcome,
        ActionRequest, Checked, CollectionInfo, CollectionItem, FormState, HeadingLevel,
        IgnoredBecause, LiveRegion, RangeInfo, Relations, Role, Semantics, SemanticsMode,
        SemanticsState, TextDirection, TextSelection,
    };
    pub use lavashell_core::animation::{
        Animatable, Animation, AnimationError, BindError, Bindable, Closure, Composite, Contour,
        ContourError, CubicBezier, Direction, Easing, EasingError, Keyframe, Keyframes,
        KeyframesError, Motion, MotionSpec, Playback, PlaybackRate, PlaybackRateError, Repeat,
        Spring, SpringError, Timer, Trajectory, Tween, Vector, VectorSpace,
    };
    pub use lavashell_core::color::{
        Chromaticity, ColorIn, ColorInterpolation, Gamut, GamutPrimaries, HuePath, TonalPalette,
    };
    pub use lavashell_core::effects::{
        Backdrop, BlendMode, BorderPlacement, ColorStopParts, EffectId, Glass, GlassParts,
        HoverEffect, HoverEffectInput, Interpolated, Material, MaterialParts, Shadow, ShadowParts,
        ShapedMaterial, SourceFilter, SourceFilterId, Stroke, StrokeParts,
    };
    pub use lavashell_core::focus_grab::FocusGrab;
    pub use lavashell_core::focus_request::FocusRequests;
    pub use lavashell_core::frame::FrameTime;
    pub use lavashell_core::geometry::{
        Axis, Color, Constraints, ContourPoint, FinitePoint, Insets, Length, PixelScale, PixelSize,
        PlainPoint, Point, Rect, ScaledViewport, Size, Span, VIEWPORT, Viewport,
    };
    pub use lavashell_core::gradient::{ColorStop, Gradient, GradientKind, TileMode};
    pub use lavashell_core::image::{
        Anchor, Image, ImageContent, ImageFit, ImageFrame, ImageLiveness, ImagePlacement,
        PixelFormat, PixelImageError, StreamId, StreamImage,
    };
    pub use lavashell_core::input_method::{
        Capitalization, FieldPresses, FieldText, OffBoundary, Preedit, PreeditError, SessionId,
        SurroundingText, TextAction, TextCommand, TextHints, TextPurpose, TextSender, TextSession,
    };
    pub use lavashell_core::keyboard::{Key, KeyStroke, Shortcut};
    pub use lavashell_core::local::{HostLocal, Local, RootLocals};
    pub use lavashell_core::output::{
        HdrMetadata, Millimetres, MonitorInfo, OutputInfo, OutputProfile, OutputRequest,
        PhysicalSize, Precision,
    };
    pub use lavashell_core::panel::{
        AxisPlacement, ExclusiveZone, Extent, LayerLayout, LayerLevel, LayerMargins,
    };
    pub use lavashell_core::platform::{
        AnimationSpeed, COLOR_SCHEME, ColorScheme, FONT_ROLES, FontRole, FontRoles, KeyRepeat,
        KeyboardPreferences, LayoutDirection, PlatformFacts, RoleFont, SCROLL_BEHAVIOR,
        SCROLL_PHYSICS, ScrollBehavior, ScrollBehaviorHandle, ScrollDragInput, ScrollDragOutcome,
        ScrollPhysics, ScrollPhysicsError, ScrollReleaseInput, ScrollReleasePlan,
        ScrollReplanInput, StretchScrollBehavior, SystemPalette, SystemPalettes,
    };
    pub use lavashell_core::preferences::{
        CONTRAST, ContrastPreference, MOTION, MotionPreference, PreferenceOverrides,
        REDUCED_TRANSPARENCY, TEXT_SCALING, TextScaling,
    };
    pub use lavashell_core::protected_text::{ProtectedText, SecretText};
    pub use lavashell_core::reactive::{Derived, Selector, State};
    pub use lavashell_core::scene::{
        Affine, Brush, Drawing, FeatureTag, FontFeature, FontFeatures, FontSize, FontWeight,
        HorizontalAlignment, Icon, IconPath, LineHeight, Segment, TEXT_STYLE, TextAlignment,
        TextSpan, TextStyle, UnprintableFeatureTag,
    };
    pub use lavashell_core::scroll::{
        ScrollError, ScrollLengths, ScrollLengthsHandle, ScrollMotion, ScrollMotionError,
        ScrollState, ScrollView, Scrolling,
    };
    pub use lavashell_core::shape::{
        Corners, Hollow, PointsError, Polygon, Radius, RoundedRect, Shape, Union, UnionMember,
    };
    pub use lavashell_core::style::{
        BorderStyle, FocusState, HoverState, INTERACTION_STYLE, InteractionAppearance,
        InteractionState, InteractionStyle, PointerState, StateStyles, TooltipStyle,
    };
    pub use lavashell_core::surface::SurfaceId;
    pub use lavashell_core::transfer::{
        Cancellation, DragAction, DragActions, DragEvent, DragOfferInfo, DropAcceptance,
        ReceivedData, Representation, TextFormat, TransferData, TransferError, TransferId,
    };
    pub use lavashell_core::ui::{
        Activation, Align, AnimatedColor, Arrangement, Bounds, ContentSizes, ContextRequest,
        Deferred, DragInput, DragPhase, HoverInput, HoverPhase, IconOptions, IconStyle,
        InputFilter, InputKind, InputKinds, InputModifiers, InputPropagation, Modifier,
        ModifierValue, NodeId, NodeRef, Overflow, PointerId, PointerInput, PointerKind,
        PointerPhase, Reach, Sizes, TextFieldOptions, TouchId, TransformInput, Ui, ViewId, ViewTag,
    };
    pub use lavashell_core::units::{
        Density, Dp, DpExt, DpPerSecond, Em, EmExt, Finite, FiniteDp, FiniteRadians, Fraction,
        NonNegative, NonNegativeDp, NumberError, Pct, PctExt, Positive, PositiveDp, Px, PxExt,
        Radians, RadiansExt, ScaleFactor, Sp, SpExt, Vh, VhExt, Vw, VwExt,
    };
    pub use lavashell_core::view::{
        BoundsMotion, ComponentError, ComponentFailure, CompositionError, Cursor, Exit, InputEvent,
        InputTime, LayoutError, LayoutRead, LayoutReads, NodeName, NodeValue, Presence,
        PresenceParts, Proposal, ScaleOrigin, TextCaret, TextCluster, TextDropTarget, TextGeometry,
        TextPasteTarget, TextSelectionSource, TouchSample, Transition, View,
    };
    pub use lavashell_core::window::{
        Edge, Edges, ExportedIdentifierRefusal, ExportedWindowIdentifier, ResizeEdge, WINDOW,
        WindowCapabilities, WindowControl, WindowHandle, WindowRegion, WindowRequest,
        WindowRequestRefusal, WindowState,
    };
    pub use lavashell_core::{FlagSet, constant, cubic_bezier, spring};
    pub use lavashell_ids::{IdsExhausted, UniqueId};
    pub use lavashell_platform::{
        DragReceiveRefusal, DragRefusal, InputSerial, PressState, SelectionRefusal,
    };
    pub use lavashell_renderer::{DamageMode, FontRegistrationError, Fonts, PacketCaching};
    pub use lavashell_runtime::background_blur::BackgroundBlur;
    pub use lavashell_runtime::clipboard::{Clipboard, Error as ClipboardError};
    pub use lavashell_runtime::drag::Error as DragError;
    pub use lavashell_runtime::drag::{DragGesture, DragRequest, DropEvent};
    pub use lavashell_runtime::frame_report::FrameReport;
    pub use lavashell_runtime::layer_surface::{LayerSurface, Visibility};
    pub use lavashell_runtime::observers::{HostKey, KeyAction, KeyboardFocus};
    pub use lavashell_runtime::pipe_transfers::Error as PipeTransferError;
    pub use lavashell_runtime::platform_facts::{Error as FactsError, FactsSender};
    pub use lavashell_runtime::session_lock::SessionLock;
    pub use lavashell_runtime::shape::WindowShape;
    pub use lavashell_runtime::view_actions::ViewActions;
    pub use lavashell_runtime::view_messages::{Error as MessageError, MessageSender};
    pub use lavashell_runtime::watches::Error as WatchError;
    pub use lavashell_runtime::window::{OpeningSize, Window};
    pub use lavashell_runtime::{
        App, CacheEntry, CacheStore, HostedView, HostedViews, KeyboardPolicy, Layer, OutputId,
        PanelOptions, WindowPlacement,
    };
}
