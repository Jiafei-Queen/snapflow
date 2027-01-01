//! 采集工作线程：请求代号、后端独占与结果回传。

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use super::{
    CaptureBackend, CaptureCapabilities, CaptureError, CaptureTarget, DisplayId, DisplayInfo, Frame,
};

/// 单次请求的耗时拆分，用于诊断与性能基线。
#[derive(Clone, Copy, Debug, Default)]
pub struct CaptureTimings {
    pub display_lookup: Duration,
    pub capture: Duration,
    pub total: Duration,
}

#[derive(Debug)]
pub struct CapturedFrame {
    pub display: DisplayInfo,
    pub frame: Arc<Frame>,
    pub timings: CaptureTimings,
}

#[derive(Debug)]
pub struct CaptureResult {
    pub generation: u64,
    pub outcome: Result<CapturedFrame, CaptureError>,
}

enum WorkerRequest {
    Capture {
        generation: u64,
        target: CaptureTarget,
    },
    Displays {
        reply: Sender<Result<Vec<DisplayInfo>, CaptureError>>,
    },
}

pub struct CaptureWorker {
    capabilities: CaptureCapabilities,
    requests: Option<Sender<WorkerRequest>>,
    results: Receiver<CaptureResult>,
    next_generation: u64,
    thread: Option<thread::JoinHandle<()>>,
}

impl CaptureWorker {
    pub fn spawn(backend: Box<dyn CaptureBackend>) -> Result<Self, CaptureError> {
        let capabilities = backend.capabilities();
        let (request_tx, request_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("snapflow-capture".into())
            .spawn(move || worker_loop(backend, request_rx, result_tx))
            .map_err(|error| {
                CaptureError::Unavailable(format!("failed to start capture thread: {error}"))
            })?;
        Ok(Self {
            capabilities,
            requests: Some(request_tx),
            results: result_rx,
            next_generation: 1,
            thread: Some(thread),
        })
    }

    pub fn capabilities(&self) -> CaptureCapabilities {
        self.capabilities
    }

    pub fn close(&mut self) {
        self.requests.take();
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != thread::current().id()
        {
            let _ = thread.join();
        }
    }

    fn request_sender(&self) -> Result<&Sender<WorkerRequest>, CaptureError> {
        self.requests
            .as_ref()
            .ok_or_else(|| CaptureError::Unavailable("capture thread exited".into()))
    }

    pub fn submit(&mut self, target: CaptureTarget) -> Result<u64, CaptureError> {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        self.request_sender()?
            .send(WorkerRequest::Capture { generation, target })
            .map_err(|_| CaptureError::Unavailable("capture thread exited".into()))?;
        Ok(generation)
    }

    pub fn displays(&self, timeout: Duration) -> Result<Vec<DisplayInfo>, CaptureError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.request_sender()?
            .send(WorkerRequest::Displays { reply: reply_tx })
            .map_err(|_| CaptureError::Unavailable("capture thread exited".into()))?;
        match reply_rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(CaptureError::CaptureTimeout {
                stage: "waiting for display list",
            }),
            Err(RecvTimeoutError::Disconnected) => {
                Err(CaptureError::Unavailable("capture thread exited".into()))
            }
        }
    }

    pub fn submit_auto(&mut self) -> Result<u64, CaptureError> {
        self.submit(CaptureTarget::Auto)
    }

    pub fn submit_display(&mut self, display: DisplayId) -> Result<u64, CaptureError> {
        self.submit(CaptureTarget::Display(display))
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<CaptureResult, CaptureError> {
        match self.results.recv_timeout(timeout) {
            Ok(result) => Ok(result),
            Err(RecvTimeoutError::Timeout) => Err(CaptureError::CaptureTimeout {
                stage: "waiting for capture result",
            }),
            Err(RecvTimeoutError::Disconnected) => {
                Err(CaptureError::Unavailable("capture thread exited".into()))
            }
        }
    }

    /// 等待指定代号；更早代号的结果直接丢弃。
    pub fn wait_for(
        &self,
        generation: u64,
        timeout: Duration,
    ) -> Result<CaptureResult, CaptureError> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(CaptureError::CaptureTimeout {
                    stage: "waiting for capture result",
                });
            }
            let result = self.recv_timeout(remaining)?;
            if result.generation == generation {
                return Ok(result);
            }
        }
    }
}

impl Drop for CaptureWorker {
    fn drop(&mut self) {
        self.close();
    }
}

fn worker_loop(
    mut backend: Box<dyn CaptureBackend>,
    requests: Receiver<WorkerRequest>,
    results: Sender<CaptureResult>,
) {
    while let Ok(request) = requests.recv() {
        match request {
            WorkerRequest::Capture { generation, target } => {
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    capture_once(backend.as_mut(), target)
                }));
                let outcome = match outcome {
                    Ok(outcome) => outcome,
                    Err(payload) => {
                        let _ = results.send(CaptureResult {
                            generation,
                            outcome: Err(CaptureError::BackendPanicked(panic_message(payload))),
                        });
                        break;
                    }
                };
                if results
                    .send(CaptureResult {
                        generation,
                        outcome,
                    })
                    .is_err()
                {
                    break;
                }
            }
            WorkerRequest::Displays { reply } => {
                let outcome = catch_unwind(AssertUnwindSafe(|| backend.displays()));
                match outcome {
                    Ok(result) => {
                        let _ = reply.send(result);
                    }
                    Err(payload) => {
                        let _ = reply.send(Err(CaptureError::BackendPanicked(panic_message(
                            payload,
                        ))));
                        break;
                    }
                }
            }
        }
    }
}

fn capture_once(
    backend: &mut dyn CaptureBackend,
    target: CaptureTarget,
) -> Result<CapturedFrame, CaptureError> {
    let total_started = Instant::now();
    let lookup_started = Instant::now();
    let mut info = backend.resolve_target(target)?;
    let display_lookup = lookup_started.elapsed();

    let capture_started = Instant::now();
    let frame = backend.capture(info.id)?;
    let capture = capture_started.elapsed();

    if frame.display != info.id {
        return Err(CaptureError::InvalidFrame(format!(
            "frame is from display {:?}, expected {:?}",
            frame.display, info.id
        )));
    }
    frame.validate()?;

    let actual = (frame.width, frame.height);
    if let Some(expected) = info.pixel_size
        && expected != actual
    {
        eprintln!(
            "[capture] display {:?} enumerated pixel_size {:?} differs from captured frame {:?}; using actual frame size",
            info.id, expected, actual
        );
    }
    info.pixel_size = Some(actual);

    Ok(CapturedFrame {
        display: info,
        frame: Arc::new(frame),
        timings: CaptureTimings {
            display_lookup,
            capture,
            total: total_started.elapsed(),
        },
    })
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{FakeCapture, LogicalPoint, LogicalRect, PixelFormat, PixelRect};

    fn display(id: u64, x: f64, width: f64) -> DisplayInfo {
        DisplayInfo {
            id: DisplayId(id),
            name: Some(format!("DP-{id}")),
            logical_bounds: LogicalRect::new(x, 0.0, width, 100.0),
            pixel_size: Some((20, 10)),
            scale: 2.0,
            primary: id == 1,
        }
    }

    fn two_displays() -> Vec<DisplayInfo> {
        vec![display(1, 0.0, 100.0), display(2, 100.0, 100.0)]
    }

    fn spawn(backend: FakeCapture) -> CaptureWorker {
        CaptureWorker::spawn(Box::new(backend)).unwrap()
    }

    #[test]
    fn auto_target_captures_display_under_cursor() {
        let mut worker = spawn(FakeCapture::new(
            two_displays(),
            LogicalPoint::new(150.0, 20.0),
        ));
        assert!(worker.capabilities().cursor_target);
        assert!(worker.capabilities().excludes_own_windows);

        let generation = worker.submit_auto().unwrap();
        let captured = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap();

        assert_eq!(captured.display.id, DisplayId(2));
        assert_eq!(captured.display.pixel_size, Some((20, 10)));
        assert_eq!(captured.frame.display, DisplayId(2));
        assert_eq!((captured.frame.width, captured.frame.height), (20, 10));
        assert_eq!(captured.frame.format, PixelFormat::Bgra8);
        // 假帧左上角像素填入 x=0、y=0 的模式值。
        let view = captured.frame.view(PixelRect::new(0, 0, 1, 1)).unwrap();
        assert_eq!(view.row(0), &[0, 0, 0x5a, 0xff]);
        assert_eq!(Arc::strong_count(&captured.frame), 1);
    }

    #[test]
    fn auto_target_without_cursor_capability_uses_focused_display() {
        let mut worker = spawn(FakeCapture::without_cursor(
            two_displays(),
            Some(DisplayId(2)),
        ));
        assert!(!worker.capabilities().cursor_target);
        assert!(!worker.capabilities().excludes_own_windows);

        let generation = worker.submit_auto().unwrap();
        let captured = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap();
        assert_eq!(captured.display.id, DisplayId(2));
    }

    #[test]
    fn unknown_pixel_size_is_backfilled_from_captured_frame() {
        let mut unknown = display(1, 0.0, 100.0);
        unknown.pixel_size = None;
        let mut backend = FakeCapture::new(vec![unknown], LogicalPoint::new(10.0, 10.0));
        backend.set_frame_size_override((37, 19));

        let mut worker = spawn(backend);
        let generation = worker.submit_auto().unwrap();
        let captured = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap();

        assert_eq!((captured.frame.width, captured.frame.height), (37, 19));
        assert_eq!(captured.display.pixel_size, Some((37, 19)));
    }

    #[test]
    fn mismatched_estimated_pixel_size_is_backfilled_with_actual_frame_size() {
        let mut backend = FakeCapture::new(two_displays(), LogicalPoint::new(10.0, 10.0));
        backend.set_frame_size_override((15, 9));

        let mut worker = spawn(backend);
        let generation = worker.submit_auto().unwrap();
        let captured = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap();

        assert_eq!((captured.frame.width, captured.frame.height), (15, 9));
        assert_eq!(captured.display.pixel_size, Some((15, 9)));
    }

    #[test]
    fn explicit_display_and_missing_display_errors() {
        let mut worker = spawn(FakeCapture::new(
            two_displays(),
            LogicalPoint::new(10.0, 10.0),
        ));
        let generation = worker.submit_display(DisplayId(2)).unwrap();
        let captured = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap();
        assert_eq!(captured.display.id, DisplayId(2));

        let generation = worker.submit_display(DisplayId(99)).unwrap();
        let error = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap_err();
        assert!(matches!(
            error,
            CaptureError::DisplayNotFound(DisplayId(99))
        ));

        let generation = worker
            .submit(CaptureTarget::Named("DP-2".into()))
            .unwrap();
        let captured = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap();
        assert_eq!(captured.display.id, DisplayId(2));

        let generation = worker.submit(CaptureTarget::Named("1".into())).unwrap();
        let captured = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap();
        assert_eq!(captured.display.id, DisplayId(1));

        let generation = worker
            .submit(CaptureTarget::Named("HDMI-9".into()))
            .unwrap();
        let error = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap_err();
        assert!(matches!(
            error,
            CaptureError::DisplayNameNotFound(name) if name == "HDMI-9"
        ));
    }

    #[test]
    fn cursor_outside_displays_is_an_error() {
        let mut worker = spawn(FakeCapture::new(
            two_displays(),
            LogicalPoint::new(-10.0, 10.0),
        ));
        let generation = worker.submit_auto().unwrap();
        let error = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap_err();
        assert!(matches!(error, CaptureError::CursorOutsideDisplays { .. }));
    }

    #[test]
    fn stale_results_are_discarded_when_waiting_for_newer_generation() {
        let mut worker = spawn(FakeCapture::new(
            two_displays(),
            LogicalPoint::new(10.0, 10.0),
        ));
        let first = worker.submit_auto().unwrap();
        let second = worker.submit_auto().unwrap();
        let result = worker.wait_for(second, Duration::from_secs(1)).unwrap();
        assert_eq!(result.generation, second);
        assert_ne!(first, second);

        // 再次提交后可以按顺序读出旧代号结果。
        let third = worker.submit_auto().unwrap();
        let fourth = worker.submit_auto().unwrap();
        let old = worker.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(old.generation, third);
        let newest = worker.wait_for(fourth, Duration::from_secs(1)).unwrap();
        assert_eq!(newest.generation, fourth);
    }

    struct InvalidFrameBackend;

    impl CaptureBackend for InvalidFrameBackend {
        fn capabilities(&self) -> CaptureCapabilities {
            CaptureCapabilities {
                cursor_target: true,
                excludes_own_windows: true,
            }
        }

        fn resolve_target(&mut self, _target: CaptureTarget) -> Result<DisplayInfo, CaptureError> {
            Ok(display(1, 0.0, 100.0))
        }

        fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
            Ok(two_displays())
        }

        fn capture(&mut self, display: DisplayId) -> Result<Frame, CaptureError> {
            Ok(Frame {
                display,
                width: 5,
                height: 5,
                stride: 12, // stride < width * 4，必须被 Frame::validate() 拒绝
                format: PixelFormat::Bgra8,
                data: vec![0; 100].into_boxed_slice(),
                captured_at: Instant::now(),
            })
        }
    }

    #[test]
    fn invalid_frame_metadata_is_still_rejected() {
        let mut worker = CaptureWorker::spawn(Box::new(InvalidFrameBackend)).unwrap();
        let generation = worker.submit_auto().unwrap();
        let error = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap_err();
        assert!(matches!(error, CaptureError::InvalidFrame(_)));
    }

    struct PanicBackend;

    impl CaptureBackend for PanicBackend {
        fn capabilities(&self) -> CaptureCapabilities {
            CaptureCapabilities {
                cursor_target: true,
                excludes_own_windows: true,
            }
        }

        fn resolve_target(&mut self, _target: CaptureTarget) -> Result<DisplayInfo, CaptureError> {
            Ok(display(1, 0.0, 100.0))
        }

        fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
            Ok(two_displays())
        }

        fn capture(&mut self, _display: DisplayId) -> Result<Frame, CaptureError> {
            panic!("模拟后端崩溃");
        }
    }

    #[test]
    fn displays_query_returns_backend_displays() {
        let worker = spawn(FakeCapture::new(
            two_displays(),
            LogicalPoint::new(10.0, 10.0),
        ));
        let displays = worker.displays(Duration::from_secs(1)).unwrap();
        assert_eq!(displays.len(), 2);
        assert_eq!(displays[0].id, DisplayId(1));
        assert_eq!(displays[1].id, DisplayId(2));
    }

    #[test]
    fn backend_panic_becomes_error_result() {
        let mut worker = CaptureWorker::spawn(Box::new(PanicBackend)).unwrap();
        let generation = worker.submit_auto().unwrap();
        let error = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap_err();
        assert!(
            matches!(error, CaptureError::BackendPanicked(message) if message.contains("模拟后端崩溃"))
        );
    }

    struct DropTrackingBackend {
        inner: FakeCapture,
        dropped: Arc<std::sync::atomic::AtomicBool>,
    }

    impl CaptureBackend for DropTrackingBackend {
        fn capabilities(&self) -> CaptureCapabilities {
            self.inner.capabilities()
        }

        fn resolve_target(
            &mut self,
            target: CaptureTarget,
        ) -> Result<DisplayInfo, CaptureError> {
            self.inner.resolve_target(target)
        }

        fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
            self.inner.displays()
        }

        fn capture(&mut self, display: DisplayId) -> Result<Frame, CaptureError> {
            self.inner.capture(display)
        }

        fn cursor_position(&mut self) -> Result<Option<LogicalPoint>, CaptureError> {
            self.inner.cursor_position()
        }
    }

    impl Drop for DropTrackingBackend {
        fn drop(&mut self) {
            self.dropped
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn drop_closes_worker_channel_and_joins_backend_thread() {
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let backend = DropTrackingBackend {
            inner: FakeCapture::new(two_displays(), LogicalPoint::new(10.0, 10.0)),
            dropped: dropped.clone(),
        };
        let mut worker = CaptureWorker::spawn(Box::new(backend)).unwrap();
        worker.close();
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
        assert!(matches!(
            worker.submit_auto(),
            Err(CaptureError::Unavailable(_))
        ));
        // close 幂等，随后 Drop 再次调用不得死锁。
        worker.close();
        drop(worker);
    }
}
