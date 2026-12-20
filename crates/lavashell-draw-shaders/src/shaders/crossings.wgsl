// SPDX-License-Identifier: GPL-3.0-only
const F32_SIGNIFICAND_BITS: u32 = 24u;

struct Polynomial {
    powers_0_to_3: vec4<f32>,
    power_4: f32,
};

struct Curve {
    middle: Polynomial,
    has_radicand: bool,
    radicand: Polynomial,
};

struct Roots {
    values: vec4<f32>,
    count: u32,
};

fn linear(constant: f32, slope: f32) -> Polynomial {
    return Polynomial(vec4<f32>(constant, slope, 0.0, 0.0), 0.0);
}

fn add(a: Polynomial, b: Polynomial) -> Polynomial {
    return Polynomial(a.powers_0_to_3 + b.powers_0_to_3, a.power_4 + b.power_4);
}

fn scaled(a: Polynomial, factor: f32) -> Polynomial {
    return Polynomial(a.powers_0_to_3 * factor, a.power_4 * factor);
}

fn multiply(a: Polynomial, b: Polynomial) -> Polynomial {
    let x = a.powers_0_to_3;
    let y = b.powers_0_to_3;
    return Polynomial(
        vec4<f32>(x.x * y.x, dot(x.xy, y.yx), dot(x.xyz, y.zyx), dot(x, y.wzyx)),
        dot(x.yzw, y.wzy) + x.x * b.power_4 + a.power_4 * y.x,
    );
}

fn is_linear(p: Polynomial) -> bool {
    return all(p.powers_0_to_3.zw == vec2<f32>(0.0)) && p.power_4 == 0.0;
}

fn value_at(p: Polynomial, t: f32) -> f32 {
    let c = p.powers_0_to_3;
    return (((p.power_4 * t + c.w) * t + c.z) * t + c.y) * t + c.x;
}

fn derivative(p: Polynomial) -> Polynomial {
    return Polynomial(vec4<f32>(p.powers_0_to_3.yzw, p.power_4) * vec4<f32>(1.0, 2.0, 3.0, 4.0), 0.0);
}

fn with_root(roots: Roots, root: f32) -> Roots {
    let slot = vec4<u32>(roots.count) == vec4<u32>(0u, 1u, 2u, 3u);
    return Roots(select(roots.values, vec4<f32>(root), slot), min(roots.count + 1u, 4u));
}

fn root_of_sign_change(p: Polynomial, start: f32, end: f32, start_value: f32) -> f32 {
    if (is_linear(p)) {
        return clamp(-p.powers_0_to_3.x / p.powers_0_to_3.y, start, end);
    }
    var low = start;
    var high = end;
    var low_value = start_value;
    for (var halving = 0u; halving < F32_SIGNIFICAND_BITS; halving++) {
        let middle = 0.5 * (low + high);
        let value = value_at(p, middle);
        if (value == 0.0) {
            low = middle;
            high = middle;
            break;
        }
        if ((value < 0.0) == (low_value < 0.0)) {
            low = middle;
            low_value = value;
        } else {
            high = middle;
        }
    }
    return 0.5 * (low + high);
}

fn with_sign_change_between(roots: Roots, p: Polynomial, start: f32, end: f32) -> Roots {
    let start_value = value_at(p, start);
    let end_value = value_at(p, end);
    if (!(start < end) || start_value == 0.0 || end_value == 0.0 || (start_value < 0.0) == (end_value < 0.0)) {
        return roots;
    }
    return with_root(roots, root_of_sign_change(p, start, end, start_value));
}

fn roots_between_turns(p: Polynomial, turns: Roots, end: f32) -> Roots {
    var roots = Roots(vec4<f32>(end), 0u);
    var start = 0.0;
    for (var piece = 0u; piece <= turns.count; piece++) {
        let piece_end = select(end, turns.values[min(piece, 3u)], piece < turns.count);
        roots = with_sign_change_between(roots, p, start, piece_end);
        start = piece_end;
    }
    return roots;
}

fn derivative_of_order(p: Polynomial, order: u32) -> Polynomial {
    var derived = p;
    for (var step = 0u; step < order; step++) {
        derived = derivative(derived);
    }
    return derived;
}

fn quadratic_roots_between(polynomial: Polynomial, end: f32) -> Roots {
    let constant = polynomial.powers_0_to_3.x;
    let linear_term = polynomial.powers_0_to_3.y;
    let quadratic_term = polynomial.powers_0_to_3.z;
    let scale = max(abs(quadratic_term), max(abs(linear_term), abs(constant)));
    var roots = Roots(vec4<f32>(end), 0u);
    if (scale == 0.0) {
        return roots;
    }
    let scaled_quadratic = quadratic_term / scale;
    let scaled_linear = linear_term / scale;
    let scaled_constant = constant / scale;
    if (scaled_quadratic == 0.0) {
        if (scaled_linear != 0.0) {
            let root = -scaled_constant / scaled_linear;
            if (root > 0.0 && root < end) {
                roots = with_root(roots, root);
            }
        }
        return roots;
    }
    let discriminant = scaled_linear * scaled_linear - 4.0 * scaled_quadratic * scaled_constant;
    if (discriminant <= 0.0) {
        return roots;
    }
    let root_discriminant = sqrt(discriminant);
    let pivot = -0.5 * (scaled_linear + select(-root_discriminant, root_discriminant, scaled_linear >= 0.0));
    if (pivot == 0.0) {
        return roots;
    }
    let first_root = pivot / scaled_quadratic;
    let second_root = scaled_constant / pivot;
    let low_root = min(first_root, second_root);
    let high_root = max(first_root, second_root);
    if (low_root > 0.0 && low_root < end) {
        roots = with_root(roots, low_root);
    }
    if (high_root > 0.0 && high_root < end && high_root != low_root) {
        roots = with_root(roots, high_root);
    }
    return roots;
}

fn roots_between(p: Polynomial, end: f32) -> Roots {
    if (p.power_4 == 0.0 && p.powers_0_to_3.w == 0.0) {
        return quadratic_roots_between(p, end);
    }
    var roots = Roots(vec4<f32>(end), 0u);
    let start_order = select(4u, 3u, p.power_4 == 0.0);
    for (var orders_left = start_order; orders_left > 0u; orders_left--) {
        roots = roots_between_turns(derivative_of_order(p, orders_left - 1u), roots, end);
    }
    return roots;
}

fn curve_of(edge: Edge, origin: f32) -> Curve {
    let none = linear(0.0, 0.0);
    if (is_line(edge)) {
        return Curve(linear(edge.x + (origin - edge.y) * edge.slope, edge.slope), false, none);
    }
    let offset = linear(origin - edge.y, 1.0);
    let middle = add(linear(edge.x, 0.0), scaled(offset, edge.slope));
    let radicand = scaled(add(linear(edge.reach * edge.reach, 0.0), scaled(multiply(offset, offset), -1.0)), edge.width * edge.width);
    return Curve(middle, true, radicand);
}

fn first_line_crossing(first: Edge, second: Edge, low: f32, high: f32) -> f32 {
    let offset = (first.x + (low - first.y) * first.slope) - (second.x + (low - second.y) * second.slope);
    let slope_gap = first.slope - second.slope;
    if (slope_gap != 0.0) {
        let distance = -offset / slope_gap;
        let at = low + distance;
        if (distance > 0.0 && bitcast<u32>(at) != bitcast<u32>(low) && at < high) {
            return at;
        }
    }
    return high;
}

fn first_crossing(a: Edge, b: Edge, low: f32, high: f32) -> f32 {
    if (is_line(a) && is_line(b)) {
        return first_line_crossing(a, b, low, high);
    }
    let first = curve_of(a, low);
    let second = curve_of(b, low);
    let gap = add(first.middle, scaled(second.middle, -1.0));
    let gap_squared = multiply(gap, gap);
    var polynomial = gap;
    if (first.has_radicand && second.has_radicand) {
        let squared = add(add(second.radicand, scaled(first.radicand, -1.0)), scaled(gap_squared, -1.0));
        polynomial = add(scaled(multiply(gap_squared, first.radicand), 4.0), scaled(multiply(squared, squared), -1.0));
    } else {
        var radicand = second.radicand;
        if (first.has_radicand) {
            radicand = first.radicand;
        }
        polynomial = add(gap_squared, scaled(radicand, -1.0));
    }
    let roots = roots_between(polynomial, high - low);
    let at = vec4<f32>(low) + roots.values;
    let moves_past_low = roots.values > vec4<f32>(0.0) & bitcast<vec4<u32>>(at) != bitcast<vec4<u32>>(vec4<f32>(low));
    let found = vec4<u32>(0u, 1u, 2u, 3u) < vec4<u32>(roots.count) & moves_past_low & at < vec4<f32>(high);
    let crossings = select(vec4<f32>(high), at, found);
    return min(min(crossings.x, crossings.y), min(crossings.z, crossings.w));
}

fn can_cross(first: vec2<f32>, second: vec2<f32>) -> bool {
    return max(first.x, second.x) <= min(first.y, second.y);
}

fn crossing_before(regions: Regions, swept: u32, count: u32, span: vec2<f32>, top: f32, before: f32, first_region: u32, index: u32, first: RegionEdge, first_reach: vec2<f32>, skips_own_pieces: bool, subset: EdgeSubset) -> f32 {
    var next = before;
    for (var second_region = first_region; second_region < count; second_region++) {
        if ((second_region == first_region && skips_own_pieces) || !is_swept(regions, swept, second_region)) {
            continue;
        }
        let other = region_at(regions, second_region);
        let range = edge_range(other, subset);
        let start = select(range.x, index + 1u, second_region == first_region);
        for (var second_index = start; second_index < range.y; second_index++) {
            if (!edge_in_subset(subset, second_index)) {
                continue;
            }
            let second = region_edge(other, second_index);
            if (second.rows.x >= second.rows.y || second.rows.x > top || second.rows.y <= top) {
                continue;
            }
            let second_reach = x_range(second.edge, top, next);
            if (enters(second_reach, span) && can_cross(first_reach, second_reach)) {
                next = first_crossing(first.edge, second.edge, top, next);
            }
        }
    }
    return next;
}
