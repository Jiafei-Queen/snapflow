//! 采集服务线程：独占采集后端，把冻结帧转成 RGBA 显示缓冲后回传主线程。

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use slint::{Rgba8Pixel, SharedPixelBuffer};

use super::events::{AppEvent, EventSink, PreparedCapture};
use crate::capture::{CaptureError, CaptureWorker, CapturedFrame, swizzle_bgra_to_rgba};
use crate::platform;

const CAPTURE_WAIT: Duration = Duration::from_secs(10);

enum Command {
    Capture(u64),
}

pub struct CaptureService {
    commands: Sender<Command>,
}

impl CaptureService {
    pub fn spawn(sink: Arc<EventSink>) -> Result<Self, CaptureError> {
        let backend = platform::create_capture_backend()?;
        let worker = CaptureWorker::spawn(backend)?;
        let (commands, command_rx) = mpsc::channel();
        thread::Builder::new()
            .name("snapflow-capture".into())
            .spawn(move || service_loop(worker, command_rx, sink))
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

fn service_loop(mut worker: CaptureWorker, commands: Receiver<Command>, sink: Arc<EventSink>) {
    while let Ok(Command::Capture(generation)) = commands.recv() {
        let outcome = capture_once(&mut worker);
        sink.emit(AppEvent::CaptureReady {
            generation,
            outcome,
        });
    }
}

fn capture_once(worker: &mut CaptureWorker) -> Result<PreparedCapture, CaptureError> {
    let worker_generation = worker.submit_cursor()?;
    let result = worker.wait_for(worker_generation, CAPTURE_WAIT)?;
    let captured = result.outcome?;
    prepare_capture(captured)
}

fn prepare_capture(captured: CapturedFrame) -> Result<PreparedCapture, CaptureError> {
    let swizzle_started = Instant::now();
    let width = captured.frame.width;
    let height = captured.frame.height;
    let mut rgba = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    swizzle_bgra_to_rgba(&captured.frame, rgba.make_mut_bytes())?;
    Ok(PreparedCapture {
        display: captured.display,
        frame: captured.frame,
        rgba,
        capture: captured.timings,
        swizzle: swizzle_started.elapsed(),
        prepared_at: Instant::now(),
    })
}
