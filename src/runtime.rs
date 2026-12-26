//! 进程内共享的 ONNX Runtime 环境。
//!
//! ort 要求每个进程只能创建一个 `Environment`；OCR 与翻译线程都通过这里取用，
//! 避免各自调用 `ort::environment::init()` 触发 “only one environment is allowed per process”。

use std::sync::OnceLock;

static ENVIRONMENT: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();

pub fn shared_environment() -> Result<ort::environment::Environment, String> {
    ENVIRONMENT
        .get_or_init(|| {
            ort::environment::init()
                .with_name("snapflow")
                .build()
                .map_err(|error| error.to_string())
        })
        .clone()
}
