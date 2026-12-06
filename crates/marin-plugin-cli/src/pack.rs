//! `marin-plugin pack`: validate, then write a `.zip` the app's installer accepts.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use marin_plugin_host::MANIFEST_FILE;
use zip::write::SimpleFileOptions;

use crate::Outcome;
use crate::args::{Args, Spec};
use crate::load::absolute;
use crate::util::plugin_files;

pub const SPEC: Spec = Spec {
    values: &["out"],
    flags: &[],
};

pub const HELP: &str = "\
marin-plugin pack <path> [--out <zip>]

Validates a plugin folder, then packages it into a .zip that marin's \"add plugin from file\"
accepts, under <plugin-id>/.

A project with a package.json (the esbuild template) is packed the way it is released: its
manifest.json, the built entry file, the settings schema file and any LICENSE / README. Any
other folder is packed whole, except hidden files and node_modules.

Options:
  --out <zip>   Where to write the archive (default ./<plugin-id>-<version>.zip)
";

pub fn main(argv: &[String]) -> Outcome {
    let args = Args::parse(argv, &SPEC).map_err(crate::usage)?;
    let path = absolute(Path::new(args.one("path").map_err(crate::usage)?));
    let packed = pack(&path, args.value("out").map(PathBuf::from))?;
    for w in &packed.warnings {
        eprintln!("warning: {w}");
    }
    println!("✓ wrote {}", packed.path.display());
    Ok(())
}

pub struct Packed {
    pub path: PathBuf,
    pub warnings: Vec<String>,
}

/// Validates and packs; returns the archive path.
pub fn pack(path: &Path, out: Option<PathBuf>) -> Result<Packed, String> {
    if !path.is_dir() {
        return Err(format!(
            "{}: pack takes a plugin folder (holding {MANIFEST_FILE})",
            path.display()
        ));
    }
    let reports = crate::validate::check(path, None)?;
    let report = &reports[0];
    let out = absolute(
        &out.unwrap_or_else(|| PathBuf::from(format!("{}-{}.zip", report.id, report.version))),
    );
    let mut warnings = Vec::new();
    let all = plugin_files(path)?;
    let chosen: Vec<(PathBuf, PathBuf)> = if path.join("package.json").is_file() {
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(path.join(MANIFEST_FILE)).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
        let main = manifest["main"].as_str().unwrap_or("main.js").to_string();
        let schema = manifest["settingsSchema"].as_str().map(str::to_string);
        if let Some(w) = stale_build(path, &main, &all) {
            warnings.push(w);
        }
        all.into_iter()
            .filter(|(rel, _)| {
                let name = zip_name(rel);
                let upper = name.to_ascii_uppercase();
                name == MANIFEST_FILE
                    || name == main
                    || Some(&name) == schema.as_ref()
                    || upper.starts_with("LICENSE")
                    || upper.starts_with("README")
            })
            .collect()
    } else {
        all
    };
    let files: Vec<(String, PathBuf)> = chosen
        .into_iter()
        .filter(|(_, p)| absolute(p) != out)
        .map(|(rel, p)| (format!("{}/{}", report.id, zip_name(&rel)), p))
        .collect();
    write_zip(&out, &files)?;
    Ok(Packed {
        path: out,
        warnings,
    })
}

/// A warning when a file under `src/` is newer than the built entry file.
fn stale_build(dir: &Path, main: &str, files: &[(PathBuf, PathBuf)]) -> Option<String> {
    let modified = |p: &Path| p.metadata().and_then(|m| m.modified()).ok();
    let built = modified(&dir.join(main)).unwrap_or(SystemTime::UNIX_EPOCH);
    let newer = files
        .iter()
        .filter(|(rel, _)| rel.starts_with("src"))
        .find(|(_, p)| modified(p).is_some_and(|m| m > built))?;
    Some(format!(
        "{} is newer than {main}; run `npm run build` before packing",
        newer.0.display()
    ))
}

/// A relative path with `/` separators, as zip entries are named.
fn zip_name(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn write_zip(out: &Path, files: &[(String, PathBuf)]) -> Result<(), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", out.display());
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| err(&e))?;
    }
    // Write next to the target and rename, so a failed pack never leaves half an archive.
    let tmp = out.with_extension("zip.partial");
    let file = std::fs::File::create(&tmp).map_err(|e| err(&e))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let result = (|| {
        for (name, path) in files {
            let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            zip.start_file(name.as_str(), options)
                .map_err(|e| err(&e))?;
            zip.write_all(&bytes).map_err(|e| err(&e))?;
        }
        zip.finish().map_err(|e| err(&e))?;
        Ok(())
    })();
    match result {
        Ok(()) => std::fs::rename(&tmp, out).map_err(|e| err(&e)),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}
