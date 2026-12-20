// SPDX-License-Identifier: GPL-3.0-only

const TAU: f32 = 6.283185307179586;

struct Parameter {
    drawn: bool,
    t: f32,
};

fn rem_euclid(value: f32, modulus: f32) -> f32 {
    return value - modulus * floor(value / modulus);
}

fn conical_parameter(p: vec2<f32>, d: vec2<f32>, start_radius: f32, radius_change: f32) -> Parameter {
    let a = dot(d, d) - radius_change * radius_change;
    let b = -2.0 * (dot(p, d) + start_radius * radius_change);
    let c = dot(p, p) - start_radius * start_radius;
    if (a == 0.0) {
        let t = -c / b;
        return Parameter(b != 0.0 && start_radius + t * radius_change >= 0.0, t);
    }
    let discriminant = b * b - 4.0 * a * c;
    if (discriminant < 0.0) {
        return Parameter(false, 0.0);
    }
    let root = sqrt(discriminant);
    let q = -0.5 * (b + select(-root, root, b >= 0.0));
    var other = q / a;
    if (q != 0.0) {
        other = c / q;
    }
    let high = max(q / a, other);
    let low = min(q / a, other);
    if (start_radius + high * radius_change >= 0.0) {
        return Parameter(true, high);
    }
    return Parameter(start_radius + low * radius_change >= 0.0, low);
}

fn gradient_parameter(kind: u32, a: vec4<f32>, b: vec4<f32>, at: vec2<f32>) -> Parameter {
    switch kind {
        case GRADIENT_LINEAR: {
            let d = a.zw - a.xy;
            return Parameter(true, dot(at - a.xy, d) / dot(d, d));
        }
        case GRADIENT_RADIAL: {
            return Parameter(true, length(at - a.xy) / a.z);
        }
        case GRADIENT_SWEEP: {
            let angle = precise_atan2(at.y - a.y, at.x - a.x);
            var turned = rem_euclid(a.z - angle, TAU);
            if (bitcast<u32>(b.x) == SWEEP_CLOCKWISE) {
                turned = rem_euclid(angle - a.z, TAU);
            }
            return Parameter(true, turned / a.w);
        }
        default: {
            return conical_parameter(at - a.xy, b.xy - a.xy, a.z, b.z - a.z);
        }
    }
}

fn apply_extend(extend: u32, t: f32) -> Parameter {
    switch extend {
        case EXTEND_CLAMP: {
            return Parameter(true, clamp(t, 0.0, 1.0));
        }
        case EXTEND_REPEAT: {
            return Parameter(true, rem_euclid(t, 1.0));
        }
        case EXTEND_MIRROR: {
            let folded = rem_euclid(t, 2.0);
            return Parameter(true, select(2.0 - folded, folded, folded <= 1.0));
        }
        default: {
            return Parameter(t >= 0.0 && t <= 1.0, t);
        }
    }
}

// https://bottosson.github.io/posts/oklab/#converting-from-linear-srgb-to-oklab
fn oklab_to_linear_rec2020(lab: vec3<f32>) -> vec3<f32> {
    let roots = rows_times(OKLAB_LMS_ROOTS_FROM_OKLAB, lab);
    return rows_times(LINEAR_REC2020_FROM_OKLAB_LMS, roots * roots * roots);
}

fn srgb_primaries_to_rec2020(rgb: vec3<f32>) -> vec3<f32> {
    return rows_times(REC2020_FROM_SRGB, rgb);
}

fn rec2020_primaries_to_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return rows_times(SRGB_FROM_REC2020, rgb);
}

fn hue_turn(path: u32, earlier: f32, later: f32) -> f32 {
    let difference = later - earlier;
    switch path {
        case HUE_SHORTER: {
            if (difference > 180.0) {
                return difference - 360.0;
            }
            if (difference < -180.0) {
                return difference + 360.0;
            }
        }
        case HUE_LONGER: {
            if (0.0 < difference && difference < 180.0) {
                return difference - 360.0;
            }
            if (-180.0 < difference && difference <= 0.0) {
                return difference + 360.0;
            }
        }
        case HUE_INCREASING: {
            if (difference < 0.0) {
                return difference + 360.0;
            }
        }
        default: {
            if (difference > 0.0) {
                return difference - 360.0;
            }
        }
    }
    return difference;
}

fn precise_sin_cos_degrees(degrees: f32) -> vec2<f32> {
    let quadrant = round(degrees / 90.0);
    let r = radians(degrees - 90.0 * quadrant);
    let z = r * r;
    let s = r + r * z * (-1.0 / 6.0 + z * (1.0 / 120.0 + z * (-1.0 / 5040.0 + z * (1.0 / 362880.0))));
    let half_z = 0.5 * z;
    let exact_offset = select(0.0, 0.25, half_z >= 0.125);
    let cos_tail = 1.0 / 24.0 + z * (-1.0 / 720.0 + z * (1.0 / 40320.0 + z * (-1.0 / 3628800.0)));
    let c = (1.0 - exact_offset) - ((half_z - exact_offset) - z * z * cos_tail);
    let turn = i32(quadrant) & 3;
    switch turn {
        case 0: { return vec2<f32>(s, c); }
        case 1: { return vec2<f32>(c, -s); }
        case 2: { return vec2<f32>(-s, -c); }
        default: { return vec2<f32>(-c, s); }
    }
}

fn interpolate_hue(earlier: vec3<f32>, later: vec3<f32>, fraction: f32, path: u32) -> f32 {
    let earlier_achromatic = earlier.y < ACHROMATIC_CHROMA;
    let later_achromatic = later.y < ACHROMATIC_CHROMA;
    if (earlier_achromatic && later_achromatic) {
        return 0.0;
    }
    if (earlier_achromatic) {
        return later.z;
    }
    if (later_achromatic) {
        return earlier.z;
    }
    let start = rem_euclid(earlier.z, 360.0);
    let end = rem_euclid(later.z, 360.0);
    return rem_euclid(start + hue_turn(path, start, end) * fraction, 360.0);
}

fn interpolate_colors(
    start: u32,
    end: u32,
    fraction_in: f32,
    space: u32,
    path: u32,
    output_space: u32,
) -> vec4<f32> {
    let fraction = clamp(fraction_in, 0.0, 1.0);
    let earlier = frame_floats_at(start);
    let later = frame_floats_at(end);
    if (space == SPACE_LINEAR_REC2020) {
        let premultiplied_from = frame_floats_at(start + 1u);
        return premultiplied_from + (frame_floats_at(end + 1u) - premultiplied_from) * fraction;
    }
    let alpha = earlier.w + (later.w - earlier.w) * fraction;
    let premultiplied_from = vec4<f32>(earlier.xyz * earlier.w, earlier.w);
    let premultiplied_to = vec4<f32>(later.xyz * later.w, later.w);
    let mixed = unpremultiplied(premultiplied_from + (premultiplied_to - premultiplied_from) * fraction);
    var rgb: vec3<f32>;
    switch space {
        case SPACE_SRGB: {
            let srgb = vec3<f32>(srgb_to_linear(mixed.x), srgb_to_linear(mixed.y), srgb_to_linear(mixed.z));
            if (output_space == GRADIENT_OUTPUT_LINEAR_SRGB) {
                return vec4<f32>(clamp(srgb, vec3<f32>(0.0), vec3<f32>(1.0)) * alpha, alpha);
            }
            rgb = srgb_primaries_to_rec2020(srgb);
        }
        case SPACE_OKLAB: {
            rgb = oklab_to_linear_rec2020(mixed);
        }
        default: {
            let hue = precise_sin_cos_degrees(interpolate_hue(earlier.xyz, later.xyz, fraction, path));
            rgb = oklab_to_linear_rec2020(vec3<f32>(mixed.x, mixed.y * hue.y, mixed.y * hue.x));
        }
    }
    if (output_space == GRADIENT_OUTPUT_LINEAR_SRGB) {
        return vec4<f32>(clamp(rec2020_primaries_to_srgb(rgb), vec3<f32>(0.0), vec3<f32>(1.0)) * alpha, alpha);
    }
    return vec4<f32>(rgb * alpha, alpha);
}

fn evaluate_gradient(record: u32, at: vec2<f32>) -> vec4<f32> {
    let header = frame_word(record);
    let stops = frame_word(record + 1u);
    let raw = gradient_parameter(header.x, frame_floats_at(record + 2u), frame_floats_at(record + 3u), at);
    let extended = apply_extend(header.y, raw.t);
    if (!raw.drawn || !extended.drawn) {
        return vec4<f32>(0.0);
    }
    let t = extended.t;
    let stop_count = min(stops.y, remaining_frame_words(stops.x) / STOP_SIZE);
    if (stop_count == 2u) {
        let end = stops.x + STOP_SIZE;
        let later = frame_floats_at(end + 2u).x;
        if (later <= t) {
            return frame_floats_at(end + 1u);
        }
        let earlier = frame_floats_at(stops.x + 2u).x;
        let fraction = (t - earlier) / (later - earlier);
        return interpolate_colors(stops.x, end, fraction, header.z, header.w, stops.z);
    }
    var before = 0u;
    for (var index = 1u; index < stop_count; index++) {
        if (frame_floats_at(stops.x + STOP_SIZE * index + 2u).x <= t) {
            before = index;
        }
    }
    let start = stops.x + STOP_SIZE * before;
    if (before + 1u >= stop_count) {
        return frame_floats_at(start + 1u);
    }
    let end = start + STOP_SIZE;
    let earlier = frame_floats_at(start + 2u).x;
    let fraction = (t - earlier) / (frame_floats_at(end + 2u).x - earlier);
    return interpolate_colors(start, end, fraction, header.z, header.w, stops.z);
}

fn gradient_source(record: u32, at: vec2<f32>, opacity: f32) -> vec4<f32> {
    return evaluate_gradient(record, at) * opacity;
}
