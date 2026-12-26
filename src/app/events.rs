//! 工作线程与主线程之间的事件通道。

use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::capture::{CaptureError, CaptureTimings, DisplayInfo, Frame};
use crate::console::ModelDownloadInfo;
use crate::hotkey::HotkeyAction;
use crate::pipeline::OcrReady;
use crate::platform::hotkey_capture::CapturedKey;
use crate::platform::instance::InstanceCommand;
use crate::platform::tray::TrayAction;
use crate::translate::TranslateReady;

pub struct PreparedCapture {
    pub display: DisplayInfo,
    pub frame: Arc<Frame>,
    pub rgba: SharedPixelBuffer<Rgba8Pixel>,
    pub capture: CaptureTimings,
    pub swizzle: Duration,
    pub prepared_at: Instant,
}

pub enum AppEvent {
    CaptureReady {
        generation: u64,
        outcome: Result<PreparedCapture, CaptureError>,
    },
    OcrReady(OcrReady),
    TranslateReady(TranslateReady),
    FocusLost {
        generation: u64,
    },
    OverlayPresented {
        generation: u64,
    },
    DismissStatus {
        token: u64,
    },
    Hotkey {
        action: HotkeyAction,
    },
    Instance(InstanceCommand),
    Tray(TrayAction),
    DismissToast {
        token: u64,
    },
    CapturedKey(CapturedKey),
    ModelDownloadProgress {
        tier: String,
        info: ModelDownloadInfo,
    },
    ModelDownloadFinished {
        tier: String,
        outcome: Result<std::path::PathBuf, String>,
    },
    TranslateModelDownloadProgress {
        pair: String,
        info: ModelDownloadInfo,
    },
    TranslateModelDownloadFinished {
        pair: String,
        outcome: Result<std::path::PathBuf, String>,
    },
}

pub struct EventSink {
    sender: Sender<AppEvent>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl EventSink {
    pub fn new(sender: Sender<AppEvent>, wake: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            sender,
            wake: Box::new(wake),
        })
    }

    pub fn emit(&self, event: AppEvent) {
        if self.sender.send(event).is_ok() {
            (self.wake)();
        }
    }
}
