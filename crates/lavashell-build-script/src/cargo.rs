// SPDX-License-Identifier: GPL-3.0-only
#[cfg(not(soong))]
pub(crate) use build_rs::input::cargo_cfg;
#[cfg(not(soong))]
pub(crate) use build_rs::output::{rerun_if_changed, rerun_if_env_changed};

#[cfg(soong)]
pub(crate) fn rerun_if_env_changed(name: &str) {
    println!("cargo::rerun-if-env-changed={name}");
}

#[cfg(soong)]
pub(crate) fn rerun_if_changed(path: &str) {
    println!("cargo::rerun-if-changed={path}");
}

#[cfg(soong)]
pub(crate) fn cargo_cfg(name: &str) -> Option<Vec<String>> {
    let variable = format!("CARGO_CFG_{}", name.to_uppercase().replace('-', "_"));
    let values = std::env::var(variable).ok()?;
    Some(if values.is_empty() {
        Vec::new()
    } else {
        values.split(',').map(str::to_owned).collect()
    })
}
