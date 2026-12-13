//! Bundling a plugin's TSX entries with nsh's bundler, one plugin or every plugin of a workspace.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use nsh_core::element::description::SetDescription;

use crate::manifest::Manifest;

/// Folders that hold no plugin sources: dependencies, build output and dotfolders are skipped too.
pub const SKIPPED: [&str; 3] = ["node_modules", "dist", "target"];

/// A built plugin and every file its build read, `plugin.json` included: sources outside its
/// folder, such as a workspace package it imports, among them.
#[derive(Debug, Clone)]
pub struct Built {
    pub manifest: Manifest,
    pub sources: Vec<PathBuf>,
}

/// Bundles every entry of the plugin in `src` into `out` (`main.js`, `panel.<id>.js`, `window.<id>.js`,
/// `overlay.<id>.js`) and copies its manifest there.
pub fn build(src: &Path, out: &Path, minify: bool) -> Result<Manifest, String> {
    build_sources(src, out, minify).map(|b| b.manifest)
}

/// [`build`], also giving the files the build read.
pub fn build_sources(src: &Path, out: &Path, minify: bool) -> Result<Built, String> {
    let manifest = Manifest::read(&src.join("plugin.json"))?;
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut sources = BTreeSet::from([src.join("plugin.json")]);
    for (surface, entry) in manifest.surfaces() {
        let options = nsh_bundler::BundleOptions {
            entry: src.join(entry),
            minify,
            ui_sets: ui_set_descriptions(),
            ..Default::default()
        };
        let bundle = nsh_bundler::bundle(&options).map_err(|e| format!("{entry}: {}", e.plain))?;
        let path = out.join(surface.file_name());
        std::fs::write(&path, bundle.code).map_err(|e| format!("{}: {e}", path.display()))?;
        sources.extend(bundle.watch_files);
    }
    let json = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(out.join("plugin.json"), json).map_err(|e| e.to_string())?;
    Ok(Built { manifest, sources: sources.into_iter().collect() })
}

/// The plugin folders (those with a `plugin.json`) at or under `root`, sorted. `root` itself when
/// it is one; otherwise the walk does not go into a plugin, [`SKIPPED`] folders, dotfolders or
/// `exclude` (a build's output folder). A built copy (a `plugin.json` none of whose entries is
/// beside it) is not a plugin.
pub fn find_plugins(root: &Path, exclude: Option<&Path>) -> Vec<PathBuf> {
    fn walk(dir: &Path, exclude: Option<&Path>, out: &mut Vec<PathBuf>) {
        let manifest = dir.join("plugin.json");
        if manifest.is_file() {
            let built = Manifest::read(&manifest).is_ok_and(|m| m.surfaces().iter().all(|(_, entry)| !dir.join(entry).is_file()));
            if !built {
                out.push(dir.to_owned());
            }
            return;
        }
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let path = entry.path();
            let skipped = name.starts_with('.') || SKIPPED.contains(&name.as_ref()) || exclude.is_some_and(|e| same_dir(e, &path));
            if !skipped && entry.file_type().is_ok_and(|t| t.is_dir()) {
                walk(&path, exclude, out);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, exclude, &mut found);
    found.sort();
    found
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Builds every plugin [`find_plugins`] finds under `root` into `<out>/<folder name>/`, all of
/// them even when one fails. Two plugins in folders of one name are an error, as their outputs
/// would mix.
pub fn build_workspace(root: &Path, out: &Path, minify: bool) -> Result<Vec<(PathBuf, Manifest)>, String> {
    let plugins = find_plugins(root, Some(out));
    if plugins.is_empty() {
        return Err(format!("{}: no plugin.json here or in its folders", root.display()));
    }
    let mut names = std::collections::BTreeMap::new();
    for dir in &plugins {
        let name = folder_name(dir)?;
        if let Some(other) = names.insert(name.clone(), dir) {
            return Err(format!("{} and {} would both build into {}", other.display(), dir.display(), out.join(name).display()));
        }
    }
    let mut built = Vec::new();
    let mut failed = Vec::new();
    for dir in plugins {
        let dest = out.join(folder_name(&dir)?);
        match build(&dir, &dest, minify) {
            Ok(m) => built.push((dest, m)),
            Err(e) => failed.push(format!("{}: {e}", dir.display())),
        }
    }
    if failed.is_empty() { Ok(built) } else { Err(failed.join("\n")) }
}

/// The last component of a plugin's folder, which names its output folder and, by convention,
/// its release tags (`<name>@v1.2.0`).
pub fn folder_name(dir: &Path) -> Result<String, String> {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
    dir.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or_else(|| format!("{}: no folder name", dir.display()))
}

/// What a plugin is type-checked against: the declarations of `nsh`, `nsh/*` and `@marin/host`
/// under `types/`, and `tsconfig.base.json` resolving them, as `(path, text)`.
pub fn type_definitions() -> Vec<(String, String)> {
    let mut files: Vec<_> = nsh_js::type_definitions(&ui_set_descriptions())
        .into_iter()
        .chain(nsh_bundler::type_definitions())
        .map(|(path, text)| (format!("types/{path}"), text))
        .collect();
    let tsconfig: String = nsh_bundler::TSCONFIG_BASE
        .lines()
        .filter(|l| !l.contains("tokens.d.ts") && !l.contains("translations.d.ts"))
        .map(|l| if l.contains("assets.d.ts") { format!("{}\n", l.trim_end_matches(',')) } else { format!("{l}\n") })
        .collect();
    files.push(("tsconfig.base.json".into(), tsconfig.replace("Generated by nsh", "Generated by marin-plugin")));
    files
}

fn ui_set_descriptions() -> Vec<SetDescription> {
    crate::ui_sets().iter().map(SetDescription::from).collect()
}
