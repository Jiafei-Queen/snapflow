fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources();
    }
}

#[cfg(windows)]
fn embed_windows_resources() {
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(|path| path.parent())
        .expect("crates/win-launcher must live two levels below repo root");
    let icon = repo_root.join("assets/icons/app/windows/snapflow.ico");
    let manifest = repo_root.join("assets/windows/snapflow.exe.manifest");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed={}", manifest.display());

    let mut res = winresource::WindowsResource::new();
    res.set_icon(icon.to_str().expect("icon path must be valid UTF-8"))
        .set_manifest_file(
            manifest
                .to_str()
                .expect("manifest path must be valid UTF-8"),
        )
        .set("ProductName", "SnapFlow")
        .set("FileDescription", "SnapFlow Launcher")
        .set("OriginalFilename", "snapflow-gui.exe")
        .set("InternalName", "snapflow-gui");
    res.compile_for("snapflow-gui")
        .expect("failed to compile Windows resources for snapflow-gui");
}
