// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw_fonts::{FontFileReader, SharedFontBytes};
use rustix::fs::{StatVfsMountFlags, fstatvfs};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use std::fs::File;
use std::io;
use std::num::NonZeroUsize;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::slice;
use std::sync::Arc;

pub(crate) struct ReadOnlyMappedFontReader;

struct MappedReadOnlyFile {
    ptr: NonNull<u8>,
    len: NonZeroUsize,
}

impl AsRef<[u8]> for MappedReadOnlyFile {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: avoiding private heap copies of multi-megabyte system font files requires exposing an mmap slice;
        // `rustix::mm::mmap` succeeded with `PROT_READ` for `self.len` bytes (`<= isize::MAX`) on an open regular
        // file whose mount passed `fstatvfs` with `ST_RDONLY`, matching the AOSP read-only system font partition
        // contract that mapped system font files are neither mutated nor truncated while in use, and `Drop` unmaps
        // the region only after all shared references end.
        unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len.get()) }
    }
}

// SAFETY: `MappedReadOnlyFile` owns a `PROT_READ` mapping created on an `ST_RDONLY` mount with no interior
// mutability, so transferring ownership across threads is sound and avoids copying the file bytes.
unsafe impl Send for MappedReadOnlyFile {}

// SAFETY: `MappedReadOnlyFile` only exposes shared `&[u8]` reads over a `PROT_READ` mapping created on an
// `ST_RDONLY` mount, so sharing references across threads is sound.
unsafe impl Sync for MappedReadOnlyFile {}

impl Drop for MappedReadOnlyFile {
    fn drop(&mut self) {
        // SAFETY: `rustix::mm::munmap` has no safe wrapper; `self.ptr` and `self.len` came from a successful
        // `rustix::mm::mmap` owned exclusively by this `MappedReadOnlyFile`, and `Drop` runs once after all
        // references are gone.
        if let Err(error) = unsafe { munmap(self.ptr.as_ptr().cast(), self.len.get()) } {
            log::error!("cannot unmap read-only font file: {error}");
        }
    }
}

impl FontFileReader for ReadOnlyMappedFontReader {
    fn try_read_file(&self, path: &Path) -> io::Result<Option<SharedFontBytes>> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Ok(None);
        }
        let Some(len) = isize::try_from(metadata.len())
            .ok()
            .and_then(|signed| usize::try_from(signed).ok())
            .and_then(NonZeroUsize::new)
        else {
            return Ok(None);
        };
        let Ok(stat) = fstatvfs(&file) else {
            return Ok(None);
        };
        if !stat.f_flag.contains(StatVfsMountFlags::RDONLY) {
            return Ok(None);
        }
        // SAFETY: `rustix::mm::mmap` has no safe wrapper and avoids heap-copying multi-megabyte read-only system
        // font files; `file` is an open regular file on an `ST_RDONLY` mount verified by `fstatvfs`, `len` is
        // non-zero and at most `isize::MAX`, and `MappedReadOnlyFile` owns and unmaps the returned region on `Drop`.
        let mapped = unsafe {
            mmap(
                ptr::null_mut(),
                len.get(),
                ProtFlags::READ,
                MapFlags::SHARED,
                &file,
                0,
            )
        };
        let Ok(raw) = mapped else {
            return Ok(None);
        };
        let Some(ptr) = NonNull::new(raw.cast::<u8>()) else {
            // SAFETY: `rustix::mm::munmap` has no safe wrapper; `raw` and `len` came from the successful
            // `rustix::mm::mmap` call immediately above and are not exposed anywhere else.
            if let Err(error) = unsafe { munmap(raw, len.get()) } {
                log::error!("cannot unmap null-addressed font mapping: {error}");
            }
            return Ok(None);
        };
        let shared: SharedFontBytes = Arc::new(MappedReadOnlyFile { ptr, len });
        Ok(Some(shared))
    }
}

#[cfg(test)]
mod tests;
