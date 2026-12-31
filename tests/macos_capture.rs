#![cfg(target_os = "macos")]

use snapflow::platform;

/// 真实采集测试。默认跳过，避免 cargo test 意外触发 TCC 权限或依赖当前桌面内容。
#[test]
fn macos_capture_when_configured() {
    if std::env::var_os("SNAPFLOW_CAPTURE_TEST").is_none() {
        eprintln!("Skipping macOS capture test: SNAPFLOW_CAPTURE_TEST is not set");
        return;
    }
    if !platform::preflight_screen_capture().is_granted() {
        eprintln!(
            "Skipping macOS capture test: the current process does not have Screen Recording permission"
        );
        return;
    }

    let mut backend =
        platform::create_capture_backend().expect("failed to create macOS capture backend");
    let displays = backend.displays().expect("failed to enumerate displays");
    assert!(!displays.is_empty(), "no displays available");
    let display = displays
        .iter()
        .find(|display| display.primary)
        .unwrap_or(&displays[0]);

    let frame = backend.capture(display.id).expect("capture failed");
    assert_eq!(frame.display, display.id);
    assert_eq!(Some((frame.width, frame.height)), display.pixel_size);
    assert!(frame.stride >= frame.width as usize * 4);
    frame.validate().expect("frame data is inconsistent");
    let _ = frame.view(snapflow::capture::PixelRect::new(
        0,
        0,
        frame.width,
        frame.height,
    ));
}
