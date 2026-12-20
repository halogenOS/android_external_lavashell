// SPDX-License-Identifier: GPL-3.0-only
use super::backdrop::{BackdropEffect, Mode, halved_sigma};
use super::*;
use crate::test_error::TestError;
use lavashell_core::prelude::*;
use lavashell_core::units::{NonNegative, NonNegativeDp};
use lavashell_store::Store;

struct NoVariants;

impl Effect for NoVariants {
    type Variant = ();

    fn variants(
        &self,
        _: &DrawCommand,
        _: DrawTarget,
        _: &lavashell_draw::ProgramLayer,
    ) -> Vec<OfferedVariant<()>> {
        Vec::new()
    }

    fn record(
        &self,
        _: &DrawCommand,
        (): (),
        _: &Recording<'_>,
        _: &mut LeafDraft,
    ) -> Result<(), BridgeError> {
        Ok(())
    }
}

fn offered_modes(
    command: &DrawCommand,
    target: DrawTarget,
    registered: &Store,
) -> Result<Vec<Mode>, TestError> {
    let programs = ProgramLayer::registered_in(registered)?;
    Ok((BackdropEffect
        .variants(command, target, &programs)
        .into_iter())
    .map(|offered| offered.variant)
    .collect())
}

fn preferred_mode(
    command: &DrawCommand,
    target: DrawTarget,
    registered: &Store,
) -> Result<Option<Mode>, TestError> {
    let programs = ProgramLayer::registered_in(registered)?;
    Ok(OfferedVariant::most_preferred(
        BackdropEffect.variants(command, target, &programs),
    ))
}

#[test]
fn an_effect_registered_twice_is_refused_and_the_first_registration_stays() -> Result<(), TestError>
{
    let mut registry = EffectRegistry::default();
    let circle = |c: &DrawCommand| matches!(c, DrawCommand::Circle { .. });
    let shadow = |c: &DrawCommand| matches!(c, DrawCommand::Shadow { .. });
    registry.register_effect(EffectId(906), circle, NoVariants)?;
    let again = registry.register_effect(EffectId(906), shadow, NoVariants);
    assert!(matches!(
        again,
        Err(crate::Error::DuplicateEffect(EffectId(906)))
    ));
    let command = DrawCommand::Circle {
        center: Point::new(5.dp(), 5.dp()),
        radius: 3.dp(),
        brush: Color::WHITE.into(),
    };
    let shadow = DrawCommand::Shadow {
        shape: Rect::new(Dp::ZERO, Dp::ZERO, 4.dp(), 4.dp()).into(),
        shadow: Shadow::new(Color::WHITE, 2.dp(), Point::new(Dp::ZERO, Dp::ZERO))?,
    };
    assert!(registry.definition_of(&command).is_some());
    assert!(registry.definition_of(&shadow).is_none());
    Ok(())
}

#[test]
fn a_store_holding_an_effect_registered_twice_builds_no_painter() {
    let mut registered = Store::default();
    register_backdrop(&mut registered);
    register_backdrop(&mut registered);
    let painter = crate::Painter::new(
        &registered,
        &crate::test_font::no_system_fonts(),
        crate::text::TextConfiguration::QUARTER_PIXEL,
    );
    assert!(matches!(
        painter,
        Err(crate::Error::DuplicateEffect(backdrop::ID))
    ));
}

#[test]
fn a_store_without_the_backdrop_effect_builds_no_painter() {
    let painter = crate::Painter::new(
        &Store::default(),
        &crate::test_font::no_system_fonts(),
        crate::text::TextConfiguration::QUARTER_PIXEL,
    );
    assert!(matches!(
        painter,
        Err(crate::Error::UnregisteredEffect(backdrop::ID))
    ));
}

#[test]
fn the_blur_halves_per_level_until_it_spans_less_than_a_device_pixel() -> Result<(), TestError> {
    let mut registered = Store::default();
    crate::register::register(&mut registered);
    let effect = Backdrop::blur(8.dp())?;
    let command = DrawCommand::Backdrop {
        shape: Rect::new(Dp::ZERO, Dp::ZERO, 20.dp(), 20.dp()).into(),
        effect,
    };
    let target = DrawTarget { pixels_per_dp: 0.5 };
    assert_eq!(
        offered_modes(&command, target, &registered)?,
        [
            Mode::Blur { halvings: 0 },
            Mode::Blur { halvings: 1 },
            Mode::Blur { halvings: 2 },
            Mode::Tint
        ]
    );
    assert_eq!(halved_sigma(&effect, 2) * 0.5, 1.0);
    assert_eq!(
        preferred_mode(&command, target, &registered)?,
        Some(Mode::Blur { halvings: 0 })
    );
    Ok(())
}

#[test]
fn glass_comes_before_every_blur_once_its_lens_is_registered() -> Result<(), TestError> {
    let glass = Glass {
        refraction: NonNegativeDp::try_new(4.dp())?,
        dispersion: NonNegativeDp::ZERO,
        rim: NonNegative::try_new(0.5)?,
    };
    let command = DrawCommand::Backdrop {
        shape: Rect::new(Dp::ZERO, Dp::ZERO, 20.dp(), 20.dp()).into(),
        effect: Backdrop::glass(2.dp(), glass)?,
    };
    let target = DrawTarget { pixels_per_dp: 1.0 };
    let blur_and_tint = [
        Mode::Blur { halvings: 0 },
        Mode::Blur { halvings: 1 },
        Mode::Tint,
    ];
    let mut registered = Store::default();
    crate::register::register(&mut registered);
    assert_eq!(offered_modes(&command, target, &registered)?, blur_and_tint);
    lavashell_draw_glass::register::register(&mut registered);
    let mut glass_first = vec![
        Mode::Glass { halvings: 0, glass },
        Mode::Glass { halvings: 1, glass },
    ];
    glass_first.extend(blur_and_tint);
    assert_eq!(offered_modes(&command, target, &registered)?, glass_first);
    assert_eq!(
        preferred_mode(&command, target, &registered)?,
        Some(Mode::Glass { halvings: 0, glass })
    );
    Ok(())
}
