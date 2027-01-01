/// 冒烟测试：共享环境能从内嵌运行时、相邻 DLL 或预编译运行时完成初始化。
#[test]
fn shared_environment_initializes_runtime() {
    #[cfg(all(target_os = "windows", not(feature = "embed-ort")))]
    {
        let has_override = std::env::var_os("ORT_DYLIB_PATH").is_some_and(|v| !v.is_empty());
        let has_adjacent = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()))
            .is_some_and(|dir| {
                dir.join("onnxruntime.dll").is_file()
                    || dir.join("runtime").join("onnxruntime.dll").is_file()
            });
        if !has_override && !has_adjacent {
            eprintln!(
                "Skipping runtime smoke test: embed-ort is disabled on Windows and ORT_DYLIB_PATH is not set"
            );
            return;
        }
    }

    let env = snapflow::runtime::shared_environment().expect("initialize ONNX Runtime");
    drop(env);
}
