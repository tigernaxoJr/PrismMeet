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
  createRoom: (roomName: string, displayName: string) =>
    invoke<RoomSessionInfo>("create_room", { roomName, displayName }),
  joinRoom: (ticket: string, displayName: string) =>
    invoke<RoomSessionInfo>("join_room", { ticket, displayName }),
  leaveRoom: () => invoke<void>("leave_room"),
  admitPeer: (peerId: string) => invoke<void>("admit_peer", { peerId }),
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
