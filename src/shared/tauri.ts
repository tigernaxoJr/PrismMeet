import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type PeerRole = "host" | "guest";
export type PeerStatus = "waiting_approval" | "admitted" | "revoked";
export type ResourceKind = "private_ai" | "readonly_doc";

export interface PeerSummary {
  peer_id: string;
  display_name: string;
  role: PeerRole;
  status: PeerStatus;
}

export interface ResourceDescriptor {
  resource_id: string;
  name: string;
  kind: ResourceKind;
  allowed_actions: string[];
}

export interface RoomSessionInfo {
  room_name: string;
  peer_id: string;
  display_name: string;
  role: PeerRole;
  ticket: string | null;
  auto_admit?: boolean;
}

export type RoomEvent =
  | { event: "peers_updated"; peers: PeerSummary[] }
  | {
      event: "chat_received";
      msg_id: string;
      from_peer_id: string;
      display_name: string;
      text: string;
      timestamp_ms: number;
    }
  | {
      event: "file_announced";
      file_id: string;
      from_peer_id: string;
      display_name: string;
      filename: string;
      size_bytes: number;
      timestamp_ms: number;
    }
  | {
      event: "file_transfer_progress";
      file_id: string;
      transferred_bytes: number;
      total_bytes: number;
      saved_path: string | null;
      done: boolean;
      error: string | null;
    }
  | {
      event: "rtc_signal_received";
      from_peer_id: string;
      to_peer_id: string;
      payload: Record<string, unknown>;
    }
  | { event: "resources_updated"; resources: ResourceDescriptor[] }
  | {
      event: "resource_result_received";
      request_id: string;
      ok: boolean;
      data: unknown;
      error: string | null;
    }
  | { event: "revoked"; reason: string }
  | {
      event: "host_changed";
      new_host_peer_id: string;
      new_host_display_name: string;
      epoch: number;
      is_self_host: boolean;
      new_ticket: string | null;
    };

export const roomApi = {
  createRoom: (roomName: string, displayName: string, autoAdmit = false) =>
    invoke<RoomSessionInfo>("create_room", { roomName, displayName, autoAdmit }),
  joinRoom: (ticket: string, displayName: string) =>
    invoke<RoomSessionInfo>("join_room", { ticket, displayName }),
  leaveRoom: () => invoke<void>("leave_room"),
  admitPeer: (peerId: string) => invoke<void>("admit_peer", { peerId }),
  setAutoAdmit: (enabled: boolean) => invoke<void>("set_auto_admit", { enabled }),
  revokePeer: (peerId: string, reason?: string) =>
    invoke<void>("revoke_peer", { peerId, reason }),
  sendChat: (text: string) => invoke<void>("send_chat", { text }),
  pickAndShareFile: () => invoke<string | null>("pick_and_share_file"),
  downloadFile: (fileId: string, filename: string, totalBytes: number) =>
    invoke<boolean>("download_file", { fileId, filename, totalBytes }),
  sendRtcSignal: (toPeerId: string, payload: Record<string, unknown>) =>
    invoke<void>("send_rtc_signal", { toPeerId, payload }),
  onRoomEvent: (handler: (event: RoomEvent) => void): Promise<UnlistenFn> =>
    listen<RoomEvent>("meetp2p://room-event", (e) => handler(e.payload)),
};

export interface RecordingTrack {
  displayName: string;
  /** The shared mixed track: who is in it (empty for a participant's own track). */
  mixed: string[];
  path: string;
  frames: number;
  /** Time the voice gate kept (speech plus its preroll and hangover). */
  speechMs: number;
  bytes: number;
}

export interface RecordingSummary {
  dir: string;
  durationMs: number;
  tracks: RecordingTrack[];
  /** Tracks that could not be finished cleanly. */
  errors: string[];
}

export interface RecordingStart {
  /** Local start time as the user reads it; names the folder. */
  stamp: string;
  roomName: string;
  /** Wall-clock time of the timeline's first sample. */
  startedAtMs: number;
  /** `wav` stores lossless PCM, for tuning the voice gate. */
  format?: "opus" | "wav";
}

/** Host-side meeting recording: one file per participant on one timeline (see features/recorder.rs). */
export const recorderApi = {
  /** Returns the recording folder. */
  start: (options: RecordingStart) => invoke<string>("recorder_start", { options }),
  /** `mixed` puts the participant in the shared mixed track instead of their own file. */
  addTrack: (peerId: string, displayName: string, isSelf: boolean, mixed = false) =>
    invoke<number>("recorder_add_track", { peerId, displayName, isSelf, mixed }),
  /** Chunks of every track in one body; built by `ChunkUploader` (features/recorder/uploader.ts). */
  push: (body: ArrayBuffer) => invoke<void>("recorder_push", body),
  stop: () => invoke<RecordingSummary | null>("recorder_stop"),
  reveal: () => invoke<void>("recorder_reveal"),
};

/** Where a shared file is in the host's archive. */
export type ArchiveFileState =
  | "queued"
  | "copying"
  | "saved"
  | "too_large"
  | "cancelled"
  | "saving_off"
  | "meeting_ended"
  | "failed";

export interface ArchiveFile {
  fileId: string;
  name: string;
  sizeBytes: number;
  from: string;
  state: ArchiveFileState;
  error: string | null;
  transferred: number;
}

export interface ArchiveStatus {
  /** The archive folder; every meeting gets a folder inside it. */
  root: string;
  /** This meeting's folder, once something was saved. */
  dir: string | null;
  /** What this meeting's folder is (or will be) called. */
  folderName: string;
  chat: boolean;
  files: boolean;
  /** File copies wait while the call is struggling. */
  paused: boolean;
  messages: number;
  shared: ArchiveFile[];
  /** The last thing that could not be written. */
  problem: string | null;
}

export interface ArchiveOptions {
  /** `null`: the default folder (Documents/PrismMeet). */
  root: string | null;
  roomName: string;
  chat: boolean;
  files: boolean;
  /** Cap on file copies; `null`: none. */
  rateMbps: number | null;
  /** Larger files wait for the host to ask; `null`: no cap. */
  maxMb: number | null;
}

/** Host only: where this meeting's chat, shared files and recordings are saved. */
export const archiveApi = {
  configure: (options: ArchiveOptions) => invoke<ArchiveStatus>("archive_configure", { options }),
  /** Copies a skipped, cancelled or failed file now, past the size cap. */
  fetch: (fileId: string) => invoke<void>("archive_fetch", { fileId }),
  cancel: (fileId: string) => invoke<void>("archive_cancel", { fileId }),
  setPaused: (paused: boolean) => invoke<void>("archive_set_paused", { paused }),
  pickRoot: (current: string | null) => invoke<string | null>("archive_pick_root", { current }),
  reveal: () => invoke<void>("archive_reveal"),
  onStatus: (handler: (status: ArchiveStatus) => void): Promise<UnlistenFn> =>
    listen<ArchiveStatus>("meetp2p://archive", (e) => handler(e.payload)),
};

export type RegisterResourceInput =
  | {
      kind: "private_ai";
      resource_id: string;
      name: string;
      endpoint_url: string;
      model: string;
      api_key?: string;
    }
  | {
      kind: "readonly_doc";
      resource_id: string;
      name: string;
      file_path: string;
    };

export const resourceApi = {
  register: (input: RegisterResourceInput) =>
    invoke<ResourceDescriptor[]>("register_resource", { input }),
  list: () => invoke<ResourceDescriptor[]>("list_resources"),
  grant: (peerId: string, resourceId: string) =>
    invoke<void>("grant_resource", { peerId, resourceId }),
  revoke: (peerId: string, resourceId: string) =>
    invoke<void>("revoke_resource", { peerId, resourceId }),
  invoke: (
    requestId: string,
    resourceId: string,
    action: string,
    payload: Record<string, unknown>,
  ) => invoke<void>("invoke_resource", { requestId, resourceId, action, payload }),
};

export interface MonitorTarget {
  id: string;
  name: string;
  width: number;
  height: number;
  is_primary: boolean;
}

export interface WindowTarget {
  id: string;
  title: string;
  pid: number;
}

export interface CaptureTargetList {
  monitors: MonitorTarget[];
  windows: WindowTarget[];
}

export type CaptureSelection =
  | { kind: "monitor"; id: string; include_system_audio: boolean }
  | { kind: "window"; id: string; pid: number; include_app_audio: boolean };

export const captureApi = {
  listTargets: () => invoke<CaptureTargetList>("list_capture_targets"),
  start: (selection: CaptureSelection) =>
    invoke<void>("start_native_capture", { selection }),
  stop: () => invoke<void>("stop_native_capture"),
};

export interface SystemAudioSupport {
  supported: boolean;
  /** Capture leaves out this app's own playback, so remote voices are not echoed back. */
  excludes_self: boolean;
  backend: string;
  sample_rate: number;
  channels: number;
  reason: string | null;
}

/** Raw PCM chunk (ArrayBuffer of interleaved f32 LE) or an end notice. */
export type SystemAudioMessage = ArrayBuffer | Uint8Array | number[] | { ended: string };

export const systemAudioApi = {
  status: () => invoke<SystemAudioSupport>("system_audio_status"),
  start: (onMessage: (msg: SystemAudioMessage) => void) => {
    const onAudio = new Channel<SystemAudioMessage>();
    onAudio.onmessage = onMessage;
    return invoke<SystemAudioSupport>("start_system_audio", { onAudio });
  },
  stop: () => invoke<void>("stop_system_audio"),
};

// ---------------------------------------------------------------- native screen share

export interface NativeShareSupport {
  supported: boolean;
  platform: string;
  reason: string | null;
  /** Source is chosen in the OS picker (macOS) instead of our list. */
  system_picker: boolean;
  system_audio: boolean;
  encoder_backends: string[];
  video_codecs: string[];
}

export type NativeSourceKind = "screen" | "window";

export interface NativeSource {
  id: string;
  title: string;
  kind: NativeSourceKind;
  thumbnail?: string;
}

export interface NativeShareStartOptions {
  kind: NativeSourceKind;
  source_id: string | null;
  include_audio: boolean;
  max_fps?: number;
  max_bitrate_bps?: number;
  ice_servers?: string[];
}

export type NativeShareEvent =
  | { event: "ice_candidate"; peer_id: string; candidate: string; sdp_mid: string; sdp_mline_index: number }
  | { event: "peer_state"; peer_id: string; state: string }
  | { event: "started"; width: number; height: number }
  | { event: "ended"; reason: string }
  | { event: "audio_ended"; reason: string };

export interface NativeShareStats {
  capture: {
    width: number;
    height: number;
    frames_captured: number;
    frames_skipped: number;
    temporary_errors: number;
    avg_convert_ms: number;
    avg_capture_ms: number;
    capture_fps: number;
  };
  peers: {
    peer_id: string;
    state: string;
    codec: string;
    encoder: string;
    hardware_encoder: boolean;
    width: number;
    height: number;
    fps: number;
    frames_encoded: number;
    frames_sent: number;
    bytes_sent: number;
    target_bitrate: number;
    avg_encode_ms: number;
    rtt_ms: number;
    quality_limitation: string;
  }[];
}

export const nativeShareApi = {
  support: () => invoke<NativeShareSupport>("native_share_support"),
  sources: () => invoke<NativeSource[]>("native_share_sources"),
  preview: (kind: NativeSourceKind, sourceId: string | null) =>
    invoke<string | null>("native_share_preview", { kind, sourceId }),
  start: (options: NativeShareStartOptions, onEvent: (ev: NativeShareEvent) => void) => {
    const ch = new Channel<NativeShareEvent>();
    ch.onmessage = onEvent;
    return invoke<{ stream_id: string; has_audio: boolean }>("native_share_start", { options, onEvent: ch });
  },
  offer: (peerId: string) => invoke<string>("native_share_offer", { peerId }),
  answer: (peerId: string, sdp: string) => invoke<void>("native_share_answer", { peerId, sdp }),
  candidate: (peerId: string, candidate: string, sdpMid: string, sdpMlineIndex: number) =>
    invoke<void>("native_share_candidate", { peerId, candidate, sdpMid, sdpMlineIndex }),
  setLimits: (peerId: string, maxBitrateBps: number, maxFps: number) =>
    invoke<void>("native_share_set_limits", { peerId, maxBitrateBps, maxFps }),
  removePeer: (peerId: string) => invoke<void>("native_share_remove_peer", { peerId }),
  stats: () => invoke<NativeShareStats>("native_share_stats"),
  stop: () => invoke<void>("native_share_stop"),
};
