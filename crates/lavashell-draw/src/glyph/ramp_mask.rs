// SPDX-License-Identifier: GPL-3.0-only
use super::atlas::AtlasFormat;
use super::mask_keys::AtlasMaskKey;
use super::{GlyphMask, GlyphMaskPixels};
use crate::DrawError;
use crate::color::{
    InterpolationSpace, TransferFunction, WorkingPixel, linear_to_srgb, write_f16_texels,
};
use crate::geometry::PixelExtent;
use crate::gradient::{CanonicalGradientStop, GradientStops, ValidatedSrgbStops};
use crate::scalar::whole_number_at_or_below;
use half::f16;
use lavashell_ids::FastHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

pub const RAMP_SAMPLES: u32 = 256;
const MAX_F16: f64 = f16::MAX.to_f64_const();
const MAX_RAMP_CHANNEL_ERROR: f64 = f16::EPSILON.to_f64_const() * 0.75;
const MAX_SRGB_RAMP_CODE_ERROR: f64 = 0.75 / 255.0;
// https://registry.khronos.org/vulkan/specs/latest/html/vkspec.html#limits-subTexelPrecisionBits
const MIN_SUBTEXEL_WEIGHT_ERROR: f64 = 1.0 / 32.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RampEncoding {
    LinearRec2020F16,
    SrgbRgba8,
    SrgbRgba8OpaqueClamped,
}

#[derive(Clone, Debug)]
pub struct RampMaskKey {
    encoding: RampEncoding,
    interpolation: InterpolationSpace,
    stops: Arc<[CanonicalGradientStop]>,
    content_hash: u64,
}

impl PartialEq for RampMaskKey {
    fn eq(&self, other: &Self) -> bool {
        self.encoding == other.encoding
            && self.interpolation == other.interpolation
            && self.content_hash == other.content_hash
            && (Arc::ptr_eq(&self.stops, &other.stops) || self.stops == other.stops)
    }
}

impl Eq for RampMaskKey {}

impl Hash for RampMaskKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.content_hash);
    }
}

#[derive(Clone, Debug)]
pub struct RampMaskSpec<'spec> {
    key: RampMaskKey,
    stops: &'spec GradientStops,
    interpolation: InterpolationSpace,
}

fn fits_f16(pixel: WorkingPixel) -> bool {
    pixel
        .channels()
        .iter()
        .all(|&channel| channel.is_finite() && channel.abs() <= MAX_F16)
}

fn encode_unit_byte(value: f64) -> Option<u8> {
    let scaled = value.clamp(0.0, 1.0) * f64::from(u8::MAX) + 0.5;
    whole_number_at_or_below(scaled, u32::from(u8::MAX)).and_then(|code| u8::try_from(code).ok())
}

fn decoded_texel(texel: [u16; 4]) -> [f64; 4] {
    texel.map(|bits| f16::from_bits(bits).to_f64())
}

fn decoded_srgb_texel(texel: [u8; 4]) -> [f64; 4] {
    let decoded = TransferFunction::Srgb.decoded_bytes();
    [
        decoded[usize::from(texel[0])],
        decoded[usize::from(texel[1])],
        decoded[usize::from(texel[2])],
        f64::from(texel[3]) / f64::from(u8::MAX),
    ]
}

fn ramp_sample_interval(t: f64) -> Option<(usize, f64)> {
    let last = RAMP_SAMPLES - 1;
    let scaled = t.clamp(0.0, 1.0) * f64::from(last);
    let low_u32 = whole_number_at_or_below(scaled, last - 1).unwrap_or(last - 1);
    let low = usize::try_from(low_u32).ok()?;
    Some((low, scaled - f64::from(low_u32)))
}

fn within_ramp_tolerance(texels: &[[u16; 4]], t: f64, exact: WorkingPixel) -> bool {
    let Some((low, frac)) = ramp_sample_interval(t) else {
        return false;
    };
    let first = decoded_texel(texels[low]);
    let second = decoded_texel(texels[low + 1]);
    (exact.channels().into_iter().enumerate()).all(|(channel, target)| {
        let delta = second[channel] - first[channel];
        let sampled = first[channel] + delta * frac;
        let hardware_quantization = delta.abs() * MIN_SUBTEXEL_WEIGHT_ERROR;
        let bound = MAX_RAMP_CHANNEL_ERROR * target.abs().max(1.0);
        (sampled - target).abs() + hardware_quantization <= bound
    })
}

fn srgb_ramp_channels(pixel: WorkingPixel, saturate_opaque: bool) -> Option<[f64; 4]> {
    if saturate_opaque {
        pixel.to_saturated_srgb_channels()
    } else {
        pixel.to_clamped_srgb_channels()
    }
}

fn within_srgb_ramp_tolerance(
    texels: &[[u8; 4]],
    t: f64,
    exact: WorkingPixel,
    saturate_opaque: bool,
) -> bool {
    let Some(target) = srgb_ramp_channels(exact, saturate_opaque) else {
        return false;
    };
    let Some((low, frac)) = ramp_sample_interval(t) else {
        return false;
    };
    let first = decoded_srgb_texel(texels[low]);
    let second = decoded_srgb_texel(texels[low + 1]);
    let first_codes = texels[low].map(|byte| f64::from(byte) / f64::from(u8::MAX));
    let second_codes = texels[low + 1].map(|byte| f64::from(byte) / f64::from(u8::MAX));
    (target.into_iter().enumerate()).all(|(channel, target_linear)| {
        let sampled_linear =
            (first[channel] + (second[channel] - first[channel]) * frac).clamp(0.0, 1.0);
        let (sampled_code, target_code) = if channel < 3 {
            (
                linear_to_srgb(sampled_linear),
                linear_to_srgb(target_linear),
            )
        } else {
            (sampled_linear, target_linear)
        };
        let code_delta = (second_codes[channel] - first_codes[channel]).abs();
        let hardware_quantization = code_delta * MIN_SUBTEXEL_WEIGHT_ERROR;
        (sampled_code - target_code).abs() + hardware_quantization <= MAX_SRGB_RAMP_CODE_ERROR
    })
}

fn srgb_ramp_encoding(opaque_clamped: bool) -> RampEncoding {
    if opaque_clamped {
        RampEncoding::SrgbRgba8OpaqueClamped
    } else {
        RampEncoding::SrgbRgba8
    }
}

fn ramp_key_hash(
    encoding: RampEncoding,
    interpolation: InterpolationSpace,
    stops_hash: u64,
) -> u64 {
    let mut hasher = FastHasher::new();
    encoding.hash(&mut hasher);
    interpolation.hash(&mut hasher);
    hasher.write_u64(stops_hash);
    hasher.finish()
}

impl RampMaskKey {
    fn from_stops(
        stops: &GradientStops,
        interpolation: InterpolationSpace,
        encoding: RampEncoding,
    ) -> Self {
        Self {
            encoding,
            interpolation,
            stops: stops.canonical_stops(),
            content_hash: ramp_key_hash(encoding, interpolation, stops.content_hash()),
        }
    }

    #[must_use]
    pub fn of_encoding(
        stops: &GradientStops,
        interpolation: InterpolationSpace,
        encoding: RampEncoding,
    ) -> Option<Self> {
        let valid_stops = match encoding {
            RampEncoding::LinearRec2020F16 => {
                stops.all_in_srgb_gamut()
                    || stops
                        .iter()
                        .all(|stop| fits_f16(stop.color().to_premultiplied()))
            }
            RampEncoding::SrgbRgba8 => stops.all_in_srgb_gamut(),
            RampEncoding::SrgbRgba8OpaqueClamped => stops.all_opaque() && stops.all_in_srgb_gamut(),
        };
        (stops.has_multiple_stops() && valid_stops)
            .then(|| Self::from_stops(stops, interpolation, encoding))
    }
}

impl<'spec> RampMaskSpec<'spec> {
    #[must_use]
    pub fn of_encoding(
        stops: &'spec GradientStops,
        interpolation: InterpolationSpace,
        encoding: RampEncoding,
    ) -> Option<Self> {
        let key = RampMaskKey::of_encoding(stops, interpolation, encoding)?;
        Some(Self {
            key,
            stops,
            interpolation,
        })
    }

    #[must_use]
    pub fn of_validated_srgb(
        stops: ValidatedSrgbStops<'spec>,
        interpolation: InterpolationSpace,
        opaque_clamped: bool,
    ) -> Option<Self> {
        let raw = stops.stops();
        let valid_opacity = !opaque_clamped || raw.all_opaque();
        (raw.has_multiple_stops() && valid_opacity).then(|| Self {
            key: RampMaskKey::from_stops(raw, interpolation, srgb_ramp_encoding(opaque_clamped)),
            stops: raw,
            interpolation,
        })
    }

    #[must_use]
    pub const fn ramp_key(&self) -> &RampMaskKey {
        &self.key
    }

    #[must_use]
    pub fn key(&self) -> AtlasMaskKey {
        AtlasMaskKey::Ramp(self.key.clone())
    }

    #[must_use]
    pub fn into_key(self) -> AtlasMaskKey {
        AtlasMaskKey::Ramp(self.key)
    }

    #[must_use]
    pub const fn format(&self) -> AtlasFormat {
        match self.key.encoding {
            RampEncoding::LinearRec2020F16 => AtlasFormat::Rgba16F,
            RampEncoding::SrgbRgba8 | RampEncoding::SrgbRgba8OpaqueClamped => {
                AtlasFormat::Rgba8Srgb
            }
        }
    }

    pub fn extent(&self) -> Result<PixelExtent, DrawError> {
        PixelExtent::new(RAMP_SAMPLES, 1)
    }

    pub fn rasterize(&self) -> Result<Option<GlyphMask>, DrawError> {
        match self.key.encoding {
            RampEncoding::LinearRec2020F16 => self.rasterize_f16(),
            RampEncoding::SrgbRgba8 => self.rasterize_srgb_rgba8(false),
            RampEncoding::SrgbRgba8OpaqueClamped => self.rasterize_srgb_rgba8(true),
        }
    }

    fn rasterize_f16(&self) -> Result<Option<GlyphMask>, DrawError> {
        let extent = self.extent()?;
        let last = f64::from(RAMP_SAMPLES - 1);
        let mut samples = Vec::with_capacity(extent.pixel_count());
        for sample in 0..RAMP_SAMPLES {
            let pixel = self
                .stops
                .color_at(f64::from(sample) / last, self.interpolation);
            if !fits_f16(pixel) {
                return Ok(None);
            }
            samples.push(pixel);
        }
        let mut texels = vec![[0_u16; 4]; extent.pixel_count()];
        write_f16_texels(&samples, &mut texels)?;
        for sample in 0..RAMP_SAMPLES - 1 {
            let midpoint = (f64::from(sample) + 0.5) / last;
            let exact = self.stops.color_at(midpoint, self.interpolation);
            if !within_ramp_tolerance(&texels, midpoint, exact) {
                return Ok(None);
            }
        }
        for stop in self.stops.iter() {
            let at = stop.position().get();
            let exact = self.stops.color_at(at, self.interpolation);
            if !within_ramp_tolerance(&texels, at, exact) {
                return Ok(None);
            }
        }
        GlyphMask::new(0, 0, extent, GlyphMaskPixels::Rgba16F(texels)).map(Some)
    }

    fn rasterize_srgb_rgba8(&self, saturate_opaque: bool) -> Result<Option<GlyphMask>, DrawError> {
        let extent = self.extent()?;
        let last = f64::from(RAMP_SAMPLES - 1);
        let mut texels = Vec::with_capacity(extent.pixel_count());
        for sample in 0..RAMP_SAMPLES {
            let pixel = self
                .stops
                .color_at(f64::from(sample) / last, self.interpolation);
            let Some([r, g, b, a]) = srgb_ramp_channels(pixel, saturate_opaque) else {
                return Ok(None);
            };
            let [Some(r), Some(g), Some(b), Some(a)] = [
                encode_unit_byte(linear_to_srgb(r)),
                encode_unit_byte(linear_to_srgb(g)),
                encode_unit_byte(linear_to_srgb(b)),
                encode_unit_byte(a),
            ] else {
                return Ok(None);
            };
            texels.push([r, g, b, a]);
        }
        for sample in 0..RAMP_SAMPLES - 1 {
            let midpoint = (f64::from(sample) + 0.5) / last;
            let exact = self.stops.color_at(midpoint, self.interpolation);
            if !within_srgb_ramp_tolerance(&texels, midpoint, exact, saturate_opaque) {
                return Ok(None);
            }
        }
        for stop in self.stops.iter() {
            let at = stop.position().get();
            let exact = self.stops.color_at(at, self.interpolation);
            if !within_srgb_ramp_tolerance(&texels, at, exact, saturate_opaque) {
                return Ok(None);
            }
        }
        GlyphMask::new(0, 0, extent, GlyphMaskPixels::Rgba8Srgb(texels)).map(Some)
    }
}

#[cfg(test)]
mod tests;
