import { ref } from "vue";
import { roomApi } from "@/shared/tauri";

const ICE_SERVERS: RTCIceServer[] = [
  { urls: "stun:stun.l.google.com:19302" },
  { urls: "stun:stun.cloudflare.com:3478" },
];

/**
 * Publisher-is-Master WebRTC mesh:
 * Whoever enables mic or screen share pushes directly to every other admitted peer.
 * SDP / ICE signaling is relayed over the Room Master's iroh channel.
 */
export function useWebRtcMesh() {
  const peers = new Map<string, RTCPeerConnection>();
  const localStream = ref<MediaStream | null>(null);
  const remoteStreams = ref<Record<string, MediaStream>>({});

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
      const stream = e.streams[0];
      if (stream) {
        remoteStreams.value = { ...remoteStreams.value, [peerId]: stream };
      }
    };

    if (localStream.value) {
      for (const track of localStream.value.getTracks()) {
        pc.addTrack(track, localStream.value);
      }
    }

    peers.set(peerId, pc);
    return pc;
  }

  function stopScreenShare() {
    localStream.value?.getTracks().forEach((t) => t.stop());
    localStream.value = null;
  }

  async function publishScreenShare(targetPeerIds: string[]) {
    stopScreenShare();
    const stream = await navigator.mediaDevices.getDisplayMedia({
      video: true,
      audio: true,
    });
    stream.getVideoTracks()[0]?.addEventListener("ended", stopScreenShare);
    localStream.value = stream;

    for (const peerId of targetPeerIds) {
      const pc = ensureConnection(peerId);
      const existingTracks = new Set(pc.getSenders().map((s) => s.track));
      for (const track of stream.getTracks()) {
        if (!existingTracks.has(track)) {
          pc.addTrack(track, stream);
        }
      }
      const offer = await pc.createOffer();
      await pc.setLocalDescription(offer);
      await roomApi.sendRtcSignal(peerId, { sdp: pc.localDescription });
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
    const next = { ...remoteStreams.value };
    delete next[peerId];
    remoteStreams.value = next;
  }

  function closeAll() {
    for (const pc of peers.values()) pc.close();
    peers.clear();
    localStream.value?.getTracks().forEach((t) => t.stop());
    localStream.value = null;
    remoteStreams.value = {};
  }

  return {
    localStream,
    remoteStreams,
    publishScreenShare,
    stopScreenShare,
    handleSignal,
    closePeer,
    closeAll,
  };
}
