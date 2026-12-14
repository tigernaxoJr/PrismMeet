// End-to-end meeting-archive test: a host and a guest PrismMeet on this machine (Windows).
// Usage: node run.mjs <exe> [workdir]
// Checks the archive layout (meeting.json, chat.jsonl/md, files/, recordings/, index.jsonl,
// README.md), the copy pace and pause, the size cap, cancel and fetch. Exits 1 on any failure.
import { spawn, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { connect, sleep, waitFor } from "../screen-share-e2e/cdp.mjs";

const [exe, work = join(tmpdir(), "meetp2p-archive-e2e")] = process.argv.slice(2);
if (!exe) {
  console.error("usage: node run.mjs <exe> [workdir]");
  process.exit(2);
}
const here = new URL(".", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const root = join(work, "archive");
const share = join(work, "share");
rmSync(root, { recursive: true, force: true });
rmSync(share, { recursive: true, force: true });
mkdirSync(join(share, "again"), { recursive: true });
writeFileSync(join(share, "notes.txt"), "Bob 的筆記\n");
writeFileSync(join(share, "again", "NOTES.txt"), "Bob 的第二份筆記\n");
writeFileSync(join(share, "plan.md"), "# Alice 的計畫\n");
const mid = Buffer.alloc(6 * 1024 * 1024, 7);
writeFileSync(join(share, "mid.bin"), mid);
const big = Buffer.alloc(60 * 1024 * 1024, 9);
writeFileSync(join(share, "big.bin"), big);
const hooks = readFileSync(`${here}/../screen-share-e2e/hooks.js`, "utf8");
const js = JSON.stringify;
const sha = (buf) => createHash("sha256").update(buf).digest("hex");

function launch(tag, port) {
  const dir = join(work, `ud${tag}`);
  rmSync(dir, { recursive: true, force: true });
  return spawn(exe, [], {
    env: {
      ...process.env,
      WEBVIEW2_USER_DATA_FOLDER: dir,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port} --use-fake-ui-for-media-stream --use-fake-device-for-media-stream --autoplay-policy=no-user-gesture-required`,
      PRISMMEET_RECORDINGS_DIR: root,
    },
    stdio: "ignore",
  });
}
async function cdp(port) {
  for (let i = 0; i < 60; i++) { try { return await connect(port); } catch { await sleep(500); } }
  throw new Error(`no CDP on ${port}`);
}
const setValue = (sel, value) => `(() => { const el = document.querySelector(${js(sel)}); if (!el) return false;
  el.value = ${js(value)}; el.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`;
const clickText = (text) => `(() => { const b = [...document.querySelectorAll('button')].find(b => b.textContent.trim().includes(${js(text)}) && !b.disabled);
  if (!b) return false; b.click(); return true; })()`;
const clickTitle = (title) => `(() => { const b = [...document.querySelectorAll('button')].find(b => b.title === ${js(title)} && !b.disabled);
  if (!b) return false; b.click(); return true; })()`;
const log = (...a) => console.log(`[${new Date().toISOString().slice(11, 23)}]`, ...a);
const checks = [];
const check = (name, ok, detail = "") => { checks.push({ name, ok, detail }); log(ok ? "PASS" : "FAIL", name, detail); };

const panel = (title, tab) => `(() => { const aside = document.querySelector('aside');
  if (aside) { const b = [...aside.querySelectorAll('button')].find(b => b.textContent.trim().startsWith(${js(tab)})); if (b) { b.click(); return true; } }
  const d = [...document.querySelectorAll('button')].find(b => b.title === ${js(title)}); if (!d) return false; d.click(); return true; })()`;
const info = (c) => waitFor(c, panel("會議資訊", "資訊"), 5000, "info panel");
const chatPanel = (c) => waitFor(c, panel("聊天與檔案", "聊天"), 5000, "chat panel");
async function say(c, text) {
  await chatPanel(c);
  await waitFor(c, setValue('input[placeholder="傳送訊息"]', text), 5000, "chat input");
  await sleep(100);
  await waitFor(c, clickTitle("傳送"), 5000, "send");
  await sleep(400);
}
async function shareFile(c, proc, path) {
  await chatPanel(c);
  await c.evaluate(clickTitle("分享檔案（任意大小，按需串流傳輸）"));
  let out;
  try {
    out = execFileSync("powershell.exe", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", `${here}/fill-dialog.ps1`, "-ProcId", String(proc.pid), "-Path", path], { encoding: "utf8" }).trim();
  } catch (e) {
    throw new Error(`dialog: ${String(e.stdout).trim()} | ${String(e.stderr).trim().slice(0, 600)}`);
  }
  log("dialog", path, out);
  await sleep(800);
}
const switchState = (title) => `(() => { const b = [...document.querySelectorAll('button[role="switch"]')].find(b => b.textContent.includes(${js(title)})); return b ? b.getAttribute('aria-checked') : null; })()`;
const clickSwitch = (title) => `(() => { const b = [...document.querySelectorAll('button[role="switch"]')].find(b => b.textContent.includes(${js(title)})); if (!b) return false; b.click(); return true; })()`;
const choose = (label, index) => `(() => { const l = [...document.querySelectorAll('label')].find(l => l.textContent.includes(${js(label)})); const s = l?.querySelector('select'); if (!s) return false;
  s.selectedIndex = ${index}; s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`;
const fileRow = (name) => `(() => { const li = [...document.querySelectorAll('aside li')].find(li => li.querySelector('p')?.textContent.trim() === ${js(name)}); return li ? li.textContent.replace(/\\s+/g, ' ').trim() : null; })()`;
const rowButton = (name, text) => `(() => { const li = [...document.querySelectorAll('aside li')].find(li => li.querySelector('p')?.textContent.trim() === ${js(name)}); const b = li && [...li.querySelectorAll('button')].find(b => b.textContent.trim() === ${js(text)}); if (!b) return false; b.click(); return true; })()`;
const savedLine = `[...document.querySelectorAll('aside p')].map(p => p.textContent.trim()).find(t => t.startsWith('已存')) ?? null`;

const A = launch("A", 9321);
await sleep(1500);
const B = launch("B", 9322);
let midSeconds = null;
try {
  const a = await cdp(9321);
  const b = await cdp(9322);
  for (const c of [a, b]) {
    await c.send("Page.enable");
    await c.send("Page.addScriptToEvaluateOnNewDocument", { source: hooks });
    await c.send("Page.reload", { ignoreCache: true });
  }
  await sleep(2500);
  for (const c of [a, b]) await waitFor(c, "!!document.querySelector('input')", 20000, "lobby");

  await waitFor(a, setValue('input[placeholder="其他人會看到的名字"]', "Alice"), 10000, "A name");
  await waitFor(a, clickText("建立會議"), 5000, "host tab");
  await sleep(300);
  await waitFor(a, "(() => { const f = document.querySelector('form'); if (!f) return false; f.requestSubmit(); return true; })()", 5000, "create");
  await waitFor(a, `!!document.querySelector('button[title="開啟麥克風"]')`, 30000, "A in room");
  await info(a);
  const ticket = await waitFor(a, `[...document.querySelectorAll('p.font-mono')].map(p => p.textContent.trim()).find(t => t.startsWith('mp2p_'))`, 10000, "ticket");

  check("chat saving on by default", (await waitFor(a, switchState("儲存聊天紀錄"), 5000, "chat switch")) === "true");
  check("file saving on by default", (await a.evaluate(switchState("儲存分享的檔案"))) === "true");
  const limits = await a.evaluate(`[...document.querySelectorAll('aside select')].map(s => s.options[s.selectedIndex].textContent.trim())`);
  check("default limits 4 Mbps / 200 MB", js(limits.slice(-2)) === js(["4 Mbps", "200 MB"]), js(limits));
  const shownRoot = await a.evaluate(`[...document.querySelectorAll('p.font-mono')].map(p => p.textContent.trim()).find(t => !t.startsWith('mp2p_')) ?? null`);
  check("archive root shown", shownRoot === root, String(shownRoot));
  check("host alone makes no folder", !existsSync(root) || readdirSync(root).length === 0);
  await a.evaluate(clickSwitch("儲存聊天紀錄"));
  await sleep(300);
  log("room created, chat saving off");

  await waitFor(b, setValue('input[placeholder="其他人會看到的名字"]', "Bob"), 10000, "B name");
  await waitFor(b, clickText("加入會議"), 5000, "join tab");
  await sleep(300);
  await waitFor(b, setValue("textarea", ticket), 5000, "ticket input");
  await waitFor(b, "(() => { const f = document.querySelector('form'); if (!f) return false; f.requestSubmit(); return true; })()", 5000, "join");
  await waitFor(a, clickText("允許"), 60000, "admit");
  await waitFor(b, `!!document.querySelector('button[title="開啟麥克風"]') && !document.body.textContent.includes('等待')`, 30000, "B in room");
  log("guest admitted");
  await sleep(1000);
  check("guest joining makes the folder", existsSync(root) && readdirSync(root).some((d) => existsSync(join(root, d, "meeting.json"))));
  await info(b);
  check("guest sees no archive settings", !(await b.evaluate(`document.body.textContent.includes('會議存檔')`)));

  await say(b, "存檔關閉時的訊息");
  await say(a, "主辦人也說一句");
  await info(a);
  await a.evaluate(clickSwitch("儲存聊天紀錄"));
  await sleep(800);
  await say(b, "開啟後的訊息");
  await shareFile(b, B, join(share, "notes.txt"));
  await shareFile(a, A, join(share, "plan.md"));
  await shareFile(b, B, join(share, "again", "NOTES.txt"));
  await sleep(2000);

  // Rate cap: 6 MB at 4 Mbps (0.5 MB/s) takes ~12 s; pausing holds it.
  const t0 = Date.now();
  await shareFile(b, B, join(share, "mid.bin"));
  await info(a);
  await waitFor(a, `(${fileRow("mid.bin")} ?? '').includes('下載中')`, 10000, "mid copying");
  await sleep(2000);
  await a.evaluate(`window.__TAURI_INTERNALS__.invoke('archive_set_paused', { paused: true })`, true);
  await sleep(800);
  const before = await a.evaluate(fileRow("mid.bin"));
  await sleep(3000);
  const during = await a.evaluate(fileRow("mid.bin"));
  check("pause holds the copy", before === during && during.includes("已暫停"), `${before} | ${during}`);
  check("pause notice shown", await a.evaluate(`document.body.textContent.includes('檔案下載已暫停')`));
  await a.evaluate(`window.__TAURI_INTERNALS__.invoke('archive_set_paused', { paused: false })`, true);
  await waitFor(a, `${fileRow("mid.bin")} === null`, 40000, "mid saved");
  midSeconds = (Date.now() - t0) / 1000;
  check("6 MB at 4 Mbps took about 12 s plus the pause", midSeconds >= 12 && midSeconds < 30, `${midSeconds.toFixed(1)} s`);

  // Size cap: 60 MB is over 50 MB, so it waits for the host.
  await a.evaluate(choose("自動下載大小上限", 0));
  await a.evaluate(choose("下載速度上限", 0));
  await sleep(500);
  await shareFile(b, B, join(share, "big.bin"));
  await info(a);
  const tooLarge = await waitFor(a, `(${fileRow("big.bin")} ?? '').includes('超過大小上限') && ${fileRow("big.bin")}`, 10000, "big too large");
  check("big file waits for the host", !!tooLarge, String(tooLarge));
  // Ask for it at 2 Mbps, cancel mid-way, then ask again with no cap.
  await a.evaluate(rowButton("big.bin", "下載"));
  await waitFor(a, `(${fileRow("big.bin")} ?? '').includes('下載中')`, 10000, "big copying");
  await sleep(2000);
  await a.evaluate(rowButton("big.bin", "取消"));
  await waitFor(a, `(${fileRow("big.bin")} ?? '').includes('已取消')`, 10000, "big cancelled");
  check("cancel leaves no partial file", !readdirSync(root).some((d) => existsSync(join(root, d, "files")) && readdirSync(join(root, d, "files")).some((f) => f.endsWith(".part"))));
  await a.evaluate(choose("下載速度上限", 3));
  await sleep(500);
  await a.evaluate(rowButton("big.bin", "下載"));
  await waitFor(a, `${fileRow("big.bin")} === null`, 60000, "big saved");
  log("big saved");

  // A short recording lands in recordings/.
  await a.evaluate(clickTitle("開啟麥克風"), true);
  await sleep(800);
  await a.evaluate(clickTitle("錄製會議音訊（每位成員各存一個檔案）"), true);
  await sleep(3000);
  await a.evaluate(clickTitle("停止錄音"), true);
  await waitFor(a, "document.body.textContent.includes('錄音已儲存')", 15000, "saved card");
  await say(a, "會議結束");
  await info(a);
  await sleep(500);
  check("panel shows what was saved", (await a.evaluate(savedLine)) === "已存 4 則訊息、5 個檔案", String(await a.evaluate(savedLine)));

  await b.evaluate(clickText("離開"), true);
  await sleep(2000);
  await a.evaluate(clickText("離開"), true);
  await sleep(2000);
} catch (e) {
  check("script", false, String(e));
} finally {
  for (const p of [A, B]) {
    if (p.pid && p.exitCode === null) { try { execFileSync("taskkill.exe", ["/PID", String(p.pid), "/T", "/F"]); } catch {} }
  }
}

const meetings = existsSync(root) ? readdirSync(root).filter((d) => existsSync(join(root, d, "meeting.json"))) : [];
check("one meeting folder", meetings.length === 1, readdirSync(root).join(" | "));
check("archive README and index", existsSync(join(root, "README.md")) && existsSync(join(root, "index.jsonl")));
if (meetings.length) {
  const dir = join(root, meetings[0]);
  check("folder named date_time_room", /^\d{4}-\d\d-\d\d_\d{4}_Alice 的會議$/.test(meetings[0]), meetings[0]);
  log("meeting folder", readdirSync(dir).sort().join(" | "));
  const m = JSON.parse(readFileSync(join(dir, "meeting.json"), "utf8"));
  check("meeting.json schema and end", m.schema === "prismmeet-meeting/1" && typeof m.ended_at === "string", `${m.schema} ${m.ended_at}`);
  check("participants with stays", js(m.participants.map((p) => [p.name, p.role, p.sessions.length, !!p.sessions[0].left_at])) === js([["Alice", "host", 1, true], ["Bob", "guest", 1, true]]), js(m.participants));
  const files = Object.fromEntries(m.files.map((f) => [f.name, f]));
  check("every file saved with hash", m.files.length === 5 && m.files.every((f) => f.status === "saved" && /^[0-9a-f]{64}$/.test(f.sha256)), js(m.files.map((f) => [f.name, f.status, f.reason, f.path])));
  check("same name kept apart", files["NOTES.txt"]?.path === "files/NOTES (2).txt", files["NOTES.txt"]?.path);
  check("hashes match", files["big.bin"]?.sha256 === sha(big) && files["mid.bin"]?.sha256 === sha(mid));
  check("guest file content", readFileSync(join(dir, "files", "notes.txt"), "utf8") === "Bob 的筆記\n");
  check("host file content", readFileSync(join(dir, "files", "plan.md"), "utf8") === "# Alice 的計畫\n");
  check("big file intact", readFileSync(join(dir, "files", "big.bin")).equals(big));
  check("recording listed", m.recordings.length === 1 && /^recordings\/\d{6}$/.test(m.recordings[0].path) && !!m.recordings[0].ended_at && existsSync(join(dir, m.recordings[0].path, "recording.json")), js(m.recordings));
  check("chat counted", m.chat?.messages === 4, js(m.chat));
  const lines = readFileSync(join(dir, "chat.jsonl"), "utf8").trim().split("\n").map((l) => JSON.parse(l));
  log("chat.jsonl types", lines.map((l) => l.type).join(","));
  const texts = lines.filter((l) => l.type === "message").map((l) => l.text);
  check("messages in order, once", js(texts) === js(["存檔關閉時的訊息", "主辦人也說一句", "開啟後的訊息", "會議結束"]), js(texts));
  check("events logged", ["file", "recording_start", "recording_stop", "leave"].every((t) => lines.some((l) => l.type === t)));
  check("chat ids link to people", lines.filter((l) => l.peer_id).every((l) => m.participants.some((p) => p.peer_id === l.peer_id)));
  console.log(readFileSync(join(dir, "chat.md"), "utf8"));
  const index = readFileSync(join(root, "index.jsonl"), "utf8").trim().split("\n").map((l) => JSON.parse(l));
  check("index row", index.length === 1 && index[0].folder === meetings[0] && index[0].files_saved === 5 && index[0].messages === 4 && index[0].recordings === 1, js(index));
  check("notes folder", existsSync(join(dir, "notes")));
}
const failed = checks.filter((c) => !c.ok);
console.log(failed.length ? `FAILED ${failed.length}: ${JSON.stringify(failed)}` : `all ${checks.length} checks passed`);
process.exitCode = failed.length ? 1 : 0;
