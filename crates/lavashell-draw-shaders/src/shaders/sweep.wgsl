// SPDX-License-Identifier: GPL-3.0-only
const REGION_CONVEX: u32 = 0u;
const REGION_PATH: u32 = 1u;
const HOLDS_NOWHERE: u32 = 0u;
const HOLDS_EVERYWHERE: u32 = 1u;
const HOLDS_IN_PART: u32 = 2u;
const WINDING_INSIDE_A_CONVEX_OUTLINE: i32 = 1;
const MAX_INSCRIBED_BANDS: u32 = 2u;

struct DomainScan {
    outcome: u32,
    winding_left: i32,
    edge_mask: u32,
    partial_edges: u32,
    first_edge: u32,
    last_edge: u32,
    masked: bool,
};

struct EdgeSubset {
    enabled: bool,
    mask: u32,
    start: u32,
    end: u32,
    winding_left: i32,
};

struct Edge {
    x: f32,
    y: f32,
    slope: f32,
    width: f32,
    reach: f32,
    side: f32,
};

struct Region {
    kind: u32,
    at: u32,
    outside: bool,
    rule: u32,
    winding_left_of_edges: i32,
    origin: vec2<f32>,
};

struct RegionEdge {
    edge: Edge,
    rows: vec2<f32>,
    winding: i32,
};

struct EdgeKey {
    x: f32,
    region: u32,
    index: u32,
};

fn is_line(edge: Edge) -> bool {
    return edge.side == 0.0;
}

fn edge_x(edge: Edge, at: f32) -> f32 {
    if (is_line(edge)) {
        return edge.x + (at - edge.y) * edge.slope;
    }
    let offset = clamp(at - edge.y, -edge.reach, edge.reach);
    return edge.x + edge.slope * offset + edge.side * edge.width * sqrt((edge.reach - offset) * (edge.reach + offset));
}

fn precise_asin(value: f32) -> f32 {
    return precise_atan2(value, sqrt(max(1.0 - value * value, 0.0)));
}

fn circle_column_integral(radius: f32, low: f32, high: f32) -> f32 {
    let squared = radius * radius;
    if (squared <= 0.0) {
        return 0.0;
    }
    let u = clamp(low, -radius, radius);
    let v = clamp(high, -radius, radius);
    let su = sqrt((radius - u) * (radius + u));
    let sv = sqrt((radius - v) * (radius + v));
    let chords = su + sv;
    let lean = select(0.0, u * (u + v) / chords, chords > 0.0);
    let swept = (v - u) * (sv - lean);
    let turned = (v - u) * (su + lean);
    let angle = precise_asin(clamp(turned / squared, -1.0, 1.0));
    return 0.5 * (swept + squared * angle);
}

fn edge_integral(edge: Edge, low: f32, high: f32) -> f32 {
    if (is_line(edge)) {
        return (high - low) * edge_x(edge, 0.5 * (low + high));
    }
    let start = low - edge.y;
    let end = high - edge.y;
    return (high - low) * (edge.x + edge.slope * (start + end) / 2.0)
        + edge.side * edge.width * circle_column_integral(edge.reach, start, end);
}

fn edge_count(region: Region) -> u32 {
    let words_per_edge = select(1u, 2u, region.kind == REGION_CONVEX);
    let available = remaining_frame_words(region.at);
    let edge_words = available - min(2u, available);
    return min(frame_word(region.at + 1u).x, edge_words / words_per_edge);
}

fn inscribed_band_count(region: Region) -> u32 {
    if (region.kind != REGION_CONVEX) {
        return 0u;
    }
    let available = remaining_frame_words(region.at);
    let offset = 2u + 2u * edge_count(region);
    let band_words = available - min(offset, available);
    return min(frame_word(region.at + 1u).y, min(MAX_INSCRIBED_BANDS, band_words));
}

fn inscribed_band(region: Region, index: u32) -> vec4<f32> {
    return outline_bounds(region.at + 2u + 2u * edge_count(region) + index, region.origin);
}

fn piece_rows(outline: u32, piece: u32, origin: vec2<f32>) -> vec2<f32> {
    return frame_floats_at(outline + 2u + 2u * piece).xy - vec2<f32>(origin.y);
}

fn piece_edge(outline: u32, piece: u32, origin: vec2<f32>) -> Edge {
    let head = frame_floats_at(outline + 2u + 2u * piece);
    let tail = frame_floats_at(outline + 3u + 2u * piece);
    return Edge(head.w - origin.x, tail.x - origin.y, tail.y, tail.z, tail.w, head.z);
}

fn is_inside(rule: u32, winding: i32) -> bool {
    if (rule == FILL_EVEN_ODD) {
        return winding % 2 != 0;
    }
    return winding != 0;
}

fn convex_region_edge(region: Region, index: u32) -> RegionEdge {
    return RegionEdge(piece_edge(region.at, index, region.origin), piece_rows(region.at, index, region.origin), 1);
}

fn region_holds(region: Region, winding: i32) -> bool {
    return is_inside(region.rule, winding) != region.outside;
}

fn convex_region(outline: u32, outside: bool, origin: vec2<f32>) -> Region {
    return Region(REGION_CONVEX, outline, outside, FILL_EVEN_ODD, 0, origin);
}

fn swept_bit(regions: Regions, index: u32) -> u32 {
    return select(0u, 1u << index, index < regions.mask_capacity);
}

fn is_swept(regions: Regions, swept: u32, index: u32) -> bool {
    return index >= regions.mask_capacity || (swept & (1u << index)) != 0u;
}

fn covers_strip(rows: vec2<f32>, strip: vec2<f32>) -> bool {
    return rows.x < rows.y && rows.x <= strip.x && strip.y <= rows.y;
}

fn precedes(a: EdgeKey, b: EdgeKey) -> bool {
    if (a.x != b.x) {
        return a.x < b.x;
    }
    if (a.region != b.region) {
        return a.region < b.region;
    }
    return a.index < b.index;
}

fn x_range(edge: Edge, top: f32, bottom: f32) -> vec2<f32> {
    let top_x = edge_x(edge, top);
    let bottom_x = edge_x(edge, bottom);
    var range = vec2<f32>(min(top_x, bottom_x), max(top_x, bottom_x));
    let stretch = length(vec2<f32>(edge.slope, edge.width));
    if (!is_line(edge) && stretch > 0.0) {
        let turn = edge.y + edge.side * edge.slope * edge.reach / stretch;
        let turn_x = edge_x(edge, clamp(turn, top, bottom));
        range = vec2<f32>(min(range.x, turn_x), max(range.y, turn_x));
    }
    return range;
}

fn is_beyond(reach: vec2<f32>, span: vec2<f32>) -> bool {
    return reach.x >= span.y;
}

fn is_left_of(reach: vec2<f32>, span: vec2<f32>) -> bool {
    return reach.y <= span.x;
}

fn enters(reach: vec2<f32>, span: vec2<f32>) -> bool {
    return !is_left_of(reach, span) && !is_beyond(reach, span);
}

fn edge_range(region: Region, subset: EdgeSubset) -> vec2<u32> {
    return select(vec2<u32>(0u, edge_count(region)), vec2<u32>(subset.start, subset.end), subset.enabled);
}

fn edge_in_subset(subset: EdgeSubset, index: u32) -> bool {
    return !subset.enabled || (subset.mask & (1u << index)) != 0u;
}

fn initial_winding(region: Region, subset: EdgeSubset) -> i32 {
    return select(region.winding_left_of_edges, subset.winding_left, subset.enabled);
}

fn column_crossings(edge: Edge, column: f32, top: f32, bottom: f32) -> vec2<f32> {
    var crossings = vec2<f32>(bottom);
    if (is_line(edge)) {
        if (edge.slope != 0.0) {
            crossings.x = edge.y + (column - edge.x) / edge.slope;
        }
    } else {
        let gap = column - edge.x;
        let squared = edge.slope * edge.slope + edge.width * edge.width;
        let discriminant = squared * edge.reach * edge.reach - gap * gap;
        if (squared > 0.0 && discriminant >= 0.0) {
            let root = edge.width * sqrt(discriminant);
            crossings = edge.y + (vec2<f32>(gap * edge.slope) + vec2<f32>(-root, root)) / squared;
        }
    }
    return select(vec2<f32>(bottom), crossings, crossings > vec2<f32>(top) & crossings < vec2<f32>(bottom));
}

fn sorted(values: vec4<f32>) -> vec4<f32> {
    let pairs = vec4<f32>(min(values.xz, values.yw), max(values.xz, values.yw));
    let outer = vec4<f32>(min(pairs.xz, pairs.yw), max(pairs.xz, pairs.yw));
    return vec4<f32>(outer.x, min(outer.y, outer.z), max(outer.y, outer.z), outer.w);
}

fn area_left_of_within(edge: Edge, top: f32, bottom: f32, span: vec2<f32>) -> f32 {
    let splits = sorted(vec4<f32>(column_crossings(edge, span.x, top, bottom), column_crossings(edge, span.y, top, bottom)));
    let lows = vec4<f32>(top, splits.xyz);
    var area = 0.0;
    for (var piece = 0u; piece < 5u; piece++) {
        let low = select(splits.w, lows[min(piece, 3u)], piece < 4u);
        let high = select(bottom, splits[min(piece, 3u)], piece < 4u);
        let x = edge_x(edge, 0.5 * (low + high));
        if (x >= span.y) {
            area += (span.y - span.x) * (high - low);
        } else if (x > span.x) {
            area += edge_integral(edge, low, high) - span.x * (high - low);
        }
    }
    return area;
}

fn lies_in_inscribed_band(region: Region, domain: vec4<f32>) -> bool {
    var inside = false;
    let count = inscribed_band_count(region);
    for (var index = 0u; index < count; index++) {
        let band = inscribed_band(region, index);
        if (all(band.xy <= domain.xy) && all(domain.zw <= band.zw)) {
            inside = true;
            break;
        }
    }
    return inside;
}

fn region_over_domain(region: Region, domain: vec4<f32>) -> DomainScan {
    if (lies_in_inscribed_band(region, domain)) {
        let outcome = select(HOLDS_NOWHERE, HOLDS_EVERYWHERE, region_holds(region, WINDING_INSIDE_A_CONVEX_OUTLINE));
        return DomainScan(outcome, 0, 0u, 0u, 0u, 0u, false);
    }
    let total = edge_count(region);
    let can_mask = total <= BITS_IN_A_WORD;
    var winding = region.winding_left_of_edges;
    var edge_mask = 0u;
    var partial_edges = 0u;
    var first_edge = total;
    var last_edge = 0u;
    var unmasked = false;
    for (var index = 0u; index < total; index++) {
        let crossing = region_edge(region, index);
        if (crossing.rows.x >= crossing.rows.y || crossing.rows.y <= domain.y || crossing.rows.x >= domain.w) {
            continue;
        }
        let reach = x_range(crossing.edge, max(crossing.rows.x, domain.y), min(crossing.rows.y, domain.w));
        if (is_beyond(reach, domain.xz)) {
            continue;
        }
        if (!is_left_of(reach, domain.xz) || crossing.rows.x > domain.y || crossing.rows.y < domain.w) {
            if (!can_mask) {
                unmasked = true;
                break;
            }
            if (partial_edges == 0u) {
                first_edge = index;
            }
            last_edge = index;
            edge_mask |= 1u << index;
            partial_edges += 1u;
            continue;
        }
        winding += crossing.winding;
    }
    if (unmasked) {
        return DomainScan(HOLDS_IN_PART, region.winding_left_of_edges, 0u, 0u, 0u, 0u, false);
    }
    if (partial_edges > 0u) {
        return DomainScan(HOLDS_IN_PART, winding, edge_mask, partial_edges, first_edge, last_edge, true);
    }
    let outcome = select(HOLDS_NOWHERE, HOLDS_EVERYWHERE, region_holds(region, winding));
    return DomainScan(outcome, winding, 0u, 0u, 0u, 0u, can_mask);
}

fn next_event(regions: Regions, swept: u32, count: u32, span: vec2<f32>, top: f32, before: f32, subset: EdgeSubset) -> f32 {
    var next = before;
    for (var first_region = 0u; first_region < count; first_region++) {
        if (!is_swept(regions, swept, first_region)) {
            continue;
        }
        let region = region_at(regions, first_region);
        let range = edge_range(region, subset);
        for (var index = range.x; index < range.y; index++) {
            if (!edge_in_subset(subset, index)) {
                continue;
            }
            let first = region_edge(region, index);
            if (first.rows.x >= first.rows.y || first.rows.y <= top || first.rows.x >= next) {
                continue;
            }
            if (is_beyond(x_range(first.edge, max(first.rows.x, top), min(first.rows.y, next)), span)) {
                continue;
            }
            if (first.rows.x > top) {
                next = first.rows.x;
                continue;
            }
            next = min(next, first.rows.y);
            let first_reach = x_range(first.edge, top, next);
            if (is_left_of(first_reach, span)) {
                continue;
            }
            next = crossing_before(regions, swept, count, span, top, next, first_region, index, first, first_reach, region.kind == REGION_CONVEX, subset);
        }
    }
    return next;
}

fn holds_right_of_span(regions: Regions, swept: u32, count: u32, span: vec2<f32>, strip: vec2<f32>, subset: EdgeSubset) -> bool {
    var holds = true;
    for (var region_index = 0u; region_index < count; region_index++) {
        if (!is_swept(regions, swept, region_index)) {
            continue;
        }
        let region = region_at(regions, region_index);
        var winding = initial_winding(region, subset);
        let range = edge_range(region, subset);
        for (var index = range.x; index < range.y; index++) {
            if (!edge_in_subset(subset, index)) {
                continue;
            }
            let crossing = region_edge(region, index);
            if (covers_strip(crossing.rows, strip) && !is_beyond(x_range(crossing.edge, strip.x, strip.y), span)) {
                winding += crossing.winding;
            }
        }
        holds = holds && region_holds(region, winding);
    }
    return holds;
}

fn holds_around(regions: Regions, swept: u32, count: u32, span: vec2<f32>, strip: vec2<f32>, key: EdgeKey, own_winding: i32, subset: EdgeSubset) -> vec2<bool> {
    let middle = 0.5 * (strip.x + strip.y);
    var before = true;
    var after = true;
    for (var region_index = 0u; region_index < count; region_index++) {
        if (!is_swept(regions, swept, region_index)) {
            continue;
        }
        let region = region_at(regions, region_index);
        var winding = initial_winding(region, subset);
        let range = edge_range(region, subset);
        for (var index = range.x; index < range.y; index++) {
            if (!edge_in_subset(subset, index)) {
                continue;
            }
            let crossing = region_edge(region, index);
            if (!covers_strip(crossing.rows, strip)) {
                continue;
            }
            let reach = x_range(crossing.edge, strip.x, strip.y);
            if (is_left_of(reach, span)
                || (enters(reach, span) && precedes(EdgeKey(edge_x(crossing.edge, middle), region_index, index), key))) {
                winding += crossing.winding;
            }
        }
        let held = region_holds(region, winding);
        before = before && held;
        after = after && select(held, region_holds(region, winding + own_winding), region_index == key.region);
    }
    return vec2<bool>(before, after);
}

fn strip_area(regions: Regions, swept: u32, count: u32, span: vec2<f32>, strip: vec2<f32>, subset: EdgeSubset) -> f32 {
    let middle = 0.5 * (strip.x + strip.y);
    let full = (span.y - span.x) * (strip.y - strip.x);
    var area = select(0.0, full, holds_right_of_span(regions, swept, count, span, strip, subset));
    for (var region_index = 0u; region_index < count; region_index++) {
        if (!is_swept(regions, swept, region_index)) {
            continue;
        }
        let region = region_at(regions, region_index);
        let range = edge_range(region, subset);
        for (var index = range.x; index < range.y; index++) {
            if (!edge_in_subset(subset, index)) {
                continue;
            }
            let crossing = region_edge(region, index);
            if (!covers_strip(crossing.rows, strip) || !enters(x_range(crossing.edge, strip.x, strip.y), span)) {
                continue;
            }
            let key = EdgeKey(edge_x(crossing.edge, middle), region_index, index);
            let holds = holds_around(regions, swept, count, span, strip, key, crossing.winding, subset);
            if (holds.x != holds.y) {
                let left_of_edge = area_left_of_within(crossing.edge, strip.x, strip.y, span);
                area += select(-left_of_edge, left_of_edge, holds.x);
            }
        }
    }
    return area;
}

fn saturating_add(first: u32, second: u32) -> u32 {
    return select(first + second, 0xffffffffu, second > 0xffffffffu - first);
}

fn saturating_product(first: u32, second: u32) -> u32 {
    let product = first * second;
    return select(product, 0xffffffffu, first != 0u && product / first != second);
}

fn single_edge_covered_area(region: Region, domain: vec4<f32>, winding_left: i32, edge_index: u32) -> f32 {
    let sole = region_edge(region, edge_index);
    let hold_left = region_holds(region, winding_left);
    let hold_right = region_holds(region, winding_left + sole.winding);
    if (hold_left == hold_right) {
        return select(0.0, domain_area(domain), hold_left);
    }
    let span = domain.xz;
    let low = max(domain.y, sole.rows.x);
    let high = min(domain.w, sole.rows.y);
    let span_width = span.y - span.x;
    let outside_area = select(0.0, span_width * (low - domain.y) + span_width * (domain.w - high), hold_left);
    let left_area = area_left_of_within(sole.edge, low, high, span);
    return outside_area + select(span_width * (high - low) - left_area, left_area, hold_left);
}

fn sweep_covered_area(regions: Regions, pixel: vec4<f32>) -> f32 {
    var domain = pixel;
    let count = region_count(regions);
    for (var index = 0u; index < count; index++) {
        let region = region_at(regions, index);
        if (!region.outside) {
            domain = intersect_rects(domain, outline_bounds(region.at, region.origin));
        }
    }
    if (is_empty_rect(domain)) {
        return 0.0;
    }
    var swept = 0u;
    var swept_count = 0u;
    var single_index = 0u;
    var single_scan = DomainScan(HOLDS_EVERYWHERE, 0, 0u, 0u, 0u, 0u, false);
    var edges = 0u;
    var empty = false;
    for (var index = 0u; index < count; index++) {
        let region = region_at(regions, index);
        let scan = region_over_domain(region, domain);
        if (scan.outcome == HOLDS_NOWHERE) {
            empty = true;
            break;
        }
        if (scan.outcome == HOLDS_IN_PART || index >= regions.mask_capacity) {
            swept |= swept_bit(regions, index);
            swept_count += 1u;
            single_index = index;
            single_scan = scan;
            edges = saturating_add(edges, select(edge_count(region), scan.partial_edges, scan.masked));
        }
    }
    if (empty) {
        return 0.0;
    }
    if (edges == 0u) {
        return domain_area(domain);
    }
    let use_edge_mask = swept_count == 1u && single_scan.masked;
    if (use_edge_mask && single_scan.partial_edges == 1u) {
        return single_edge_covered_area(region_at(regions, single_index), domain, single_scan.winding_left, single_scan.first_edge);
    }
    let subset = EdgeSubset(use_edge_mask, single_scan.edge_mask, single_scan.first_edge, single_scan.last_edge + 1u, single_scan.winding_left);
    let span = domain.xz;
    let events_of_each_edge = saturating_product(2u, edges);
    let strips = saturating_product(events_of_each_edge, saturating_add(edges, 1u));
    var area = 0.0;
    var top = domain.y;
    for (var strip = 0u; top < domain.w && strip < strips; strip++) {
        let event = next_event(regions, swept, count, span, top, domain.w, subset);
        let bottom = select(domain.w, event, event > top && strip + 1u < strips);
        area += strip_area(regions, swept, count, span, vec2<f32>(top, bottom), subset);
        top = bottom;
    }
    return area;
}
