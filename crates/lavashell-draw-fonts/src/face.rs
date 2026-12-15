// SPDX-License-Identifier: GPL-3.0-only
use crate::axis::{AxisSetting, AxisTag};
use crate::error::FontError;
use crate::matching::{FaceStyle, FaceTraits, Slope, Slopes, Span};
use crate::web_font::decompress_to_sfnt;
use skrifa::Tag;
use skrifa::font::attribute::{Attributes, Style};
use skrifa::font::{Blob, Font, Variation};
use std::cmp::Ordering;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FaceFile {
    pub data: FaceData,
    pub index: u32,
    pub named_instance: Option<u32>,
    pub settings: Vec<AxisSetting>,
    pub slope: Option<Slope>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FaceData {
    File(PathBuf),
    Memory(FaceBytes),
}

pub type SharedFontBytes = Arc<dyn AsRef<[u8]> + Send + Sync>;

#[derive(Clone)]
pub struct FaceBytes(Arc<[u8]>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FaceId(FaceListing);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum FaceListing {
    Registered(usize),
    System(usize),
}

impl FaceId {
    pub(crate) const fn registered(position: usize) -> Self {
        Self(FaceListing::Registered(position))
    }

    pub(crate) const fn system(position: usize) -> Self {
        Self(FaceListing::System(position))
    }
}

#[derive(Clone)]
pub struct FontFace {
    font: Font,
    traits: FaceTraits,
    settings: Vec<AxisSetting>,
}

#[derive(Clone)]
pub struct FontInstance {
    face: FontFace,
    id: FaceId,
    location: Vec<AxisSetting>,
}

impl FaceFile {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, index: u32) -> Self {
        Self::of(FaceData::File(path.into()), index)
    }

    #[must_use]
    pub fn in_memory(bytes: FaceBytes, index: u32) -> Self {
        Self::of(FaceData::Memory(bytes), index)
    }

    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match &self.data {
            FaceData::File(path) => Some(path),
            FaceData::Memory(_) => None,
        }
    }

    fn of(data: FaceData, index: u32) -> Self {
        Self {
            data,
            index,
            named_instance: None,
            settings: Vec::new(),
            slope: None,
        }
    }
}

impl FaceBytes {
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Self {
        Self(bytes.into())
    }

    pub(crate) fn shared(&self) -> SharedFontBytes {
        Arc::new(Arc::clone(&self.0))
    }
}

impl PartialEq for FaceBytes {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl Eq for FaceBytes {}

impl PartialOrd for FaceBytes {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FaceBytes {
    fn cmp(&self, other: &Self) -> Ordering {
        if Arc::ptr_eq(&self.0, &other.0) {
            Ordering::Equal
        } else {
            self.0.cmp(&other.0)
        }
    }
}

impl fmt::Debug for FaceBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FaceBytes").field(&self.0.len()).finish()
    }
}

impl FontFace {
    pub fn new(data: impl Into<Arc<[u8]>>, index: u32) -> Result<Self, FontError> {
        let sfnt = decompress_to_sfnt(Arc::new(data.into()))
            .map_err(|format| FontError::DecompressWebFont { format })?;
        Self::decode_sfnt(Blob::from(sfnt), index, None, &[], None)
    }

    pub(crate) fn decompress_file(
        file: &FaceFile,
        data: SharedFontBytes,
    ) -> Result<SharedFontBytes, FontError> {
        decompress_to_sfnt(data).map_err(|format| FontError::DecodeFaceFile {
            file: file.clone(),
            source: Box::new(FontError::DecompressWebFont { format }),
        })
    }

    pub(crate) fn decode_sfnt_file(file: &FaceFile, data: Blob) -> Result<Self, FontError> {
        Self::decode_sfnt(
            data,
            file.index,
            file.named_instance,
            &file.settings,
            file.slope,
        )
        .map_err(|source| FontError::DecodeFaceFile {
            file: file.clone(),
            source: Box::new(source),
        })
    }

    fn decode_sfnt(
        data: Blob,
        index: u32,
        named_instance: Option<u32>,
        file_settings: &[AxisSetting],
        file_slope: Option<Slope>,
    ) -> Result<Self, FontError> {
        let font = Font::new(data, index).ok_or(FontError::DecodeFace { index })?;
        let named = (named_instance.and_then(|instance| font.named_instances().get(instance)))
            .map(|instance| instance.variations().map(setting_of).collect::<Vec<_>>());
        let mut settings: Vec<AxisSetting> = (named.into_iter().flatten())
            .filter(|named| !file_settings.iter().any(|set| set.axis == named.axis))
            .chain(file_settings.iter().copied())
            .collect();
        settings.sort_unstable();
        let traits = traits_of(&font, &settings, file_slope);
        Ok(Self {
            font,
            traits,
            settings,
        })
    }

    pub(crate) fn traits(&self) -> &FaceTraits {
        &self.traits
    }

    fn is_axis_default(&self, setting: AxisSetting) -> bool {
        (self.font.axes().get_by_tag(Tag::new(&setting.axis.0)))
            .is_some_and(|axis| axis.default_value().total_cmp(&setting.value).is_eq())
    }

    pub(crate) fn maps(&self, character: char) -> bool {
        self.font.charmap().map_unicode(character).is_some()
    }

    pub(crate) fn instance(&self, id: FaceId, style: FaceStyle) -> FontInstance {
        let traits = &self.traits;
        let slope = traits.slopes.closest(style.slope);
        let free = [
            (
                AxisTag::WEIGHT,
                traits.weight.variable_value(style.weight.value()),
            ),
            (AxisTag::WIDTH, traits.width_at_normal()),
            (
                AxisTag::ITALIC,
                (traits.slopes.italic_axis && slope == Slope::Italic).then_some(1.0),
            ),
            (
                AxisTag::SLANT,
                (slope == Slope::Oblique)
                    .then(|| traits.slopes.oblique_slant())
                    .flatten(),
            ),
        ];
        let free = (free.into_iter())
            .filter_map(|(axis, value)| value.map(|value| AxisSetting { axis, value }));
        FontInstance {
            face: self.clone(),
            id,
            location: (self.settings.iter().copied().chain(free))
                .filter(|setting| !self.is_axis_default(*setting))
                .collect(),
        }
    }
}

impl FontInstance {
    #[must_use]
    pub fn id(&self) -> FaceId {
        self.id
    }

    #[must_use]
    pub fn location(&self) -> &[AxisSetting] {
        &self.location
    }

    #[must_use]
    pub fn font(&self) -> Font {
        (self.face.font.instance_builder())
            .variations(self.location.iter().copied().map(variation_of))
            .build()
    }

    #[must_use]
    pub fn maps(&self, character: char) -> bool {
        self.face.maps(character)
    }
}

pub(crate) fn read_file_bytes(
    file: &FaceFile,
    path: &Path,
    readers: &[Arc<dyn crate::source::FontFileReader>],
) -> Result<SharedFontBytes, FontError> {
    let failed = |source| FontError::ReadFaceFile {
        file: file.clone(),
        source: Arc::new(source),
    };
    for reader in readers {
        if let Some(bytes) = reader.try_read_file(path).map_err(failed)? {
            return Ok(bytes);
        }
    }
    let bytes = std::fs::read(path).map_err(failed)?;
    let shared: SharedFontBytes = Arc::new(bytes);
    Ok(shared)
}

fn traits_of(font: &Font, settings: &[AxisSetting], file_slope: Option<Slope>) -> FaceTraits {
    let attributes = Attributes::from_variations(font, settings.iter().copied().map(variation_of));
    let axes = font.axes();
    let set = |axis| settings.iter().find(|setting| setting.axis == axis);
    let free_axis = |axis: AxisTag| {
        (set(axis).is_none())
            .then(|| axes.get_by_tag(Tag::new(&axis.0)))
            .flatten()
            .map(|axis| Span::Axis {
                min: axis.min_value(),
                max: axis.max_value(),
            })
    };
    let span = |axis, default| {
        free_axis(axis).unwrap_or(Span::Fixed(set(axis).map_or(default, |set| set.value)))
    };
    let set_slope = match (set(AxisTag::ITALIC), set(AxisTag::SLANT)) {
        (Some(italic), _) if italic.value > 0.0 => Some(Slope::Italic),
        (_, Some(slant)) if slant.value != 0.0 => Some(Slope::Oblique),
        _ => None,
    };
    FaceTraits {
        weight: span(AxisTag::WEIGHT, attributes.weight.value()),
        width: span(AxisTag::WIDTH, attributes.width.percentage()),
        slopes: file_slope.map_or_else(
            || Slopes {
                italic_axis: free_axis(AxisTag::ITALIC).is_some(),
                slant_axis: free_axis(AxisTag::SLANT),
                ..Slopes::fixed(set_slope.unwrap_or(slope_of(attributes.style)))
            },
            Slopes::fixed,
        ),
    }
}

fn slope_of(style: Style) -> Slope {
    match style {
        Style::Normal => Slope::Upright,
        Style::Italic => Slope::Italic,
        Style::Oblique(_) => Slope::Oblique,
    }
}

fn setting_of(variation: Variation) -> AxisSetting {
    AxisSetting {
        axis: AxisTag(variation.tag.to_be_bytes()),
        value: variation.value,
    }
}

fn variation_of(setting: AxisSetting) -> Variation {
    Variation::new(Tag::new(&setting.axis.0), setting.value)
}

impl fmt::Display for FaceFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.data {
            FaceData::File(path) => {
                write!(f, "font file {} (face {})", path.display(), self.index)
            }
            FaceData::Memory(bytes) => write!(
                f,
                "font of {} bytes in memory (face {})",
                bytes.0.len(),
                self.index
            ),
        }
    }
}
