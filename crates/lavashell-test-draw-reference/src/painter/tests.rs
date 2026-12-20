// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    HostTarget, ReferenceBackend, ReferencePrecision, ReferencePrograms, register_reference_program,
};
use lavashell_draw::{
    BackdropBlur, BlurEdgeMode, CanvasBackend, DestinationBlur, DrawError, FrameDraft,
    FramePlanner, FrameSession, Group, ImageBrush, ImageHandle, ImageSampling, ImageSource,
    NonNegativeScalar, OutputColorSpace, Paint, PixelExtent, PixelRect, PositiveScalar, Program,
    ProgramCall, ProgramId, ProgramRegisteredTwice, ReadsCoverage, ReadsDestination, ReadsLayer,
    RoundedRect, ScalarError, UnitInterval, WorkingColor, WorkingImage, WorkingPixel,
};
use lavashell_store::Store;

struct Tint;

impl Program for Tint {
    type Parameters = [f32; 4];
    type Element = [f32; 4];
    type Reads = ReadsCoverage;
}

struct Gain;

impl Program for Gain {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsDestination;
}

struct LayerGain;

impl Program for LayerGain {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsLayer;
}

struct Blurred;

impl Program for Blurred {
    type Parameters = ();
    type Element = ();
    type Reads = ReadsDestination;
}

fn tint_call(additions: &[[f32; 4]]) -> ProgramCall<Tint> {
    ProgramCall::new(TINT, additions, ReadsCoverage)
}

fn gain_call(gain: f32) -> ProgramCall<Gain> {
    let below = ReadsDestination {
        reach: NonNegativeScalar::ZERO,
        blur: None,
    };
    ProgramCall::new([gain; 4], [], below)
}

fn gain(gains: &[f32; 4], input: WorkingPixel) -> [f64; 4] {
    let input = input.channels();
    [0, 1, 2, 3].map(|channel| input[channel] * f64::from(gains[channel]))
}

#[derive(Debug, thiserror::Error)]
enum ProgramTestFailure {
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    Scalar(#[from] ScalarError),
    #[error(transparent)]
    Programs(#[from] ProgramRegisteredTwice),
    #[error("the backend kept no root image of the frame")]
    NoRootImage,
    #[error("the process ran out of image ids")]
    NoImageId,
}

const TINT: [f32; 4] = [0.125, 0.25, 0.375, 0.5];

fn programs(
    register: impl FnOnce(&mut Store),
) -> Result<ReferencePrograms, ProgramRegisteredTwice> {
    let mut registered = Store::default();
    register(&mut registered);
    ReferencePrograms::registered_in(&registered)
}

fn registered_programs() -> Result<ReferencePrograms, ProgramRegisteredTwice> {
    programs(|registered| {
        register_reference_program::<Tint>(registered, |base, additions, _| {
            Ok(WorkingPixel::new([0, 1, 2, 3].map(|channel| {
                let added: f64 = (additions.iter())
                    .map(|addition| f64::from(addition[channel]))
                    .sum();
                f64::from(base[channel]) + added
            }))?)
        });
        register_reference_program::<Gain>(registered, |gains, _, site| {
            Ok(WorkingPixel::new(gain(gains, site.input()))?)
        });
        register_reference_program::<LayerGain>(registered, |gains, _, site| {
            Ok(WorkingPixel::new(gain(gains, site.input()))?)
        });
        register_reference_program::<Blurred>(registered, |(), _, site| Ok(site.input()));
    })
}

fn executed(
    programs: ReferencePrograms,
    record: impl FnOnce(&mut FrameDraft<'_>),
) -> Result<WorkingImage, ProgramTestFailure> {
    let extent = PixelExtent::new(16, 16)?;
    let mut session = FrameSession::default();
    let mut draft = session.begin(extent);
    record(&mut draft);
    let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
    let mut target = HostTarget::new(extent, OutputColorSpace::SrgbRgba8);
    let mut backend = ReferenceBackend::with_programs(ReferencePrecision::ExactF64, programs);
    let _completed_frame_is_not_needed = backend.execute_plan(&mut target, &plan)?;
    backend
        .root_image()
        .cloned()
        .ok_or(ProgramTestFailure::NoRootImage)
}

fn background() -> WorkingColor {
    WorkingColor::from_srgb_u8(30, 90, 200, 255)
}

fn channels(pixel: WorkingPixel) -> [f64; 4] {
    pixel.channels()
}

fn draw_stripes(draft: &mut FrameDraft<'_>) {
    draft.draw(|leaf| {
        for stripe in 0..4 {
            let left = f64::from(stripe) * 4.0;
            if let Ok(stripe) = PixelRect::from_edges(left, 0.0, left + 2.0, 16.0) {
                leaf.fill_rounded_rect(RoundedRect::sharp(stripe), Paint::solid(background()));
            }
        }
    });
}

fn over(source: [f64; 4], destination: [f64; 4], coverage: f64) -> [f64; 4] {
    let kept = 1.0 - source[3] * coverage;
    [0, 1, 2, 3].map(|channel| source[channel] * coverage + destination[channel] * kept)
}

#[test]
fn a_coverage_program_composites_its_output_over_the_destination_by_the_coverage_of_its_region()
-> Result<(), ProgramTestFailure> {
    let region = RoundedRect::sharp(PixelRect::from_edges(2.0, 2.0, 6.5, 6.0)?);
    let image = executed(registered_programs()?, |draft| {
        draft.clear(background());
        draft.draw(|leaf| leaf.run_program(region, tint_call(&[])));
    })?;
    let destination = channels(image.pixel(8, 3));
    let output = TINT.map(f64::from);
    let rounding_of_the_blend = 1e-15;
    let near = |found: [f64; 4], expected: [f64; 4]| {
        (found.iter().zip(expected))
            .all(|(found, expected)| (found - expected).abs() <= rounding_of_the_blend)
    };
    let inside = channels(image.pixel(3, 3));
    assert!(near(inside, over(output, destination, 1.0)), "{inside:?}");
    let edge = channels(image.pixel(6, 3));
    assert!(near(edge, over(output, destination, 0.5)), "{edge:?}");
    assert_eq!(channels(image.pixel(3, 1)), destination);
    Ok(())
}

#[test]
fn a_destination_program_reads_the_pixels_below_its_region() -> Result<(), ProgramTestFailure> {
    let region = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 16.0, 8.0)?);
    let image = executed(registered_programs()?, |draft| {
        draft.clear(background());
        draft.draw(|leaf| leaf.run_program(region, gain_call(0.5)));
    })?;
    let destination = channels(image.pixel(4, 12));
    assert_eq!(
        channels(image.pixel(4, 4)),
        destination.map(|channel| channel * 0.5)
    );
    Ok(())
}

#[test]
fn a_group_program_filters_the_layer_before_it_composites() -> Result<(), ProgramTestFailure> {
    let card = RoundedRect::sharp(PixelRect::from_edges(2.0, 2.0, 8.0, 8.0)?);
    let group = Group {
        program: Some(ProgramCall::<LayerGain>::new([0.5; 4], [], ReadsLayer::POINTWISE).into()),
        ..Group::with_opacity(UnitInterval::ONE)
    };
    let image = executed(registered_programs()?, |draft| {
        draft.draw(|leaf| {
            leaf.grouped(group, |grouped| {
                grouped.fill_rounded_rect(card, Paint::solid(background()));
            });
        });
    })?;
    let layer = background().to_premultiplied().channels();
    assert_eq!(
        channels(image.pixel(4, 4)),
        layer.map(|channel| channel * 0.5)
    );
    assert_eq!(channels(image.pixel(10, 10)), [0.0; 4]);
    Ok(())
}

#[test]
fn a_program_that_is_not_registered_fails_the_frame() -> Result<(), ProgramTestFailure> {
    let region = RoundedRect::sharp(PixelRect::from_edges(2.0, 2.0, 6.0, 6.0)?);
    let drawn = executed(ReferencePrograms::default(), |draft| {
        draft.draw(|leaf| leaf.run_program(region, tint_call(&[])));
    });
    assert!(matches!(
        drawn,
        Err(ProgramTestFailure::Draw(DrawError::UnregisteredProgram { program }))
            if program == ProgramId::of::<Tint>()
    ));
    Ok(())
}

#[test]
fn a_program_reads_every_element_of_its_call() -> Result<(), ProgramTestFailure> {
    let region = RoundedRect::sharp(PixelRect::from_edges(0.0, 0.0, 16.0, 16.0)?);
    let additions = [[0.125, 0.0, 0.0, 0.25], [0.0, 0.125, 0.0, 0.125]];
    let image = executed(registered_programs()?, |draft| {
        draft.draw(|leaf| leaf.run_program(region, tint_call(&additions)));
    })?;
    assert_eq!(channels(image.pixel(4, 4)), [0.25, 0.375, 0.375, 0.875]);
    Ok(())
}

#[test]
fn a_blurred_destination_program_reads_what_a_backdrop_blur_of_its_blur_draws()
-> Result<(), ProgramTestFailure> {
    let sigma = PositiveScalar::new(2.0)?;
    let region = RoundedRect::sharp(PixelRect::from_edges(4.0, 4.0, 12.0, 12.0)?);
    let read = ReadsDestination {
        reach: NonNegativeScalar::new(6.0)?,
        blur: Some(DestinationBlur {
            sigma,
            edge: BlurEdgeMode::Clamp,
        }),
    };
    let through_program = executed(registered_programs()?, |draft| {
        draw_stripes(draft);
        draft.draw(|leaf| leaf.run_program(region, ProgramCall::<Blurred>::new((), [], read)));
    })?;
    let through_backdrop = executed(registered_programs()?, |draft| {
        draw_stripes(draft);
        draft.draw(|leaf| {
            leaf.backdrop_blur(BackdropBlur {
                region,
                sigma,
                edge_mode: BlurEdgeMode::Clamp,
                tint: None,
            });
        });
    })?;
    for (x, y) in [(5, 5), (8, 8), (11, 6)] {
        assert_eq!(
            through_program.pixel(x, y),
            through_backdrop.pixel(x, y),
            "({x}, {y})"
        );
    }
    assert_ne!(through_program.pixel(8, 8), through_program.pixel(9, 8));
    Ok(())
}

#[test]
fn a_destination_read_without_a_blur_reads_the_pixels_below_as_they_are()
-> Result<(), ProgramTestFailure> {
    let region = RoundedRect::sharp(PixelRect::from_edges(4.0, 4.0, 12.0, 12.0)?);
    let read = ReadsDestination {
        reach: NonNegativeScalar::new(6.0)?,
        blur: None,
    };
    let through_program = executed(registered_programs()?, |draft| {
        draw_stripes(draft);
        draft.draw(|leaf| leaf.run_program(region, ProgramCall::<Blurred>::new((), [], read)));
    })?;
    let stripes = executed(registered_programs()?, draw_stripes)?;
    for (x, y) in [(5, 5), (8, 8), (9, 8), (11, 6)] {
        assert_eq!(
            through_program.pixel(x, y),
            stripes.pixel(x, y),
            "({x}, {y})"
        );
    }
    Ok(())
}

#[test]
fn a_decoded_image_draws_its_texels_into_its_destination() -> Result<(), ProgramTestFailure> {
    let texels = [[0.25, 0.5, 0.75, 1.0], [0.75, 0.25, 0.5, 1.0]];
    let pixels = (texels.into_iter())
        .map(WorkingPixel::new)
        .collect::<Result<Vec<_>, _>>()?;
    let handle = ImageHandle::new(std::sync::Arc::new(WorkingImage::from_pixels(
        PixelExtent::new(2, 1)?,
        pixels,
    )?))
    .ok_or(ProgramTestFailure::NoImageId)?;
    let brush = ImageBrush {
        image: ImageSource::Decoded {
            image: handle,
            sampling: ImageSampling::Nearest,
        },
        source: PixelRect::from_edges(0.0, 0.0, 2.0, 1.0)?,
        destination: PixelRect::from_edges(4.0, 4.0, 8.0, 6.0)?,
    };
    let image = executed(ReferencePrograms::default(), |draft| {
        draft.draw(|leaf| leaf.draw_image(brush));
    })?;
    assert_eq!(channels(image.pixel(5, 5)), texels[0]);
    assert_eq!(channels(image.pixel(6, 4)), texels[1]);
    assert_eq!(channels(image.pixel(8, 4)), [0.0; 4]);
    Ok(())
}
