// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{CountedValue, GpuDrawError};
use bytemuck::Pod;
use lavashell_draw::AtlasFormat;
use lavashell_draw_shaders::records::Words;
use std::num::{NonZeroU64, NonZeroUsize};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TexelStaging {
    pub texel_bytes: usize,
    pub offset_alignment: NonZeroUsize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaskStaging {
    r8: TexelStaging,
    rgba8: TexelStaging,
    rgba8_srgb: TexelStaging,
    r16f: TexelStaging,
    rgba16f: TexelStaging,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpaceWrite {
    pub source_offset: u64,
    pub destination_offset: u64,
    pub size: NonZeroU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StagedTexels {
    pub size: [u32; 2],
    pub texel_bytes: usize,
    pub offset: u64,
}

pub(crate) enum WordChunk<'a> {
    Words(&'a [Words]),
    Zeros(usize),
}

pub struct StagedBytes {
    storage: Vec<u64>,
    len: usize,
}

impl MaskStaging {
    pub fn new<E>(staging_of: impl Fn(AtlasFormat) -> Result<TexelStaging, E>) -> Result<Self, E> {
        Ok(Self {
            r8: staging_of(AtlasFormat::R8)?,
            rgba8: staging_of(AtlasFormat::Rgba8)?,
            rgba8_srgb: staging_of(AtlasFormat::Rgba8Srgb)?,
            r16f: staging_of(AtlasFormat::R16F)?,
            rgba16f: staging_of(AtlasFormat::Rgba16F)?,
        })
    }

    #[must_use]
    pub const fn of(&self, format: AtlasFormat) -> TexelStaging {
        match format {
            AtlasFormat::R8 => self.r8,
            AtlasFormat::Rgba8 => self.rgba8,
            AtlasFormat::Rgba8Srgb => self.rgba8_srgb,
            AtlasFormat::R16F => self.r16f,
            AtlasFormat::Rgba16F => self.rgba16f,
        }
    }
}

pub fn staged_byte_range(offset: u64, length: u64) -> Result<Range<usize>, GpuDrawError> {
    let out_of_range = GpuDrawError::range(CountedValue::BufferBytes);
    let start = usize::try_from(offset).map_err(&out_of_range)?;
    let length = usize::try_from(length).map_err(out_of_range)?;
    let end = (start.checked_add(length)).ok_or(GpuDrawError::TooLarge {
        value: CountedValue::BufferBytes,
    })?;
    Ok(start..end)
}

impl StagedTexels {
    pub fn bytes(&self) -> Result<Range<usize>, GpuDrawError> {
        let [width, height] = self.size.map(u64::from);
        let texel_bytes = u64::try_from(self.texel_bytes)
            .map_err(GpuDrawError::range(CountedValue::BufferBytes))?;
        let length = (width.checked_mul(height))
            .and_then(|texels| texels.checked_mul(texel_bytes))
            .ok_or(GpuDrawError::TooLarge {
                value: CountedValue::BufferBytes,
            })?;
        staged_byte_range(self.offset, length)
    }
}

const U64S_PER_WORD: usize = size_of::<Words>() / size_of::<u64>();

impl StagedBytes {
    pub(crate) const fn new() -> Self {
        Self {
            storage: Vec::new(),
            len: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        let used = self.storage.len();
        self.storage.clear();
        if self.storage.capacity() / 4 > used {
            self.storage.shrink_to(used.saturating_mul(2));
        }
        self.len = 0;
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        let bytes: &[u8] = bytemuck::cast_slice(&self.storage);
        &bytes[..self.len]
    }

    pub(crate) const fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn append_word_chunks(
        &mut self,
        chunks: &[WordChunk<'_>],
    ) -> Result<Range<usize>, GpuDrawError> {
        let overflow = || GpuDrawError::TooLarge {
            value: CountedValue::BufferBytes,
        };
        let mut total_words = 0_usize;
        for chunk in chunks {
            let count = match chunk {
                WordChunk::Words(words) => words.len(),
                WordChunk::Zeros(zeros) => *zeros,
            };
            total_words = total_words.checked_add(count).ok_or_else(overflow)?;
        }
        if total_words == 0 {
            return Ok(self.len..self.len);
        }
        let total_u64s = total_words
            .checked_mul(U64S_PER_WORD)
            .ok_or_else(overflow)?;
        let total_bytes = total_words
            .checked_mul(size_of::<Words>())
            .ok_or_else(overflow)?;
        let start = self.align_for_words()?;
        let end = start.checked_add(total_bytes).ok_or_else(overflow)?;
        self.storage.reserve(total_u64s);
        for chunk in chunks {
            match chunk {
                WordChunk::Words(words) => self.push_word_slice(words)?,
                WordChunk::Zeros(zeros) => {
                    let zero_u64s = zeros.checked_mul(U64S_PER_WORD).ok_or_else(overflow)?;
                    let new_u64s = self
                        .storage
                        .len()
                        .checked_add(zero_u64s)
                        .ok_or_else(overflow)?;
                    self.storage.resize(new_u64s, 0);
                    self.len = new_u64s
                        .checked_mul(size_of::<u64>())
                        .ok_or_else(overflow)?;
                }
            }
        }
        debug_assert_eq!(self.len, end);
        Ok(start..end)
    }

    fn align_for_words(&mut self) -> Result<usize, GpuDrawError> {
        let start = (self.len.checked_next_multiple_of(size_of::<Words>())).ok_or(
            GpuDrawError::TooLarge {
                value: CountedValue::BufferBytes,
            },
        )?;
        self.extend_to(start);
        Ok(start)
    }

    fn push_word_slice(&mut self, words: &[Words]) -> Result<(), GpuDrawError> {
        if words.is_empty() {
            return Ok(());
        }
        let overflow = || GpuDrawError::TooLarge {
            value: CountedValue::BufferBytes,
        };
        if let Ok(packed) = bytemuck::try_cast_slice::<Words, u64>(words) {
            self.storage.extend_from_slice(packed);
            self.len = self
                .storage
                .len()
                .checked_mul(size_of::<u64>())
                .ok_or_else(overflow)?;
        } else {
            let start = self.len;
            let end = start.checked_add(size_of_val(words)).ok_or_else(overflow)?;
            self.occupy(start..end)
                .copy_from_slice(bytemuck::cast_slice(words));
        }
        Ok(())
    }

    pub(crate) fn stage_texels(
        &mut self,
        staging: TexelStaging,
        size: [u32; 2],
        texels: &[u8],
    ) -> Result<StagedTexels, GpuDrawError> {
        let (staged, bytes) = self.place(staging, size)?;
        if bytes.len() != texels.len() {
            return Err(GpuDrawError::StagedTexelCount {
                size,
                written_bytes: texels.len(),
            });
        }
        self.occupy(bytes).copy_from_slice(texels);
        Ok(staged)
    }

    pub fn reserve_texels<Texel: Pod>(
        &mut self,
        staging: TexelStaging,
        size: [u32; 2],
    ) -> Result<(StagedTexels, &mut [Texel]), GpuDrawError> {
        let texel_bytes = staging.texel_bytes;
        let mismatch = GpuDrawError::StagedTexelLayout {
            texel_bytes,
            written_bytes: size_of::<Texel>(),
        };
        if size_of::<Texel>() != texel_bytes {
            return Err(mismatch);
        }
        let (staged, bytes) = self.place(staging, size)?;
        let texels = bytemuck::try_cast_slice_mut(self.occupy(bytes)).or(Err(mismatch))?;
        Ok((staged, texels))
    }

    fn place(
        &self,
        staging: TexelStaging,
        size: [u32; 2],
    ) -> Result<(StagedTexels, Range<usize>), GpuDrawError> {
        let start = (self
            .len
            .checked_next_multiple_of(staging.offset_alignment.get()))
        .ok_or(GpuDrawError::TooLarge {
            value: CountedValue::BufferBytes,
        })?;
        let staged = StagedTexels {
            size,
            texel_bytes: staging.texel_bytes,
            offset: u64::try_from(start).map_err(GpuDrawError::range(CountedValue::BufferBytes))?,
        };
        let bytes = staged.bytes()?;
        Ok((staged, bytes))
    }

    fn occupy(&mut self, bytes: Range<usize>) -> &mut [u8] {
        self.extend_to(bytes.end);
        let storage: &mut [u8] = bytemuck::cast_slice_mut(&mut self.storage);
        &mut storage[bytes]
    }

    fn extend_to(&mut self, len: usize) {
        self.storage.resize(len.div_ceil(size_of::<u64>()), 0);
        self.len = len;
    }
}

#[cfg(test)]
mod tests;
