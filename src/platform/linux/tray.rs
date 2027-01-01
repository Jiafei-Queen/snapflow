//! Linux 系统托盘：基于 StatusNotifierItem（SNI / `ksni`）纯 D-Bus 协议实现。
//!
//! 不引入 GTK/libappindicator，不注册传统 XEmbed 托盘；SNI 宿主缺失时返回
//! `TrayError::Unavailable`，应用继续运行且可通过 CLI 打开控制台。

use std::sync::{Arc, LazyLock, Mutex};

use ksni::blocking::TrayMethods;

use crate::platform::contract::TrayAction;
use crate::platform::linux::diag;
use crate::platform::tray::TrayError;

const TOOLTIP_ACTIVE: &str = "SnapFlow — 监听中";
const TOOLTIP_PAUSED: &str = "SnapFlow — 已暂停";

const SYMBOLIC_16: &[u8] = include_bytes!("../../../assets/icons/tray/linux/symbolic/16.png");
const SYMBOLIC_22: &[u8] = include_bytes!("../../../assets/icons/tray/linux/symbolic/22.png");
const SYMBOLIC_24: &[u8] = include_bytes!("../../../assets/icons/tray/linux/symbolic/24.png");
const SYMBOLIC_32: &[u8] = include_bytes!("../../../assets/icons/tray/linux/symbolic/32.png");
const SYMBOLIC_48: &[u8] = include_bytes!("../../../assets/icons/tray/linux/symbolic/48.png");

static TRAY_PIXMAPS: LazyLock<Vec<ksni::Icon>> = LazyLock::new(|| {
    [
        SYMBOLIC_16,
        SYMBOLIC_22,
        SYMBOLIC_24,
        SYMBOLIC_32,
        SYMBOLIC_48,
    ]
    .into_iter()
    .filter_map(|bytes| decode_png_to_argb32(bytes).ok())
    .collect()
});

/// 保证同一进程最多只有一个活跃 SNI 托盘对象；重建或重复安装前先清理旧对象。
static ACTIVE_TRAY: LazyLock<Mutex<Option<ksni::blocking::Handle<SnapFlowSniTray>>>> =
    LazyLock::new(|| Mutex::new(None));

fn decode_png_to_argb32(bytes: &[u8]) -> Result<ksni::Icon, String> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|error| format!("decode tray png failed: {error}"))?;
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    let mut data = rgba.into_raw();
    for pixel in data.as_chunks_mut::<4>().0 {
        // RGBA -> ARGB（网络字节序）
        pixel.rotate_right(1);
    }
    Ok(ksni::Icon {
        width: width as i32,
        height: height as i32,
        data,
    })
}

fn pause_menu_label(paused: bool) -> &'static str {
    if paused {
        "恢复热键"
    } else {
        "暂停热键"
    }
}

fn tooltip_for_paused(paused: bool) -> &'static str {
    if paused {
        TOOLTIP_PAUSED
    } else {
        TOOLTIP_ACTIVE
    }
}

struct SnapFlowSniTray {
    paused: bool,
    tooltip: String,
    on_action: Arc<dyn Fn(TrayAction) + Send + Sync + 'static>,
}

impl std::fmt::Debug for SnapFlowSniTray {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnapFlowSniTray")
            .field("paused", &self.paused)
            .field("tooltip", &self.tooltip)
            .finish()
    }
}

impl ksni::Tray for SnapFlowSniTray {
    fn id(&self) -> String {
        "snapflow".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::ApplicationStatus
    }

    fn title(&self) -> String {
        "SnapFlow".into()
    }

    fn icon_name(&self) -> String {
        // 使用内嵌多尺寸 symbolic 像素图，开发态与打包态均可稳定显示。
        String::new()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        TRAY_PIXMAPS.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "SnapFlow".into(),
            description: self.tooltip.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        (self.on_action)(TrayAction::OpenConsole);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{MenuItem, StandardItem};

        vec![
            StandardItem {
                label: "打开控制台".into(),
                activate: Box::new(|this: &mut Self| (this.on_action)(TrayAction::OpenConsole)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "OCR 到剪贴板".into(),
                activate: Box::new(|this: &mut Self| {
                    (this.on_action)(TrayAction::CaptureClipboard)
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "OCR 到翻译窗口".into(),
                activate: Box::new(|this: &mut Self| {
                    (this.on_action)(TrayAction::CaptureTranslate)
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: pause_menu_label(self.paused).into(),
                activate: Box::new(|this: &mut Self| (this.on_action)(TrayAction::TogglePause)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "退出 SnapFlow".into(),
                activate: Box::new(|this: &mut Self| (this.on_action)(TrayAction::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub struct LinuxSniTray {
    handle: Option<ksni::blocking::Handle<SnapFlowSniTray>>,
}

impl LinuxSniTray {
    pub fn install(on_action: impl Fn(TrayAction) + Send + 'static) -> Result<Self, TrayError> {
        // 先清理同进程残留的旧托盘实例，确保同时只有一个活跃托盘图标。
        shutdown_active_tray();

        // ksni 的回调只需要 Fn + Send + Sync，用 Mutex 包装允许 Fn + Send。
        let callback = Arc::new(Mutex::new(on_action));
        let tray = SnapFlowSniTray {
            paused: false,
            tooltip: TOOLTIP_ACTIVE.to_string(),
            on_action: Arc::new(move |action| {
                if let Ok(guard) = callback.lock() {
                    guard(action);
                }
            }),
        };

        let handle = tray.spawn().map_err(classify_ksni_error)?;
        if let Ok(mut slot) = ACTIVE_TRAY.lock() {
            *slot = Some(handle.clone());
        }
        diag::log_info("sni", "StatusNotifierItem tray registered");
        Ok(Self {
            handle: Some(handle),
        })
    }

    pub fn set_paused(&self, paused: bool) {
        if let Some(handle) = &self.handle {
            let _ = handle.update(|tray| {
                tray.paused = paused;
                tray.tooltip = tooltip_for_paused(paused).to_string();
            });
        }
    }

    pub fn set_tooltip(&self, text: &str) {
        if let Some(handle) = &self.handle {
            let owned = text.to_string();
            let _ = handle.update(|tray| {
                tray.tooltip = owned;
            });
        }
    }
}

impl Drop for LinuxSniTray {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.shutdown().wait();
        }
        if let Ok(mut slot) = ACTIVE_TRAY.lock()
            && slot.as_ref().is_some_and(|active| active.is_closed())
        {
            *slot = None;
        }
    }
}

fn shutdown_active_tray() {
    if let Ok(mut slot) = ACTIVE_TRAY.lock()
        && let Some(previous) = slot.take()
    {
        previous.shutdown().wait();
    }
}

fn classify_ksni_error(error: ksni::Error) -> TrayError {
    let message = error.to_string();
    diag::log_error("sni", &format!("SNI tray install failed: {message}"));
    match error {
        ksni::Error::WontShow => {
            TrayError::Unavailable("no StatusNotifierHost registered in current desktop".into())
        }
        ksni::Error::Watcher(_) => {
            TrayError::Unavailable(format!("StatusNotifierWatcher unavailable: {message}"))
        }
        ksni::Error::Dbus(_) => {
            TrayError::Unavailable(format!("D-Bus session unavailable for SNI tray: {message}"))
        }
        _ => TrayError::Native(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray;

    #[test]
    fn embedded_linux_symbolic_tray_icons_decode_to_valid_argb32() {
        assert_eq!(TRAY_PIXMAPS.len(), 5);
        for (icon, expected) in TRAY_PIXMAPS.iter().zip([16, 22, 24, 32, 48]) {
            assert_eq!(icon.width, expected);
            assert_eq!(icon.height, expected);
            assert_eq!(icon.data.len(), (expected * expected * 4) as usize);
        }
    }

    #[test]
    fn sni_tray_menu_contains_all_required_actions_and_updates_pause_label() {
        let mut tray = SnapFlowSniTray {
            paused: false,
            tooltip: TOOLTIP_ACTIVE.into(),
            on_action: Arc::new(|_| {}),
        };
        assert_eq!(tray.id(), "snapflow");
        assert_eq!(tray.menu().len(), 8); // 5 items + 3 separators
        assert_eq!(pause_menu_label(false), "暂停热键");
        assert_eq!(pause_menu_label(true), "恢复热键");

        tray.paused = true;
        assert_eq!(tooltip_for_paused(tray.paused), TOOLTIP_PAUSED);
    }

    #[test]
    fn ksni_missing_host_maps_to_unavailable() {
        assert!(matches!(
            classify_ksni_error(ksni::Error::WontShow),
            TrayError::Unavailable(_)
        ));
    }
}
