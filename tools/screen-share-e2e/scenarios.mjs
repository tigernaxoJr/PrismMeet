// Functional scenarios for the native share path (and its fallback), two instances on one machine.
import { spawn, execFileSync } from "node:child_process";
import { rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { connect, sleep, waitFor } from "./cdp.mjs";

const exe = process.argv[2];
const here = new URL(".", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok: !!ok, detail });
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  — " + detail : ""}`);
};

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
const bodyHas = (t) => `document.body.innerText.includes(${js(t)})`;

// A native window with a title we can find in the picker, then close.
const testWin = spawn("powershell", ["-NoProfile", "-Command", `Add-Type -AssemblyName System.Windows.Forms; $f = New-Object System.Windows.Forms.Form; $f.Text = 'MeetP2P-Test-Window'; $f.TopMost = $true; $f.StartPosition = 'Manual'; $f.Location = New-Object System.Drawing.Point(300,300); $t = New-Object System.Windows.Forms.Timer; $t.Interval = 33; $i = 0; $t.Add_Tick({ $script:i++; $f.BackColor = [System.Drawing.Color]::FromArgb(255, ($script:i * 9) % 256, 90, 160) }); $t.Start(); [System.Windows.Forms.Application]::Run($f)`], { stdio: "ignore" });

const A = launch("A", 9401, "--use-fake-ui-for-media-stream");
await sleep(1500);
let B = null;
try {
  const a = await cdp(9401);
  await waitFor(a, setInput("王小明", "Presenter"), 20000, "A name");
  await waitFor(a, clickText("新會議"), 10000);
  await waitFor(a, clickText("開始會議"), 10000);
  await waitFor(a, clickTitle("會議詳細資料"), 30000, "in room");
  const ticket = await waitFor(a, "document.querySelector('p.font-mono')?.textContent.trim()", 10000, "ticket");
  await a.evaluate(clickTitle("關閉"));

  // Settings: choose native, check persistence.
  await waitFor(a, clickTitle("視訊設定"), 5000);
  await sleep(300);
  check("settings menu shows both capture methods", await a.evaluate(`${bodyHas("系統預設")} && ${bodyHas("原生擷取")}`));
  await waitFor(a, clickText("原生擷取"), 5000);
  await sleep(300);
  check("capture method persisted", (await a.evaluate("localStorage.getItem('meetp2p.screenCapture')")) === "native");
  await a.evaluate(`document.querySelector('.fixed.inset-0.z-40')?.click()`);

  // 1. Picker cancel.
  await a.evaluate(clickTitle("分享螢幕"), true);
  await waitFor(a, bodyHas("選擇要分享的內容"), 10000, "picker");
  check("native picker lists screens", await waitFor(a, bodyHas("（主要）"), 10000).catch(() => false));
  await a.evaluate(clickTitle("分享螢幕") /* no-op while modal */);
  await waitFor(a, `(() => { const d = [...document.querySelectorAll('[role=dialog]')].pop(); const b = d && [...d.querySelectorAll('button')].find(b => b.textContent.trim() === '取消'); if (!b) return false; b.click(); return true; })()`, 5000);
  await sleep(500);
  check("cancelling the picker publishes nothing", !(await a.evaluate(presenting)) && !(await a.evaluate(bodyHas("選擇要分享的內容"))));

  // 2. Share before anyone joins; viewer joins mid-share (late joiner gets an offer).
  await a.evaluate(clickTitle("分享螢幕"), true);
  await waitFor(a, clickText("（主要）"), 10000);
  await waitFor(a, presenting, 15000, "A presenting");
  B = launch("B", 9402);
  const b = await cdp(9402);
  await waitFor(b, setInput("王小明", "Viewer"), 20000);
  await waitFor(b, setInput("邀請碼", ticket), 5000);
  await waitFor(b, `(() => { const f = [...document.querySelectorAll('form')].find(f => f.querySelector('input[placeholder*="邀請碼"]')); if (!f) return false; f.requestSubmit(); return true; })()`, 5000);
  await waitFor(a, clickText("允許"), 60000, "admit");
  const lateOk = await waitFor(b, receiving, 30000, "late joiner video").catch(() => false);
  check("participant joining mid-share receives the native share", lateOk);

  // 3. Native path carries system audio in the same stream (Windows WASAPI loopback).
  await sleep(3000);
  const audio = await b.evaluate(`(async () => {
    for (const pc of window.__pcs ?? []) {} // hooks not installed in this script
    const v = [...document.querySelectorAll('audio, video')].map(e => e.srcObject).filter(Boolean);
    return v.some(s => s.getAudioTracks().some(t => t.readyState === 'live'));
  })()`);
  check("viewer gets a live audio track with the native share", audio);
  const st = await a.evaluate("window.__TAURI_INTERNALS__.invoke('native_share_stats')");
  check("presenter has exactly one native viewer connection", st.peers.length === 1 && st.peers[0].state === "connected", JSON.stringify(st.peers.map((p) => p.state)));

  // 4. Rapid stop/start x3.
  for (let i = 0; i < 3; i++) {
    await a.evaluate(clickTitle("停止簡報"), true);
    await waitFor(a, `!${presenting}`, 10000);
    await a.evaluate(clickTitle("分享螢幕"), true);
    await waitFor(a, clickText("（主要）"), 10000);
    await waitFor(a, presenting, 15000);
  }
  const again = await waitFor(b, receiving, 30000, "video after restarts").catch(() => false);
  const st2 = await a.evaluate("window.__TAURI_INTERNALS__.invoke('native_share_stats')");
  check("after 3 stop/start cycles the viewer receives again, one connection", again && st2.peers.length === 1);

  // 5. Window source that disappears.
  await a.evaluate(clickTitle("停止簡報"), true);
  await waitFor(a, `!${presenting}`, 10000);
  await a.evaluate(clickTitle("分享螢幕"), true);
  await waitFor(a, bodyHas("選擇要分享的內容"), 10000);
  await a.evaluate(clickText("視窗"));
  await waitFor(a, clickText("MeetP2P-Test-Window"), 10000, "test window in picker");
  await waitFor(a, presenting, 15000);
  await waitFor(b, receiving, 30000, "window share video");
  execFileSync("taskkill", ["/F", "/T", "/PID", String(testWin.pid)]);
  const tKill = Date.now();
  const stopped = await waitFor(a, `!${presenting}`, 15000, "auto stop").catch(() => false);
  const tStop = Date.now();
  const toast = await waitFor(a, bodyHas("簡報已停止"), 10000).catch(() => false);
  const toastText = await a.evaluate(`[...document.querySelectorAll('.z-40')].map(e => e.innerText).join(' | ')`);
  await sleep(2500);
  check("closing the shared window stops the share and tells the presenter", stopped && toast,
    `stop after ${tStop - tKill} ms, toast after ${Date.now() - 2500 - tKill} ms: ${toastText}`);
  check("viewer drops the presentation when the source disappears", !(await b.evaluate(receiving)));

  // 6. Native start failure -> explained, user chooses the system path.
  const tw2 = spawn("powershell", ["-NoProfile", "-Command", `Add-Type -AssemblyName System.Windows.Forms; $f = New-Object System.Windows.Forms.Form; $f.Text = 'MeetP2P-Vanishing'; [System.Windows.Forms.Application]::Run($f)`], { stdio: "ignore" });
  await sleep(2500);
  await a.evaluate(clickTitle("分享螢幕"), true);
  await waitFor(a, bodyHas("選擇要分享的內容"), 10000);
  await a.evaluate(clickText("視窗"));
  await waitFor(a, bodyHas("MeetP2P-Vanishing"), 10000, "vanishing window listed");
  execFileSync("taskkill", ["/F", "/T", "/PID", String(tw2.pid)]);
  await sleep(1000);
  await a.evaluate(clickText("MeetP2P-Vanishing"));
  const dialog = await waitFor(a, bodyHas("無法使用原生擷取"), 10000).catch(() => false);
  check("failed native start shows the reason and asks before falling back", dialog && !(await a.evaluate(presenting)),
    await a.evaluate(`[...document.querySelectorAll('[role=alertdialog] p')].map(p => p.textContent).join(' | ')`));
  await a.evaluate(clickText("改用系統預設分享"), true);
  const sysOk = await waitFor(a, presenting, 15000).catch(() => false);
  const sysRecv = await waitFor(b, receiving, 30000).catch(() => false);
  check("choosing the system path from the dialog shares via getDisplayMedia", sysOk && sysRecv);
  check("setting is unchanged after one-off fallback", (await a.evaluate("localStorage.getItem('meetp2p.screenCapture')")) === "native");
  await a.evaluate(clickTitle("停止簡報"), true);
} catch (e) {
  check("scenario run", false, String(e.stack ?? e));
} finally {
  for (const p of [A, B, testWin]) {
    if (!p) continue;
    try { execFileSync("taskkill", ["/F", "/T", "/PID", String(p.pid)]); } catch {}
  }
}
const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} passed`);
