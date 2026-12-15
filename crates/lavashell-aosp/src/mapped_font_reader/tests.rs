// SPDX-License-Identifier: GPL-3.0-only
use super::ReadOnlyMappedFontReader;
use lavashell_draw_fonts::FontFileReader;
use rustix::fs::{StatVfsMountFlags, fstatvfs};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

struct TempFile(PathBuf);

impl TempFile {
    fn new(label: &str, contents: &[u8]) -> io::Result<Self> {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lavashell-aosp-mapped-font-reader-{label}-{}-{id}",
            std::process::id()
        ));
        fs::write(&path, contents)?;
        Ok(Self(path))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0)
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!(
                "cannot remove temporary test file {}: {error}",
                self.0.display()
            );
        }
    }
}

#[test]
fn writable_file_declines_mapping_for_standard_read_fallback() -> io::Result<()> {
    let expected = b"writable-font-payload";
    let temp = TempFile::new("writable", expected)?;
    let mapped = ReadOnlyMappedFontReader.try_read_file(&temp.0)?;
    assert!(mapped.is_none());
    Ok(())
}

#[test]
fn empty_file_declines_mapping() -> io::Result<()> {
    let temp = TempFile::new("empty", &[])?;
    let mapped = ReadOnlyMappedFontReader.try_read_file(&temp.0)?;
    assert!(mapped.is_none());
    Ok(())
}

#[test]
fn missing_file_returns_not_found() {
    let missing = std::env::temp_dir().join(format!(
        "lavashell-aosp-mapped-font-reader-missing-{}",
        std::process::id()
    ));
    let result = ReadOnlyMappedFontReader.try_read_file(&missing);
    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::NotFound));
}

#[test]
fn read_only_mounted_file_maps_and_matches_std_fs_read() -> io::Result<()> {
    let system_fonts = Path::new("/system/fonts");
    let Ok(entries) = fs::read_dir(system_fonts) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let Ok(metadata) = file.metadata() else {
            continue;
        };
        if !metadata.is_file() || metadata.len() == 0 {
            continue;
        }
        let Ok(stat) = fstatvfs(&file) else {
            continue;
        };
        if !stat.f_flag.contains(StatVfsMountFlags::RDONLY) {
            continue;
        }
        let expected = fs::read(&path)?;
        let Some(mapped) = ReadOnlyMappedFontReader.try_read_file(&path)? else {
            return Err(io::Error::other("read-only system font declined mapping"));
        };
        assert_eq!((*mapped).as_ref(), expected.as_slice());
        drop(mapped);
        break;
    }
    Ok(())
}
