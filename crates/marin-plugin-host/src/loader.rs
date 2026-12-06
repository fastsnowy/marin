//! The plugin module loader. A plugin imports the built-in `"marin"` module and its own files by
//! relative path (`./src/parse.ts`); nothing outside the plugin folder is reachable, and npm
//! packages must be bundled into the entry file beforehand.
//!
//! Modules are named by their path relative to the plugin folder (`src/parse.ts`), so stack
//! traces read `src/parse.ts:12:3`. `.ts` / `.mts` files have their types stripped, `.json` files
//! become a module whose default export is the parsed value. Prepared sources are cached by path,
//! size and modification time, host-wide, so a rebuilt instance does not strip them again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{Ctx, Exception, Module};

/// The specifier of marin's built-in module.
pub const MARIN_MODULE: &str = "marin";
/// Built by scripts/vendor-sdk.sh from sdk/. Its `Plugin` is the class the plugin prelude
/// installs as `globalThis.__marin_Plugin`.
const MARIN_MODULE_JS: &str = include_str!("../vendor/marin.js");

/// Extensions tried, in order, for an import without one.
const EXTENSIONS: [&str; 5] = ["ts", "mts", "js", "mjs", "json"];

/// Module sources ready to declare, keyed by absolute path.
#[derive(Default)]
pub(crate) struct SourceCache {
    entries: Mutex<HashMap<PathBuf, Cached>>,
}

struct Cached {
    modified: Option<SystemTime>,
    len: u64,
    code: Arc<str>,
}

impl SourceCache {
    /// The JavaScript for the file at `path`, named `name` in error messages.
    pub(crate) fn get(&self, path: &Path, name: &str) -> Result<Arc<str>, String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("{name}: {e}"))?;
        let modified = meta.modified().ok();
        {
            let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(c) = entries.get(path)
                && c.len == meta.len()
                && c.modified == modified
                && modified.is_some()
            {
                return Ok(c.code.clone());
            }
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("{name}: {e}"))?;
        let code: Arc<str> = prepare(&text, path, name)?.into();
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                path.to_path_buf(),
                Cached {
                    modified,
                    len: meta.len(),
                    code: code.clone(),
                },
            );
        Ok(code)
    }

    /// Drops every cached file under `root`, so the next load reads them all again.
    pub(crate) fn forget_under(&self, root: &Path) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|p, _| !p.starts_with(root));
    }

    /// Every cached file under `root` with the modification time it was read at.
    pub(crate) fn files_under(&self, root: &Path) -> Vec<(PathBuf, Option<SystemTime>)> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(p, _)| p.starts_with(root))
            .map(|(p, c)| (p.clone(), c.modified))
            .collect()
    }
}

/// Turns a file's text into an ES module.
fn prepare(text: &str, path: &Path, name: &str) -> Result<String, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("ts" | "mts") => crate::typescript::strip_types(text, name),
        Some("json") => {
            serde_json::from_str::<serde_json::Value>(text)
                .map_err(|e| format!("{name}: invalid JSON: {e}"))?;
            let literal = serde_json::to_string(text).map_err(|e| e.to_string())?;
            Ok(format!("export default JSON.parse({literal});\n"))
        }
        _ => Ok(text.to_string()),
    }
}

/// The module name of a plugin's entry file: its path relative to the plugin folder.
pub(crate) fn entry_name(root: &Path, entry: &Path) -> String {
    match entry.strip_prefix(root) {
        Ok(rel) => posix(rel),
        Err(_) => entry
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("main.js")
            .to_string(),
    }
}

fn posix(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Resolves `spec`, imported from the module named `base`, to a module name.
pub(crate) fn resolve(root: &Path, base: &str, spec: &str) -> Result<String, String> {
    if spec == MARIN_MODULE {
        return Ok(MARIN_MODULE.to_string());
    }
    if !(spec.starts_with("./") || spec.starts_with("../")) {
        return Err(format!(
            "cannot import \"{spec}\": only \"{MARIN_MODULE}\" and relative paths inside the \
             plugin folder can be imported; bundle npm packages into the entry file with esbuild \
             (`marin-plugin init` creates a project set up for it)"
        ));
    }
    if base == MARIN_MODULE {
        return Err(format!("\"{MARIN_MODULE}\" cannot import \"{spec}\""));
    }
    let mut parts: Vec<&str> = base.split('/').collect();
    parts.pop();
    for comp in spec.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!(
                        "cannot import \"{spec}\" from {base}: it is outside the plugin folder"
                    ));
                }
            }
            other => parts.push(other),
        }
    }
    let rel = parts.join("/");
    let mut tried = vec![rel.clone()];
    tried.extend(EXTENSIONS.iter().map(|e| format!("{rel}.{e}")));
    tried.extend(EXTENSIONS[..4].iter().map(|e| format!("{rel}/index.{e}")));
    let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    for name in &tried {
        if name.is_empty() {
            continue;
        }
        let path = root.join(name);
        if !path.is_file() {
            continue;
        }
        let canon = path.canonicalize().map_err(|e| format!("{name}: {e}"))?;
        if !canon.starts_with(&canon_root) {
            return Err(format!(
                "cannot import \"{spec}\" from {base}: {name} links outside the plugin folder"
            ));
        }
        return Ok(name.clone());
    }
    Err(format!(
        "cannot import \"{spec}\" from {base}: no such file (tried {})",
        tried.join(", ")
    ))
}

/// The resolver and loader pair installed on each plugin runtime.
pub(crate) struct PluginModules {
    pub(crate) root: PathBuf,
    pub(crate) cache: Arc<SourceCache>,
}

impl PluginModules {
    fn load_source(&self, name: &str) -> Result<Arc<str>, String> {
        self.cache.get(&self.root.join(name), name)
    }
}

pub(crate) struct PluginResolver(pub(crate) Arc<PluginModules>);
pub(crate) struct PluginLoader(pub(crate) Arc<PluginModules>);

impl Resolver for PluginResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        resolve(&self.0.root, base, name).map_err(|m| Exception::throw_message(ctx, &m))
    }
}

impl Loader for PluginLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        if name == MARIN_MODULE {
            return Module::declare(ctx.clone(), MARIN_MODULE, MARIN_MODULE_JS);
        }
        let code = self
            .0
            .load_source(name)
            .map_err(|m| Exception::throw_message(ctx, &m))?;
        Module::declare(ctx.clone(), name, code.as_bytes().to_vec())
    }
}

/// The entry module's source, through the same cache.
pub(crate) fn entry_source(modules: &PluginModules, name: &str) -> Result<Arc<str>, String> {
    modules.load_source(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(test: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir()
            .join("marin-loader-tests")
            .join(test)
            .join("plugin");
        let _ = std::fs::remove_dir_all(&root);
        for (rel, text) in files {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        root
    }

    #[test]
    fn relative_specifiers_resolve_with_extension_and_index_probing() {
        let root = tree(
            "probe",
            &[
                ("main.ts", ""),
                ("src/a.ts", ""),
                ("src/b.js", ""),
                ("src/lib/index.ts", ""),
                ("data.json", "{}"),
            ],
        );
        assert_eq!(resolve(&root, "main.ts", "./src/a").unwrap(), "src/a.ts");
        assert_eq!(resolve(&root, "main.ts", "./src/a.ts").unwrap(), "src/a.ts");
        assert_eq!(resolve(&root, "src/a.ts", "./b").unwrap(), "src/b.js");
        assert_eq!(
            resolve(&root, "src/a.ts", "./lib").unwrap(),
            "src/lib/index.ts"
        );
        assert_eq!(
            resolve(&root, "src/a.ts", "../data.json").unwrap(),
            "data.json"
        );
        assert_eq!(
            resolve(&root, "src/lib/index.ts", "../../main").unwrap(),
            "main.ts"
        );
        assert_eq!(resolve(&root, "src/a.ts", "marin").unwrap(), "marin");
    }

    #[test]
    fn escapes_bare_names_and_missing_files_are_refused() {
        let root = tree("refuse", &[("main.ts", "")]);
        let e = resolve(&root, "main.ts", "../other/x.js").unwrap_err();
        assert!(e.contains("outside the plugin folder"), "{e}");
        let e = resolve(&root, "main.ts", "lodash").unwrap_err();
        assert!(e.contains("esbuild") && e.contains("\"lodash\""), "{e}");
        let e = resolve(&root, "main.ts", "node:fs").unwrap_err();
        assert!(e.contains("\"node:fs\""), "{e}");
        let e = resolve(&root, "main.ts", "./nope").unwrap_err();
        assert!(e.contains("no such file") && e.contains("nope.ts"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_folder_is_refused() {
        let root = tree("symlink", &[("main.ts", "")]);
        let outside = root.parent().unwrap().join("secret.js");
        std::fs::write(&outside, "export default 1;").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link.js")).unwrap();
        let e = resolve(&root, "main.ts", "./link.js").unwrap_err();
        assert!(e.contains("links outside"), "{e}");
    }

    #[test]
    fn sources_are_prepared_and_cached_until_the_file_changes() {
        let root = tree(
            "cache",
            &[
                ("a.ts", "export const n: number = 1;\n"),
                ("d.json", "[1,2]"),
            ],
        );
        let cache = SourceCache::default();
        let a = cache.get(&root.join("a.ts"), "a.ts").unwrap();
        assert!(!a.contains(": number"), "{a}");
        assert!(Arc::ptr_eq(
            &a,
            &cache.get(&root.join("a.ts"), "a.ts").unwrap()
        ));
        let d = cache.get(&root.join("d.json"), "d.json").unwrap();
        assert!(d.starts_with("export default JSON.parse("), "{d}");
        std::fs::write(root.join("a.ts"), "export const n: number = 22;\n").unwrap();
        let a2 = cache.get(&root.join("a.ts"), "a.ts").unwrap();
        assert!(a2.contains("22"), "{a2}");
        assert_eq!(cache.files_under(&root).len(), 2);
        std::fs::write(root.join("bad.json"), "{").unwrap();
        assert!(
            cache
                .get(&root.join("bad.json"), "bad.json")
                .unwrap_err()
                .contains("invalid JSON")
        );
    }
}
