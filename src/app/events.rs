//! 工作线程与主线程之间的事件通道。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::capture::{CaptureError, CaptureTimings, DisplayInfo, Frame};
use crate::console::ModelDownloadInfo;
use crate::model::ModelRuntimeState;
use crate::pipeline::OcrReady;
use crate::platform::contract::{
    CapturedHotkey, DisplaySnapshot, HotkeyEvent, OverlayEvent, OverlayPixels, TrayAction,
    WindowRole,
};
use crate::platform::instance::InstanceCommand;
use crate::translate::TranslateReady;

use super::model_inspector::ModelInspectionResult;

pub struct PreparedCapture {
    pub display: DisplayInfo,
    pub frame: Arc<Frame>,
    pub pixels: OverlayPixels,
    pub capture: CaptureTimings,
    pub swizzle: Duration,
    pub prepared_at: Instant,
}

pub enum AppEvent {
    CaptureReady {
        generation: u64,
        outcome: Result<PreparedCapture, CaptureError>,
    },
    HiddenWindowsSettled {
        generation: u64,
    },
    OcrReady(OcrReady),
    TranslateReady(TranslateReady),
    Overlay(OverlayEvent),
    DisplaySnapshot(DisplaySnapshot),
    WindowPresented(WindowRole),
    DismissStatus {
        token: u64,
    },
    Hotkey(HotkeyEvent),
    Instance(InstanceCommand),
    Tray(TrayAction),
    DismissToast {
        token: u64,
    },
    CapturedHotkey(CapturedHotkey),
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
    ModelsInspected(ModelInspectionResult),
    OcrRuntimeState(ModelRuntimeState),
    TranslateRuntimeState(ModelRuntimeState),
}

thread_local! {
    static MAIN_DRAIN_HANDLER: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

/// 独立于任何 Slint 窗口组件生命周期的主线程唤醒句柄。
///
/// 后台线程调用 `wake()` 时会把“排空事件队列”投递回主线程事件循环；
/// 多次并发唤醒会合并为一次调度，并在排空前解除挂起标志避免丢失事件。
#[derive(Clone)]
pub struct WakeHandle {
    scheduled: Arc<AtomicBool>,
    schedule: Arc<dyn Fn(Arc<AtomicBool>) + Send + Sync + 'static>,
}

impl WakeHandle {
    /// 创建绑定到 Slint 全局事件循环的唤醒句柄，不依赖任何窗口是否创建或可见。
    pub fn slint_event_loop() -> Self {
        Self::with_scheduler(|scheduled| {
            let flag = scheduled.clone();
            let result = slint::invoke_from_event_loop(move || {
                flag.store(false, Ordering::SeqCst);
                run_main_drain_handler();
            });
            if result.is_err() {
                scheduled.store(false, Ordering::SeqCst);
            }
        })
    }

    pub fn with_scheduler(schedule: impl Fn(Arc<AtomicBool>) + Send + Sync + 'static) -> Self {
        Self {
            scheduled: Arc::new(AtomicBool::new(false)),
            schedule: Arc::new(schedule),
        }
    }

    pub fn wake(&self) {
        if !self.scheduled.swap(true, Ordering::SeqCst) {
            (self.schedule)(self.scheduled.clone());
        }
    }

    /// 事件循环真正开始运行后再排空一次，避免启动早期投递的唤醒在循环启动前
    /// 被合并后遗漏，导致 `scheduled` 长期保持为真、后续事件永远不再调度。
    pub fn reschedule(&self) {
        self.scheduled.store(false, Ordering::SeqCst);
        self.wake();
    }

    /// 绑定当前主线程的事件排空回调；绑定完成后无条件触发一次排空，
    /// 避免更早投递的唤醒闭包在回调注册前已清空 `scheduled` 导致早期事件滞留。
    pub fn register_main_handler(&self, handler: impl Fn() + 'static) -> WakeGuard {
        MAIN_DRAIN_HANDLER.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(handler));
        });
        self.scheduled.store(false, Ordering::SeqCst);
        run_main_drain_handler();
        WakeGuard { _private: () }
    }
}

pub struct WakeGuard {
    _private: (),
}

impl Drop for WakeGuard {
    fn drop(&mut self) {
        MAIN_DRAIN_HANDLER.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

fn run_main_drain_handler() {
    let handler = MAIN_DRAIN_HANDLER.with(|slot| slot.borrow().clone());
    if let Some(handler) = handler {
        handler();
    }
}

pub struct EventSink {
    sender: Sender<AppEvent>,
    wake: WakeHandle,
}

impl EventSink {
    pub fn new(sender: Sender<AppEvent>, wake: WakeHandle) -> Arc<Self> {
        Arc::new(Self { sender, wake })
    }

    pub fn emit(&self, event: AppEvent) {
        if self.sender.send(event).is_ok() {
            self.wake.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn wake_handle_coalesces_until_scheduled_task_runs_and_rearms() {
        let queue: Arc<Mutex<Vec<Arc<AtomicBool>>>> = Arc::new(Mutex::new(Vec::new()));
        let queue_for_sched = queue.clone();
        let wake = WakeHandle::with_scheduler(move |flag| {
            queue_for_sched.lock().unwrap().push(flag);
        });

        let drained = Arc::new(AtomicUsize::new(0));
        let drained_for_handler = drained.clone();
        let _guard = wake.register_main_handler(move || {
            drained_for_handler.fetch_add(1, Ordering::SeqCst);
        });
        // 注册完成后会主动排空一次。
        assert_eq!(drained.load(Ordering::SeqCst), 1);

        // 连续多次 wake 合并为一次投递。
        wake.wake();
        wake.wake();
        wake.wake();
        assert_eq!(queue.lock().unwrap().len(), 1);

        // 模拟事件循环消费并先清除标志再排空，之后的新 wake 能重新投递。
        let flag = queue.lock().unwrap().pop().unwrap();
        flag.store(false, Ordering::SeqCst);
        run_main_drain_handler();
        assert_eq!(drained.load(Ordering::SeqCst), 2);

        wake.wake();
        assert_eq!(queue.lock().unwrap().len(), 1);
    }

    #[test]
    fn reschedule_rearms_wake_after_event_loop_start() {
        let queue: Arc<Mutex<Vec<Arc<AtomicBool>>>> = Arc::new(Mutex::new(Vec::new()));
        let queue_for_sched = queue.clone();
        let wake = WakeHandle::with_scheduler(move |flag| {
            queue_for_sched.lock().unwrap().push(flag);
        });
        let drained = Arc::new(AtomicUsize::new(0));
        let drained_for_handler = drained.clone();
        let _guard = wake.register_main_handler(move || {
            drained_for_handler.fetch_add(1, Ordering::SeqCst);
        });

        // 启动早期的一次调度可能没有实际唤醒事件循环，scheduled 仍为 true。
        wake.wake();
        assert_eq!(queue.lock().unwrap().len(), 1);
        wake.reschedule();
        assert_eq!(queue.lock().unwrap().len(), 2);

        let flag = queue.lock().unwrap().pop().unwrap();
        flag.store(false, Ordering::SeqCst);
        run_main_drain_handler();
        assert_eq!(drained.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn wake_handle_drains_pending_events_registered_before_handler() {
        let wake = WakeHandle::with_scheduler(|_flag| {});
        wake.wake();

        let drained = Arc::new(AtomicUsize::new(0));
        let drained_for_handler = drained.clone();
        let _guard = wake.register_main_handler(move || {
            drained_for_handler.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(drained.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn wake_handle_drains_events_when_prior_wake_ran_before_registration() {
        // 模拟早期 wake 的调度闭包在 register_main_handler 之前已执行并清空 scheduled。
        let wake = WakeHandle::with_scheduler(|flag| {
            flag.store(false, Ordering::SeqCst);
            run_main_drain_handler();
        });
        wake.wake();

        let drained = Arc::new(AtomicUsize::new(0));
        let drained_for_handler = drained.clone();
        let _guard = wake.register_main_handler(move || {
            drained_for_handler.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(drained.load(Ordering::SeqCst), 1);
    }
}
