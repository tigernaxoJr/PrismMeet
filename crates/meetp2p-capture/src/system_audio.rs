//! System audio capture that leaves out this app's own playback.
//!
//! Shared-screen audio must not contain the other participants' voices that this app is
//! playing, or they hear themselves echoed back. Each backend therefore captures "everything
//! except our own process tree" (which includes the WebView's child processes):
//!
//! | OS      | Backend                                            | Cargo feature      |
//! |---------|----------------------------------------------------|--------------------|
//! | Windows | WASAPI process loopback, EXCLUDE_TARGET_PROCESS_TREE | always on          |
//! | Linux   | PipeWire: link every other app's output to our input | `pipewire`         |
//! | macOS   | not implemented yet                                 | –                  |
//!
//! Output is always interleaved stereo `f32` at [`SAMPLE_RATE`], delivered in chunks of
//! [`CHUNK_FRAMES`] frames.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use serde::Serialize;

use crate::CaptureError;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;
/// 20 ms per chunk: low latency without flooding the IPC bridge.
pub const CHUNK_FRAMES: usize = 960;

#[derive(Debug, Clone, Serialize)]
pub struct SystemAudioSupport {
    pub supported: bool,
    /// The capture leaves out this app's own playback (no echo of remote participants).
    pub excludes_self: bool,
    pub backend: &'static str,
    pub sample_rate: u32,
    pub channels: u16,
    /// Why it's unavailable, when `supported` is false.
    pub reason: Option<String>,
}

/// Receives each chunk of interleaved stereo f32 samples.
pub type ChunkSink = Box<dyn FnMut(&[f32]) + Send + 'static>;
/// Called once when capture ends on its own (device lost, backend error). Not called on `stop()`.
pub type EndSink = Box<dyn FnOnce(String) + Send + 'static>;

/// A running capture. Dropping it stops the capture thread.
pub struct SystemAudioCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SystemAudioCapture {
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for SystemAudioCapture {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn system_audio_support() -> SystemAudioSupport {
    let (supported, excludes_self, backend, reason) = backend_support();
    SystemAudioSupport {
        supported,
        excludes_self,
        backend,
        sample_rate: SAMPLE_RATE,
        channels: CHANNELS,
        reason,
    }
}

/// Start capturing system audio on a dedicated thread.
/// Returns once the backend is running, or with the error that kept it from starting.
pub fn start_system_audio(
    on_chunk: ChunkSink,
    on_end: EndSink,
) -> Result<SystemAudioCapture, CaptureError> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), CaptureError>>();
    let thread_stop = stop.clone();

    let thread = std::thread::Builder::new()
        .name("meetp2p-system-audio".into())
        .spawn(move || run_backend(thread_stop, ready_tx, on_chunk, on_end))
        .map_err(|e| CaptureError::Os(e.to_string()))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(SystemAudioCapture {
            stop,
            thread: Some(thread),
        }),
        Ok(Err(err)) => {
            let _ = thread.join();
            Err(err)
        }
        Err(_) => {
            let _ = thread.join();
            Err(CaptureError::Os("system audio thread exited during startup".into()))
        }
    }
}

/// Re-chunks an arbitrary stream of samples into fixed [`CHUNK_FRAMES`] chunks.
pub(crate) struct Chunker {
    buf: Vec<f32>,
    sink: ChunkSink,
}

impl Chunker {
    pub(crate) fn new(sink: ChunkSink) -> Self {
        Self {
            buf: Vec::with_capacity(CHUNK_FRAMES * CHANNELS as usize * 2),
            sink,
        }
    }

    pub(crate) fn push(&mut self, samples: &[f32]) {
        self.buf.extend_from_slice(samples);
        let chunk = CHUNK_FRAMES * CHANNELS as usize;
        let mut start = 0;
        while self.buf.len() - start >= chunk {
            (self.sink)(&self.buf[start..start + chunk]);
            start += chunk;
        }
        self.buf.drain(..start);
    }
}

// ------------------------------------------------------------------ backend dispatch

#[cfg(target_os = "windows")]
fn backend_support() -> (bool, bool, &'static str, Option<String>) {
    (true, true, "wasapi-process-loopback", None)
}

#[cfg(target_os = "windows")]
fn run_backend(
    stop: Arc<AtomicBool>,
    ready: mpsc::Sender<Result<(), CaptureError>>,
    on_chunk: ChunkSink,
    on_end: EndSink,
) {
    crate::audio_windows::run(stop, ready, Chunker::new(on_chunk), on_end);
}

#[cfg(all(target_os = "linux", feature = "pipewire"))]
fn backend_support() -> (bool, bool, &'static str, Option<String>) {
    (true, true, "pipewire", None)
}

#[cfg(all(target_os = "linux", feature = "pipewire"))]
fn run_backend(
    stop: Arc<AtomicBool>,
    ready: mpsc::Sender<Result<(), CaptureError>>,
    on_chunk: ChunkSink,
    on_end: EndSink,
) {
    crate::audio_linux::run(stop, ready, Chunker::new(on_chunk), on_end);
}

#[cfg(not(any(target_os = "windows", all(target_os = "linux", feature = "pipewire"))))]
fn backend_support() -> (bool, bool, &'static str, Option<String>) {
    let reason = if cfg!(target_os = "linux") {
        "此版本未啟用 PipeWire 系統音訊擷取（需以 `--features pipewire` 編譯）"
    } else {
        "此平台尚未支援系統音訊擷取"
    };
    (false, false, "none", Some(reason.into()))
}

#[cfg(not(any(target_os = "windows", all(target_os = "linux", feature = "pipewire"))))]
fn run_backend(
    _stop: Arc<AtomicBool>,
    ready: mpsc::Sender<Result<(), CaptureError>>,
    _on_chunk: ChunkSink,
    _on_end: EndSink,
) {
    let _ = ready.send(Err(CaptureError::UnsupportedPlatform("system audio")));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn chunker_emits_fixed_size_chunks_and_keeps_remainder() {
        let got = Arc::new(Mutex::new(Vec::<usize>::new()));
        let sink_got = got.clone();
        let mut c = Chunker::new(Box::new(move |s| sink_got.lock().unwrap().push(s.len())));
        let chunk = CHUNK_FRAMES * CHANNELS as usize;

        c.push(&vec![0.0; chunk - 10]);
        assert!(got.lock().unwrap().is_empty());
        c.push(&vec![0.0; chunk * 2 + 20]);
        assert_eq!(*got.lock().unwrap(), vec![chunk, chunk, chunk]);
        assert_eq!(c.buf.len(), 10);
    }
}
