// SPDX-License-Identifier: GPL-3.0-only
use lavashell_core::scene::tree::{INTERPOLATION_STRENGTH, NON_ZERO_EPSILON};
use lavashell_draw::{
    DrawError, Pod, Program, ProgramCall, ReadsLayer, Zeroable, narrow_f64_to_f32, register_program,
};
use lavashell_store::Store;

pub struct StretchProgram;

#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "lavashell_draw")]
#[repr(C)]
pub struct StretchParameters {
    pub origin: [f32; 2],
    pub size: [f32; 2],
    pub stretch: [f32; 2],
}

impl Program for StretchProgram {
    type Parameters = StretchParameters;
    type Element = ();
    type Reads = ReadsLayer;
}

impl StretchProgram {
    #[must_use]
    pub fn call(parameters: StretchParameters) -> ProgramCall<Self> {
        ProgramCall::new(parameters, [], ReadsLayer)
    }
}

impl StretchParameters {
    pub fn new(origin: [f64; 2], size: [f64; 2], stretch: [f64; 2]) -> Result<Self, DrawError> {
        Ok(Self {
            origin: [narrow_f64_to_f32(origin[0])?, narrow_f64_to_f32(origin[1])?],
            size: [narrow_f64_to_f32(size[0])?, narrow_f64_to_f32(size[1])?],
            stretch: [
                narrow_f64_to_f32(stretch[0])?,
                narrow_f64_to_f32(stretch[1])?,
            ],
        })
    }

    #[must_use]
    pub fn source_point(self, at: [f64; 2]) -> [f64; 2] {
        [
            stretch_axis(
                at[0],
                f64::from(self.origin[0]),
                f64::from(self.size[0]),
                f64::from(self.stretch[0]),
            ),
            stretch_axis(
                at[1],
                f64::from(self.origin[1]),
                f64::from(self.size[1]),
                f64::from(self.stretch[1]),
            ),
        ]
    }
}

pub(crate) fn register(registered: &mut Store) {
    register_program::<StretchProgram>(registered, include_str!("stretch.wgsl"));
}

fn stretch_axis(coord: f64, origin: f64, size: f64, stretch: f64) -> f64 {
    if size <= 0.0 || stretch.abs() <= NON_ZERO_EPSILON {
        return coord;
    }
    let in_pos = (coord - origin).clamp(0.0, size);
    let out_pos = if stretch > NON_ZERO_EPSILON {
        let distance_stretched = size / (1.0 + stretch);
        let offset_pos = size - in_pos;
        let pos_based_variation = 1.0 + (offset_pos / size - 1.0) * INTERPOLATION_STRENGTH;
        let stretch_intensity = stretch * pos_based_variation;
        distance_stretched - (offset_pos / (1.0 + stretch_intensity))
    } else {
        let amount = -stretch;
        let distance_stretched = size / (1.0 + amount);
        let offset_pos = in_pos;
        let pos_based_variation = 1.0 + (offset_pos / size - 1.0) * INTERPOLATION_STRENGTH;
        let stretch_intensity = amount * pos_based_variation;
        size - (distance_stretched - (offset_pos / (1.0 + stretch_intensity)))
    };
    let edge_inset = 0.5_f64.min(size * 0.5);
    (origin + out_pos).clamp(origin + edge_inset, origin + size - edge_inset)
}
