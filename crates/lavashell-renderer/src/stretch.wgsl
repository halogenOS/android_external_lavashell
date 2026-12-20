// SPDX-License-Identifier: GPL-3.0-only
const STRETCH_NON_ZERO_EPSILON: f32 = 0.00004;
const STRETCH_INTERPOLATION_STRENGTH: f32 = 0.7;

fn apply_stretch_affine(base: u32, point: vec2<f32>) -> vec2<f32> {
    let m0 = program_parameter(base);
    let m1 = program_parameter(base + 1u);
    let m2 = program_parameter(base + 2u);
    let m3 = program_parameter(base + 3u);
    let m4 = program_parameter(base + 4u);
    let m5 = program_parameter(base + 5u);
    return vec2<f32>(
        m0 * point.x + m2 * point.y + m4,
        m1 * point.x + m3 * point.y + m5,
    );
}

fn stretch_axis(coord: f32, origin: f32, size: f32, stretch: f32) -> f32 {
    if (size <= 0.0 || abs(stretch) <= STRETCH_NON_ZERO_EPSILON) {
        return coord;
    }
    let in_pos = clamp(coord - origin, 0.0, size);
    var out_pos: f32;
    if (stretch > STRETCH_NON_ZERO_EPSILON) {
        let distance_stretched = size / (1.0 + stretch);
        let offset_pos = size - in_pos;
        let pos_based_variation = mix(1.0, offset_pos / size, STRETCH_INTERPOLATION_STRENGTH);
        let stretch_intensity = stretch * pos_based_variation;
        out_pos = distance_stretched - (offset_pos / (1.0 + stretch_intensity));
    } else {
        let amount = -stretch;
        let distance_stretched = size / (1.0 + amount);
        let offset_pos = in_pos;
        let pos_based_variation = mix(1.0, offset_pos / size, STRETCH_INTERPOLATION_STRENGTH);
        let stretch_intensity = amount * pos_based_variation;
        out_pos = size - (distance_stretched - (offset_pos / (1.0 + stretch_intensity)));
    }
    return origin + out_pos;
}

fn run_program(at: vec2<f32>) -> vec4<f32> {
    let local = apply_stretch_affine(0u, at);
    let origin = vec2<f32>(program_parameter(12u), program_parameter(13u));
    let size = vec2<f32>(program_parameter(14u), program_parameter(15u));
    let stretch = vec2<f32>(program_parameter(16u), program_parameter(17u));
    let sample_min = vec2<f32>(program_parameter(18u), program_parameter(19u));
    let sample_max = vec2<f32>(program_parameter(20u), program_parameter(21u));
    let src_local = vec2<f32>(
        stretch_axis(local.x, origin.x, size.x, stretch.x),
        stretch_axis(local.y, origin.y, size.y, stretch.y),
    );
    let src_device = clamp(apply_stretch_affine(6u, src_local), sample_min, sample_max);
    return program_input_at(src_device);
}
