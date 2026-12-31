//! 采集服务线程：独占采集后端，按覆盖层宿主声明的格式准备显示缓冲后回传主线程。

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use super::events::{AppEvent, EventSink, PreparedCapture};
use crate::capture::{CaptureError, CaptureWorker, CapturedFrame};
use crate::platform;
use crate::platform::contract::{OverlayPixelFormat, OverlayPixels, RgbaDisplayFrame};

const CAPTURE_WAIT: Duration = Duration::from_secs(10);

enum Command {
    Capture(u64),
}

pub struct CaptureService {
    commands: Sender<Command>,
}

impl CaptureService {
    pub fn spawn(
        sink: Arc<EventSink>,
        pixel_format: OverlayPixelFormat,
    ) -> Result<Self, CaptureError> {
        let backend = platform::create_capture_backend()?;
        let worker = CaptureWorker::spawn(backend)?;
        let (commands, command_rx) = mpsc::channel();
        thread::Builder::new()
            .name("snapflow-capture".into())
            .spawn(move || service_loop(worker, pixel_format, command_rx, sink))
            .map_err(|error| {
                CaptureError::Unavailable(format!(
                    "failed to start capture service thread: {error}"
                ))
            })?;
        Ok(Self { commands })
    }

    pub fn trigger(&self, generation: u64) -> Result<(), CaptureError> {
        self.commands
            .send(Command::Capture(generation))
            .map_err(|_| CaptureError::Unavailable("capture service thread exited".into()))
    }
}

fn service_loop(
    mut worker: CaptureWorker,
    pixel_format: OverlayPixelFormat,
    commands: Receiver<Command>,
    sink: Arc<EventSink>,
) {
    while let Ok(Command::Capture(generation)) = commands.recv() {
        let outcome = capture_once(&mut worker, pixel_format);
        sink.emit(AppEvent::CaptureReady {
            generation,
            outcome,
        });
    }
}

fn capture_once(
    worker: &mut CaptureWorker,
    pixel_format: OverlayPixelFormat,
) -> Result<PreparedCapture, CaptureError> {
    let worker_generation = worker.submit_cursor()?;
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
        OverlayPixelFormat::Rgba8 => {
            OverlayPixels::Rgba(Arc::new(RgbaDisplayFrame::from_bgra_frame(&captured.frame)?))
        }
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
