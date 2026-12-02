import assert from "node:assert/strict";
import test from "node:test";
import { computeBitratePlan } from "./bitratePlan.ts";

test("steps down video bitrate with viewer count and congestion while preserving voice", () => {
  const high = computeBitratePlan(1, 0, 25);
  assert.equal(high.tier, "high");
  assert.equal(high.scaleResolutionDownBy, 1);
  assert.ok(high.screenMaxBitrate > high.videoMaxBitrate);

  const byPeers = computeBitratePlan(3, 0, 25);
  assert.equal(byPeers.tier, "medium");
  assert.ok(byPeers.videoMaxBitrate < high.videoMaxBitrate);

  const byLoss = computeBitratePlan(1, 0.09, 40);
  assert.equal(byLoss.tier, "low");
  assert.equal(byLoss.scaleResolutionDownBy, 2);
  assert.ok(byLoss.audioMaxBitrate >= 24_000);

  const byRtt = computeBitratePlan(1, 0, 320);
  assert.equal(byRtt.tier, "low");
});
