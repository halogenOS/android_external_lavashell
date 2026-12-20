// SPDX-License-Identifier: GPL-3.0-only
use crate::fragment_interface::fragment_interface_wgsl;
use crate::shader_groups::{ShaderFeature, ShaderFeatures, ShaderGroup};
use lavashell_enum_values::FlagSet;
use std::fmt;

use ShaderFeature::{
    AxisRounded, Clips, Crossings, Edges, Fields, Gradient, PartialCoverage, Paths, Shadow,
};

struct Slice {
    included: fn(ShaderFeatures) -> bool,
    source: &'static str,
}

struct Arm {
    needs: &'static [ShaderFeature],
    guard: &'static str,
    body: &'static str,
}

struct Dispatch {
    included: fn(ShaderFeatures) -> bool,
    signature: &'static str,
    prologue: &'static [&'static str],
    arms: &'static [Arm],
    fallback: &'static str,
}

struct ComposedDispatch<'dispatch> {
    dispatch: &'dispatch Dispatch,
    features: ShaderFeatures,
}

const fn always(_features: ShaderFeatures) -> bool {
    true
}

fn with_partial_coverage(features: ShaderFeatures) -> bool {
    features.contains(PartialCoverage)
}

fn without_partial_coverage(features: ShaderFeatures) -> bool {
    !features.contains(PartialCoverage)
}

fn with_edges(features: ShaderFeatures) -> bool {
    features.contains(Edges)
}

const SLICES: &[Slice] = &[
    Slice {
        included: always,
        source: include_str!("shaders/draw.wgsl"),
    },
    Slice {
        included: with_partial_coverage,
        source: include_str!("shaders/coverage.wgsl"),
    },
    Slice {
        included: always,
        source: include_str!("shaders/color.wgsl"),
    },
    Slice {
        included: with_partial_coverage,
        source: include_str!("shaders/regions.wgsl"),
    },
    Slice {
        included: |features| features.contains(AxisRounded),
        source: include_str!("shaders/axis_rrect.wgsl"),
    },
    Slice {
        included: with_edges,
        source: include_str!("shaders/sweep.wgsl"),
    },
    Slice {
        included: |features| features.contains(Crossings),
        source: include_str!("shaders/crossings.wgsl"),
    },
    Slice {
        included: |features| features.contains(Paths),
        source: include_str!("shaders/paths.wgsl"),
    },
    Slice {
        included: |features| features.contains(Clips),
        source: include_str!("shaders/clips.wgsl"),
    },
    Slice {
        included: |features| features.contains(Shadow),
        source: include_str!("shaders/shadow_density.wgsl"),
    },
    Slice {
        included: |features| features.contains(Shadow),
        source: include_str!("shaders/shadow.wgsl"),
    },
    Slice {
        included: |features| features.contains(Fields),
        source: include_str!("shaders/fields.wgsl"),
    },
    Slice {
        included: |features| features.contains(Fields),
        source: include_str!("shaders/field_coverage.wgsl"),
    },
    Slice {
        included: |features| features.contains(Gradient),
        source: include_str!("shaders/rows.wgsl"),
    },
    Slice {
        included: |features| features.contains(Gradient),
        source: include_str!("shaders/srgb_transfer.wgsl"),
    },
    Slice {
        included: |features| features.contains(Gradient),
        source: include_str!("shaders/gradient.wgsl"),
    },
    Slice {
        included: |features| features.contains(Edges) || features.contains(Gradient),
        source: include_str!("shaders/precise.wgsl"),
    },
    Slice {
        included: always,
        source: include_str!("shaders/blend.wgsl"),
    },
    Slice {
        included: always,
        source: include_str!("shaders/glyphs.wgsl"),
    },
    Slice {
        included: always,
        source: include_str!("shaders/images.wgsl"),
    },
    Slice {
        included: always,
        source: include_str!("shaders/ramp.wgsl"),
    },
];

const DISPATCHES: &[Dispatch] = &[
    Dispatch {
        included: without_partial_coverage,
        signature: "fn shape_source(fragment: ShapeFragment) -> vec4<f32>",
        prologue: &[],
        arms: &[],
        fallback: "return fragment.color;",
    },
    Dispatch {
        included: with_partial_coverage,
        signature: "fn shape_source(fragment: ShapeFragment) -> vec4<f32>",
        prologue: &[],
        arms: &[Arm {
            needs: &[Gradient],
            guard: "fragment.paint.x == BRUSH_GRADIENT",
            body: "return gradient_source(fragment.paint.y, fragment.paint_at, fragment.offset_opacity_clip.z);",
        }],
        fallback: "return fragment.color * fragment.offset_opacity_clip.z;",
    },
    Dispatch {
        included: without_partial_coverage,
        signature: "fn glyph_source(fragment: GlyphFragment) -> vec4<f32>",
        prologue: &[],
        arms: &[],
        fallback: "return fragment.color;",
    },
    Dispatch {
        included: with_partial_coverage,
        signature: "fn glyph_source(fragment: GlyphFragment) -> vec4<f32>",
        prologue: &[],
        arms: &[Arm {
            needs: &[Gradient],
            guard: "fragment.paint.x == BRUSH_GRADIENT",
            body: "return gradient_source(fragment.paint.y, fragment.paint_at, fragment.offset_opacity_clip.z);",
        }],
        fallback: "return fragment.color * fragment.offset_opacity_clip.z;",
    },
    Dispatch {
        included: with_partial_coverage,
        signature: "fn shaded_area(shape: vec4<u32>, origin: vec2<f32>, area: f32) -> f32",
        prologue: &[],
        arms: &[Arm {
            needs: &[Shadow],
            guard: "shape.x == SHAPE_SHADOW",
            body: "return area * shadow_density_over_pixel(shape.z, origin);",
        }],
        fallback: "return area;",
    },
    Dispatch {
        included: |features| features.contains(PartialCoverage) && !features.contains(Fields),
        signature: "fn fields_over_pixel(regions: Regions, domain: vec4<f32>) -> FieldsOverPixel",
        prologue: &[],
        arms: &[],
        fallback: "return FieldsOverPixel(domain, 1.0);",
    },
    Dispatch {
        included: |features| features.contains(Fields) && !features.contains(Clips),
        signature: "fn outline_clip_count(clips: vec4<u32>) -> u32",
        prologue: &[],
        arms: &[],
        fallback: "return 0u;",
    },
    Dispatch {
        included: |features| features.contains(Fields) && !features.contains(Clips),
        signature: "fn outline_clip_entry(clips: vec4<u32>, index: u32) -> vec4<u32>",
        prologue: &[],
        arms: &[],
        fallback: "return vec4<u32>(0u);",
    },
    Dispatch {
        included: |features| features.contains(Fields),
        signature: "fn member_shape(area: vec4<u32>) -> vec4<u32>",
        prologue: &[],
        arms: &[Arm {
            needs: &[Paths],
            guard: "area.x == MEMBER_AREA_POLYGON",
            body: "return vec4<u32>(SHAPE_PATH, area.y, area.z, 0u);",
        }],
        fallback: "return vec4<u32>(SHAPE_ROUNDED_RECT, area.y, 0u, 0u);",
    },
    Dispatch {
        included: |features| features.contains(Fields) && features.contains(Clips),
        signature: "fn member_region(area: vec4<u32>, outside: bool, origin: vec2<f32>) -> Region",
        prologue: &[],
        arms: &[Arm {
            needs: &[Paths],
            guard: "area.x == MEMBER_AREA_POLYGON",
            body: "return path_region(area.y, outside, area.z, origin);",
        }],
        fallback: "return convex_region(area.y, outside, origin);",
    },
    Dispatch {
        included: |features| features.contains(Fields) && features.contains(Clips),
        signature: "fn field_region(field: u32, outside: bool, origin: vec2<f32>) -> Region",
        prologue: &["let pixel = field_pixel(field, origin);"],
        arms: &[Arm {
            needs: &[],
            guard: "pixel.kind == FIELD_PIXEL_MEMBER",
            body: "return member_region(frame_word(field_member_at(field, pixel.member) + 2u), outside, origin);",
        }],
        fallback: "return convex_region(frame_word(field).w, outside || pixel.kind == FIELD_PIXEL_BLENDED, origin);",
    },
    Dispatch {
        included: with_partial_coverage,
        signature: "fn shape_domain(shape: vec4<u32>, origin: vec2<f32>) -> vec4<f32>",
        prologue: &[],
        arms: &[
            Arm {
                needs: &[],
                guard: "shape.x == SHAPE_RECT",
                body: "return outline_bounds(shape.y, origin);",
            },
            Arm {
                needs: &[AxisRounded],
                guard: "shape.x == SHAPE_AXIS_ROUNDED_RECT || shape.x == SHAPE_AXIS_BAND",
                body: "return outline_bounds(shape.y, origin);",
            },
        ],
        fallback: "return vec4<f32>(0.0, 0.0, 1.0, 1.0);",
    },
    Dispatch {
        included: with_edges,
        signature: "fn resolved_regions(regions: Regions) -> Regions",
        prologue: &[],
        arms: &[Arm {
            needs: &[Fields],
            guard: "regions.shape.x == SHAPE_FIELD",
            body: "return Regions(field_shape(regions.shape.y, regions.origin), regions.clips, regions.placement_clips, regions.origin, regions.device_origin, regions.mask_capacity);",
        }],
        fallback: "return regions;",
    },
    Dispatch {
        included: with_partial_coverage,
        signature: "fn covered_area(regions: Regions, domain: vec4<f32>) -> f32",
        prologue: &[],
        arms: &[
            Arm {
                needs: &[AxisRounded],
                guard: "regions.shape.x == SHAPE_AXIS_ROUNDED_RECT || regions.shape.x == SHAPE_AXIS_BAND || regions.shape.x == SHAPE_AXIS_CUTOUT",
                body: "return axis_shape_area(regions.shape, regions.origin, domain);",
            },
            Arm {
                needs: &[Edges],
                guard: "",
                body: "return sweep_covered_area(resolved_regions(regions), domain);",
            },
        ],
        fallback: "return domain_area(domain);",
    },
    Dispatch {
        included: with_edges,
        signature: "fn shape_region_count(shape: vec4<u32>) -> u32",
        prologue: &[],
        arms: &[
            Arm {
                needs: &[],
                guard: "shape.x == SHAPE_ROUNDED_RECT",
                body: "return 1u;",
            },
            Arm {
                needs: &[],
                guard: "shape.x == SHAPE_CUTOUT",
                body: "return 1u;",
            },
            Arm {
                needs: &[Paths],
                guard: "shape.x == SHAPE_PATH",
                body: "return 1u;",
            },
            Arm {
                needs: &[Crossings],
                guard: "shape.x == SHAPE_BAND",
                body: "return 2u;",
            },
            Arm {
                needs: &[Shadow],
                guard: "shape.x == SHAPE_SHADOW",
                body: "return select(0u, 1u, shape.w == SHADOW_CUT);",
            },
        ],
        fallback: "return 0u;",
    },
    Dispatch {
        included: with_edges,
        signature: "fn shape_region(shape: vec4<u32>, index: u32, origin: vec2<f32>) -> Region",
        prologue: &[],
        arms: &[
            Arm {
                needs: &[],
                guard: "shape.x == SHAPE_CUTOUT",
                body: "return convex_region(shape.z, true, origin);",
            },
            Arm {
                needs: &[Paths],
                guard: "shape.x == SHAPE_PATH",
                body: "return path_region(shape.y, false, shape.z, origin);",
            },
            Arm {
                needs: &[Crossings],
                guard: "shape.x == SHAPE_BAND",
                body: "return convex_region(select(shape.y, shape.z, index == 1u), index == 1u, origin);",
            },
            Arm {
                needs: &[Shadow],
                guard: "shape.x == SHAPE_SHADOW",
                body: "return convex_region(shape.y, true, origin);",
            },
        ],
        fallback: "return convex_region(shape.y, false, origin);",
    },
    Dispatch {
        included: with_edges,
        signature: "fn region_edge(region: Region, index: u32) -> RegionEdge",
        prologue: &[],
        arms: &[Arm {
            needs: &[Paths],
            guard: "region.kind == REGION_PATH",
            body: "return path_region_edge(region, index);",
        }],
        fallback: "return convex_region_edge(region, index);",
    },
    Dispatch {
        included: |features| features.contains(Edges) && !features.contains(Clips),
        signature: "fn region_count(regions: Regions) -> u32",
        prologue: &[],
        arms: &[],
        fallback: "return shape_region_count(regions.shape);",
    },
    Dispatch {
        included: |features| features.contains(Edges) && !features.contains(Clips),
        signature: "fn region_at(regions: Regions, index: u32) -> Region",
        prologue: &[],
        arms: &[],
        fallback: "return shape_region(regions.shape, index, regions.origin);",
    },
    Dispatch {
        included: |features| features.contains(Clips),
        signature: "fn outline_clip(clips: vec4<u32>, index: u32, origin: vec2<f32>) -> Region",
        prologue: &[
            "let entry = outline_clip_entry(clips, index);",
            "let outside = entry.z == CLIP_OUTSIDE;",
        ],
        arms: &[
            Arm {
                needs: &[Paths],
                guard: "entry.x == CLIP_OUTLINE_PATH",
                body: "return path_region(entry.y, outside, entry.w, origin);",
            },
            Arm {
                needs: &[Fields],
                guard: "entry.x == CLIP_OUTLINE_FIELD",
                body: "return field_region(entry.y, outside, origin);",
            },
        ],
        fallback: "return convex_region(entry.y, outside, origin);",
    },
    Dispatch {
        included: |features| features.contains(Edges) && !features.contains(Crossings),
        signature: "fn crossing_before(regions: Regions, swept: u32, count: u32, span: vec2<f32>, \
                    top: f32, before: f32, first_region: u32, index: u32, first: RegionEdge, \
                    first_reach: vec2<f32>, skips_own_pieces: bool, subset: EdgeSubset) -> f32",
        prologue: &[],
        arms: &[],
        fallback: "return before;",
    },
];

impl fmt::Display for ComposedDispatch<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Dispatch {
            signature,
            prologue,
            arms,
            fallback,
            ..
        } = self.dispatch;
        writeln!(formatter, "{signature} {{")?;
        for line in *prologue {
            writeln!(formatter, "    {line}")?;
        }
        let present = |arm: &&Arm| arm.needs.iter().all(|&need| self.features.contains(need));
        for Arm { guard, body, .. } in arms.iter().filter(present) {
            if guard.is_empty() {
                writeln!(formatter, "    {body}\n}}")?;
                return Ok(());
            }
            writeln!(formatter, "    if ({guard}) {{\n        {body}\n    }}")?;
        }
        writeln!(formatter, "    {fallback}\n}}")
    }
}

#[must_use]
pub fn draw_source(group: ShaderGroup) -> String {
    let features = group.features();
    let mut source = String::new();
    for slice in SLICES.iter().filter(|slice| (slice.included)(features)) {
        source.push_str(slice.source);
        source.push('\n');
    }
    source.push_str(&fragment_interface_wgsl(features));
    source.push('\n');
    for dispatch in DISPATCHES
        .iter()
        .filter(|dispatch| (dispatch.included)(features))
    {
        source.push_str(&ComposedDispatch { dispatch, features }.to_string());
        source.push('\n');
    }
    source
}
