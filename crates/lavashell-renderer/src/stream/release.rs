// SPDX-License-Identifier: GPL-3.0-only
use super::{CompletionStatus, FrameSampler, ImportHandBack, ProducedFrame};
use crate::error::FailureList;
use std::rc::Rc;

enum Work<C> {
    Submitted(Rc<C>),
    NeedsCompletion,
    Unknown,
}

impl<C> Clone for Work<C> {
    fn clone(&self) -> Self {
        match self {
            Self::Submitted(completion) => Self::Submitted(Rc::clone(completion)),
            Self::NeedsCompletion => Self::NeedsCompletion,
            Self::Unknown => Self::Unknown,
        }
    }
}

enum ReleaseAfter<C, R> {
    Fence(Option<R>),
    Work(Work<C>),
}

struct Held<C, F> {
    work: Work<C>,
    frame: Option<F>,
}

impl<C, F: ProducedFrame> Held<C, F> {
    fn finish(self) {
        if let Some(frame) = self.frame {
            frame.release(None);
        }
    }
}

type ReleaseFence<S> = <<S as FrameSampler>::Frame as ProducedFrame>::ReleaseFence;

pub(super) struct ReleaseTracker<S: ImportHandBack> {
    after: ReleaseAfter<S::Completion, ReleaseFence<S>>,
    held: Vec<Held<S::Completion, S::Frame>>,
}

impl<S: ImportHandBack> Default for ReleaseTracker<S> {
    fn default() -> Self {
        Self {
            after: ReleaseAfter::Fence(None),
            held: Vec::new(),
        }
    }
}

impl<S: ImportHandBack> ReleaseTracker<S> {
    pub fn attach_completions(&mut self, importer: &S, gpu: &mut S::Gpu) -> Result<(), S::Error> {
        let needs = self
            .held
            .iter()
            .any(|held| matches!(held.work, Work::NeedsCompletion));
        if !needs {
            return Ok(());
        }
        let mut failures = FailureList::default();
        let work = submitted_work(importer, gpu, &mut failures);
        for held in &mut self.held {
            if matches!(held.work, Work::NeedsCompletion) {
                held.work = work.clone();
            }
        }
        failures.into_result()
    }

    pub fn wait_for(
        &mut self,
        importer: &S,
        gpu: &mut S::Gpu,
        handed_back: Result<Option<ReleaseFence<S>>, S::Error>,
    ) -> Result<(), S::Error> {
        let mut failures = FailureList::default();
        let after = match handed_back {
            Ok(fence) => ReleaseAfter::Fence(fence),
            Err(error) => {
                failures.push(error);
                ReleaseAfter::Work(submitted_work(importer, gpu, &mut failures))
            }
        };
        if let ReleaseAfter::Work(Work::Submitted(work)) = std::mem::replace(&mut self.after, after)
        {
            self.hold(None, Work::Submitted(work));
        }
        failures.into_result()
    }

    pub fn release(&mut self, sampler: &S, frame: S::Frame) -> Result<(), S::Error> {
        let copied = match &self.after {
            ReleaseAfter::Fence(fence) => (fence.as_ref())
                .map(|fence| sampler.copy_release_fence(fence))
                .transpose(),
            ReleaseAfter::Work(work) => {
                let work = work.clone();
                self.hold(Some(frame), work);
                return Ok(());
            }
        };
        match copied {
            Ok(fence) => {
                frame.release(fence);
                Ok(())
            }
            Err(error) => {
                self.hold(Some(frame), Work::NeedsCompletion);
                Err(error)
            }
        }
    }

    pub fn return_finished(&mut self, sampler: &S) -> Result<(), S::Error> {
        let mut failures = FailureList::default();
        for held in std::mem::take(&mut self.held) {
            let status = match &held.work {
                Work::Submitted(completion) => sampler.status(completion),
                Work::NeedsCompletion | Work::Unknown => Ok(CompletionStatus::Pending),
            };
            match status {
                Ok(CompletionStatus::Complete) => held.finish(),
                Ok(CompletionStatus::Pending) => self.held.push(held),
                Err(error) => {
                    failures.push(error);
                    self.held.push(held);
                }
            }
        }
        failures.into_result()
    }

    fn hold(&mut self, frame: Option<S::Frame>, work: Work<S::Completion>) {
        self.held.push(Held { work, frame });
    }
}

fn submitted_work<I: ImportHandBack>(
    importer: &I,
    gpu: &mut I::Gpu,
    failures: &mut FailureList<I::Error>,
) -> Work<I::Completion> {
    match importer.completion(gpu) {
        Ok(completion) => Work::Submitted(Rc::new(completion)),
        Err(error) => {
            failures.push(error);
            Work::Unknown
        }
    }
}
