//! 进程内共享的 ONNX Runtime 环境。
//!
//! ort 要求每个进程只能创建一个 `Environment`；OCR 与翻译线程都通过这里取用，
//! 避免各自调用 `ort::environment::init()` 触发 “only one environment is allowed per process”。
//!
//! Windows 动态加载模式（启用 `ort-dynamic` / `embed-ort`）按以下顺序解析 `onnxruntime.dll`：
//! 1. `ORT_DYLIB_PATH` 环境变量覆盖；
//! 2. 可执行文件同目录或其 `runtime/` 子目录（桌面安装包部署方式，不写入 `%LOCALAPPDATA%`）；
//! 3. 启用 `embed-ort` feature 时，回退到内嵌的 64 位官方运行时并解压校验至
//!    `%LOCALAPPDATA%\SnapFlow\runtime\<bundle sha256>\`。
//!
//! Windows 启用 `webgpu` feature 时改为静态链接 `pyke.io` 预构建库（搭配同目录 `webgpu_dawn.dll`），
//! 与其他平台一样直接通过 `ort::environment::init()` 初始化。

#[cfg(all(target_os = "windows", feature = "ort-dynamic", feature = "webgpu"))]
compile_error!(
    "on Windows, `webgpu` uses static ONNX Runtime linking and cannot be combined with `ort-dynamic` or `embed-ort`; pass `--no-default-features --features desktop,webgpu`"
);

#[cfg(all(
    target_os = "windows",
    not(feature = "ort-dynamic"),
    not(feature = "webgpu")
))]
compile_error!(
    "on Windows, enable either `ort-dynamic` (or `embed-ort`) for dynamic onnxruntime.dll loading, or `webgpu` for static WebGPU linking"
);

use std::sync::OnceLock;

#[cfg(any(test, all(target_os = "windows", feature = "ort-dynamic")))]
use std::path::{Path, PathBuf};

#[cfg(all(target_os = "windows", feature = "embed-ort", target_arch = "aarch64"))]
const EMBEDDED_RUNTIME_BUNDLE_SHA256: &str =
    "51fe4c7dd7ebfdf96069ba4e87d0b24849ee75b6564db9e225c2f74019e7a719";

#[cfg(all(target_os = "windows", feature = "embed-ort", target_arch = "aarch64"))]
const EMBEDDED_RUNTIME_FILES: &[embedded::EmbeddedFile] = &[
    embedded::EmbeddedFile {
        name: "onnxruntime.dll",
        bytes: include_bytes!("../assets/ort/windows-aarch64/onnxruntime.dll"),
        sha256: "b6da671624bce049c13c34a3b48b7ddfd1b521dbf07d20e83ff9af4441110641",
    },
    embedded::EmbeddedFile {
        name: "vcruntime140.dll",
        bytes: include_bytes!("../assets/ort/windows-aarch64/vcruntime140.dll"),
        sha256: "d8a8513921544569837e400d37cc71302819967ae6defa932266a7ecb41dbaf9",
    },
    embedded::EmbeddedFile {
        name: "msvcp140.dll",
        bytes: include_bytes!("../assets/ort/windows-aarch64/msvcp140.dll"),
        sha256: "045faeab0b5710816ae160ea20dae8495ffc11bb51feca15d22aaf7ff3752cb3",
    },
    embedded::EmbeddedFile {
        name: "msvcp140_1.dll",
        bytes: include_bytes!("../assets/ort/windows-aarch64/msvcp140_1.dll"),
        sha256: "af9dd287c5e5d47186fec391099e140bf9e758245d39c78e94f8cb4ffaada1e5",
    },
];

#[cfg(all(target_os = "windows", feature = "embed-ort", target_arch = "aarch64"))]
const EMBEDDED_RUNTIME_DEPENDENCIES: &[&str] =
    &["vcruntime140.dll", "msvcp140.dll", "msvcp140_1.dll"];

#[cfg(all(target_os = "windows", feature = "embed-ort", target_arch = "x86_64"))]
const EMBEDDED_RUNTIME_BUNDLE_SHA256: &str =
    "e62d36d54be5141557b75d40141759cd92ea8f9274759ec6b1ae9ac33e48ad5f";

#[cfg(all(target_os = "windows", feature = "embed-ort", target_arch = "x86_64"))]
const EMBEDDED_RUNTIME_FILES: &[embedded::EmbeddedFile] = &[
    embedded::EmbeddedFile {
        name: "onnxruntime.dll",
        bytes: include_bytes!("../assets/ort/windows-x86_64/onnxruntime.dll"),
        sha256: "0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c",
    },
    embedded::EmbeddedFile {
        name: "vcruntime140.dll",
        bytes: include_bytes!("../assets/ort/windows-x86_64/vcruntime140.dll"),
        sha256: "d5e4d9a3e835fa679450145d6a7d94e36573a509317111904d9b3712c30d9066",
    },
    embedded::EmbeddedFile {
        name: "vcruntime140_1.dll",
        bytes: include_bytes!("../assets/ort/windows-x86_64/vcruntime140_1.dll"),
        sha256: "1f2d41c4aa5db0bc33ebf7b66d72943a817d7ce6cbe880502a9403823633093f",
    },
    embedded::EmbeddedFile {
        name: "msvcp140.dll",
        bytes: include_bytes!("../assets/ort/windows-x86_64/msvcp140.dll"),
        sha256: "0f885b509a685d2bbfa652fed26b5fb31d88fbdab0a978c641d1c7b8aa460aa9",
    },
    embedded::EmbeddedFile {
        name: "msvcp140_1.dll",
        bytes: include_bytes!("../assets/ort/windows-x86_64/msvcp140_1.dll"),
        sha256: "bfad5aef4c63a669e3c140655cdfdf395b6c979b400a447bd5dcb65ed8826c3d",
    },
];

#[cfg(all(target_os = "windows", feature = "embed-ort", target_arch = "x86_64"))]
const EMBEDDED_RUNTIME_DEPENDENCIES: &[&str] = &[
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "msvcp140_1.dll",
];

#[cfg(all(target_os = "windows", feature = "ort-dynamic"))]
const RUNTIME_DEPENDENCY_NAMES: &[&str] = &[
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "msvcp140_1.dll",
];

static ENVIRONMENT: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();

pub fn shared_environment() -> Result<ort::environment::Environment, String> {
    ENVIRONMENT.get_or_init(init_environment).clone()
}

fn init_environment() -> Result<ort::environment::Environment, String> {
    runtime_builder()?
        .with_name("snapflow")
        .build()
        .map_err(|error| format!("failed to create ONNX Runtime environment: {error}"))
}

#[cfg(all(target_os = "windows", feature = "ort-dynamic"))]
fn runtime_builder() -> Result<ort::environment::EnvironmentBuilder, String> {
    let dll_path = if let Some(override_path) = ort_dylib_path_override()? {
        if let Some(parent) = override_path.parent() {
            preload_runtime_dependencies(parent, RUNTIME_DEPENDENCY_NAMES, false)?;
        }
        override_path
    } else if let Some(adjacent_path) = adjacent_runtime_path() {
        if let Some(parent) = adjacent_path.parent() {
            preload_runtime_dependencies(parent, RUNTIME_DEPENDENCY_NAMES, false)?;
        }
        adjacent_path
    } else {
        fallback_embedded_runtime()?
    };

    load_runtime_from_path(dll_path)
}

#[cfg(all(target_os = "windows", feature = "ort-dynamic"))]
fn adjacent_runtime_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    find_adjacent_runtime(exe_dir)
}

/// 在可执行文件同目录或其 `runtime/` 子目录查找随安装包分发的 `onnxruntime.dll`。
#[cfg(any(test, all(target_os = "windows", feature = "ort-dynamic")))]
fn find_adjacent_runtime(exe_dir: &Path) -> Option<PathBuf> {
    [
        exe_dir.join("onnxruntime.dll"),
        exe_dir.join("runtime").join("onnxruntime.dll"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

#[cfg(all(
    target_os = "windows",
    feature = "ort-dynamic",
    feature = "embed-ort",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
fn fallback_embedded_runtime() -> Result<PathBuf, String> {
    let local_app_data = std::env::var_os("LOCALAPPDATA");
    let runtime_root = embedded::cache_root(local_app_data.as_deref())?;
    let runtime_dir = embedded::ensure_files(
        EMBEDDED_RUNTIME_FILES,
        EMBEDDED_RUNTIME_BUNDLE_SHA256,
        &runtime_root,
    )?;
    preload_runtime_dependencies(&runtime_dir, EMBEDDED_RUNTIME_DEPENDENCIES, true)?;
    Ok(runtime_dir.join("onnxruntime.dll"))
}

#[cfg(all(
    target_os = "windows",
    feature = "ort-dynamic",
    not(all(
        feature = "embed-ort",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))
))]
fn fallback_embedded_runtime() -> Result<PathBuf, String> {
    #[cfg(not(feature = "embed-ort"))]
    let message = "ONNX Runtime not found alongside executable; place onnxruntime.dll in the application directory or set ORT_DYLIB_PATH";
    #[cfg(feature = "embed-ort")]
    let message = "ONNX Runtime is not bundled for this Windows architecture; place onnxruntime.dll alongside the executable or set ORT_DYLIB_PATH";
    Err(message.to_string())
}

#[cfg(all(target_os = "windows", feature = "ort-dynamic"))]
fn load_runtime_from_path(
    dll_path: PathBuf,
) -> Result<ort::environment::EnvironmentBuilder, String> {
    ort::init_from(&dll_path).map_err(|error| {
        format!(
            "failed to load ONNX Runtime from {}: {error}",
            dll_path.display()
        )
    })
}

#[cfg(all(target_os = "windows", feature = "ort-dynamic"))]
fn ort_dylib_path_override() -> Result<Option<PathBuf>, String> {
    match std::env::var_os("ORT_DYLIB_PATH").filter(|value| !value.is_empty()) {
        Some(value) => resolve_dylib_path(PathBuf::from(value)).map(Some),
        None => Ok(None),
    }
}

/// 按 `ort` 的规则把相对 `ORT_DYLIB_PATH` 解析为绝对路径：先尝试可执行文件所在目录，
/// 否则按当前工作目录解析。预加载 VC++ 运行时与 `ort::init_from` 必须使用同一路径。
#[cfg(all(target_os = "windows", feature = "ort-dynamic"))]
fn resolve_dylib_path(path: PathBuf) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Ok(path);
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let cwd = std::env::current_dir().map_err(|error| {
        format!(
            "failed to resolve relative ORT_DYLIB_PATH {}: {error}",
            path.display()
        )
    })?;
    Ok(resolve_relative_dylib_path(&path, exe_dir.as_deref(), &cwd))
}

#[cfg(all(target_os = "windows", feature = "ort-dynamic"))]
fn resolve_relative_dylib_path(path: &Path, exe_dir: Option<&Path>, cwd: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    if let Some(exe_dir) = exe_dir {
        let candidate = exe_dir.join(path);
        if candidate.exists() {
            return candidate;
        }
    }
    cwd.join(path)
}

#[cfg(test)]
mod path_tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "snapflow-runtime-path-{name}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn finds_adjacent_runtime_in_exe_dir_then_runtime_subdir() {
        let root = temp_root("adjacent");
        let runtime_sub = root.join("runtime");
        fs::create_dir_all(&runtime_sub).expect("create runtime subdir");

        assert_eq!(find_adjacent_runtime(&root), None);

        let sub_dll = runtime_sub.join("onnxruntime.dll");
        fs::write(&sub_dll, b"sub").expect("write subdir dll");
        assert_eq!(find_adjacent_runtime(&root), Some(sub_dll));

        let direct_dll = root.join("onnxruntime.dll");
        fs::write(&direct_dll, b"direct").expect("write direct dll");
        assert_eq!(find_adjacent_runtime(&root), Some(direct_dll));

        fs::remove_dir_all(root).expect("clean temp dir");
    }

    #[cfg(all(target_os = "windows", feature = "ort-dynamic"))]
    #[test]
    fn resolves_relative_dylib_path_against_exe_dir_then_cwd() {
        let root = temp_root("resolve");
        let exe_dir = root.join("bin");
        let cwd = root.join("work");
        let found_dir = exe_dir.join("ort");
        fs::create_dir_all(&found_dir).expect("create exe dir");
        fs::create_dir_all(&cwd).expect("create cwd dir");
        fs::write(found_dir.join("onnxruntime.dll"), b"dll").expect("write fixture dll");

        let relative = PathBuf::from("ort").join("onnxruntime.dll");
        assert_eq!(
            resolve_relative_dylib_path(&relative, Some(&exe_dir), &cwd),
            found_dir.join("onnxruntime.dll")
        );

        let missing = PathBuf::from("missing").join("onnxruntime.dll");
        assert_eq!(
            resolve_relative_dylib_path(&missing, Some(&exe_dir), &cwd),
            cwd.join("missing").join("onnxruntime.dll")
        );

        let absolute = root.join("abs").join("onnxruntime.dll");
        assert_eq!(
            resolve_relative_dylib_path(&absolute, Some(&exe_dir), &cwd),
            absolute
        );

        fs::remove_dir_all(root).expect("clean temp dir");
    }
}

#[cfg(all(target_os = "windows", feature = "ort-dynamic"))]
fn preload_runtime_dependencies(
    runtime_dir: &Path,
    names: &[&str],
    required: bool,
) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };

    // libloading 用 LoadLibraryExW(..., 0) 加载 onnxruntime.dll，默认不会搜索该 DLL
    // 所在目录中的依赖。先把同目录的 VC++ 运行时载入进程，后续导入即可按模块名复用。
    for name in names {
        let path = runtime_dir.join(name);
        if !path.is_file() {
            if required {
                return Err(format!(
                    "bundled ONNX Runtime dependency is missing: {}",
                    path.display()
                ));
            }
            continue;
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let module = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return Err(format!(
                "failed to preload ONNX Runtime dependency {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

#[cfg(not(all(target_os = "windows", feature = "ort-dynamic")))]
fn runtime_builder() -> Result<ort::environment::EnvironmentBuilder, String> {
    Ok(ort::environment::init())
}

#[cfg(any(
    test,
    all(
        target_os = "windows",
        feature = "embed-ort",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]
mod embedded {
    use std::ffi::OsStr;
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use sha2::{Digest, Sha256};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    pub(super) struct EmbeddedFile {
        pub(super) name: &'static str,
        pub(super) bytes: &'static [u8],
        pub(super) sha256: &'static str,
    }

    pub(super) fn cache_root(local_app_data: Option<&OsStr>) -> Result<PathBuf, String> {
        let base = local_app_data
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                "cannot determine ONNX Runtime cache directory: LOCALAPPDATA is not set".to_string()
            })?;
        Ok(Path::new(base).join("SnapFlow").join("runtime"))
    }

    pub(super) fn ensure_files(
        files: &[EmbeddedFile],
        bundle_sha256: &str,
        runtime_root: &Path,
    ) -> Result<PathBuf, String> {
        let cache_dir = runtime_root.join(bundle_sha256);

        if files
            .iter()
            .all(|file| file_matches(&cache_dir.join(file.name), file.sha256))
        {
            return Ok(cache_dir);
        }

        fs::create_dir_all(&cache_dir).map_err(|error| {
            format!(
                "failed to create ONNX Runtime cache directory {}: {error}",
                cache_dir.display()
            )
        })?;

        for file in files {
            let target = cache_dir.join(file.name);
            if file_matches(&target, file.sha256) {
                continue;
            }
            let temp_path = write_temp_file(&cache_dir, file.name, file.bytes)?;
            let result = finalize_temp_file(&temp_path, &target, file.sha256);
            if result.is_err() {
                let _ = fs::remove_file(&temp_path);
            }
            result?;
        }

        Ok(cache_dir)
    }

    fn write_temp_file(
        cache_dir: &Path,
        file_name: &str,
        embedded: &[u8],
    ) -> Result<PathBuf, String> {
        for _ in 0..64 {
            let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = cache_dir.join(format!(
                "{file_name}.tmp-{}-{nanos}-{counter}",
                std::process::id()
            ));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    if let Err(error) = file.write_all(embedded).and_then(|()| file.flush()) {
                        drop(file);
                        let _ = fs::remove_file(&path);
                        return Err(format!(
                            "failed to write temporary ONNX Runtime file {}: {error}",
                            path.display()
                        ));
                    }
                    drop(file);
                    return Ok(path);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(format!(
                        "failed to create temporary ONNX Runtime file in {}: {error}",
                        cache_dir.display()
                    ));
                }
            }
        }
        Err(format!(
            "failed to create a unique temporary ONNX Runtime file in {}",
            cache_dir.display()
        ))
    }

    fn finalize_temp_file(temp: &Path, target: &Path, expected: &str) -> Result<(), String> {
        let actual = sha256_file(temp).map_err(|error| {
            format!(
                "failed to verify temporary ONNX Runtime file {}: {error}",
                temp.display()
            )
        })?;
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "embedded ONNX Runtime file hash mismatch: got {actual}, expected {expected}"
            ));
        }

        match fs::rename(temp, target) {
            Ok(()) => Ok(()),
            Err(rename_error) => {
                if file_matches(target, expected) {
                    let _ = fs::remove_file(temp);
                    Ok(())
                } else {
                    Err(format!(
                        "failed to move ONNX Runtime file to {}: {rename_error}",
                        target.display()
                    ))
                }
            }
        }
    }

    fn file_matches(path: &Path, expected: &str) -> bool {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => sha256_file(path)
                .map(|actual| actual.eq_ignore_ascii_case(expected))
                .unwrap_or(false),
            _ => false,
        }
    }

    fn sha256_file(path: &Path) -> io::Result<String> {
        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        Ok(hex_digest(hasher.finalize()))
    }

    #[cfg(test)]
    fn sha256_hex(data: &[u8]) -> String {
        hex_digest(Sha256::digest(data))
    }

    fn hex_digest(bytes: impl AsRef<[u8]>) -> String {
        use std::fmt::Write as _;

        let bytes = bytes.as_ref();
        let mut output = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            let _ = write!(output, "{byte:02x}");
        }
        output
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::Arc;
        use std::thread;

        #[cfg(all(
            target_os = "windows",
            feature = "embed-ort",
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        use crate::runtime::{EMBEDDED_RUNTIME_BUNDLE_SHA256, EMBEDDED_RUNTIME_FILES};

        fn temp_root(name: &str) -> PathBuf {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock before epoch")
                .as_nanos();
            std::env::temp_dir().join(format!(
                "snapflow-runtime-{name}-{}-{nanos}",
                std::process::id()
            ))
        }

        fn fake_file(name: &'static str, bytes: &'static [u8]) -> EmbeddedFile {
            let sha256 = Box::leak(sha256_hex(bytes).into_boxed_str());
            EmbeddedFile {
                name,
                bytes,
                sha256,
            }
        }

        #[test]
        fn cache_root_uses_local_app_data() {
            let root =
                cache_root(Some(OsStr::new(r"C:\Users\u\AppData\Local"))).expect("cache root");
            assert_eq!(
                root,
                PathBuf::from(r"C:\Users\u\AppData\Local")
                    .join("SnapFlow")
                    .join("runtime")
            );
            assert!(cache_root(Some(OsStr::new(""))).is_err());
            assert!(cache_root(None).is_err());
        }

        #[test]
        fn extracts_and_reuses_embedded_files() {
            let root = temp_root("extract");
            let runtime_root = root.join("runtime");
            let payload: &'static [u8] = Box::leak(
                b"snapflow-onnxruntime-test-payload"
                    .repeat(128)
                    .into_boxed_slice(),
            );
            let dependency: &'static [u8] = Box::leak(
                b"snapflow-vc-runtime-test-payload"
                    .repeat(64)
                    .into_boxed_slice(),
            );
            let files = [
                fake_file("onnxruntime.dll", payload),
                fake_file("vcruntime140.dll", dependency),
            ];
            let bundle_hash = "bundle-extract";

            let dir = ensure_files(&files, bundle_hash, &runtime_root).expect("extract files");
            assert_eq!(dir, runtime_root.join(bundle_hash));
            for file in &files {
                assert_eq!(
                    fs::read(dir.join(file.name)).expect("read extracted file"),
                    file.bytes
                );
            }

            let reused = ensure_files(&files, bundle_hash, &runtime_root).expect("reuse files");
            assert_eq!(reused, dir);
            assert_eq!(
                fs::read_dir(&dir).expect("list cache dir").count(),
                files.len()
            );

            fs::remove_dir_all(root).expect("clean temp cache");
        }

        #[test]
        fn replaces_corrupted_cached_file() {
            let root = temp_root("corrupt");
            let runtime_root = root.join("runtime");
            let payload: &'static [u8] = Box::leak(
                b"snapflow-onnxruntime-clean-payload"
                    .repeat(64)
                    .into_boxed_slice(),
            );
            let dependency: &'static [u8] = Box::leak(
                b"snapflow-vc-runtime-clean-payload"
                    .repeat(32)
                    .into_boxed_slice(),
            );
            let files = [
                fake_file("onnxruntime.dll", payload),
                fake_file("vcruntime140.dll", dependency),
            ];
            let bundle_hash = "bundle-corrupt";
            let cache_dir = runtime_root.join(bundle_hash);
            fs::create_dir_all(&cache_dir).expect("create cache dir");
            let target = cache_dir.join("onnxruntime.dll");
            fs::write(&target, b"corrupted").expect("write corrupted DLL");

            let dir = ensure_files(&files, bundle_hash, &runtime_root).expect("replace files");
            assert_eq!(dir, cache_dir);
            assert_eq!(fs::read(&target).expect("read replaced DLL"), payload);
            assert_eq!(
                fs::read(cache_dir.join("vcruntime140.dll")).expect("read dependency"),
                dependency
            );
            assert_eq!(
                fs::read_dir(&cache_dir).expect("list cache dir").count(),
                files.len()
            );

            fs::remove_dir_all(root).expect("clean temp cache");
        }

        #[test]
        fn rejects_hash_mismatch_and_cleans_temp_file() {
            let root = temp_root("mismatch");
            let runtime_root = root.join("runtime");
            let payload: &'static [u8] = Box::leak(
                b"snapflow-onnxruntime-wrong-hash"
                    .repeat(32)
                    .into_boxed_slice(),
            );
            let files = [EmbeddedFile {
                name: "onnxruntime.dll",
                bytes: payload,
                sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            }];
            let bundle_hash = "bundle-mismatch";

            let error = ensure_files(&files, bundle_hash, &runtime_root)
                .expect_err("hash mismatch must fail");
            assert!(error.contains("hash mismatch"), "unexpected error: {error}");
            let cache_dir = runtime_root.join(bundle_hash);
            assert!(!cache_dir.join("onnxruntime.dll").exists());
            assert_eq!(fs::read_dir(&cache_dir).expect("list cache dir").count(), 0);

            fs::remove_dir_all(root).expect("clean temp cache");
        }

        #[test]
        fn concurrent_extractions_converge() {
            let root = temp_root("concurrent");
            let runtime_root = Arc::new(root.join("runtime"));
            let payload: &'static [u8] = Box::leak(
                b"snapflow-onnxruntime-concurrent-payload"
                    .repeat(512)
                    .into_boxed_slice(),
            );
            let dependency: &'static [u8] = Box::leak(
                b"snapflow-vc-runtime-concurrent-payload"
                    .repeat(64)
                    .into_boxed_slice(),
            );
            let files: &'static [EmbeddedFile] = Box::leak(
                vec![
                    fake_file("onnxruntime.dll", payload),
                    fake_file("vcruntime140.dll", dependency),
                ]
                .into_boxed_slice(),
            );
            let bundle_hash = "bundle-concurrent";

            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let runtime_root = Arc::clone(&runtime_root);
                    thread::spawn(move || {
                        ensure_files(files, bundle_hash, &runtime_root).expect("extract files")
                    })
                })
                .collect();
            for handle in handles {
                let dir = handle.join().expect("extraction thread panicked");
                assert_eq!(dir, runtime_root.join(bundle_hash));
                assert_eq!(
                    fs::read(dir.join("onnxruntime.dll")).expect("read extracted DLL"),
                    payload
                );
            }
            assert_eq!(
                fs::read_dir(runtime_root.join(bundle_hash))
                    .expect("list cache dir")
                    .count(),
                files.len()
            );

            fs::remove_dir_all(root).expect("clean temp cache");
        }

        #[cfg(all(
            target_os = "windows",
            feature = "embed-ort",
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        fn check_embedded_bundle(expected: &[(&str, usize, &str)]) {
            assert_eq!(EMBEDDED_RUNTIME_FILES.len(), expected.len());
            let mut bundle_hasher = Sha256::new();
            for (file, (name, size, sha256)) in EMBEDDED_RUNTIME_FILES.iter().zip(expected) {
                assert_eq!(file.name, *name);
                assert_eq!(file.bytes.len(), *size);
                assert_eq!(file.sha256, *sha256);
                assert_eq!(sha256_hex(file.bytes), *sha256);
                bundle_hasher.update(file.name.as_bytes());
                bundle_hasher.update([0u8]);
                bundle_hasher.update(file.bytes);
            }
            assert_eq!(
                hex_digest(bundle_hasher.finalize()),
                EMBEDDED_RUNTIME_BUNDLE_SHA256
            );
        }

        #[cfg(all(target_os = "windows", feature = "embed-ort", target_arch = "aarch64"))]
        #[test]
        fn embedded_aarch64_files_match_pinned_hashes() {
            check_embedded_bundle(&[
                (
                    "onnxruntime.dll",
                    17_507_640,
                    "b6da671624bce049c13c34a3b48b7ddfd1b521dbf07d20e83ff9af4441110641",
                ),
                (
                    "vcruntime140.dll",
                    199_200,
                    "d8a8513921544569837e400d37cc71302819967ae6defa932266a7ecb41dbaf9",
                ),
                (
                    "msvcp140.dll",
                    1_372_216,
                    "045faeab0b5710816ae160ea20dae8495ffc11bb51feca15d22aaf7ff3752cb3",
                ),
                (
                    "msvcp140_1.dll",
                    50_744,
                    "af9dd287c5e5d47186fec391099e140bf9e758245d39c78e94f8cb4ffaada1e5",
                ),
            ]);
        }

        #[cfg(all(target_os = "windows", feature = "embed-ort", target_arch = "x86_64"))]
        #[test]
        fn embedded_x86_64_files_match_pinned_hashes() {
            check_embedded_bundle(&[
                (
                    "onnxruntime.dll",
                    17_253_176,
                    "0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c",
                ),
                (
                    "vcruntime140.dll",
                    124_544,
                    "d5e4d9a3e835fa679450145d6a7d94e36573a509317111904d9b3712c30d9066",
                ),
                (
                    "vcruntime140_1.dll",
                    49_792,
                    "1f2d41c4aa5db0bc33ebf7b66d72943a817d7ce6cbe880502a9403823633093f",
                ),
                (
                    "msvcp140.dll",
                    557_728,
                    "0f885b509a685d2bbfa652fed26b5fb31d88fbdab0a978c641d1c7b8aa460aa9",
                ),
                (
                    "msvcp140_1.dll",
                    35_952,
                    "bfad5aef4c63a669e3c140655cdfdf395b6c979b400a447bd5dcb65ed8826c3d",
                ),
            ]);
        }
    }
}
