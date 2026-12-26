/// 冒烟测试：共享环境能从内嵌运行时（Windows ARM64）或预编译运行时完成初始化。
#[test]
fn shared_environment_initializes_runtime() {
    let env = snapflow::runtime::shared_environment().expect("initialize ONNX Runtime");
    drop(env);
}
