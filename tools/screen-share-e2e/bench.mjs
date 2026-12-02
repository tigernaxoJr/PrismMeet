// Controlled benchmark: one presenter (A) + one viewer (B) on this machine, whole-screen share of
// the same display with the same content, for either capture path.
//   node bench.mjs <exe> <native|system> <static|scroll|motion> [seconds=60] [warmup=8]
// Env: E2E_SCREEN_X/Y (top-left of the captured display, default -1920,0: the display that
// getDisplayMedia's --use-fake-ui auto-pick returns on the test machine), E2E_NATIVE_SCREEN
// (primary|secondary: the same display in the native picker), E2E_VIDEO (motion clip path).
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { connect, sleep, waitFor } from "./cdp.mjs";

const [exe, path = "native", content = "static", secsArg = "60", warmArg = "8"] = process.argv.slice(2);
const SECS = Number(secsArg), WARM = Number(warmArg);
const here = new URL(".", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const SX = Number(process.env.E2E_SCREEN_X ?? -1920), SY = Number(process.env.E2E_SCREEN_Y ?? 0);
const NATIVE_SCREEN = process.env.E2E_NATIVE_SCREEN ?? "secondary";
const VIDEO = process.env.E2E_VIDEO ?? `${tmpdir()}/meetp2p-e2e/motion.mp4`;
const hooks = readFileSync(`${here}/hooks.js`, "utf8");
const latency = readFileSync(`${here}/latency.js`, "utf8");
const ps = (file, args) => execFileSync("powershell", ["-NoProfile", "-File", `${here}/${file}`, ...args], { encoding: "utf8" }).trim();

const result = { path, content, secs: SECS, warmup_s: WARM, started: new Date().toISOString(), checks: {} };
const kids = [];

// ---------------------------------------------------------------- content on the captured display
if (content === "motion") {
  kids.push(spawn("ffplay", ["-loglevel", "error", "-an", "-loop", "0", "-noborder", "-alwaysontop",
    "-left", String(SX), "-top", String(SY), "-x", "1920", "-y", "1080", VIDEO], { stdio: "ignore" }));
  await sleep(2500);
  kids.push(spawn("powershell", ["-NoProfile", "-File", `${here}/content.ps1`, "-Mode", "bar", "-X", String(SX + 36), "-Y", String(SY + 36), "-Seconds", String(SECS + WARM + 240)], { stdio: "ignore" }));
} else {
  kids.push(spawn("powershell", ["-NoProfile", "-File", `${here}/content.ps1`, "-Mode", content, "-X", String(SX), "-Y", String(SY), "-Seconds", String(SECS + WARM + 240)], { stdio: "ignore" }));
}
// Wait until the bar is really on screen (sentinel red/green at the expected place).
for (let i = 0; ; i++) {
  const px = execFileSync("powershell", ["-NoProfile", "-Command",
    `Add-Type -AssemblyName System.Drawing; $b = New-Object System.Drawing.Bitmap 1,1; $g=[System.Drawing.Graphics]::FromImage($b); $g.CopyFromScreen(${SX + 47},${SY + 47},0,0,$b.Size); $p=$b.GetPixel(0,0); "$($p.R),$($p.G),$($p.B)"`], { encoding: "utf8" }).trim();
  const [r, g, b] = px.split(",").map(Number);
  if (r > 150 && g < 80 && b < 80) break;
  if (i > 40) { result.error = `test content not visible (pixel ${px})`; finish(); }
  await sleep(500);
}

// ---------------------------------------------------------------- app instances
function launch(tag, port, extra = "") {
  const dir = `${tmpdir()}/meetp2p-e2e/ud${tag}`;
  rmSync(dir, { recursive: true, force: true });
  return spawn(exe, [], {
    env: { ...process.env, WEBVIEW2_USER_DATA_FOLDER: dir, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port} ${extra}` },
    stdio: "ignore",
  });
}
async function cdp(port) {
  for (let i = 0; i < 60; i++) {
    try { return await connect(port); } catch { await sleep(500); }
  }
  throw new Error(`no CDP on ${port}`);
}
const js = (s) => JSON.stringify(s);
const setInput = (ph, v) => `(() => { const el = [...document.querySelectorAll('input')].find(i => i.placeholder.includes(${js(ph)})); if (!el) return false; el.value = ${js(v)}; el.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`;
const clickText = (t) => `(() => { const b = [...document.querySelectorAll('button')].find(b => b.textContent.trim().includes(${js(t)}) && !b.disabled); if (!b) return false; b.click(); return true; })()`;
const clickTitle = (t) => `(() => { const b = [...document.querySelectorAll('button')].find(b => b.title === ${js(t)}); if (!b) return false; b.click(); return true; })()`;
const presenting = `!!document.querySelector('button[title="停止簡報"]')`;
const receiving = `[...document.querySelectorAll('video')].some(v => v.videoWidth > 0 && v.srcObject && v.srcObject.getVideoTracks().some(t => t.readyState === 'live'))`;
const receivedSize = `(() => { const v = [...document.querySelectorAll('video')].find(v => v.videoWidth > 0); return v ? v.videoWidth + 'x' + v.videoHeight : null; })()`;

// Stats snapshots (cumulative counters; the run reports deltas over the measured window).
const senderSystemSnap = `(async () => {
  const out = []; for (const pc of window.__pcs ?? []) { if (pc.connectionState === 'closed') continue;
    const st = await pc.getStats(); const codecs = {}; const src = {};
    st.forEach(r => { if (r.type === 'codec') codecs[r.id] = r.mimeType; if (r.type === 'media-source' && r.kind === 'video') src[r.id] = r; });
    st.forEach(r => { if (r.type === 'outbound-rtp' && r.kind === 'video') { const s = src[r.mediaSourceId] || {};
      out.push({ id: r.id, codec: codecs[r.codecId], frames_encoded: r.framesEncoded, frames_sent: r.framesSent, bytes: (r.bytesSent || 0) + (r.headerBytesSent || 0),
        width: r.frameWidth, height: r.frameHeight, fps: r.framesPerSecond, encode_s: r.totalEncodeTime, encoder: r.encoderImplementation, hw: r.powerEfficientEncoder,
        qld: r.qualityLimitationDurations, target: r.targetBitrate, src_frames: s.frames, src_w: s.width, src_h: s.height, src_fps: s.framesPerSecond }); } }); }
  return out; })()`;
const receiverSnap = `(async () => {
  const out = []; for (const pc of window.__pcs ?? []) { if (pc.connectionState === 'closed') continue;
    const st = await pc.getStats(); const codecs = {};
    st.forEach(r => { if (r.type === 'codec') codecs[r.id] = r.mimeType; });
    st.forEach(r => { if (r.type === 'inbound-rtp' && r.kind === 'video') out.push({ id: r.id, codec: codecs[r.codecId],
      frames_received: r.framesReceived, frames_decoded: r.framesDecoded, frames_dropped: r.framesDropped, bytes: (r.bytesReceived || 0) + (r.headerBytesReceived || 0),
      width: r.frameWidth, height: r.frameHeight, fps: r.framesPerSecond, freeze_count: r.freezeCount, freeze_s: r.totalFreezesDuration,
      jb_delay: r.jitterBufferDelay, jb_count: r.jitterBufferEmittedCount, decode_s: r.totalDecodeTime, decoder: r.decoderImplementation, hw: r.powerEfficientDecoder,
      packets_lost: r.packetsLost, nack: r.nackCount, pli: r.pliCount }); }); }
  return out; })()`;
const nativeSnap = "window.__TAURI_INTERNALS__.invoke('native_share_stats')";
const proc = (pid) => JSON.parse(ps("proc.ps1", ["-RootPid", String(pid)]));

let A, B;
try {
  A = launch("A", 9501, "--use-fake-ui-for-media-stream");
  await sleep(1500);
  B = launch("B", 9502);
  const a = await cdp(9501), b = await cdp(9502);
  for (const c of [a, b]) {
    await c.send("Page.enable");
    await c.send("Page.addScriptToEvaluateOnNewDocument", { source: hooks });
    await c.send("Page.reload", { ignoreCache: true });
  }
  await sleep(2500);
  for (const c of [a, b]) {
    try { await waitFor(c, "!!document.querySelector('input')", 15000); }
    catch { await c.send("Page.reload", { ignoreCache: true }); await waitFor(c, "!!document.querySelector('input')", 25000, "lobby"); }
  }

  await waitFor(a, setInput("王小明", "Presenter"), 20000, "A name");
  await waitFor(a, clickText("新會議"), 10000);
  await waitFor(a, clickText("開始會議"), 10000);
  await waitFor(a, clickTitle("會議詳細資料"), 30000, "A in room");
  const ticket = await waitFor(a, "document.querySelector('p.font-mono')?.textContent.trim()", 10000, "ticket");
  await a.evaluate(clickTitle("關閉"));
  await waitFor(b, setInput("王小明", "Viewer"), 20000);
  await waitFor(b, setInput("邀請碼", ticket), 5000);
  await waitFor(b, `(() => { const f = [...document.querySelectorAll('form')].find(f => f.querySelector('input[placeholder*="邀請碼"]')); if (!f) return false; f.requestSubmit(); return true; })()`, 5000);
  await waitFor(a, clickText("允許"), 60000, "admit");
  await waitFor(b, `!!document.querySelector('button[title="分享螢幕"]') && !document.body.innerText.includes('正在要求加入')`, 30000, "B in room");

  await waitFor(a, clickTitle("視訊設定"), 5000);
  await sleep(300);
  await waitFor(a, clickText(path === "native" ? "原生擷取" : "系統預設"), 5000);
  await sleep(300);
  await a.evaluate(`document.querySelector('.fixed.inset-0.z-40')?.click()`);
  const wantPrimary = NATIVE_SCREEN === "primary";
  const startShare = async () => {
    await a.evaluate(clickTitle("分享螢幕"), true);
    if (path === "native") {
      await waitFor(a, `(() => { const b = [...document.querySelectorAll('[role=dialog] button:not([role=tab])')].find(b => b.textContent.includes('螢幕') && b.textContent.includes('主要') === ${wantPrimary}); if (!b) return false; b.click(); return true; })()`, 15000, "native picker");
    }
    await waitFor(a, presenting, 30000, "A presenting");
  };
  const stopShare = async () => {
    await a.evaluate(clickTitle("停止簡報"), true);
    await waitFor(a, `!${presenting}`, 10000, "A stopped");
  };

  // ---- functional verification: whole screen shared, displayed, stopped, restarted
  await startShare();
  result.checks.first_share_received = await waitFor(b, receiving, 30000).catch(() => false);
  result.checks.first_share_size = await b.evaluate(receivedSize);
  await stopShare();
  result.checks.stop_removes_presentation = await waitFor(b, `!${receiving}`, 10000).then(() => true, () => false);
  await sleep(1500);
  await startShare();
  result.checks.restart_received = await waitFor(b, receiving, 30000).catch(() => false);
  result.checks.restart_size = await b.evaluate(receivedSize);

  // ---- measurement
  await b.evaluate("window.__latExternal = true; window.__latRegion = { w: 520, h: 110 };");
  await b.evaluate(latency);
  await sleep(WARM * 1000);
  await b.evaluate("window.__lat.reset()");
  const aPids = ps("procs.ps1", ["-RootPid", String(A.pid)]), bPids = ps("procs.ps1", ["-RootPid", String(B.pid)]);
  const gpuP = new Promise((res) => {
    const g = spawn("powershell", ["-NoProfile", "-File", `${here}/gpu.ps1`, "-APids", aPids, "-BPids", bPids, "-Seconds", String(Math.max(5, SECS - 6))]);
    let out = ""; g.stdout.on("data", (d) => (out += d)); g.on("close", () => { try { res(JSON.parse(out)); } catch { res({ error: out }); } });
  });
  const contentPid = kids[0].pid;
  const snap0 = {
    t: Date.now(), a: proc(A.pid), b: proc(B.pid), c: proc(contentPid),
    send: path === "native" ? await a.evaluate(nativeSnap) : await a.evaluate(senderSystemSnap),
    recv: await b.evaluate(receiverSnap),
  };
  await sleep(SECS * 1000);
  const snap1 = {
    t: Date.now(), a: proc(A.pid), b: proc(B.pid), c: proc(contentPid),
    send: path === "native" ? await a.evaluate(nativeSnap) : await a.evaluate(senderSystemSnap),
    recv: await b.evaluate(receiverSnap),
  };
  const dt = (snap1.t - snap0.t) / 1000;
  result.measured_s = +dt.toFixed(1);
  result.gpu = await gpuP;
  const cpu = (x0, x1) => +((x1.cpu_s - x0.cpu_s) / dt * 100).toFixed(1);
  result.presenter = { cpu_pct_one_core: cpu(snap0.a, snap1.a), ws_mb: snap1.a.ws_mb, private_mb: snap1.a.private_mb, procs: snap1.a.procs };
  result.viewer = { cpu_pct_one_core: cpu(snap0.b, snap1.b), ws_mb: snap1.b.ws_mb, private_mb: snap1.b.private_mb, procs: snap1.b.procs };
  result.content_process = { cpu_pct_one_core: cpu(snap0.c, snap1.c) };
  result.cores = snap1.a.cores;

  // receiver: the inbound video stream that moved the most
  const pick = (l0, l1, key) => {
    let best = null;
    for (const r1 of l1) { const r0 = l0.find((x) => x.id === r1.id) ?? {}; const d = (r1[key] ?? 0) - (r0[key] ?? 0); if (!best || d > best.d) best = { r0, r1, d }; }
    return best;
  };
  const rv = pick(snap0.recv, snap1.recv, "bytes");
  if (rv) {
    const { r0, r1 } = rv, d = (k) => (r1[k] ?? 0) - (r0[k] ?? 0);
    result.receiver = {
      codec: r1.codec, decoder: r1.decoder, hw_decoder: r1.hw, size: `${r1.width}x${r1.height}`,
      fps_decoded: +(d("frames_decoded") / dt).toFixed(1), frames_received: d("frames_received"), frames_decoded: d("frames_decoded"),
      frames_dropped: d("frames_dropped"), freezes: d("freeze_count"), freeze_s: +d("freeze_s").toFixed(2),
      kbps: Math.round(d("bytes") * 8 / dt / 1000), avg_decode_ms: d("frames_decoded") ? +(d("decode_s") / d("frames_decoded") * 1000).toFixed(2) : null,
      avg_jitter_buffer_ms: d("jb_count") ? +(d("jb_delay") / d("jb_count") * 1000).toFixed(1) : null,
      packets_lost: d("packets_lost"), nack: d("nack"), pli: d("pli"),
    };
  }
  if (path === "native") {
    const s0 = snap0.send, s1 = snap1.send, p0 = s0.peers[0] ?? {}, p1 = s1.peers[0] ?? {};
    const enc0 = (p0.avg_encode_ms ?? 0) * (p0.frames_encoded ?? 0), enc1 = (p1.avg_encode_ms ?? 0) * (p1.frames_encoded ?? 0);
    const fe = (p1.frames_encoded ?? 0) - (p0.frames_encoded ?? 0);
    result.sender = {
      codec: p1.codec, encoder: p1.encoder, hw_encoder: p1.hardware_encoder, size: `${p1.width}x${p1.height}`,
      captured_frames: s1.capture.frames_captured - s0.capture.frames_captured,
      over_cap_skipped: s1.capture.frames_skipped - s0.capture.frames_skipped,
      frames_encoded: fe, fps_encoded: +(fe / dt).toFixed(1), frames_sent: (p1.frames_sent ?? 0) - (p0.frames_sent ?? 0),
      kbps: Math.round(((p1.bytes_sent ?? 0) - (p0.bytes_sent ?? 0)) * 8 / dt / 1000),
      avg_encode_ms: fe ? +((enc1 - enc0) / fe).toFixed(2) : null, target_bitrate: p1.target_bitrate,
      quality_limitation_now: p1.quality_limitation, capture_readback_ms: +s1.capture.avg_capture_ms.toFixed(2), convert_ms: +s1.capture.avg_convert_ms.toFixed(2),
    };
  } else {
    const sv = pick(snap0.send, snap1.send, "bytes");
    if (sv) {
      const { r0, r1 } = sv, d = (k) => (r1[k] ?? 0) - (r0[k] ?? 0);
      const qld = {}; for (const k of Object.keys(r1.qld ?? {})) qld[k] = +((r1.qld[k] ?? 0) - (r0.qld?.[k] ?? 0)).toFixed(1);
      result.sender = {
        codec: r1.codec, encoder: r1.encoder, hw_encoder: r1.hw, size: `${r1.width}x${r1.height}`, source_size: `${r1.src_w}x${r1.src_h}`,
        captured_frames: d("src_frames"), frames_encoded: d("frames_encoded"), fps_encoded: +(d("frames_encoded") / dt).toFixed(1), frames_sent: d("frames_sent"),
        kbps: Math.round(d("bytes") * 8 / dt / 1000), avg_encode_ms: d("frames_encoded") ? +(d("encode_s") / d("frames_encoded") * 1000).toFixed(2) : null,
        target_bitrate: r1.target, quality_limitation_s: qld,
      };
    }
  }
  result.latency_ms = await b.evaluate("window.__lat.result()");

  await stopShare();
  result.checks.final_stop_removes_presentation = await waitFor(b, `!${receiving}`, 10000).then(() => true, () => false);
} catch (e) {
  result.error = String(e.stack ?? e);
}
finish();

function finish() {
  for (const p of [A, B, ...kids]) {
    if (!p) continue;
    try { execFileSync("taskkill", ["/F", "/T", "/PID", String(p.pid)], { stdio: "ignore" }); } catch {}
  }
  const out = JSON.stringify(result, null, 2);
  mkdirSync(`${here}/results`, { recursive: true });
  writeFileSync(`${here}/results/bench-${path}-${content}-${Date.now()}.json`, out);
  console.log(out);
  process.exit(0);
}
