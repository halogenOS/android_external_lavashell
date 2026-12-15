// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{FontError, QueryFailure};
use crate::face::{FaceData, FaceFile, FontFace, SharedFontBytes, read_file_bytes};
use crate::matching::FaceWeight;
use lavashell_store::Store;
use skrifa::font::Blob;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::{fmt, io};

pub trait FontFileReader: Send + Sync {
    fn try_read_file(&self, path: &Path) -> io::Result<Option<SharedFontBytes>>;
}

pub trait FontSource: Send + Sync {
    fn family_faces(&self, family: &str) -> Result<Vec<FamilyFaces>, QueryFailure>;

    fn fallback_faces(
        &self,
        character: char,
        language: Option<&str>,
    ) -> Result<Vec<FaceFile>, QueryFailure>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FamilyBinding {
    pub strength: BindingStrength,
    pub place: BindingPlace,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BindingStrength {
    #[default]
    Strong,
    Weak,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BindingPlace {
    BeforeEveryList,
    #[default]
    InList,
    AfterList,
    AtEndOfEveryList,
}

impl FamilyBinding {
    #[must_use]
    pub const fn fallback_rank(self) -> (u8, u8) {
        (self.strength.fallback_rank(), self.place.fallback_rank())
    }
}

impl BindingStrength {
    const fn fallback_rank(self) -> u8 {
        match self {
            Self::Strong => 0,
            Self::Weak => 1,
        }
    }
}

impl BindingPlace {
    const fn fallback_rank(self) -> u8 {
        match self {
            Self::BeforeEveryList => 0,
            Self::InList => 1,
            Self::AfterList => 2,
            Self::AtEndOfEveryList => 3,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct FamilyFaces {
    pub files: Vec<FaceFile>,
    pub weight: Option<FaceWeight>,
    pub binding: FamilyBinding,
    pub unusable: Vec<QueryFailure>,
}

#[derive(Default)]
struct CachedFaces {
    blobs: BTreeMap<FaceData, Weak<dyn AsRef<[u8]> + Send + Sync>>,
    faces: BTreeMap<FaceFile, Result<FontFace, FontError>>,
}

#[derive(Clone, Default)]
pub struct SystemFonts {
    sources: Vec<Arc<dyn FontSource>>,
    file_readers: Vec<Arc<dyn FontFileReader>>,
    cache: Arc<Mutex<CachedFaces>>,
}

pub fn add_source(store: &mut Store, source: Arc<dyn FontSource>) {
    store.layer(|system_fonts: &mut SystemFonts| system_fonts.sources.push(source));
}

pub fn add_file_reader(store: &mut Store, reader: Arc<dyn FontFileReader>) {
    store.layer(|system_fonts: &mut SystemFonts| system_fonts.file_readers.push(reader));
}

impl SystemFonts {
    #[must_use]
    pub fn registered_in(store: &Store) -> Self {
        store.get::<Self>().cloned().unwrap_or_default()
    }

    pub(crate) fn sources(&self) -> &[Arc<dyn FontSource>] {
        &self.sources
    }

    pub(crate) fn face(&self, file: &FaceFile) -> Result<FontFace, FontError> {
        if let Some(cached) = self.with_cache(|cache| cache.faces.get(file).cloned()) {
            return cached;
        }
        match self.load_face(file) {
            Ok((mut face, mut sfnt)) => loop {
                let commit = self.with_cache(|cache| {
                    if let Some(existing) = cache.faces.get(file) {
                        return Ok(existing.clone());
                    }
                    if let Some(winner) = cache.blobs.get(&file.data).and_then(Weak::upgrade)
                        && !Arc::ptr_eq(&winner, &sfnt)
                    {
                        return Err(winner);
                    }
                    cache
                        .blobs
                        .extend([(file.data.clone(), Arc::downgrade(&sfnt))]);
                    cache.faces.extend([(file.clone(), Ok(face.clone()))]);
                    Ok(Ok(face.clone()))
                });
                match commit {
                    Ok(result) => return result,
                    Err(winner) => {
                        match FontFace::decode_sfnt_file(file, Blob::from(Arc::clone(&winner))) {
                            Ok(decoded) => {
                                face = decoded;
                                sfnt = winner;
                            }
                            Err(error) => {
                                return self.cache_face_error(file, error);
                            }
                        }
                    }
                }
            },
            Err(error) => self.cache_face_error(file, error),
        }
    }

    fn load_face(&self, file: &FaceFile) -> Result<(FontFace, SharedFontBytes), FontError> {
        if let Some(sfnt) =
            self.with_cache(|cache| cache.blobs.get(&file.data).and_then(Weak::upgrade))
        {
            let face = FontFace::decode_sfnt_file(file, Blob::from(Arc::clone(&sfnt)))?;
            return Ok((face, sfnt));
        }
        let raw = match &file.data {
            FaceData::File(path) => read_file_bytes(file, path, &self.file_readers)?,
            FaceData::Memory(bytes) => bytes.shared(),
        };
        let sfnt = FontFace::decompress_file(file, raw)?;
        let face = FontFace::decode_sfnt_file(file, Blob::from(Arc::clone(&sfnt)))?;
        Ok((face, sfnt))
    }

    fn cache_face_error(&self, file: &FaceFile, error: FontError) -> Result<FontFace, FontError> {
        self.with_cache(|cache| {
            cache
                .faces
                .entry(file.clone())
                .or_insert(Err(error))
                .clone()
        })
    }

    fn with_cache<R>(&self, use_cache: impl FnOnce(&mut CachedFaces) -> R) -> R {
        use_cache(&mut self.cache.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl fmt::Debug for SystemFonts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (f.debug_struct("SystemFonts"))
            .field("sources", &self.sources.len())
            .field("file_readers", &self.file_readers.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn failed_decode_does_not_cache_file_bytes() {
        let fonts = SystemFonts::default();
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let face = FaceFile::new(manifest.clone(), 0);
        assert!(matches!(
            fonts.face(&face),
            Err(FontError::DecodeFaceFile { .. })
        ));
        assert!(!fonts.with_cache(|cache| cache.blobs.contains_key(&FaceData::File(manifest))));
    }

    #[test]
    fn read_failure_reports_each_face_index_without_caching_path() {
        let fonts = SystemFonts::default();
        let missing = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("no-such-font-file.ttf");
        for index in [0, 1] {
            let face = FaceFile::new(missing.clone(), index);
            assert!(matches!(
                fonts.face(&face),
                Err(FontError::ReadFaceFile { file, .. }) if file.index == index
            ));
        }
        assert!(!fonts.with_cache(|cache| cache.blobs.contains_key(&FaceData::File(missing))));
    }
}
