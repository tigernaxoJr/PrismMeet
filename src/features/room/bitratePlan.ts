export type QualityTier = "high" | "medium" | "low";

export interface BitratePlan {
  tier: QualityTier;
  videoMaxBitrate: number;
  screenMaxBitrate: number;
  scaleResolutionDownBy: number;
  maxFramerate: number;
  audioMaxBitrate: number;
}

/**
 * Computes per-peer WebRTC encoding limits based on viewer count and network congestion.
 * Always keeps Opus audio intelligible (min 24 kbps) while stepping down video first.
 */
export function computeBitratePlan(
  peerCount: number,
  lossRate: number,
  rttMs: number,
): BitratePlan {
  if (peerCount >= 5 || lossRate >= 0.08 || rttMs >= 300) {
    return {
      tier: "low",
      videoMaxBitrate: 350_000,
      screenMaxBitrate: 350_000,
      scaleResolutionDownBy: 2,
      maxFramerate: 10,
      audioMaxBitrate: 24_000,
    };
  }
  if (peerCount >= 3 || lossRate >= 0.03 || rttMs >= 150) {
    return {
      tier: "medium",
      videoMaxBitrate: 1_000_000,
      screenMaxBitrate: 2_000_000,
      scaleResolutionDownBy: 1.5,
      maxFramerate: 15,
      audioMaxBitrate: 48_000,
    };
  }
  return {
    tier: "high",
    videoMaxBitrate: 2_500_000,
    screenMaxBitrate: 8_000_000,
    scaleResolutionDownBy: 1,
    maxFramerate: 30,
    audioMaxBitrate: 64_000,
  };
}
