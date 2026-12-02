import { computed, ref, shallowRef } from "vue";
import { roomApi } from "@/shared/tauri";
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
  packetsLost: number;
  packetsReceived: number;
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

  // Local published streams. Identity is kept stable across device switches so the msid
  // the peers already know keeps matching.
  const micStream = shallowRef<MediaStream | null>(null);
  const cameraStream = shallowRef<MediaStream | null>(null);
  const screenStream = shallowRef<MediaStream | null>(null);
  const screenAudioMode = ref<ScreenAudioMode>("none");
  /** Why screen-share audio is missing or degraded, for the UI. */
  const screenAudioNote = ref<string | null>(null);
  let nativeAudio: NativeSystemAudio | null = null;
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
  /** Back-compat alias: the screen-share stream. */
  const localStream = screenStream;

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
      screen: screenStream.value?.id ?? null,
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

  function ensureConnection(peerId: string): RTCPeerConnection {
    const existing = peers.get(peerId);
    if (existing) return existing;

    const pc = new RTCPeerConnection({ iceServers: ICE_SERVERS });

    pc.onicecandidate = (e) => {
      if (e.candidate) {
        void roomApi.sendRtcSignal(peerId, { candidate: e.candidate.toJSON() });
      }
    };

    pc.ontrack = (e) => {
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
    };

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
        enc.maxBitrate = plan.videoMaxBitrate;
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
      if (pc.connectionState === "closed" || pc.getSenders().every((s) => !s.track)) {
        continue;
      }
      try {
        const stats = await pc.getStats();
        let totalLost = 0;
        let totalRecv = 0;
        let maxRttMs = 0;

        stats.forEach((report) => {
          if (report.type === "remote-inbound-rtp") {
            if (typeof report.packetsLost === "number") totalLost += Math.max(0, report.packetsLost);
            if (typeof report.packetsReceived === "number") totalRecv += report.packetsReceived;
            if (typeof report.roundTripTime === "number") {
              maxRttMs = Math.max(maxRttMs, report.roundTripTime * 1000);
            }
          }
        });

        const prev = prevStats.get(peerId);
        let lossRate = 0;
        if (prev) {
          const deltaLost = Math.max(0, totalLost - prev.packetsLost);
          const deltaRecv = Math.max(0, totalRecv - prev.packetsReceived);
          const denom = deltaLost + deltaRecv;
          if (denom > 0) lossRate = deltaLost / denom;
        }
        prevStats.set(peerId, { packetsLost: totalLost, packetsReceived: totalRecv });

        const plan = computeBitratePlan(count, lossRate, maxRttMs);
        await applyBitratePlan(peerId, pc, plan);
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
  const onSourceLost = shallowRef<((kind: PublishKind) => void) | null>(null);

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
    await stopScreenShare();
    const support = await nativeSystemAudioSupport();
    const useNative = support?.supported === true;

    // With native capture the browser must not grab audio too (it would include our playback).
    const options: DisplayMediaStreamOptions & Record<string, unknown> = useNative
      ? { video: true, audio: false }
      : {
          video: true,
          audio: true,
          // Chromium hints; ignored where unsupported.
          systemAudio: "include",
          restrictOwnAudio: true,
          suppressLocalAudioPlayback: false,
        };
    const stream = await navigator.mediaDevices.getDisplayMedia(options);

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
  }

  async function handleSignal(fromPeerId: string, payload: Record<string, unknown>) {
    if (payload.media) {
      announcements.value = {
        ...announcements.value,
        [fromPeerId]: payload.media as MediaAnnouncement,
      };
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
    peers.get(peerId)?.close();
    peers.delete(peerId);
    prevStats.delete(peerId);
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
    announcedTo.clear();
    for (const holder of [micStream, cameraStream, screenStream]) {
      holder.value?.getTracks().forEach((t) => t.stop());
      holder.value = null;
    }
    void nativeAudio?.stop();
    nativeAudio = null;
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
    localVersion,
    isMicEnabled,
    isCameraEnabled,
    // remote
    remoteMedia,
    peerQuality,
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
    stopScreenShare,
    toggleMic,
    toggleCamera,
    syncPeers,
    handleSignal,
    closePeer,
    closeAll,
  };
}
