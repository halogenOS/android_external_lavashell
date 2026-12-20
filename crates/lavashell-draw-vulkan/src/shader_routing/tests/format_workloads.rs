// SPDX-License-Identifier: GPL-3.0-only
use super::super::*;
use super::smaller_groups_much_faster;
use crate::pipelines::Pipelines;
use crate::shader_calibration::{CalibrationKey, StoredCalibration};
use crate::test_device::{DeviceTestFailure, open_test_device};
use lavashell_draw::{BlendMode, PixelExtent, ProgramLayer};
use lavashell_draw_gpu::DrawnShading;
use lavashell_draw_shaders::{BlendRoute, Brushing, MenuGroup, MenuGroups};
use lavashell_enum_values::FlagSet;
use lavashell_vulkan::{MeasuredShaderCalibration, ShaderProbes};
use std::sync::Arc;

const FINISHED_FRAME: SubmittedFrame<'static> = SubmittedFrame {
    finished_a_frame: true,
    app_frame_gpu: &[],
    frame_interval: None,
    refresh_cycle: None,
    has_timestamps: true,
};

#[test]
fn workloads_stay_partitioned_by_target_format_and_prebuild_per_format()
-> Result<(), DeviceTestFailure> {
    let mut device = open_test_device()?;
    let cache = device.seed_pipeline_cache()?;
    let mut pipelines = Pipelines::new(cache, &ProgramLayer::default())?;
    let key = CalibrationKey::of(&device.physical_device().properties());
    let costs = smaller_groups_much_faster()?;
    let record = StoredCalibration::encode(&costs, MenuGroups::new(MenuGroup::ALL), &key)?;
    let store = CalibrationStore::new(key, MeasuredShaderCalibration::default());
    let mut routing = ShaderRouting::calibrating(store, Some(&record), ShaderProbes::Allowed);
    routing.route_by(Arc::new(Partition::full()));

    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Calibrated {
        costs,
        pending_switch: None,
    };
    calibration.frames_since_evaluation = FRAMES_BETWEEN_EVALUATIONS - 1;

    let range = PixelExtent::new(64, 64)?.pixel_range();
    let srgb_piece = DrawnShading {
        brushing: Brushing::Shape,
        route: BlendRoute::SingleSource(BlendMode::SrcOver),
        needs: MenuGroup::Rects.group().features(),
    };
    let rec2020_piece = DrawnShading {
        brushing: Brushing::Ramp,
        route: BlendRoute::SingleSource(BlendMode::SrcOver),
        needs: MenuGroup::RectGradients.group().features(),
    };
    if let Some(workload) = routing.pieces(TargetFormat::Rgba8Srgb).workload {
        workload.count_drawn(srgb_piece, Some(&range));
    }
    if let Some(workload) = routing.pieces(TargetFormat::Rgba16F).workload {
        workload.count_drawn(rec2020_piece, Some(&range));
    }

    let calibration = (routing.calibration.as_ref())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    assert_eq!(calibration.workloads.len(), 2);
    assert_eq!(
        calibration.workloads[&TargetFormat::Rgba8Srgb]
            .drawn()
            .collect::<Vec<_>>(),
        vec![srgb_piece]
    );
    assert_eq!(
        calibration.workloads[&TargetFormat::Rgba16F]
            .drawn()
            .collect::<Vec<_>>(),
        vec![rec2020_piece]
    );

    routing.frame_submitted(&mut pipelines, FINISHED_FRAME);

    let calibration = (routing.calibration.as_ref())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    assert_eq!(calibration.workloads.len(), 2);
    assert!((calibration.workloads.values()).all(|tracker| {
        tracker.drawn().next().is_none()
            && tracker.pixels().next().is_none()
            && tracker.adjacent().next().is_none()
    }));

    let CalibrationState::Calibrated {
        pending_switch: Some(pending),
        ..
    } = &calibration.state
    else {
        return Err(DeviceTestFailure::Missing("a pending partition switch"));
    };
    let expected = vec![
        PipelineKey::Draw(
            srgb_piece.brushing,
            srgb_piece.route,
            pending.partition.group_of(srgb_piece.needs),
            TargetFormat::Rgba8Srgb,
        ),
        PipelineKey::Draw(
            rec2020_piece.brushing,
            rec2020_piece.route,
            pending.partition.group_of(rec2020_piece.needs),
            TargetFormat::Rgba16F,
        ),
    ];
    for key in &expected {
        assert!(
            pending.keys.contains(key),
            "missing expected prebuild key {key:?}"
        );
        assert!(
            routing
                .compiler
                .as_ref()
                .is_some_and(|compiler| compiler.is_in_flight(*key))
        );
    }
    assert_eq!(pending.keys.len(), expected.len());
    Ok(())
}
