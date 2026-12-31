//! 采集工作线程：请求代号、后端独占与结果回传。

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use super::{CaptureBackend, CaptureError, DisplayId, DisplayInfo, Frame, display_at};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureTarget {
    Cursor,
    Display(DisplayId),
}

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
    requests: Sender<WorkerRequest>,
    results: Receiver<CaptureResult>,
    next_generation: u64,
}

impl CaptureWorker {
    pub fn spawn(backend: Box<dyn CaptureBackend>) -> Result<Self, CaptureError> {
        let (request_tx, request_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        thread::Builder::new()
            .name("snapflow-capture".into())
            .spawn(move || worker_loop(backend, request_rx, result_tx))
            .map_err(|error| {
                CaptureError::Unavailable(format!("failed to start capture thread: {error}"))
            })?;
        Ok(Self {
            requests: request_tx,
            results: result_rx,
            next_generation: 1,
        })
    }

    pub fn submit(&mut self, target: CaptureTarget) -> Result<u64, CaptureError> {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        self.requests
            .send(WorkerRequest::Capture { generation, target })
            .map_err(|_| CaptureError::Unavailable("capture thread exited".into()))?;
        Ok(generation)
    }

    pub fn displays(&self, timeout: Duration) -> Result<Vec<DisplayInfo>, CaptureError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.requests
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

    pub fn submit_cursor(&mut self) -> Result<u64, CaptureError> {
        self.submit(CaptureTarget::Cursor)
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
    let displays = backend.displays()?;
    let info = match target {
        CaptureTarget::Display(id) => displays
            .iter()
            .find(|display| display.id == id)
            .cloned()
            .ok_or(CaptureError::DisplayNotFound(id))?,
        CaptureTarget::Cursor => {
            let point = backend.cursor_position()?;
            display_at(&displays, point)
                .cloned()
                .ok_or(CaptureError::CursorOutsideDisplays {
                    x: point.x,
                    y: point.y,
                })?
        }
    };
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
    let actual = (frame.width, frame.height);
    if actual != info.pixel_size {
        return Err(CaptureError::UnexpectedFrameSize {
            expected: info.pixel_size,
            actual,
        });
    }
    frame.validate()?;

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
            logical_bounds: LogicalRect::new(x, 0.0, width, 100.0),
            pixel_size: (20, 10),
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
    fn cursor_target_captures_display_under_cursor() {
        let mut worker = spawn(FakeCapture::new(
            two_displays(),
            LogicalPoint::new(150.0, 20.0),
        ));
        let generation = worker.submit_cursor().unwrap();
        let captured = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap();

        assert_eq!(captured.display.id, DisplayId(2));
        assert_eq!(captured.frame.display, DisplayId(2));
        assert_eq!((captured.frame.width, captured.frame.height), (20, 10));
        assert_eq!(captured.frame.format, PixelFormat::Bgra8);
        // 假帧左上角像素填入 x=0、y=0 的模式值。
        let view = captured.frame.view(PixelRect::new(0, 0, 1, 1)).unwrap();
        assert_eq!(view.row(0), &[0, 0, 0x5a, 0xff]);
        assert_eq!(Arc::strong_count(&captured.frame), 1);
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
    }

    #[test]
    fn cursor_outside_displays_is_an_error() {
        let mut worker = spawn(FakeCapture::new(
            two_displays(),
            LogicalPoint::new(-10.0, 10.0),
        ));
        let generation = worker.submit_cursor().unwrap();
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
        let first = worker.submit_cursor().unwrap();
        let second = worker.submit_cursor().unwrap();
        let result = worker.wait_for(second, Duration::from_secs(1)).unwrap();
        assert_eq!(result.generation, second);
        assert_ne!(first, second);

        // 再次提交后可以按顺序读出旧代号结果。
        let third = worker.submit_cursor().unwrap();
        let fourth = worker.submit_cursor().unwrap();
        let old = worker.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(old.generation, third);
        let newest = worker.wait_for(fourth, Duration::from_secs(1)).unwrap();
        assert_eq!(newest.generation, fourth);
    }

    struct BadSizeBackend;

    impl CaptureBackend for BadSizeBackend {
        fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
            Ok(two_displays())
        }

        fn cursor_position(&mut self) -> Result<LogicalPoint, CaptureError> {
            Ok(LogicalPoint::new(10.0, 10.0))
        }

        fn capture(&mut self, display: DisplayId) -> Result<Frame, CaptureError> {
            Ok(Frame {
                display,
                width: 5,
                height: 5,
                stride: 20,
                format: PixelFormat::Bgra8,
                data: vec![0; 100].into_boxed_slice(),
                captured_at: Instant::now(),
            })
        }
    }

    #[test]
    fn frame_size_mismatch_is_rejected() {
        let mut worker = CaptureWorker::spawn(Box::new(BadSizeBackend)).unwrap();
        let generation = worker.submit_cursor().unwrap();
        let error = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap_err();
        assert!(matches!(
            error,
            CaptureError::UnexpectedFrameSize {
                expected: (20, 10),
                actual: (5, 5)
            }
        ));
    }

    struct PanicBackend;

    impl CaptureBackend for PanicBackend {
        fn displays(&mut self) -> Result<Vec<DisplayInfo>, CaptureError> {
            Ok(two_displays())
        }

        fn cursor_position(&mut self) -> Result<LogicalPoint, CaptureError> {
            Ok(LogicalPoint::new(10.0, 10.0))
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
        let generation = worker.submit_cursor().unwrap();
        let error = worker
            .wait_for(generation, Duration::from_secs(1))
            .unwrap()
            .outcome
            .unwrap_err();
        assert!(
            matches!(error, CaptureError::BackendPanicked(message) if message.contains("模拟后端崩溃"))
        );
    }
}
