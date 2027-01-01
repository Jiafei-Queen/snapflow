fn main() {
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources();
    }
}

#[cfg(windows)]
fn embed_windows_resources() {
    let icon = "../../assets/icons/app/windows/snapflow.ico";
    let manifest = "../../assets/windows/snapflow.exe.manifest";
    println!("cargo:rerun-if-changed={icon}");
    println!("cargo:rerun-if-changed={manifest}");

    let mut res = winresource::WindowsResource::new();
    res.set_icon(icon)
        .set_manifest_file(manifest)
        .set("ProductName", "SnapFlow")
        .set("FileDescription", "SnapFlow Launcher")
        .set("OriginalFilename", "snapflow-gui.exe")
        .set("InternalName", "snapflow-gui");
    res.compile_for("snapflow-gui")
        .expect("failed to compile Windows resources for snapflow-gui");
}
