import { computed, ref } from "vue";
import { roomApi } from "@/shared/tauri";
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

interface PeerStatsSample {
  packetsLost: number;
  packetsReceived: number;
}

/**
 * Publisher-is-Master WebRTC mesh with independent mic/screen toggles
 * and per-peer adaptive quality control via RTCRtpSender.setParameters + getStats().
 */
export function useWebRtcMesh() {
  const peers = new Map<string, RTCPeerConnection>();
  const prevStats = new Map<string, PeerStatsSample>();
  const localStream = ref<MediaStream | null>(null);
  const micStream = ref<MediaStream | null>(null);
  const remoteStreams = ref<Record<string, MediaStream>>({});
  const peerQuality = ref<Record<string, QualityTier>>({});
  let statsTimer: ReturnType<typeof setInterval> | null = null;

  const isMicEnabled = computed(() => micStream.value !== null);

  function refreshRemoteStreamRef(peerId: string, stream: MediaStream) {
    if (stream.getTracks().length === 0) {
      const next = { ...remoteStreams.value };
      delete next[peerId];
      remoteStreams.value = next;
    } else {
      // Clone container MediaStream reference so Vue detects track add/remove changes.
      remoteStreams.value = {
        ...remoteStreams.value,
        [peerId]: new MediaStream(stream.getTracks()),
      };
    }
  }

  function activeLocalStreams(): MediaStream[] {
    const list: MediaStream[] = [];
    if (localStream.value) list.push(localStream.value);
    if (micStream.value) list.push(micStream.value);
    return list;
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
      const current = remoteStreams.value[peerId] ?? new MediaStream();
      if (!current.getTracks().some((t) => t.id === e.track.id)) {
        current.addTrack(e.track);
      }
      e.track.onended = () => {
        current.removeTrack(e.track);
        refreshRemoteStreamRef(peerId, current);
      };
      refreshRemoteStreamRef(peerId, current);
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

  async function stopScreenShare() {
    const prev = localStream.value;
    if (!prev) return;
    localStream.value = null;
    await removeStreamFromPeers(prev);
    prev.getTracks().forEach((t) => t.stop());
  }

  async function publishScreenShare(targetPeerIds: string[]) {
    await stopScreenShare();
    const stream = await navigator.mediaDevices.getDisplayMedia({
      video: true,
      audio: true,
    });
    const videoTrack = stream.getVideoTracks()[0];
    if (videoTrack) {
      if ("contentHint" in videoTrack) {
        videoTrack.contentHint = "detail";
      }
      videoTrack.addEventListener("ended", () => {
        void stopScreenShare();
      });
    }
    localStream.value = stream;
    await addStreamToPeers(stream, targetPeerIds);
  }

  async function toggleMic(targetPeerIds: string[]) {
    if (micStream.value) {
      const prev = micStream.value;
      micStream.value = null;
      await removeStreamFromPeers(prev);
      prev.getTracks().forEach((t) => t.stop());
      return;
    }
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
      },
      video: false,
    });
    micStream.value = stream;
    await addStreamToPeers(stream, targetPeerIds);
  }

  /**
   * Keeps peer connections aligned as participants join or leave:
   * pushes active mic/screen streams to newcomers and re-budgets bitrate across all peers.
   */
  async function syncPeers(admittedPeerIds: string[]) {
    const admittedSet = new Set(admittedPeerIds);
    for (const pid of [...peers.keys()]) {
      if (!admittedSet.has(pid)) {
        closePeer(pid);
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
  }

  async function handleSignal(fromPeerId: string, payload: Record<string, unknown>) {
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
    const nextStreams = { ...remoteStreams.value };
    delete nextStreams[peerId];
    remoteStreams.value = nextStreams;
    const nextQuality = { ...peerQuality.value };
    delete nextQuality[peerId];
    peerQuality.value = nextQuality;
  }

  function closeAll() {
    stopStatsMonitor();
    for (const pc of peers.values()) pc.close();
    peers.clear();
    prevStats.clear();
    localStream.value?.getTracks().forEach((t) => t.stop());
    localStream.value = null;
    micStream.value?.getTracks().forEach((t) => t.stop());
    micStream.value = null;
    remoteStreams.value = {};
    peerQuality.value = {};
  }

  return {
    localStream,
    micStream,
    isMicEnabled,
    remoteStreams,
    peerQuality,
    publishScreenShare,
    stopScreenShare,
    toggleMic,
    syncPeers,
    handleSignal,
    closePeer,
    closeAll,
  };
}
