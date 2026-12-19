// SPDX-License-Identifier: GPL-3.0-only
use super::release::ReleaseTracker;
use super::{
    BoundImport, BufferQueue, FrameDevice, FrameSource, ImportHandBack, Latch, LatchAccess,
    ProducedFrame, Stream, StreamBackend, Taken,
};
use crate::error::FailureList;
use crate::{Painter, Sampling, StreamFrames};
use lavashell_core::prelude::{Presented, StreamId, StreamImage};
use lavashell_core::scene::tree::LeafContent;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque, btree_map};
use std::rc::Rc;

pub const UNBOUND_FRAMES: u8 = 2;

struct Shown<I: ImportHandBack> {
    generation: u64,
    frame: I::Frame,
    import: BoundImport<I::Import>,
}

struct Pending<I: ImportHandBack> {
    image: StreamImage,
    frame: I::Frame,
    sampled: I::Sampled,
}

struct Slots<I: ImportHandBack> {
    shown: Option<Shown<I>>,
    waiting: VecDeque<Pending<I>>,
}

impl<I: ImportHandBack> Default for Slots<I> {
    fn default() -> Self {
        Self {
            shown: None,
            waiting: VecDeque::new(),
        }
    }
}

struct CachedImport<I: ImportHandBack> {
    stream: StreamId,
    queue: <I::Frame as ProducedFrame>::Queue,
    import: Rc<I::Import>,
}

pub struct LatchedFrames<I: ImportHandBack> {
    frames: StreamFrames,
    latched: HashMap<StreamId, Slots<I>>,
    imports: BTreeMap<<I::Frame as ProducedFrame>::BufferKey, CachedImport<I>>,
    importer: I,
    releases: ReleaseTracker<I>,
    detach_failures: FailureList<I::Error>,
}

impl<I: ImportHandBack> LatchedFrames<I> {
    #[must_use]
    pub fn new(importer: I) -> Self {
        Self {
            frames: StreamFrames::default(),
            latched: HashMap::new(),
            imports: BTreeMap::new(),
            importer,
            releases: ReleaseTracker::default(),
            detach_failures: FailureList::default(),
        }
    }

    #[must_use]
    pub fn importer(&self) -> &I {
        &self.importer
    }

    pub fn latch<S>(&mut self, painter: &Painter, stream: &mut Stream<S>) -> Result<Latch, I::Error>
    where
        S: FrameSource<Frame = I::Frame>,
        I::Error: From<S::Error>,
    {
        let access = LatchAccess(());
        let mut failures = FailureList::default();
        let removed: BTreeSet<_> = (stream.source.take_removed_buffers(&access))
            .filter_map(|removal| match removal {
                Ok(buffer) => Some(buffer),
                Err(failure) => {
                    failures.push(I::Error::from(failure));
                    None
                }
            })
            .collect();
        self.imports.retain(|buffer, _| !removed.contains(buffer));
        failures.into_result()?;
        self.releases.return_finished(&self.importer)?;
        let frame = match stream.source.take_newest(&access)? {
            Taken::Nothing => return Ok(Latch::Unchanged),
            Taken::Rejected(rejection) => {
                painter.reject_stream_frame(rejection);
                return Ok(Latch::Rejected(rejection));
            }
            Taken::Frame(frame) => frame,
        };
        let sampled = match self.importer.sample(&frame)? {
            Sampling::Sampled(sampled) => sampled,
            Sampling::Rejected(rejection) => {
                frame.release(None);
                painter.reject_stream_frame(rejection);
                return Ok(Latch::Rejected(rejection));
            }
        };
        let image = stream.next_image(&frame);
        stream.source.record_latch(&access, &frame);
        let slots = self.latched.entry(stream.id.clone()).or_default();
        slots.waiting.push_back(Pending {
            image: image.clone(),
            frame,
            sampled,
        });
        let superseded = slots
            .waiting
            .len()
            .saturating_sub(usize::from(UNBOUND_FRAMES));
        for dropped in slots.waiting.drain(..superseded) {
            dropped.frame.release(None);
        }
        Ok(Latch::Frame(image))
    }

    pub fn detach(&mut self, stream: &StreamId) {
        let released = self.unlatch(stream);
        self.detach_failures.add(released);
        self.imports.retain(|_, cached| cached.stream != *stream);
    }

    fn import(&mut self, painter: &Painter, tree: Presented<'_>) -> Result<(), I::Error> {
        let mut failures = FailureList::default();
        failures.add(self.prune());
        if self.latched.values().all(|slots| slots.waiting.is_empty()) {
            return failures.into_result();
        }
        let drawn = (tree.paint_order().leaves()).filter_map(|leaf| match leaf.content {
            LeafContent::Stream(stream) => Some(stream.image()),
            LeafContent::Packet(_) | LeafContent::Image(_) => None,
        });
        for image in drawn {
            let taken = (self.latched.get_mut(&image.stream)).and_then(|slots| {
                let shown = slots
                    .shown
                    .as_ref()
                    .is_some_and(|shown| shown.generation == image.generation);
                if shown {
                    return None;
                }
                let place = (slots
                    .waiting
                    .iter()
                    .rposition(|pending| pending.image.generation <= image.generation))?;
                slots.waiting.remove(place)
            });
            let Some(pending) = taken else {
                continue;
            };
            match self.bind(&image.stream, pending) {
                Ok(previous) => {
                    if let Some(previous) = previous {
                        failures.add(self.releases.release(&self.importer, previous.frame));
                    }
                }
                Err(cause) => painter.reject_stream_import(&cause),
            }
        }
        failures.into_result()
    }

    fn bind(
        &mut self,
        stream: &StreamId,
        pending: Pending<I>,
    ) -> Result<Option<Shown<I>>, I::Error> {
        let importer = &self.importer;
        let import = match self.imports.entry(pending.frame.buffer_key()) {
            btree_map::Entry::Occupied(cached) => cached.get().import.clone(),
            btree_map::Entry::Vacant(slot) => match importer.import(&pending.sampled) {
                Ok(import) => {
                    let cached = CachedImport {
                        stream: stream.clone(),
                        queue: pending.frame.queue().clone(),
                        import: Rc::new(import),
                    };
                    slot.insert(cached).import.clone()
                }
                Err(cause) => {
                    pending.frame.release(None);
                    return Err(cause);
                }
            },
        };
        let color = importer.sampled_color(&import, pending.frame.color());
        let image = self
            .frames
            .bind(&pending.image, pending.frame.crop(), color);
        let generation = pending.image.generation;
        let slots = self.latched.entry(stream.clone()).or_default();
        while let Some(earlier) = slots
            .waiting
            .pop_front_if(|earlier| earlier.image.generation < generation)
        {
            earlier.frame.release(None);
        }
        Ok(slots.shown.replace(Shown {
            generation,
            frame: pending.frame,
            import: BoundImport { image, import },
        }))
    }

    fn release(&mut self, gpu: &mut I::Gpu) -> Result<(), I::Error> {
        let imports = (self.latched.values())
            .filter_map(|slots| Some(Rc::clone(&slots.shown.as_ref()?.import.import)))
            .collect::<Vec<_>>();
        let mut failures = FailureList::default();
        failures.add(self.releases.attach_completions(&self.importer, gpu));
        if !imports.is_empty() {
            let handed_back = self.importer.release(gpu, &imports);
            failures.add(self.releases.wait_for(&self.importer, gpu, handed_back));
        }
        failures.add(self.releases.return_finished(&self.importer));
        failures.add(self.importer.poll(gpu));
        failures.into_result()
    }

    fn unlatch(&mut self, stream: &StreamId) -> Result<(), I::Error> {
        let Some(slots) = self.latched.remove(stream) else {
            return Ok(());
        };
        self.frames.retire(stream);
        let mut failures = FailureList::default();
        for pending in slots.waiting {
            pending.frame.release(None);
        }
        if let Some(shown) = slots.shown {
            failures.add(self.releases.release(&self.importer, shown.frame));
        }
        failures.into_result()
    }

    fn prune(&mut self) -> Result<(), I::Error> {
        self.imports.retain(|_, cached| cached.queue.exists());
        let mut failures = FailureList::default();
        self.latched.retain(|stream, slots| {
            let mut kept = VecDeque::new();
            while let Some(pending) = slots.waiting.pop_front() {
                if pending.frame.queue().exists() {
                    kept.push_back(pending);
                } else {
                    pending.frame.release(None);
                }
            }
            slots.waiting = kept;
            if slots
                .shown
                .as_ref()
                .is_some_and(|shown| !shown.frame.queue().exists())
            {
                if let Some(shown) = slots.shown.take() {
                    failures.add(self.releases.release(&self.importer, shown.frame));
                }
                self.frames.retire(stream);
            }
            slots.shown.is_some() || !slots.waiting.is_empty()
        });
        failures.into_result()
    }
}

impl<I: ImportHandBack> StreamBackend for LatchedFrames<I> {
    type Gpu = I::Gpu;
    type Import = I::Import;
    type Error = I::Error;

    fn draw<T>(
        &mut self,
        gpu: &mut Self::Gpu,
        painter: &mut Painter,
        tree: Presented<'_>,
        draw: impl FnOnce(FrameDevice<'_, Self::Gpu, Self::Import>) -> T,
    ) -> (T, Result<(), I::Error>) {
        let mut failures = FailureList::default();
        failures.add(std::mem::take(&mut self.detach_failures).into_result());
        failures.add(self.import(painter, tree));
        let imports = (self.latched.values())
            .filter_map(|slots| Some(slots.shown.as_ref()?.import.shared()))
            .collect();
        let drawn = draw(FrameDevice {
            gpu,
            painter,
            streams: &self.frames,
            imports,
        });
        failures.add(self.release(gpu));
        (drawn, failures.into_result())
    }
}
