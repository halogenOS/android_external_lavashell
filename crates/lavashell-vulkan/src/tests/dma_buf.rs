// SPDX-License-Identifier: GPL-3.0-only
use super::{POOL_CAPACITY, PooledDevice, PooledDeviceSlot, TestError, pooled_device};
use crate::{
    DMA_BUF_EXTENSIONS, DRM_FORMAT_MOD_LINEAR, Device, DeviceRequest, DmaBufAccess, DmaBufError,
    DmaBufPlan, DrmRenderNode, Features,
};
use ash::vk;
use lavashell_test_ash::SlotPool;
use std::num::NonZeroU8;

fn usage() -> vk::ImageUsageFlags {
    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST
}

fn dma_buf_device() -> Result<PooledDevice, TestError> {
    static DMA_BUF_POOL: SlotPool<PooledDeviceSlot> = SlotPool::new(POOL_CAPACITY);
    let extensions: Vec<_> = DMA_BUF_EXTENSIONS
        .into_iter()
        .chain([
            ash::ext::queue_family_foreign::NAME,
            ash::khr::external_semaphore_fd::NAME,
        ])
        .collect();
    pooled_device(&DMA_BUF_POOL, |physical, queue_family| {
        Device::create(
            physical,
            &DeviceRequest {
                queue_family,
                extensions: &extensions,
                features: Features::default(),
            },
        )
    })
}

#[test]
fn dma_buf_cpu_allocates_linear_single_plane_and_exports_fd() -> Result<(), TestError> {
    let device = dma_buf_device()?;
    let extent = vk::Extent2D {
        width: 32,
        height: 24,
    };
    for (format, bytes_per_pixel) in [
        (vk::Format::R8G8B8A8_UNORM, 4_u32),
        (vk::Format::A2B10G10R10_UNORM_PACK32, 4_u32),
        (vk::Format::R16G16B16A16_SFLOAT, 8_u32),
    ] {
        let plan = DmaBufPlan::resolve(&device, format, extent, usage(), DmaBufAccess::Cpu, None)?;
        let (modifier, buffers) = plan.allocate_set(NonZeroU8::MIN)?;
        assert_eq!(modifier, DRM_FORMAT_MOD_LINEAR);
        assert_eq!(buffers.len(), 1);
        let buffer = &buffers[0];
        assert_eq!(buffer.layout().modifier, DRM_FORMAT_MOD_LINEAR);
        assert_eq!(buffer.layout().planes.len(), 1);
        assert!(buffer.layout().planes[0].row_stride.get() >= extent.width * bytes_per_pixel);
        let fd = buffer.export_fd()?;
        drop(fd);
    }
    Ok(())
}

#[test]
fn dma_buf_gpu_allocates_and_exports_fd_for_all_rgb_formats() -> Result<(), TestError> {
    let device = dma_buf_device()?;
    let extent = vk::Extent2D {
        width: 64,
        height: 48,
    };
    for format in [
        vk::Format::R8G8B8A8_UNORM,
        vk::Format::A2B10G10R10_UNORM_PACK32,
        vk::Format::R16G16B16A16_SFLOAT,
    ] {
        let plan = DmaBufPlan::resolve(&device, format, extent, usage(), DmaBufAccess::Gpu, None)?;
        let (modifier, buffers) = plan.allocate_set(NonZeroU8::MIN.saturating_add(1))?;
        assert_eq!(buffers.len(), 2);
        for buffer in buffers {
            assert_eq!(buffer.layout().modifier, modifier);
            assert!((1..=4).contains(&buffer.layout().planes.len()));
            let fd = buffer.export_fd()?;
            drop(fd);
            let resident = buffer.resident(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
            assert_eq!(resident.image().extent(), extent);
        }
    }
    Ok(())
}

#[test]
fn dma_buf_refuses_empty_extent_distinctly_from_oversized() -> Result<(), TestError> {
    let device = dma_buf_device()?;
    let empty = vk::Extent2D {
        width: 0,
        height: 16,
    };
    let allocated = DmaBufPlan::resolve(
        &device,
        vk::Format::R8G8B8A8_UNORM,
        empty,
        usage(),
        DmaBufAccess::Cpu,
        None,
    )
    .and_then(|plan| plan.allocate_set(NonZeroU8::MIN));
    assert!(matches!(allocated, Err(DmaBufError::EmptyExtent(extent)) if extent == empty));
    Ok(())
}

#[test]
fn dma_buf_refuses_extent_larger_than_device() -> Result<(), TestError> {
    let device = dma_buf_device()?;
    let oversized = vk::Extent2D {
        width: u32::MAX,
        height: u32::MAX,
    };
    let allocated = DmaBufPlan::resolve(
        &device,
        vk::Format::R8G8B8A8_UNORM,
        oversized,
        usage(),
        DmaBufAccess::Cpu,
        None,
    )
    .and_then(|plan| plan.allocate_set(NonZeroU8::MIN));
    assert!(matches!(allocated, Err(DmaBufError::LargerThanDevice(extent)) if extent == oversized));
    Ok(())
}

#[test]
fn dma_buf_refuses_disjoint_modifier_list() -> Result<(), TestError> {
    let device = dma_buf_device()?;
    let extent = vk::Extent2D {
        width: 16,
        height: 16,
    };
    let impossible_modifier = u64::MAX - 1;
    let allocated = DmaBufPlan::resolve(
        &device,
        vk::Format::R8G8B8A8_UNORM,
        extent,
        usage(),
        DmaBufAccess::Gpu,
        Some(&[impossible_modifier]),
    )
    .and_then(|plan| plan.allocate_set(NonZeroU8::MIN));
    assert!(matches!(
        allocated,
        Err(DmaBufError::UnsupportedFormat(vk::Format::R8G8B8A8_UNORM))
    ));
    Ok(())
}

#[test]
fn drm_render_node_encodes_linux_dev_t() {
    let node = DrmRenderNode {
        major: 226,
        minor: 128,
    };
    assert_eq!(node.linux_device_id(), 0xe280);
}

#[test]
fn physical_device_queries_drm_render_node() -> Result<(), TestError> {
    let device = dma_buf_device()?;
    let reported = device.physical_device().drm_render_node()?;
    if let Some(reported) = reported {
        assert_ne!(reported.linux_device_id(), 0);
    }
    Ok(())
}
