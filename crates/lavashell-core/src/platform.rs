// SPDX-License-Identifier: GPL-3.0-only

use crate::animation::PlaybackRate;
use crate::geometry::Color;
use crate::local::{HostLocal, Local, LocalReport};
use crate::units::{Dp, Sp};
use icu_locale_core::LanguageIdentifier;
use lavashell_enum_values::enum_with_values;
use std::sync::Arc;
use std::time::Duration;

mod animation_speed;
mod font_roles;
mod scroll_behavior;
mod scroll_physics;
mod system_palettes;

pub use animation_speed::AnimationSpeed;
pub use font_roles::{FontRole, FontRoles, RoleFont};
pub use scroll_behavior::{
    ScrollBehavior, ScrollBehaviorHandle, ScrollDragInput, ScrollDragOutcome, ScrollReleaseInput,
    ScrollReleasePlan, ScrollReplanInput, StretchScrollBehavior,
};
pub use scroll_physics::{ScrollPhysics, ScrollPhysicsError};
pub use system_palettes::{SystemPalette, SystemPalettes};

#[derive(Clone, Debug, PartialEq)]
pub struct PlatformFacts {
    pub slop: Option<Dp>,
    pub caret_width: Option<Dp>,
    pub long_press: Duration,
    pub double_press: Duration,
    pub key_repeat: Option<KeyRepeat>,
    pub text_size: Sp,
    pub foreground: Color,
    pub color_scheme: ColorScheme,
    pub password_mask: char,
    pub keyboard: KeyboardPreferences,
    pub locales: Vec<LanguageIdentifier>,
    pub layout_direction: LayoutDirection,
    pub animation_speed: AnimationSpeed,
    pub scroll_physics: ScrollPhysics,
    pub scroll_behavior: ScrollBehaviorHandle,
    pub system_palettes: Option<Arc<SystemPalettes>>,
    pub font_roles: FontRoles,
}

const DEFAULT_LONG_PRESS: Duration = Duration::from_millis(300);
const DEFAULT_DOUBLE_PRESS: Duration = Duration::from_millis(300);
const DEFAULT_KEY_REPEAT_DELAY: Duration = Duration::from_millis(400);
const DEFAULT_KEY_REPEAT_INTERVAL: Duration = Duration::from_millis(50);
const DEFAULT_TEXT_SIZE: Sp = Sp::new(14.0);

impl Default for PlatformFacts {
    fn default() -> Self {
        Self {
            slop: None,
            caret_width: None,
            long_press: DEFAULT_LONG_PRESS,
            double_press: DEFAULT_DOUBLE_PRESS,
            key_repeat: KeyRepeat::new(DEFAULT_KEY_REPEAT_DELAY, DEFAULT_KEY_REPEAT_INTERVAL),
            text_size: DEFAULT_TEXT_SIZE,
            foreground: Color::WHITE,
            color_scheme: ColorScheme::Dark,
            password_mask: '•',
            keyboard: KeyboardPreferences {
                automatic_capitals: true,
                key_preview: true,
            },
            locales: Vec::new(),
            layout_direction: LayoutDirection::default(),
            animation_speed: AnimationSpeed::Rate(PlaybackRate::ONE),
            scroll_physics: ScrollPhysics::AOSP_DEFAULT,
            scroll_behavior: ScrollBehaviorHandle::default(),
            system_palettes: None,
            font_roles: FontRoles::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyRepeat {
    delay: Duration,
    interval: Duration,
}

impl KeyRepeat {
    #[must_use]
    pub fn new(delay: Duration, interval: Duration) -> Option<Self> {
        (!interval.is_zero()).then_some(Self { delay, interval })
    }

    #[must_use]
    pub fn delay(self) -> Duration {
        self.delay
    }

    #[must_use]
    pub fn interval(self) -> Duration {
        self.interval
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GestureThresholds {
    pub slop: Dp,
    pub long_press: Duration,
    pub double_press: Duration,
}

#[must_use]
pub fn report_gestures(gestures: GestureThresholds) -> [LocalReport; 3] {
    [
        LocalReport::value(&SLOP, Some(gestures.slop)),
        LocalReport::value(&LONG_PRESS, gestures.long_press),
        LocalReport::value(&DOUBLE_PRESS, gestures.double_press),
    ]
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub enum ColorScheme {
        Light,
        Dark,
    }

    pub const ALL;
}

impl ColorScheme {
    #[must_use]
    pub fn select<T>(self, dark: T, light: T) -> T {
        match self {
            Self::Dark => dark,
            Self::Light => light,
        }
    }
}

enum_with_values! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub enum LayoutDirection {
        #[default]
        LeftToRight,
        RightToLeft,
    }

    pub const ALL;
}

impl LayoutDirection {
    pub(crate) fn left_from_start(self, start: Dp, width: Dp, room: Dp) -> Dp {
        match self {
            Self::LeftToRight => start,
            Self::RightToLeft => room - start - width,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyboardPreferences {
    pub automatic_capitals: bool,
    pub key_preview: bool,
}

pub static SLOP: HostLocal<Option<Dp>> = HostLocal::platform(|platform| platform.slop);
pub static CARET_WIDTH: Local<Option<Dp>> = Local::platform(|platform| platform.caret_width);
pub static LONG_PRESS: HostLocal<Duration> = HostLocal::platform(|platform| platform.long_press);
pub static DOUBLE_PRESS: HostLocal<Duration> =
    HostLocal::platform(|platform| platform.double_press);
pub static KEY_REPEAT: HostLocal<Option<KeyRepeat>> =
    HostLocal::platform(|platform| platform.key_repeat);
pub static COLOR_SCHEME: HostLocal<ColorScheme> =
    HostLocal::platform(|platform| platform.color_scheme);
pub static PASSWORD_MASK: Local<char> = Local::platform(|platform| platform.password_mask);
pub static KEYBOARD_PREFERENCES: Local<KeyboardPreferences> =
    Local::platform(|platform| platform.keyboard);
pub static LOCALES: HostLocal<Vec<LanguageIdentifier>> =
    HostLocal::platform(|platform| platform.locales.clone()).unreported_when(Vec::is_empty);
pub static LAYOUT_DIRECTION: HostLocal<LayoutDirection> =
    HostLocal::platform(|platform| platform.layout_direction);
pub static ANIMATION_SPEED: HostLocal<AnimationSpeed> =
    HostLocal::platform(|platform| platform.animation_speed);
pub static SCROLL_PHYSICS: HostLocal<ScrollPhysics> =
    HostLocal::platform(|platform| platform.scroll_physics);
pub static SCROLL_BEHAVIOR: HostLocal<ScrollBehaviorHandle> =
    HostLocal::platform(|platform| platform.scroll_behavior.clone());
pub static SYSTEM_PALETTES: HostLocal<Option<Arc<SystemPalettes>>> =
    HostLocal::platform(|platform| platform.system_palettes.clone());
pub static FONT_ROLES: HostLocal<FontRoles> =
    HostLocal::platform(|platform| platform.font_roles.clone());

#[cfg(test)]
pub(crate) mod fixture;
