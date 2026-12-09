//! Signs a built plugin as a third-party author without a marin certificate would: a fresh root
//! key certifies a fresh release key for the plugin's id, which signs the package. Writes the
//! package and the root's public key next to it (`<name>.root.pub`), which marin's install shows
//! in its trust prompt.
//!
//! `cargo run -p marin-plugins --example self_signed -- <built plugin dir> <out.nshpkg>`

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, out] = args.as_slice() else { return Err("usage: self_signed <built plugin dir> <out.nshpkg>".into()) };
    let (dir, out) = (std::path::Path::new(dir), std::path::Path::new(out));
    let manifest = marin_plugins::Manifest::read(&dir.join("plugin.json"))?;
    let root = nsh_package::SecretKey::generate().map_err(|e| e.to_string())?;
    let release = nsh_package::SecretKey::generate().map_err(|e| e.to_string())?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs();
    let certificate = nsh_package::certify(&root, &release.public(), std::slice::from_ref(&manifest.id), now - 60, now + 365 * 86_400);
    let bytes = marin_plugins::build::package(dir, 1, &release, &certificate)?;
    std::fs::write(out, bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    let stem = out.file_stem().unwrap_or_default().to_string_lossy();
    let root_file = out.with_file_name(format!("{stem}.root.pub"));
    std::fs::write(&root_file, root.public().to_base64()).map_err(|e| format!("{}: {e}", root_file.display()))?;
    println!("signed {} {} -> {} (root {})", manifest.id, manifest.version, out.display(), root.public().id());
    Ok(())
}
