// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw::VectorPoint;
use lavashell_renderer::StretchProgram;
use lavashell_store::Store;
use lavashell_test_draw_reference::register_reference_program;

include!(concat!(env!("OUT_DIR"), "/registrations.rs"));

#[must_use]
pub fn registered_store() -> Store {
    let mut store = Store::default();
    register_all(&mut store);
    register_reference_program::<StretchProgram>(&mut store, |parameters, _no_elements, site| {
        let local = site.local()?;
        let [x, y] = parameters.source_point([local.x(), local.y()]);
        Ok(site.input_at(VectorPoint::new(x, y)?)?)
    });
    store
}

#[cfg(test)]
mod tests;
