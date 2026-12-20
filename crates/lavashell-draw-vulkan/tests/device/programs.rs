// SPDX-License-Identifier: GPL-3.0-only
use super::{DualSourceBlending, VulkanTestFailure, on_test_device, parity_on, record, rounded};
use lavashell_draw::{
    AffineTransform, BlurEdgeMode, ContourField, DestinationBlur, DrawError, FillRule,
    FrameSession, Group, LayerProgramCall, LeafDraft, NonNegativeScalar, Paint, PathCommand,
    PathContour, PathData, PixelExtent, PixelRect, PositiveScalar, Program, ProgramCall,
    ProgramRegisteredTwice, ReadsCoverage, ReadsDestination, ReadsLayer, RoundedBox, RoundedRect,
    UnitInterval, VectorPoint, WorkingColor, WorkingPixel, register_program,
};
use lavashell_draw_glass::{BoxUnion, Optics, OutlineLens, RoundedLens, UnionLens};
use lavashell_enum_values::enum_with_values;
use lavashell_store::Store;
use lavashell_test_draw_reference::{ReferencePrograms, register_reference_program};
use std::sync::Arc;

enum_with_values! {
    #[derive(Clone, Copy, Debug)]
    pub(super) enum ProgramInput {
        Coverage,
        Destination,
        BlurredDestination,
    }

    pub(super) const ALL;
}

struct Displace;

impl Program for Displace {
    type Parameters = [f32; 2];
    type Element = [f32; 4];
    type Reads = ReadsDestination;
}

struct Invert;

impl Program for Invert {
    type Parameters = ();
    type Element = ();
    type Reads = ReadsDestination;
}

struct Tint;

impl Program for Tint {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsCoverage;
}

struct Dim;

impl Program for Dim {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsLayer;
}

pub(super) fn program_registrations() -> Store {
    let mut registered = Store::default();
    lavashell_draw_glass::register::register(&mut registered);
    lavashell_test_draw_glass_reference::register::register(&mut registered);
    super::coverage_programs::register(&mut registered);
    register_program::<Displace>(
        &mut registered,
        "
fn run_program(local: vec2<f32>) -> vec4<f32> {
    var added = vec4<f32>(0.0);
    for (var at = 0u; at < program_element_floats(); at += 4u) {
        added += vec4<f32>(program_element(at), program_element(at + 1u), program_element(at + 2u), program_element(at + 3u));
    }
    let shift = vec2<f32>(program_parameter(0u), program_parameter(1u));
    return program_input_at(local + shift) + added;
}
",
    );
    register_reference_program::<Displace>(&mut registered, |&[dx, dy], additions, site| {
        let local = site.local()?;
        let shifted = VectorPoint::new(local.x() + f64::from(dx), local.y() + f64::from(dy))?;
        let seen = site.input_at(shifted)?;
        Ok(WorkingPixel::new([0, 1, 2, 3].map(|channel| {
            let added: f64 = (additions.iter())
                .map(|addition| f64::from(addition[channel]))
                .sum();
            seen.channels()[channel] + added
        }))?)
    });
    register_program::<Invert>(
        &mut registered,
        "
fn run_program(local: vec2<f32>) -> vec4<f32> {
    let below = program_input();
    return vec4<f32>(vec3<f32>(below.a) - below.rgb, below.a);
}
",
    );
    register_reference_program::<Invert>(&mut registered, |(), _no_elements, site| {
        let [red, green, blue, alpha] = site.input().channels();
        Ok(WorkingPixel::new([
            alpha - red,
            alpha - green,
            alpha - blue,
            alpha,
        ])?)
    });
    register_program::<Tint>(
        &mut registered,
        "
fn run_program(local: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(program_parameter(0u), program_parameter(1u), program_parameter(2u), program_parameter(3u));
}
",
    );
    register_reference_program::<Tint>(&mut registered, |tint, _no_elements, _site| {
        Ok(WorkingPixel::new(tint.map(f64::from))?)
    });
    register_program::<Dim>(
        &mut registered,
        "
fn run_program(local: vec2<f32>) -> vec4<f32> {
    let amounts = vec4<f32>(program_parameter(0u), program_parameter(1u), program_parameter(2u), program_parameter(3u));
    return program_input() * amounts;
}
",
    );
    register_reference_program::<Dim>(&mut registered, |amounts, _no_elements, site| {
        let input = site.input().channels();
        Ok(WorkingPixel::new([0, 1, 2, 3].map(|channel| {
            input[channel] * f64::from(amounts[channel])
        }))?)
    });
    registered
}

pub(super) fn reference_programs() -> Result<ReferencePrograms, ProgramRegisteredTwice> {
    ReferencePrograms::registered_in(&program_registrations())
}

pub(super) struct ProgramsByInput {
    coverage: ProgramCall<Tint>,
    destination: ProgramCall<Invert>,
    blurred_destination: ProgramCall<Displace>,
}

impl ProgramsByInput {
    pub(super) fn new() -> Result<Self, DrawError> {
        Ok(Self {
            coverage: ProgramCall::new([0.1, 0.3, 0.2, 0.4], [], ReadsCoverage),
            destination: ProgramCall::new((), [], below()),
            blurred_destination: ProgramCall::new(
                [2.0, -1.0],
                [[0.05, 0.0, 0.1, 0.0]],
                blurred(Some(1.5), 3.0)?,
            ),
        })
    }

    pub(super) fn run(&self, leaf: &mut LeafDraft, region: RoundedRect, input: ProgramInput) {
        match input {
            ProgramInput::Coverage => leaf.run_program(region, self.coverage.clone()),
            ProgramInput::Destination => leaf.run_program(region, self.destination.clone()),
            ProgramInput::BlurredDestination => {
                leaf.run_program(region, self.blurred_destination.clone());
            }
        }
    }
}

pub(super) fn dimmed_layer() -> LayerProgramCall {
    ProgramCall::<Dim>::new([0.5, 0.75, 1.0, 0.8], [], ReadsLayer::POINTWISE).into()
}

fn below() -> ReadsDestination {
    ReadsDestination {
        reach: NonNegativeScalar::ZERO,
        blur: None,
    }
}

fn solid(r: u8, g: u8, b: u8, a: u8) -> Paint {
    Paint::solid(WorkingColor::from_srgb_u8(r, g, b, a))
}

fn blur(sigma: Option<f64>) -> Result<Option<DestinationBlur>, DrawError> {
    Ok(
        (sigma.map(PositiveScalar::new).transpose()?).map(|sigma| DestinationBlur {
            sigma,
            edge: BlurEdgeMode::Clamp,
        }),
    )
}

fn blurred(sigma: Option<f64>, reach: f64) -> Result<ReadsDestination, DrawError> {
    Ok(ReadsDestination {
        reach: NonNegativeScalar::new(reach)?,
        blur: blur(sigma)?,
    })
}

fn lens_box(edges: [f64; 4], radius: f64) -> Result<RoundedBox, DrawError> {
    RoundedBox::of(&rounded(edges, radius)?)
}

#[test]
fn vulkan_draws_the_glass_lenses_through_their_wgsl_bodies_like_their_rust_bodies()
-> Result<(), VulkanTestFailure> {
    let optics = Optics {
        refraction: NonNegativeScalar::new(6.0)?,
        dispersion: NonNegativeScalar::new(2.0)?,
        rim: NonNegativeScalar::new(0.6)?,
    };
    let bars = (0..12)
        .map(|bar| {
            let left = f64::from(bar) * 8.0 + 1.0;
            rounded([left, 2.0, left + 4.0, 62.0], 1.5)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let regions = (
        rounded([6.0, 6.0, 42.0, 28.0], 9.0)?,
        rounded([6.0, 36.0, 42.0, 58.0], 6.0)?,
    );
    let members = [lens_box([66.0, 8.0, 88.0, 30.0], 8.0)?];
    let union = BoxUnion {
        first: lens_box([50.0, 10.0, 72.0, 26.0], 7.0)?,
        rest: &members,
        spacing: NonNegativeScalar::new(4.0)?,
        extent: PixelRect::from_edges(48.0, 6.0, 90.0, 32.0)?,
    };
    let union_region = rounded([48.0, 6.0, 90.0, 32.0], 4.0)?;
    let corners = [[52.0, 38.0], [88.0, 40.0], [80.0, 60.0], [56.0, 56.0]]
        .map(|[x, y]| VectorPoint::new(x, y))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let outline = ContourField::new(&corners);
    let outline_region = rounded([52.0, 38.0, 88.0, 60.0], 0.0)?;
    let calls = (
        RoundedLens::call(optics, RoundedBox::of(&regions.0)?, blur(Some(2.0))?)?,
        RoundedLens::call(optics, RoundedBox::of(&regions.1)?, blur(None)?)?,
        UnionLens::call(optics, union, blur(Some(1.5))?)?,
        OutlineLens::call(
            optics,
            &outline,
            NonNegativeScalar::new(12.0)?,
            blur(Some(3.0))?,
        )?,
    );
    let fade = Group::with_opacity(UnitInterval::new(0.6)?);
    for dual_source in DualSourceBlending::ALL {
        on_test_device(dual_source, |test_device| {
            let mut session = FrameSession::default();
            let scene = record(&mut session, PixelExtent::new(96, 64)?, |draft| {
                draft.draw(|leaf| {
                    for (at, bar) in bars.iter().enumerate() {
                        let shade = if at % 2 == 0 { 240 } else { 40 };
                        leaf.fill_rounded_rect(*bar, solid(shade, 255 - shade, 120, 255));
                    }
                    leaf.run_program(regions.0, calls.0.clone());
                    leaf.grouped(fade.clone(), |faded| {
                        faded.fill_rounded_rect(regions.1, solid(250, 240, 90, 120));
                        faded.run_program(regions.1, calls.1.clone());
                    });
                    leaf.run_program(union_region, calls.2.clone());
                    leaf.run_program(outline_region, calls.3.clone());
                });
            });
            parity_on(test_device, scene)?
                .assert_within_bounds(&format!("glass with {dual_source:?} dual source"));
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn vulkan_lights_the_glass_rim_over_transparent_translucent_and_opaque_backdrops_like_the_reference()
-> Result<(), VulkanTestFailure> {
    let optics = Optics {
        refraction: NonNegativeScalar::new(4.0)?,
        dispersion: NonNegativeScalar::new(1.0)?,
        rim: NonNegativeScalar::new(1.0)?,
    };
    let lenses = [6.0, 38.0, 70.0].map(|left| rounded([left, 8.0, left + 24.0, 40.0], 8.0));
    let lenses = lenses.into_iter().collect::<Result<Vec<_>, _>>()?;
    let calls = (lenses.iter())
        .map(|lens| RoundedLens::call(optics, RoundedBox::of(lens)?, None))
        .collect::<Result<Vec<_>, _>>()?;
    let backdrop = |left: f64, alpha: u8| -> Result<(RoundedRect, Paint), DrawError> {
        Ok((
            rounded([left, 4.0, left + 28.0, 44.0], 0.0)?,
            solid(90, 200, 160, alpha),
        ))
    };
    let backdrops = [backdrop(36.0, 128)?, backdrop(68.0, 255)?];
    for dual_source in DualSourceBlending::ALL {
        on_test_device(dual_source, |test_device| {
            let mut session = FrameSession::default();
            let mut draft = session.begin(PixelExtent::new(100, 48)?);
            draft.clear(WorkingColor::TRANSPARENT);
            draft.draw(|leaf| {
                for (region, paint) in &backdrops {
                    leaf.fill_rounded_rect(*region, paint.clone());
                }
                for (lens, call) in lenses.iter().zip(&calls) {
                    leaf.run_program(*lens, call.clone());
                }
            });
            parity_on(test_device, draft.finish_borrowed())?.assert_within_bounds(&format!(
                "glass rim over transparent, translucent and opaque backdrops with {dual_source:?} dual source"
            ));
            Ok(())
        })?;
    }
    Ok(())
}

fn polygon_contour(corners: [[f64; 2]; 4]) -> Result<PathContour, DrawError> {
    let mut commands = (corners.iter())
        .enumerate()
        .map(|(at, &[x, y])| {
            let corner = VectorPoint::new(x, y)?;
            Ok(if at == 0 {
                PathCommand::MoveTo(corner)
            } else {
                PathCommand::LineTo(corner)
            })
        })
        .collect::<Result<Vec<_>, DrawError>>()?;
    commands.push(PathCommand::Close);
    Ok(PathContour::new(commands))
}

fn map_blocks() -> Result<PathData, DrawError> {
    let blocks = (0..17_u32)
        .flat_map(|column| (0..7_u32).map(move |row| (column, row)))
        .map(|(column, row)| {
            let x = f64::from(column) * 23.7 - 6.3;
            let y = f64::from(row) * 21.9 - 4.1 + f64::from(column) * 1.9;
            polygon_contour([
                [x, y],
                [x + 18.2, y - 3.1],
                [x + 21.4, y + 15.6],
                [x + 3.3, y + 18.8],
            ])
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PathData::from_contours(blocks))
}

fn map_river() -> Result<PathData, DrawError> {
    let at = |x, y| VectorPoint::new(x, y);
    Ok(PathData::from_contours(vec![PathContour::new(vec![
        PathCommand::MoveTo(at(-4.0, 92.3)?),
        PathCommand::CubicTo(at(96.1, 70.4)?, at(210.7, 118.9)?, at(388.2, 80.6)?),
        PathCommand::LineTo(at(388.2, 104.1)?),
        PathCommand::CubicTo(at(214.3, 140.2)?, at(92.8, 96.7)?, at(-4.0, 116.8)?),
        PathCommand::Close,
    ])]))
}

#[test]
fn vulkan_draws_a_glass_dock_over_a_map_of_wide_paths_like_the_reference()
-> Result<(), VulkanTestFailure> {
    let optics = Optics {
        refraction: NonNegativeScalar::new(5.0)?,
        dispersion: NonNegativeScalar::new(1.5)?,
        rim: NonNegativeScalar::new(0.5)?,
    };
    let (blocks, river) = (Arc::new(map_blocks()?), Arc::new(map_river()?));
    let left = rounded([6.3, 98.6, 70.9, 122.4], 11.9)?;
    let members = [
        lens_box([168.4, 99.1, 196.2, 121.7], 11.3)?,
        lens_box([200.6, 99.1, 228.4, 121.7], 11.3)?,
    ];
    let union = BoxUnion {
        first: lens_box([136.2, 99.1, 164.0, 121.7], 11.3)?,
        rest: &members,
        spacing: NonNegativeScalar::new(4.0)?,
        extent: PixelRect::from_edges(134.0, 97.0, 230.6, 123.8)?,
    };
    let union_region = rounded([134.0, 97.0, 230.6, 123.8], 12.0)?;
    let calls = (
        RoundedLens::call(optics, RoundedBox::of(&left)?, blur(Some(3.0))?)?,
        UnionLens::call(optics, union, blur(Some(2.5))?)?,
    );
    for dual_source in DualSourceBlending::ALL {
        on_test_device(dual_source, |test_device| {
            let mut session = FrameSession::default();
            let scene = record(&mut session, PixelExtent::new(384, 128)?, |draft| {
                draft.draw(|leaf| {
                    leaf.fill_path(
                        Arc::clone(&blocks),
                        FillRule::NonZero,
                        solid(44, 50, 66, 255),
                    );
                    leaf.fill_path(
                        Arc::clone(&river),
                        FillRule::EvenOdd,
                        solid(10, 70, 110, 230),
                    );
                    leaf.run_program(left, calls.0.clone());
                    leaf.fill_rounded_rect(left, solid(250, 250, 255, 40));
                    leaf.run_program(union_region, calls.1.clone());
                    leaf.fill_rounded_rect(union_region, solid(250, 250, 255, 40));
                });
            });
            parity_on(test_device, scene)?.assert_within_bounds(&format!(
                "glass dock over a map with {dual_source:?} dual source"
            ));
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn vulkan_runs_a_program_under_a_transform_and_a_group_program_like_their_rust_bodies()
-> Result<(), VulkanTestFailure> {
    let turn = AffineTransform::translation(30.0, 2.0)?.concat(AffineTransform::rotation(0.5)?)?;
    let shift = [3.5, -2.25];
    let shifted = ProgramCall::<Displace>::new(
        shift,
        [[0.05, 0.0, 0.1, 0.0], [0.0, 0.08, 0.0, 0.0]],
        blurred(None, f64::from(shift[0]).hypot(f64::from(shift[1])))?,
    );
    let inverted = ProgramCall::<Invert>::new((), [], below());
    let tinted = ProgramCall::<Tint>::new([0.1, 0.3, 0.2, 0.4], [], ReadsCoverage);
    let dim = Group {
        program: Some(dimmed_layer()),
        blur: Some(PositiveScalar::new(1.5)?),
        ..Group::with_opacity(UnitInterval::ONE)
    };
    let (card, stripe, window) = (
        rounded([4.0, 6.0, 40.0, 58.0], 6.0)?,
        rounded([20.0, 2.0, 30.0, 62.0], 2.0)?,
        rounded([2.0, 4.0, 26.0, 22.0], 5.0)?,
    );
    let clip = rounded([0.0, 0.0, 60.0, 40.0], 8.0)?;
    let (low_left, low_right) = (
        rounded([2.0, 44.0, 30.0, 62.0], 4.0)?,
        rounded([34.0, 44.0, 62.0, 62.0], 9.0)?,
    );
    for dual_source in DualSourceBlending::ALL {
        on_test_device(dual_source, |test_device| {
            let mut session = FrameSession::default();
            let scene = record(&mut session, PixelExtent::new(64, 64)?, |draft| {
                draft.draw(|leaf| {
                    leaf.fill_rounded_rect(card, solid(60, 110, 240, 255));
                    leaf.fill_rounded_rect(stripe, solid(240, 90, 60, 200));
                    leaf.clipped(clip, |clipped| {
                        clipped.transformed(turn, |turned| {
                            turned.run_program(window, ProgramCall::clone(&shifted));
                        });
                    });
                    leaf.run_program(low_left, inverted.clone());
                    leaf.run_program(low_right, tinted.clone());
                    leaf.grouped(dim.clone(), |dimmed| {
                        dimmed.fill_rounded_rect(stripe, solid(250, 240, 90, 220));
                        dimmed.fill_rounded_rect(window, solid(90, 220, 140, 180));
                    });
                });
            });
            parity_on(test_device, scene)?
                .assert_within_bounds(&format!("programs with {dual_source:?} dual source"));
            Ok(())
        })?;
    }
    Ok(())
}
