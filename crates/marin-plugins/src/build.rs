//! Bundling a plugin's TSX entries with nsh's bundler.

use std::path::Path;

use nsh_core::element::description::SetDescription;

use crate::manifest::{Manifest, Surface};

/// Bundles every entry of the plugin in `src` into `out` (`main.js`, `panel.js`, `overlay.js`)
/// and copies its manifest there.
pub fn build(src: &Path, out: &Path, minify: bool) -> Result<Manifest, String> {
    let manifest = Manifest::read(&src.join("plugin.json"))?;
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    for surface in Surface::ALL {
        let Some(entry) = manifest.entry(surface) else { continue };
        let options = nsh_bundler::BundleOptions {
            entry: src.join(entry),
            minify,
            ui_sets: ui_set_descriptions(),
            ..Default::default()
        };
        let bundle = nsh_bundler::bundle(&options).map_err(|e| format!("{entry}: {}", e.plain))?;
        let path = out.join(surface.file_name());
        std::fs::write(&path, bundle.code).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let json = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(out.join("plugin.json"), json).map_err(|e| e.to_string())?;
    Ok(manifest)
}

/// Signs the plugin built in `out` into a `.nshpkg`: `main.js` is the package's source, and
/// `plugin.json`, `panel.js` and `overlay.js` are its assets.
pub fn package(
    out: &Path,
    build: u64,
    key: &nsh_package::SecretKey,
    certificate: &nsh_package::Certificate,
) -> Result<Vec<u8>, String> {
    let manifest = Manifest::read(&out.join("plugin.json"))?;
    let read = |name: &str| std::fs::read(out.join(name)).map_err(|e| format!("{name}: {e}"));
    let source = String::from_utf8(read(Surface::Main.file_name()).unwrap_or_default()).map_err(|e| e.to_string())?;
    let mut assets = vec![("plugin.json".to_owned(), read("plugin.json")?)];
    for surface in [Surface::Panel, Surface::Overlay] {
        if manifest.entry(surface).is_some() {
            assets.push((surface.file_name().to_owned(), read(surface.file_name())?));
        }
    }
    let contents = nsh_package::Contents {
        app: nsh_package::App { id: manifest.id.clone(), name: manifest.name.clone(), version: manifest.version.clone(), build },
        capabilities: manifest.capabilities.clone(),
        source,
        bytecode: None,
        source_map: None,
        assets,
        min_runtime: None,
    };
    nsh_package::build(&contents, key, certificate).map_err(|e| e.to_string())
}

/// The TypeScript declarations a plugin is checked against (`nsh`, `nsh/*` and `@marin/host`), as
/// `(path, text)` under a `types` directory.
pub fn type_definitions() -> Vec<(String, String)> {
    let mut files = nsh_js::type_definitions(&ui_set_descriptions());
    files.extend(nsh_bundler::type_definitions());
    files
}

fn ui_set_descriptions() -> Vec<SetDescription> {
    crate::ui_sets().iter().map(SetDescription::from).collect()
}
