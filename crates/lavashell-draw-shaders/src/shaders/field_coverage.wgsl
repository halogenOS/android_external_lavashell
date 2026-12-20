// SPDX-License-Identifier: GPL-3.0-only
const FIELD_PIXEL_CLEAR: u32 = 0u;
const FIELD_PIXEL_MEMBER: u32 = 1u;
const FIELD_PIXEL_BLENDED: u32 = 2u;

struct FieldPixel {
    kind: u32,
    member: u32,
    leaf: vec4<u32>,
};

fn field_member_at(field: u32, member: u32) -> u32 {
    return field + FIELD_HEADER_WORDS + member * FIELD_MEMBER_WORDS;
}

fn member_reaches_pixel(field: u32, member: u32, origin: vec2<f32>) -> bool {
    let reach = frame_floats_at(field_member_at(field, member));
    return all(reach.xy < origin + vec2<f32>(1.0)) && all(reach.zw > origin);
}

fn listed_member(leaf: vec4<u32>, index: u32) -> u32 {
    let word = frame_word(leaf.y + index / 4u);
    let pair = select(word.xy, word.zw, (index & 2u) != 0u);
    return select(pair.x, pair.y, (index & 1u) != 0u);
}

fn field_leaf(field: u32, origin: vec2<f32>) -> vec4<u32> {
    let tiles = frame_word(field).yz;
    let cell = origin - frame_floats_at(field + 1u).xy;
    let tile = floor(cell / FIELD_TILE_PIXELS);
    if (any(tile < vec2<f32>(0.0)) || any(tile >= vec2<f32>(tiles))) {
        return vec4<u32>(FIELD_NODE_LEAF, 0u, 0u, 0u);
    }
    let at = vec2<u32>(tile);
    let tiles_at = field_member_at(field, frame_word(field).x);
    var node = frame_word(frame_word(tiles_at + at.y * tiles.x + at.x).x);
    let within = vec2<u32>(cell - tile * FIELD_TILE_PIXELS);
    for (var level = 1u; level <= FIELD_TILE_LEVELS; level++) {
        if (node.x == FIELD_NODE_SPLIT) {
            let quadrant = (within >> vec2<u32>(FIELD_TILE_LEVELS - level)) & vec2<u32>(1u);
            node = frame_word(node.y + 2u * quadrant.y + quadrant.x);
        }
    }
    return node;
}

fn field_pixel(field: u32, origin: vec2<f32>) -> FieldPixel {
    let leaf = field_leaf(field, origin);
    if (leaf.z > FIELD_BLENDED_MEMBER_COUNT) {
        return FieldPixel(FIELD_PIXEL_BLENDED, 0u, leaf);
    }
    var reaching = 0u;
    var member = 0u;
    for (var index = 0u; index < FIELD_BLENDED_MEMBER_COUNT; index++) {
        if (index < leaf.z) {
            let listed = listed_member(leaf, index);
            if (member_reaches_pixel(field, listed, origin)) {
                reaching += 1u;
                member = listed;
            }
        }
    }
    if (reaching == 0u) {
        return FieldPixel(FIELD_PIXEL_CLEAR, 0u, leaf);
    }
    let exact = frame_word(field_member_at(field, member) + 2u).x;
    let blended = reaching >= FIELD_BLENDED_MEMBER_COUNT || exact == MEMBER_AREA_BLENDED;
    return FieldPixel(select(FIELD_PIXEL_MEMBER, FIELD_PIXEL_BLENDED, blended), member, leaf);
}

fn field_shape(field: u32, origin: vec2<f32>) -> vec4<u32> {
    let pixel = field_pixel(field, origin);
    if (pixel.kind == FIELD_PIXEL_MEMBER) {
        return member_shape(frame_word(field_member_at(field, pixel.member) + 2u));
    }
    let empty = frame_word(field).w;
    if (pixel.kind == FIELD_PIXEL_BLENDED) {
        return vec4<u32>(SHAPE_CUTOUT, 0u, empty, 0u);
    }
    return vec4<u32>(SHAPE_ROUNDED_RECT, empty, 0u, 0u);
}

fn member_box(at: u32) -> FieldBox {
    let shape = frame_floats_at(at);
    return FieldBox(shape.xy, shape.zw, frame_floats_at(at + 1u));
}

fn contour_exact(segments: vec4<u32>, point: vec2<f32>) -> ExactField {
    var offset = vec2<f32>(0.0);
    var nearest = 0.0;
    var inside = false;
    let count = min(segments.z, remaining_frame_words(segments.y));
    for (var index = 0u; index < count; index++) {
        let segment = frame_floats_at(segments.y + index);
        let edge = segment.zw - segment.xy;
        let squared = dot(edge, edge);
        var along = 0.0;
        if (squared > 0.0) {
            along = clamp(dot(point - segment.xy, edge) / squared, 0.0, 1.0);
        }
        let away = point - (segment.xy + edge * along);
        let distance = length(away);
        let straddles = (segment.y > point.y) != (segment.w > point.y);
        if (straddles && point.x < segment.x + (point.y - segment.y) * edge.x / edge.y) {
            inside = !inside;
        }
        if (index == 0u || distance < nearest) {
            offset = away;
            nearest = distance;
        }
    }
    let side = select(1.0, -1.0, inside);
    var gradient = vec2<f32>(0.0);
    if (nearest > 0.0) {
        gradient = side * offset / nearest;
    }
    return ExactField(gradient, side * nearest);
}

fn member_exact(field: u32, member: u32, point: vec2<f32>) -> ExactField {
    let at = field_member_at(field, member);
    let kind = frame_word(at + 1u);
    if (kind.x == FIELD_MEMBER_CONTOUR) {
        return contour_exact(kind, point);
    }
    let outer = box_exact(member_box(at + 3u), point);
    if (kind.x == FIELD_MEMBER_HOLLOW) {
        let hole = box_exact(member_box(at + 5u), point);
        return exact_farther(outer, ExactField(-hole.gradient, -hole.distance));
    }
    return outer;
}

fn tangent_share_below(level: f32, field: ExactField, gradient: vec2<f32>) -> f32 {
    let stretch = length(gradient);
    if (stretch <= 0.0) {
        return select(0.0, 1.0, level > field.distance);
    }
    let reach = (level - field.distance) / stretch;
    let normal = abs(gradient) / stretch;
    let steep = max(normal.x, normal.y);
    let shallow = min(normal.x, normal.y);
    let half_width = 0.5 * (steep + shallow);
    if (reach >= half_width) {
        return 1.0;
    }
    if (reach <= -half_width) {
        return 0.0;
    }
    if (abs(reach) <= 0.5 * (steep - shallow)) {
        return 0.5 + reach / steep;
    }
    let left = half_width - abs(reach);
    let corner = left / shallow * left / (2.0 * steep);
    return select(corner, 1.0 - corner, reach > 0.0);
}

fn field_share(field: u32, leaf: vec4<u32>, origin: vec2<f32>) -> f32 {
    let center = vec3<f32>(origin + vec2<f32>(0.5), 1.0);
    let x_row = frame_floats_at(field + 4u);
    let y_row = frame_floats_at(field + 5u);
    let point = vec2<f32>(dot(x_row.xyz, center), dot(y_row.xyz, center));
    let blend = frame_floats_at(field + 1u).z;
    var blended = ExactField(vec2<f32>(0.0), 0.0);
    var started = false;
    let count = min(leaf.z, saturating_product(remaining_frame_words(leaf.y), 4u));
    for (var index = 0u; index < count; index++) {
        let member = listed_member(leaf, index);
        if (member_reaches_pixel(field, member, origin)) {
            let exact = member_exact(field, member, point);
            if (started) {
                blended = exact_smooth_union(blended, exact, blend);
            } else {
                blended = exact;
                started = true;
            }
        }
    }
    let extent = frame_floats_at(field + 6u);
    let exact = exact_farther(blended, box_exact(FieldBox(extent.xy, extent.zw, vec4<f32>(0.0)), point));
    let gradient = vec2<f32>(
        dot(exact.gradient, vec2<f32>(x_row.x, y_row.x)),
        dot(exact.gradient, vec2<f32>(x_row.y, y_row.y)),
    );
    let levels = frame_floats_at(field + 3u);
    let below_outer = tangent_share_below(levels.y, exact, gradient);
    if (frame_word(field + 2u).x == FIELD_AREA_BETWEEN) {
        return below_outer - tangent_share_below(levels.x, exact, gradient);
    }
    return below_outer;
}

struct CoveringField {
    present: bool,
    at: u32,
    outside: bool,
    origin: vec2<f32>,
};

fn covering_field(regions: Regions, inner_clips: u32, index: u32) -> CoveringField {
    if (index == 0u) {
        return CoveringField(regions.shape.x == SHAPE_FIELD, regions.shape.y, false, regions.origin);
    }
    let around = index > inner_clips;
    let clips = select(regions.clips, regions.placement_clips, around);
    let entry = outline_clip_entry(clips, index - 1u - select(0u, inner_clips, around));
    let origin = select(regions.origin, regions.device_origin, around);
    return CoveringField(entry.x == CLIP_OUTLINE_FIELD, entry.y, entry.z == CLIP_OUTSIDE, origin);
}

fn fields_over_pixel(regions: Regions, domain: vec4<f32>) -> FieldsOverPixel {
    var over = FieldsOverPixel(domain, 1.0);
    let inner_clips = outline_clip_count(regions.clips);
    let count = 1u + inner_clips + outline_clip_count(regions.placement_clips);
    for (var index = 0u; index < count && over.density > 0.0; index++) {
        let field = covering_field(regions, inner_clips, index);
        if (field.present) {
            let pixel = field_pixel(field.at, field.origin);
            if (pixel.kind == FIELD_PIXEL_CLEAR && !field.outside) {
                over.density = 0.0;
            }
            if (pixel.kind == FIELD_PIXEL_BLENDED) {
                let share = field_share(field.at, pixel.leaf, field.origin);
                over.density *= select(share, 1.0 - share, field.outside);
                if (!field.outside) {
                    let bounds = frame_floats_at(field.at + 7u) - vec4<f32>(field.origin, field.origin);
                    over.domain = intersect_rects(over.domain, bounds);
                }
            }
        }
    }
    return over;
}
