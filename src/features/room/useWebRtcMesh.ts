import { computed, ref, shallowRef } from "vue";
import { nativeShareApi, roomApi, type NativeShareEvent, type NativeSourceKind } from "@/shared/tauri";
import { nativeShareSupport } from "@/features/room/screenCapturePref";
import {
  nativeSystemAudioSupport,
  startNativeSystemAudio,
  type NativeSystemAudio,
} from "@/features/room/nativeSystemAudio";
import {
  computeBitratePlan,
  type BitratePlan,
  type QualityTier,
} from "@/features/room/bitratePlan";

export { computeBitratePlan, type BitratePlan, type QualityTier };

const ICE_SERVERS: RTCIceServer[] = [
  { urls: "stun:stun.l.google.com:19302" },
  { urls: "stun:stun.cloudflare.com:3478" },
];
const ICE_URLS = ICE_SERVERS.flatMap((s) => (Array.isArray(s.urls) ? s.urls : [s.urls]));

/** Stream ids of native (Rust/libwebrtc) screen shares start with this. */
const NATIVE_STREAM_PREFIX = "native-screen-";

/** A screen share captured and sent by the native libwebrtc stack (no frames in the WebView). */
export interface NativeScreenShare {
  streamId: string;
  hasAudio: boolean;
  kind: NativeSourceKind;
  sourceId: string | null;
  label: string;
  width: number;
  height: number;
}

/**
 * Signal payload for the separate native screen-share connection. The presenter's native side
 * is always the offerer (`from: "sender"`); viewers answer with an ordinary RTCPeerConnection.
 */
interface NativeScreenSignal {
  from: "sender" | "viewer";
  sdp?: RTCSessionDescriptionInit;
  candidate?: RTCIceCandidateInit;
}

interface ScreenReceiver {
  pc: RTCPeerConnection;
  /** Candidates that arrived while the offer was still being applied. */
  pending: RTCIceCandidateInit[];
  ready: boolean;
  streamIds: Set<string>;
}

const DEVICE_PREF_KEY = "meetp2p.devices";

export type PublishKind = "mic" | "camera" | "screen";

/** Which local MediaStream id carries which kind of media; sent to peers over the signal channel. */
type MediaAnnouncement = Record<PublishKind, string | null>;

export interface RemotePeerMedia {
  micOn: boolean;
  cameraOn: boolean;
  /** Mic audio, for level metering. */
  mic: MediaStream | null;
  camera: MediaStream | null;
  screen: MediaStream | null;
  /** Every incoming stream that carries audio (mic and screen-share audio), for playback. */
  audio: MediaStream[];
}

/**
 * Where the screen share's audio comes from:
 * - `native`: OS capture that excludes this app's own playback (no echo)
 * - `browser`: getDisplayMedia audio (may include the meeting audio itself)
 * - `none`: video only
 */
export type ScreenAudioMode = "native" | "browser" | "none";

export interface DevicePrefs {
  mic: string;
  camera: string;
  speaker: string;
}

interface PeerStatsSample {
  /** What the peer reports of our packets (remote-inbound-rtp). */
  packetsLost: number;
  packetsReceived: number;
  /** Our side of the peer's packets (inbound-rtp). */
  inLost: number;
  inReceived: number;
}

/** Loss or delay this bad on a link means the network, not the meeting's size, is the limit. */
const CONGESTED_LOSS = 0.08;
const CONGESTED_RTT_MS = 300;

function lossBetween(lost: number, received: number, prevLost = 0, prevReceived = 0) {
  const deltaLost = Math.max(0, lost - prevLost);
  const total = deltaLost + Math.max(0, received - prevReceived);
  return total > 0 ? deltaLost / total : 0;
}

function loadPrefs(): DevicePrefs {
  try {
    const raw = localStorage.getItem(DEVICE_PREF_KEY);
    if (raw) return { mic: "", camera: "", speaker: "", ...JSON.parse(raw) };
  } catch {
    // ignore
  }
  return { mic: "", camera: "", speaker: "" };
}

function savePrefs(p: DevicePrefs) {
  try {
    localStorage.setItem(DEVICE_PREF_KEY, JSON.stringify(p));
  } catch {
    // ignore
  }
}

/**
 * Publisher-is-Master WebRTC mesh with independent mic / camera / screen toggles,
 * input-device switching without renegotiation (replaceTrack), and per-peer adaptive
 * quality control via RTCRtpSender.setParameters + getStats().
 *
 * Each local source is published as its own MediaStream; its id travels to receivers in the
 * SDP msid, and a `{ media }` signal tells them which id is mic / camera / screen.
 */
export function useWebRtcMesh() {
  const peers = new Map<string, RTCPeerConnection>();
  const prevStats = new Map<string, PeerStatsSample>();
  const announcedTo = new Set<string>();
  /** Links losing packets or slowed down, either way; unlike `peerQuality`, size plays no part. */
  const congestedPeers = ref<Record<string, boolean>>({});
  const congested = computed(() => Object.values(congestedPeers.value).some(Boolean));

  // Local published streams. Identity is kept stable across device switches so the msid
  // the peers already know keeps matching.
  const micStream = shallowRef<MediaStream | null>(null);
  const cameraStream = shallowRef<MediaStream | null>(null);
  const screenStream = shallowRef<MediaStream | null>(null);
  const screenAudioMode = ref<ScreenAudioMode>("none");
  /** Why screen-share audio is missing or degraded, for the UI. */
  const screenAudioNote = ref<string | null>(null);
  let nativeAudio: NativeSystemAudio | null = null;
  /** Presenter side of a native share. */
  const nativeScreen = shallowRef<NativeScreenShare | null>(null);
  /** Local loopback MediaStream for native share self-preview. */
  const nativePreviewStream = shallowRef<MediaStream | null>(null);
  let previewPc: RTCPeerConnection | null = null;
  let previewReady = false;
  let previewPending: RTCIceCandidateInit[] = [];
  const NATIVE_PREVIEW_PEER_ID = "__local_preview__";
  /** Viewers the native share has sent (or is sending) an offer to. */
  const nativeOffered = new Set<string>();
  /** Local candidates held until that viewer's offer has gone out, so order is preserved. */
  const nativeOutbox = new Map<string, Record<string, unknown>[]>();
  const nativeRetries = new Map<string, number>();
  /** Viewer side: one receive-only connection per presenter using the native path. */
  const screenRecv = new Map<string, ScreenReceiver>();
  /** Bumped whenever a local stream's tracks are swapped in place. */
  const localVersion = ref(0);

  // Remote state.
  const remoteRaw = new Map<string, Map<string, MediaStream>>();
  const remoteVersion = ref(0);
  const announcements = ref<Record<string, MediaAnnouncement>>({});
  const peerQuality = ref<Record<string, QualityTier>>({});

  // Devices.
  const devices = shallowRef<MediaDeviceInfo[]>([]);
  const prefs = ref<DevicePrefs>(loadPrefs());

  let statsTimer: ReturnType<typeof setInterval> | null = null;
  let deviceWatch = false;

  const isMicEnabled = computed(() => micStream.value !== null);
  const isCameraEnabled = computed(() => cameraStream.value !== null);
  /** Presenting through either path. */
  const isPresenting = computed(() => screenStream.value !== null || nativeScreen.value !== null);
  /** Screen-share stream for local preview (either WebView getDisplayMedia or native loopback). */
  const localStream = computed(() => screenStream.value ?? nativePreviewStream.value);

  const audioInputs = computed(() => devices.value.filter((d) => d.kind === "audioinput"));
  const videoInputs = computed(() => devices.value.filter((d) => d.kind === "videoinput"));
  const audioOutputs = computed(() => devices.value.filter((d) => d.kind === "audiooutput"));

  // ---------------------------------------------------------------- remote media

  const remoteMedia = computed<Record<string, RemotePeerMedia>>(() => {
    void remoteVersion.value;
    const out: Record<string, RemotePeerMedia> = {};
    const peerIds = new Set([...remoteRaw.keys(), ...Object.keys(announcements.value)]);

    for (const pid of peerIds) {
      const ann = announcements.value[pid];
      const media: RemotePeerMedia = {
        micOn: false,
        cameraOn: false,
        mic: null,
        camera: null,
        screen: null,
        audio: [],
      };

      for (const [sid, stream] of remoteRaw.get(pid) ?? []) {
        const live = stream.getTracks().filter((t) => t.readyState === "live");
        if (live.length === 0) continue;
        const hasVideo = live.some((t) => t.kind === "video");
        const hasAudio = live.some((t) => t.kind === "audio");

        let kind: PublishKind | null;
        if (ann) {
          kind = sid === ann.mic ? "mic" : sid === ann.camera ? "camera" : sid === ann.screen ? "screen" : null;
          // A stream the peer no longer announces is a leftover of a removed track.
          if (!kind) continue;
        } else {
          // Peer hasn't told us yet (or is an older build): best-effort guess.
          kind = hasVideo ? "screen" : "mic";
        }

        if (kind === "mic" && hasAudio) media.mic = stream;
        if (kind === "camera" && hasVideo) media.camera = stream;
        if (kind === "screen" && hasVideo) media.screen = stream;
        if (hasAudio && kind !== "camera") media.audio.push(stream);
      }

      media.micOn = ann ? ann.mic !== null && media.mic !== null : media.mic !== null;
      media.cameraOn = media.camera !== null;
      out[pid] = media;
    }
    return out;
  });

  function bumpRemote() {
    remoteVersion.value++;
  }

  // ---------------------------------------------------------------- connections

  function activeLocalStreams(): MediaStream[] {
    return [micStream.value, cameraStream.value, screenStream.value].filter(
      (s): s is MediaStream => s !== null,
    );
  }

  function currentAnnouncement(): MediaAnnouncement {
    return {
      mic: micStream.value?.id ?? null,
      camera: cameraStream.value?.id ?? null,
      screen: screenStream.value?.id ?? nativeScreen.value?.streamId ?? null,
    };
  }

  async function announce(peerIds: Iterable<string>) {
    const media = currentAnnouncement();
    for (const pid of peerIds) {
      announcedTo.add(pid);
      try {
        await roomApi.sendRtcSignal(pid, { media });
      } catch {
        // Peer may have just left.
      }
    }
  }

  /** Registers an incoming track (from the mesh or a native-share connection); returns its stream id. */
  function attachRemoteTrack(peerId: string, e: RTCTrackEvent): string {
    let byId = remoteRaw.get(peerId);
    if (!byId) {
      byId = new Map();
      remoteRaw.set(peerId, byId);
    }
    const stream = e.streams[0] ?? byId.get("_default") ?? new MediaStream();
    const sid = e.streams[0]?.id ?? "_default";
    if (!e.streams[0] && !stream.getTracks().includes(e.track)) stream.addTrack(e.track);
    if (!byId.has(sid)) {
      byId.set(sid, stream);
      stream.addEventListener("addtrack", bumpRemote);
      stream.addEventListener("removetrack", bumpRemote);
    }
    e.track.addEventListener("ended", bumpRemote);
    e.track.addEventListener("mute", bumpRemote);
    e.track.addEventListener("unmute", bumpRemote);
    bumpRemote();
    return sid;
  }

  function ensureConnection(peerId: string): RTCPeerConnection {
    const existing = peers.get(peerId);
    if (existing) return existing;

    const pc = new RTCPeerConnection({ iceServers: ICE_SERVERS });

    pc.onicecandidate = (e) => {
      if (e.candidate) {
        void roomApi.sendRtcSignal(peerId, { candidate: e.candidate.toJSON() });
      }
    };

    pc.ontrack = (e) => attachRemoteTrack(peerId, e);

    for (const stream of activeLocalStreams()) {
      for (const track of stream.getTracks()) {
        pc.addTrack(track, stream);
      }
    }

    peers.set(peerId, pc);
    startStatsMonitor();
    return pc;
  }

  async function applyBitratePlan(peerId: string, pc: RTCPeerConnection, plan: BitratePlan) {
    for (const sender of pc.getSenders()) {
      if (!sender.track) continue;
      const params = sender.getParameters();
      if (!params.encodings || params.encodings.length === 0) {
        params.encodings = [{}];
      }
      const enc = params.encodings[0];
      if (sender.track.kind === "video") {
        const isScreen = Boolean(screenStream.value?.getVideoTracks().includes(sender.track));
        enc.maxBitrate = isScreen ? plan.screenMaxBitrate : plan.videoMaxBitrate;
        enc.scaleResolutionDownBy = plan.scaleResolutionDownBy;
        enc.maxFramerate = plan.maxFramerate;
      } else if (sender.track.kind === "audio") {
        enc.maxBitrate = plan.audioMaxBitrate;
      }
      try {
        await sender.setParameters(params);
      } catch {
        // Ignore transient InvalidStateError while renegotiating.
      }
    }
    if (peerQuality.value[peerId] !== plan.tier) {
      peerQuality.value = { ...peerQuality.value, [peerId]: plan.tier };
    }
  }

  async function renegotiate(peerId: string, pc: RTCPeerConnection) {
    await applyBitratePlan(peerId, pc, computeBitratePlan(peers.size, 0, 0));
    const offer = await pc.createOffer();
    await pc.setLocalDescription(offer);
    await roomApi.sendRtcSignal(peerId, { sdp: pc.localDescription });
  }

  function startStatsMonitor() {
    if (statsTimer) return;
    statsTimer = setInterval(() => {
      void pollCongestionAndAdapt();
    }, 3000);
  }

  function stopStatsMonitor() {
    if (statsTimer) {
      clearInterval(statsTimer);
      statsTimer = null;
    }
  }

  async function pollCongestionAndAdapt() {
    const count = peers.size;
    if (count === 0) return;

    for (const [peerId, pc] of peers.entries()) {
      if (pc.connectionState === "closed") continue;
      try {
        const stats = await pc.getStats();
        let totalLost = 0;
        let totalRecv = 0;
        let inLost = 0;
        let inReceived = 0;
        let maxRttMs = 0;

        stats.forEach((report) => {
          if (report.type === "remote-inbound-rtp") {
            if (typeof report.packetsLost === "number") totalLost += Math.max(0, report.packetsLost);
            if (typeof report.packetsReceived === "number") totalRecv += report.packetsReceived;
            if (typeof report.roundTripTime === "number") {
              maxRttMs = Math.max(maxRttMs, report.roundTripTime * 1000);
            }
          } else if (report.type === "inbound-rtp") {
            if (typeof report.packetsLost === "number") inLost += Math.max(0, report.packetsLost);
            if (typeof report.packetsReceived === "number") inReceived += report.packetsReceived;
          }
        });

        const prev = prevStats.get(peerId);
        const lossRate = prev ? lossBetween(totalLost, totalRecv, prev.packetsLost, prev.packetsReceived) : 0;
        const inLossRate = prev ? lossBetween(inLost, inReceived, prev.inLost, prev.inReceived) : 0;
        prevStats.set(peerId, { packetsLost: totalLost, packetsReceived: totalRecv, inLost, inReceived });

        const isCongested = lossRate >= CONGESTED_LOSS || inLossRate >= CONGESTED_LOSS || maxRttMs >= CONGESTED_RTT_MS;
        if ((congestedPeers.value[peerId] ?? false) !== isCongested) {
          congestedPeers.value = { ...congestedPeers.value, [peerId]: isCongested };
        }

        if (pc.getSenders().some((s) => s.track)) {
          await applyBitratePlan(peerId, pc, computeBitratePlan(count, lossRate, maxRttMs));
        }
      } catch {
        // Ignore stats error on closing connection.
      }
    }
  }

  async function addStreamToPeers(stream: MediaStream, targetPeerIds: string[]) {
    await announce(targetPeerIds);
    for (const peerId of targetPeerIds) {
      const pc = ensureConnection(peerId);
      const existingTracks = new Set(pc.getSenders().map((s) => s.track));
      for (const track of stream.getTracks()) {
        if (!existingTracks.has(track)) {
          pc.addTrack(track, stream);
        }
      }
      await renegotiate(peerId, pc);
    }
  }

  async function removeStreamFromPeers(stream: MediaStream) {
    await announce(announcedTo);
    const trackSet = new Set(stream.getTracks());
    for (const [peerId, pc] of peers.entries()) {
      let removed = false;
      for (const sender of pc.getSenders()) {
        if (sender.track && trackSet.has(sender.track)) {
          pc.removeTrack(sender);
          removed = true;
        }
      }
      if (removed) {
        await renegotiate(peerId, pc);
      }
    }
  }

  // ---------------------------------------------------------------- devices

  async function refreshDevices() {
    try {
      devices.value = await navigator.mediaDevices.enumerateDevices();
    } catch {
      devices.value = [];
    }
  }

  function startDeviceWatch() {
    if (deviceWatch) return;
    deviceWatch = true;
    navigator.mediaDevices.addEventListener("devicechange", refreshDevices);
    void refreshDevices();
  }

  function stopDeviceWatch() {
    if (!deviceWatch) return;
    deviceWatch = false;
    navigator.mediaDevices.removeEventListener("devicechange", refreshDevices);
  }

  function setPref(kind: keyof DevicePrefs, deviceId: string) {
    prefs.value = { ...prefs.value, [kind]: deviceId };
    savePrefs(prefs.value);
  }

  /** Falls back to the system default when the remembered device is gone. */
  function deviceConstraint(kind: "mic" | "camera"): ConstrainDOMString | undefined {
    const id = prefs.value[kind];
    if (!id) return undefined;
    const list = kind === "mic" ? audioInputs.value : videoInputs.value;
    if (list.length > 0 && !list.some((d) => d.deviceId === id)) return undefined;
    return { exact: id };
  }

  async function acquire(kind: "mic" | "camera"): Promise<MediaStreamTrack> {
    const deviceId = deviceConstraint(kind);
    const constraints: MediaStreamConstraints =
      kind === "mic"
        ? {
            audio: { deviceId, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
            video: false,
          }
        : {
            audio: false,
            video: { deviceId, width: { ideal: 1280 }, height: { ideal: 720 }, frameRate: { ideal: 30 } },
          };
    let stream: MediaStream;
    try {
      stream = await navigator.mediaDevices.getUserMedia(constraints);
    } catch (err) {
      // Remembered device went away between enumerate and open: retry with the default.
      if (deviceId && err instanceof DOMException && err.name === "OverconstrainedError") {
        setPref(kind, "");
        return acquire(kind);
      }
      throw err;
    }
    // Labels are only exposed after the first permission grant.
    void refreshDevices();
    const track = kind === "mic" ? stream.getAudioTracks()[0] : stream.getVideoTracks()[0];
    if (kind === "camera" && "contentHint" in track) track.contentHint = "motion";
    return track;
  }

  /** Track ended underneath us (device unplugged / revoked): turn the source off. */
  const onSourceLost = shallowRef<((kind: PublishKind, reason?: string) => void) | null>(null);

  function watchEnded(track: MediaStreamTrack, kind: PublishKind) {
    track.addEventListener("ended", () => {
      const stream = kind === "mic" ? micStream.value : kind === "camera" ? cameraStream.value : screenStream.value;
      // Ignore tracks we stopped ourselves while switching devices.
      if (!stream?.getTracks().includes(track)) return;
      void stopSource(kind).then(() => onSourceLost.value?.(kind));
    });
  }

  async function startSource(kind: "mic" | "camera", targetPeerIds: string[]) {
    const track = await acquire(kind);
    const stream = new MediaStream([track]);
    watchEnded(track, kind);
    if (kind === "mic") micStream.value = stream;
    else cameraStream.value = stream;
    await addStreamToPeers(stream, targetPeerIds);
  }

  async function stopSource(kind: PublishKind) {
    if (kind === "screen" && nativeScreen.value) {
      stopNativePreviewLoopback();
      nativeScreen.value = null;
      nativeOffered.clear();
      nativeOutbox.clear();
      nativeRetries.clear();
      screenAudioMode.value = "none";
      screenAudioNote.value = null;
      // Tell viewers first so they drop the stream, then tear the native side down.
      await announce(announcedTo);
      await nativeShareApi.stop().catch(() => {});
      return;
    }
    const holder = kind === "mic" ? micStream : kind === "camera" ? cameraStream : screenStream;
    const prev = holder.value;
    if (!prev) return;
    holder.value = null;
    await removeStreamFromPeers(prev);
    prev.getTracks().forEach((t) => t.stop());
    if (kind === "screen") {
      const native = nativeAudio;
      nativeAudio = null;
      screenAudioMode.value = "none";
      screenAudioNote.value = null;
      await native?.stop();
    }
  }

  /** Select an input device; if that source is live, hot-swap the track without renegotiating. */
  async function selectDevice(kind: "mic" | "camera", deviceId: string) {
    setPref(kind, deviceId);
    const stream = kind === "mic" ? micStream.value : cameraStream.value;
    if (!stream) return;
    const old = stream.getTracks()[0];
    // Some webcams can't be opened twice; release before reopening.
    if (kind === "camera") old?.stop();
    const next = await acquire(kind);
    for (const pc of peers.values()) {
      for (const sender of pc.getSenders()) {
        if (sender.track === old) await sender.replaceTrack(next);
      }
    }
    if (old) {
      stream.removeTrack(old);
      old.stop();
    }
    stream.addTrack(next);
    watchEnded(next, kind);
    localVersion.value++;
  }

  function selectSpeaker(deviceId: string) {
    setPref("speaker", deviceId);
  }

  // ---------------------------------------------------------------- public toggles

  async function toggleMic(targetPeerIds: string[]) {
    if (micStream.value) await stopSource("mic");
    else await startSource("mic", targetPeerIds);
  }

  async function toggleCamera(targetPeerIds: string[]) {
    if (cameraStream.value) await stopSource("camera");
    else await startSource("camera", targetPeerIds);
  }

  async function stopScreenShare() {
    await stopSource("screen");
  }

  async function publishScreenShare(targetPeerIds: string[]) {
    // Start the picker immediately, while the click's transient activation is still valid.
    const options: DisplayMediaStreamOptions & Record<string, unknown> = {
          video: true,
          audio: true,
          // Chromium hints; ignored where unsupported.
          systemAudio: "include",
          restrictOwnAudio: true,
          suppressLocalAudioPlayback: false,
        };
    if (!navigator.mediaDevices?.getDisplayMedia) {
      throw new Error("此環境不支援螢幕擷取，請確認應用程式和系統版本。");
    }
    const stream = await navigator.mediaDevices.getDisplayMedia(options);

    await stopScreenShare();
    const support = await nativeSystemAudioSupport();
    const useNative = support?.supported === true;
    // Native audio excludes our playback; never publish both audio sources.
    if (useNative) {
      for (const track of stream.getAudioTracks()) {
        stream.removeTrack(track);
        track.stop();
      }
    }

    let mode: ScreenAudioMode = stream.getAudioTracks().length > 0 ? "browser" : "none";
    let note: string | null = null;
    if (useNative) {
      try {
        nativeAudio = await startNativeSystemAudio((reason) => {
          screenAudioNote.value = `電腦音訊已中斷：${reason}`;
        });
        stream.addTrack(nativeAudio.track);
        mode = "native";
      } catch (err) {
        note = `無法擷取電腦音訊，只會分享畫面（${String(err)}）`;
      }
    } else if (mode === "none") {
      note = support?.reason
        ? `只會分享畫面：${support.reason}`
        : "此平台無法分享電腦音訊，只會分享畫面";
    }
    screenAudioMode.value = mode;
    screenAudioNote.value = note;

    const videoTrack = stream.getVideoTracks()[0];
    if (videoTrack) {
      if ("contentHint" in videoTrack) {
        videoTrack.contentHint = "detail";
      }
      watchEnded(videoTrack, "screen");
    }
    screenStream.value = stream;
    await addStreamToPeers(stream, targetPeerIds);
  }

  // ---------------------------------------------------------------- native screen share

  async function sendNative(peerId: string, msg: NativeScreenSignal) {
    try {
      await roomApi.sendRtcSignal(peerId, { nscreen: msg });
    } catch {
      // Peer may have just left.
    }
  }

  async function offerNative(peerId: string) {
    if (!nativeScreen.value) return;
    nativeOffered.add(peerId);
    nativeOutbox.set(peerId, []);
    try {
      const sdp = await nativeShareApi.offer(peerId);
      await sendNative(peerId, { from: "sender", sdp: { type: "offer", sdp } });
    } catch (err) {
      console.warn("native share offer failed", peerId, err);
      nativeOffered.delete(peerId);
    }
    // Flush candidates gathered while the offer was in flight, in order.
    const queued = nativeOutbox.get(peerId) ?? [];
    nativeOutbox.delete(peerId);
    for (const c of queued) await sendNative(peerId, { from: "sender", candidate: c as RTCIceCandidateInit });
  }

  function stopNativePreviewLoopback() {
    const pc = previewPc;
    previewPc = null;
    previewReady = false;
    previewPending = [];
    if (pc) pc.close();
    if (nativePreviewStream.value) {
      nativePreviewStream.value.getTracks().forEach((t) => t.stop());
      nativePreviewStream.value = null;
    }
  }

  async function startNativePreviewLoopback() {
    stopNativePreviewLoopback();
    const pc = new RTCPeerConnection({ iceServers: [] });
    previewPc = pc;
    const localOutbox: RTCIceCandidateInit[] = [];
    let answerSent = false;

    pc.ontrack = (e) => {
      if (previewPc !== pc || e.track.kind !== "video") return;
      nativePreviewStream.value = new MediaStream([e.track]);
      localVersion.value++;
    };
    pc.onicecandidate = (e) => {
      if (previewPc !== pc || !e.candidate) return;
      const c = e.candidate.toJSON();
      if (!answerSent) {
        localOutbox.push(c);
        return;
      }
      void nativeShareApi
        .candidate(NATIVE_PREVIEW_PEER_ID, c.candidate ?? "", c.sdpMid ?? "0", c.sdpMLineIndex ?? 0)
        .catch(() => {});
    };

    try {
      const offerSdp = await nativeShareApi.offer(NATIVE_PREVIEW_PEER_ID);
      if (previewPc !== pc || !nativeScreen.value) return;
      await pc.setRemoteDescription({ type: "offer", sdp: offerSdp });
      previewReady = true;
      for (const c of previewPending.splice(0)) await pc.addIceCandidate(c).catch(() => {});
      const answer = await pc.createAnswer();
      await pc.setLocalDescription(answer);
      if (previewPc !== pc || !nativeScreen.value) return;
      await nativeShareApi.answer(NATIVE_PREVIEW_PEER_ID, pc.localDescription!.sdp);
      answerSent = true;
      for (const c of localOutbox.splice(0)) {
        await nativeShareApi
          .candidate(NATIVE_PREVIEW_PEER_ID, c.candidate ?? "", c.sdpMid ?? "0", c.sdpMLineIndex ?? 0)
          .catch(() => {});
      }
      void nativeShareApi.setLimits(NATIVE_PREVIEW_PEER_ID, 12_000_000, 30).catch(() => {});
    } catch (err) {
      console.warn("native preview loopback failed", err);
    }
  }

  function onNativeEvent(ev: NativeShareEvent) {
    switch (ev.event) {
      case "ice_candidate": {
        const candidate = { candidate: ev.candidate, sdpMid: ev.sdp_mid, sdpMLineIndex: ev.sdp_mline_index };
        if (ev.peer_id === NATIVE_PREVIEW_PEER_ID) {
          if (!previewPc) return;
          if (!previewReady) previewPending.push(candidate);
          else void previewPc.addIceCandidate(candidate).catch(() => {});
          return;
        }
        const box = nativeOutbox.get(ev.peer_id);
        if (box) box.push(candidate);
        else void sendNative(ev.peer_id, { from: "sender", candidate });
        break;
      }
      case "peer_state":
        if (ev.peer_id === NATIVE_PREVIEW_PEER_ID) break;
        if (ev.state === "failed" && nativeScreen.value && nativeOffered.has(ev.peer_id)) {
          const n = nativeRetries.get(ev.peer_id) ?? 0;
          if (n < 2) {
            nativeRetries.set(ev.peer_id, n + 1);
            setTimeout(() => void offerNative(ev.peer_id), 1000);
          }
        } else if (ev.state === "connected") {
          nativeRetries.delete(ev.peer_id);
        }
        break;
      case "started":
        if (nativeScreen.value) nativeScreen.value = { ...nativeScreen.value, width: ev.width, height: ev.height };
        break;
      case "ended":
        if (nativeScreen.value) void stopSource("screen").then(() => onSourceLost.value?.("screen", ev.reason));
        break;
      case "audio_ended":
        if (nativeScreen.value) {
          screenAudioMode.value = "none";
          screenAudioNote.value = `電腦音訊已中斷：${ev.reason}`;
        }
        break;
    }
  }

  /**
   * Starts a native screen share. Frames go OS capture -> libwebrtc encoder -> network without
   * entering the WebView; viewers get their own receive-only connection for it.
   * Throws (with a user-readable message) if native capture can't start; nothing is published then.
   */
  async function publishNativeScreenShare(
    targetPeerIds: string[],
    source: { kind: NativeSourceKind; id: string | null; label: string },
  ) {
    const support = await nativeShareSupport();
    if (!support.supported) throw new Error(support.reason ?? "此平台不支援原生擷取");

    await stopScreenShare();
    const started = await nativeShareApi.start(
      {
        kind: source.kind,
        source_id: source.id,
        include_audio: support.system_audio,
        max_fps: 30,
        max_bitrate_bps: computeBitratePlan(1, 0, 0).screenMaxBitrate,
        ice_servers: ICE_URLS,
      },
      onNativeEvent,
    );
    nativeScreen.value = {
      streamId: started.stream_id,
      hasAudio: started.has_audio,
      kind: source.kind,
      sourceId: source.id,
      label: source.label,
      width: 0,
      height: 0,
    };
    screenAudioMode.value = started.has_audio ? "native" : "none";
    screenAudioNote.value = started.has_audio
      ? null
      : support.system_audio
        ? "無法擷取電腦音訊，只會分享畫面"
        : "此平台的原生擷取尚不支援電腦音訊，只會分享畫面";

    void startNativePreviewLoopback();
    await announce(targetPeerIds);
    const budget = computeBitratePlan(targetPeerIds.length, 0, 0);
    for (const pid of targetPeerIds) {
      await offerNative(pid);
      void nativeShareApi.setLimits(pid, budget.screenMaxBitrate, budget.maxFramerate).catch(() => {});
    }
  }

  function closeScreenReceiver(peerId: string) {
    const rx = screenRecv.get(peerId);
    if (!rx) return;
    screenRecv.delete(peerId);
    rx.pc.close();
    const byId = remoteRaw.get(peerId);
    for (const sid of rx.streamIds) byId?.delete(sid);
    bumpRemote();
  }

  async function handleNativeScreenSignal(peerId: string, msg: NativeScreenSignal) {
    if (msg.from === "viewer") {
      // We are the presenter: hand the viewer's answer / candidates to the native connection.
      if (!nativeScreen.value) return;
      try {
        if (msg.sdp?.type === "answer" && msg.sdp.sdp) await nativeShareApi.answer(peerId, msg.sdp.sdp);
        else if (msg.candidate?.candidate) {
          await nativeShareApi.candidate(
            peerId,
            msg.candidate.candidate,
            msg.candidate.sdpMid ?? "0",
            msg.candidate.sdpMLineIndex ?? 0,
          );
        }
      } catch (err) {
        console.warn("native share signal failed", peerId, err);
      }
      return;
    }

    // We are a viewer of someone's native share.
    if (msg.sdp?.type === "offer") {
      closeScreenReceiver(peerId);
      const pc = new RTCPeerConnection({ iceServers: ICE_SERVERS });
      const rx: ScreenReceiver = { pc, pending: [], ready: false, streamIds: new Set() };
      screenRecv.set(peerId, rx);
      pc.ontrack = (e) => {
        if (screenRecv.get(peerId) === rx) rx.streamIds.add(attachRemoteTrack(peerId, e));
      };
      pc.onicecandidate = (e) => {
        if (e.candidate) void sendNative(peerId, { from: "viewer", candidate: e.candidate.toJSON() });
      };
      await pc.setRemoteDescription(msg.sdp);
      const answer = await pc.createAnswer();
      await pc.setLocalDescription(answer);
      await sendNative(peerId, { from: "viewer", sdp: pc.localDescription!.toJSON() });
      rx.ready = true;
      for (const c of rx.pending.splice(0)) await pc.addIceCandidate(c).catch(() => {});
    } else if (msg.candidate) {
      const rx = screenRecv.get(peerId);
      if (!rx) return;
      if (!rx.ready) rx.pending.push(msg.candidate);
      else await rx.pc.addIceCandidate(msg.candidate).catch(() => {});
    }
  }

  /**
   * Keeps peer connections aligned as participants join or leave:
   * tells newcomers what we publish, pushes active streams to them, and re-budgets bitrate.
   */
  async function syncPeers(admittedPeerIds: string[]) {
    const admittedSet = new Set(admittedPeerIds);
    for (const pid of [...new Set([...peers.keys(), ...announcedTo])]) {
      if (!admittedSet.has(pid)) {
        closePeer(pid);
      }
    }

    const fresh = admittedPeerIds.filter((pid) => !announcedTo.has(pid));
    if (fresh.length > 0) await announce(fresh);

    if (nativeScreen.value) {
      for (const pid of admittedPeerIds) {
        if (!nativeOffered.has(pid)) await offerNative(pid);
      }
    }

    const active = activeLocalStreams();
    if (active.length > 0) {
      for (const peerId of admittedPeerIds) {
        if (!peers.has(peerId)) {
          const pc = ensureConnection(peerId);
          await renegotiate(peerId, pc);
        }
      }
    }

    // Re-apply baseline per-peer bitrate budget when participant count changes.
    const baseline = computeBitratePlan(peers.size, 0, 0);
    for (const [pid, pc] of peers.entries()) {
      await applyBitratePlan(pid, pc, baseline);
    }
    if (nativeScreen.value) {
      const plan = computeBitratePlan(admittedPeerIds.length, 0, 0);
      for (const pid of nativeOffered) {
        void nativeShareApi.setLimits(pid, plan.screenMaxBitrate, plan.maxFramerate).catch(() => {});
      }
    }
  }

  async function handleSignal(fromPeerId: string, payload: Record<string, unknown>) {
    if (payload.host_mute) {
      if (micStream.value) await stopSource("mic");
      return;
    }
    if (payload.nscreen) {
      await handleNativeScreenSignal(fromPeerId, payload.nscreen as NativeScreenSignal);
      return;
    }
    if (payload.media) {
      const media = payload.media as MediaAnnouncement;
      announcements.value = {
        ...announcements.value,
        [fromPeerId]: media,
      };
      // Their native share ended (or they switched to the WebView path).
      if (!media.screen?.startsWith(NATIVE_STREAM_PREFIX)) closeScreenReceiver(fromPeerId);
      return;
    }

    const pc = ensureConnection(fromPeerId);

    if (payload.sdp) {
      const desc = payload.sdp as RTCSessionDescriptionInit;
      await pc.setRemoteDescription(desc);
      if (desc.type === "offer") {
        const answer = await pc.createAnswer();
        await pc.setLocalDescription(answer);
        await roomApi.sendRtcSignal(fromPeerId, { sdp: pc.localDescription });
      }
    } else if (payload.candidate) {
      await pc.addIceCandidate(payload.candidate as RTCIceCandidateInit);
    }
  }

  function closePeer(peerId: string) {
    closeScreenReceiver(peerId);
    if (nativeOffered.delete(peerId)) void nativeShareApi.removePeer(peerId).catch(() => {});
    nativeOutbox.delete(peerId);
    nativeRetries.delete(peerId);
    peers.get(peerId)?.close();
    peers.delete(peerId);
    prevStats.delete(peerId);
    if (peerId in congestedPeers.value) {
      const rest = { ...congestedPeers.value };
      delete rest[peerId];
      congestedPeers.value = rest;
    }
    announcedTo.delete(peerId);
    remoteRaw.delete(peerId);
    bumpRemote();
    if (announcements.value[peerId]) {
      const next = { ...announcements.value };
      delete next[peerId];
      announcements.value = next;
    }
    if (peerQuality.value[peerId]) {
      const nextQuality = { ...peerQuality.value };
      delete nextQuality[peerId];
      peerQuality.value = nextQuality;
    }
  }

  function closeAll() {
    stopStatsMonitor();
    stopDeviceWatch();
    for (const pc of peers.values()) pc.close();
    peers.clear();
    prevStats.clear();
    congestedPeers.value = {};
    announcedTo.clear();
    for (const holder of [micStream, cameraStream, screenStream]) {
      holder.value?.getTracks().forEach((t) => t.stop());
      holder.value = null;
    }
    void nativeAudio?.stop();
    nativeAudio = null;
    stopNativePreviewLoopback();
    if (nativeScreen.value) void nativeShareApi.stop().catch(() => {});
    nativeScreen.value = null;
    nativeOffered.clear();
    nativeOutbox.clear();
    nativeRetries.clear();
    for (const pid of [...screenRecv.keys()]) closeScreenReceiver(pid);
    screenAudioMode.value = "none";
    screenAudioNote.value = null;
    remoteRaw.clear();
    bumpRemote();
    announcements.value = {};
    peerQuality.value = {};
  }

  return {
    // local
    localStream,
    screenAudioMode,
    screenAudioNote,
    micStream,
    cameraStream,
    screenStream,
    nativeScreen,
    isPresenting,
    localVersion,
    isMicEnabled,
    isCameraEnabled,
    // remote
    remoteMedia,
    peerQuality,
    congested,
    // devices
    prefs,
    audioInputs,
    videoInputs,
    audioOutputs,
    startDeviceWatch,
    refreshDevices,
    selectDevice,
    selectSpeaker,
    onSourceLost,
    // actions
    publishScreenShare,
    publishNativeScreenShare,
    stopScreenShare,
    toggleMic,
    toggleCamera,
    syncPeers,
    handleSignal,
    closePeer,
    closeAll,
  };
}
