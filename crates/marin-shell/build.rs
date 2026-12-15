use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/marin.rc");
    println!("cargo:rerun-if-changed=assets/marin.ico");
    println!("cargo:rerun-if-changed=assets/marin.manifest");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=../../Cargo.toml");

    let major = env!("CARGO_PKG_VERSION_MAJOR");
    let minor = env!("CARGO_PKG_VERSION_MINOR");
    let patch = env!("CARGO_PKG_VERSION_PATCH");
    let version = env!("CARGO_PKG_VERSION");

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(
        out_dir.join("marin_version.h"),
        format!(
            "#define MARIN_VER_MAJOR {major}\n\
             #define MARIN_VER_MINOR {minor}\n\
             #define MARIN_VER_PATCH {patch}\n\
             #define MARIN_VER_STR \"{version}\"\n"
        ),
    )
    .expect("failed to write marin_version.h");

    embed_resource::compile(
        "assets/marin.rc",
        embed_resource::ParamsIncludeDirs(&["assets"]),
    )
    .manifest_optional()
    .expect("failed to compile Windows resources");
}
