//! Meeting recording on the host. The WebView streams every participant's audio as 16 kHz mono
//! PCM in 100 ms chunks numbered on one session timeline; each participant becomes one file in
//! the recording folder, plus `recording.json` describing them.
//!
//! Every file starts at the session's first chunk and ends at its last, so the files line up
//! sample for sample. Chunks a participant did not send (not yet joined, mic off, silence the
//! WebView skipped) are filled in as silence.
//!
//! Past the host's limit of separate tracks, further participants share one mixed track, so
//! the cost of a big meeting stays bounded and nobody goes unrecorded.
//!
//! Files are gated Ogg Opus (see `meetp2p-recorder`), or lossless WAV for tuning that gate.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use meetp2p_recorder::{FRAME_MS, FRAME_SAMPLES, Frame, SAMPLE_RATE, TrackConfig, TrackRecorder};
use serde::{Deserialize, Serialize};
use tauri::ipc::{InvokeBody, Request};
use tauri::{AppHandle, Manager, State};

const FRAMES_PER_CHUNK: usize = 5;
const CHUNK_MS: u64 = FRAMES_PER_CHUNK as u64 * FRAME_MS as u64;
const CHUNK_BYTES: usize = FRAMES_PER_CHUNK * FRAME_SAMPLES * 2;
/// One chunk in a push: track index (u32 LE), chunk number (u32 LE), then the PCM.
const ENTRY_BYTES: usize = 8 + CHUNK_BYTES;
const MIX_NAME: &str = "其他成員（混音）";

#[derive(Default)]
pub struct Recorder {
    session: Mutex<Option<Session>>,
    last_dir: Mutex<Option<PathBuf>>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Opus,
    Wav,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartOptions {
    /// Local start time as the user reads it, e.g. `2026-12-14 15.30.05`; names the folder.
    stamp: String,
    room_name: String,
    /// Wall-clock time of the timeline's first sample.
    started_at_ms: u64,
    #[serde(default)]
    format: Format,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingSummary {
    dir: String,
    duration_ms: u64,
    tracks: Vec<TrackSummary>,
    /// Tracks that could not be finished cleanly; their files may be cut short.
    errors: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackSummary {
    display_name: String,
    /// For the mixed track: who is in it.
    mixed: Vec<String>,
    path: String,
    frames: u64,
    /// Time the voice gate kept (speech plus its preroll and hangover).
    speech_ms: u64,
    bytes: u64,
}

struct Session {
    dir: PathBuf,
    room_name: String,
    started_at_ms: u64,
    started: Instant,
    format: Format,
    tracks: Vec<Arc<Mutex<Track>>>,
    by_peer: HashMap<String, usize>,
    mix: Option<usize>,
}

struct Track {
    meta: TrackMeta,
    /// Taken when the track is closed.
    sink: Option<Sink>,
    /// First chunk of the session timeline not yet written to this track.
    next_chunk: u64,
}

struct TrackMeta {
    /// `None` for the mixed track.
    peer_id: Option<String>,
    display_name: String,
    is_self: bool,
    file: String,
    /// Participants recorded into the mixed track.
    members: Vec<Member>,
}

#[derive(Serialize)]
struct Member {
    peer_id: String,
    display_name: String,
}

struct TrackDone {
    frames: u64,
    kept_frames: u64,
}

enum Sink {
    Opus(TrackRecorder<BufWriter<File>>),
    Wav(Wav),
}

#[derive(Serialize)]
struct Manifest<'a> {
    format: &'static str,
    room_name: &'a str,
    started_at_ms: u64,
    duration_ms: u64,
    codec: Format,
    sample_rate: usize,
    tracks: Vec<ManifestTrack<'a>>,
}

#[derive(Serialize)]
struct ManifestTrack<'a> {
    file: &'a str,
    peer_id: Option<&'a str>,
    display_name: &'a str,
    is_self: bool,
    speech_ms: u64,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    mixed: &'a [Member],
}

fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, String> {
    mutex.lock().map_err(|_| "recorder state is poisoned".to_owned())
}

#[tauri::command]
pub fn recorder_start(
    app: AppHandle,
    state: State<'_, Recorder>,
    options: StartOptions,
) -> Result<String, String> {
    let mut session = lock(&state.session)?;
    // Only one page drives recording; an open session here was left by a reload. Close it cleanly.
    if let Some(stale) = session.take() {
        let summary = stale.finish();
        tracing::warn!(dir = summary.dir, "finished a recording that was never stopped");
    }
    let root = recordings_root(&app)?;
    let name = safe_name(&format!("{} {}", options.stamp, options.room_name), 80, "recording");
    let dir = create_unique_dir(&root, &name).map_err(|e| format!("無法建立錄音資料夾：{e}"))?;
    let shown = dir.to_string_lossy().into_owned();
    *session = Some(Session {
        dir,
        room_name: options.room_name,
        started_at_ms: options.started_at_ms,
        started: Instant::now(),
        format: options.format,
        tracks: Vec::new(),
        by_peer: HashMap::new(),
        mix: None,
    });
    Ok(shown)
}

/// Opens (or reopens, after a rejoin) the participant's file, or with `mixed` adds them to the
/// shared mixed track; returns the track index for pushes.
#[tauri::command]
pub fn recorder_add_track(
    state: State<'_, Recorder>,
    peer_id: String,
    display_name: String,
    is_self: bool,
    mixed: bool,
) -> Result<usize, String> {
    let mut guard = lock(&state.session)?;
    let session = guard.as_mut().ok_or("目前沒有進行中的錄音")?;
    session.add_track(peer_id, display_name, is_self, mixed)
}

/// Raw body: chunks of every track, each `ENTRY_BYTES`: track index from `recorder_add_track`
/// and chunk number on the session timeline (both u32 LE), then 100 ms of 16 kHz mono s16le.
/// One call carries every participant, so the IPC rate does not grow with the meeting.
#[tauri::command]
pub async fn recorder_push(state: State<'_, Recorder>, request: Request<'_>) -> Result<(), String> {
    let InvokeBody::Raw(body) = request.body() else {
        return Err("expected a raw PCM body".into());
    };
    if body.is_empty() || body.len() % ENTRY_BYTES != 0 {
        return Err(format!("expected a multiple of {ENTRY_BYTES} bytes, got {}", body.len()));
    }
    let (tracks, limit) = {
        let guard = lock(&state.session)?;
        let session = guard.as_ref().ok_or("no recording in progress")?;
        // Chunks cannot come from the future; the margin covers audio clock drift.
        let elapsed = session.started.elapsed().as_millis() as u64 / CHUNK_MS;
        (session.tracks.clone(), elapsed + elapsed / 100 + 100)
    };
    let body = body.clone();
    // Encoding (and filling a long gap) is CPU work; keep it off the async workers.
    tauri::async_runtime::spawn_blocking(move || write_batch(&tracks, &body, limit))
        .await
        .map_err(|e| e.to_string())?
}

/// Writes every entry it can; one bad entry does not lose the others. Returns the first error.
fn write_batch(tracks: &[Arc<Mutex<Track>>], body: &[u8], limit: u64) -> Result<(), String> {
    let mut first_error = None;
    for entry in body.as_chunks::<ENTRY_BYTES>().0 {
        let (head, pcm) = entry.split_at(8);
        let index = u32::from_le_bytes(head[..4].try_into().expect("4 bytes")) as usize;
        let chunk = u64::from(u32::from_le_bytes(head[4..].try_into().expect("4 bytes")));
        let result = if chunk > limit {
            Err(format!("chunk {chunk} is ahead of the recording"))
        } else {
            match tracks.get(index) {
                Some(track) => lock(track).and_then(|mut t| t.write(chunk, pcm)),
                None => Err(format!("unknown recorder track {index}")),
            }
        };
        if let Err(error) = result {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[tauri::command]
pub async fn recorder_stop(state: State<'_, Recorder>) -> Result<Option<RecordingSummary>, String> {
    let Some(session) = lock(&state.session)?.take() else {
        return Ok(None);
    };
    let dir = session.dir.clone();
    let summary = tauri::async_runtime::spawn_blocking(move || session.finish())
        .await
        .map_err(|e| e.to_string())?;
    *lock(&state.last_dir)? = Some(dir);
    Ok(Some(summary))
}

/// Shows the current (or last) recording folder in the system file manager.
#[tauri::command]
pub fn recorder_reveal(state: State<'_, Recorder>) -> Result<(), String> {
    let active = lock(&state.session)?.as_ref().map(|s| s.dir.clone());
    let dir = match active {
        Some(dir) => dir,
        None => lock(&state.last_dir)?.clone().ok_or("還沒有錄音")?,
    };
    reveal(&dir).map_err(|e| format!("無法開啟資料夾：{e}"))
}

/// Finishes an unstopped recording while the app closes, so its files stay playable.
pub fn finish_on_close(app: &AppHandle) {
    let session = app.state::<Recorder>().session.lock().ok().and_then(|mut s| s.take());
    if let Some(session) = session {
        let summary = session.finish();
        tracing::info!(dir = summary.dir, errors = ?summary.errors, "recording finished on close");
    }
}

impl Session {
    fn add_track(&mut self, peer_id: String, display_name: String, is_self: bool, mixed: bool) -> Result<usize, String> {
        if let Some(&index) = self.by_peer.get(&peer_id) {
            return Ok(index);
        }
        let index = match (mixed, self.mix) {
            (true, Some(mix)) => mix,
            (true, None) => {
                let mix = self.open_track(None, MIX_NAME.to_owned(), false)?;
                self.mix = Some(mix);
                mix
            }
            (false, _) => self.open_track(Some(peer_id.clone()), display_name.clone(), is_self)?,
        };
        if mixed {
            lock(&self.tracks[index])?.meta.members.push(Member { peer_id: peer_id.clone(), display_name });
        }
        self.by_peer.insert(peer_id, index);
        Ok(index)
    }

    fn open_track(&mut self, peer_id: Option<String>, display_name: String, is_self: bool) -> Result<usize, String> {
        let index = self.tracks.len();
        let extension = match self.format {
            Format::Opus => "opus",
            Format::Wav => "wav",
        };
        let file = format!("{:02} {}.{extension}", index + 1, safe_name(&display_name, 40, "participant"));
        let writer = File::create_new(self.dir.join(&file)).map_err(|e| e.to_string())?;
        let sink = match self.format {
            Format::Opus => Sink::Opus(
                TrackRecorder::new(BufWriter::new(writer), TrackConfig::default()).map_err(|e| e.to_string())?,
            ),
            Format::Wav => Sink::Wav(Wav::new(writer).map_err(|e| e.to_string())?),
        };
        let meta = TrackMeta { peer_id, display_name, is_self, file, members: Vec::new() };
        self.tracks.push(Arc::new(Mutex::new(Track { meta, sink: Some(sink), next_chunk: 0 })));
        Ok(index)
    }

    fn finish(self) -> RecordingSummary {
        // A push still in flight holds its track's lock; waiting for it keeps its chunk.
        let mut tracks: Vec<_> =
            self.tracks.iter().map(|t| t.lock().unwrap_or_else(|poisoned| poisoned.into_inner())).collect();
        let end = tracks.iter().map(|t| t.next_chunk).max().unwrap_or(0);
        let mut summaries = Vec::new();
        let mut listed = Vec::new();
        let mut errors = Vec::new();
        for track in &mut tracks {
            let path = self.dir.join(&track.meta.file);
            match track.close(end) {
                Ok(done) => {
                    let speech_ms = done.kept_frames * u64::from(FRAME_MS);
                    summaries.push(TrackSummary {
                        display_name: track.meta.display_name.clone(),
                        mixed: track.meta.members.iter().map(|m| m.display_name.clone()).collect(),
                        path: path.to_string_lossy().into_owned(),
                        frames: done.frames,
                        speech_ms,
                        bytes: fs::metadata(&path).map_or(0, |m| m.len()),
                    });
                    listed.push(ManifestTrack {
                        file: &track.meta.file,
                        peer_id: track.meta.peer_id.as_deref(),
                        display_name: &track.meta.display_name,
                        is_self: track.meta.is_self,
                        speech_ms,
                        mixed: &track.meta.members,
                    });
                }
                Err(error) => errors.push(format!("{}：{error}", track.meta.display_name)),
            }
        }
        let duration_ms = end * CHUNK_MS;
        let manifest = Manifest {
            format: "prismmeet-recording/1",
            room_name: &self.room_name,
            started_at_ms: self.started_at_ms,
            duration_ms,
            codec: self.format,
            sample_rate: SAMPLE_RATE,
            tracks: listed,
        };
        let written = serde_json::to_vec_pretty(&manifest)
            .map_err(io::Error::other)
            .and_then(|json| fs::write(self.dir.join("recording.json"), json));
        if let Err(error) = written {
            errors.push(format!("recording.json：{error}"));
        }
        RecordingSummary { dir: self.dir.to_string_lossy().into_owned(), duration_ms, tracks: summaries, errors }
    }
}

impl Track {
    fn write(&mut self, chunk: u64, pcm: &[u8]) -> Result<(), String> {
        if chunk < self.next_chunk {
            return Err(format!("chunk {chunk} arrived after chunk {}", self.next_chunk - 1));
        }
        let sink = self.sink.as_mut().ok_or("recording already stopped")?;
        sink.silence(chunk - self.next_chunk).map_err(|e| e.to_string())?;
        sink.write(pcm).map_err(|e| e.to_string())?;
        self.next_chunk = chunk + 1;
        Ok(())
    }

    /// Pads the track with silence up to `end` and closes its file.
    fn close(&mut self, end: u64) -> Result<TrackDone, String> {
        let mut sink = self.sink.take().ok_or("track already closed")?;
        sink.silence(end.saturating_sub(self.next_chunk)).map_err(|e| e.to_string())?;
        self.next_chunk = end;
        sink.finish().map_err(|e| e.to_string())
    }
}

impl Sink {
    fn write(&mut self, pcm: &[u8]) -> Result<(), meetp2p_recorder::Error> {
        match self {
            Sink::Wav(wav) => Ok(wav.write(pcm)?),
            Sink::Opus(recorder) => pcm.as_chunks::<{ FRAME_SAMPLES * 2 }>().0.iter().try_for_each(|bytes| {
                let (samples, _) = bytes.as_chunks::<2>();
                let frame: Frame = std::array::from_fn(|i| i16::from_le_bytes(samples[i]));
                recorder.push(&frame).map(drop)
            }),
        }
    }

    fn silence(&mut self, chunks: u64) -> Result<(), meetp2p_recorder::Error> {
        if chunks == 0 {
            return Ok(());
        }
        match self {
            Sink::Wav(wav) => Ok(wav.silence(chunks * CHUNK_BYTES as u64)?),
            Sink::Opus(recorder) => recorder.push_silence(chunks * FRAMES_PER_CHUNK as u64),
        }
    }

    fn finish(self) -> Result<TrackDone, meetp2p_recorder::Error> {
        match self {
            Sink::Opus(recorder) => {
                let done = recorder.finish()?;
                done.writer.into_inner().map_err(|e| e.into_error())?.sync_all()?;
                Ok(TrackDone { frames: done.stats.frames, kept_frames: done.stats.kept_frames })
            }
            Sink::Wav(wav) => {
                let frames = wav.finish()? / (FRAME_SAMPLES as u64 * 2);
                Ok(TrackDone { frames, kept_frames: frames })
            }
        }
    }
}

/// 16 kHz mono 16-bit PCM WAV; the RIFF sizes are patched in on finish.
struct Wav {
    file: BufWriter<File>,
    data_bytes: u64,
}

impl Wav {
    fn new(file: File) -> io::Result<Self> {
        let mut file = BufWriter::new(file);
        file.write_all(&Self::header(0))?;
        Ok(Self { file, data_bytes: 0 })
    }

    fn write(&mut self, pcm: &[u8]) -> io::Result<()> {
        self.file.write_all(pcm)?;
        self.data_bytes += pcm.len() as u64;
        Ok(())
    }

    fn silence(&mut self, bytes: u64) -> io::Result<()> {
        io::copy(&mut io::repeat(0).take(bytes), &mut self.file)?;
        self.data_bytes += bytes;
        Ok(())
    }

    fn finish(mut self) -> io::Result<u64> {
        let data = u32::try_from(self.data_bytes).map_err(io::Error::other)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&Self::header(data))?;
        self.file.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        Ok(self.data_bytes)
    }

    fn header(data: u32) -> [u8; 44] {
        let rate = SAMPLE_RATE as u32;
        let mut h = [0; 44];
        h[0..4].copy_from_slice(b"RIFF");
        h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
        h[8..16].copy_from_slice(b"WAVEfmt ");
        h[16..20].copy_from_slice(&16u32.to_le_bytes());
        h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
        h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
        h[24..28].copy_from_slice(&rate.to_le_bytes());
        h[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
        h[32..34].copy_from_slice(&2u16.to_le_bytes());
        h[34..36].copy_from_slice(&16u16.to_le_bytes());
        h[36..40].copy_from_slice(b"data");
        h[40..44].copy_from_slice(&data.to_le_bytes());
        h
    }
}

/// `PRISMMEET_RECORDINGS_DIR` when set (benchmarks), else Music/PrismMeet.
fn recordings_root(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("PRISMMEET_RECORDINGS_DIR") {
        return Ok(dir.into());
    }
    let paths = app.path();
    let base = paths
        .audio_dir()
        .or_else(|_| paths.document_dir())
        .or_else(|_| paths.app_data_dir())
        .map_err(|e| format!("找不到可存放錄音的資料夾：{e}"))?;
    Ok(base.join("PrismMeet"))
}

fn create_unique_dir(root: &Path, name: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(root)?;
    for n in 1..1000 {
        let dir = if n == 1 { root.join(name) } else { root.join(format!("{name} ({n})")) };
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "too many recordings with this name"))
}

/// One path component that is valid on Windows, macOS and Linux.
fn safe_name(raw: &str, max_chars: usize, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .take(max_chars)
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() { fallback.to_owned() } else { trimmed.to_owned() }
}

fn reveal(dir: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "linux")]
    let program = "xdg-open";
    let mut child = std::process::Command::new(program).arg(dir).spawn()?;
    // Reap it; explorer.exe exits with 1 even when it worked, so the status means nothing.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_names() {
        assert_eq!(safe_name("2026-12-14 15.30.05 Q4: plan/review?", 80, "x"), "2026-12-14 15.30.05 Q4_ plan_review_");
        assert_eq!(safe_name("  ..  ", 40, "participant"), "participant");
        assert_eq!(safe_name("Alice.", 40, "x"), "Alice");
        assert_eq!(safe_name("王小明", 2, "x"), "王小");
    }

    fn session(format: Format) -> (Session, PathBuf) {
        let root = std::env::temp_dir().join(format!("prismmeet-recorder-test-{}", std::process::id()));
        let dir = create_unique_dir(&root, "session").unwrap();
        let session = Session {
            dir: dir.clone(),
            room_name: "Room".into(),
            started_at_ms: 1,
            started: Instant::now(),
            format,
            tracks: Vec::new(),
            by_peer: HashMap::new(),
            mix: None,
        };
        (session, dir)
    }

    fn add(session: &mut Session, peer: &str) -> usize {
        session.add_track(peer.into(), peer.into(), false, false).unwrap()
    }

    fn entry(track: u32, chunk: u32, fill: u8) -> Vec<u8> {
        let mut entry = track.to_le_bytes().to_vec();
        entry.extend(chunk.to_le_bytes());
        entry.extend(vec![fill; CHUNK_BYTES]);
        entry
    }

    #[test]
    fn tracks_are_padded_to_one_timeline() {
        let (mut session, dir) = session(Format::Wav);
        let (a, b) = (add(&mut session, "a"), add(&mut session, "b"));
        assert_eq!(add(&mut session, "a"), a, "a rejoin continues the same file");
        // `a` joins late (chunk 3); `b` speaks at chunk 0 and then goes quiet. One push, interleaved.
        let mut body = entry(a as u32, 3, 1);
        body.extend(entry(b as u32, 0, 1));
        body.extend(entry(a as u32, 7, 1));
        write_batch(&session.tracks, &body, 100).unwrap();
        // A stale chunk, an unknown track and a chunk from the future fail; the good entry still lands.
        let mut bad = entry(a as u32, 5, 1);
        bad.extend(entry(9, 0, 1));
        bad.extend(entry(b as u32, 101, 1));
        bad.extend(entry(b as u32, 4, 2));
        assert!(write_batch(&session.tracks, &bad, 100).is_err());
        assert_eq!(session.tracks[b].lock().unwrap().next_chunk, 5);

        let summary = session.finish();
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        assert_eq!(summary.duration_ms, 800);
        for track in &summary.tracks {
            assert_eq!(track.frames, 8 * FRAMES_PER_CHUNK as u64);
            assert_eq!(track.bytes, 44 + 8 * CHUNK_BYTES as u64);
        }
        let a = fs::read(dir.join("01 a.wav")).unwrap();
        assert!(a[44..44 + 3 * CHUNK_BYTES].iter().all(|&b| b == 0));
        assert!(a[44 + 3 * CHUNK_BYTES..44 + 4 * CHUNK_BYTES].iter().all(|&b| b == 1));
        let manifest: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("recording.json")).unwrap()).unwrap();
        assert_eq!(manifest["tracks"].as_array().unwrap().len(), 2);
        assert_eq!(manifest["duration_ms"], 800);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn opus_track_fills_a_late_start() {
        let (mut session, dir) = session(Format::Opus);
        let a = add(&mut session, "a");
        // Joins 30 minutes in.
        session.tracks[a].lock().unwrap().write(18_000, &vec![0u8; CHUNK_BYTES]).unwrap();
        let summary = session.finish();
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        assert_eq!(summary.tracks[0].frames, 18_001 * FRAMES_PER_CHUNK as u64);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn participants_past_the_limit_share_one_mixed_track() {
        let (mut session, dir) = session(Format::Wav);
        let a = add(&mut session, "a");
        let c = session.add_track("c".into(), "Carol".into(), false, true).unwrap();
        let d = session.add_track("d".into(), "Dave".into(), false, true).unwrap();
        assert_ne!(a, c);
        assert_eq!(c, d);
        assert_eq!(session.add_track("c".into(), "Carol".into(), false, true).unwrap(), c);
        write_batch(&session.tracks, &entry(c as u32, 0, 1), 10).unwrap();

        let summary = session.finish();
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        assert_eq!(summary.tracks.len(), 2);
        assert_eq!(summary.tracks[1].mixed, ["Carol", "Dave"]);
        assert!(summary.tracks[1].path.ends_with("02 其他成員（混音）.wav"));
        let manifest: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("recording.json")).unwrap()).unwrap();
        assert!(manifest["tracks"][1]["peer_id"].is_null());
        assert_eq!(manifest["tracks"][1]["mixed"][1]["display_name"], "Dave");
        assert!(manifest["tracks"][0].get("mixed").is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}
