// SPDX-License-Identifier: GPL-3.0-only
use lavashell_core::geometry::{Point, Rect};
use lavashell_core::scene::tree::{EdgeStretch, NON_ZERO_EPSILON};
use lavashell_core::units::Dp;
use lavashell_draw::{ScalarError, VectorPoint};

#[derive(Clone, Copy, Debug)]
pub struct StretchReference {
    pub local_from_device: [f32; 6],
    pub device_from_local: [f32; 6],
    pub origin: [f32; 2],
    pub size: [f32; 2],
    pub stretch: [f32; 2],
    pub sample_min: [f32; 2],
    pub sample_max: [f32; 2],
}

pub fn stretch_sample_point(
    parameters: StretchReference,
    at: VectorPoint,
) -> Result<VectorPoint, ScalarError> {
    let [l0, l1, l2, l3, l4, l5] = parameters.local_from_device.map(f64::from);
    let [d0, d1, d2, d3, d4, d5] = parameters.device_from_local.map(f64::from);
    let local_x = l0 * at.x() + l2 * at.y() + l4;
    let local_y = l1 * at.x() + l3 * at.y() + l5;
    let [origin_x, origin_y] = parameters.origin.map(f64::from);
    let [size_x, size_y] = parameters.size.map(f64::from);
    let [stretch_x, stretch_y] = parameters.stretch.map(f64::from);
    let stretch = EdgeStretch {
        bounds: Rect::new(
            Dp::new(origin_x),
            Dp::new(origin_y),
            Dp::new(size_x),
            Dp::new(size_y),
        ),
        x: stretch_x,
        y: stretch_y,
    };
    let clamped = Point::new(
        Dp::new(clamp_active_axis(local_x, origin_x, size_x, stretch_x)),
        Dp::new(clamp_active_axis(local_y, origin_y, size_y, stretch_y)),
    );
    let source_local = stretch.map_screen_to_content(clamped);
    let device_x = (d0 * source_local.x.get() + d2 * source_local.y.get() + d4).clamp(
        f64::from(parameters.sample_min[0]),
        f64::from(parameters.sample_max[0]),
    );
    let device_y = (d1 * source_local.x.get() + d3 * source_local.y.get() + d5).clamp(
        f64::from(parameters.sample_min[1]),
        f64::from(parameters.sample_max[1]),
    );
    VectorPoint::new(device_x, device_y)
}

fn clamp_active_axis(coord: f64, origin: f64, size: f64, stretch: f64) -> f64 {
    if size > 0.0 && stretch.abs() > NON_ZERO_EPSILON {
        coord.clamp(origin, origin + size)
    } else {
        coord
    }
}
