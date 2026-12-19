// SPDX-License-Identifier: GPL-3.0-only
use crate::BufferSizes;
use crate::error::Error;
use crate::fenced_image::{AcquiredImage, WriteProgress, acquire_next};
use crate::native_api::{BufferDescription, CropRect, ForeignImports};
use lavashell_actor::Latest;
use lavashell_core::prelude::PixelSize;
use lavashell_draw::{ColorPrimaries, ExternalColor, PixelRange, SampledTransfer};
use lavashell_renderer::{
    BufferQueue, FrameSource, LatchAccess, ProducedFrame, StreamRejection, Taken, UNBOUND_FRAMES,
};
use std::os::fd::{BorrowedFd, OwnedFd};
use std::rc::{Rc, Weak};
use std::sync::{Arc, mpsc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamFormat {
    Private,
    Rgba8888,
}

const READER_PRIMARIES: ColorPrimaries = ColorPrimaries::Srgb;
const READER_TRANSFER: SampledTransfer = SampledTransfer::Srgb;

const IMAGES_ACQUIRED_AT_ONCE: u8 = HELD + WAITING_FOR_PRODUCER + ACQUIRED_DURING_ONE_LATCH;
const HELD: u8 = 1 + UNBOUND_FRAMES;
const WAITING_FOR_PRODUCER: u8 = 1;
const ACQUIRED_DURING_ONE_LATCH: u8 = 2;

type Wake = Box<dyn Fn() + Send + Sync>;
type WakeSlot = Arc<Latest<Wake>>;

pub struct SurfaceStream<P: ForeignImports> {
    format: StreamFormat,
    wake: WakeSlot,
    unwritten: Option<QueuedFrame<P>>,
    shown: Reader<P>,
    newest: Option<Reader<P>>,
    retiring: Vec<Reader<P>>,
}

impl<P: ForeignImports> SurfaceStream<P> {
    pub fn new(sizes: BufferSizes, format: StreamFormat) -> Result<Self, Error<P>> {
        let wake = WakeSlot::default();
        let shown = Reader::new(sizes, format, &wake)?;
        Ok(Self {
            format,
            shown,
            wake,
            unwritten: None,
            newest: None,
            retiring: Vec::new(),
        })
    }

    pub fn on_frame(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.wake.publish(Box::new(wake));
    }

    #[must_use]
    pub fn native_window(&self) -> &P::Window {
        &self.producing().window
    }

    #[must_use]
    pub fn producer_fence(&self) -> Option<BorrowedFd<'_>> {
        self.unwritten
            .as_ref()
            .and_then(|frame| frame.image.acquire_fence())
    }

    pub fn resize(&mut self, sizes: BufferSizes) -> Result<(), Error<P>> {
        let reader = Reader::new(sizes, self.format, &self.wake)?;
        if let Some(replaced) = self.newest.replace(reader) {
            if let Some(frame) = self
                .unwritten
                .take_if(|frame| frame.reader.is_from(&replaced))
            {
                frame.release(None);
            }
            self.retire(replaced);
        }
        Ok(())
    }

    pub fn release_window(&mut self, window: &P::Window) {
        self.retiring.retain(|reader| reader.window != *window);
        for reader in std::iter::once(&mut self.shown).chain(&mut self.newest) {
            if reader.window == *window {
                reader.released = true;
            }
        }
    }

    fn retire(&mut self, reader: Reader<P>) {
        if !reader.released {
            self.retiring.push(reader);
        }
    }

    fn producing(&self) -> &Reader<P> {
        self.newest.as_ref().unwrap_or(&self.shown)
    }
}

impl<P: ForeignImports> FrameSource for SurfaceStream<P> {
    type Frame = QueuedFrame<P>;
    type Error = Error<P>;

    fn take_newest(&mut self, _: &LatchAccess) -> Result<Taken<QueuedFrame<P>>, Error<P>> {
        let taken = match &self.newest {
            Some(newest) => match newest.take()? {
                Taken::Nothing => self.shown.take()?,
                taken => taken,
            },
            None => self.shown.take()?,
        };
        match taken {
            Taken::Frame(frame) => {
                if let Some(replaced) = self.unwritten.replace(frame) {
                    replaced.release(None);
                }
            }
            Taken::Rejected(rejection) => return Ok(Taken::Rejected(rejection)),
            Taken::Nothing => {}
        }
        let Some(frame) = self.unwritten.take() else {
            return Ok(Taken::Nothing);
        };
        match frame.image.write_progress()? {
            WriteProgress::Finished => Ok(Taken::Frame(frame)),
            WriteProgress::Ongoing => {
                self.unwritten = Some(frame);
                Ok(Taken::Nothing)
            }
        }
    }

    fn record_latch(&mut self, _: &LatchAccess, frame: &QueuedFrame<P>) {
        if let Some(newest) = self.newest.take_if(|newest| frame.reader.is_from(newest)) {
            let replaced = std::mem::replace(&mut self.shown, newest);
            self.retire(replaced);
        }
    }

    fn take_removed_buffers(
        &mut self,
        _: &LatchAccess,
    ) -> impl Iterator<Item = Result<BufferId, Error<P>>> {
        std::iter::once(&self.shown)
            .chain(&self.newest)
            .chain(&self.retiring)
            .flat_map(|reader| reader.removed.try_iter())
            .map(|removal| removal.map_err(Error::RemovedBufferId))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BufferId(u64);

struct Reader<P: ForeignImports> {
    images: P::Reader,
    window: P::Window,
    max: PixelSize,
    removed: mpsc::Receiver<std::io::Result<BufferId>>,
    alive_marker: Rc<()>,
    released: bool,
}

#[derive(Clone)]
pub struct ReaderToken(Weak<()>);

impl ReaderToken {
    fn is_from<P: ForeignImports>(&self, reader: &Reader<P>) -> bool {
        Weak::ptr_eq(&self.0, &Rc::downgrade(&reader.alive_marker))
    }
}

impl BufferQueue for ReaderToken {
    fn exists(&self) -> bool {
        self.0.strong_count() > 0
    }
}

impl<P: ForeignImports> Reader<P> {
    fn new(sizes: BufferSizes, format: StreamFormat, wake: &WakeSlot) -> Result<Self, Error<P>> {
        let mut reader = P::create_reader(
            sizes.default_lengths(),
            format,
            i32::from(IMAGES_ACQUIRED_AT_ONCE),
        )
        .map_err(Error::CreateReader)?;
        let (removals, removed) = mpsc::channel();
        let removed_listener = Box::new(move |id: std::io::Result<u64>| {
            let _stream_dropped_so_nobody_reads_removals = removals.send(id.map(BufferId));
        });
        P::listen_for_removals(&mut reader, removed_listener).map_err(Error::ListenForRemovals)?;
        let wake = wake.clone();
        let frame_listener = Box::new(move || {
            if let Some(wake) = wake.read() {
                wake();
            }
        });
        P::listen_for_frames(&mut reader, frame_listener).map_err(Error::ListenForFrames)?;
        let window = P::reader_window(&reader).map_err(Error::ReaderWindow)?;
        Ok(Self {
            images: reader,
            window,
            max: sizes.max(),
            removed,
            alive_marker: Rc::new(()),
            released: false,
        })
    }

    fn acquire_newest(&self) -> Result<Option<AcquiredImage<P>>, Error<P>> {
        let mut newest = None;
        loop {
            let acquired = match acquire_next::<P>(&self.images) {
                Ok(Some(acquired)) => acquired,
                Ok(None) => return Ok(newest),
                Err(error) => {
                    if let Some(older) = newest {
                        older.return_after(None);
                    }
                    return Err(Error::AcquireFrame(error));
                }
            };
            if let Some(older) = newest.replace(acquired) {
                older.return_after(None);
            }
        }
    }

    fn take(&self) -> Result<Taken<QueuedFrame<P>>, Error<P>> {
        let Some(acquired) = self.acquire_newest()? else {
            return Ok(Taken::Nothing);
        };
        let buffer = acquired.hardware_buffer().map_err(Error::FrameBuffer)?;
        let BufferDescription { size, alpha, .. } = P::describe_buffer(&buffer);
        let bounds = match size.signed() {
            Some(bounds) if size.width <= self.max.width && size.height <= self.max.height => {
                bounds
            }
            _ => {
                acquired.return_after(None);
                return Ok(Taken::Rejected(StreamRejection::TooLarge));
            }
        };
        let crop = acquired.crop_rect().map_err(Error::FrameCrop)?;
        let Some(crop) = visible_crop(&crop, bounds) else {
            acquired.return_after(None);
            return Ok(Taken::Rejected(StreamRejection::CropOutside));
        };
        Ok(Taken::Frame(QueuedFrame {
            id: BufferId(P::buffer_id(&buffer).map_err(Error::BufferId)?),
            buffer,
            crop,
            color: ExternalColor {
                primaries: READER_PRIMARIES,
                transfer: READER_TRANSFER,
                alpha,
            },
            reader: ReaderToken(Rc::downgrade(&self.alive_marker)),
            image: acquired,
        }))
    }
}

fn visible_crop(crop: &CropRect, (width, height): (i32, i32)) -> Option<PixelRange> {
    let visible = |start: i32, end: i32, length: i32| {
        let start = u32::try_from(start.max(0)).ok()?;
        let end = u32::try_from(end.min(length)).ok()?;
        (start < end).then_some(start..end)
    };
    Some(PixelRange {
        columns: visible(crop.left, crop.right, width)?,
        rows: visible(crop.top, crop.bottom, height)?,
    })
}

pub struct QueuedFrame<P: ForeignImports> {
    image: AcquiredImage<P>,
    pub(crate) buffer: P::Buffer,
    pub(crate) crop: PixelRange,
    color: ExternalColor,
    id: BufferId,
    reader: ReaderToken,
}

impl<P: ForeignImports> ProducedFrame for QueuedFrame<P> {
    type BufferKey = BufferId;
    type Queue = ReaderToken;
    type ReleaseFence = OwnedFd;

    fn buffer_key(&self) -> BufferId {
        self.id
    }

    fn queue(&self) -> &ReaderToken {
        &self.reader
    }

    fn crop(&self) -> PixelRange {
        self.crop.clone()
    }

    fn color(&self) -> ExternalColor {
        self.color
    }

    fn release(self, after: Option<OwnedFd>) {
        if self.reader.exists() {
            self.image.return_after(after);
        }
    }
}
