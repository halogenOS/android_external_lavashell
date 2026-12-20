// SPDX-License-Identifier: GPL-3.0-only

use super::enum_tags::wire_enums;

wire_enums! {
    "AccessibilityAction" for lavashell_core::accessibility::AccessibilityAction {
        0 => Focus,
        1 => Activate,
        2 => SetValue,
        3 => Increment,
        4 => Decrement,
        5 => Scroll,
        6 => ScrollIntoView,
        7 => SetTextSelection,
        8 => ReplaceSelectedText,
        9 => RevealCollectionItem,
    }
    "AccessibilityChange" for crate::AccessibilityChange {
        0 => Set,
        1 => Remove,
    }
    "AccessibilityControl" for crate::AccessibilityControl {
        0 => Activate,
        1 => Deactivate,
        2 => Action,
    }
    "AccessibleValue" for lavashell_core::accessibility::AccessibleValue {
        0 => Text,
        1 => Number,
    }
    "ActionKind" for lavashell_core::accessibility::ActionKind {
        0 => Focus,
        1 => Activate,
        2 => SetValue,
        3 => Increment,
        4 => Decrement,
        5 => Scroll,
        6 => ScrollIntoView,
        7 => SetTextSelection,
        8 => ReplaceSelectedText,
        9 => RevealCollectionItem,
    }
    "Axis" for lavashell_core::geometry::Axis {
        0 => Horizontal,
        1 => Vertical,
    }
    "BlendMode" for lavashell_core::effects::BlendMode {
        0 => Clear,
        1 => Source,
        2 => Destination,
        3 => SourceOver,
        4 => DestinationOver,
        5 => SourceIn,
        6 => DestinationIn,
        7 => SourceOut,
        8 => DestinationOut,
        9 => SourceAtop,
        10 => DestinationAtop,
        11 => Xor,
        12 => Plus,
        13 => Modulate,
        14 => Screen,
        15 => Overlay,
        16 => Darken,
        17 => Lighten,
        18 => ColorDodge,
        19 => ColorBurn,
        20 => HardLight,
        21 => SoftLight,
        22 => Difference,
        23 => Exclusion,
        24 => Multiply,
        25 => Hue,
        26 => Saturation,
        27 => Color,
        28 => Luminosity,
    }
    "BorderPlacement" for lavashell_core::effects::BorderPlacement {
        0 => Inside,
        1 => Center,
        2 => Outside,
    }
    "Brush" for lavashell_core::brush::Brush {
        0 => Solid,
        1 => Gradient,
    }
    "Capitalization" for lavashell_core::input_method::Capitalization {
        0 => None,
        1 => Sentences,
        2 => Words,
        3 => Characters,
    }
    "Change" for lavashell_core::scene::tree::Change {
        0 => Insert,
        1 => Remove,
        2 => Move,
        3 => SetContent,
        4 => SetSlot,
    }
    "Checked" for lavashell_core::accessibility::Checked {
        0 => False,
        1 => True,
        2 => Mixed,
    }
    "ColorEncoding" for crate::ColorEncoding {
        0 => Rgb,
        1 => Ycbcr,
    }
    "ColorInterpolation" for lavashell_core::color::ColorInterpolation {
        0 => Oklab,
        1 => Oklch,
        2 => LinearRgb,
        3 => Srgb,
    }
    "ColorScheme" for lavashell_core::platform::ColorScheme {
        0 => Light,
        1 => Dark,
    }
    "Content" for lavashell_core::scene::tree::Content {
        0 => Packet,
        1 => Graft,
        2 => Image,
        3 => Stream,
    }
    "ContrastPreference" for lavashell_core::preferences::ContrastPreference {
        0 => NoPreference,
        1 => More,
    }
    "Cursor" for lavashell_core::view::Cursor {
        0 => Default,
        1 => Pointer,
        2 => Text,
        3 => Resize,
    }
    "Direction" for lavashell_core::animation::Direction {
        0 => Forward,
        1 => Alternate,
    }
    "DrawCommand" for lavashell_core::scene::DrawCommand {
        0 => Save,
        1 => Restore,
        2 => Clip,
        3 => Opacity,
        4 => OpacityLayer,
        5 => Transform,
        6 => EffectLayer,
        7 => Backdrop,
        8 => Shadow,
        9 => Stroke,
        10 => Fill,
        11 => ShaderFill,
        14 => Circle,
        15 => Path,
        16 => Text,
        17 => PrivateText,
    }
    "Easing" for lavashell_core::animation::Easing {
        0 => Linear,
        1 => QuartOut,
        2 => Smooth,
        3 => Smoother,
        4 => CubicBezier,
    }
    "FieldText" for lavashell_core::input_method::FieldText {
        0 => Protected,
        1 => Unknown,
        2 => Surrounding,
    }
    "FixedRate" for crate::FixedRate {
        0 => Display,
        1 => Interval,
    }
    "FocusRequest" for crate::FocusRequest {
        0 => Take,
        1 => Release,
    }
    "Gamut" for lavashell_core::color::Gamut {
        0 => Srgb,
        1 => DisplayP3,
        2 => Rec2020,
    }
    "GradientKind" for lavashell_core::gradient::GradientKind {
        0 => Linear,
        1 => Radial,
        2 => Sweep,
        3 => Conical,
    }
    "GroupScope" for lavashell_core::scene::tree::GroupScope {
        0 => Clip,
        1 => Effect,
    }
    "GuestHead" for crate::messages::GuestHead {
        0 => Message,
        1 => Scene,
        2 => Accessibility,
    }
    "GuestList" for crate::GuestList {
        0 => Scene,
        1 => Accessibility,
    }
    "GuestMessage" for crate::GuestMessage {
        0 => Device,
        1 => RequestSurface,
        2 => SetRefresh,
        3 => Present,
        4 => RecolorSurface,
        5 => DestroySurface,
        6 => InputVerdict,
        7 => Cursor,
        8 => TextSession,
        9 => Focus,
        10 => PreferredSize,
    }
    "HandedSurface" for crate::HandedSurface {
        0 => Buffers,
        1 => Queue,
    }
    "HostHello" for crate::hello::HostHello {
        0 => Accepted,
        1 => Refused,
    }
    "HostMessage" for crate::HostMessage {
        0 => Viewport,
        1 => Facts,
        2 => Input,
        3 => Text,
        4 => Surface,
        5 => Released,
        6 => FrameDue,
        7 => Presented,
        8 => Pull,
        9 => Accessibility,
        10 => SurfaceLost,
    }
    "HuePath" for lavashell_core::color::HuePath {
        0 => Shorter,
        1 => Longer,
        2 => Increasing,
        3 => Decreasing,
    }
    "InputAnswer" for lavashell_core::view::InputAnswer {
        0 => Handled,
        1 => Unhandled,
    }
    "InputEvent" for lavashell_core::view::InputEvent {
        0 => Leave,
        1 => CancelPointer,
        2 => WindowFocus,
        3 => KeyRelease,
        4 => Modifiers,
        5 => Context,
        6 => Move,
        7 => Press,
        8 => Release,
        9 => TouchDown,
        10 => TouchMove,
        11 => TouchUp,
        12 => TouchCancel,
        13 => Scroll,
        14 => Text,
        15 => Key,
        16 => Shortcut,
    }
    "Key" for lavashell_core::keyboard::Key {
        0 => Tab,
        1 => Enter,
        2 => Space,
        3 => Backspace,
        4 => Insert,
        5 => Delete,
        6 => Escape,
        7 => Menu,
        8 => Left,
        9 => Right,
        10 => Up,
        11 => Down,
        12 => PageUp,
        13 => PageDown,
        14 => Home,
        15 => End,
        16 => F1,
        17 => F2,
        18 => F3,
        19 => F4,
        20 => F5,
        21 => F6,
        22 => F7,
        23 => F8,
        24 => F9,
        25 => F10,
        26 => F11,
        27 => F12,
        28 => Character,
    }
    "LayoutDirection" for lavashell_core::platform::LayoutDirection {
        0 => LeftToRight,
        1 => RightToLeft,
    }
    "ListHead" for crate::messages::list::ListHead<crate::SceneHead> {
        0 => Opens,
        1 => Continues,
        2 => Finished,
    }
    "LiveRegion" for lavashell_core::accessibility::LiveRegion {
        0 => Off,
        1 => Polite,
        2 => Assertive,
    }
    "Model" for lavashell_core::encoding::ColorModel {
        0 => Oklch,
        1 => Oklab,
        2 => Encoded,
        3 => Linear,
    }
    "MotionPreference" for lavashell_core::preferences::MotionPreference {
        0 => Full,
        1 => Reduced,
    }
    "MotionSpec" for lavashell_core::animation::MotionSpec {
        0 => Instant,
        1 => Tween,
        2 => Spring,
    }
    "Node" for lavashell_core::scene::tree::Node {
        0 => Group,
        1 => Leaf,
    }
    "PointerKind" for lavashell_core::ui::PointerKind {
        0 => Mouse,
        1 => Finger,
        2 => Pen,
    }
    "PresentTiming" for crate::PresentTiming {
        0 => Due,
        1 => At,
        2 => Now,
    }
    "Primaries" for crate::Primaries {
        0 => Srgb,
        1 => DisplayP3,
        2 => Rec2020,
    }
    "Program" for lavashell_core::animation::Program<f64> {
        0 => Target,
        1 => Frames,
    }
    "RefreshConfig" for crate::RefreshConfig {
        0 => Variable,
        1 => Fixed,
    }
    "RefreshTarget" for crate::RefreshTarget {
        0 => Scene,
        1 => Surface,
    }
    "Repeat" for lavashell_core::animation::Repeat {
        0 => Once,
        1 => Count,
        2 => Forever,
    }
    "ResizeEdge" for lavashell_core::window::ResizeEdge {
        0 => Top,
        1 => TopRight,
        2 => Right,
        3 => BottomRight,
        4 => Bottom,
        5 => BottomLeft,
        6 => Left,
        7 => TopLeft,
    }
    "RgbFormat" for crate::RgbFormat {
        0 => Rgba8,
        1 => Rgb10A2,
        2 => RgbaF16,
    }
    "Role" for lavashell_core::accessibility::Role {
        0 => Window,
        1 => Group,
        2 => Text,
        3 => Button,
        4 => Checkbox,
        5 => RadioButton,
        6 => Switch,
        7 => Slider,
        8 => ProgressIndicator,
        9 => TextInput,
        10 => PasswordInput,
        11 => TextArea,
        12 => Image,
        13 => Link,
        14 => List,
        15 => ListItem,
        16 => Menu,
        17 => MenuItem,
        18 => Dialog,
        19 => Heading,
        20 => Tab,
        21 => TabList,
        22 => ScrollView,
        23 => ScrollBar,
        24 => Custom,
    }
    "Scaling" for lavashell_core::encoding::TextScalingForm {
        0 => Linear,
        1 => Table,
    }
    "SceneElement" for crate::SceneElement {
        0 => Change,
        1 => ShowSurface,
    }
    "Segment" for lavashell_core::scene::Segment {
        0 => Line,
        1 => Quadratic,
        2 => Cubic,
    }
    "Shape" for lavashell_core::shape::Shape {
        0 => Rounded,
        1 => Contour,
        2 => Union,
        3 => Hollow,
    }
    "Slot" for lavashell_core::scene::tree::Slot<f64> {
        0 => Value,
        1 => Motion,
    }
    "SlotChange" for lavashell_core::scene::tree::SlotChange {
        0 => Transform,
        1 => Opacity,
        2 => Clip,
        3 => Scope,
        4 => TranslationAlignment,
        5 => Stretch,
    }
    "StretchCurve" for lavashell_core::scene::tree::StretchCurve {
        0 => Spring,
        1 => Destretch,
    }
    "SurfaceAccess" for crate::SurfaceAccess {
        0 => Cpu,
        1 => Gpu,
    }
    "SurfaceAlpha" for crate::SurfaceAlpha {
        0 => Opaque,
        1 => Premultiplied,
        2 => Straight,
    }
    "SurfaceFormat" for crate::SurfaceFormat {
        0 => Rgb,
        1 => Ycbcr,
    }
    "SurfaceOutcome" for crate::SurfaceOutcome {
        0 => Handed,
        1 => Refused,
    }
    "SurfacePixels" for crate::SurfacePixels {
        0 => Rgb,
        1 => Ycbcr,
    }
    "SurfaceRefusal" for crate::SurfaceRefusal {
        0 => UnsupportedFormat,
        1 => LargerThanDevice,
        2 => OutOfDeviceMemory,
        3 => Unavailable,
    }
    "TextAction" for lavashell_core::input_method::TextAction {
        0 => Search,
        1 => Done,
        2 => Next,
        3 => Go,
        4 => Send,
    }
    "TextAlignment" for lavashell_core::scene::TextAlignment {
        0 => Start,
        1 => Center,
        2 => End,
    }
    "TextCommand" for lavashell_core::input_method::TextCommand {
        0 => Commit,
        1 => DeleteBackward,
        2 => DeleteSurrounding,
        3 => SetPreedit,
        4 => Key,
        5 => Action,
        6 => SetSelection,
    }
    "TextDirection" for lavashell_core::accessibility::TextDirection {
        0 => Auto,
        1 => LeftToRight,
        2 => RightToLeft,
    }
    "TextPurpose" for lavashell_core::input_method::TextPurpose {
        0 => Text,
        1 => Number,
        2 => Phone,
        3 => Email,
        4 => Url,
    }
    "TileMode" for lavashell_core::gradient::TileMode {
        0 => Clamp,
        1 => Repeat,
        2 => Mirror,
        3 => Decal,
    }
    "Transfer" for crate::Transfer {
        0 => Srgb,
        1 => Linear,
        2 => Pq,
        3 => Hlg,
    }
    "TransformMotion" for lavashell_core::scene::tree::TransformMotion {
        0 => Affine,
        1 => Clamp,
        2 => Presence,
        3 => Rotate,
    }
    "TranslationAlignment" for lavashell_core::scene::tree::TranslationAlignment {
        0 => Exact,
        1 => Pixel,
    }
    "UnionMember" for lavashell_core::shape::UnionMember {
        0 => Rounded,
        1 => Contour,
        2 => Hollow,
    }
    "UpdateBase" for crate::UpdateBase<crate::SceneRevision> {
        0 => Empty,
        1 => Previous,
    }
    "YcbcrFormat" for crate::YcbcrFormat {
        0 => Nv12,
        1 => P010,
    }
    "YcbcrModel" for crate::YcbcrModel {
        0 => Bt601,
        1 => Bt709,
        2 => Bt2020,
    }
    "YcbcrRange" for crate::YcbcrRange {
        0 => Full,
        1 => Narrow,
    }
}
