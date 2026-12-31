//! Linux 平台诊断日志辅助（受 `SNAPFLOW_DIAG=1` 控制）。
//!
//! 禁止在任何诊断日志中输出截图像素、OCR 文本、剪贴板内容或完整 D-Bus 参数；
//! 所有失败路径均带后端名称前缀，便于定位拒绝或失败来源。

use std::time::Duration;

pub fn enabled() -> bool {
    std::env::var_os("SNAPFLOW_DIAG").is_some()
}

pub fn log_info(backend: &str, message: &str) {
    if enabled() {
        eprintln!("[diag][linux:{backend}] {message}");
    }
}

pub fn log_call(backend: &str, operation: &str, elapsed: Duration, outcome: &str) {
    if enabled() {
        eprintln!(
            "[diag][linux:{backend}] {operation}: {:.1}ms ({outcome})",
            elapsed.as_secs_f64() * 1000.0
        );
    }
}

pub fn log_error(backend: &str, message: &str) {
    eprintln!("[linux:{backend}] {message}");
}
