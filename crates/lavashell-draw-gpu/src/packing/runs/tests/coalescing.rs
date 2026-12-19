// SPDX-License-Identifier: GPL-3.0-only
mod workload;

use super::*;
use crate::uploaded_images::{ImageKey, ImageLevels};
use lavashell_draw::{ExternalImageId, ImageHandle, Program, ReadsCoverage, WorkingImage};
use lavashell_draw_shaders::{Brushing, ExternalBrushing, MenuGroup, ProgramBrushing};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
enum CoalesceTestFailure {
    #[error(transparent)]
    Run(#[from] RunTestFailure),
    #[error(transparent)]
    Draw(#[from] DrawError),
    #[error(transparent)]
    IntegerRange(#[from] TryFromIntError),
    #[error("the process has used up its image ids")]
    ImageIdsUsedUp,
}

struct CoalesceProgram;

impl Program for CoalesceProgram {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsCoverage;
}

fn page(format: AtlasFormat, index: usize) -> AtlasPage {
    AtlasPage { format, index }
}

fn brushed_piece(
    id: u32,
    mask: Option<AtlasPage>,
    image: Option<ImageTexture<StandInSampling>>,
    needs: ShaderFeatures,
    [left, top, right, bottom]: [u32; 4],
) -> Result<TestPiece, DrawError> {
    let [left, top, right, bottom] = [left, top, right, bottom].map(f64::from);
    Ok(TestPiece {
        piece: RunPiece {
            coverage: Coverage::Shared,
            blend: PieceBlend::Batch,
            source: PieceSource::Brushed { mask, image },
            drawn_bounds: None,
            range: RangeId::Frame,
            instances: id..id + 1,
            needs,
        },
        drawn: DrawnQuads::One(PixelRect::from_edges(left, top, right, bottom)?),
    })
}

fn planned_specialized(
    pass: &mut PassPieces<StandInSampling>,
) -> Result<PlannedPass, RunTestFailure> {
    let partition = Partition::specialized();
    let mut routing = PieceRouting {
        partition: &partition,
        workload: None,
    };
    planned_by(pass, &mut routing)
}

#[test]
fn solid_shape_partial_rects_and_axis_rounded_coalesce_in_either_order()
-> Result<(), RunTestFailure> {
    let partial = ShaderFeatures::new([ShaderFeature::PartialCoverage]);
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]);

    let mut partial_first = default_pass()?;
    let batch = partial_first.start_batch(BlendMode::SrcOver, None);
    add_piece(
        &mut partial_first,
        batch,
        brushed_piece(0, None, None, partial, [0, 0, 100, 80])?,
    );
    add_piece(
        &mut partial_first,
        batch,
        brushed_piece(1, None, None, axis, [0, 0, 100, 80])?,
    );
    add_piece(
        &mut partial_first,
        batch,
        brushed_piece(2, None, None, partial, [10, 10, 90, 70])?,
    );

    let planned = planned_specialized(&mut partial_first)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 1, 2]]));
    let runs: Vec<_> = planned.draw_runs().collect();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0].shading,
        Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group())
    );
    assert_eq!(runs[0].mask, None);
    assert_eq!(runs[0].image, None);

    let mut axis_first = default_pass()?;
    let batch = axis_first.start_batch(BlendMode::SrcOver, None);
    add_piece(
        &mut axis_first,
        batch,
        brushed_piece(0, None, None, axis, [0, 0, 100, 80])?,
    );
    add_piece(
        &mut axis_first,
        batch,
        brushed_piece(1, None, None, partial, [10, 10, 90, 70])?,
    );
    let planned_axis_first = planned_specialized(&mut axis_first)?;
    assert_eq!(planned_axis_first.drawn()?, pieces(&[&[0, 1]]));
    let axis_runs: Vec<_> = planned_axis_first.draw_runs().collect();
    assert_eq!(axis_runs.len(), 1);
    assert_eq!(
        axis_runs[0].shading,
        Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group())
    );
    Ok(())
}

#[test]
fn full_cover_shape_rects_stay_in_rects_and_never_promote_into_axis_rounded()
-> Result<(), RunTestFailure> {
    let plain = ShaderFeatures::default();
    let partial = ShaderFeatures::new([ShaderFeature::PartialCoverage]);
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]);
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(
        &mut pass,
        batch,
        brushed_piece(0, None, None, plain, [0, 0, 100, 80])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(1, None, None, axis, [110, 0, 190, 80])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(2, None, None, partial, [110, 0, 190, 80])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(3, None, None, plain, [200, 0, 300, 80])?,
    );
    let planned = planned_specialized(&mut pass)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 3], &[1, 2]]));
    let shadings: Vec<_> = planned.draw_runs().map(|run| run.shading).collect();
    assert_eq!(
        shadings,
        [
            Shading::Built(Brushing::Shape, MenuGroup::Rects.group()),
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
        ]
    );
    Ok(())
}

#[test]
fn ramp_glyph_and_glyph_ramp_stay_separate_from_shape_and_between_partial_rects_and_axis_rounded()
-> Result<(), RunTestFailure> {
    let r8 = page(AtlasFormat::R8, 0);
    let ramp = ImageTexture::Atlas(page(AtlasFormat::Rgba16F, 0));
    let partial = ShaderFeatures::new([ShaderFeature::PartialCoverage]);
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]);
    let specs = [
        (None, None, partial),
        (None, None, axis),
        (None, Some(ramp.clone()), partial),
        (None, Some(ramp.clone()), axis),
        (Some(r8), None, partial),
        (Some(r8), None, axis),
        (Some(r8), Some(ramp.clone()), partial),
        (Some(r8), Some(ramp), axis),
    ];

    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    for (index, (mask, image, needs)) in specs.into_iter().enumerate() {
        let id = u32::try_from(index)?;
        let left = id * 30;
        add_piece(
            &mut pass,
            batch,
            brushed_piece(id, mask, image, needs, [left, 0, left + 20, 20])?,
        );
    }

    let planned = planned_specialized(&mut pass)?;
    assert_eq!(
        planned.drawn()?,
        pieces(&[&[0, 1], &[2], &[3], &[4], &[5], &[6], &[7]])
    );
    let shadings: Vec<_> = planned.draw_runs().map(|run| run.shading).collect();
    assert_eq!(
        shadings,
        [
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Ramp, MenuGroup::PartialRects.group()),
            Shading::Built(Brushing::Ramp, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Glyph, MenuGroup::PartialRects.group()),
            Shading::Built(Brushing::Glyph, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::GlyphRamp, MenuGroup::PartialRects.group()),
            Shading::Built(Brushing::GlyphRamp, MenuGroup::AxisRounded.group()),
        ]
    );
    Ok(())
}

#[test]
fn different_mask_atlas_pages_never_coalesce_into_one_run() -> Result<(), RunTestFailure> {
    let r8 = page(AtlasFormat::R8, 0);
    let r16f = page(AtlasFormat::R16F, 0);
    let r8_second = page(AtlasFormat::R8, 1);
    let plain = ShaderFeatures::default();

    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    for (index, mask) in [r8, r16f, r8_second, r8].into_iter().enumerate() {
        let id = u32::try_from(index)?;
        let left = id * 30;
        add_piece(
            &mut pass,
            batch,
            brushed_piece(id, Some(mask), None, plain, [left, 0, left + 20, 20])?,
        );
    }

    let planned = planned_specialized(&mut pass)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 3], &[1], &[2]]));
    let masks: Vec<_> = planned.draw_runs().map(|run| run.mask).collect();
    assert_eq!(masks, [Some(r8), Some(r16f), Some(r8_second)]);
    Ok(())
}

#[test]
fn analytical_gradient_never_coalesces_with_solid_shape_or_ramp_under_specialized_or_full_partition()
-> Result<(), RunTestFailure> {
    let ramp = ImageTexture::Atlas(page(AtlasFormat::Rgba16F, 0));
    let plain = ShaderFeatures::default();
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]);
    let gradient = ShaderFeatures::new([ShaderFeature::Gradient]);

    for use_full in [false, true] {
        for order in [
            [(None, gradient), (Some(ramp.clone()), plain)],
            [(Some(ramp.clone()), plain), (None, gradient)],
        ] {
            let mut pass = default_pass()?;
            let batch = pass.start_batch(BlendMode::SrcOver, None);
            for (index, (image, needs)) in order.into_iter().enumerate() {
                let id = u32::try_from(index)?;
                let left = id * 50;
                add_piece(
                    &mut pass,
                    batch,
                    brushed_piece(id, None, image, needs, [left, 0, left + 40, 40])?,
                );
            }
            let planned_pass = if use_full {
                planned(&mut pass)?
            } else {
                planned_specialized(&mut pass)?
            };
            assert_eq!(planned_pass.drawn()?, pieces(&[&[0], &[1]]));
        }
    }

    let partial = ShaderFeatures::new([ShaderFeature::PartialCoverage]);
    let mut solid_and_grad = default_pass()?;
    let batch = solid_and_grad.start_batch(BlendMode::SrcOver, None);
    for (index, needs) in [partial, gradient, axis].into_iter().enumerate() {
        let id = u32::try_from(index)?;
        let left = id * 50;
        add_piece(
            &mut solid_and_grad,
            batch,
            brushed_piece(id, None, None, needs, [left, 0, left + 40, 40])?,
        );
    }
    let planned_solid_grad = planned_specialized(&mut solid_and_grad)?;
    assert_eq!(planned_solid_grad.drawn()?, pieces(&[&[0, 2], &[1]]));
    let shadings: Vec<_> = planned_solid_grad
        .draw_runs()
        .map(|run| run.shading)
        .collect();
    assert_eq!(
        shadings,
        [
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Shape, MenuGroup::RectGradients.group()),
        ]
    );
    Ok(())
}

#[test]
fn uploaded_images_external_images_and_programs_never_coalesce_with_solid_shapes()
-> Result<(), CoalesceTestFailure> {
    let plain = ShaderFeatures::default();
    let partial = ShaderFeatures::new([ShaderFeature::PartialCoverage]);
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]);
    let pixels = WorkingImage::transparent(PixelExtent::new(1, 1)?);
    let handle = ImageHandle::new(Arc::new(pixels)).ok_or(CoalesceTestFailure::ImageIdsUsedUp)?;
    let uploaded = ImageTexture::Uploaded(ImageKey {
        id: handle.id(),
        levels: ImageLevels::Base,
    });
    let external = ImageTexture::External {
        image: ExternalImageId::unique(),
        sampling: StandInSampling::Decoded,
    };

    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(
        &mut pass,
        batch,
        brushed_piece(0, None, None, partial, [0, 0, 20, 20])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(1, None, Some(uploaded), plain, [30, 0, 50, 20])?,
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(2, None, Some(external), plain, [60, 0, 80, 20])?,
    );
    add_piece(
        &mut pass,
        batch,
        TestPiece {
            piece: RunPiece {
                coverage: Coverage::Shared,
                blend: PieceBlend::Batch,
                source: PieceSource::Program(ProgramId::of::<CoalesceProgram>()),
                drawn_bounds: None,
                range: RangeId::Frame,
                instances: 3..4,
                needs: plain,
            },
            drawn: DrawnQuads::One(PixelRect::from_edges(90.0, 0.0, 110.0, 20.0)?),
        },
    );
    add_piece(
        &mut pass,
        batch,
        brushed_piece(4, None, None, axis, [120, 0, 140, 20])?,
    );

    let planned = planned_specialized(&mut pass)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 4], &[1], &[2], &[3]]));
    let shadings: Vec<_> = planned.draw_runs().map(|run| run.shading).collect();
    assert_eq!(
        shadings,
        [
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Image, MenuGroup::Rects.group()),
            Shading::External(ExternalBrushing::Image, StandInSampling::Decoded),
            Shading::Program(ProgramId::of::<CoalesceProgram>(), ProgramBrushing::Covered),
        ]
    );
    Ok(())
}

#[test]
fn overlapping_intervening_incompatible_runs_preserve_exact_painters_order()
-> Result<(), RunTestFailure> {
    let r8 = page(AtlasFormat::R8, 0);
    let plain = ShaderFeatures::default();
    let partial = ShaderFeatures::new([ShaderFeature::PartialCoverage]);
    let axis = ShaderFeatures::new([ShaderFeature::AxisRounded]);
    let paths = ShaderFeatures::new([ShaderFeature::Paths]);

    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    let specs = [
        (None, partial, [0, 0, 80, 80]),
        (Some(r8), plain, [20, 20, 60, 60]),
        (None, axis, [30, 30, 70, 70]),
        (None, paths, [40, 40, 90, 90]),
        (None, partial, [50, 50, 85, 85]),
        (None, axis, [200, 0, 240, 40]),
    ];
    for (index, (mask, needs, bounds)) in specs.into_iter().enumerate() {
        add_piece(
            &mut pass,
            batch,
            brushed_piece(u32::try_from(index)?, mask, None, needs, bounds)?,
        );
    }

    let planned = planned_specialized(&mut pass)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 5], &[1], &[2], &[3], &[4]]));
    let groups: Vec<_> = planned.draw_runs().map(|run| run.shading).collect();
    assert_eq!(
        groups,
        [
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Glyph, MenuGroup::Rects.group()),
            Shading::Built(Brushing::Shape, MenuGroup::AxisRounded.group()),
            Shading::Built(Brushing::Shape, MenuGroup::Paths.group()),
            Shading::Built(Brushing::Shape, MenuGroup::PartialRects.group()),
        ]
    );
    Ok(())
}
