fn main() {
    println!("cargo:rerun-if-changed=assets/marin.rc");
    println!("cargo:rerun-if-changed=assets/marin.ico");
    embed_resource::compile(
        "assets/marin.rc",
        embed_resource::ParamsIncludeDirs(&["assets"]),
    )
    .manifest_optional()
    .expect("failed to compile Windows icon resource");
}
