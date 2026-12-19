// SPDX-License-Identifier: GPL-3.0-only
use super::*;
use lavashell_draw::{Program, ReadsCoverage};

struct Sheen;

impl Program for Sheen {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsCoverage;
}

fn sheen(id: u32, [left, top, right, bottom]: [u32; 4]) -> Result<TestPiece, DrawError> {
    let [left, top, right, bottom] = [left, top, right, bottom].map(f64::from);
    Ok(TestPiece {
        piece: RunPiece {
            coverage: Coverage::Shared,
            blend: PieceBlend::Batch,
            source: PieceSource::Program(ProgramId::of::<Sheen>()),
            drawn_bounds: None,
            range: RangeId::Frame,
            instances: id..id + 1,
            needs: ShaderFeatures::default(),
        },
        drawn: DrawnQuads::One(PixelRect::from_edges(left, top, right, bottom)?),
    })
}

#[test]
fn coverage_program_pieces_share_one_run_and_leave_earlier_runs_open_to_later_pieces()
-> Result<(), RunTestFailure> {
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, batch, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, batch, sheen(1, [20, 0, 30, 10])?);
    add_piece(&mut pass, batch, glyph(2, 0, [40, 0, 50, 10])?);
    add_piece(&mut pass, batch, sheen(3, [60, 0, 70, 10])?);
    let planned = planned(&mut pass)?;
    assert_eq!(planned.drawn()?, pieces(&[&[0, 2], &[1, 3]]));
    assert_eq!(
        (planned.draw_runs())
            .map(|run| (run.shading, run.mask, run.image.clone()))
            .collect::<Vec<_>>(),
        [
            (
                Shading::Built(Brushing::Glyph, ShaderGroup::full()),
                Some(AtlasPage {
                    format: AtlasFormat::R8,
                    index: 0,
                }),
                None
            ),
            (
                Shading::Program(ProgramId::of::<Sheen>(), ProgramBrushing::Covered),
                None,
                None
            ),
        ]
    );
    Ok(())
}

#[test]
fn a_piece_drawn_over_a_coverage_program_piece_opens_a_run_after_it() -> Result<(), RunTestFailure>
{
    let mut pass = default_pass()?;
    let batch = pass.start_batch(BlendMode::SrcOver, None);
    add_piece(&mut pass, batch, glyph(0, 0, [0, 0, 10, 10])?);
    add_piece(&mut pass, batch, sheen(1, [0, 0, 30, 10])?);
    add_piece(&mut pass, batch, glyph(2, 0, [20, 0, 30, 10])?);
    assert_eq!(drawn(&mut pass)?, pieces(&[&[0], &[1], &[2]]));
    Ok(())
}
