// SPDX-License-Identifier: GPL-3.0-only
use lavashell_renderer::StretchProgram;
use lavashell_store::Store;
use lavashell_test_draw_reference::register_reference_program;
use lavashell_test_fixtures::{StretchReference, stretch_sample_point};

include!(concat!(env!("OUT_DIR"), "/registrations.rs"));

#[must_use]
pub fn registered_store() -> Store {
    let mut store = Store::default();
    register_all(&mut store);
    register_reference_program::<StretchProgram>(&mut store, |parameters, _no_elements, site| {
        let sampled = stretch_sample_point(
            StretchReference {
                local_from_device: parameters.local_from_device,
                device_from_local: parameters.device_from_local,
                origin: parameters.origin,
                size: parameters.size,
                stretch: parameters.stretch,
                sample_min: parameters.sample_min,
                sample_max: parameters.sample_max,
            },
            site.local()?,
        )?;
        Ok(site.input_at(sampled)?)
    });
    store
}

#[cfg(test)]
mod tests;
