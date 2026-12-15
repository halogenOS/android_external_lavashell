// SPDX-License-Identifier: GPL-3.0-only
use super::{ListedFaces, TestError, VARIABLE_FONT, blob_pointer, font_paths, listed};
use crate::{
    AxisSetting, AxisTag, FaceBytes, FaceFile, FaceStyle, FontError, FontFileReader, FontSet,
    FontSourceError, SharedFontBytes, SystemFonts, add_file_reader, add_source,
};
use lavashell_store::Store;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct CountingReader {
    expected_path: PathBuf,
    calls: AtomicUsize,
    bytes: SharedFontBytes,
}

impl FontFileReader for CountingReader {
    fn try_read_file(&self, path: &Path) -> io::Result<Option<SharedFontBytes>> {
        assert_eq!(path, self.expected_path);
        assert!(self.calls.fetch_add(1, Ordering::Relaxed) < usize::MAX);
        Ok(Some(Arc::clone(&self.bytes)))
    }
}

struct FailingReader {
    expected_path: PathBuf,
    calls: AtomicUsize,
    kind: io::ErrorKind,
}

impl FontFileReader for FailingReader {
    fn try_read_file(&self, path: &Path) -> io::Result<Option<SharedFontBytes>> {
        assert_eq!(path, self.expected_path);
        assert!(self.calls.fetch_add(1, Ordering::Relaxed) < usize::MAX);
        Err(io::Error::new(self.kind, "synthetic font read failure"))
    }
}

#[test]
fn custom_file_reader_backs_faces_and_deduplicates_across_faces_of_one_file()
-> Result<(), TestError> {
    let real_path = font_paths(VARIABLE_FONT)?
        .into_iter()
        .next()
        .ok_or(TestError::Missing("variable font path"))?;
    let bytes: SharedFontBytes = Arc::new(std::fs::read(&real_path)?);
    let expected_pointer = (*bytes).as_ref().as_ptr();
    let synthetic_path = PathBuf::from("/synthetic/virtual-variable.ttf");
    let reader = Arc::new(CountingReader {
        expected_path: synthetic_path.clone(),
        calls: AtomicUsize::new(0),
        bytes,
    });
    let at_weight = |value: f32| FaceFile {
        settings: vec![AxisSetting {
            axis: AxisTag::WEIGHT,
            value,
        }],
        ..FaceFile::new(synthetic_path.clone(), 0)
    };
    let source = ListedFaces {
        families: BTreeMap::from([
            ("regular", vec![listed(vec![at_weight(400.0)])]),
            ("bold", vec![listed(vec![at_weight(700.0)])]),
        ]),
        ..ListedFaces::default()
    };
    let mut store = Store::default();
    add_source(&mut store, Arc::new(source));
    let cloned = Arc::clone(&reader);
    add_file_reader(&mut store, cloned);
    let fonts = FontSet::new(BTreeMap::new(), SystemFonts::registered_in(&store));

    let regular = fonts
        .family("regular")
        .and_then(|family| family.instance(FaceStyle::default()))
        .ok_or(TestError::Missing("regular instance"))?;
    let bold = fonts
        .family("bold")
        .and_then(|family| family.instance(FaceStyle::default()))
        .ok_or(TestError::Missing("bold instance"))?;

    assert_eq!(reader.calls.load(Ordering::Relaxed), 1);
    assert_ne!(regular.id(), bold.id());
    assert!(std::ptr::eq(blob_pointer(&regular)?, expected_pointer));
    assert!(std::ptr::eq(blob_pointer(&bold)?, expected_pointer));
    Ok(())
}

#[test]
fn custom_file_reader_io_error_maps_to_read_face_file() {
    let path = PathBuf::from("/synthetic/unreadable.ttf");
    let reader = Arc::new(FailingReader {
        expected_path: path.clone(),
        calls: AtomicUsize::new(0),
        kind: io::ErrorKind::PermissionDenied,
    });
    let expected_face = FaceFile::new(path, 2);
    let source = ListedFaces {
        families: BTreeMap::from([("blocked", vec![listed(vec![expected_face.clone()])])]),
        ..ListedFaces::default()
    };
    let mut store = Store::default();
    add_source(&mut store, Arc::new(source));
    let cloned = Arc::clone(&reader);
    add_file_reader(&mut store, cloned);
    let fonts = FontSet::new(BTreeMap::new(), SystemFonts::registered_in(&store));

    assert!(fonts.family("blocked").is_none());
    assert_eq!(reader.calls.load(Ordering::Relaxed), 1);

    let mut seen = fonts.failure_cursor();
    let failures = fonts.failures_since(&mut seen);
    assert!(matches!(
        failures.as_slice(),
        [FontSourceError::ReadSystemFace {
            source: FontError::ReadFaceFile { file, source }
        }] if *file == expected_face && source.kind() == io::ErrorKind::PermissionDenied
    ));
}

#[test]
fn in_memory_faces_bypass_custom_file_reader() -> Result<(), TestError> {
    let real_path = font_paths(VARIABLE_FONT)?
        .into_iter()
        .next()
        .ok_or(TestError::Missing("variable font path"))?;
    let bytes = FaceBytes::new(std::fs::read(&real_path)?);
    let reader = Arc::new(FailingReader {
        expected_path: PathBuf::from("/synthetic/unused.ttf"),
        calls: AtomicUsize::new(0),
        kind: io::ErrorKind::Other,
    });
    let source = ListedFaces {
        families: BTreeMap::from([("memory", vec![listed(vec![FaceFile::in_memory(bytes, 0)])])]),
        ..ListedFaces::default()
    };
    let mut store = Store::default();
    add_source(&mut store, Arc::new(source));
    let cloned = Arc::clone(&reader);
    add_file_reader(&mut store, cloned);
    let fonts = FontSet::new(BTreeMap::new(), SystemFonts::registered_in(&store));

    assert!(fonts.family("memory").is_some());
    assert_eq!(reader.calls.load(Ordering::Relaxed), 0);
    Ok(())
}
