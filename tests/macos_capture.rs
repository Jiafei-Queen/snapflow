#![cfg(target_os = "macos")]

use snapflow::platform;

/// 真实采集测试。默认跳过，避免 cargo test 意外触发 TCC 权限或依赖当前桌面内容。
#[test]
fn macos_capture_when_configured() {
    if std::env::var_os("SNAPFLOW_CAPTURE_TEST").is_none() {
        eprintln!("跳过 macOS 采集测试：未设置 SNAPFLOW_CAPTURE_TEST");
        return;
    }
    if !platform::preflight_screen_capture().is_granted() {
        eprintln!("跳过 macOS 采集测试：当前进程未获得屏幕录制权限");
        return;
    }

    let mut backend = platform::create_capture_backend().expect("创建 macOS 采集后端失败");
    let displays = backend.displays().expect("枚举显示器失败");
    assert!(!displays.is_empty(), "没有可用显示器");
    let display = displays
        .iter()
        .find(|display| display.primary)
        .unwrap_or(&displays[0]);

    let frame = backend.capture(display.id).expect("采集失败");
    assert_eq!(frame.display, display.id);
    assert_eq!((frame.width, frame.height), display.pixel_size);
    assert!(frame.stride >= frame.width as usize * 4);
    frame.validate().expect("帧数据不自洽");
    let _ = frame.view(snapflow::capture::PixelRect::new(
        0,
        0,
        frame.width,
        frame.height,
    ));
}
