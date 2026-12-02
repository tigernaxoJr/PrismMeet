//! WASAPI process-loopback capture of every process except our own process tree.
//!
//! Requires Windows 10 version 2004 (build 19041) or later. The WebView2 browser and its
//! audio service are child processes of this app, so the participants' voices that the
//! meeting plays back are excluded from the capture.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use wasapi::{AudioClient, Direction, SampleType, StreamMode, WaveFormat, initialize_mta};

use crate::CaptureError;
use crate::system_audio::{CHANNELS, Chunker, EndSink, SAMPLE_RATE};

const BYTES_PER_SAMPLE: usize = 4;
/// Short wait so `stop` is noticed promptly; process loopback signals nothing while silent.
const EVENT_WAIT_MS: u32 = 50;

pub(crate) fn run(
    stop: Arc<AtomicBool>,
    ready: mpsc::Sender<Result<(), CaptureError>>,
    mut chunker: Chunker,
    on_end: EndSink,
) {
    // S_FALSE / RPC_E_CHANGED_MODE are fine: COM is usable on this thread either way.
    let _ = initialize_mta();

    let setup = (|| -> Result<_, wasapi::WasapiError> {
        let format = WaveFormat::new(
            32,
            32,
            SampleType::Float,
            SAMPLE_RATE as usize,
            CHANNELS as usize,
            None,
        );
        let mut client = AudioClient::new_application_loopback_client(std::process::id(), false)?;
        client.initialize_client(
            &format,
            Direction::Capture,
            StreamMode::EventsShared {
                autoconvert: true,
                buffer_duration_hns: 0,
            },
            None,
        )?;
        let event = client.set_get_eventhandle()?;
        let capture = client.get_audiocaptureclient()?;
        client.start_stream()?;
        Ok((client, event, capture))
    })();

    let (client, event, capture) = match setup {
        Ok(parts) => {
            let _ = ready.send(Ok(()));
            parts
        }
        Err(err) => {
            let _ = ready.send(Err(CaptureError::Os(format!(
                "無法啟動 WASAPI 系統音訊擷取（需 Windows 10 2004 以上）：{err}"
            ))));
            return;
        }
    };

    let mut bytes: VecDeque<u8> = VecDeque::with_capacity(64 * 1024);
    let mut samples: Vec<f32> = Vec::with_capacity(16 * 1024);
    let mut failure: Option<String> = None;

    while !stop.load(Ordering::SeqCst) {
        // Timeout just means nothing is playing right now.
        let _ = event.wait_for_event(EVENT_WAIT_MS);

        loop {
            match capture.get_next_packet_size() {
                Ok(Some(n)) if n > 0 => {
                    if let Err(err) = capture.read_from_device_to_deque(&mut bytes) {
                        failure = Some(err.to_string());
                        break;
                    }
                }
                Ok(_) => break,
                Err(err) => {
                    failure = Some(err.to_string());
                    break;
                }
            }
        }
        if failure.is_some() {
            break;
        }

        let whole = bytes.len() / BYTES_PER_SAMPLE * BYTES_PER_SAMPLE;
        if whole > 0 {
            samples.clear();
            let mut word = [0u8; BYTES_PER_SAMPLE];
            for (i, b) in bytes.drain(..whole).enumerate() {
                word[i % BYTES_PER_SAMPLE] = b;
                if i % BYTES_PER_SAMPLE == BYTES_PER_SAMPLE - 1 {
                    samples.push(f32::from_le_bytes(word));
                }
            }
            chunker.push(&samples);
        }
    }

    let _ = client.stop_stream();
    if let Some(msg) = failure {
        tracing::warn!(%msg, "system audio capture stopped");
        on_end(msg);
    }
}
