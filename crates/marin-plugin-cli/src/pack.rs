//! `marin-plugin pack`: validate, then write a `.zip` the app's installer accepts.

use std::io::Write;
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;

use crate::Outcome;
use crate::args::{Args, Spec};
use crate::load::{Source, absolute, sources};
use crate::util::{TempDir, plugin_files};

pub const SPEC: Spec = Spec {
    values: &["out"],
    flags: &[],
};

pub const HELP: &str = "\
marin-plugin pack <path> [--out <zip>]

Validates a plugin folder or single .js/.ts file, then packages it into a .zip that marin's
\"add plugin from file\" accepts. A folder is stored under <plugin-id>/ with every file except
hidden ones and node_modules; a single file is stored as is.

Options:
  --out <zip>   Where to write the archive (default ./<plugin-id>-<version>.zip)
";

pub fn main(argv: &[String]) -> Outcome {
    let args = Args::parse(argv, &SPEC).map_err(crate::usage)?;
    let path = absolute(Path::new(args.one("path").map_err(crate::usage)?));
    let out = pack(&path, args.value("out").map(PathBuf::from))?;
    println!("✓ wrote {}", out.display());
    Ok(())
}

/// Validates and packs; returns the archive path.
pub fn pack(path: &Path, out: Option<PathBuf>) -> Result<PathBuf, String> {
    if is_zip(path) {
        return Err(format!("{} is already an archive", path.display()));
    }
    let scratch = TempDir::new("pack")?;
    let source = sources(path, scratch.path())?.remove(0);
    let reports = crate::validate::check(path, None)?;
    let report = &reports[0];
    let out = absolute(
        &out.unwrap_or_else(|| PathBuf::from(format!("{}-{}.zip", report.id, report.version))),
    );
    let files: Vec<(String, PathBuf)> = match &source {
        Source::Folder(dir) => plugin_files(dir)?
            .into_iter()
            .filter(|(_, p)| absolute(p) != out)
            .map(|(rel, p)| (format!("{}/{}", report.id, zip_name(&rel)), p))
            .collect(),
        Source::File(file) => {
            let name = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .ok_or("the plugin file has no name")?;
            vec![(name, file.clone())]
        }
    };
    write_zip(&out, &files)?;
    Ok(out)
}

fn is_zip(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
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
