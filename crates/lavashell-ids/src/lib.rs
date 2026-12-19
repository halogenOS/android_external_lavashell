// SPDX-License-Identifier: GPL-3.0-only
#![forbid(unsafe_code)]

mod external_image;
mod fast_hash;
mod id_counter;
mod surface_key;
mod unique_id;

pub use external_image::ExternalImageId;
pub use fast_hash::{FastHashBuilder, FastHasher};
pub use id_counter::{IdCounter, IdsExhausted};
pub use surface_key::SurfaceKey;
pub use unique_id::UniqueId;

#[cfg(test)]
mod tests;
