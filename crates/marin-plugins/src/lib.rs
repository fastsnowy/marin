//! TSX plugins on Native Shell's JS runtime: the `@marin/host` module, plugin bundles and their
//! engines (headless logic, panels and overlays), and the native filters plugins configure.

pub mod api;
mod bridge;
#[cfg(feature = "tooling")]
pub mod build;
pub mod dev;
pub mod filter;
mod host_module;
#[cfg(feature = "runtime")]
mod ipc;
pub mod manifest;
#[cfg(feature = "runtime")]
mod runtime;
pub mod settings;

pub use api::{Event, State};
pub use bridge::{CaptureImagesReply, HostData, HostReply, Outgoing, Provides};
pub use host_module::{MAX_NOTIFY_CHARS, MAX_REGION_PIXELS, Marin};
pub use manifest::{API_VERSION, Manifest, Surface};
#[cfg(feature = "runtime")]
pub use runtime::{DEFAULT_QUEUE, Headless, Plugin, View, default_limits};

#[nsh_core::element::native_module("@marin/host")]
fn native(registry: &mut nsh_core::element::Registry) {
    registry.module::<Marin>();
}

/// The UI sets plugin engines serve: nsh's and `@marin/host`.
pub fn ui_sets() -> Vec<nsh_core::element::Registry> {
    vec![nsh_base::registry(), registry()]
}
