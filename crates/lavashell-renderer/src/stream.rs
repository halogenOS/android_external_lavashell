// SPDX-License-Identifier: GPL-3.0-only

mod latched;
mod release;

pub use latched::{LatchedFrames, UNBOUND_FRAMES};

use crate::error::MultipleFailures;
use crate::{Painter, StreamFrames, StreamRejection};
use lavashell_core::prelude::{PixelSize, Presented, StreamId, StreamImage};
use lavashell_draw::{ExternalColor, ExternalImageId, PixelRange};
use std::ops::Range;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Latch {
    Frame(StreamImage),
    Unchanged,
    Rejected(StreamRejection),
}

pub enum Taken<F> {
    Nothing,
    Frame(F),
    Rejected(StreamRejection),
}

pub trait ProducedFrame {
    type BufferKey: Ord + Copy;
    type Queue: BufferQueue + Clone;
    type ReleaseFence;

    fn buffer_key(&self) -> Self::BufferKey;

    fn queue(&self) -> &Self::Queue;

    fn crop(&self) -> PixelRange;

    fn color(&self) -> ExternalColor;

    fn generation(&self) -> Option<u64> {
        None
    }

    fn size(&self) -> PixelSize {
        let length = |range: Range<u32>| range.end.saturating_sub(range.start);
        let crop = self.crop();
        PixelSize::new(length(crop.columns), length(crop.rows))
    }

    fn release(self, after: Option<Self::ReleaseFence>);
}

pub trait BufferQueue {
    fn exists(&self) -> bool;
}

pub struct LatchAccess(());

pub trait FrameSource {
    type Frame: ProducedFrame;
    type Error: std::error::Error + 'static;

    fn take_newest(&mut self, access: &LatchAccess) -> Result<Taken<Self::Frame>, Self::Error>;

    fn record_latch(&mut self, access: &LatchAccess, frame: &Self::Frame);

    fn take_removed_buffers(
        &mut self,
        access: &LatchAccess,
    ) -> impl Iterator<Item = Result<<Self::Frame as ProducedFrame>::BufferKey, Self::Error>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionStatus {
    Pending,
    Complete,
}

pub trait Completions {
    type Completion;
    type Error: std::error::Error + MultipleFailures + 'static;

    fn status(&self, completion: &Self::Completion) -> Result<CompletionStatus, Self::Error>;
}

pub enum Sampling<S> {
    Sampled(S),
    Rejected(StreamRejection),
}

pub trait FrameSampler: Completions {
    type Frame: ProducedFrame;
    type Sampled;

    fn sample(&self, frame: &Self::Frame) -> Result<Sampling<Self::Sampled>, Self::Error>;

    fn copy_release_fence(
        &self,
        fence: &<Self::Frame as ProducedFrame>::ReleaseFence,
    ) -> Result<<Self::Frame as ProducedFrame>::ReleaseFence, Self::Error>;
}

pub trait FrameImporter: FrameSampler {
    type Gpu;
    type Import;

    fn import(&self, sampled: &Self::Sampled) -> Result<Self::Import, Self::Error>;

    fn sampled_color(&self, import: &Self::Import, produced: ExternalColor) -> ExternalColor;
}

pub trait ImportHandBack: FrameImporter {
    fn release(
        &mut self,
        gpu: &mut Self::Gpu,
        imports: &[Rc<Self::Import>],
    ) -> Result<Option<<Self::Frame as ProducedFrame>::ReleaseFence>, Self::Error>;

    fn completion(&self, gpu: &mut Self::Gpu) -> Result<Self::Completion, Self::Error>;

    fn poll(&mut self, gpu: &mut Self::Gpu) -> Result<(), Self::Error>;
}

pub struct BoundImport<I> {
    pub image: ExternalImageId,
    pub import: Rc<I>,
}

pub struct FrameDevice<'a, G, I> {
    pub gpu: &'a mut G,
    pub painter: &'a mut Painter,
    pub streams: &'a StreamFrames,
    pub imports: Vec<BoundImport<I>>,
}

pub trait StreamBackend {
    type Gpu;
    type Import;
    type Error: std::error::Error + 'static;

    fn draw<T>(
        &mut self,
        gpu: &mut Self::Gpu,
        painter: &mut Painter,
        tree: Presented<'_>,
        draw: impl FnOnce(FrameDevice<'_, Self::Gpu, Self::Import>) -> T,
    ) -> (T, Result<(), Self::Error>);
}

pub struct Stream<S> {
    id: StreamId,
    source: S,
    latest: Option<StreamImage>,
}

impl<I> BoundImport<I> {
    fn shared(&self) -> Self {
        Self {
            image: self.image.clone(),
            import: Rc::clone(&self.import),
        }
    }
}

impl<S: FrameSource> Stream<S> {
    #[must_use]
    pub fn new(source: S) -> Self {
        Self::with_id(StreamId::default(), source)
    }

    #[must_use]
    pub fn with_id(id: StreamId, source: S) -> Self {
        Self {
            id,
            source,
            latest: None,
        }
    }

    #[must_use]
    pub fn id(&self) -> StreamId {
        self.id.clone()
    }

    #[must_use]
    pub fn source(&self) -> &S {
        &self.source
    }

    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    #[must_use]
    pub fn drawn_size(&self) -> Option<PixelSize> {
        self.latest.as_ref().map(|image| image.size)
    }

    fn next_image(&mut self, frame: &S::Frame) -> StreamImage {
        let generation = frame
            .generation()
            .unwrap_or_else(|| self.latest.as_ref().map_or(1, |image| image.generation + 1));
        let image = StreamImage {
            stream: self.id.clone(),
            generation,
            size: frame.size(),
        };
        self.latest = Some(image.clone());
        image
    }
}
