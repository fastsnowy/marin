//! TSX plugins on Native Shell's JS runtime: the `@marin/host` module, plugin bundles and their
//! engines (headless logic, panels and overlays).

mod bridge;
#[cfg(feature = "tooling")]
pub mod build;
mod host_module;
pub mod manifest;
mod runtime;

pub use bridge::Outgoing;
pub use host_module::{Marin, PlayerState};
pub use manifest::{Manifest, Surface};
pub use runtime::Plugin;

#[nsh_core::element::native_module("@marin/host")]
fn native(registry: &mut nsh_core::element::Registry) {
    registry.module::<Marin>();
}

/// The UI sets plugin engines serve: nsh's and `@marin/host`.
pub fn ui_sets() -> Vec<nsh_core::element::Registry> {
    vec![nsh_base::registry(), registry()]
}
