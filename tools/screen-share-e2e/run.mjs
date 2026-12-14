// End-to-end screen-share test: two PrismMeet instances on this machine (A presents, B views).
// Usage: node run.mjs <exe> <mode: system|native> [seconds]
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { connect, sleep, waitFor } from "./cdp.mjs";

const [exe, mode = "native", secsArg = "30"] = process.argv.slice(2);
const SECS = Number(secsArg);
const here = new URL(".", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const hooks = readFileSync(`${here}/hooks.js`, "utf8");
const latency = readFileSync(`${here}/latency.js`, "utf8");

function launch(tag, port, extra = "") {
  const dir = `${tmpdir()}/meetp2p-e2e/ud${tag}`;
  rmSync(dir, { recursive: true, force: true });
  const child = spawn(exe, [], {
    env: {
      ...process.env,
      WEBVIEW2_USER_DATA_FOLDER: dir,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port} ${extra}`,
      RUST_LOG: "meetp2p=info",
    },
    stdio: ["ignore", "ignore", "ignore"],
  });
  return child;
}

function proc(pid) {
  const out = execFileSync("powershell", ["-NoProfile", "-File", `${here}/proc.ps1`, "-RootPid", String(pid)], { encoding: "utf8" });
  return JSON.parse(out);
}

async function cdp(port) {
  for (let i = 0; i < 60; i++) {
    try { return await connect(port); } catch { await sleep(500); }
  }
  throw new Error(`no CDP on ${port}`);
}

const js = (s) => JSON.stringify(s);
const setInput = (placeholder, value) => `(() => {
  const el = [...document.querySelectorAll('input')].find(i => i.placeholder.includes(${js(placeholder)}));
  if (!el) return false;
  el.value = ${js(value)}; el.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`;
const clickText = (text, root = "document") => `(() => {
  const b = [...${root}.querySelectorAll('button')].find(b => b.textContent.trim().includes(${js(text)}) && !b.disabled);
  if (!b) return false; b.click(); return true; })()`;
const clickTitle = (title) => `(() => {
  const b = [...document.querySelectorAll('button')].find(b => b.title === ${js(title)});
  if (!b) return false; b.click(); return true; })()`;

const result = { mode, secs: SECS };
// Moving, timestamped content on the captured screen, identical for both modes. It must sit on the
// display that getDisplayMedia's auto-pick (--use-fake-ui-for-media-stream -> screen:0:0) uses;
// E2E_NATIVE_SCREEN must name the same display for the native picker ("primary" | "secondary").
const BAR_X = process.env.E2E_BAR_X ?? "-520";
const BAR_Y = process.env.E2E_BAR_Y ?? "60";
const NATIVE_SCREEN = process.env.E2E_NATIVE_SCREEN ?? "secondary";
const tsbar = spawn("powershell", ["-NoProfile", "-File", `${here}/tsbar.ps1`, "-X", BAR_X, "-Y", BAR_Y, "-Seconds", String(SECS + 120)], { stdio: "ignore" });
const A = launch("A", 9301, "--use-fake-ui-for-media-stream");
await sleep(1500);
const B = launch("B", 9302);
try {
  const a = await cdp(9301);
  const b = await cdp(9302);
  for (const c of [a, b]) {
    await c.send("Page.enable");
    await c.send("Page.addScriptToEvaluateOnNewDocument", { source: hooks });
    await c.send("Page.reload", { ignoreCache: true });
  }
  await sleep(2500);
  // The first navigation occasionally races the reload; make sure both show the lobby.
  for (const c of [a, b]) {
    try { await waitFor(c, "!!document.querySelector('input')", 15000); }
    catch { await c.send("Page.reload", { ignoreCache: true }); await waitFor(c, "!!document.querySelector('input')", 20000, "lobby after reload"); }
  }

  // A creates the room.
  await waitFor(a, setInput("王小明", "Presenter"), 20000, "A name input");
  await waitFor(a, clickText("新會議"), 10000, "new meeting button");
  await sleep(300);
  await waitFor(a, `(() => { const f = document.querySelector('form'); const i = [...document.querySelectorAll('input')].find(x => !x.placeholder.includes('王小明') && !x.placeholder.includes('邀請碼')); if (!i) return false; i.value = 'perf'; i.dispatchEvent(new Event('input', {bubbles:true})); return true; })()`, 5000, "room name");
  await waitFor(a, `(() => { const btn = [...document.querySelectorAll('form button[type=submit], form button:not([type=button])')].pop(); if (!btn) return false; btn.click(); return true; })()`, 5000, "create submit");
  await waitFor(a, clickTitle("會議詳細資料"), 30000, "info button");
  const ticket = await waitFor(a, "document.querySelector('p.font-mono')?.textContent.trim()", 10000, "ticket");
  await a.evaluate(clickTitle("關閉"));

  // B joins; A admits.
  await waitFor(b, setInput("王小明", "Viewer"), 20000, "B name input");
  await waitFor(b, setInput("邀請碼", ticket), 5000, "ticket input");
  await waitFor(b, `(() => { const f = [...document.querySelectorAll('form')].find(f => f.querySelector('input[placeholder*="邀請碼"]')); if (!f) return false; f.requestSubmit(); return true; })()`, 5000, "join submit");
  await waitFor(a, clickText("允許"), 60000, "admit");
  await waitFor(b, `!!document.querySelector('button[title="分享螢幕"]') && !document.body.textContent.includes('正在要求加入')`, 30000, "B in room");
  await sleep(2000);

  // Choose the capture method through the settings menu.
  await waitFor(a, clickTitle("視訊設定"), 5000, "video settings");
  await sleep(300);
  await waitFor(a, clickText(mode === "native" ? "原生擷取" : "系統預設"), 5000, "capture mode item");
  await sleep(800);
  result.setting_saved = await a.evaluate("localStorage.getItem('meetp2p.screenCapture')");
  await a.evaluate(`document.querySelector('.fixed.inset-0.z-40')?.click()`);

  const idleA = proc(A.pid);
  await sleep(5000);
  const idleA2 = proc(A.pid);
  result.idle = { a_cpu_pct_of_one_core: +((idleA2.cpu_s - idleA.cpu_s) / 5 * 100).toFixed(1), a_ws_mb: idleA2.ws_mb, a_private_mb: idleA2.private_mb };

  // Start sharing.
  await a.evaluate(clickTitle("分享螢幕"), true);
  if (mode === "native") {
    const wantPrimary = NATIVE_SCREEN === "primary";
    await waitFor(a, `(() => { const b = [...document.querySelectorAll('[role=dialog] button:not([role=tab])')].find(b => b.textContent.includes('螢幕') && b.textContent.includes('主要') === ${wantPrimary}); if (!b) return false; b.click(); return true; })()`, 15000, "native picker screen");
  }
  await waitFor(a, `!!document.querySelector('button[title="停止簡報"]')`, 30000, "A presenting");
  await waitFor(b, `[...document.querySelectorAll('video')].some(v => v.videoWidth > 0)`, 30000, "B receiving video");
  await b.evaluate("window.__latExternal = true");
  await b.evaluate(latency);
  await sleep(6000); // warm-up: bandwidth estimation ramp, first keyframes
  await b.evaluate("window.__lat.reset()");

  const s0 = proc(A.pid), sb0 = proc(B.pid), t0 = Date.now();
  await sleep(SECS * 1000);
  const s1 = proc(A.pid), sb1 = proc(B.pid), dt = (Date.now() - t0) / 1000;
  result.presenter = {
    cpu_pct_of_one_core: +((s1.cpu_s - s0.cpu_s) / dt * 100).toFixed(1),
    cpu_pct_total: +((s1.cpu_s - s0.cpu_s) / dt / s1.cores * 100).toFixed(1),
    ws_mb: s1.ws_mb, private_mb: s1.private_mb, procs: s1.procs, cores: s1.cores,
  };
  result.viewer = { cpu_pct_of_one_core: +((sb1.cpu_s - sb0.cpu_s) / dt * 100).toFixed(1), ws_mb: sb1.ws_mb };
  result.latency_ms = await b.evaluate("window.__lat.result()");
  if (process.env.E2E_SHOT) {
  const shot = await b.evaluate(`(() => { const v = [...document.querySelectorAll('video')].find(v => v.videoWidth > 0); const c = document.createElement('canvas'); c.width = v.videoWidth / 2; c.height = v.videoHeight / 2; c.getContext('2d').drawImage(v, 0, 0, c.width, c.height); return c.toDataURL('image/png'); })()`);
  writeFileSync(`${here}/shot-${mode}.png`, Buffer.from(shot.split(',')[1], 'base64'));
  }
  result.b_window = await b.evaluate("({sx: screenX, sy: screenY, ow: outerWidth, oh: outerHeight, iw: innerWidth, ih: innerHeight, dpr: devicePixelRatio, sw: screen.width, sh: screen.height})");

  result.viewer_inbound = await b.evaluate(`(async () => {
    for (const pc of window.__pcs) {
      if (pc.connectionState === 'closed') continue;
      const st = await pc.getStats(); let out = null; const codecs = {};
      st.forEach(r => { if (r.type === 'codec') codecs[r.id] = r.mimeType; });
      st.forEach(r => { if (r.type === 'inbound-rtp' && r.kind === 'video' && r.framesDecoded > 0) out = {
        codec: codecs[r.codecId], width: r.frameWidth, height: r.frameHeight, fps: r.framesPerSecond,
        frames_decoded: r.framesDecoded, frames_dropped: r.framesDropped, freeze_count: r.freezeCount,
        decoder: r.decoderImplementation, avg_decode_ms: r.totalDecodeTime / r.framesDecoded * 1000,
        avg_jitter_buffer_ms: r.jitterBufferEmittedCount ? r.jitterBufferDelay / r.jitterBufferEmittedCount * 1000 : null,
        kbps: null, bytes: r.bytesReceived }; });
      if (out) return out;
    }
    return null; })()`);

  if (mode === "native") {
    result.presenter_native = await a.evaluate("window.__TAURI_INTERNALS__.invoke('native_share_stats')");
  } else {
    result.presenter_outbound = await a.evaluate(`(async () => {
      for (const pc of window.__pcs) {
        const st = await pc.getStats(); let out = null; const codecs = {};
        st.forEach(r => { if (r.type === 'codec') codecs[r.id] = r.mimeType; });
        st.forEach(r => { if (r.type === 'outbound-rtp' && r.kind === 'video' && r.framesEncoded > 0) out = {
          codec: codecs[r.codecId], width: r.frameWidth, height: r.frameHeight, fps: r.framesPerSecond,
          frames_encoded: r.framesEncoded, encoder: r.encoderImplementation, hardware: r.powerEfficientEncoder,
          avg_encode_ms: r.totalEncodeTime / r.framesEncoded * 1000, limitation: r.qualityLimitationReason, target_bitrate: r.targetBitrate }; });
        if (out) return out;
      }
      return null; })()`);
  }

  // Stop and verify the viewer drops the presentation.
  await a.evaluate(clickTitle("停止簡報"), true);
  await waitFor(a, `!!document.querySelector('button[title="分享螢幕"]')`, 10000, "A stopped");
  await sleep(3000);
  result.stop = {
    viewer_presentation_gone: await b.evaluate(`![...document.querySelectorAll('video')].some(v => v.videoWidth > 0 && v.srcObject && v.srcObject.getVideoTracks().some(t => t.readyState === 'live'))`),
    native_stopped: mode === "native"
      ? await a.evaluate("window.__TAURI_INTERNALS__.invoke('native_share_stats').then(() => false, () => true)")
      : null,
  };
  await b.evaluate("window.__lat?.stop()");
} catch (e) {
  result.error = String(e.stack ?? e);
} finally {
  A.kill(); B.kill();
  try { execFileSync("taskkill", ["/F", "/T", "/PID", String(tsbar.pid)]); } catch {}
  try { execFileSync("taskkill", ["/F", "/T", "/PID", String(A.pid)]); } catch {}
  try { execFileSync("taskkill", ["/F", "/T", "/PID", String(B.pid)]); } catch {}
}
const out = JSON.stringify(result, null, 2);
console.log(out);
mkdirSync(`${here}/results`, { recursive: true });
writeFileSync(`${here}/results/result-${mode}-${Date.now()}.json`, out);
