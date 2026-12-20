// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod backend;
mod blend;
mod blur;
mod clip;
mod color;
mod coverage;
mod error;
mod external_color;
mod field;
mod frame_cache;
mod frames_in_flight;
mod geometry;
mod glyph;
mod gradient;
mod image;
mod image_brush;
mod paint;
mod path;
mod path_area;
mod placement;
mod planner;
mod primitive;
mod program;
mod scalar;
mod scene;
mod shadow;
mod shape;
mod stroke;
mod timing;

#[cfg(test)]
mod tests;

pub use backend::{
    BackendFactory, BackendLayer, CanvasBackend, CompletedFrame, FrameCpuTime, FrameMetrics,
    FrameSlotReadiness, SelectedBackend, SubmissionTimes, SurfaceBackend, SurfaceHistory,
    register_backend, select_backend,
};
#[cfg(target_arch = "wasm32")]
pub use backend::{
    BackendPreparation, BackendPreparer, prepare_backends, register_backend_preparer,
};
pub use blend::BlendMode;
pub use blur::{BlurEdgeMode, BlurKernelKey, BlurPyramidPlan};
pub use bytemuck::{Pod, Zeroable};
pub use clip::{Clip, ClipShape, ClipSide};
pub use color::{
    ACHROMATIC_CHROMA, ColorPrimaries, GamutMatrix, HDR_REFERENCE_WHITE_NITS, HLG_A, HLG_B, HLG_C,
    HLG_PEAK_IN_WORKING_UNITS, HLG_SYSTEM_GAMMA, HuePath, InterpolationSpace,
    LINEAR_SRGB_FROM_OKLAB_LMS, LinearRec2020, OKLAB_FROM_LMS_ROOTS, OKLAB_LMS_FROM_LINEAR_SRGB,
    OKLAB_LMS_ROOTS_FROM_OKLAB, OklchColor, OutputColorSpace, OutputEncoding, OutputFormat,
    OutputHeadroom, PQ_C1, PQ_C2, PQ_C3, PQ_M1, PQ_M2, PQ_PEAK_IN_WORKING_UNITS, REC2020_LUMA,
    SCRGB_WORKING_SCALE, ToneMapping, TransferFunction, UNPREMULTIPLIED_ALPHA_FLOOR, WorkingColor,
    WorkingPixel, ordered_dither_offsets,
};
pub use coverage::{BranchSide, ConvexOutline, EdgeLine, EllipseBranch, OutlineEdge, OutlinePiece};
pub use error::DrawError;
pub use external_color::{ExternalAlpha, ExternalColor, ExternalToneMap, SampledTransfer};
pub use field::{
    ContourField, ExactField, FieldArea, FieldBand, FieldMember, RoundedBox,
    SMOOTH_MIN_QUADRATIC_FACTOR, UnionField, union_blend_width,
};
pub use frame_cache::FrameCache;
pub use frames_in_flight::FramesInFlight;
pub use geometry::{
    AffineTransform, CornerRadii, CornerRadius, EllipseRadii, LARGEST_FRAMEBUFFER_PX,
    LARGEST_PIXEL_COORDINATE, NormalizedCornerRadii, PixelExtent, PixelRange, PixelRect,
    RoundedRect, VectorPoint, pixel_at_or_below,
};
pub use glyph::{
    AtlasFormat, AtlasMaskKey, AtlasPlacement, AtlasSlot, GlyphAtlas, GlyphAtlasHost, GlyphDrawing,
    GlyphFaceId, GlyphMask, GlyphMaskKey, GlyphMaskKind, GlyphMaskPixels, GlyphMasks,
    GlyphPositioning, GlyphRun, GlyphsShape, MaskPrecision, OptionalAtlasPlacement,
    OptionalAtlasReservation, PathMaskKey, PathMaskMode, PathMaskSpec, PositionedGlyph,
    RAMP_SAMPLES, RampEncoding, RampMaskKey, RampMaskSpec, ResidentHandle, RunGlyph, ShadowMaskKey,
    ShadowMaskPlan, SubpixelOrigin,
};
pub use gradient::{
    GradientExtend, GradientKind, GradientSpec, GradientStop, GradientStops, SweepDirection,
    ValidatedSrgbStops,
};
pub use image::WorkingImage;
pub use image_brush::{
    ExternalImageId, ImageBrush, ImageFilter, ImageHandle, ImageId, ImageSampling, ImageSource,
    WeakImageHandle, mip_level_of_detail,
};
pub use lavashell_ids::FastHashBuilder;
pub use lavashell_thread_cpu_clock::{ThreadCpuClockError, ThreadCpuStamp};
pub use paint::{Brush, Paint};
pub use path::{
    FLATTENING_TOLERANCE_PX, FillRule, FlatSegment, PathCommand, PathContour, PathData,
};
pub use path_area::{FlattenedPath, PathArea, cells_inside_areas};
pub use placement::Placement;
pub use planner::{
    BackdropBlurPass, BatchOpSegment, BatchOpSegments, CompositePass, EnclosingGroup,
    ExecutionPlan, FramePlanner, GeometryPass, LoweredLeafOps, LoweringIdentity, OpenedGroup,
    PassKind, PlanLeafOps, PlannedBatch, PlannedLeaf, PlannerMetrics, PlanningScratch, TargetStart,
    WorkingTargetId,
};
pub use primitive::{LoweringScope, PathCache, PrimitiveOp, PrimitivePaint, PrimitiveShape};
pub use program::{
    DestinationBlur, DeviceProgramRead, ErasedProgramCall, LayerProgramCall, LayerSampling,
    PlacedProgramCall, Program, ProgramCall, ProgramError, ProgramId, ProgramInput, ProgramLayer,
    ProgramRead, ProgramReads, ProgramRegisteredTwice, ReadsCoverage, ReadsDestination, ReadsLayer,
    ReadsRegion, RegionProgramCall, RegisteredProgram, draw_error_from_program, register_program,
};
pub use scalar::{
    FiniteScalar, NonNegativeScalar, PositiveScalar, ScalarError, UnitInterval, narrow_f64_to_f32,
    whole_number_at_or_below, widen_u32_to_usize,
};
pub use scene::{
    BackdropBlur, CommandKind, DrawnArea, FrameDraft, FrameSceneRef, FrameSession, Group,
    GroupLayer, LeafDraft, LeafId, PrimitiveCommand, ResidentLeafId, RetainedLeaf, SceneCommands,
    SceneItem, SceneItems, SceneScope,
};
pub use shadow::{RoundedShadow, SHADOW_REACH_SIGMAS, ShadowInterior, ShadowParameters};
pub use shape::{
    ClipOutline, ClipStack, DeviceCorner, ExactMemberArea, FieldShape, LoweredMember, OutlineClip,
    PathShape, ReachBox, RoundedRectShape, ShapeArena, ShapeId, hash_raw_segments,
};
pub use stroke::{Stroke, StrokeCap, StrokeJoin};
pub use timing::{FrameId, FrameTimings, PassTiming, PassTimings, TimingLabel, UntimedPasses};
