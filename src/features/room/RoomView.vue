<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import ResourcePanel from "@/features/resources/ResourcePanel.vue";
import SpriteArt from "@/shared/SpriteArt.vue";
import AudioSink from "@/features/room/AudioSink.vue";
import DeviceMenu from "@/features/room/DeviceMenu.vue";
import NativeSourcePicker from "@/features/room/NativeSourcePicker.vue";
import { nativeShareSupport, screenCaptureMode } from "@/features/room/screenCapturePref";
import ParticipantTile from "@/features/room/ParticipantTile.vue";
import VoiceBars from "@/features/room/VoiceBars.vue";
import { useAudioLevels } from "@/features/room/useAudioLevels";
import { useWebRtcMesh } from "@/features/room/useWebRtcMesh";
import { useMeetingRecorder, type RecordedParticipant } from "@/features/recorder/useMeetingRecorder";
import { maxSeparateTracks, SEPARATE_TRACK_CHOICES } from "@/features/recorder/recordingPrefs";
import ArchiveSettings from "@/features/archive/ArchiveSettings.vue";
import { useMeetingArchive } from "@/features/archive/useMeetingArchive";
import MIcon from "@/shared/MIcon.vue";
import BrandMark from "@/shared/BrandMark.vue";
import SwitchTrack from "@/shared/SwitchTrack.vue";
import ToggleCard from "@/shared/ToggleCard.vue";
import PeerAvatar from "@/shared/PeerAvatar.vue";
import MediaToggle from "@/features/room/MediaToggle.vue";
import type { MIconName } from "@/shared/icons";
import { avatarColor } from "@/shared/avatar";
import {
  recorderApi,
  roomApi,
  type NativeShareSupport,
  type NativeSource,
  type PeerSummary,
  type RecordingSummary,
  type ResourceDescriptor,
  type RoomSessionInfo,
} from "@/shared/tauri";

const props = defineProps<{ session: RoomSessionInfo }>();
const emit = defineEmits<{
  left: [];
  sessionUpdated: [session: RoomSessionInfo];
}>();

type ChatItem =
  | { kind: "text"; id: string; from: string; text: string; at: number }
  | { kind: "system"; text: string; at: number }
  | { kind: "file"; id: string; from: string; filename: string; sizeBytes: number; at: number };

interface TransferState {
  transferred: number;
  total: number;
  done: boolean;
  savedPath: string | null;
  error: string | null;
}

type PanelKind = "info" | "people" | "chat" | "resources";

interface Presentation {
  key: string;
  peerId: string;
  name: string;
  /** Null for my own native share: its frames never enter the WebView, so there is no preview. */
  stream: MediaStream | null;
  isLocal: boolean;
}

const peers = ref<PeerSummary[]>([]);
const resources = ref<ResourceDescriptor[]>([]);
const messages = ref<ChatItem[]>([]);
const transfers = ref<Record<string, TransferState>>({});
const lastResourceResult = ref<{ request_id: string; ok: boolean; data: unknown; error: string | null } | null>(null);
const chatInput = ref("");
const ticketChanged = ref(false);
const hostChangeNotice = ref<string | null>(null);
const panel = ref<PanelKind | null>(null);
const unreadChat = ref(0);
const toast = ref<{ text: string; tone: "info" | "error" } | null>(null);
const pinnedPresentation = ref<string | null>(null);
const now = ref(new Date());
const chatScroller = ref<HTMLElement | null>(null);

const rtc = useWebRtcMesh();
const voice = useAudioLevels();
const deviceMenu = ref<"audio" | "video" | null>(null);
let unlisten: UnlistenFn | null = null;
let clockTimer: ReturnType<typeof setInterval> | null = null;
let toastTimer: ReturnType<typeof setTimeout> | null = null;

const isHost = computed(() => props.session.role === "host");
const autoAdmit = ref(!!props.session.auto_admit);
const mutedPeers = ref<Set<string>>(new Set());
const selfPeer = computed(() => peers.value.find((p) => p.peer_id === props.session.peer_id));
const isWaitingApproval = computed(() => selfPeer.value?.status === "waiting_approval");

const otherAdmittedPeerIds = computed(() =>
  peers.value
    .filter((p) => p.status === "admitted" && p.peer_id !== props.session.peer_id)
    .map((p) => p.peer_id),
);
const admittedPeers = computed(() => peers.value.filter((p) => p.status === "admitted"));
const pendingPeers = computed(() =>
  isHost.value ? peers.value.filter((p) => p.status === "waiting_approval") : [],
);

function errorText(err: unknown) {
  return String(err).replace(/^Error:\s*/, "");
}

function formatDuration(seconds: number) {
  const s = Math.max(0, Math.floor(seconds));
  const pad = (n: number) => String(n).padStart(2, "0");
  const h = Math.floor(s / 3600);
  const body = `${pad(Math.floor((s % 3600) / 60))}:${pad(s % 60)}`;
  return h ? `${h}:${body}` : body;
}

const joinedAt = Date.now();
const elapsedText = computed(() => formatDuration((now.value.getTime() - joinedAt) / 1000));

function peerName(peerId: string) {
  if (peerId === props.session.peer_id) return props.session.display_name;
  return peers.value.find((p) => p.peer_id === peerId)?.display_name ?? peerId.slice(0, 8);
}

const selfLevel = computed(() => (rtc.isMicEnabled.value ? (voice.levels.value[props.session.peer_id] ?? 0) : 0));
const selfSpeaking = computed(() => rtc.isMicEnabled.value && !!voice.speaking.value[props.session.peer_id]);

// Meter my mic and every remote mic with one shared AudioContext.
const meteredTracks = computed(() => {
  void rtc.localVersion.value;
  const tracks: Record<string, MediaStreamTrack | null> = {
    [props.session.peer_id]: rtc.micStream.value?.getAudioTracks()[0] ?? null,
  };
  for (const [pid, m] of Object.entries(rtc.remoteMedia.value)) {
    tracks[pid] = m.micOn ? (m.mic?.getAudioTracks()[0] ?? null) : null;
  }
  return tracks;
});
watch(meteredTracks, (tracks) => voice.sync(tracks), { immediate: true });

// ---------------------------------------------------------------- recording (host only)

const recorder = useMeetingRecorder({
  onError: (message) => showToast(`錄音發生錯誤：${message}`, "error"),
  maxSeparate: () => maxSeparateTracks.value,
  onOverload: () => {
    const text = "錄音處理跟不上，之後才開始錄到的成員會合併成一個混音檔。";
    showToast(text, "error");
    pushMessage({ kind: "system", text, at: Date.now() });
  },
});
const isRecording = computed(() => recorder.status.value === "recording" || recorder.status.value === "stopping");
const recordingBusy = computed(() => recorder.status.value === "starting" || recorder.status.value === "stopping");
const recordingElapsed = computed(() =>
  recorder.startedAt.value === null ? "" : formatDuration((now.value.getTime() - recorder.startedAt.value) / 1000),
);
/** Guests: the host that told us it is recording. */
const recordingHostId = ref<string | null>(null);
const meetingRecorded = computed(() => isRecording.value || recordingHostId.value !== null);
const hostPeerId = computed(() => peers.value.find((p) => p.role === "host")?.peer_id ?? null);
const savedRecording = ref<RecordingSummary | null>(null);
const savedMix = computed(() => savedRecording.value?.tracks.find((t) => t.mixed.length > 0) ?? null);
/** Peers already told that this meeting is being recorded. */
const toldRecording = new Set<string>();

const recordedParticipants = computed<RecordedParticipant[]>(() => [
  { peerId: props.session.peer_id, name: props.session.display_name, isSelf: true, track: meteredTracks.value[props.session.peer_id] },
  ...otherAdmittedPeerIds.value.map((pid) => ({
    peerId: pid,
    name: peerName(pid),
    isSelf: false,
    track: meteredTracks.value[pid] ?? null,
  })),
]);
watch(recordedParticipants, (list) => recorder.sync(list));

function tellRecording(peerIds: string[], on: boolean) {
  for (const pid of peerIds) {
    if (on) toldRecording.add(pid);
    void roomApi.sendRtcSignal(pid, { recording: on }).catch(() => {});
  }
}

// Peers hear "recording" the moment audio is captured and "stopped" the moment it is not.
const capturing = computed(() => recorder.status.value === "recording");
watch(
  capturing,
  (on) => {
    if (on) {
      tellRecording(otherAdmittedPeerIds.value, true);
    } else {
      tellRecording([...toldRecording], false);
      toldRecording.clear();
    }
  },
  { flush: "sync" },
);
// People admitted while recording are told too.
watch(otherAdmittedPeerIds, (ids) => {
  for (const pid of [...toldRecording]) if (!ids.includes(pid)) toldRecording.delete(pid);
  if (capturing.value) tellRecording(ids.filter((pid) => !toldRecording.has(pid)), true);
});

async function toggleRecording() {
  if (recorder.status.value === "recording") {
    const summary = await stopRecording();
    if (summary) savedRecording.value = summary;
    return;
  }
  if (!isHost.value || recorder.status.value !== "idle") return;
  savedRecording.value = null;
  try {
    await recorder.start(props.session.room_name, recordedParticipants.value);
  } catch (err) {
    showToast(`無法開始錄音：${errorText(err)}`, "error");
    return;
  }
  if (capturing.value) {
    pushMessage({ kind: "system", text: "你開始錄製會議音訊，所有成員都會看到錄音提示。", at: Date.now() });
  }
}

/** Stops recording and finishes its files; peers are told right away. */
async function stopRecording(): Promise<RecordingSummary | null> {
  if (recorder.status.value !== "recording" && recorder.status.value !== "starting") return null;
  try {
    const summary = await recorder.stop();
    if (summary) {
      pushMessage({ kind: "system", text: `錄音已儲存：${summary.dir}`, at: Date.now() });
      if (summary.errors.length) showToast(`部分錄音檔未完整儲存：${summary.errors.join("、")}`, "error");
    }
    return summary;
  } catch (err) {
    showToast(`錄音儲存失敗：${errorText(err)}`, "error");
    return null;
  }
}

async function revealRecording() {
  try {
    await recorderApi.reveal();
  } catch (err) {
    showToast(errorText(err), "error");
  }
}

// ---------------------------------------------------------------- meeting archive (host only)

const archive = useMeetingArchive({
  isHost: () => isHost.value,
  roomName: () => props.session.room_name,
  congested: () => rtc.congested.value,
  onError: (message) => showToast(message, "error"),
});
const archiveStatus = archive.status;

/** Guests: a recording notice from the host. The host stamps `from_peer_id`, so it cannot be forged. */
function onRecordingNotice(fromPeerId: string, on: boolean) {
  if (isHost.value || fromPeerId !== hostPeerId.value) return;
  if (on === (recordingHostId.value === fromPeerId)) return;
  recordingHostId.value = on ? fromPeerId : null;
  const text = on ? `主辦人「${peerName(fromPeerId)}」正在錄製會議音訊` : "主辦人已停止錄音";
  pushMessage({ kind: "system", text, at: Date.now() });
  showToast(text);
}

function isLowQuality(peerId: string) {
  return rtc.peerQuality.value[peerId] === "low";
}

/** Everyone shown as a tile: self first, then other admitted peers. */
const tiles = computed(() => {
  const self = {
    peerId: props.session.peer_id,
    name: props.session.display_name,
    micOn: rtc.isMicEnabled.value,
    speaking: selfSpeaking.value,
    level: selfLevel.value,
    video: rtc.cameraStream.value,
    videoVersion: rtc.localVersion.value,
    mirror: true,
    isSelf: true,
    lowQuality: false,
    muted: false,
    canMute: false,
  };
  const others = otherAdmittedPeerIds.value.map((pid) => {
    const media = rtc.remoteMedia.value[pid];
    const micOn = media?.micOn ?? false;
    return {
      peerId: pid,
      name: peerName(pid),
      micOn,
      speaking: micOn && !!voice.speaking.value[pid],
      level: micOn ? (voice.levels.value[pid] ?? 0) : 0,
      video: media?.cameraOn ? media.camera : null,
      videoVersion: 0,
      mirror: false,
      isSelf: false,
      lowQuality: isLowQuality(pid),
      muted: mutedPeers.value.has(pid),
      canMute: true,
    };
  });
  return [self, ...others];
});

const presentations = computed<Presentation[]>(() => {
  const list: Presentation[] = [];
  if (rtc.isPresenting.value) {
    list.push({
      key: "local",
      peerId: props.session.peer_id,
      name: props.session.display_name,
      stream: rtc.localStream.value,
      isLocal: true,
    });
  }
  for (const [pid, media] of Object.entries(rtc.remoteMedia.value)) {
    if (media.screen) {
      list.push({ key: pid, peerId: pid, name: peerName(pid), stream: media.screen, isLocal: false });
    }
  }
  return list;
});

/** Remote presenters take the stage before my own preview, like Meet. */
const stagePresentation = computed(() => {
  const list = presentations.value;
  if (list.length === 0) return null;
  return (
    list.find((p) => p.key === pinnedPresentation.value) ??
    list.find((p) => !p.isLocal) ??
    list[0]
  );
});

// ---------------------------------------------------------------- fullscreen presentation

const stageEl = ref<HTMLElement | null>(null);
const isFullscreen = ref(false);
const fsControlsVisible = ref(true);
let fsHideTimer: ReturnType<typeof setTimeout> | null = null;

async function toggleFullscreen() {
  try {
    if (document.fullscreenElement) await document.exitFullscreen();
    else await stageEl.value?.requestFullscreen();
  } catch (err) {
    showToast(`無法切換全螢幕：${String(err)}`, "error");
  }
}

/** Mirror DOM fullscreen onto the native window so the stage covers the whole monitor. */
async function onFullscreenChange() {
  isFullscreen.value = document.fullscreenElement === stageEl.value && !!stageEl.value;
  revealFsControls();
  try {
    await getCurrentWindow().setFullscreen(isFullscreen.value);
  } catch {
    // Running outside Tauri (plain browser) — DOM fullscreen alone is fine.
  }
}

function revealFsControls() {
  fsControlsVisible.value = true;
  if (fsHideTimer) clearTimeout(fsHideTimer);
  if (isFullscreen.value) fsHideTimer = setTimeout(() => (fsControlsVisible.value = false), 2500);
}

// Presenter stopped (or we switched away) while fullscreen: drop back to the room.
watch(
  () => stagePresentation.value?.key,
  (key, prev) => {
    if (isFullscreen.value && key !== prev) void document.exitFullscreen().catch(() => {});
  },
);

const gridCols = computed(() => {
  const n = tiles.value.length;
  if (n <= 1) return 1;
  if (n <= 4) return 2;
  if (n <= 9) return 3;
  return 4;
});

const remoteAudioSinks = computed(() =>
  Object.entries(rtc.remoteMedia.value).flatMap(([pid, m]) =>
    m.audio.map((stream) => ({ key: `${pid}:${stream.id}`, peerId: pid, stream })),
  ),
);

async function toggleAutoAdmit(next: boolean) {
  autoAdmit.value = next;
  try {
    await roomApi.setAutoAdmit(next);
    showToast(next ? "已開啟自動允許加入" : "已改為需房主核准加入");
  } catch (err) {
    autoAdmit.value = !next;
    showToast(`切換失敗：${String(err)}`, "error");
  }
}

function toggleMutePeer(peerId: string) {
  const next = new Set(mutedPeers.value);
  const muting = !next.has(peerId);
  if (muting) {
    next.add(peerId);
    if (isHost.value) {
      void roomApi.sendRtcSignal(peerId, { host_mute: true }).catch(() => {});
    }
  } else {
    next.delete(peerId);
  }
  mutedPeers.value = next;
}

const panelButtons = computed(
  (): { kind: PanelKind; icon: MIconName; label: string; title: string; badge: number }[] => [
    { kind: "people", icon: "people", label: "成員", title: "參與者", badge: pendingPeers.value.length },
    { kind: "chat", icon: "chat", label: "聊天", title: "聊天與檔案", badge: unreadChat.value },
    { kind: "resources", icon: "apps", label: "資源", title: "企業授權資源", badge: 0 },
    { kind: "info", icon: "info", label: "資訊", title: "會議資訊", badge: 0 },
  ],
);

function showToast(text: string, tone: "info" | "error" = "info") {
  toast.value = { text, tone };
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (toast.value = null), tone === "error" ? 6000 : 2500);
}

function togglePanel(kind: PanelKind) {
  panel.value = panel.value === kind ? null : kind;
}

function pushMessage(item: ChatItem) {
  messages.value.push(item);
  if (panel.value !== "chat" && item.kind !== "system") unreadChat.value++;
}

watch(
  () => rtc.screenAudioNote.value,
  (note) => {
    if (note) showToast(note, "error");
  },
);

// Shared computer audio that plays through the speakers is picked up again by the mic, and the
// browser's echo canceller cannot remove it (it is not played by this app). Like Meet, warn the
// presenter and offer to mute the mic / suggest headphones. Shown once per presentation.
const echoHintDismissed = ref(false);
watch(
  () => rtc.isPresenting.value,
  (presenting) => {
    if (presenting) echoHintDismissed.value = false;
  },
);
const showEchoHint = computed(
  () =>
    !echoHintDismissed.value &&
    rtc.isPresenting.value &&
    rtc.screenAudioMode.value !== "none" &&
    !!rtc.micStream.value,
);

async function muteMicForPresentation() {
  echoHintDismissed.value = true;
  if (rtc.micStream.value) await toggleMic();
}

watch(panel, async (p) => {
  if (p === "chat") {
    unreadChat.value = 0;
    await nextTick();
    chatScroller.value?.scrollTo({ top: chatScroller.value.scrollHeight });
  }
});

watch(
  () => messages.value.length,
  async () => {
    await nextTick();
    const el = chatScroller.value;
    if (el && el.scrollHeight - el.scrollTop - el.clientHeight < 120) {
      el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
    }
  },
);

watch(
  otherAdmittedPeerIds,
  (ids) => {
    void rtc.syncPeers(ids);
  },
  { deep: true },
);

onMounted(async () => {
  document.addEventListener("fullscreenchange", onFullscreenChange);
  rtc.startDeviceWatch();
  rtc.onSourceLost.value = (kind, reason) => {
    if (kind === "mic") showToast("麥克風已中斷連線，已自動關閉", "error");
    if (kind === "camera") showToast("攝影機已中斷連線，已自動關閉", "error");
    if (kind === "screen" && reason) showToast(`簡報已停止：${reason}`, "error");
  };
  clockTimer = setInterval(() => (now.value = new Date()), 1_000);
  unlisten = await roomApi.onRoomEvent((ev) => {
    switch (ev.event) {
      case "peers_updated":
        peers.value = ev.peers;
        // The recording host left (or lost the role): their recording ended with them.
        if (recordingHostId.value && recordingHostId.value !== hostPeerId.value) recordingHostId.value = null;
        break;
      case "chat_received":
        if (!ev.msg_id || !messages.value.some((m) => m.kind === "text" && m.id === ev.msg_id)) {
          pushMessage({ kind: "text", id: ev.msg_id, from: ev.display_name, text: ev.text, at: Date.now() });
        }
        break;
      case "file_announced":
        if (!messages.value.some((m) => m.kind === "file" && m.id === ev.file_id)) {
          pushMessage({
            kind: "file",
            id: ev.file_id,
            from: ev.display_name,
            filename: ev.filename,
            sizeBytes: ev.size_bytes,
            at: Date.now(),
          });
        }
        break;
      case "file_transfer_progress":
        transfers.value = {
          ...transfers.value,
          [ev.file_id]: {
            transferred: ev.transferred_bytes,
            total: ev.total_bytes,
            done: ev.done,
            savedPath: ev.saved_path,
            error: ev.error,
          },
        };
        break;
      case "rtc_signal_received":
        if ("recording" in ev.payload) {
          onRecordingNotice(ev.from_peer_id, ev.payload.recording === true);
          break;
        }
        if (ev.payload.host_mute) showToast("主辦人已將你靜音");
        void rtc.handleSignal(ev.from_peer_id, ev.payload);
        break;
      case "resources_updated":
        resources.value = ev.resources;
        break;
      case "resource_result_received":
        lastResourceResult.value = ev;
        break;
      case "host_changed": {
        recordingHostId.value = null;
        ticketChanged.value = true;
        emit("sessionUpdated", {
          ...props.session,
          role: ev.is_self_host ? "host" : "guest",
          ticket: ev.new_ticket,
        });
        const notice = ev.is_self_host
          ? "原房主已離開，您已自動接任新房主。舊邀請碼已失效，請改用新的邀請碼邀請成員。"
          : `房主已變更為「${ev.new_host_display_name}」，會議已自動接續。原邀請碼已失效，如需邀請新人請向新房主取得新邀請碼。`;
        hostChangeNotice.value = notice;
        pushMessage({ kind: "system", text: notice, at: Date.now() });
        break;
      }
      case "revoked":
        rtc.closeAll();
        emit("left");
        break;
    }
  });
});

onUnmounted(() => {
  unlisten?.();
  void stopRecording();
  rtc.closeAll();
  voice.dispose();
  document.removeEventListener("fullscreenchange", onFullscreenChange);
  if (fsHideTimer) clearTimeout(fsHideTimer);
  if (document.fullscreenElement) void document.exitFullscreen().catch(() => {});
  if (clockTimer) clearInterval(clockTimer);
  if (toastTimer) clearTimeout(toastTimer);
});

async function copyTicket() {
  if (!props.session.ticket) return;
  await navigator.clipboard.writeText(props.session.ticket);
  showToast(ticketChanged.value ? "已複製新邀請碼" : "已複製邀請碼");
}

async function sendChat() {
  const text = chatInput.value.trim();
  if (!text) return;
  chatInput.value = "";
  await roomApi.sendChat(text);
}

async function pickAndShareFile() {
  try {
    await roomApi.pickAndShareFile();
  } catch (err) {
    showToast(String(err), "error");
  }
}

async function downloadFile(item: Extract<ChatItem, { kind: "file" }>) {
  try {
    await roomApi.downloadFile(item.id, item.filename, item.sizeBytes);
  } catch (err) {
    showToast(String(err), "error");
  }
}

function formatBytes(n: number) {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function formatTime(at: number) {
  return new Intl.DateTimeFormat("zh-TW", { hour: "numeric", minute: "2-digit" }).format(at);
}

async function toggleMic() {
  try {
    await rtc.toggleMic(otherAdmittedPeerIds.value);
  } catch (err) {
    showToast(`麥克風開啟失敗：${mediaErrorText(err)}`, "error");
  }
}

async function toggleCamera() {
  try {
    await rtc.toggleCamera(otherAdmittedPeerIds.value);
  } catch (err) {
    showToast(`攝影機開啟失敗：${mediaErrorText(err)}`, "error");
  }
}

function mediaErrorText(err: unknown) {
  if (err instanceof DOMException) {
    if (err.name === "NotAllowedError") return "未取得權限";
    if (err.name === "NotFoundError") return "找不到裝置";
    if (err.name === "NotReadableError") return "裝置正被其他程式使用";
  }
  return String(err);
}

async function selectDevice(kind: "mic" | "camera" | "speaker", deviceId: string) {
  deviceMenu.value = null;
  if (kind === "speaker") {
    rtc.selectSpeaker(deviceId);
    return;
  }
  try {
    await rtc.selectDevice(kind, deviceId);
  } catch (err) {
    showToast(`切換${kind === "mic" ? "麥克風" : "攝影機"}失敗：${mediaErrorText(err)}`, "error");
  }
}

function openDeviceMenu(kind: "audio" | "video") {
  deviceMenu.value = deviceMenu.value === kind ? null : kind;
  if (deviceMenu.value) void rtc.refreshDevices();
  if (deviceMenu.value === "video" && !nativeSupport.value) {
    void nativeShareSupport().then((s) => (nativeSupport.value = s));
  }
}

const localPresentationName = computed(() => {
  const native = rtc.nativeScreen.value;
  if (!native) return "你的簡報";
  const size = native.width ? `，${native.width}×${native.height}` : "";
  return `你的簡報（原生擷取：${native.label}${size}）`;
});

// ---------------------------------------------------------------- screen share (two paths)

const nativeSupport = ref<NativeShareSupport | null>(null);
const showNativePicker = ref(false);
/** Native capture couldn't be used; the user decides whether to use the system path instead. */
const nativeFallback = ref<string | null>(null);
const startingShare = ref(false);

function setCaptureMode(mode: "system" | "native") {
  screenCaptureMode.value = mode;
  if (mode === "native") void nativeShareSupport().then((s) => (nativeSupport.value = s));
}

async function startSystemShare() {
  try {
    await rtc.publishScreenShare(otherAdmittedPeerIds.value);
  } catch (err) {
    if (err instanceof DOMException && err.name === "NotAllowedError") {
      showToast("未開始螢幕分享：可能已取消選擇或未授予螢幕錄製權限。", "error");
    } else {
      showToast(`螢幕分享失敗：${String(err)}`, "error");
    }
  }
}

async function startNativeShare(source: { kind: NativeSource["kind"]; id: string | null; label: string }) {
  showNativePicker.value = false;
  startingShare.value = true;
  try {
    await rtc.publishNativeScreenShare(otherAdmittedPeerIds.value, source);
  } catch (err) {
    nativeFallback.value = errorText(err);
  } finally {
    startingShare.value = false;
  }
}

/** Fallback dialog button: this click is the user gesture getDisplayMedia needs. */
async function useSystemShareOnce() {
  nativeFallback.value = null;
  await startSystemShare();
}

async function toggleScreenShare() {
  if (rtc.isPresenting.value) {
    await rtc.stopScreenShare();
    return;
  }
  if (startingShare.value) return;
  if (screenCaptureMode.value === "system") {
    await startSystemShare();
    return;
  }
  const support = await nativeShareSupport();
  nativeSupport.value = support;
  if (!support.supported) {
    nativeFallback.value = support.reason ?? "此平台不支援原生擷取";
    return;
  }
  if (support.system_picker) {
    // macOS: the OS content-sharing picker chooses the source.
    await startNativeShare({ kind: "screen", id: null, label: "螢幕" });
  } else {
    showNativePicker.value = true;
  }
}

async function leave() {
  // Leaving ends the recording; open its folder, since this view (and its notice) goes away.
  if (await stopRecording()) void revealRecording();
  rtc.closeAll();
  await roomApi.leaveRoom();
  emit("left");
}
</script>

<template>
  <div class="relative flex h-screen flex-col overflow-hidden bg-ink-950 text-fg">
    <!-- Status bar -->
    <header class="flex h-12 shrink-0 items-center gap-3 border-b border-line px-4">
      <BrandMark :size="22" />
      <span class="min-w-0 truncate text-sm font-semibold">{{ session.room_name }}</span>
      <span
        v-if="isHost"
        class="hidden shrink-0 items-center gap-1 rounded-md border border-signal/30 px-1.5 py-0.5 font-mono text-[10px] font-medium text-signal sm:flex"
      >
        <MIcon name="crown" :size="11" :stroke="2" />
        HOST
      </span>
      <span
        v-if="rtc.isPresenting.value"
        class="hidden shrink-0 items-center gap-1.5 rounded-md bg-signal/10 px-2 py-0.5 text-xs text-signal md:flex"
        :title="
          rtc.screenAudioMode.value === 'native'
            ? '分享電腦播放的聲音（不含會議中其他人的聲音）'
            : rtc.screenAudioMode.value === 'browser'
              ? '分享瀏覽器擷取的音訊'
              : (rtc.screenAudioNote.value ?? '只分享畫面')
        "
      >
        <span class="h-1.5 w-1.5 animate-pulse rounded-full bg-signal" />
        簡報中
        <MIcon :name="rtc.screenAudioMode.value === 'none' ? 'volume_off' : 'volume'" :size="13" />
        <span class="text-signal/70">{{ rtc.screenAudioMode.value === "none" ? "未含音訊" : "含電腦音訊" }}</span>
      </span>
      <span
        v-if="meetingRecorded"
        class="flex shrink-0 items-center gap-1.5 rounded-md bg-coral/10 px-2 py-0.5 text-xs font-medium text-coral"
        :title="
          isHost
            ? `正在錄製每位成員的麥克風，所有成員都看得到這個提示${recorder.mixedCount.value ? `；${recorder.mixedCount.value} 人合併在混音檔` : ''}`
            : '主辦人正在錄製會議音訊'
        "
      >
        <span class="h-1.5 w-1.5 animate-pulse rounded-full bg-coral" />
        錄音中
        <span v-if="isRecording" class="font-mono text-coral/70">{{ recordingElapsed }}</span>
      </span>

      <div class="ml-auto flex shrink-0 items-center gap-2">
        <span class="hidden items-center gap-1.5 font-mono text-xs text-fg-muted sm:flex" title="已進行時間">
          <span class="h-1.5 w-1.5 rounded-full bg-coral" />
          {{ elapsedText }}
        </span>
        <span class="hidden items-center gap-1 font-mono text-[10px] text-fg-faint lg:flex" title="點對點加密直連">
          <MIcon name="lock" :size="12" />
          P2P·E2E
        </span>
        <button
          v-if="session.ticket"
          type="button"
          class="relative flex h-8 items-center gap-1.5 rounded-lg border border-line-strong px-2.5 text-xs font-medium text-fg-muted transition hover:border-signal/50 hover:text-fg"
          :title="ticketChanged ? '複製新邀請碼' : '複製邀請碼'"
          @click="copyTicket"
        >
          <MIcon name="link" :size="14" />
          邀請碼
          <span v-if="ticketChanged" class="absolute -right-1 -top-1 h-2.5 w-2.5 rounded-full bg-amber ring-2 ring-ink-950" />
        </button>
        <button
          type="button"
          class="flex h-8 items-center gap-2 rounded-lg px-1.5 transition hover:bg-white/5"
          title="參與者"
          @click="togglePanel('people')"
        >
          <span class="flex -space-x-1.5">
            <PeerAvatar
              v-for="t in tiles.slice(0, 3)"
              :key="t.peerId"
              :seed="t.peerId"
              :name="t.name"
              class="h-6 w-6 rounded-md text-[11px] ring-2 ring-ink-950"
            />
          </span>
          <span class="font-mono text-xs text-fg-muted">{{ tiles.length }}</span>
        </button>
      </div>
    </header>

    <!-- Body: stage + docked panel -->
    <div class="relative flex min-h-0 flex-1">
      <!-- Stage -->
      <section class="relative min-w-0 flex-1 p-3 pb-[84px]">
        <!-- Spotlight layout: someone is presenting -->
        <div v-if="stagePresentation" class="flex h-full gap-3">
          <div
            ref="stageEl"
            class="group/stage relative min-w-0 flex-1 bg-ink-950"
            :class="isFullscreen && !fsControlsVisible ? 'cursor-none' : ''"
            @dblclick="!stagePresentation.isLocal && toggleFullscreen()"
            @mousemove="isFullscreen && revealFsControls()"
          >
            <ParticipantTile
              :key="stagePresentation.key"
              :class="isFullscreen ? 'rounded-none! border-0!' : ''"
              :peer-id="stagePresentation.peerId"
              :name="stagePresentation.isLocal ? localPresentationName : `${stagePresentation.name} 的簡報`"
              :video="stagePresentation.stream"
              fit="contain"
              hide-voice
              :mic-on="true"
              :low-quality="!stagePresentation.isLocal && isLowQuality(stagePresentation.peerId)"
            />
            <div
              v-if="stagePresentation.isLocal && !stagePresentation.stream"
              class="pointer-events-none absolute inset-0 flex items-center justify-center rounded-xl bg-ink-950"
            >
              <SpriteArt name="presenting" :size="200" />
            </div>
            <!-- Stage controls (remote presentations) -->
            <div v-if="!stagePresentation.isLocal" class="absolute bottom-3 right-3 flex items-center gap-2">
              <button
                type="button"
                class="flex h-9 w-9 items-center justify-center rounded-lg backdrop-blur transition"
                :class="[
                  mutedPeers.has(stagePresentation.peerId)
                    ? 'bg-coral/85 text-white hover:bg-coral'
                    : 'bg-black/60 text-white hover:bg-black/80',
                  isFullscreen && !fsControlsVisible ? 'pointer-events-none opacity-0' : 'opacity-100',
                ]"
                :title="mutedPeers.has(stagePresentation.peerId) ? '解除靜音' : '將對方靜音'"
                :aria-label="mutedPeers.has(stagePresentation.peerId) ? '解除靜音' : '將對方靜音'"
                @click.stop="toggleMutePeer(stagePresentation.peerId)"
              >
                <MIcon :name="mutedPeers.has(stagePresentation.peerId) ? 'volume_off' : 'volume'" :size="18" />
              </button>
              <button
                type="button"
                class="flex h-9 w-9 items-center justify-center rounded-lg bg-black/60 text-white backdrop-blur transition-opacity hover:bg-black/80"
                :class="
                  isFullscreen
                    ? fsControlsVisible
                      ? 'opacity-100'
                      : 'pointer-events-none opacity-0'
                    : 'opacity-0 focus-visible:opacity-100 group-hover/stage:opacity-100'
                "
                :title="isFullscreen ? '結束全螢幕 (Esc)' : '全螢幕（或按兩下畫面）'"
                @click.stop="toggleFullscreen"
              >
                <MIcon :name="isFullscreen ? 'fullscreen_exit' : 'fullscreen'" :size="18" />
              </button>
            </div>
            <div
              v-if="isFullscreen"
              class="absolute left-1/2 top-4 -translate-x-1/2 rounded-lg bg-black/60 px-3 py-1.5 text-sm text-white backdrop-blur transition-opacity"
              :class="fsControlsVisible ? 'opacity-100' : 'opacity-0'"
            >
              {{ stagePresentation.name }} 的簡報 · <span class="font-mono text-xs text-white/60">ESC</span> 結束全螢幕
            </div>

            <div v-if="stagePresentation.isLocal" class="absolute inset-x-0 top-0 flex justify-center p-3">
              <div
                class="flex items-center gap-3 rounded-xl border border-signal/30 bg-ink-900/95 py-1.5 pl-3 pr-1.5 text-sm shadow-lg backdrop-blur"
              >
                <span class="h-2 w-2 animate-pulse rounded-full bg-signal" />
                你正在向所有人簡報{{ rtc.screenAudioMode.value === "none" ? "（未含音訊）" : "" }}
                <button
                  type="button"
                  class="btn-primary rounded-lg px-3 py-1 text-sm"
                  @click="toggleScreenShare"
                >
                  停止
                </button>
              </div>
            </div>
          </div>

          <!-- Filmstrip -->
          <div class="hidden w-56 shrink-0 flex-col gap-2 overflow-y-auto md:flex">
            <button
              v-for="p in presentations.filter((x) => x.key !== stagePresentation?.key)"
              :key="`pres-${p.key}`"
              type="button"
              class="aspect-video w-full shrink-0 rounded-xl outline-signal hover:outline-2"
              title="切換為主畫面"
              @click="pinnedPresentation = p.key"
            >
              <ParticipantTile
                :peer-id="p.peerId"
                :name="p.isLocal ? '你的簡報' : `${p.name} 的簡報`"
                :video="p.stream"
                fit="contain"
                hide-voice
                :mic-on="true"
                compact
              />
            </button>
            <div v-for="t in tiles" :key="t.peerId" class="aspect-video w-full shrink-0">
              <ParticipantTile v-bind="t" compact @toggle-mute="toggleMutePeer(t.peerId)" />
            </div>
          </div>
        </div>

        <!-- Grid layout -->
        <div
          v-else
          class="grid h-full auto-rows-fr gap-2"
          :style="{ gridTemplateColumns: `repeat(${gridCols}, minmax(0, 1fr))` }"
        >
          <ParticipantTile
            v-for="t in tiles"
            :key="t.peerId"
            v-bind="t"
            :compact="tiles.length > 4"
            @toggle-mute="toggleMutePeer(t.peerId)"
          />
        </div>

        <!-- Floating dock -->
        <nav
          class="absolute bottom-3 left-1/2 z-10 flex max-w-[calc(100%-1.5rem)] -translate-x-1/2 items-center gap-1 overflow-x-auto rounded-2xl border border-line-strong bg-ink-900/90 p-1.5 shadow-2xl shadow-black/50 backdrop-blur"
          aria-label="會議控制"
        >
          <MediaToggle
            :on="rtc.isMicEnabled.value"
            icon="mic"
            off-icon="mic_off"
            label="麥克風"
            menu-title="音訊裝置"
            :menu-open="deviceMenu === 'audio'"
            :level="selfSpeaking ? selfLevel : null"
            @toggle="toggleMic"
            @menu="openDeviceMenu('audio')"
          />
          <MediaToggle
            :on="rtc.isCameraEnabled.value"
            icon="videocam"
            off-icon="videocam_off"
            label="攝影機"
            menu-title="視訊裝置與螢幕擷取方式"
            :menu-open="deviceMenu === 'video'"
            @toggle="toggleCamera"
            @menu="openDeviceMenu('video')"
          />

          <button
            type="button"
            class="flex h-11 w-11 shrink-0 items-center justify-center rounded-xl transition"
            :class="
              rtc.isPresenting.value
                ? 'btn-primary'
                : 'text-fg hover:bg-white/5'
            "
            :title="rtc.isPresenting.value ? '停止簡報' : '分享螢幕'"
            :disabled="startingShare"
            @click="toggleScreenShare"
          >
            <MIcon :name="rtc.isPresenting.value ? 'stop_present' : 'present'" />
          </button>

          <button
            v-if="isHost"
            type="button"
            class="flex h-11 w-11 shrink-0 items-center justify-center rounded-xl transition disabled:opacity-50"
            :class="isRecording ? 'tone-off' : 'text-fg hover:bg-white/5'"
            :title="isRecording ? '停止錄音' : '錄製會議音訊（每位成員各存一個檔案）'"
            :aria-pressed="isRecording"
            :disabled="recordingBusy"
            @click="toggleRecording"
          >
            <MIcon :name="isRecording ? 'record_stop' : 'record'" />
          </button>

          <span class="mx-1 h-7 w-px shrink-0 bg-line-strong" />

          <button
            v-for="b in panelButtons"
            :key="b.kind"
            type="button"
            class="relative flex h-11 w-11 shrink-0 items-center justify-center rounded-xl transition"
            :class="panel === b.kind ? 'bg-white/10 text-signal' : 'btn-ghost'"
            :title="b.title"
            @click="togglePanel(b.kind)"
          >
            <MIcon :name="b.icon" />
            <span
              v-if="b.badge"
              class="count-badge absolute right-1 top-1"
            >
              {{ b.badge > 99 ? "99+" : b.badge }}
            </span>
          </button>

          <span class="mx-1 h-7 w-px shrink-0 bg-line-strong" />

          <button
            type="button"
            class="flex h-11 shrink-0 items-center gap-2 rounded-xl bg-coral px-4 text-sm font-semibold text-ink-950 transition hover:bg-coral-hover"
            title="離開會議"
            @click="leave"
          >
            <MIcon name="leave" :size="18" :stroke="2" />
            離開
          </button>
        </nav>

        <DeviceMenu
          v-if="deviceMenu"
          :kind="deviceMenu"
          :audio-inputs="rtc.audioInputs.value"
          :audio-outputs="rtc.audioOutputs.value"
          :video-inputs="rtc.videoInputs.value"
          :selected="rtc.prefs.value"
          :mic-on="rtc.isMicEnabled.value"
          :mic-level="selfLevel"
          :capture-mode="screenCaptureMode"
          :native-support="nativeSupport"
          :presenting="rtc.isPresenting.value"
          @select="selectDevice"
          @capture-mode="setCaptureMode"
          @close="deviceMenu = null"
        />

        <!-- Admit request (host) -->
        <div
          v-if="pendingPeers.length && panel !== 'people'"
          class="absolute bottom-[84px] left-3 z-30 surface-pop w-80 overflow-hidden rounded-2xl"
        >
          <div class="flex items-center gap-3 p-4">
            <PeerAvatar :seed="pendingPeers[0].peer_id" :name="pendingPeers[0].display_name" class="h-10 w-10 rounded-xl" />
            <div class="min-w-0 text-sm">
              <div class="truncate font-medium">{{ pendingPeers[0].display_name }}</div>
              <div class="text-fg-muted">
                請求加入<template v-if="pendingPeers.length > 1">（還有 {{ pendingPeers.length - 1 }} 人）</template>
              </div>
            </div>
          </div>
          <div class="flex gap-2 border-t border-line p-2 text-sm font-medium">
            <button
              v-if="pendingPeers.length > 1"
              type="button"
              class="btn-ghost mr-auto rounded-lg px-3 py-2"
              @click="panel = 'people'"
            >
              查看全部
            </button>
            <button
              type="button"
              class="btn-ghost rounded-lg px-3 py-2"
              :class="pendingPeers.length > 1 ? '' : 'ml-auto'"
              @click="roomApi.revokePeer(pendingPeers[0].peer_id)"
            >
              拒絕
            </button>
            <button
              type="button"
              class="btn-primary rounded-lg px-4 py-2"
              @click="roomApi.admitPeer(pendingPeers[0].peer_id)"
            >
              允許
            </button>
          </div>
        </div>

        <div
          v-if="showEchoHint || savedRecording"
          class="absolute bottom-[84px] right-3 z-30 flex w-[min(360px,calc(100%-1.5rem))] flex-col gap-2 text-sm"
        >
          <!-- Recording finished -->
          <div v-if="savedRecording" class="surface-pop rounded-2xl p-4">
            <div class="flex items-start gap-3">
              <span class="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-signal/15 text-signal">
                <MIcon name="check" :size="18" />
              </span>
              <div class="min-w-0 flex-1 leading-relaxed">
                <p class="font-medium">錄音已儲存</p>
                <p class="mt-1 text-fg-muted">
                  <template v-if="savedRecording.tracks.length">
                    {{ savedRecording.tracks.length - (savedMix ? 1 : 0) }} 位成員各一個檔案<template v-if="savedMix">，另 {{ savedMix.mixed.length }} 人合併在一個混音檔</template>
                    · {{ formatDuration(savedRecording.durationMs / 1000) }}
                  </template>
                  <template v-else>錄音期間沒有人開麥克風，沒有錄到聲音。</template>
                </p>
                <p class="mt-1 truncate font-mono text-[11px] text-fg-faint" :title="savedRecording.dir">
                  {{ savedRecording.dir }}
                </p>
              </div>
              <button
                type="button"
                class="btn-ghost -mr-1 -mt-1 h-7 w-7 shrink-0 rounded-lg"
                title="關閉"
                @click="savedRecording = null"
              >
                <MIcon name="close" :size="16" />
              </button>
            </div>
            <div class="mt-3 flex justify-end font-medium">
              <button type="button" class="btn-primary rounded-lg px-3 py-2" @click="revealRecording">
                <MIcon name="folder" :size="16" />
                開啟資料夾
              </button>
            </div>
          </div>

          <!-- Echo hint while presenting computer audio with the mic on -->
          <div v-if="showEchoHint" class="surface-pop rounded-2xl p-4">
            <div class="flex items-start gap-3">
              <span class="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-amber/15 text-amber">
                <MIcon name="volume" :size="18" />
              </span>
              <div class="flex-1 leading-relaxed">
                <p class="font-medium">你正在分享電腦音訊</p>
                <p class="mt-1 text-fg-muted">
                  喇叭播出的聲音會被麥克風再收一次，其他人會聽到回音。請戴耳機，或在不說話時將麥克風靜音。
                </p>
              </div>
            </div>
            <div class="mt-3 flex justify-end gap-2 font-medium">
              <button
                type="button"
                class="btn-ghost rounded-lg px-3 py-2"
                @click="echoHintDismissed = true"
              >
                我有戴耳機
              </button>
              <button
                type="button"
                class="btn-primary rounded-lg px-3 py-2"
                @click="muteMicForPresentation"
              >
                將麥克風靜音
              </button>
            </div>
          </div>
        </div>
      </section>

      <!-- Docked side panel -->
      <transition
        enter-from-class="translate-x-6 opacity-0"
        enter-active-class="transition duration-200 ease-out"
        leave-to-class="translate-x-6 opacity-0"
        leave-active-class="transition duration-150 ease-in"
      >
        <aside
          v-if="panel"
          class="absolute inset-y-0 right-0 z-20 flex w-[min(360px,100vw)] flex-col border-l border-line bg-ink-900 shadow-2xl shadow-black/60 lg:static lg:shadow-none"
        >
          <div class="flex h-12 shrink-0 items-stretch border-b border-line pl-2 pr-1">
            <button
              v-for="b in panelButtons"
              :key="b.kind"
              type="button"
              class="relative flex items-center gap-1.5 px-2.5 text-[13px] font-medium transition"
              :class="panel === b.kind ? 'text-fg' : 'text-fg-faint hover:text-fg-muted'"
              @click="panel = b.kind"
            >
              {{ b.label }}
              <span
                v-if="b.badge"
                class="count-badge"
              >
                {{ b.badge > 99 ? "99+" : b.badge }}
              </span>
              <span v-if="panel === b.kind" class="absolute inset-x-2.5 -bottom-px h-0.5 rounded-full bg-signal" />
            </button>
            <button
              type="button"
              class="btn-ghost my-auto ml-auto h-8 w-8 rounded-lg"
              title="關閉"
              @click="panel = null"
            >
              <MIcon name="close" :size="18" />
            </button>
          </div>

          <!-- Info -->
          <div v-if="panel === 'info'" class="flex-1 space-y-5 overflow-y-auto p-4 text-sm">
            <section>
              <h3 class="caption">邀請碼</h3>
              <template v-if="session.ticket">
                <p
                  class="mt-2 max-h-40 overflow-y-auto break-all rounded-xl border border-line bg-ink-950 p-3 font-mono text-[11px] leading-relaxed text-fg-muted"
                >
                  {{ session.ticket }}
                </p>
                <button
                  type="button"
                  class="btn-primary mt-2 w-full rounded-lg py-2"
                  @click="copyTicket"
                >
                  <MIcon name="copy" :size="16" :stroke="2" />
                  {{ ticketChanged ? "複製新的邀請碼" : "複製邀請碼" }}
                </button>
              </template>
              <p v-else class="mt-2 text-fg-muted">只有房主能邀請新成員，請向房主索取邀請碼。</p>
            </section>

            <section class="flex gap-3 rounded-xl border border-line bg-ink-850 p-3 text-xs leading-relaxed text-fg-muted">
              <MIcon name="shield" :size="18" class="text-signal" />
              <span>
                {{
                  autoAdmit
                    ? "點對點加密直連，不經過任何伺服器。目前為自動加入：持有邀請碼即可直接進入。"
                    : "點對點加密直連，不經過任何伺服器。新成員需由房主核准才能加入。"
                }}
              </span>
            </section>

            <ToggleCard
              v-if="isHost"
              :on="autoAdmit"
              title="自動允許加入"
              detail="持有邀請碼即可直接進入，無需手動核准"
              @toggle="toggleAutoAdmit(!autoAdmit)"
            />

            <label v-if="isHost" class="flex items-start gap-3 rounded-xl border border-line px-3 py-3">
              <span class="flex-1">
                <span class="block font-medium">分開錄音的人數上限</span>
                <span class="mt-0.5 block text-xs text-fg-muted">
                  超過的人合併成一個混音檔，避免電腦負擔過重。之後才開始錄到的人適用。
                </span>
              </span>
              <select v-model.number="maxSeparateTracks" class="field h-9 shrink-0 rounded-lg px-2 text-sm">
                <option v-for="n in SEPARATE_TRACK_CHOICES" :key="n" :value="n">{{ n }} 人</option>
              </select>
            </label>

            <ArchiveSettings
              v-if="isHost"
              :status="archiveStatus"
              @pick="archive.pickRoot"
              @reveal="archive.reveal"
              @fetch="archive.fetch"
              @cancel="archive.cancel"
            />
          </div>

          <!-- People -->
          <div v-else-if="panel === 'people'" class="flex-1 overflow-y-auto pb-4 text-sm">
            <div v-if="session.ticket" class="space-y-2 p-4 pb-2">
              <button
                type="button"
                class="flex w-full items-center justify-center gap-2 rounded-lg border border-line-strong py-2 font-medium text-fg transition hover:border-signal/50"
                @click="copyTicket"
              >
                <MIcon name="person_add" :size="16" />
                邀請成員（複製邀請碼）
              </button>
              <button
                v-if="isHost"
                type="button"
                role="switch"
                :aria-checked="autoAdmit"
                class="flex w-full items-center gap-3 rounded-lg px-1 py-1.5 text-left text-xs text-fg-muted"
                @click="toggleAutoAdmit(!autoAdmit)"
              >
                <SwitchTrack :on="autoAdmit" />
                自動允許加入（免逐一核准）
              </button>
            </div>

            <template v-if="pendingPeers.length">
              <h3 class="px-4 pb-1 pt-3 caption text-amber">
                等待加入 · {{ pendingPeers.length }}
              </h3>
              <div v-for="p in pendingPeers" :key="p.peer_id" class="flex items-center gap-3 px-4 py-2">
                <PeerAvatar :seed="p.peer_id" :name="p.display_name" class="h-8 w-8 rounded-lg text-sm" />
                <span class="min-w-0 flex-1 truncate">{{ p.display_name }}</span>
                <button
                  type="button"
                  class="btn-ghost rounded-md px-2.5 py-1.5 text-xs font-medium"
                  @click="roomApi.revokePeer(p.peer_id)"
                >
                  拒絕
                </button>
                <button
                  type="button"
                  class="btn-primary rounded-md px-2.5 py-1.5 text-xs"
                  @click="roomApi.admitPeer(p.peer_id)"
                >
                  允許
                </button>
              </div>
            </template>

            <h3 class="px-4 pb-1 pt-3 caption">
              會議中 · {{ admittedPeers.length || 1 }}
            </h3>
            <div
              v-for="t in tiles"
              :key="t.peerId"
              class="group flex items-center gap-3 px-4 py-2 hover:bg-white/[0.03]"
            >
              <PeerAvatar :seed="t.peerId" :name="t.name" class="h-8 w-8 rounded-lg text-sm" />
              <div class="min-w-0 flex-1">
                <div class="flex items-center gap-1.5">
                  <span class="truncate">{{ t.name }}</span>
                  <span v-if="t.isSelf" class="shrink-0 font-mono text-[10px] text-fg-faint">YOU</span>
                  <MIcon
                    v-if="peers.find((p) => p.peer_id === t.peerId)?.role === 'host'"
                    name="crown"
                    :size="13"
                    class="shrink-0 text-signal"
                  />
                </div>
              </div>
              <span v-if="t.lowQuality" class="text-amber" title="頻寬不足，已自動降畫質保語音">
                <MIcon name="signal_low" :size="16" />
              </span>
              <span :title="t.micOn ? '麥克風開啟' : '麥克風關閉'">
                <VoiceBars v-if="t.micOn" :level="t.level" :active="t.speaking" size="sm" tone="light" />
                <MIcon v-else name="mic_off" :size="16" class="text-coral" />
              </span>
              <button
                v-if="!t.isSelf"
                type="button"
                class="flex h-7 w-7 items-center justify-center rounded-md transition"
                :class="
                  mutedPeers.has(t.peerId)
                    ? 'bg-coral/15 text-coral hover:bg-coral/25'
                    : 'text-fg-faint hover:bg-white/5 hover:text-fg'
                "
                :title="mutedPeers.has(t.peerId) ? '解除靜音' : '將對方靜音'"
                @click="toggleMutePeer(t.peerId)"
              >
                <MIcon :name="mutedPeers.has(t.peerId) ? 'volume_off' : 'volume'" :size="15" />
              </button>
              <button
                v-if="isHost && !t.isSelf"
                type="button"
                class="hidden h-7 w-7 items-center justify-center rounded-md text-coral hover:bg-coral/10 group-hover:flex"
                title="移除"
                @click="roomApi.revokePeer(t.peerId)"
              >
                <MIcon name="user_x" :size="15" />
              </button>
            </div>
          </div>

          <!-- Chat -->
          <template v-else-if="panel === 'chat'">
            <div ref="chatScroller" class="flex-1 space-y-4 overflow-y-auto px-4 py-4 text-sm">
              <div v-if="messages.length === 0" class="flex h-full flex-col items-center justify-center text-center">
                <SpriteArt name="chat-empty" :size="140" />
                <p class="mt-2 max-w-60 text-xs leading-relaxed text-fg-faint">
                  訊息與檔案直接傳給會議中的參與者，不經過任何伺服器。主辦人可以把它們存到自己的電腦。
                </p>
              </div>
              <div v-for="(m, i) in messages" :key="i">
                <div
                  v-if="m.kind === 'system'"
                  class="border-l-2 border-amber bg-amber/5 py-2 pl-3 pr-2 text-xs leading-relaxed text-amber"
                >
                  {{ m.text }}
                </div>
                <template v-else>
                  <div class="flex items-baseline gap-2">
                    <span class="font-semibold" :style="{ color: avatarColor(m.from) }">{{ m.from }}</span>
                    <span class="font-mono text-[10px] text-fg-faint">{{ formatTime(m.at) }}</span>
                  </div>
                  <p v-if="m.kind === 'text'" class="mt-0.5 whitespace-pre-wrap break-words text-fg/90">{{ m.text }}</p>
                  <div v-else class="mt-1.5 rounded-xl border border-line bg-ink-850 p-3">
                    <div class="flex items-center gap-3">
                      <span class="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-signal/10 text-signal">
                        <MIcon name="file" :size="18" />
                      </span>
                      <div class="min-w-0 flex-1">
                        <div class="truncate font-medium" :title="m.filename">{{ m.filename }}</div>
                        <div class="font-mono text-[11px] text-fg-faint">{{ formatBytes(m.sizeBytes) }}</div>
                      </div>
                      <button
                        type="button"
                        class="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-fg-muted hover:bg-white/5 hover:text-signal"
                        title="下載"
                        @click="downloadFile(m)"
                      >
                        <MIcon name="download" :size="18" />
                      </button>
                    </div>
                    <div v-if="transfers[m.id]" class="mt-2 text-xs">
                      <div v-if="transfers[m.id].error" class="text-coral">{{ transfers[m.id].error }}</div>
                      <div v-else-if="transfers[m.id].done" class="break-all text-signal">
                        已儲存：{{ transfers[m.id].savedPath }}
                      </div>
                      <div v-else>
                        <div class="h-1 overflow-hidden rounded-full bg-ink-700">
                          <div
                            class="h-full bg-signal transition-all"
                            :style="{
                              width: `${transfers[m.id].total ? (transfers[m.id].transferred / transfers[m.id].total) * 100 : 0}%`,
                            }"
                          />
                        </div>
                        <div class="mt-1 font-mono text-[11px] text-fg-faint">
                          {{ formatBytes(transfers[m.id].transferred) }} / {{ formatBytes(transfers[m.id].total) }}
                        </div>
                      </div>
                    </div>
                  </div>
                </template>
              </div>
            </div>
            <form
              class="m-3 mt-0 flex items-center gap-1 field rounded-xl p-1"
              @submit.prevent="sendChat"
            >
              <button
                type="button"
                class="btn-ghost h-8 w-8 shrink-0 rounded-lg"
                title="分享檔案（任意大小，按需串流傳輸）"
                @click="pickAndShareFile"
              >
                <MIcon name="attach" :size="18" />
              </button>
              <input
                v-model="chatInput"
                placeholder="傳送訊息"
                class="min-w-0 flex-1 bg-transparent px-1 py-1.5 text-sm focus:outline-none"
              />
              <button
                type="submit"
                :disabled="!chatInput.trim()"
                class="btn-primary h-8 w-8 shrink-0 rounded-lg disabled:bg-transparent disabled:text-fg-faint disabled:opacity-100"
                title="傳送"
              >
                <MIcon name="send" :size="16" :stroke="2" />
              </button>
            </form>
          </template>

          <!-- Resources -->
          <div v-else class="flex-1 overflow-y-auto p-4">
            <div v-if="!isHost && resources.length === 0" class="flex flex-col items-center pt-6 text-center">
              <SpriteArt name="resources-empty" :size="140" />
              <p class="mt-2 text-xs text-fg-faint">尚未獲得房主授權任何企業資源</p>
            </div>
            <ResourcePanel
              v-else
              :session="session"
              :peers="peers"
              :granted-resources="resources"
              :last-result="lastResourceResult"
            />
          </div>
        </aside>
      </transition>
    </div>

    <!-- Hidden audio sinks for every remote audio stream (tiles' <video> are always muted) -->
    <AudioSink
      v-for="a in remoteAudioSinks"
      :key="a.key"
      :stream="a.stream"
      :sink-id="rtc.prefs.value.speaker"
      :muted="mutedPeers.has(a.peerId)"
    />

    <NativeSourcePicker
      v-if="showNativePicker"
      @pick="(s, label) => startNativeShare({ kind: s.kind, id: s.id, label })"
      @cancel="showNativePicker = false"
      @failed="(reason) => { showNativePicker = false; nativeFallback = reason; }"
    />

    <!-- Native capture unavailable: explain and let the user choose -->
    <div
      v-if="nativeFallback"
      class="modal-backdrop"
      @click.self="nativeFallback = null"
    >
      <div
        class="w-[min(440px,100%)] rounded-2xl border border-line-strong bg-ink-900 p-6 text-sm shadow-2xl"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="native-fallback-title"
      >
        <div class="flex items-center gap-3">
          <span class="flex h-9 w-9 items-center justify-center rounded-lg bg-amber/15 text-amber">
            <MIcon name="alert" :size="18" />
          </span>
          <h2 id="native-fallback-title" class="text-lg font-semibold">無法使用原生擷取</h2>
        </div>
        <p class="mt-4 rounded-lg bg-ink-950 p-3 font-mono text-xs leading-relaxed text-fg-muted">{{ nativeFallback }}</p>
        <p class="mt-3 leading-relaxed text-fg-muted">
          要改用「系統預設」方式分享這一次嗎？設定不會變更，下次仍會先嘗試原生擷取。
        </p>
        <div class="mt-5 flex justify-end gap-2 font-medium">
          <button
            type="button"
            class="btn-ghost rounded-lg px-4 py-2"
            @click="nativeFallback = null"
          >
            取消
          </button>
          <button
            type="button"
            class="btn-primary rounded-lg px-4 py-2"
            @click="useSystemShareOnce"
          >
            改用系統預設分享
          </button>
        </div>
      </div>
    </div>

    <!-- Host failover notice -->
    <div
      v-if="hostChangeNotice"
      class="absolute left-1/2 top-14 z-30 flex w-[min(640px,calc(100vw-2rem))] -translate-x-1/2 items-start gap-3 surface-pop rounded-2xl border-amber/30 p-4 text-sm"
    >
      <MIcon name="info" class="mt-0.5 text-amber" :size="18" />
      <p class="flex-1 leading-relaxed text-fg/90">{{ hostChangeNotice }}</p>
      <div class="flex shrink-0 flex-col gap-1.5 sm:flex-row">
        <button
          v-if="session.ticket"
          type="button"
          class="btn-primary rounded-lg px-3 py-1.5 text-xs"
          @click="copyTicket"
        >
          複製新邀請碼
        </button>
        <button
          type="button"
          class="btn-ghost rounded-lg px-3 py-1.5 text-xs font-medium"
          @click="hostChangeNotice = null"
        >
          知道了
        </button>
      </div>
    </div>

    <!-- Toast (top-center, under the status bar) -->
    <transition
      enter-from-class="-translate-y-3 opacity-0"
      enter-active-class="transition duration-200"
      leave-to-class="opacity-0"
      leave-active-class="transition duration-200"
    >
      <div
        v-if="toast"
        class="absolute left-1/2 top-14 z-40 flex max-w-[calc(100vw-2rem)] -translate-x-1/2 items-center gap-2 surface-pop rounded-xl px-4 py-2.5 text-sm"
        :class="toast.tone === 'error' ? 'border-coral/40 text-coral' : 'text-fg'"
      >
        <MIcon :name="toast.tone === 'error' ? 'alert' : 'check'" :size="16" :class="toast.tone === 'error' ? '' : 'text-signal'" />
        {{ toast.text }}
      </div>
    </transition>

    <!-- Waiting for host approval -->
    <div
      v-if="isWaitingApproval"
      class="dot-grid absolute inset-0 z-50 flex flex-col items-center justify-center bg-ink-950 px-6 text-center"
    >
      <SpriteArt name="waiting" :size="220" />
      <h2 class="mt-2 text-2xl font-semibold">正在等待主辦人允許</h2>
      <p class="mt-2 text-sm text-fg-muted">
        對方允許後，你就會加入「<span class="text-fg">{{ session.room_name }}</span>」
      </p>
      <div class="mt-6 h-0.5 w-48 overflow-hidden rounded-full bg-ink-700">
        <div class="h-full w-1/3 animate-[p2p-scan_1.4s_ease-in-out_infinite] rounded-full bg-signal" />
      </div>
      <div class="mt-6 flex items-center gap-2 font-mono text-xs text-fg-faint">
        <PeerAvatar :seed="session.peer_id" :name="session.display_name" class="h-5 w-5 rounded-md text-[10px]" />
        {{ session.display_name }} · {{ session.peer_id.slice(0, 8) }}
      </div>
      <button
        type="button"
        class="mt-8 rounded-lg border border-line-strong px-5 py-2 text-sm font-medium text-fg-muted hover:border-coral/50 hover:text-coral"
        @click="leave"
      >
        取消
      </button>
    </div>
  </div>
</template>
