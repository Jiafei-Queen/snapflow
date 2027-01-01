use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    #[cfg(feature = "desktop")]
    slint_build::compile("ui/snapflow.slint").expect("failed to compile Slint UI");

    // LTO 会移除 Rust 工具链自带的 compiler-rt 符号，而 macOS 上 ORT 的
    // CoreML 静态对象引用了 `___isPlatformVersionAtLeast`，需要显式链接。
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        link_clang_runtime();
    }

    #[cfg(windows)]
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources();
    }
}

#[cfg(windows)]
fn embed_windows_resources() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let icon = manifest_dir.join("assets/icons/app/windows/snapflow.ico");
    let manifest = manifest_dir.join("assets/windows/snapflow.exe.manifest");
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
        .set("FileDescription", "SnapFlow")
        .set("OriginalFilename", "snapflow.exe")
        .set("InternalName", "snapflow");
    res.compile_for("snapflow")
        .expect("failed to compile Windows resources for snapflow");
}

/// 查找当前 clang 的 compiler-rt 并作为链接参数传给最终二进制。
fn link_clang_runtime() {
    println!("cargo:rerun-if-env-changed=CC");

    let cc = env::var("CC").unwrap_or_else(|_| "cc".to_string());
    let output = match Command::new(&cc).arg("--print-resource-dir").output() {
        Ok(output) if output.status.success() => output,
        _ => {
            println!("cargo:warning=failed to query {cc} resource dir for compiler-rt");
            return;
        }
    };

    let resource_dir = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let runtime = resource_dir.join("lib/darwin/libclang_rt.osx.a");
    if runtime.is_file() {
        println!("cargo:rustc-link-arg={}", runtime.display());
    } else {
        println!(
            "cargo:warning=compiler-rt runtime not found at {}",
            runtime.display()
        );
    }
}
