//! Meeting archive on the host. The host picks a folder (the archive); each meeting gets a
//! folder in it, laid out so people can browse it and tools, such as an agent consolidating
//! many meetings, can read it without guessing. `README_TEXT` documents the layout and schemas
//! and is written into the archive.
//!
//! The machine-readable files are the record: `meeting.json` (rewritten as the meeting goes)
//! and `chat.jsonl` (append-only). `chat.md` and the archive's `index.jsonl` derive from them.
//! People are identified by peer id and files by file id across all of them.
//!
//! Shared files are copied one at a time, smallest first, at a capped rate and not at all while
//! the call is struggling, so archiving never takes the call's bandwidth. Files past a size cap
//! wait for the host to ask for them.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, NaiveDate, SecondsFormat, TimeZone};
use meetp2p_p2p::{Pace, RoomEvent};
use meetp2p_protocol::{sanitize_filename, ChatRecord, FileRecord, PeerRole, PeerStatus, PeerSummary};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::watch;

use crate::{ActiveSession, AppState};

pub const STATUS_EVENT: &str = "meetp2p://archive";
const MEETING_SCHEMA: &str = "prismmeet-meeting/1";
const CHAT_SCHEMA: &str = "prismmeet-chat/1";
const INDEX_SCHEMA: &str = "prismmeet-index/1";
const README_MARK: &str = "<!-- prismmeet-archive/1 -->";
/// Shortest gap between progress updates sent to the UI.
const PROGRESS_EVERY: Duration = Duration::from_millis(300);

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

pub struct Archive {
    meeting: Mutex<Option<Meeting>>,
    pace: Arc<Pace>,
    /// Bumped, with `meeting` locked, to drop the copy in flight.
    cancel: watch::Sender<u64>,
    /// A copy worker runs; read and set with `meeting` locked.
    worker: AtomicBool,
}

impl Default for Archive {
    fn default() -> Self {
        Self {
            meeting: Mutex::new(None),
            pace: Arc::new(Pace::default()),
            cancel: watch::channel(0).0,
            worker: AtomicBool::new(false),
        }
    }
}

struct Meeting {
    /// Tells a copy that finishes late whether its meeting is still the one archived here.
    generation: u64,
    root: PathBuf,
    id: String,
    room_name: String,
    host: Person,
    started: DateTime<Local>,
    ended: Option<DateTime<Local>>,
    /// Made once there is something to keep.
    dir: Option<PathBuf>,
    chat: bool,
    files: bool,
    max_bytes: Option<u64>,
    /// Messages and file shares already in the chat log, by message or file id.
    logged: HashSet<String>,
    messages: u64,
    /// Day of the last `chat.md` entry, so it gets a heading per day.
    md_day: Option<NaiveDate>,
    participants: Vec<Participant>,
    shared: Vec<Shared>,
    recordings: Vec<Recording>,
    /// Lowercased names taken in `files/` (Windows names ignore case), copies in flight included.
    taken: HashSet<String>,
    last_progress: Instant,
    /// The last thing that could not be written, for the host to see.
    problem: Option<String>,
}

#[derive(Clone, Serialize)]
struct Person {
    peer_id: String,
    name: String,
}

#[derive(Serialize)]
struct Participant {
    peer_id: String,
    name: String,
    role: &'static str,
    sessions: Vec<Stay>,
}

#[derive(Serialize)]
struct Stay {
    joined_at: String,
    left_at: Option<String>,
}

struct Shared {
    file: FileRecord,
    state: FileState,
    /// In the meeting folder, `/`-separated (`files/notes.txt`), once a name is reserved.
    path: Option<String>,
    sha256: Option<String>,
    transferred: u64,
    /// The host asked for it: copied even past the size cap.
    asked: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum FileState {
    Queued,
    Copying,
    Saved,
    TooLarge,
    Cancelled,
    SavingOff,
    MeetingEnded,
    Failed(String),
}

impl FileState {
    fn ui(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Copying => "copying",
            Self::Saved => "saved",
            Self::TooLarge => "too_large",
            Self::Cancelled => "cancelled",
            Self::SavingOff => "saving_off",
            Self::MeetingEnded => "meeting_ended",
            Self::Failed(_) => "failed",
        }
    }

    /// `status` and `reason` in `meeting.json`.
    fn manifest(&self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Queued | Self::Copying => ("pending", None),
            Self::Saved => ("saved", None),
            Self::TooLarge => ("skipped", Some("too_large")),
            Self::Cancelled => ("skipped", Some("cancelled")),
            Self::SavingOff => ("skipped", Some("saving_off")),
            Self::MeetingEnded => ("skipped", Some("meeting_ended")),
            Self::Failed(_) => ("failed", None),
        }
    }

    /// The host can ask for the file again.
    fn can_fetch(&self) -> bool {
        matches!(self, Self::TooLarge | Self::Cancelled | Self::SavingOff | Self::Failed(_))
    }
}

struct Recording {
    path: String,
    started_at: String,
    ended_at: Option<String>,
}

struct Job {
    generation: u64,
    /// The cancel count when the job started; a newer count drops it.
    epoch: u64,
    file_id: String,
    size: u64,
    dest: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveOptions {
    /// `None` or empty: the default folder.
    root: Option<String>,
    room_name: String,
    chat: bool,
    files: bool,
    /// Cap on the rate of archive copies; `None`: no cap.
    rate_mbps: Option<f64>,
    /// Larger files wait for the host to ask; `None`: no cap.
    max_mb: Option<u64>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveStatus {
    root: String,
    /// The meeting's folder, once made.
    dir: Option<String>,
    /// What the meeting's folder is (or will be) called.
    folder_name: String,
    chat: bool,
    files: bool,
    /// Copies wait while the call is struggling.
    paused: bool,
    messages: u64,
    shared: Vec<SharedStatus>,
    problem: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedStatus {
    file_id: String,
    name: String,
    size_bytes: u64,
    from: String,
    state: &'static str,
    error: Option<String>,
    transferred: u64,
}

/// Sets where and what the host's meeting is saved, and how fast files are copied. Another
/// archive folder ends the meeting's record in the old one and starts one in the new, which
/// gets everything the room has had so far.
#[tauri::command]
pub async fn archive_configure(
    app: AppHandle,
    state: State<'_, AppState>,
    options: ArchiveOptions,
) -> Result<ArchiveStatus, String> {
    let (host, peers, chats, files) = {
        let guard = state.session.read().await;
        let Some(ActiveSession::Host { host, display_name }) = guard.as_ref() else {
            return Err("只有房主可以設定會議存檔".into());
        };
        let (chats, files) = host.history().await;
        let me = Person { peer_id: host.peer_id().to_owned(), name: display_name.clone() };
        (me, host.peers_snapshot().await, chats, files)
    };
    let root = match options.root.filter(|r| !r.trim().is_empty()) {
        Some(root) => PathBuf::from(root),
        None => default_root(&app)?,
    };
    let archive = &state.archive;
    archive.pace.set_rate(options.rate_mbps.filter(|r| *r > 0.0).map(|mbps| (mbps * 125_000.0) as u64));

    let mut guard = lock(&archive.meeting);
    if let Some(mut old) = guard.take_if(|m| m.root != root) {
        archive.cancel_copy();
        old.finish();
    }
    let meeting = guard.get_or_insert_with(|| {
        let mut m = Meeting::new(root, options.room_name, host, Local::now());
        m.sync_peers(&peers, false);
        m
    });
    let chat_on = options.chat && !meeting.chat;
    let files_on = options.files && !meeting.files;
    let files_off = !options.files && meeting.files;
    meeting.chat = options.chat;
    meeting.files = options.files;
    meeting.max_bytes = options.max_mb.map(|mb| mb * 1024 * 1024);

    for file in &files {
        meeting.register(file);
    }
    if files_off {
        for s in &mut meeting.shared {
            match s.state {
                FileState::Queued if !s.asked => s.state = FileState::SavingOff,
                FileState::Copying if !s.asked => {
                    s.state = FileState::SavingOff;
                    archive.cancel_copy();
                }
                _ => {}
            }
        }
    }
    if files_on {
        for i in 0..meeting.shared.len() {
            if meeting.shared[i].state == FileState::SavingOff {
                meeting.queue_by_cap(i);
            }
        }
    }
    meeting.apply_cap();
    if chat_on {
        let result = meeting.log_history(&chats, &files);
        meeting.note_problem("聊天紀錄", result);
    }
    meeting.touch();
    archive.kick(&app, meeting);
    let status = archive.status(meeting);
    drop(guard);
    let _ = app.emit(STATUS_EVENT, &status);
    Ok(status)
}

/// Copies a file the archive skipped (too large, cancelled, failed) now, past the size cap.
#[tauri::command]
pub fn archive_fetch(app: AppHandle, state: State<'_, AppState>, file_id: String) -> Result<(), String> {
    state.archive.update(&app, |archive, m| {
        let i = m.shared.iter().position(|s| s.file.file_id == file_id).ok_or("找不到這個檔案")?;
        if !m.shared[i].state.can_fetch() {
            return Ok(());
        }
        m.shared[i].asked = true;
        m.queue(i);
        m.touch();
        archive.kick(&app, m);
        Ok(())
    })
}

/// Stops copying a file; the host can fetch it later.
#[tauri::command]
pub fn archive_cancel(app: AppHandle, state: State<'_, AppState>, file_id: String) -> Result<(), String> {
    state.archive.update(&app, |archive, m| {
        let s = m.shared.iter_mut().find(|s| s.file.file_id == file_id).ok_or("找不到這個檔案")?;
        match s.state {
            FileState::Queued => s.state = FileState::Cancelled,
            FileState::Copying => {
                s.state = FileState::Cancelled;
                archive.cancel_copy();
            }
            _ => return Ok(()),
        }
        m.touch();
        Ok(())
    })
}

/// Holds archive copies while the call is struggling.
#[tauri::command]
pub fn archive_set_paused(app: AppHandle, state: State<'_, AppState>, paused: bool) {
    if state.archive.pace.is_paused() != paused {
        state.archive.pace.set_paused(paused);
        let _ = state.archive.update(&app, |_, _| Ok(()));
    }
}

#[tauri::command]
pub async fn archive_pick_root(current: Option<String>) -> Option<String> {
    let mut dialog = rfd::AsyncFileDialog::new().set_title("選擇會議存檔資料夾");
    if let Some(dir) = current.filter(|d| Path::new(d).is_dir()) {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_folder().await.map(|f| f.path().to_string_lossy().into_owned())
}

/// Opens the meeting's folder, or the archive folder before anything was saved.
#[tauri::command]
pub fn archive_reveal(state: State<'_, AppState>) -> Result<(), String> {
    let dir = {
        let guard = lock(&state.archive.meeting);
        let meeting = guard.as_ref().ok_or("沒有設定會議存檔")?;
        meeting.dir.clone().unwrap_or_else(|| meeting.root.clone())
    };
    fs::create_dir_all(&dir).and_then(|()| reveal(&dir)).map_err(|e| format!("無法開啟資料夾：{e}"))
}

impl Archive {
    /// Keeps what the room just did, if the host archives the meeting.
    pub fn on_room_event(&self, app: &AppHandle, event: &RoomEvent) {
        let mut guard = lock(&self.meeting);
        let Some(m) = guard.as_mut() else { return };
        match event {
            RoomEvent::PeersUpdated { peers } => {
                if !m.sync_peers(peers, true) {
                    return;
                }
            }
            RoomEvent::ChatReceived { msg_id, from_peer_id, display_name, text, timestamp_ms } => {
                if !m.chat {
                    return;
                }
                let chat = ChatRecord {
                    msg_id: msg_id.clone(),
                    from_peer_id: from_peer_id.clone(),
                    display_name: display_name.clone(),
                    text: text.clone(),
                    timestamp_ms: *timestamp_ms,
                };
                let result = m.log_chat(&chat);
                m.note_problem("聊天紀錄", result);
            }
            RoomEvent::FileAnnounced { file_id, from_peer_id, display_name, filename, size_bytes, timestamp_ms } => {
                let file = FileRecord {
                    file_id: file_id.clone(),
                    from_peer_id: from_peer_id.clone(),
                    display_name: display_name.clone(),
                    filename: filename.clone(),
                    size_bytes: *size_bytes,
                    timestamp_ms: *timestamp_ms,
                };
                if !m.register(&file) {
                    return;
                }
                if m.chat {
                    let result = m.log_file(&file);
                    m.note_problem("聊天紀錄", result);
                }
                self.kick(app, m);
            }
            _ => return,
        }
        m.touch();
        let status = self.status(m);
        drop(guard);
        let _ = app.emit(STATUS_EVENT, &status);
    }

    /// A new folder for one recording: `recordings/<HHMMSS>` in the meeting's folder when the
    /// host archives the meeting, else a folder of its own in the default place.
    pub fn recording_dir(&self, app: &AppHandle, room_name: &str, stamp: &str) -> Result<PathBuf, String> {
        let mut guard = lock(&self.meeting);
        let Some(m) = guard.as_mut() else {
            let name = safe_name(&format!("{stamp} {room_name}"), 80, "recording");
            return create_unique_dir(&default_root(app)?, &name).map_err(|e| format!("無法建立錄音資料夾：{e}"));
        };
        let now = Local::now();
        let made = m
            .ensure_dir()
            .and_then(|dir| create_unique_dir(&dir.join("recordings"), &now.format("%H%M%S").to_string()));
        let dir = made.map_err(|e| format!("無法建立錄音資料夾：{e}"))?;
        let path = format!("recordings/{}", dir.file_name().unwrap_or_default().to_string_lossy());
        if m.chat {
            let line = json!({ "ts": iso(now), "type": "recording_start", "path": path });
            let md = format!("{} · 開始錄音（[{path}](<{path}/>)）", now.format("%H:%M:%S"));
            let result = m.write_chat(now, &line, &md);
            m.note_problem("聊天紀錄", result);
        }
        m.recordings.push(Recording { path, started_at: iso(now), ended_at: None });
        m.touch();
        Ok(dir)
    }

    /// A recording made by [`Self::recording_dir`] finished.
    pub fn recording_stopped(&self, dir: &Path) {
        let mut guard = lock(&self.meeting);
        let Some(m) = guard.as_mut() else { return };
        let Some(meeting_dir) = m.dir.clone() else { return };
        let Some(rec) = m.recordings.iter_mut().find(|r| meeting_dir.join(&r.path) == dir) else { return };
        let now = Local::now();
        rec.ended_at = Some(iso(now));
        let path = rec.path.clone();
        if m.chat {
            let line = json!({ "ts": iso(now), "type": "recording_stop", "path": path });
            let result = m.write_chat(now, &line, &format!("{} · 停止錄音", now.format("%H:%M:%S")));
            m.note_problem("聊天紀錄", result);
        }
        m.touch();
    }

    /// The meeting is over, or this app stopped hosting it: its record is finished and the
    /// archive's index rebuilt.
    pub fn close(&self) {
        let mut guard = lock(&self.meeting);
        if let Some(mut m) = guard.take() {
            self.cancel_copy();
            m.finish();
        }
        self.pace.set_paused(false);
    }

    fn update(
        &self,
        app: &AppHandle,
        change: impl FnOnce(&Self, &mut Meeting) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut guard = lock(&self.meeting);
        let m = guard.as_mut().ok_or("沒有設定會議存檔")?;
        change(self, m)?;
        let status = self.status(m);
        drop(guard);
        let _ = app.emit(STATUS_EVENT, &status);
        Ok(())
    }

    fn status(&self, m: &Meeting) -> ArchiveStatus {
        ArchiveStatus {
            root: m.root.to_string_lossy().into_owned(),
            dir: m.dir.as_ref().map(|d| d.to_string_lossy().into_owned()),
            folder_name: m.folder_name(),
            chat: m.chat,
            files: m.files,
            paused: self.pace.is_paused(),
            messages: m.messages,
            shared: m
                .shared
                .iter()
                .map(|s| SharedStatus {
                    file_id: s.file.file_id.clone(),
                    name: s.file.filename.clone(),
                    size_bytes: s.file.size_bytes,
                    from: s.file.display_name.clone(),
                    state: s.state.ui(),
                    error: match &s.state {
                        FileState::Failed(e) => Some(e.clone()),
                        _ => None,
                    },
                    transferred: s.transferred,
                })
                .collect(),
            problem: m.problem.clone(),
        }
    }

    /// Drops the copy in flight. Call with `meeting` locked, after setting the file's state.
    fn cancel_copy(&self) {
        self.cancel.send_modify(|n| *n += 1);
    }

    /// Starts the copy worker if a file waits and none runs. Call with `meeting` locked.
    fn kick(&self, app: &AppHandle, m: &Meeting) {
        if m.shared.iter().any(|s| s.state == FileState::Queued) && !self.worker.swap(true, Ordering::SeqCst) {
            tauri::async_runtime::spawn(copy_files(app.clone()));
        }
    }

    fn progress(&self, app: &AppHandle, job: &Job, bytes: u64) {
        let mut guard = lock(&self.meeting);
        let Some(m) = guard.as_mut().filter(|m| m.generation == job.generation) else { return };
        if let Some(s) = m.shared.iter_mut().find(|s| s.file.file_id == job.file_id) {
            s.transferred = bytes;
        }
        if m.last_progress.elapsed() >= PROGRESS_EVERY {
            m.last_progress = Instant::now();
            let status = self.status(m);
            drop(guard);
            let _ = app.emit(STATUS_EVENT, &status);
        }
    }
}

/// Copies queued files one at a time, until none is left.
async fn copy_files(app: AppHandle) {
    let state = app.state::<AppState>();
    let archive = &state.archive;
    loop {
        let job = {
            let mut guard = lock(&archive.meeting);
            let epoch = *archive.cancel.borrow();
            let job = guard.as_mut().and_then(|m| m.next_job(epoch));
            if job.is_none() {
                archive.worker.store(false, Ordering::SeqCst);
            }
            job
        };
        let Some(job) = job else { return };
        let outcome = copy_one(&app, archive, &job).await;

        let mut guard = lock(&archive.meeting);
        let Some(m) = guard.as_mut().filter(|m| m.generation == job.generation) else { continue };
        let Some(s) = m.shared.iter_mut().find(|s| s.file.file_id == job.file_id) else { continue };
        // A cancelled copy already has the state its canceller gave it.
        if s.state == FileState::Copying {
            match outcome {
                Some(Ok(sha256)) => {
                    s.state = FileState::Saved;
                    s.sha256 = Some(sha256);
                    s.transferred = s.file.size_bytes;
                }
                Some(Err(e)) => {
                    tracing::warn!(file = s.file.filename, "archive copy failed: {e}");
                    s.state = FileState::Failed(e);
                }
                None => s.state = FileState::Cancelled,
            }
        }
        m.touch();
        let status = archive.status(m);
        drop(guard);
        let _ = app.emit(STATUS_EVENT, &status);
    }
}

/// `None`: cancelled. Otherwise the copy's SHA-256, or why it failed.
async fn copy_one(app: &AppHandle, archive: &Archive, job: &Job) -> Option<Result<String, String>> {
    let host = {
        let state = app.state::<AppState>();
        let guard = state.session.read().await;
        match guard.as_ref() {
            Some(ActiveSession::Host { host, .. }) => Some(host.clone()),
            _ => None,
        }
    };
    let Some(host) = host else { return Some(Err("已不是房主".into())) };
    let mut cancelled = archive.cancel.subscribe();
    let copy = host.save_file_copy(&job.file_id, job.size, &job.dest, &archive.pace, |bytes| {
        archive.progress(app, job, bytes)
    });
    tokio::select! {
        result = copy => {
            if let Err(e) = result {
                return Some(Err(e.to_string()));
            }
        }
        // The watch guard `wait_for` returns must not live past this point: it is not `Send`.
        _ = async { cancelled.wait_for(|n| *n != job.epoch).await.is_ok() } => {
            let mut part = job.dest.as_os_str().to_owned();
            part.push(".part");
            let _ = tokio::fs::remove_file(PathBuf::from(part)).await;
            return None;
        }
    }
    let dest = job.dest.clone();
    let hashed = tauri::async_runtime::spawn_blocking(move || sha256_file(&dest)).await;
    Some(match hashed {
        Ok(Ok(hex)) => Ok(hex),
        Ok(Err(e)) => Err(format!("無法讀取存好的檔案：{e}")),
        Err(e) => Err(e.to_string()),
    })
}

impl Meeting {
    fn new(root: PathBuf, room_name: String, host: Person, started: DateTime<Local>) -> Self {
        let short: String = host.peer_id.chars().filter(char::is_ascii_alphanumeric).take(8).collect();
        Self {
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
            root,
            id: format!("{}-{short}", started.format("%Y%m%dT%H%M%S")),
            room_name,
            host,
            started,
            ended: None,
            dir: None,
            chat: false,
            files: false,
            max_bytes: None,
            logged: HashSet::new(),
            messages: 0,
            md_day: None,
            participants: Vec::new(),
            shared: Vec::new(),
            recordings: Vec::new(),
            taken: HashSet::new(),
            last_progress: Instant::now(),
            problem: None,
        }
    }

    fn folder_name(&self) -> String {
        safe_name(&format!("{}_{}", self.started.format("%Y-%m-%d_%H%M"), self.room_name), 80, "meeting")
    }

    /// Something is worth a folder: saving is on and someone else came, or anything was said,
    /// shared or recorded.
    fn worth_keeping(&self) -> bool {
        !self.recordings.is_empty()
            || ((self.chat || self.files) && (self.participants.len() > 1 || self.messages > 0 || !self.shared.is_empty()))
    }

    fn ensure_dir(&mut self) -> io::Result<PathBuf> {
        if let Some(dir) = &self.dir {
            return Ok(dir.clone());
        }
        let dir = create_unique_dir(&self.root, &self.folder_name())?;
        fs::create_dir_all(dir.join("notes"))?;
        self.dir = Some(dir.clone());
        if let Err(e) = write_readme(&self.root) {
            tracing::warn!("archive README: {e}");
        }
        self.save()?;
        if let Err(e) = write_index(&self.root) {
            tracing::warn!("archive index: {e}");
        }
        Ok(dir)
    }

    /// Makes the folder once it is worth it, and brings `meeting.json` up to date.
    fn touch(&mut self) {
        if self.dir.is_none() && !self.worth_keeping() {
            return;
        }
        let result = self.ensure_dir().and_then(|_| self.save());
        self.note_problem("meeting.json", result);
    }

    fn note_problem(&mut self, what: &str, result: io::Result<()>) {
        if let Err(e) = result {
            tracing::warn!("archive {what}: {e}");
            self.problem = Some(format!("{what}無法寫入：{e}"));
        }
    }

    /// Opens and closes stays from the room's member list; returns whether anything changed.
    fn sync_peers(&mut self, peers: &[PeerSummary], log: bool) -> bool {
        let now = Local::now();
        let at = iso(now);
        let here: Vec<&PeerSummary> = peers.iter().filter(|p| p.status == PeerStatus::Admitted).collect();
        let mut joined = Vec::new();
        for p in &here {
            match self.participants.iter_mut().find(|x| x.peer_id == p.peer_id) {
                Some(x) => {
                    x.name = p.display_name.clone();
                    if x.sessions.last().is_none_or(|s| s.left_at.is_some()) {
                        x.sessions.push(Stay { joined_at: at.clone(), left_at: None });
                        joined.push((x.peer_id.clone(), x.name.clone()));
                    }
                }
                None => {
                    self.participants.push(Participant {
                        peer_id: p.peer_id.clone(),
                        name: p.display_name.clone(),
                        role: if p.role == PeerRole::Host { "host" } else { "guest" },
                        sessions: vec![Stay { joined_at: at.clone(), left_at: None }],
                    });
                    joined.push((p.peer_id.clone(), p.display_name.clone()));
                }
            }
        }
        let mut left = Vec::new();
        for x in &mut self.participants {
            let gone = x.peer_id != self.host.peer_id && !here.iter().any(|p| p.peer_id == x.peer_id);
            if let Some(stay) = x.sessions.last_mut().filter(|s| s.left_at.is_none() && gone) {
                stay.left_at = Some(at.clone());
                left.push((x.peer_id.clone(), x.name.clone()));
            }
        }
        if log && self.chat {
            let lines = joined
                .iter()
                .map(|p| ("join", "加入會議", p))
                .chain(left.iter().map(|p| ("leave", "離開會議", p)));
            let mut result = Ok(());
            for (kind, words, (peer_id, name)) in lines {
                let line = json!({ "ts": at, "type": kind, "peer_id": peer_id, "name": name });
                let md = format!("{} · {name} {words}", now.format("%H:%M:%S"));
                result = result.and(self.write_chat(now, &line, &md));
            }
            self.note_problem("聊天紀錄", result);
        }
        !joined.is_empty() || !left.is_empty()
    }

    /// Adds a shared file the meeting has not seen; queues it if files are saved and it fits.
    fn register(&mut self, file: &FileRecord) -> bool {
        if self.shared.iter().any(|s| s.file.file_id == file.file_id) {
            return false;
        }
        self.shared.push(Shared {
            file: file.clone(),
            state: FileState::SavingOff,
            path: None,
            sha256: None,
            transferred: 0,
            asked: false,
        });
        if self.files {
            self.queue_by_cap(self.shared.len() - 1);
        }
        true
    }

    fn fits(&self, size: u64) -> bool {
        self.max_bytes.is_none_or(|max| size <= max)
    }

    fn queue_by_cap(&mut self, i: usize) {
        if self.fits(self.shared[i].file.size_bytes) {
            self.queue(i);
        } else {
            self.shared[i].state = FileState::TooLarge;
        }
    }

    /// Queues a file and reserves its name in `files/`.
    fn queue(&mut self, i: usize) {
        if self.shared[i].path.is_none() {
            let dir = match self.ensure_dir() {
                Ok(dir) => dir.join("files"),
                Err(e) => {
                    self.shared[i].state = FileState::Failed(format!("無法建立會議資料夾：{e}"));
                    return;
                }
            };
            let wanted = sanitize_filename(&safe_name(&self.shared[i].file.filename, 120, "file"));
            let name = free_name(&dir, &wanted, &self.taken);
            self.taken.insert(name.to_lowercase());
            self.shared[i].path = Some(format!("files/{name}"));
        }
        self.shared[i].state = FileState::Queued;
        self.shared[i].transferred = 0;
    }

    /// After the cap changed: files waiting only for it move to the side they now fall on.
    fn apply_cap(&mut self) {
        for i in 0..self.shared.len() {
            let fits = self.fits(self.shared[i].file.size_bytes);
            match self.shared[i].state {
                FileState::Queued if !fits && !self.shared[i].asked => self.shared[i].state = FileState::TooLarge,
                FileState::TooLarge if fits && self.files => self.queue(i),
                _ => {}
            }
        }
    }

    /// Marks the next file (asked-for first, then smallest) as copying.
    fn next_job(&mut self, epoch: u64) -> Option<Job> {
        let dir = self.dir.clone()?;
        let generation = self.generation;
        loop {
            let s = self
                .shared
                .iter_mut()
                .filter(|s| s.state == FileState::Queued)
                .min_by_key(|s| (!s.asked, s.file.size_bytes))?;
            let Some(path) = s.path.clone() else {
                s.state = FileState::Failed("沒有存放位置".into());
                continue;
            };
            let dest = dir.join(&path);
            if let Some(parent) = dest.parent()
                && let Err(e) = fs::create_dir_all(parent)
            {
                s.state = FileState::Failed(format!("無法建立資料夾：{e}"));
                continue;
            }
            s.state = FileState::Copying;
            s.transferred = 0;
            return Some(Job { generation, epoch, file_id: s.file.file_id.clone(), size: s.file.size_bytes, dest });
        }
    }

    /// Ends the record: open stays close, unfinished copies are marked, the index is rebuilt.
    fn finish(&mut self) {
        let now = Local::now();
        self.ended = Some(now);
        for stay in self.participants.iter_mut().filter_map(|p| p.sessions.last_mut()) {
            stay.left_at.get_or_insert_with(|| iso(now));
        }
        for s in &mut self.shared {
            if matches!(s.state, FileState::Queued | FileState::Copying) {
                s.state = FileState::MeetingEnded;
            }
        }
        if self.dir.is_some() {
            if let Err(e) = self.save() {
                tracing::warn!("archive meeting.json: {e}");
            }
            if let Err(e) = write_index(&self.root) {
                tracing::warn!("archive index: {e}");
            }
        }
    }

    /// Writes the chat and file shares the room had before the log was on, oldest first.
    fn log_history(&mut self, chats: &[ChatRecord], files: &[FileRecord]) -> io::Result<()> {
        enum Entry<'a> {
            Chat(&'a ChatRecord),
            File(&'a FileRecord),
        }
        let mut entries: Vec<(u64, Entry)> = chats
            .iter()
            .map(|c| (c.timestamp_ms, Entry::Chat(c)))
            .chain(files.iter().map(|f| (f.timestamp_ms, Entry::File(f))))
            .collect();
        entries.sort_by_key(|(at, _)| *at);
        for (_, entry) in entries {
            match entry {
                Entry::Chat(c) => self.log_chat(c)?,
                Entry::File(f) => self.log_file(f)?,
            }
        }
        Ok(())
    }

    fn log_chat(&mut self, chat: &ChatRecord) -> io::Result<()> {
        if chat.msg_id.is_empty() || self.logged.contains(&chat.msg_id) {
            return Ok(());
        }
        let at = local_time(chat.timestamp_ms);
        let line = json!({
            "ts": iso(at),
            "type": "message",
            "id": chat.msg_id,
            "peer_id": chat.from_peer_id,
            "name": chat.display_name,
            "text": chat.text,
        });
        // A backslash at a line's end is a Markdown line break.
        let text = chat.text.trim_end().replace("\r\n", "\n").replace('\n', "\\\n");
        let md = format!("**{} {}**：{text}", at.format("%H:%M:%S"), chat.display_name);
        self.write_chat(at, &line, &md)?;
        self.logged.insert(chat.msg_id.clone());
        self.messages += 1;
        Ok(())
    }

    fn log_file(&mut self, file: &FileRecord) -> io::Result<()> {
        if self.logged.contains(&file.file_id) {
            return Ok(());
        }
        let at = local_time(file.timestamp_ms);
        let path = self.shared.iter().find(|s| s.file.file_id == file.file_id).and_then(|s| s.path.clone());
        let line = json!({
            "ts": iso(at),
            "type": "file",
            "file_id": file.file_id,
            "peer_id": file.from_peer_id,
            "name": file.display_name,
            "file_name": file.filename,
            "size_bytes": file.size_bytes,
            "path": path,
        });
        let shown = match &path {
            Some(path) => format!("[{}](<{path}>)", file.filename),
            None => format!("「{}」", file.filename),
        };
        let md = format!(
            "{} · {} 分享了檔案 {shown}（{}）",
            at.format("%H:%M:%S"),
            file.display_name,
            human_size(file.size_bytes)
        );
        self.write_chat(at, &line, &md)?;
        self.logged.insert(file.file_id.clone());
        Ok(())
    }

    /// Appends one entry to `chat.jsonl` and its reading form to `chat.md`.
    fn write_chat(&mut self, at: DateTime<Local>, line: &Value, md: &str) -> io::Result<()> {
        let dir = self.ensure_dir()?;
        append(&dir.join("chat.jsonl"), &format!("{line}\n"))?;
        let md_path = dir.join("chat.md");
        let mut out = String::new();
        if !md_path.exists() {
            out.push_str(&format!(
                "# {} 聊天紀錄\n\n- 開始：{}\n- 房主：{}\n- 原始資料：chat.jsonl（每行一筆）\n",
                self.room_name,
                self.started.format("%Y-%m-%d %H:%M"),
                self.host.name
            ));
            self.md_day = None;
        }
        let day = at.date_naive();
        if self.md_day != Some(day) {
            out.push_str(&format!("\n## {}\n", day.format("%Y-%m-%d")));
            self.md_day = Some(day);
        }
        out.push_str(&format!("\n{md}\n"));
        append(&md_path, &out)
    }

    fn save(&self) -> io::Result<()> {
        let Some(dir) = &self.dir else { return Ok(()) };
        let chat = dir.join("chat.jsonl").exists().then(|| {
            json!({ "schema": CHAT_SCHEMA, "jsonl": "chat.jsonl", "markdown": "chat.md", "messages": self.messages })
        });
        let files: Vec<Value> = self.shared.iter().map(Shared::manifest).collect();
        let recordings: Vec<Value> = self
            .recordings
            .iter()
            .map(|r| json!({ "path": r.path, "started_at": r.started_at, "ended_at": r.ended_at }))
            .collect();
        let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned());
        let manifest = json!({
            "schema": MEETING_SCHEMA,
            "id": self.id,
            "room_name": self.room_name,
            "folder": folder,
            "started_at": iso(self.started),
            "ended_at": self.ended.map(iso),
            "host": self.host,
            "saving": { "chat": self.chat, "files": self.files, "max_file_bytes": self.max_bytes },
            "participants": self.participants,
            "chat": chat,
            "files": files,
            "recordings": recordings,
            "notes": "notes/",
        });
        let text = serde_json::to_string_pretty(&manifest).map_err(io::Error::other)?;
        write_atomic(&dir.join("meeting.json"), &format!("{text}\n"))
    }
}

impl Shared {
    fn manifest(&self) -> Value {
        let (status, reason) = self.state.manifest();
        let error = match &self.state {
            FileState::Failed(e) => Some(e.as_str()),
            _ => None,
        };
        let path = (self.state == FileState::Saved).then_some(self.path.as_deref()).flatten();
        json!({
            "file_id": self.file.file_id,
            "name": self.file.filename,
            "shared_by": { "peer_id": self.file.from_peer_id, "name": self.file.display_name },
            "shared_at": iso(local_time(self.file.timestamp_ms)),
            "size_bytes": self.file.size_bytes,
            "status": status,
            "reason": reason,
            "error": error,
            "path": path,
            "sha256": self.sha256,
        })
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn iso(at: DateTime<Local>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, false)
}

fn local_time(ms: u64) -> DateTime<Local> {
    Local.timestamp_millis_opt(ms as i64).single().unwrap_or_else(Local::now)
}

fn append(path: &Path, text: &str) -> io::Result<()> {
    OpenOptions::new().create(true).append(true).open(path)?.write_all(text.as_bytes())
}

/// Readers never see a half-written file: write beside it, then swap it in.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Rebuilds `index.jsonl` from every meeting folder's `meeting.json`, oldest first. It is
/// derived data: a crash, or a folder moved by hand, is set right the next time.
fn write_index(root: &Path) -> io::Result<()> {
    let mut rows: Vec<(String, Value)> = Vec::new();
    for entry in fs::read_dir(root)?.flatten() {
        let Ok(text) = fs::read_to_string(entry.path().join("meeting.json")) else { continue };
        let Ok(m) = serde_json::from_str::<Value>(&text) else { continue };
        if m["schema"] != MEETING_SCHEMA {
            continue;
        }
        let names: Vec<&Value> = m["participants"].as_array().into_iter().flatten().map(|p| &p["name"]).collect();
        let files_saved = m["files"].as_array().into_iter().flatten().filter(|f| f["status"] == "saved").count();
        let started = m["started_at"].as_str().unwrap_or_default().to_owned();
        let row = json!({
            "schema": INDEX_SCHEMA,
            "id": m["id"],
            "folder": entry.file_name().to_string_lossy(),
            "room_name": m["room_name"],
            "started_at": m["started_at"],
            "ended_at": m["ended_at"],
            "host": m["host"]["name"],
            "participants": names,
            "messages": m["chat"]["messages"].as_u64().unwrap_or(0),
            "files_saved": files_saved,
            "recordings": m["recordings"].as_array().map_or(0, Vec::len),
        });
        rows.push((started, row));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let text: String = rows.iter().map(|(_, row)| format!("{row}\n")).collect();
    write_atomic(&root.join("index.jsonl"), &text)
}

/// Writes the archive's README unless someone replaced it with their own.
fn write_readme(root: &Path) -> io::Result<()> {
    let path = root.join("README.md");
    match fs::read_to_string(&path) {
        Ok(text) if !text.starts_with(README_MARK) || text == README_TEXT => Ok(()),
        _ => write_atomic(&path, README_TEXT),
    }
}

const README_TEXT: &str = r#"<!-- prismmeet-archive/1 -->
# PrismMeet 會議存檔

這個資料夾由 PrismMeet 產生：每場會議一個資料夾，給人瀏覽，也給程式和 AI agent 讀取、彙整。
這份說明會隨 PrismMeet 更新；要改成自己的說明，請刪掉第一行的標記，PrismMeet 就不會再覆寫。

## 從哪裡開始讀

1. `index.jsonl`：每場會議一行，依開始時間排序。由各會議的 `meeting.json` 產生，可以隨時重建。
2. 各會議的 `meeting.json`：這場會議的完整資料，是正本。
3. 需要內容時再讀 `chat.jsonl`、`files/`、`recordings/`。

## 結構

```text
README.md
index.jsonl
2026-12-14_1530_<會議名稱>/
  meeting.json     這場會議的總表（prismmeet-meeting/1）
  chat.jsonl       聊天與事件，一行一筆、只會往後加（prismmeet-chat/1）
  chat.md          chat.jsonl 的閱讀版
  files/           成員分享的檔案，保留原檔名，同名時加 (2)
  recordings/
    154210/        每次錄音一個資料夾，名稱是開始時間（時分秒）
      recording.json   這次錄音的軌道清單（prismmeet-recording/1）
      01 Alice.opus    每人一軌，同一條時間軸，可以直接疊在一起
  notes/           留給整理工具寫摘要、逐字稿、待辦；PrismMeet 不會更動
```

## 共通規則

- 時間都是 ISO 8601 並帶時區，例如 `2026-12-14T15:30:05+08:00`。
- 人用 `peer_id`、檔案用 `file_id` 識別，所有檔案用同一組 ID；名字可能重複或改變。
- 路徑都相對於該場會議的資料夾，用 `/` 分隔。
- `ended_at` 是 null：會議還在進行，或程式沒有正常結束。
- 每個 JSON 都有 `schema` 欄位；格式改版時版本號會變。

## meeting.json（prismmeet-meeting/1）

- `id`、`room_name`、`folder`、`started_at`、`ended_at`
- `host`：`{peer_id, name}`
- `saving`：存檔設定 `{chat, files, max_file_bytes}`；`max_file_bytes` 是 null 表示不限大小
- `participants[]`：`{peer_id, name, role, sessions[]}`
  - `role`：`host` 或 `guest`
  - `sessions[]`：每次在場的 `{joined_at, left_at}`；開始存檔前就在場的人，`joined_at` 是開始存檔的時間
- `chat`：`{schema, jsonl, markdown, messages}`；沒有存聊天時是 null
- `files[]`：`{file_id, name, shared_by: {peer_id, name}, shared_at, size_bytes, status, reason, error, path, sha256}`
  - `status`：`saved` 已存、`pending` 還在下載、`skipped` 沒存、`failed` 失敗（原因在 `error`）
  - `reason`（`skipped` 時）：`too_large` 超過大小上限、`cancelled` 房主取消、`saving_off` 當時沒有開啟存檔案、`meeting_ended` 會議結束前沒下載完
  - `path`：只有 `saved` 才有
- `recordings[]`：`{path, started_at, ended_at}`

## chat.jsonl（prismmeet-chat/1）

每行一個 JSON，用 `type` 區分：

- `message`：`{ts, id, peer_id, name, text}`
- `file`：`{ts, file_id, peer_id, name, file_name, size_bytes, path}`；`path` 是預定的存放位置，有沒有存好以 `meeting.json` 為準
- `join`、`leave`：`{ts, peer_id, name}`
- `recording_start`、`recording_stop`：`{ts, path}`

## index.jsonl（prismmeet-index/1）

每行：`{schema, id, folder, room_name, started_at, ended_at, host, participants, messages, files_saved, recordings}`，其中 `participants` 是名字清單。
"#;

/// `name`, or `name (2)`, `name (3)`… before the extension, free on disk and not taken.
fn free_name(dir: &Path, name: &str, taken: &HashSet<String>) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let free = |n: &str| {
        let part = format!("{n}.part");
        !taken.contains(&n.to_lowercase()) && !dir.join(n).exists() && !dir.join(part).exists()
    };
    if free(name) {
        return name.to_owned();
    }
    (2..)
        .map(|i| format!("{stem} ({i}){ext}"))
        .find(|n| free(n))
        .expect("an unbounded range always finds a free name")
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1024.0;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit])
}

/// `PRISMMEET_RECORDINGS_DIR` (for test tools), else `Documents/PrismMeet`.
pub fn default_root(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("PRISMMEET_RECORDINGS_DIR") {
        return Ok(dir.into());
    }
    let paths = app.path();
    let base = paths
        .document_dir()
        .or_else(|_| paths.app_data_dir())
        .map_err(|e| format!("找不到可存放會議紀錄的資料夾：{e}"))?;
    Ok(base.join("PrismMeet"))
}

pub fn create_unique_dir(root: &Path, name: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(root)?;
    for n in 1..1000 {
        let dir = if n == 1 { root.join(name) } else { root.join(format!("{name} ({n})")) };
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("too many folders with the same name"))
}

/// A file or folder name safe on every desktop OS, cut to `max_chars`.
pub fn safe_name(raw: &str, max_chars: usize, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .take(max_chars)
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() { fallback.to_owned() } else { trimmed.to_owned() }
}

/// Opens a folder in the system file manager.
pub fn reveal(dir: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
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

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("prismmeet-archive-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn free_names_skip_files_and_copies_in_flight() {
        let dir = temp_dir("names");
        fs::write(dir.join("report.pdf"), b"x").unwrap();
        fs::write(dir.join("report (2).pdf.part"), b"x").unwrap();
        let mut taken = HashSet::new();
        taken.insert("report (3).pdf".to_owned());
        assert_eq!(free_name(&dir, "report.pdf", &taken), "report (4).pdf");
        assert_eq!(free_name(&dir, "notes", &taken), "notes");
        assert_eq!(free_name(&dir, ".env", &taken), ".env");
        fs::write(dir.join("README"), b"x").unwrap();
        assert_eq!(free_name(&dir, "readme", &taken), if cfg!(windows) { "readme (2)" } else { "readme" });
    }

    #[test]
    fn sizes_read_like_a_file_manager() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(2_500_000), "2.4 MB");
        assert_eq!(human_size(5 * 1024 * 1024 * 1024), "5.0 GB");
    }

    fn peer(id: &str, name: &str, role: PeerRole) -> PeerSummary {
        PeerSummary {
            peer_id: id.into(),
            display_name: name.into(),
            role,
            status: PeerStatus::Admitted,
            join_seq: 0,
            relay_url: None,
        }
    }

    fn at(day: u32, h: u32, m: u32) -> u64 {
        Local.with_ymd_and_hms(2026, 12, day, h, m, 0).unwrap().timestamp_millis() as u64
    }

    fn chat(id: &str, name: &str, text: &str, ms: u64) -> ChatRecord {
        ChatRecord {
            msg_id: id.into(),
            from_peer_id: format!("peer-{name}"),
            display_name: name.into(),
            text: text.into(),
            timestamp_ms: ms,
        }
    }

    fn file(id: &str, name: &str, size: u64, ms: u64) -> FileRecord {
        FileRecord {
            file_id: id.into(),
            from_peer_id: "peer-Bob".into(),
            display_name: "Bob".into(),
            filename: name.into(),
            size_bytes: size,
            timestamp_ms: ms,
        }
    }

    fn meeting(root: &Path) -> Meeting {
        let started = Local.with_ymd_and_hms(2026, 12, 14, 23, 58, 0).unwrap();
        let host = Person { peer_id: "peer-Alice".into(), name: "Alice".into() };
        let mut m = Meeting::new(root.to_path_buf(), "Q4: 規劃".into(), host, started);
        m.chat = true;
        m.files = true;
        m.max_bytes = Some(200 * 1024 * 1024);
        m.sync_peers(&[peer("peer-Alice", "Alice", PeerRole::Host)], false);
        m
    }

    #[test]
    fn a_host_alone_leaves_no_folder() {
        let root = temp_dir("alone");
        let mut m = meeting(&root);
        m.touch();
        assert!(m.dir.is_none());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn the_record_reads_the_same_for_people_and_tools() {
        let root = temp_dir("record");
        let mut m = meeting(&root);
        let bob = peer("peer-Bob", "Bob", PeerRole::Guest);
        let alice = peer("peer-Alice", "Alice", PeerRole::Host);
        assert!(m.sync_peers(&[alice.clone(), bob], true));
        m.touch();
        let dir = m.dir.clone().expect("a guest makes the meeting worth a folder");
        assert_eq!(dir.file_name().unwrap(), "2026-12-14_2358_Q4_ 規劃");
        assert!(dir.join("notes").is_dir());

        let small = file("file-1", "plan.pdf", 2_500_000, at(14, 23, 59));
        let huge = file("file-2", "video.mp4", 300 * 1024 * 1024, at(14, 23, 59));
        let same_name = file("file-3", "PLAN.pdf", 10, at(15, 0, 2));
        m.register(&small);
        m.register(&huge);
        m.register(&same_name);
        let chats = [chat("msg-1", "Alice", "大家好\n第二行", at(14, 23, 58)), chat("msg-2", "Bob", "明天見", at(15, 0, 1))];
        m.log_history(&chats, &[small.clone(), huge.clone(), same_name.clone()]).unwrap();
        // Replays (a reconfigure, the live event for a message already in history) add nothing.
        m.log_chat(&chats[1]).unwrap();
        m.log_file(&small).unwrap();
        assert!(!m.register(&small));
        m.sync_peers(&[alice], true);
        m.touch();

        let states: Vec<_> = m.shared.iter().map(|s| (s.state.ui(), s.path.clone())).collect();
        assert_eq!(
            states,
            [
                ("queued", Some("files/plan.pdf".to_owned())),
                ("too_large", None),
                ("queued", Some("files/PLAN (2).pdf".to_owned())),
            ]
        );
        // Smallest first.
        let job = m.next_job(0).unwrap();
        assert_eq!(job.file_id, "file-3");
        assert!(dir.join("files").is_dir());

        let jsonl = fs::read_to_string(dir.join("chat.jsonl")).unwrap();
        let lines: Vec<Value> = jsonl.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let kinds: Vec<&str> = lines.iter().map(|l| l["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["join", "message", "file", "file", "message", "file", "leave"]);
        assert_eq!(lines[1]["text"], "大家好\n第二行");
        assert_eq!(lines[2]["path"], "files/plan.pdf");
        assert_eq!(lines[3]["path"], Value::Null);

        let md = fs::read_to_string(dir.join("chat.md")).unwrap();
        assert!(md.starts_with("# Q4: 規劃 聊天紀錄\n\n- 開始：2026-12-14 23:58\n- 房主：Alice\n"), "{md}");
        assert!(md.contains("**23:58:00 Alice**：大家好\\\n第二行\n"), "{md}");
        assert!(md.contains("分享了檔案 [plan.pdf](<files/plan.pdf>)（2.4 MB）"), "{md}");
        assert!(md.contains("\n## 2026-12-15\n"), "{md}");
        assert!(md.contains(" · Bob 離開會議"), "{md}");

        m.finish();
        let manifest: Value = serde_json::from_str(&fs::read_to_string(dir.join("meeting.json")).unwrap()).unwrap();
        assert_eq!(manifest["schema"], MEETING_SCHEMA);
        assert_eq!(manifest["chat"]["messages"], 2);
        assert!(manifest["participants"][1]["sessions"][0]["left_at"].is_string());
        assert_eq!(manifest["files"][1]["status"], "skipped");
        assert_eq!(manifest["files"][1]["reason"], "too_large");
        assert_eq!(manifest["files"][0]["reason"], "meeting_ended");
        assert_eq!(manifest["files"][0]["path"], Value::Null);
        assert!(manifest["ended_at"].is_string());

        let index = fs::read_to_string(root.join("index.jsonl")).unwrap();
        let row: Value = serde_json::from_str(index.lines().next().unwrap()).unwrap();
        assert_eq!(row["folder"], "2026-12-14_2358_Q4_ 規劃");
        assert_eq!(row["participants"], json!(["Alice", "Bob"]));
        assert_eq!(row["messages"], 2);
        assert!(fs::read_to_string(root.join("README.md")).unwrap().starts_with(README_MARK));
    }

    #[test]
    fn a_raised_cap_queues_what_now_fits_and_a_lowered_one_holds_it() {
        let root = temp_dir("cap");
        let mut m = meeting(&root);
        m.register(&file("file-1", "video.mp4", 300 * 1024 * 1024, at(14, 23, 59)));
        assert_eq!(m.shared[0].state, FileState::TooLarge);
        m.max_bytes = None;
        m.apply_cap();
        assert_eq!(m.shared[0].state, FileState::Queued);
        m.max_bytes = Some(50 * 1024 * 1024);
        m.apply_cap();
        assert_eq!(m.shared[0].state, FileState::TooLarge);
        // Asked for by the host: the cap no longer applies.
        m.shared[0].asked = true;
        m.queue(0);
        m.apply_cap();
        assert_eq!(m.shared[0].state, FileState::Queued);
    }

    #[test]
    fn a_readme_of_the_users_own_is_kept() {
        let root = temp_dir("readme");
        write_readme(&root).unwrap();
        assert_eq!(fs::read_to_string(root.join("README.md")).unwrap(), README_TEXT);
        fs::write(root.join("README.md"), "我的說明").unwrap();
        write_readme(&root).unwrap();
        assert_eq!(fs::read_to_string(root.join("README.md")).unwrap(), "我的說明");
    }

    #[test]
    fn hashes_match_sha256sum() {
        let dir = temp_dir("hash");
        fs::write(dir.join("abc"), b"abc").unwrap();
        assert_eq!(
            sha256_file(&dir.join("abc")).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
