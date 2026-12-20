// SPDX-License-Identifier: GPL-3.0-only
const STRETCH_NON_ZERO_EPSILON: f32 = 0.00004;
const STRETCH_INTERPOLATION_STRENGTH: f32 = 0.7;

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
    let edge_inset = min(0.5, size * 0.5);
    return clamp(origin + out_pos, origin + edge_inset, origin + size - edge_inset);
}

fn run_program(local: vec2<f32>) -> vec4<f32> {
    let origin = vec2<f32>(program_parameter(0u), program_parameter(1u));
    let size = vec2<f32>(program_parameter(2u), program_parameter(3u));
    let stretch = vec2<f32>(program_parameter(4u), program_parameter(5u));
    let src = vec2<f32>(
        stretch_axis(local.x, origin.x, size.x, stretch.x),
        stretch_axis(local.y, origin.y, size.y, stretch.y),
    );
    return program_input_at(src);
}
