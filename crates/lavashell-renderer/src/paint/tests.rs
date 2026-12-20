// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use crate::PacketCaching;
use crate::failure::DrawFailure;
use crate::failure::recorded_counts::count_recorded;
use crate::test_error::TestError;
use crate::test_pixels::{
    BINARY16_ROUNDING_BELOW_TWO, assert_near, premultiplied, within_binary16_rounding,
};
use crate::test_scenes::{CARD, LIGHT, commands};
use lavashell_core::prelude::*;
use lavashell_core::scene::tree::{Change, Content, GroupValues, Node, Packet, SceneTree};
use lavashell_core::shape::{Corners, RoundedRect as SceneRoundedRect};
use lavashell_core::view::frame_into;
use lavashell_draw::{CanvasBackend, OutputColorSpace, WorkingPixel};
use lavashell_ids::IdsExhausted;
use lavashell_test_draw_reference::{
    HostTarget, ReferenceBackend, ReferencePrecision, ReferencePrograms,
};
use lavashell_test_fixtures::insert;
use lavashell_test_fixtures::{NoText, WithoutFailures, issued_surface_id, show_all};
use std::rc::Rc;
use std::time::Duration;

mod animated_inputs;
mod backdrops;
mod draw_failures;
mod effect_variants;
mod effects;
mod frosted_damage;
mod glass;
mod gpu_timing;
mod gradient_strokes;
mod grafts;
mod hover_outline_shine;
mod images;
mod outline;
mod rotation_cache;
mod scene;
mod shader_fill;
mod shaders;
mod silhouette;
mod source_filter;
mod stretch;
mod surface_paths;
mod tall_scroll;
mod text;
mod unregistered_programs;

fn surface() -> Result<SurfaceId, IdsExhausted> {
    issued_surface_id(7)
}

struct Screen {
    painter: Painter,
    backend: ReferenceBackend,
    target: HostTarget,
    plan: ExecutionPlan,
    streams: StreamFrames,
    dp_to_output: Affine,
    outline: Option<Arc<PathData>>,
}

impl Screen {
    fn new(width: u32, height: u32, dp_to_output: Affine) -> Result<Self, TestError> {
        Self::registered(width, height, dp_to_output, |_| Ok(()))
    }

    fn registered(
        width: u32,
        height: u32,
        dp_to_output: Affine,
        register: impl FnOnce(&mut Store) -> Result<(), TestError>,
    ) -> Result<Self, TestError> {
        let fonts = crate::test_font::no_system_fonts();
        let text = TextConfiguration::QUARTER_PIXEL;
        Self::built(width, height, dp_to_output, &fonts, text, register)
    }

    fn showing_text(fonts: &Fonts, width: u32, height: u32) -> Result<Self, TestError> {
        let text = TextConfiguration::QUARTER_PIXEL;
        Self::built(width, height, Affine::IDENTITY, fonts, text, |_| Ok(()))
    }

    fn built(
        width: u32,
        height: u32,
        dp_to_output: Affine,
        fonts: &Fonts,
        text: TextConfiguration,
        register: impl FnOnce(&mut Store) -> Result<(), TestError>,
    ) -> Result<Self, TestError> {
        let extent = PixelExtent::new(width, height)?;
        let mut registered = Store::default();
        crate::register::register(&mut registered);
        crate::test_programs::register_stretch_reference(&mut registered);
        register(&mut registered)?;
        let painter = Painter::new(&registered, fonts, text)?;
        let programs = ReferencePrograms::registered_in(&registered)?;
        Ok(Self {
            painter,
            backend: ReferenceBackend::with_programs(ReferencePrecision::ExactF64, programs),
            target: HostTarget::new(extent, OutputColorSpace::WorkingRgba16F),
            plan: ExecutionPlan::empty(extent),
            streams: StreamFrames::default(),
            dp_to_output,
            outline: None,
        })
    }

    fn unscaled() -> Result<Self, TestError> {
        Self::new(40, 30, Affine::IDENTITY)
    }

    fn paint(&mut self, tree: &SceneTree, damage: Option<Rect>) -> Result<(), TestError> {
        self.paint_snapshot(&tree.snapshot(), damage)
    }

    fn paint_snapshot(
        &mut self,
        snapshot: &SceneSnapshot,
        damage: Option<Rect>,
    ) -> Result<(), TestError> {
        self.paint_snapshot_at(snapshot, Duration::ZERO, damage)
    }

    fn paint_snapshot_at(
        &mut self,
        snapshot: &SceneSnapshot,
        at: Duration,
        damage: Option<Rect>,
    ) -> Result<(), TestError> {
        let frame = SurfaceFrame {
            surface: surface()?,
            tree: snapshot.at(at),
            extent: self.target.extent(),
            dp_to_output: self.dp_to_output,
            damage,
            clear: Color::TRANSPARENT,
            outline: self.outline.as_ref(),
            scene: None,
            streams: &self.streams,
            sequence: 1,
        };
        self.painter.paint_surface(frame, &mut self.plan)?;
        let _completed_frame_is_not_needed =
            (self.backend).execute_plan(&mut self.target, &self.plan)?;
        Ok(())
    }

    fn size(&self) -> Size {
        let extent = self.target.extent();
        Size::new(
            Dp::new(f64::from(extent.width())),
            Dp::new(f64::from(extent.height())),
        )
    }

    fn paint_all(&mut self, tree: &SceneTree) -> Result<(), TestError> {
        self.paint(tree, Some(Rect::from_size(self.size())))
    }

    fn drawn(self, paint: impl Fn(&mut Drawing<'_>) + 'static) -> Result<Self, TestError> {
        let commands = drawn_commands(self.size(), paint)?;
        self.showing(commands)
    }

    fn showing(mut self, commands: Vec<DrawCommand>) -> Result<Self, TestError> {
        self.paint_all(&tree([leaf(1, None, commands)?])?)?;
        Ok(self)
    }

    fn pixel(&self, x: u32, y: u32) -> WorkingPixel {
        self.target.working().pixel(x, y)
    }

    fn pixels(&self) -> &[WorkingPixel] {
        self.target.working().pixels()
    }
}

fn drawn_commands(
    size: Size,
    paint: impl Fn(&mut Drawing<'_>) + 'static,
) -> Result<Vec<DrawCommand>, TestError> {
    let paint = Rc::new(paint);
    let mut view = View::new(lavashell_test_fixtures::facts(), move |ui| {
        let paint = Rc::clone(&paint);
        ui.canvas(size, Modifier::new(), move |d| paint(d));
    });
    let mut builder = SceneBuilder::default();
    let viewport = Viewport::new(size, Density::ONE);
    frame_into(&mut view, viewport, &mut NoText, &mut builder).without_failures()?;
    Ok(commands(&builder.snapshot()))
}

fn painted(tree: &SceneTree) -> Result<Screen, TestError> {
    let mut screen = Screen::unscaled()?;
    screen.paint_all(tree)?;
    Ok(screen)
}

fn register_glass(registered: &mut Store) {
    lavashell_draw_glass::register::register(registered);
    lavashell_test_draw_glass_reference::register::register(registered);
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect::new(Dp::new(x), Dp::new(y), Dp::new(width), Dp::new(height))
}

fn leaf(id: u64, parent: Option<u64>, commands: Vec<DrawCommand>) -> Result<Change, TestError> {
    let packet = Packet::new(Arc::from(commands))?;
    Ok(insert(id, parent, 0, Node::Leaf(Content::Packet(packet))))
}

fn group(id: u64, values: GroupValues) -> Change {
    insert(id, None, 0, Node::Group(values.into()))
}

fn tree(changes: impl IntoIterator<Item = Change>) -> Result<SceneTree, TestError> {
    let mut tree = SceneTree::default();
    show_all(&mut tree, changes)?;
    Ok(tree)
}

fn fill(shape: impl Into<Shape>, color: Color) -> DrawCommand {
    DrawCommand::Fill {
        shape: shape.into(),
        brush: color.into(),
    }
}

#[test]
fn a_leaf_under_a_group_transform_paints_like_its_commands_moved() -> Result<(), TestError> {
    let card = || fill(rect(2.0, 3.0, 9.0, 7.0), CARD);
    let moved = Affine::translate(Point::new(Dp::new(5.5), Dp::new(4.25)));
    let grouped = tree([
        group(
            1,
            GroupValues {
                transform: moved,
                ..GroupValues::default()
            },
        ),
        leaf(2, Some(1), vec![card()])?,
    ])?;
    let commands = vec![DrawCommand::Save, DrawCommand::Transform(moved), card()];
    let mut restored = commands;
    restored.push(DrawCommand::Restore);
    assert_eq!(
        painted(&grouped)?.pixels(),
        painted(&tree([leaf(1, None, restored)?])?)?.pixels()
    );
    Ok(())
}

#[test]
fn a_leaf_under_a_faded_group_paints_like_its_commands_faded_together() -> Result<(), TestError> {
    let cards = || {
        vec![
            fill(rect(2.0, 2.0, 12.0, 12.0), CARD),
            fill(rect(8.0, 8.0, 12.0, 12.0), LIGHT),
        ]
    };
    let faded = GroupValues {
        opacity: 0.5,
        ..GroupValues::default()
    };
    let grouped = tree([group(1, faded), leaf(2, Some(1), cards())?])?;
    let mut commands = vec![DrawCommand::Opacity(0.5)];
    commands.extend(cards());
    commands.push(DrawCommand::Restore);
    let screen = painted(&grouped)?;
    assert_eq!(
        screen.pixels(),
        painted(&tree([leaf(1, None, commands)?])?)?.pixels()
    );
    assert_near(screen.pixel(10, 10), premultiplied(LIGHT, 0.5)?);
    assert_near(screen.pixel(3, 3), premultiplied(CARD, 0.5)?);
    Ok(())
}

#[test]
fn a_leaf_under_a_clipping_group_paints_like_its_commands_clipped() -> Result<(), TestError> {
    let clip = SceneRoundedRect::new(rect(5.0, 5.0, 20.0, 15.0), Corners::all(Dp::new(4.0)));
    let card = || fill(rect(0.0, 0.0, 40.0, 30.0), CARD);
    let grouped = tree([
        group(
            1,
            GroupValues {
                clip: Some(clip),
                ..GroupValues::default()
            },
        ),
        leaf(2, Some(1), vec![card()])?,
    ])?;
    let clipped = vec![
        DrawCommand::Save,
        DrawCommand::Clip {
            rect: clip.rect,
            corners: clip.corners.into(),
        },
        card(),
        DrawCommand::Restore,
    ];
    let screen = painted(&grouped)?;
    assert_eq!(
        screen.pixels(),
        painted(&tree([leaf(1, None, clipped)?])?)?.pixels()
    );
    assert_near(screen.pixel(4, 10), premultiplied(CARD, 0.0)?);
    assert_near(screen.pixel(10, 10), premultiplied(CARD, 1.0)?);
    Ok(())
}

#[test]
fn group_opacity_applies_once_to_overlapping_children() -> Result<(), TestError> {
    let commands = vec![
        DrawCommand::Opacity(0.5),
        fill(rect(2.0, 2.0, 12.0, 12.0), CARD),
        fill(rect(8.0, 8.0, 12.0, 12.0), CARD),
        DrawCommand::Restore,
    ];
    let screen = painted(&tree([leaf(1, None, commands)?])?)?;
    assert_near(screen.pixel(10, 10), premultiplied(CARD, 0.5)?);
    assert_near(screen.pixel(3, 3), premultiplied(CARD, 0.5)?);
    Ok(())
}

#[test]
fn a_layer_group_without_an_extent_paints_nothing() -> Result<(), TestError> {
    let commands = vec![
        DrawCommand::OpacityLayer {
            alpha: 0.5,
            bounds: rect(10.0, 10.0, 0.0, 0.0),
        },
        fill(rect(0.0, 0.0, 40.0, 30.0), CARD),
        DrawCommand::Restore,
    ];
    let screen = painted(&tree([leaf(1, None, commands)?])?)?;
    assert!(screen.pixels().iter().all(|pixel| pixel.alpha() == 0.0));
    Ok(())
}

#[test]
fn a_partial_repaint_matches_a_full_repaint_of_the_changed_scene() -> Result<(), TestError> {
    let scene = |x: f64| {
        tree([
            leaf(1, None, vec![fill(rect(0.0, 0.0, 40.0, 30.0), LIGHT)])?,
            insert_leaf(2, vec![fill(rect(x, 6.5, 9.25, 7.0), CARD)])?,
        ])
    };
    let mut screen = Screen::unscaled()?;
    screen.paint_all(&scene(3.0)?)?;
    screen.paint(&scene(17.5)?, Some(rect(3.0, 6.5, 23.75, 7.0)))?;
    assert_eq!(screen.pixels(), painted(&scene(17.5)?)?.pixels());
    Ok(())
}

fn insert_leaf(id: u64, commands: Vec<DrawCommand>) -> Result<Change, TestError> {
    let packet = Packet::new(Arc::from(commands))?;
    let index = u32::try_from(id - 1)?;
    Ok(insert(id, None, index, Node::Leaf(Content::Packet(packet))))
}

#[test]
fn a_group_whose_animated_opacity_overshoots_one_draws_unfaded() -> Result<(), TestError> {
    let overshot = GroupValues {
        opacity: 1.033,
        ..GroupValues::default()
    };
    let scene = tree([
        group(1, overshot),
        leaf(2, Some(1), vec![fill(rect(2.0, 2.0, 10.0, 10.0), CARD)])?,
    ])?;
    let screen = painted(&scene)?;
    assert_near(screen.pixel(5, 5), premultiplied(CARD, 1.0)?);
    assert_eq!(
        count_recorded(&screen.painter.failures, DrawFailure::NumberRange),
        0
    );
    Ok(())
}

#[test]
fn a_group_fading_in_with_an_overshooting_spring_shows_in_every_frame_beside_a_retained_leaf()
-> Result<(), TestError> {
    let scene = |opacity: f64| {
        tree([
            leaf(1, None, vec![fill(rect(2.0, 2.0, 10.0, 10.0), CARD)])?,
            group(
                2,
                GroupValues {
                    opacity,
                    ..GroupValues::default()
                },
            ),
            leaf(3, Some(2), vec![fill(rect(20.0, 2.0, 10.0, 10.0), LIGHT)])?,
        ])
    };
    let mut screen = Screen::unscaled()?;
    screen.paint_all(&scene(0.0)?)?;
    for opacity in [0.6, 0.97, 1.033, 1.012, 0.996, 1.004, 1.0] {
        screen.paint(&scene(opacity)?, Some(rect(20.0, 2.0, 10.0, 10.0)))?;
        assert_near(screen.pixel(5, 5), premultiplied(CARD, 1.0)?);
        assert_near(screen.pixel(25, 5), premultiplied(LIGHT, opacity.min(1.0))?);
    }
    Ok(())
}

#[test]
fn a_group_whose_animated_opacity_undershoots_zero_hides_its_opaque_leaf_over_a_retained_leaf()
-> Result<(), TestError> {
    let scene = |opacity: f64| {
        tree([
            leaf(1, None, vec![fill(rect(2.0, 2.0, 10.0, 10.0), LIGHT)])?,
            group(
                2,
                GroupValues {
                    opacity,
                    ..GroupValues::default()
                },
            ),
            leaf(3, Some(2), vec![fill(rect(2.0, 2.0, 10.0, 10.0), CARD)])?,
        ])
    };
    let mut screen = Screen::unscaled()?;
    screen.paint_all(&scene(0.0)?)?;
    screen.paint(&scene(-0.02)?, Some(rect(2.0, 2.0, 10.0, 10.0)))?;
    assert_near(screen.pixel(5, 5), premultiplied(LIGHT, 1.0)?);
    assert_eq!(
        count_recorded(&screen.painter.failures, DrawFailure::NumberRange),
        0
    );
    Ok(())
}

#[test]
fn a_fill_with_a_gradient_without_stops_is_left_out_as_such() -> Result<(), TestError> {
    let stopless = lavashell_core::gradient::Gradient::new(
        lavashell_core::gradient::GradientKind::Linear {
            from: Point::new(0.dp(), 0.dp()),
            to: Point::new(10.dp(), 0.dp()),
        },
        Vec::new(),
    );
    let screen = drawn(DrawCommand::Fill {
        shape: rect(2.0, 2.0, 10.0, 10.0).into(),
        brush: stopless.into(),
    })?;
    let failures = &screen.painter.failures;
    assert_eq!(
        count_recorded(failures, DrawFailure::GradientWithoutStops),
        1
    );
    assert_eq!(count_recorded(failures, DrawFailure::NumberRange), 0);
    Ok(())
}

#[test]
fn a_frame_without_damage_leaves_the_pixels_of_the_frame_before() -> Result<(), TestError> {
    let mut screen = Screen::unscaled()?;
    let first = tree([leaf(1, None, vec![fill(rect(2.0, 2.0, 9.0, 9.0), CARD)])?])?;
    screen.paint_all(&first)?;
    let before = screen.pixels().to_vec();
    let second = tree([leaf(1, None, vec![fill(rect(20.0, 2.0, 9.0, 9.0), LIGHT)])?])?;
    screen.paint(&second, None)?;
    assert_eq!(screen.pixels(), before);
    Ok(())
}

#[test]
fn a_stable_leaf_is_recorded_once_and_placed_from_the_packet_cache() -> Result<(), TestError> {
    let mut screen = Screen::unscaled()?;
    let scene = tree([leaf(1, None, vec![fill(rect(2.0, 2.0, 9.0, 9.0), CARD)])?])?;
    screen.paint_all(&scene)?;
    screen.paint_all(&scene)?;
    let stats = screen.painter.render_stats();
    assert_eq!((stats.cache_misses, stats.cache_hits), (1, 1));
    let changed = tree([leaf(1, None, vec![fill(rect(2.0, 2.0, 9.0, 9.0), LIGHT)])?])?;
    screen.paint_all(&changed)?;
    assert_eq!(screen.painter.render_stats().cache_misses, 2);
    assert_near(screen.pixel(5, 5), premultiplied(LIGHT, 1.0)?);
    Ok(())
}

#[test]
fn a_painter_without_packet_caching_records_a_stable_leaf_in_every_frame() -> Result<(), TestError>
{
    let mut screen = Screen::unscaled()?;
    let scene = tree([leaf(1, None, vec![fill(rect(2.0, 2.0, 9.0, 9.0), CARD)])?])?;
    screen.paint_all(&scene)?;
    screen.painter.set_packet_caching(PacketCaching::Disabled);
    screen.paint_all(&scene)?;
    screen.paint_all(&scene)?;
    let stats = screen.painter.render_stats();
    assert_eq!((stats.cache_misses, stats.cache_hits), (3, 0));
    assert_near(screen.pixel(5, 5), premultiplied(CARD, 1.0)?);
    Ok(())
}

#[test]
fn a_node_at_a_non_square_scale_is_drawn_at_the_scaled_pixels() -> Result<(), TestError> {
    let mut screen = Screen::new(20, 30, Affine::scale(2.0, 3.0))?;
    screen.paint_all(&tree([leaf(
        1,
        None,
        vec![fill(rect(1.0, 1.0, 2.0, 2.0), CARD)],
    )?])?)?;
    for (x, y, coverage) in [
        (2, 3, 1.0),
        (5, 8, 1.0),
        (1, 3, 0.0),
        (6, 3, 0.0),
        (2, 9, 0.0),
    ] {
        assert_near(screen.pixel(x, y), premultiplied(CARD, coverage)?);
    }
    Ok(())
}

#[test]
fn the_damage_of_a_scaled_frame_repaints_only_the_scaled_pixels() -> Result<(), TestError> {
    let mut screen = Screen::new(20, 30, Affine::scale(2.0, 3.0))?;
    screen.paint_all(&tree([leaf(
        1,
        None,
        vec![fill(rect(0.0, 0.0, 10.0, 10.0), CARD)],
    )?])?)?;
    let light = tree([leaf(
        1,
        None,
        vec![fill(rect(0.0, 0.0, 10.0, 10.0), LIGHT)],
    )?])?;
    screen.paint(&light, Some(rect(1.0, 1.0, 1.0, 1.0)))?;
    for (x, y, color) in [
        (2, 3, LIGHT),
        (3, 5, LIGHT),
        (1, 3, CARD),
        (4, 3, CARD),
        (2, 6, CARD),
    ] {
        assert_near(screen.pixel(x, y), premultiplied(color, 1.0)?);
    }
    Ok(())
}

#[test]
fn damage_beyond_the_scaled_buffer_repaints_nothing() -> Result<(), TestError> {
    let mut screen = Screen::new(20, 30, Affine::scale(2.0, 3.0))?;
    let first = tree([leaf(1, None, vec![fill(rect(0.0, 0.0, 10.0, 10.0), CARD)])?])?;
    screen.paint_all(&first)?;
    let before = screen.pixels().to_vec();
    let light = tree([leaf(
        1,
        None,
        vec![fill(rect(0.0, 0.0, 10.0, 10.0), LIGHT)],
    )?])?;
    screen.paint(&light, Some(rect(10.0, 10.0, 5.0, 5.0)))?;
    assert_eq!(screen.pixels(), before);
    Ok(())
}

#[test]
fn a_scale_beyond_the_range_of_finite_numbers_fails_the_frame() -> Result<(), TestError> {
    let mut screen = Screen::new(20, 30, Affine::scale(f64::MAX, f64::MAX))?;
    let card = tree([leaf(1, None, vec![fill(rect(1.0, 1.0, 2.0, 2.0), CARD)])?])?;
    assert!(matches!(
        screen.paint_all(&card),
        Err(TestError::Renderer(Error::Damage(_) | Error::Plan(_)))
    ));
    Ok(())
}

#[test]
fn strokes_follow_their_placement() -> Result<(), TestError> {
    let card = rect(10.0, 10.0, 20.0, 10.0);
    let stroked = |placement| -> Result<Screen, TestError> {
        let stroke = lavashell_core::prelude::Stroke::new(CARD, Dp::new(2.0))?.placement(placement);
        painted(&tree([leaf(
            1,
            None,
            vec![DrawCommand::Stroke {
                shape: card.into(),
                stroke,
            }],
        )?])?)
    };
    let covered = |screen: &Screen, x: u32| screen.pixel(x, 15).alpha();
    let inside = stroked(BorderPlacement::Inside)?;
    assert_eq!(
        [8, 9, 10, 11, 12].map(|x| covered(&inside, x)),
        [0.0, 0.0, 1.0, 1.0, 0.0]
    );
    let center = stroked(BorderPlacement::Center)?;
    assert_eq!(
        [8, 9, 10, 11].map(|x| covered(&center, x)),
        [0.0, 1.0, 1.0, 0.0]
    );
    let outside = stroked(BorderPlacement::Outside)?;
    assert_eq!(
        [7, 8, 9, 10].map(|x| covered(&outside, x)),
        [0.0, 1.0, 1.0, 0.0]
    );
    Ok(())
}

#[test]
fn four_radii_fill_round_only_their_own_corners() -> Result<(), TestError> {
    let card = SceneRoundedRect::new(
        rect(4.0, 4.0, 24.0, 20.0),
        Corners::new(Dp::new(8.0), Dp::ZERO, Dp::ZERO, Dp::ZERO),
    );
    let screen = painted(&tree([leaf(1, None, vec![fill(card, CARD)])?])?)?;
    assert_eq!(screen.pixel(4, 4).alpha(), 0.0);
    for (x, y) in [(27, 4), (27, 23), (4, 23)] {
        assert_near(screen.pixel(x, y), premultiplied(CARD, 1.0)?);
    }
    Ok(())
}

#[test]
fn a_fill_covers_the_card_and_leaves_the_hole_untouched() -> Result<(), TestError> {
    let outer = SceneRoundedRect::new(rect(2.0, 2.0, 30.0, 20.0), Corners::default());
    let hole = SceneRoundedRect::new(rect(10.0, 8.0, 10.0, 6.0), Corners::default());
    let screen = painted(&tree([leaf(
        1,
        None,
        vec![fill(outer.minus(hole), CARD)],
    )?])?)?;
    assert_near(screen.pixel(4, 4), premultiplied(CARD, 1.0)?);
    assert_near(screen.pixel(9, 10), premultiplied(CARD, 1.0)?);
    assert_eq!(screen.pixel(10, 8).alpha(), 0.0);
    assert_eq!(screen.pixel(19, 13).alpha(), 0.0);
    Ok(())
}

#[test]
fn an_outer_shadow_stays_outside_its_caster_and_an_inset_shadow_inside() -> Result<(), TestError> {
    let card = rect(12.0, 8.0, 16.0, 14.0);
    let cast = |inset: bool| -> Result<Screen, TestError> {
        let shadow =
            Shadow::new(CARD, Dp::new(2.0), Point::new(Dp::new(1.0), Dp::new(1.0)))?.inset(inset);
        painted(&tree([leaf(
            1,
            None,
            vec![DrawCommand::Shadow {
                shape: card.into(),
                shadow,
            }],
        )?])?)
    };
    let outer = cast(false)?;
    assert_eq!(outer.pixel(20, 15).alpha(), 0.0);
    assert!(outer.pixel(28, 15).alpha() > outer.pixel(32, 15).alpha());
    assert!(outer.pixel(32, 15).alpha() > 0.0);
    let inset = cast(true)?;
    assert_eq!(inset.pixel(10, 15).alpha(), 0.0);
    assert!(inset.pixel(12, 15).alpha() > inset.pixel(20, 15).alpha());
    Ok(())
}

#[test]
fn a_backdrop_blurs_the_pixels_below_it_and_leaves_later_content_sharp() -> Result<(), TestError> {
    let mut commands = (0..10)
        .map(|stripe| {
            let color = if stripe % 2 == 0 { CARD } else { LIGHT };
            fill(rect(f64::from(stripe) * 4.0, 0.0, 4.0, 30.0), color)
        })
        .collect::<Vec<_>>();
    commands.push(DrawCommand::Backdrop {
        shape: rect(8.0, 4.0, 24.0, 22.0).into(),
        effect: Backdrop::blur(Dp::new(3.0))?,
    });
    commands.push(fill(rect(30.0, 10.0, 2.0, 2.0), CARD));
    let screen = painted(&tree([leaf(1, None, commands)?])?)?;
    let sharp = premultiplied(CARD, 1.0)?;
    assert_near(screen.pixel(1, 15), sharp);
    let blurred = screen.pixel(17, 15);
    assert!(blurred.alpha() > 0.99 && (blurred.channels()[0] - sharp.channels()[0]).abs() > 1e-3);
    assert_near(screen.pixel(30, 10), sharp);
    Ok(())
}

fn square_contour(min: f64, max: f64) -> Result<Shape, TestError> {
    let corner = |x: f64, y: f64| Point::new(Dp::new(x), Dp::new(y));
    Ok(Shape::Contour(lavashell_core::shape::Polygon::new([
        corner(min, min),
        corner(max, min),
        corner(max, max),
        corner(min, max),
    ])?))
}

fn drawn(command: DrawCommand) -> Result<Screen, TestError> {
    painted(&tree([leaf(1, None, vec![command])?])?)
}

#[test]
fn contour_borders_follow_their_placement() -> Result<(), TestError> {
    let stroked = |placement| -> Result<Screen, TestError> {
        drawn(DrawCommand::Stroke {
            shape: square_contour(10.0, 26.0)?,
            stroke: lavashell_core::prelude::Stroke::new(CARD, Dp::new(2.0))?.placement(placement),
        })
    };
    let covered = |screen: &Screen, x: u32| screen.pixel(x, 18).alpha();
    let inside = stroked(BorderPlacement::Inside)?;
    assert_eq!(
        [8, 9, 10, 11, 12].map(|x| covered(&inside, x)),
        [0.0, 0.0, 1.0, 1.0, 0.0]
    );
    let center = stroked(BorderPlacement::Center)?;
    assert_eq!(
        [8, 9, 10, 11].map(|x| covered(&center, x)),
        [0.0, 1.0, 1.0, 0.0]
    );
    let outside = stroked(BorderPlacement::Outside)?;
    assert_eq!(
        [7, 8, 9, 10].map(|x| covered(&outside, x)),
        [0.0, 1.0, 1.0, 0.0]
    );
    Ok(())
}

#[test]
fn contour_shadows_spread_and_inset_around_the_outline() -> Result<(), TestError> {
    let cast = |inset: bool| -> Result<Screen, TestError> {
        let shadow = Shadow::new(CARD, Dp::ZERO, Point::default())?
            .spread(Dp::new(2.0))?
            .inset(inset);
        drawn(DrawCommand::Shadow {
            shape: square_contour(10.0, 26.0)?,
            shadow,
        })
    };
    let covered = |screen: &Screen, x: u32| screen.pixel(x, 18).alpha();
    let outer = cast(false)?;
    assert_eq!(
        [7, 8, 9, 10, 18].map(|x| covered(&outer, x)),
        [0.0, 1.0, 1.0, 0.0, 0.0]
    );
    let inset = cast(true)?;
    assert_eq!(
        [9, 10, 11, 12, 18].map(|x| covered(&inset, x)),
        [0.0, 1.0, 1.0, 0.0, 0.0]
    );
    Ok(())
}

#[test]
fn shadows_follow_the_outline_of_the_hole() -> Result<(), TestError> {
    let outer = SceneRoundedRect::new(rect(4.0, 4.0, 32.0, 22.0), Corners::default());
    let hole = SceneRoundedRect::new(rect(12.0, 10.0, 16.0, 10.0), Corners::default());
    let shadow = Shadow::new(CARD, Dp::new(1.5), Point::default())?;
    let screen = drawn(DrawCommand::Shadow {
        shape: outer.minus(hole),
        shadow,
    })?;
    assert_eq!(screen.pixel(8, 15).alpha(), 0.0);
    assert!(screen.pixel(12, 15).alpha() > screen.pixel(20, 15).alpha());
    assert!(screen.pixel(3, 15).alpha() > 0.0);
    Ok(())
}
