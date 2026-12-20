// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw::{
    AffineTransform, DrawError, PixelRect, Pod, Program, ProgramCall, ReadsLayer, Zeroable,
    narrow_f64_to_f32, register_program,
};
use lavashell_store::Store;

pub struct StretchProgram;

#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
#[bytemuck(crate = "lavashell_draw")]
#[repr(C)]
pub struct StretchParameters {
    pub local_from_device: [f32; 6],
    pub device_from_local: [f32; 6],
    pub origin: [f32; 2],
    pub size: [f32; 2],
    pub stretch: [f32; 2],
    pub sample_min: [f32; 2],
    pub sample_max: [f32; 2],
}

impl Program for StretchProgram {
    type Parameters = StretchParameters;
    type Element = ();
    type Reads = ReadsLayer;
}

impl StretchProgram {
    #[must_use]
    pub fn call(parameters: StretchParameters) -> ProgramCall<Self> {
        ProgramCall::new(parameters, [], ReadsLayer::WHOLE_LAYER)
    }
}

impl StretchParameters {
    pub fn new(
        local_from_device: AffineTransform,
        device_from_local: AffineTransform,
        local_bounds: PixelRect,
        stretch: [f64; 2],
        valid_device_bounds: PixelRect,
    ) -> Result<Self, DrawError> {
        let covered = valid_device_bounds.covered_pixels();
        let (min_x, max_x) = sample_span(covered.min_x(), covered.max_x());
        let (min_y, max_y) = sample_span(covered.min_y(), covered.max_y());
        Ok(Self {
            local_from_device: narrow_matrix(local_from_device.matrix())?,
            device_from_local: narrow_matrix(device_from_local.matrix())?,
            origin: [
                narrow_f64_to_f32(local_bounds.min_x())?,
                narrow_f64_to_f32(local_bounds.min_y())?,
            ],
            size: [
                narrow_f64_to_f32(local_bounds.width())?,
                narrow_f64_to_f32(local_bounds.height())?,
            ],
            stretch: [
                narrow_f64_to_f32(stretch[0])?,
                narrow_f64_to_f32(stretch[1])?,
            ],
            sample_min: [narrow_f64_to_f32(min_x)?, narrow_f64_to_f32(min_y)?],
            sample_max: [narrow_f64_to_f32(max_x)?, narrow_f64_to_f32(max_y)?],
        })
    }
}

pub(crate) fn register(registered: &mut Store) {
    register_program::<StretchProgram>(registered, include_str!("stretch.wgsl"));
}

fn narrow_matrix(matrix: [f64; 6]) -> Result<[f32; 6], DrawError> {
    Ok([
        narrow_f64_to_f32(matrix[0])?,
        narrow_f64_to_f32(matrix[1])?,
        narrow_f64_to_f32(matrix[2])?,
        narrow_f64_to_f32(matrix[3])?,
        narrow_f64_to_f32(matrix[4])?,
        narrow_f64_to_f32(matrix[5])?,
    ])
}

fn sample_span(min: f64, max: f64) -> (f64, f64) {
    let low = min + 0.5;
    let high = max - 0.5;
    if low <= high {
        (low, high)
    } else {
        let mid = f64::midpoint(min, max);
        (mid, mid)
    }
}
