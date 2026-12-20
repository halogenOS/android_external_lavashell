// SPDX-License-Identifier: GPL-3.0-only
fn convex_clip_count(clips: vec4<u32>) -> u32 {
    return select(0u, min(clips.y, remaining_frame_words(clips.x)), clips.z != 0u);
}

fn outline_clip_count(clips: vec4<u32>) -> u32 {
    if (clips.z == 0u) {
        return 0u;
    }
    let available = remaining_frame_words(clips.w);
    let entry_words = available - min(1u, available);
    return min(frame_word(clips.w).x, entry_words);
}

fn outline_clip_entry(clips: vec4<u32>, index: u32) -> vec4<u32> {
    return frame_word(clips.w + 1u + index);
}

fn convex_clip(clips: vec4<u32>, index: u32, origin: vec2<f32>) -> Region {
    return convex_region(frame_word(clips.x + index).x, false, origin);
}

fn region_count(regions: Regions) -> u32 {
    return shape_region_count(regions.shape)
        + convex_clip_count(regions.clips) + convex_clip_count(regions.placement_clips)
        + outline_clip_count(regions.clips) + outline_clip_count(regions.placement_clips);
}

fn region_at(regions: Regions, index: u32) -> Region {
    var at = index;
    let shapes = shape_region_count(regions.shape);
    if (at < shapes) {
        return shape_region(regions.shape, at, regions.origin);
    }
    at -= shapes;
    let inner = convex_clip_count(regions.clips);
    if (at < inner) {
        return convex_clip(regions.clips, at, regions.origin);
    }
    at -= inner;
    let around = convex_clip_count(regions.placement_clips);
    if (at < around) {
        return convex_clip(regions.placement_clips, at, regions.device_origin);
    }
    at -= around;
    let inner_outlines = outline_clip_count(regions.clips);
    if (at < inner_outlines) {
        return outline_clip(regions.clips, at, regions.origin);
    }
    return outline_clip(regions.placement_clips, at - inner_outlines, regions.device_origin);
}
