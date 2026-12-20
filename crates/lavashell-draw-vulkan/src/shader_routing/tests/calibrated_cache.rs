// SPDX-License-Identifier: GPL-3.0-only
use super::super::probe_link::ProbeRun;
use super::super::*;
use super::smaller_groups_much_faster;
use crate::pipelines::{PipelineKey, Pipelines};
use crate::shader_calibration::{CalibrationKey, ProbeReply};
use crate::test_device::{DeviceTestFailure, open_test_device};
use lavashell_actor::mailbox;
use lavashell_draw::{BlendMode, ProgramLayer};
use lavashell_draw_shaders::{BlendRoute, Brushing, ShaderGroup};
use lavashell_vulkan::{MeasuredShaderCalibration, PipelineCache, ShaderProbes};

#[test]
fn calibrated_reply_merges_probe_pipelines_into_the_renderer_cache() -> Result<(), DeviceTestFailure>
{
    let mut device = open_test_device()?;
    let renderer_cache = device.seed_pipeline_cache()?;
    let mut pipelines = Pipelines::new(renderer_cache, &ProgramLayer::default())?;
    let (sibling_device, sibling_queue) = device.create_sibling(None)?;
    let sibling_cache = PipelineCache::new(&sibling_device, Some(&pipelines.cache_bytes()?))?;
    let mut probe_pipelines = Pipelines::new(sibling_cache, &ProgramLayer::default())?;
    let key = PipelineKey::Draw(
        Brushing::Shape,
        BlendRoute::SingleSource(BlendMode::SrcOver),
        ShaderGroup::full(),
        TargetFormat::Rgba8Srgb,
    );
    probe_pipelines.prepare([key])?;
    let built_by_worker = probe_pipelines.pipelines_built();
    let pipeline_bytes = probe_pipelines.cache_bytes()?;
    drop((probe_pipelines, sibling_device));
    sibling_queue.retire_device();
    assert_ne!(built_by_worker, 0);
    assert_eq!(pipelines.pipelines_built(), 0);

    let key = CalibrationKey::of(&device.physical_device().properties());
    let measured = MeasuredShaderCalibration::default();
    let store = CalibrationStore::new(key, measured.clone());
    let mut routing = ShaderRouting::calibrating(store, None, ShaderProbes::Allowed);
    let (requests_tx, requests_rx) = mailbox();
    let (replies_tx, replies_rx) = mailbox();
    let probe_link = ProbeLink {
        requests: Some(requests_tx),
        replies: replies_rx,
        handle: None,
        run: ProbeRun::Active,
    };
    let calibration = (routing.calibration.as_mut())
        .ok_or(DeviceTestFailure::Missing("calibrating shader routing"))?;
    calibration.state = CalibrationState::Probing(probe_link);

    let costs = smaller_groups_much_faster()?;
    let Ok(()) = replies_tx.deliver(ProbeReply::Calibrated {
        costs,
        pipeline_bytes,
        built_pipelines: built_by_worker,
    }) else {
        return Err(DeviceTestFailure::Missing("open reply mailbox"));
    };

    routing.start_frame(&mut pipelines);

    assert_eq!(pipelines.pipelines_built(), built_by_worker);
    assert!(matches!(
        routing
            .calibration
            .as_ref()
            .map(|calibration| &calibration.state),
        Some(CalibrationState::Calibrated {
            pending_switch: None,
            ..
        })
    ));
    assert!(measured.take().is_some());
    assert!(requests_rx.take_arrived().is_err());
    Ok(())
}
