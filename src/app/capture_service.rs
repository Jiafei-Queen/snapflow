//! 采集服务线程：独占采集后端，按覆盖层宿主声明的格式准备显示缓冲并异步刷新显示器快照。

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::events::{AppEvent, EventSink, PreparedCapture};
use crate::capture::{
    CaptureCapabilities, CaptureError, CaptureTarget, CaptureWorker, CapturedFrame,
};
use crate::platform;
use crate::platform::contract::{
    DisplaySnapshot, OverlayPixelFormat, OverlayPixels, RgbaDisplayFrame,
};

const CAPTURE_WAIT: Duration = Duration::from_secs(10);
const DISPLAY_QUERY_WAIT: Duration = Duration::from_secs(3);

enum Command {
    Capture {
        generation: u64,
        target: CaptureTarget,
    },
    RefreshDisplays,
}

#[derive(Default)]
struct InitialDisplayState {
    completed: bool,
    snapshot: Option<DisplaySnapshot>,
}

pub struct CaptureService {
    capabilities: CaptureCapabilities,
    commands: Option<Sender<Command>>,
    initial_displays: Arc<(Mutex<InitialDisplayState>, Condvar)>,
    thread: Option<thread::JoinHandle<()>>,
    unavailable_reason: Option<String>,
}

impl CaptureService {
    pub fn spawn(
        sink: Arc<EventSink>,
        pixel_format: OverlayPixelFormat,
    ) -> Result<Self, CaptureError> {
        let backend = platform::create_capture_backend()?;
        let worker = CaptureWorker::spawn(backend)?;
        Self::spawn_with_worker(worker, sink, pixel_format)
    }

    /// 采集后端不可用时的降级占位服务：不启动后台线程，显示器首查立即结束，触发采集返回明确错误。
    pub fn unavailable(reason: impl Into<String>) -> Self {
        let initial_displays = Arc::new((
            Mutex::new(InitialDisplayState {
                completed: true,
                snapshot: None,
            }),
            Condvar::new(),
        ));
        Self {
            capabilities: CaptureCapabilities {
                cursor_target: false,
                excludes_own_windows: true,
            },
            commands: None,
            initial_displays,
            thread: None,
            unavailable_reason: Some(reason.into()),
        }
    }

    pub fn unavailable_reason(&self) -> Option<&str> {
        self.unavailable_reason.as_deref()
    }

    fn spawn_with_worker(
        worker: CaptureWorker,
        sink: Arc<EventSink>,
        pixel_format: OverlayPixelFormat,
    ) -> Result<Self, CaptureError> {
        let capabilities = worker.capabilities();
        let (commands, command_rx) = mpsc::channel();
        let initial_displays =
            Arc::new((Mutex::new(InitialDisplayState::default()), Condvar::new()));
        let initial_for_thread = initial_displays.clone();
        let thread = thread::Builder::new()
            .name("snapflow-capture".into())
            .spawn(move || service_loop(worker, pixel_format, command_rx, sink, initial_for_thread))
            .map_err(|error| {
                CaptureError::Unavailable(format!(
                    "failed to start capture service thread: {error}"
                ))
            })?;
        let service = Self {
            capabilities,
            commands: Some(commands),
            initial_displays,
            thread: Some(thread),
            unavailable_reason: None,
        };
        service.refresh_displays();
        Ok(service)
    }

    pub fn capabilities(&self) -> CaptureCapabilities {
        self.capabilities
    }

    pub fn close(&mut self) {
        self.commands.take();
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != thread::current().id()
        {
            let _ = thread.join();
        }
    }

    pub fn trigger(&self, generation: u64, target: CaptureTarget) -> Result<(), CaptureError> {
        if let Some(reason) = &self.unavailable_reason {
            return Err(CaptureError::Unavailable(reason.clone()));
        }
        self.commands
            .as_ref()
            .ok_or_else(|| CaptureError::Unavailable("capture service thread exited".into()))?
            .send(Command::Capture { generation, target })
            .map_err(|_| CaptureError::Unavailable("capture service thread exited".into()))
    }

    /// 异步请求刷新显示器快照，不阻塞调用线程。
    pub fn refresh_displays(&self) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(Command::RefreshDisplays);
        }
    }

    /// 在冷启动尚未收到首份 `DisplaySnapshot` 事件时，短暂等待初始快照查询完成。
    ///
    /// 初始查询与启动阶段其他工作线程并行执行；完成后无论成功或失败均立刻返回。
    pub fn wait_initial_displays(&self, timeout: Duration) -> Option<DisplaySnapshot> {
        let (lock, condvar) = &*self.initial_displays;
        let deadline = Instant::now() + timeout;
        let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
        while !state.completed {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (guard, wait_result) = condvar
                .wait_timeout(state, remaining)
                .unwrap_or_else(|error| error.into_inner());
            state = guard;
            if wait_result.timed_out() {
                break;
            }
        }
        state.snapshot.clone()
    }
}

impl Drop for CaptureService {
    fn drop(&mut self) {
        self.close();
    }
}

fn service_loop(
    mut worker: CaptureWorker,
    pixel_format: OverlayPixelFormat,
    commands: Receiver<Command>,
    sink: Arc<EventSink>,
    initial_displays: Arc<(Mutex<InitialDisplayState>, Condvar)>,
) {
    while let Ok(command) = commands.recv() {
        match command {
            Command::Capture { generation, target } => {
                let outcome = capture_once(&mut worker, target, pixel_format);
                sink.emit(AppEvent::CaptureReady {
                    generation,
                    outcome,
                });
            }
            Command::RefreshDisplays => {
                let snapshot = worker
                    .displays(DISPLAY_QUERY_WAIT)
                    .ok()
                    .map(DisplaySnapshot::new);
                {
                    let (lock, condvar) = &*initial_displays;
                    let mut state = lock.lock().unwrap_or_else(|error| error.into_inner());
                    if let Some(ref snapshot) = snapshot {
                        state.snapshot = Some(snapshot.clone());
                    }
                    if !state.completed {
                        state.completed = true;
                        condvar.notify_all();
                    }
                }
                if let Some(snapshot) = snapshot {
                    sink.emit(AppEvent::DisplaySnapshot(snapshot));
                }
            }
        }
    }
}

fn capture_once(
    worker: &mut CaptureWorker,
    target: CaptureTarget,
    pixel_format: OverlayPixelFormat,
) -> Result<PreparedCapture, CaptureError> {
    let worker_generation = worker.submit(target)?;
    let result = worker.wait_for(worker_generation, CAPTURE_WAIT)?;
    let captured = result.outcome?;
    prepare_capture(captured, pixel_format)
}

fn prepare_capture(
    captured: CapturedFrame,
    pixel_format: OverlayPixelFormat,
) -> Result<PreparedCapture, CaptureError> {
    let swizzle_started = Instant::now();
    let pixels = match pixel_format {
        OverlayPixelFormat::Rgba8 => OverlayPixels::Rgba(Arc::new(
            RgbaDisplayFrame::from_bgra_frame(&captured.frame)?,
        )),
    };
    Ok(PreparedCapture {
        display: captured.display,
        frame: captured.frame,
        pixels,
        capture: captured.timings,
        swizzle: swizzle_started.elapsed(),
        prepared_at: Instant::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{CaptureBackend, DisplayId, DisplayInfo, Frame};

    struct DropTrackingBackend {
        dropped: Arc<std::sync::atomic::AtomicBool>,
    }

    impl CaptureBackend for DropTrackingBackend {
        fn capabilities(&self) -> CaptureCapabilities {
            CaptureCapabilities {
                cursor_target: false,
                excludes_own_windows: false,
            }
        }

        fn resolve_target(&mut self, _target: CaptureTarget) -> Result<DisplayInfo, CaptureError> {
            Err(CaptureError::Unavailable("not used in test".into()))
        }

        fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
            Ok(Vec::new())
        }

        fn capture(&mut self, _display: DisplayId) -> Result<Frame, CaptureError> {
            Err(CaptureError::Unavailable("not used in test".into()))
        }
    }

    impl Drop for DropTrackingBackend {
        fn drop(&mut self) {
            self.dropped
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn close_joins_service_and_worker_threads_before_returning() {
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let backend = DropTrackingBackend {
            dropped: dropped.clone(),
        };
        let worker = CaptureWorker::spawn(Box::new(backend)).unwrap();
        let (event_tx, _event_rx) = mpsc::channel();
        let sink = EventSink::new(
            event_tx,
            crate::app::events::WakeHandle::with_scheduler(|_| {}),
        );
        let mut service =
            CaptureService::spawn_with_worker(worker, sink, OverlayPixelFormat::Rgba8).unwrap();
        service.close();
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
        assert!(matches!(
            service.trigger(1, CaptureTarget::Auto),
            Err(CaptureError::Unavailable(_))
        ));
        service.close();
    }

    #[test]
    fn unavailable_service_returns_immediately_without_blocking() {
        let mut service = CaptureService::unavailable("backend unsupported");
        assert_eq!(service.unavailable_reason(), Some("backend unsupported"));
        let started = Instant::now();
        assert!(service.wait_initial_displays(Duration::from_millis(500)).is_none());
        assert!(started.elapsed() < Duration::from_millis(100));
        match service.trigger(1, CaptureTarget::Auto) {
            Err(CaptureError::Unavailable(reason)) => assert_eq!(reason, "backend unsupported"),
            other => panic!("expected Unavailable, got {other:?}"),
        }
        service.close();
    }
}
