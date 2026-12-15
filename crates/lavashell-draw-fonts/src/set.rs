// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{FontSourceError, QueryFailure};
use crate::face::{FaceFile, FaceId, FontFace, FontInstance};
use crate::family::{AcceptedFace, FontFamily};
use crate::generic::GenericFamily;
use crate::matching::FaceStyle;
use crate::source::{FamilyBinding, FamilyFaces, SystemFonts};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

const DEFAULT_FAMILY: GenericFamily = GenericFamily::SansSerif;

pub struct FontSet {
    registered: BTreeMap<String, Arc<FontFamily>>,
    sources: SystemFonts,
    lookups: Mutex<Lookups>,
}

#[derive(Clone)]
pub(crate) enum ChainedFamily {
    Registered(Arc<FontFamily>),
    Listed(Arc<ListedFamily>),
}

pub(crate) struct ListedFamily {
    name: String,
    faces: FamilyFaces,
    loaded: OnceLock<Option<Arc<FontFamily>>>,
}

#[derive(Default)]
struct Lookups {
    listed_families: BTreeMap<String, Vec<Arc<ListedFamily>>>,
    faces_by_character: BTreeMap<char, Option<AcceptedFace>>,
    face_ids: BTreeMap<FaceFile, FaceId>,
    failed_faces: BTreeSet<FaceFile>,
    failures: Vec<FontSourceError>,
}

#[derive(Clone, Copy, Debug)]
pub struct FailureCursor {
    seen: usize,
}

impl FontSet {
    #[must_use]
    pub fn new(registered: BTreeMap<String, Vec<FontFace>>, sources: SystemFonts) -> Self {
        let mut ids = (0..).map(FaceId::registered);
        let registered = (registered.into_iter())
            .map(|(name, faces)| {
                let faces = (faces.into_iter())
                    .zip(&mut ids)
                    .map(|(face, id)| AcceptedFace { id, face })
                    .collect();
                (
                    name,
                    Arc::new(FontFamily::new(faces, None, FamilyBinding::default())),
                )
            })
            .collect();
        Self {
            registered,
            sources,
            lookups: Mutex::default(),
        }
    }

    #[must_use]
    pub fn family(&self, name: &str) -> Option<Arc<FontFamily>> {
        (self.chained_families(name).iter()).find_map(|chained| self.load(chained))
    }

    #[must_use]
    pub fn fallback(&self, families: &[&str], style: FaceStyle) -> Vec<FontInstance> {
        (self.fallback_chain(families).iter())
            .find_map(|chained| self.load(chained)?.instance(style))
            .into_iter()
            .collect()
    }

    #[must_use]
    pub fn face_for(
        &self,
        character: char,
        families: &[&str],
        style: FaceStyle,
    ) -> Option<FontInstance> {
        let listed = (self.fallback_chain(families).iter()).find_map(|chained| {
            (self.load(chained)?.instance(style)).filter(|instance| instance.maps(character))
        });
        if listed.is_some() {
            return listed;
        }
        self.face_covering(character)
            .map(|accepted| accepted.instance(style))
    }

    #[must_use]
    pub const fn failure_cursor(&self) -> FailureCursor {
        FailureCursor { seen: 0 }
    }

    pub fn failures_since(&self, cursor: &mut FailureCursor) -> Vec<FontSourceError> {
        self.with_lookups(|lookups| {
            let Some(unseen) = lookups.failures.get(cursor.seen..) else {
                return Vec::new();
            };
            cursor.seen = lookups.failures.len();
            unseen.to_vec()
        })
    }

    pub(crate) fn fallback_chain(&self, families: &[&str]) -> Vec<ChainedFamily> {
        let mut requested: Vec<_> = (requested_once(families).into_iter())
            .flat_map(|name| self.chained_families(name))
            .collect();
        requested.sort_by_key(|chained| chained.binding().fallback_rank());
        let appended_default = if families.contains(&DEFAULT_FAMILY.name()) {
            Vec::new()
        } else {
            self.chained_families(DEFAULT_FAMILY.name())
        };
        let mut listed = BTreeSet::new();
        (requested.into_iter().chain(appended_default))
            .filter(|chained| match chained {
                ChainedFamily::Registered(_) => true,
                ChainedFamily::Listed(listed_family) => {
                    listed.insert(listed_family.faces.files.clone())
                }
            })
            .collect()
    }

    fn chained_families(&self, name: &str) -> Vec<ChainedFamily> {
        if let Some(family) = self.registered.get(name) {
            return vec![ChainedFamily::Registered(Arc::clone(family))];
        }
        let chained = |listed: Vec<Arc<ListedFamily>>| {
            listed.into_iter().map(ChainedFamily::Listed).collect()
        };
        if let Some(listed) =
            self.with_lookups(|lookups| lookups.listed_families.get(name).cloned())
        {
            return chained(listed);
        }
        let (found, failures) = self.list_system_families(name);
        let found =
            self.with_lookups(
                |lookups| match lookups.listed_families.entry(name.to_owned()) {
                    Entry::Occupied(occupied) => occupied.get().clone(),
                    Entry::Vacant(vacant) => {
                        lookups.failures.extend(failures);
                        vacant.insert(found).clone()
                    }
                },
            );
        chained(found)
    }

    fn list_system_families(&self, name: &str) -> (Vec<Arc<ListedFamily>>, Vec<FontSourceError>) {
        let mut failures = Vec::new();
        for source in self.sources.sources() {
            match source.family_faces(name) {
                Ok(listed) if !listed.is_empty() => {
                    let found = (listed.into_iter())
                        .map(|faces| {
                            Arc::new(ListedFamily {
                                name: name.to_owned(),
                                faces,
                                loaded: OnceLock::new(),
                            })
                        })
                        .collect();
                    return (found, failures);
                }
                Ok(_) => {}
                Err(cause) => failures.push(unlisted(name, cause)),
            }
        }
        (Vec::new(), failures)
    }

    fn load(&self, chained: &ChainedFamily) -> Option<Arc<FontFamily>> {
        match chained {
            ChainedFamily::Registered(family) => Some(Arc::clone(family)),
            ChainedFamily::Listed(listed) => listed
                .loaded
                .get_or_init(|| self.accept_family(listed))
                .clone(),
        }
    }

    fn accept_family(&self, listed: &ListedFamily) -> Option<Arc<FontFamily>> {
        let ListedFamily { name, faces, .. } = listed;
        if !faces.unusable.is_empty() {
            let unusable = (faces.unusable.iter().cloned()).map(|cause| unlisted(name, cause));
            self.with_lookups(|lookups| lookups.failures.extend(unusable));
        }
        let accepted: Vec<_> = faces
            .files
            .iter()
            .filter_map(|file| self.accept(file))
            .collect();
        (!accepted.is_empty())
            .then(|| Arc::new(FontFamily::new(accepted, faces.weight, faces.binding)))
    }

    fn face_covering(&self, character: char) -> Option<AcceptedFace> {
        if let Some(cached) =
            self.with_lookups(|lookups| lookups.faces_by_character.get(&character).cloned())
        {
            return cached;
        }
        let mut failures = Vec::new();
        let mut covering = None;
        for source in self.sources.sources() {
            match source.fallback_faces(character, None) {
                Ok(files) => {
                    for face in files.iter().filter_map(|file| self.accept(file)) {
                        if face.face.maps(character) {
                            covering = Some(face);
                            break;
                        }
                    }
                }
                Err(cause) => {
                    failures.push(FontSourceError::ListFallbackFaces { character, cause });
                }
            }
            if covering.is_some() {
                break;
            }
        }
        self.with_lookups(
            |lookups| match lookups.faces_by_character.entry(character) {
                Entry::Occupied(occupied) => occupied.get().clone(),
                Entry::Vacant(vacant) => {
                    lookups.failures.extend(failures);
                    vacant.insert(covering).clone()
                }
            },
        )
    }

    fn accept(&self, file: &FaceFile) -> Option<AcceptedFace> {
        match self.sources.face(file) {
            Ok(face) => {
                let id = self.with_lookups(|lookups| {
                    let system = FaceId::system(lookups.face_ids.len());
                    *lookups.face_ids.entry(file.clone()).or_insert(system)
                });
                Some(AcceptedFace { id, face })
            }
            Err(source) => {
                self.with_lookups(|lookups| {
                    if lookups.failed_faces.insert(file.clone()) {
                        lookups
                            .failures
                            .push(FontSourceError::ReadSystemFace { source });
                    }
                });
                None
            }
        }
    }

    fn with_lookups<R>(&self, look_up: impl FnOnce(&mut Lookups) -> R) -> R {
        look_up(&mut self.lookups.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl ChainedFamily {
    pub(crate) fn binding(&self) -> FamilyBinding {
        match self {
            Self::Registered(family) => family.binding(),
            Self::Listed(listed) => listed.faces.binding,
        }
    }
}

fn unlisted(name: &str, cause: QueryFailure) -> FontSourceError {
    FontSourceError::ListFamilyFaces {
        family: name.to_owned(),
        cause,
    }
}

fn requested_once<'n>(families: &[&'n str]) -> Vec<&'n str> {
    let mut named = BTreeSet::new();
    (families.iter().copied())
        .filter(|name| named.insert(*name))
        .collect()
}
