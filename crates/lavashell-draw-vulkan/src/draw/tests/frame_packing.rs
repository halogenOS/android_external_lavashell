// SPDX-License-Identifier: GPL-3.0-only
use crate::test_device::{
    DeviceTestFailure, create_render_target, new_draw_backend, open_test_device,
};
use ash::vk;
use lavashell_draw::{
    CanvasBackend, CornerRadii, DrawError, ExecutionPlan, FrameMetrics, FramePlanner, FrameSession,
    Paint, PixelExtent, PixelRect, PositiveScalar, RoundedRect, RoundedShadow, ShadowInterior,
    SubmissionTimes, ThreadCpuStamp, TimingLabel, WorkingColor,
};
use std::time::Duration;

mod resident_leaves;

const WARM_UP_FRAMES: usize = 20;
const MEASURED_FRAMES: usize = 200;
const CARD_COLUMNS: u16 = 10;
const CARD_ROWS: u16 = 5;
const CARDS: u16 = CARD_COLUMNS * CARD_ROWS;
const INSTANCE_BYTES: usize = 144;
const INDEX_BYTES: usize = size_of::<u32>();
const VEC4_BYTES: usize = 4 * size_of::<f32>();
const SHADOW_MASK_BYTES: usize = 2 * VEC4_BYTES;
const AXIS_RRECT_BYTES: usize = 3 * VEC4_BYTES;
const BAND_STRIP_BOUNDS_BYTES: usize = VEC4_BYTES;
const PLACEMENT_BYTES: usize = 3 * VEC4_BYTES;
const SHADOW_OUTLINES: usize = 1;
const CARD_OUTLINES: usize = 1;
const BAND_OUTLINES: usize = 2;
const BAND_STRIPS: usize = 4;
const SHADOW_OUTER_QUADS: usize = 4;
const SHADOW_RIM_QUADS: usize = 8;
const AXIS_CARD_QUADS: usize = 3 + 4;
const AXIS_BAND_QUADS: usize = 4 + 8;
const OVERLAPPING_SHADOW_WAVEFRONTS: u16 = (CARD_COLUMNS / 2 - 1) + CARD_ROWS;
const GEOMETRY_DRAW_CALLS: u16 = OVERLAPPING_SHADOW_WAVEFRONTS * 4 + 1;

fn steady_frame_bytes() -> usize {
    let instances_per_card =
        SHADOW_OUTER_QUADS + SHADOW_RIM_QUADS + AXIS_CARD_QUADS + AXIS_BAND_QUADS;
    let instances = usize::from(CARDS) * instances_per_card;
    let outlines_per_card = SHADOW_OUTLINES + CARD_OUTLINES + BAND_OUTLINES;
    let shapes_per_card = SHADOW_MASK_BYTES
        + outlines_per_card * AXIS_RRECT_BYTES
        + BAND_STRIPS * BAND_STRIP_BOUNDS_BYTES;
    let shape_words = usize::from(CARDS) * shapes_per_card + PLACEMENT_BYTES;
    shape_words.next_multiple_of(INSTANCE_BYTES) + instances * (INSTANCE_BYTES + INDEX_BYTES)
}

fn plan_50_card_frame(
    label: TimingLabel,
    extent: PixelExtent,
    session: &mut FrameSession,
    planner: &mut FramePlanner,
    plan: &mut ExecutionPlan,
) -> Result<(), DrawError> {
    let (radii, inner_radii) = (CornerRadii::uniform(12.0)?, CornerRadii::uniform(10.0)?);
    let mut cards = Vec::new();
    for index in 0..CARDS {
        let x = 24.0 + f64::from(index % CARD_COLUMNS) * 124.0;
        let y = 24.0 + f64::from(index / CARD_COLUMNS) * 136.0;
        let card = RoundedRect::new(PixelRect::from_origin_size(x, y, 112.0, 120.0)?, radii);
        let inner = RoundedRect::new(
            PixelRect::from_origin_size(x + 2.0, y + 2.0, 108.0, 116.0)?,
            inner_radii,
        );
        let shadow = RoundedShadow {
            caster: card,
            sigma: PositiveScalar::new(8.0)?,
            color: WorkingColor::from_srgb_u8(0, 0, 0, 90),
            interior: ShadowInterior::Cut,
        };
        cards.push((card, inner, shadow));
    }
    let mut draft = session.begin(extent);
    draft.clear(WorkingColor::from_srgb_u8(18, 20, 28, 255));
    draft.time_whole_frame(label);
    draft.draw(|leaf| {
        for (card, inner, shadow) in cards {
            leaf.rounded_shadow(shadow);
            leaf.fill_rounded_rect(
                card,
                Paint::solid(WorkingColor::from_srgb_u8(42, 48, 62, 255)),
            );
            leaf.fill_band(
                card,
                inner,
                Paint::solid(WorkingColor::from_srgb_u8(120, 140, 180, 120)),
            );
        }
    });
    planner.plan_into(draft.finish_borrowed(), plan)
}

struct MeasuredFrame {
    plan_time: Duration,
    metrics: FrameMetrics,
    gpu_times: Vec<Duration>,
}

struct Spread {
    median: Duration,
    low: Duration,
    high: Duration,
}

impl Spread {
    fn of(mut samples: Vec<Duration>) -> Self {
        samples.sort();
        let at_per_mille = |per_mille: usize| samples[(samples.len() - 1) * per_mille / 1000];
        Self {
            median: at_per_mille(500),
            low: at_per_mille(100),
            high: at_per_mille(900),
        }
    }
}

impl std::fmt::Display for Spread {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} [{}, {}]",
            self.median.as_micros(),
            self.low.as_micros(),
            self.high.as_micros()
        )
    }
}

#[test]
fn a_50_card_frame_takes_one_geometry_and_one_encode_pass_and_uploads_its_instance_and_shape_records()
-> Result<(), DeviceTestFailure> {
    let extent = PixelExtent::new(1280, 720)?;
    let mut session = FrameSession::default();
    let mut planner = FramePlanner::default();
    let mut plan = ExecutionPlan::empty(extent);
    let mut pooled = open_test_device()?;
    let mut backend = new_draw_backend(&mut pooled)?;
    let (device, queue) = pooled.device_and_queue();
    let mut target = create_render_target(
        device,
        queue,
        vk::Extent2D {
            width: extent.width(),
            height: extent.height(),
        },
    )?;
    let label = TimingLabel::numbered(1);
    let mut frame = || -> Result<MeasuredFrame, DeviceTestFailure> {
        let started = ThreadCpuStamp::now()?;
        plan_50_card_frame(label, extent, &mut session, &mut planner, &mut plan)?;
        let plan_time = started.until(ThreadCpuStamp::now()?);
        let completed = backend.execute_plan(&mut target.on(queue), &plan)?;
        let gpu_times = (completed.timings?.finished.iter())
            .flat_map(|finished| &finished.passes)
            .map(|pass| pass.elapsed)
            .collect();
        Ok(MeasuredFrame {
            plan_time,
            metrics: completed.metrics,
            gpu_times,
        })
    };
    let (passes, draw_calls) = (2, usize::from(GEOMETRY_DRAW_CALLS) + 1);
    for warm_index in 0..WARM_UP_FRAMES {
        let warm_up = frame()?.metrics;
        let expected = if warm_index == 0 {
            (passes + 1, draw_calls + 1)
        } else {
            (passes, draw_calls)
        };
        assert_eq!((warm_up.pass_count, warm_up.draw_calls), expected);
    }
    let samples = (0..MEASURED_FRAMES)
        .map(|_| frame())
        .collect::<Result<Vec<_>, _>>()?;
    let uploaded = steady_frame_bytes();
    for MeasuredFrame { metrics, .. } in &samples {
        assert_eq!(
            (metrics.pass_count, metrics.draw_calls),
            (passes, draw_calls)
        );
        assert_eq!(metrics.uploaded_bytes, uploaded);
    }
    let submissions = (samples.iter())
        .map(|sample| Ok(sample.metrics.cpu_time?.submission))
        .collect::<Result<Vec<_>, DeviceTestFailure>>()?;
    let times: Vec<SubmissionTimes> = submissions.into_iter().flatten().collect();
    assert_eq!(times.len(), MEASURED_FRAMES);
    let spread =
        |pick: fn(&SubmissionTimes) -> Duration| Spread::of(times.iter().map(pick).collect());
    eprintln!(
        "50-card 1280x720 steady frame over {MEASURED_FRAMES} frames after {WARM_UP_FRAMES} warm-up: \
         primitives={}, passes={passes}, draw_calls={draw_calls}, uploaded_bytes={uploaded}; \
         median [p10, p90] in us of thread CPU time: plan={}, prepare={}, record_and_submit={}; \
         of GPU time: labelled pass={}",
        plan.metrics().primitive_count,
        Spread::of(samples.iter().map(|sample| sample.plan_time).collect()),
        spread(|times| times.prepare),
        spread(|times| times.record_and_submit),
        Spread::of(
            samples
                .iter()
                .flat_map(|sample| sample.gpu_times.iter().copied())
                .collect()
        ),
    );
    Ok(())
}
