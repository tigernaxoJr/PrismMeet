const fs=require("fs"); process.chdir(__dirname + "/results");
for (const f of fs.readdirSync(".").filter(f=>f.startsWith("result-")).sort((a,b)=>a.split("-")[2].localeCompare(b.split("-")[2]))) {
  const r=JSON.parse(fs.readFileSync(f));
  if (r.error) { console.log(r.mode, "ERROR", r.error.slice(0,160)); continue; }
  const vi=r.viewer_inbound||{}; const pn=r.presenter_native; const po=r.presenter_outbound;
  console.log(JSON.stringify({mode:r.mode, A_cpu1core:r.presenter.cpu_pct_of_one_core, A_ws:r.presenter.ws_mb, A_priv:r.presenter.private_mb, A_idle_ws:r.idle.a_ws_mb, A_idle_priv:r.idle.a_private_mb, B_cpu1core:r.viewer.cpu_pct_of_one_core,
   lat:r.latency_ms && {n:r.latency_ms.n, miss:r.latency_ms.misses, p50:r.latency_ms.p50, p90:r.latency_ms.p90, min:r.latency_ms.min, max:r.latency_ms.max},
   recv:[vi.codec, vi.width+"x"+vi.height, vi.fps, vi.frames_decoded, vi.frames_dropped, vi.freeze_count, +(vi.avg_decode_ms||0).toFixed(1), +(vi.avg_jitter_buffer_ms||0).toFixed(1), Math.round(vi.bytes/1024)+"KB"],
   send: pn ? {cap: [pn.capture.capture_fps.toFixed(1), pn.capture.frames_captured, pn.capture.frames_skipped, pn.capture.avg_capture_ms.toFixed(2), pn.capture.avg_convert_ms.toFixed(2)], enc: pn.peers[0] && [pn.peers[0].encoder, pn.peers[0].fps, +pn.peers[0].avg_encode_ms.toFixed(1), pn.peers[0].quality_limitation, pn.peers[0].hardware_encoder]} : po && [po.encoder, po.fps, +po.avg_encode_ms.toFixed(1), po.limitation, po.hardware],
   stop:r.stop}));
}
