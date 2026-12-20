// SPDX-License-Identifier: GPL-3.0-only

use crate::{CommitError, DrawError, Error, StartError, StateError};
use lavashell_core::prelude::NumberError;
use lavashell_core::retained::UnbalancedRestore;
use lavashell_core::scene::tree::ApplyError;
use lavashell_ids::IdsExhausted;
use lavashell_platform::AttachError;
use lavashell_renderer::DrawFailure;
use std::convert::Infallible;
use std::num::TryFromIntError;

#[derive(Debug, thiserror::Error)]
pub(crate) enum TestError {
    #[error(transparent)]
    VulkanRenderer(#[from] Error),
    #[error(transparent)]
    Renderer(#[from] lavashell_renderer::Error),
    #[error(transparent)]
    SelectBackend(#[from] lavashell_store::SelectionError<lavashell_draw::DrawError>),
    #[error(transparent)]
    FontRegistration(#[from] lavashell_renderer::FontRegistrationError),
    #[error(transparent)]
    State(#[from] StateError),
    #[error(transparent)]
    StateDraw(#[from] DrawError<Infallible>),
    #[error(transparent)]
    StartWithStreams(#[from] StartError<Error>),
    #[error(transparent)]
    StreamsDraw(#[from] DrawError<Infallible, Error>),
    #[error(transparent)]
    StateCommit(#[from] CommitError<Infallible>),
    #[error(transparent)]
    DrawFailure(#[from] DrawFailure),
    #[error(transparent)]
    Scene(#[from] ApplyError),
    #[error(transparent)]
    Packet(#[from] UnbalancedRestore),
    #[error(transparent)]
    Vulkan(#[from] lavashell_vulkan::Error),
    #[error(transparent)]
    Draw(#[from] lavashell_draw::DrawError),
    #[error(transparent)]
    Shader(#[from] lavashell_draw_shaders::DrawShaderError),
    #[error(transparent)]
    Spirv(#[from] lavashell_vulkan::ShaderError),
    #[error(transparent)]
    SpirvVal(#[from] lavashell_test_vulkan::SpirvValError),
    #[error(transparent)]
    Programs(#[from] lavashell_draw::ProgramRegisteredTwice),
    #[error(transparent)]
    Scalar(#[from] lavashell_draw::ScalarError),
    #[error(transparent)]
    PixelImage(#[from] lavashell_core::prelude::PixelImageError),
    #[error(transparent)]
    ImageFile(#[from] lavashell_draw_image::ImageFileError),
    #[error(transparent)]
    Buffer(#[from] lavashell_vulkan::BufferError),
    #[error(transparent)]
    Readback(#[from] lavashell_test_vulkan_readback::ReadbackError),
    #[error(transparent)]
    ForeignProducer(#[from] lavashell_test_vulkan::ForeignProducerError),
    #[error(transparent)]
    WritePng(#[from] lavashell_test_draw_reference::PngWriteError),
    #[error(transparent)]
    Number(#[from] NumberError),
    #[error("a number does not fit in the integer type")]
    Integer(#[from] TryFromIntError),
    #[error("the result does not contain {0}")]
    Missing(&'static str),
    #[error(transparent)]
    PlanReference(#[from] lavashell_renderer::FramePlanError<Infallible>),
    #[error(transparent)]
    Cache(#[from] lavashell_platform::CacheError),
    #[error(transparent)]
    CacheStore(#[from] crate::test_cache_store::MemoryStoreError),
    #[error(transparent)]
    Points(#[from] lavashell_core::shape::PointsError),
    #[error(transparent)]
    Outline(#[from] lavashell_renderer::OutlineError),
    #[error(transparent)]
    Frame(#[from] lavashell_test_fixtures::FrameFailure),
    #[error("no more surface ids could be issued")]
    SurfaceIds(#[from] IdsExhausted),
    #[error("{0} is not set")]
    UnsetVariable(&'static str),
    #[error("the importer rejected a test buffer: {0}")]
    Rejected(lavashell_renderer::StreamRejection),
    #[error("the test process has a logger that is not the recorder of the test")]
    Logger(#[source] &'static log::SetLoggerError),
    #[error("the test cache writer could not start")]
    SpawnCacheWriter(#[from] lavashell_actor::SpawnError<Infallible>),
    #[error("the shutdown wake channel closed before shutdown finished")]
    WakeClosed(#[from] std::sync::mpsc::RecvError),
}

impl<C, S> From<Box<AttachError<StateError, C, S>>> for TestError {
    fn from(failed: Box<AttachError<StateError, C, S>>) -> Self {
        Self::State(failed.error)
    }
}
