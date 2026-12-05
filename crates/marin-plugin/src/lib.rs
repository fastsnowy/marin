//! Rust SDK for marin plugins. Each module holds the bindings for one world of
//! `wit/marin-plugin.wit`. A plugin crate implements two traits, the world's `Guest`
//! (`configure`) and its interface's `Guest`, then calls the world's export macro once.
//!
//! ```ignore
//! use marin_plugin::processor::{self, exports::marin::plugin::processor as api};
//! use marin_plugin::types::{Frame, PixelFormat};
//!
//! struct Invert;
//! impl processor::Guest for Invert {
//!     fn configure(_settings: String) -> Result<(), String> { Ok(()) }
//! }
//! impl api::Guest for Invert {
//!     fn accepts(_id: String) -> Vec<PixelFormat> { vec![PixelFormat::Rgb8] }
//!     fn process(_id: String, mut frame: Frame) -> Result<Frame, String> {
//!         frame.planes[0].data.iter_mut().for_each(|b| *b = 255 - *b);
//!         Ok(frame)
//!     }
//! }
//! processor::export_processor!(Invert);
//! ```
//!
//! Build with `cargo build --release --target wasm32-wasip2`; the `.wasm` file is a component.

/// `processor-plugin`: frame in, frame out, no host imports.
pub mod processor {
    wit_bindgen::generate!({
        world: "processor-plugin",
        path: "../../wit",
        pub_export_macro: true,
        export_macro_name: "export_processor",
        default_bindings_module: "marin_plugin::processor",
    });
}

/// `sink-plugin`: receives saved captures, may use the host.
pub mod sink {
    wit_bindgen::generate!({
        world: "sink-plugin",
        path: "../../wit",
        pub_export_macro: true,
        export_macro_name: "export_sink",
        default_bindings_module: "marin_plugin::sink",
        with: {
            "marin:plugin/types@0.1.0": crate::processor::marin::plugin::types,
        },
    });
}

/// `enricher-plugin`: program info in, work, episode and tags out, may use the host.
pub mod enricher {
    wit_bindgen::generate!({
        world: "enricher-plugin",
        path: "../../wit",
        pub_export_macro: true,
        export_macro_name: "export_enricher",
        default_bindings_module: "marin_plugin::enricher",
        with: {
            "marin:plugin/types@0.1.0": crate::processor::marin::plugin::types,
            "marin:plugin/host@0.1.0": crate::sink::marin::plugin::host,
        },
    });
}

/// `overlay-plugin`: draws corner overlays on top of the player, may use the host.
pub mod overlay {
    wit_bindgen::generate!({
        world: "overlay-plugin",
        path: "../../wit",
        pub_export_macro: true,
        export_macro_name: "export_overlay",
        default_bindings_module: "marin_plugin::overlay",
        with: {
            "marin:plugin/types@0.1.0": crate::processor::marin::plugin::types,
            "marin:plugin/host@0.1.0": crate::sink::marin::plugin::host,
        },
    });
}

/// `panel-plugin`: renders a floating side panel in the player, may use the host.
pub mod panel {
    wit_bindgen::generate!({
        world: "panel-plugin",
        path: "../../wit",
        pub_export_macro: true,
        export_macro_name: "export_panel",
        default_bindings_module: "marin_plugin::panel",
        with: {
            "marin:plugin/types@0.1.0": crate::processor::marin::plugin::types,
            "marin:plugin/host@0.1.0": crate::sink::marin::plugin::host,
        },
    });
}

/// The data shapes shared by every world.
pub use processor::marin::plugin::types;
