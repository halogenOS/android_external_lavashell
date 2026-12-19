// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{CountedValue, GpuDrawError};
use bytemuck::Pod;
use lavashell_draw::{DrawError, PixelRect, ScalarError, narrow_f64_to_f32};
use lavashell_draw_shaders::records::Words;

pub(crate) fn word_index(length: usize) -> Result<u32, GpuDrawError> {
    u32::try_from(length).map_err(GpuDrawError::range(CountedValue::FrameDataWords))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordWrite {
    Written,
    OutOfBounds,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct WordSpace {
    at: usize,
    words: Vec<Words>,
}

impl WordSpace {
    pub(crate) fn restart(&mut self, at: usize) {
        self.at = at;
        self.words.clear();
    }

    pub(crate) fn as_slice(&self) -> &[Words] {
        &self.words
    }

    pub(crate) const fn at(&self) -> usize {
        self.at
    }

    pub(crate) const fn end(&self) -> usize {
        self.at + self.words.len()
    }

    pub(crate) fn next(&self) -> Result<u32, GpuDrawError> {
        word_index(self.end())
    }

    pub(crate) fn extend(
        &mut self,
        words: impl IntoIterator<Item = Words>,
    ) -> Result<u32, GpuDrawError> {
        let at = self.next()?;
        self.words.extend(words);
        Ok(at)
    }

    pub(crate) fn push<Record: Pod>(&mut self, record: &Record) -> Result<u32, GpuDrawError> {
        self.extend(words_of_record(record))
    }

    pub(crate) fn append(
        &mut self,
        words: impl IntoIterator<Item = Words>,
    ) -> Result<(), GpuDrawError> {
        self.extend(words).and(Ok(()))
    }

    pub(crate) fn append_record<Record: Pod>(
        &mut self,
        record: &Record,
    ) -> Result<(), GpuDrawError> {
        self.push(record).and(Ok(()))
    }

    pub(crate) fn extend_record_body(&mut self, words: impl IntoIterator<Item = Words>) {
        self.words.extend(words);
    }

    pub(crate) fn push_record_body<Record: Pod>(&mut self, record: &Record) {
        self.extend_record_body(words_of_record(record));
    }

    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) -> Result<u32, GpuDrawError> {
        self.extend(bytes.chunks(size_of::<Words>()).map(|chunk| {
            let mut padded = [0_u8; size_of::<Words>()];
            padded[..chunk.len()].copy_from_slice(chunk);
            bytemuck::cast::<_, Words>(padded)
        }))
    }
}

pub(crate) fn read_word_at(base: usize, words: &[Words], at: u32) -> Option<Words> {
    let index = usize::try_from(at).ok()?.checked_sub(base)?;
    words.get(index).copied()
}

pub(crate) fn write_record_at<Record: Pod>(
    base: usize,
    words: &mut [Words],
    at: u32,
    record: &Record,
) -> RecordWrite {
    let Some(start) = usize::try_from(at)
        .ok()
        .and_then(|absolute| absolute.checked_sub(base))
    else {
        return RecordWrite::OutOfBounds;
    };
    let encoded: &[Words] = bytemuck::cast_slice(std::slice::from_ref(record));
    let Some(end) = start.checked_add(encoded.len()) else {
        return RecordWrite::OutOfBounds;
    };
    let Some(target) = words.get_mut(start..end) else {
        return RecordWrite::OutOfBounds;
    };
    target.copy_from_slice(encoded);
    RecordWrite::Written
}

fn words_of_record<Record: Pod>(record: &Record) -> impl Iterator<Item = Words> + '_ {
    bytemuck::cast_slice(std::slice::from_ref(record))
        .iter()
        .copied()
}

pub(crate) fn narrow_to_f32_scalar(values: [f64; 4]) -> Result<[f32; 4], ScalarError> {
    let [a, b, c, d] = values;
    Ok([
        narrow_f64_to_f32(a)?,
        narrow_f64_to_f32(b)?,
        narrow_f64_to_f32(c)?,
        narrow_f64_to_f32(d)?,
    ])
}

pub fn narrow_to_f32(values: [f64; 4]) -> Result<[f32; 4], DrawError> {
    narrow_to_f32_scalar(values).map_err(DrawError::from)
}

pub(crate) fn rect_edges(rect: PixelRect) -> [f64; 4] {
    [rect.min_x(), rect.min_y(), rect.max_x(), rect.max_y()]
}
