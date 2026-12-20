// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

pub use lavashell_enum_values::FlagSet;

pub mod accessibility;
pub mod animation;
pub mod brush;
pub mod color;
mod compile_time;
pub mod effects;
#[cfg(feature = "serde")]
pub mod encoding;
pub mod focus_grab;
pub mod focus_request;
pub mod frame;
pub mod geometry;
pub mod gradient;
pub mod image;
pub mod input_method;
pub mod keyboard;
pub mod local;
pub mod numbers;
pub mod output;
pub mod panel;
pub mod platform;
pub mod preferences;
pub mod protected_text;
pub mod reactive;
mod rebuilt;
pub mod retained;
pub mod scene;
pub mod scroll;
pub mod shape;
mod states;
pub mod style;
pub mod surface;
pub mod transfer;
pub mod ui;
pub mod units;
pub mod view;
pub mod window;

mod text_edit;

#[cfg(test)]
mod float_asserts;
#[cfg(test)]
mod test_error;

pub mod prelude {
    pub use crate::accessibility::{
        AccessibilityAction, AccessibilityTree, AccessibleValue, ActionError, ActionKind,
        ActionOutcome, ActionRequest, Checked, CollectionInfo, CollectionItem, IgnoredBecause,
        LiveRegion, RangeInfo, Role, Semantics, SemanticsMode, TextSelection,
    };
    pub use crate::animation::{
        Animatable, Animation, AnimationError, Closure, Composite, Contour, Direction, Easing,
        Keyframe, Keyframes, Motion, MotionSpec, Playback, Repeat, Spring, Timer, Trajectory,
        Tween, Vector, VectorSpace,
    };
    pub use crate::color::{ColorIn, ColorInterpolation, Gamut, HuePath, TonalPalette};
    pub use crate::constant;
    pub use crate::cubic_bezier;
    pub use crate::effects::{
        Backdrop, BlendMode, BorderPlacement, Glass, HoverEffect, HoverEffectInput, Material,
        ShaderFill, ShaderFillId, Shadow, ShapedMaterial, SourceFilter, SourceFilterId, Stroke,
    };
    pub use crate::focus_request::FocusRequests;
    pub use crate::frame::{
        FrameClock, FrameMetrics, FrameStage, FrameTime, PresentationTracker, PresentedFrame,
    };
    pub use crate::geometry::{
        Axis, Color, Constraints, ContourPoint, FinitePoint, Insets, Length, PixelScale, PixelSize,
        PlainPoint, Point, Rect, ScaledViewport, Size, Span, VIEWPORT, Viewport,
    };
    pub use crate::gradient::{ColorStop, Gradient, GradientKind, TileMode};
    pub use crate::image::{
        Anchor, Image, ImageFit, ImageFrame, ImagePlacement, PixelFormat, PixelImageError,
        StreamId, StreamImage,
    };
    pub use crate::input_method::{
        Capitalization, FieldPresses, FieldText, Preedit, SessionId, SurroundingText, TextAction,
        TextCommand, TextHints, TextPurpose, TextSender, TextSession,
    };
    pub use crate::keyboard::{Key, Shortcut};
    pub use crate::local::{HostLocal, Local, RootLocals};
    pub use crate::output::{HdrMetadata, OutputInfo, OutputProfile, OutputRequest, Precision};
    pub use crate::platform::{
        ColorScheme, FONT_ROLES, FontRole, FontRoles, KeyboardPreferences, LayoutDirection,
        PlatformFacts, RoleFont, SCROLL_BEHAVIOR, SCROLL_PHYSICS, ScrollBehavior,
        ScrollBehaviorHandle, ScrollDragInput, ScrollDragOutcome, ScrollPhysics,
        ScrollPhysicsError, ScrollReleaseInput, ScrollReleasePlan, ScrollReplanInput,
        StretchScrollBehavior,
    };
    pub use crate::preferences::{
        CONTRAST, ContrastPreference, MOTION, MotionPreference, PreferenceOverrides,
        REDUCED_TRANSPARENCY, TEXT_SCALING, TextScaling,
    };
    pub use crate::protected_text::{ProtectedText, SecretText};
    pub use crate::reactive::{Derived, Phase, Scope, Selector, State};
    pub use crate::scene::{
        Affine, Brush, DrawCommand, DrawContext, Drawing, FeatureTag, FontFeature, FontFeatures,
        FontSize, FontWeight, HorizontalAlignment, Icon, IconPath, LineHeight, PathSegments,
        SceneBuilder, Segment, TEXT_STYLE, TextAlignment, TextSpan, TextStyle,
        tree::{DamageTracker, Presented, SceneSnapshot, SceneTree},
    };
    pub use crate::scroll::{
        ScrollError, ScrollLengths, ScrollLengthsHandle, ScrollMotion, ScrollMotionError,
        ScrollState, ScrollView, Scrolling,
    };
    pub use crate::shape::{Corners, Polygon, Radius, RoundedRect, Shape, UnionMember};
    pub use crate::spring;
    pub use crate::style::{
        BorderStyle, FocusState, HoverState, INTERACTION_STYLE, InteractionAppearance,
        InteractionState, InteractionStyle, PointerState, StateStyles, TooltipStyle,
    };
    pub use crate::transfer::{
        DragAction, DragActions, DragEvent, DragOfferInfo, DropAcceptance, ReceivedData,
        Representation, TransferData, TransferId,
    };
    pub use crate::ui::{
        Activation, Align, Arrangement, ContentSizes, ContextRequest, Deferred, DragInput,
        DragPhase, HoverInput, HoverPhase, IconOptions, IconStyle, InputFilter, InputKind,
        InputKinds, InputModifiers, InputPropagation, Modifier, NodeId, NodeRef, Overflow,
        PointerId, PointerInput, PointerKind, PointerPhase, TextFieldOptions, TouchId,
        TransformInput, Ui,
    };
    pub use crate::units::{
        Density, Dp, DpExt, DpPerSecond, Em, EmExt, Finite, FiniteDp, FiniteRadians, Fraction,
        NonNegative, NonNegativeDp, NumberError, Pct, PctExt, Positive, PositiveDp, Px, PxExt,
        Radians, RadiansExt, ScaleFactor, Sp, SpExt, Vh, VhExt, Vw, VwExt,
    };
    pub use crate::view::{
        BoundsMotion, Cursor, InputEvent, InputTime, Presence, PresenceParts, Proposal,
        ScaleOrigin, TextCaret, TextCluster, TextDropTarget, TextGeometry, TextMeasurer,
        TextPasteTarget, TextSelectionSource, TouchSample, Transition, View,
    };
    pub use crate::window::{
        Edge, Edges, ExportedIdentifierRefusal, ExportedWindowIdentifier, ResizeEdge, WINDOW,
        WindowCapabilities, WindowControl, WindowHandle, WindowRegion, WindowRequest,
        WindowRequestRefusal, WindowState,
    };
}
