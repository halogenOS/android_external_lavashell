// SPDX-License-Identifier: GPL-3.0-only
use crate::source_filters::register_source_filter;
use crate::stretch::StretchProgram;
use lavashell_core::prelude::*;
use lavashell_core::units::NonNegativeDp;
use lavashell_draw::{
    Program, ProgramError, ProgramId, ReadsLayer, VectorPoint, WorkingPixel, register_program,
};
use lavashell_store::Store;
use lavashell_test_draw_reference::register_reference_program;

pub const DIMMED: SourceFilterId = SourceFilterId(5);

pub struct Dim;

impl Program for Dim {
    type Parameters = [f32; 4];
    type Element = ();
    type Reads = ReadsLayer;
}

fn decode_dim(parameters: &[f64]) -> Result<[f32; 4], ProgramError> {
    match parameters {
        &[amount] => Ok([lavashell_draw::narrow_f64_to_f32(amount)?; 4]),
        _ => Err(ProgramError::parameters(
            ProgramId::of::<Dim>(),
            1,
            parameters.len(),
        )),
    }
}

pub fn register_dim_filter(registered: &mut Store) {
    register_source_filter::<Dim>(registered, DIMMED, decode_dim);
}

pub fn register_dim(registered: &mut Store) {
    register_dim_filter(registered);
    register_program::<Dim>(registered, "");
    register_reference_program::<Dim>(registered, |amounts, _, site| {
        let input = site.input().channels();
        Ok(WorkingPixel::new([0, 1, 2, 3].map(|channel| {
            input[channel] * f64::from(amounts[channel])
        }))?)
    });
}

pub fn register_stretch_reference(registered: &mut Store) {
    register_reference_program::<StretchProgram>(registered, |parameters, _no_elements, site| {
        let local = site.local()?;
        let [x, y] = parameters.source_point([local.x(), local.y()]);
        Ok(site.input_at(VectorPoint::new(x, y)?)?)
    });
}

#[must_use]
pub fn filtered_card(filter: SourceFilterId) -> Vec<DrawCommand> {
    let whole = Rect::new(Dp::ZERO, Dp::ZERO, 40.dp(), 30.dp());
    let layer = DrawCommand::EffectLayer {
        bounds: whole,
        blend: BlendMode::SourceOver,
        blur: NonNegativeDp::ZERO,
        filter: Some(SourceFilter {
            id: filter,
            parameters: vec![0.5],
            outset: NonNegativeDp::ZERO,
        }),
    };
    let card = DrawCommand::Fill {
        shape: Rect::new(4.dp(), 4.dp(), 10.dp(), 10.dp()).into(),
        brush: Color::WHITE.into(),
    };
    vec![layer, card, DrawCommand::Restore]
}
