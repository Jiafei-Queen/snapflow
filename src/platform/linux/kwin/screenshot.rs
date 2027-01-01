//! `org.kde.KWin.ScreenShot2` 调用与元数据解析。
//!
//! 通过桥线程已建立的会话总线连接发起 `CaptureScreen`，调用方提供管道写端，
//! 并发读取线程由采集层启动。这里只负责参数构造、结果解析与错误分类。

use std::collections::HashMap;
use std::os::fd::OwnedFd;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{Fd, OwnedValue, Value};

use crate::platform::linux::kwin::KWinError;

const KWIN_BUS: &str = "org.kde.KWin";
const SCREENSHOT2_PATH: &str = "/org/kde/KWin/ScreenShot2";
const SCREENSHOT2_IFACE: &str = "org.kde.KWin.ScreenShot2";

/// `CaptureScreen` 返回的原始图像元数据。
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenShot2Metadata {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub screen: Option<String>,
    pub scale: Option<f64>,
}

/// 通过桥连接发起 `CaptureScreen(output_name, options, pipe_fd)`。
pub fn call_capture_screen(
    connection: &Connection,
    output_name: &str,
    pipe_fd: OwnedFd,
) -> Result<ScreenShot2Metadata, KWinError> {
    let proxy =
        Proxy::new(connection, KWIN_BUS, SCREENSHOT2_PATH, SCREENSHOT2_IFACE).map_err(|error| {
            KWinError::unavailable(format!("KWin ScreenShot2 unavailable: {error}"))
        })?;

    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("include-cursor", Value::from(false));
    options.insert("native-resolution", Value::from(true));
    // SnapFlow 自己负责在采集前隐藏并延迟恢复自身窗口；明确关闭 KWin 的调用者隐藏，
    // 避免与自身窗口可见性协调产生竞态（旧版本忽略未知选项）。
    options.insert("hide-caller-windows", Value::from(false));

    let fd = Fd::from(pipe_fd);
    let reply = proxy
        .call_method("CaptureScreen", &(output_name, options, fd))
        .map_err(|error| classify_screenshot_error(error))?;
    let results: HashMap<String, OwnedValue> = reply
        .body()
        .deserialize()
        .map_err(|error| KWinError::failed(format!("invalid ScreenShot2 reply: {error}")))?;
    parse_metadata(results)
}

pub fn parse_metadata(
    results: HashMap<String, OwnedValue>,
) -> Result<ScreenShot2Metadata, KWinError> {
    let image_type = results
        .get("type")
        .ok_or_else(|| KWinError::failed("ScreenShot2 reply missing type"))?;
    let image_type = String::try_from(image_type.clone()).map_err(|error| {
        KWinError::failed(format!("ScreenShot2 reply type is not a string: {error}"))
    })?;
    if image_type != "raw" {
        return Err(KWinError::unsupported(format!(
            "ScreenShot2 returned image type '{image_type}' instead of 'raw'"
        )));
    }

    let width = required_u32(&results, "width")?;
    let height = required_u32(&results, "height")?;
    let stride = required_u32(&results, "stride")?;
    let format = required_u32(&results, "format")?;
    if width == 0 || height == 0 {
        return Err(KWinError::failed(format!(
            "ScreenShot2 returned empty frame {width}x{height}"
        )));
    }

    let screen = results
        .get("screen")
        .and_then(|value| String::try_from(value.clone()).ok());
    let scale = results
        .get("scale")
        .and_then(|value| f64::try_from(value.clone()).ok());
    Ok(ScreenShot2Metadata {
        width,
        height,
        stride,
        format,
        screen,
        scale,
    })
}

fn required_u32(results: &HashMap<String, OwnedValue>, key: &str) -> Result<u32, KWinError> {
    let value = results
        .get(key)
        .ok_or_else(|| KWinError::failed(format!("ScreenShot2 reply missing {key}")))?;
    u32::try_from(value.clone())
        .map_err(|error| KWinError::failed(format!("ScreenShot2 reply {key} is not u32: {error}")))
}

fn classify_screenshot_error(error: zbus::Error) -> KWinError {
    use crate::platform::linux::kwin::{
        is_denied_method_error, is_timeout_io_error, is_timeout_method_name,
        is_unavailable_method_name,
    };

    if is_timeout_io_error(&error) {
        return KWinError::timeout(format!("KWin ScreenShot2 call timed out: {error}"));
    }
    match &error {
        zbus::Error::MethodError(name, detail, _) => {
            let name_text = name.as_str();
            if is_unavailable_method_name(name_text) {
                return KWinError::unavailable(format!(
                    "KWin ScreenShot2 service/object is not available: {error}"
                ));
            }
            if is_denied_method_error(name_text, detail.as_deref()) {
                let detail_text = detail.as_deref().unwrap_or("no details");
                return KWinError::denied(format!(
                    "ScreenShot2 access denied ({name_text}: {detail_text}): desktop entry must \
                     declare X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2 and match \
                     the app identity"
                ));
            }
            if is_timeout_method_name(name_text) {
                return KWinError::timeout(format!("KWin ScreenShot2 call timed out: {error}"));
            }
            KWinError::failed(format!("ScreenShot2 call failed: {error}"))
        }
        zbus::Error::InputOutput(_) | zbus::Error::Connection(_, _) => {
            KWinError::unavailable(format!("session D-Bus connection failed: {error}"))
        }
        _ => {
            if matches!(error, zbus::Error::InterfaceNotFound) {
                KWinError::unavailable(format!("KWin ScreenShot2 interface not available: {error}"))
            } else {
                KWinError::failed(format!("ScreenShot2 call failed: {error}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned_u32(value: u32) -> OwnedValue {
        OwnedValue::try_from(Value::from(value)).unwrap()
    }

    fn base_results() -> HashMap<String, OwnedValue> {
        let mut results = HashMap::new();
        results.insert(
            "type".into(),
            OwnedValue::try_from(Value::from("raw")).unwrap(),
        );
        results.insert("width".into(), owned_u32(3840));
        results.insert("height".into(), owned_u32(2160));
        results.insert("stride".into(), owned_u32(15360));
        results.insert("format".into(), owned_u32(4));
        results.insert(
            "screen".into(),
            OwnedValue::try_from(Value::from("DP-1")).unwrap(),
        );
        results.insert(
            "scale".into(),
            OwnedValue::try_from(Value::from(1.5_f64)).unwrap(),
        );
        results
    }

    #[test]
    fn parses_raw_metadata_and_optional_screen_scale() {
        let metadata = parse_metadata(base_results()).unwrap();
        assert_eq!(
            metadata,
            ScreenShot2Metadata {
                width: 3840,
                height: 2160,
                stride: 15360,
                format: 4,
                screen: Some("DP-1".into()),
                scale: Some(1.5),
            }
        );
    }

    #[test]
    fn rejects_non_raw_type_missing_fields_and_empty_dimensions() {
        let mut results = base_results();
        results.insert(
            "type".into(),
            OwnedValue::try_from(Value::from("png")).unwrap(),
        );
        assert!(matches!(
            parse_metadata(results),
            Err(KWinError::Unsupported(_))
        ));

        let mut missing = base_results();
        missing.remove("stride");
        assert!(matches!(parse_metadata(missing), Err(KWinError::Failed(_))));

        let mut empty = base_results();
        empty.insert("width".into(), owned_u32(0));
        assert!(matches!(parse_metadata(empty), Err(KWinError::Failed(_))));
    }

    #[test]
    fn accepts_metadata_without_optional_screen_and_scale() {
        let mut results = base_results();
        results.remove("screen");
        results.remove("scale");
        let metadata = parse_metadata(results).unwrap();
        assert_eq!(metadata.screen, None);
        assert_eq!(metadata.scale, None);
    }

    #[test]
    fn classifies_timed_out_screenshot_io_as_timeout() {
        let error = zbus::Error::InputOutput(std::sync::Arc::new(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out",
        )));
        assert!(matches!(
            classify_screenshot_error(error),
            KWinError::Timeout(_)
        ));
    }
}
