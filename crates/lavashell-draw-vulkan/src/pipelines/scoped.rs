// SPDX-License-Identifier: GPL-3.0-only
use lavashell_error_chain::message_chain;
use lavashell_vulkan::{PipelineCache, PipelineCacheRef, WorkerPipelineCache};
use std::num::NonZeroUsize;
use std::thread::{Builder, ScopedJoinHandle};

pub(super) const PIPELINE_WORKER_NAME: &str = "lavashell-pipe";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrepareConcurrency {
    Sequential,
    Parallel,
}

enum Scheduled<'scope, T, R> {
    Spawned(ScopedJoinHandle<'scope, R>),
    Local(T),
}

enum Finished<'scope, R> {
    Spawned(ScopedJoinHandle<'scope, R>),
    Inline(R),
}

impl PrepareConcurrency {
    pub(super) fn workers_for(self, items: usize) -> NonZeroUsize {
        match self {
            Self::Sequential => NonZeroUsize::MIN,
            Self::Parallel => {
                let Some(count) = NonZeroUsize::new(items) else {
                    return NonZeroUsize::MIN;
                };
                if count == NonZeroUsize::MIN {
                    return NonZeroUsize::MIN;
                }
                let available = match std::thread::available_parallelism() {
                    Ok(available) => available,
                    Err(error) => {
                        log::warn!(
                            "the draw backend runs pipeline preparation sequentially, since the \
                             available parallelism cannot be read: {error}"
                        );
                        NonZeroUsize::MIN
                    }
                };
                available.min(count)
            }
        }
    }
}

pub(super) fn split_chunks<T>(items: &[T], workers: NonZeroUsize) -> (&[T], Vec<&[T]>) {
    let workers = workers.get().min(items.len());
    if workers <= 1 {
        return (items, Vec::new());
    }
    let base = items.len() / workers;
    let extra = items.len() % workers;
    let first_size = base + usize::from(extra > 0);
    let (first, mut rest_items) = items.split_at(first_size);
    let mut rest = Vec::with_capacity(workers - 1);
    for index in 1..workers {
        let size = base + usize::from(index < extra);
        let (chunk, tail) = rest_items.split_at(size);
        rest.push(chunk);
        rest_items = tail;
    }
    (first, rest)
}

pub(super) fn run_scoped<T, R>(
    thread_name: &str,
    rest: impl IntoIterator<Item = T>,
    run_first: impl FnOnce() -> R,
    run_worker: impl Fn(T) -> R + Sync,
) -> (R, Vec<R>)
where
    T: Copy + Send,
    R: Send,
{
    let run_worker = &run_worker;
    std::thread::scope(|scope| {
        let mut scheduled = Vec::new();
        for (index, item) in rest.into_iter().enumerate() {
            let name = format!("{thread_name}-{}", index + 1);
            match Builder::new()
                .name(name)
                .spawn_scoped(scope, move || run_worker(item))
            {
                Ok(handle) => scheduled.push(Scheduled::Spawned(handle)),
                Err(error) => {
                    log::warn!(
                        "the draw backend runs a pipeline preparation chunk inline, since a \
                         worker thread cannot start: {error}"
                    );
                    scheduled.push(Scheduled::Local(item));
                }
            }
        }
        let first_result = run_first();
        let finished: Vec<Finished<'_, R>> = scheduled
            .into_iter()
            .map(|slot| match slot {
                Scheduled::Spawned(handle) => Finished::Spawned(handle),
                Scheduled::Local(item) => Finished::Inline(run_worker(item)),
            })
            .collect();
        let rest_results = finished
            .into_iter()
            .map(|slot| match slot {
                Finished::Spawned(handle) => handle
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
                Finished::Inline(result) => result,
            })
            .collect();
        (first_result, rest_results)
    })
}

pub(super) fn map_with_workers<T, U>(
    items: &[T],
    workers: NonZeroUsize,
    map: impl Fn(&T) -> U + Sync,
) -> Vec<U>
where
    T: Sync,
    U: Send,
{
    let (first_chunk, rest_chunks) = split_chunks(items, workers);
    if rest_chunks.is_empty() {
        return first_chunk.iter().map(map).collect();
    }
    let map = &map;
    let (first_batch, rest_batches) = run_scoped(
        PIPELINE_WORKER_NAME,
        rest_chunks,
        || first_chunk.iter().map(map).collect::<Vec<U>>(),
        |chunk| chunk.iter().map(map).collect::<Vec<U>>(),
    );
    let mut output = Vec::with_capacity(items.len());
    output.extend(first_batch);
    for batch in rest_batches {
        output.extend(batch);
    }
    output
}

pub(super) fn try_map_with_workers<T, U, E>(
    items: &[T],
    workers: NonZeroUsize,
    map: impl Fn(&T) -> Result<U, E> + Sync,
) -> Result<Vec<U>, E>
where
    T: Sync,
    U: Send,
    E: Send,
{
    let (first_chunk, rest_chunks) = split_chunks(items, workers);
    if rest_chunks.is_empty() {
        return first_chunk.iter().map(map).collect();
    }
    let map = &map;
    let (first_batch, rest_batches) = run_scoped(
        PIPELINE_WORKER_NAME,
        rest_chunks,
        || first_chunk.iter().map(map).collect::<Result<Vec<U>, E>>(),
        |chunk| chunk.iter().map(map).collect::<Result<Vec<U>, E>>(),
    );
    let mut output = Vec::with_capacity(items.len());
    output.extend(first_batch?);
    for batch in rest_batches {
        output.extend(batch?);
    }
    Ok(output)
}

fn merge_worker_cache(cache: &mut PipelineCache, source: &WorkerPipelineCache) {
    if let Err(failure) = cache.merge_from(source)
        && !failure.is_device_lost()
    {
        log::warn!(
            "the draw backend does not keep parallel-built pipelines in its pipeline cache; the \
             cause: {}",
            message_chain(&failure)
        );
    }
}

pub(super) fn run_cache_chunks<T, R>(
    cache: &mut PipelineCache,
    items: &[T],
    workers: NonZeroUsize,
    build: impl Fn(&[T], PipelineCacheRef<'_>) -> R + Sync,
    has_work: impl Fn(&R) -> bool,
) -> (R, Vec<R>)
where
    T: Sync,
    R: Send,
{
    let (first_chunk, rest_chunks) = split_chunks(items, workers);
    let Some(extra_workers) = NonZeroUsize::new(rest_chunks.len()) else {
        return (build(first_chunk, cache.cache_ref()), Vec::new());
    };
    let worker_caches = match cache.worker_copies(extra_workers) {
        Ok(caches) => caches,
        Err(failure) => {
            if !failure.is_device_lost() {
                log::warn!(
                    "the draw backend builds batch pipelines sequentially, since worker pipeline \
                     caches cannot be created; the cause: {}",
                    message_chain(&failure)
                );
            }
            return (build(items, cache.cache_ref()), Vec::new());
        }
    };
    let build = &build;
    let (first_batch, rest_batches) = run_scoped(
        PIPELINE_WORKER_NAME,
        rest_chunks.iter().copied().zip(worker_caches.iter()),
        || build(first_chunk, cache.cache_ref()),
        |(chunk, worker_cache)| build(chunk, worker_cache.cache_ref()),
    );
    for (batch, worker_cache) in rest_batches.iter().zip(&worker_caches) {
        if has_work(batch) {
            merge_worker_cache(cache, worker_cache);
        }
    }
    (first_batch, rest_batches)
}
