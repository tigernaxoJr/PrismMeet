// 用真實麥克風錄一段，再比較各種錄音設定的大小。
//   node tools/recorder-bench/mic.mjs target/release/PrismMeet.exe [秒數=60] [輸出資料夾] [--device 名稱片段] [--fake]
// 錄音走跟會議相同的 getUserMedia 設定（回音消除、降噪、自動增益）。
// --fake 改用 Chromium 的假麥克風，只用來檢查流程是否接通。
import { execFile, spawn } from "node:child_process";
import { mkdir, mkdtemp } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { connect, sleep, waitFor } from "../screen-share-e2e/cdp.mjs";

const exec = promisify(execFile);
const argv = process.argv.slice(2);
const flags = { fake: false, device: "" };
const positional = [];
for (let i = 0; i < argv.length; i++) {
  if (argv[i] === "--fake") flags.fake = true;
  else if (argv[i] === "--device") flags.device = argv[++i] ?? "";
  else positional.push(argv[i]);
}
const [exeArg, secondsArg = "60", outArg = join(tmpdir(), "prismmeet-mic-test")] = positional;
const seconds = Number(secondsArg);
if (!exeArg || !Number.isInteger(seconds) || seconds < 25) {
  console.error("用法：node tools/recorder-bench/mic.mjs <PrismMeet.exe> [秒數>=25，預設 60] [輸出資料夾] [--device 名稱片段] [--fake]");
  process.exit(2);
}
const exe = resolve(exeArg);
const out = resolve(outArg);
await mkdir(out, { recursive: true });
const repo = fileURLToPath(new URL("../..", import.meta.url));
const quiet = 20;

console.log("準備比較工具（第一次會編譯一下）…");
await exec("cargo", ["build", "--release", "-q", "-p", "meetp2p-recorder", "--example", "dtx_probe"], { cwd: repo });
const probe = join(repo, "target", "release", "examples", process.platform === "win32" ? "dtx_probe.exe" : "dtx_probe");

async function freePort() {
  const server = createServer();
  await new Promise((ok, fail) => { server.once("error", fail); server.listen(0, "127.0.0.1", ok); });
  const { port } = server.address();
  await new Promise((ok) => server.close(ok));
  return port;
}

const port = await freePort();
const profile = await mkdtemp(join(out, "wv-"));
const browserArgs = [`--remote-debugging-port=${port}`, "--use-fake-ui-for-media-stream"];
if (flags.fake) browserArgs.push("--use-fake-device-for-media-stream");
const app = spawn(exe, [], {
  env: {
    ...process.env,
    PRISMMEET_RECORDINGS_DIR: out,
    WEBVIEW2_USER_DATA_FOLDER: profile,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: browserArgs.join(" "),
  },
  stdio: "ignore",
});

let cdp;
let ticker;
try {
  for (let i = 0; i < 60 && !cdp; i++) {
    try { cdp = await connect(port); } catch { await sleep(500); }
  }
  if (!cdp) throw new Error("連不上 PrismMeet 的除錯埠");
  await waitFor(cdp, "document.readyState === 'complete' && !!document.querySelector('#app')");
  await cdp.evaluate("localStorage.setItem('meetp2p.recorderBench', '1')");
  await cdp.send("Page.reload", { ignoreCache: true });
  await waitFor(cdp, "typeof window.__prismRecorderMic === 'function'");
  await sleep(1000);

  console.log("");
  console.log(`錄音 ${seconds} 秒：`);
  console.log(`  0–${quiet} 秒：保持安靜，不要說話（量房間底噪）`);
  console.log(`  ${quiet} 秒之後：正常說話，句子之間自然停頓`);
  console.log("");
  for (const n of [3, 2, 1]) { process.stdout.write(`${n}… `); await sleep(1000); }
  console.log("開始！現在請保持安靜。");

  const started = Date.now();
  ticker = setInterval(() => {
    const t = Math.round((Date.now() - started) / 1000);
    if (t === quiet) console.log(`[${t}s] ▶ 現在開始說話`);
    else if (t > 0 && t % 5 === 0) console.log(`[${t}s] ${t < quiet ? "安靜中" : "說話中"}，還剩 ${seconds - t} 秒`);
  }, 1000);
  const result = await cdp.evaluate(`window.__prismRecorderMic(${seconds}, ${JSON.stringify(flags.device)})`, true);
  clearInterval(ticker);
  const { echoCancellation, noiseSuppression, autoGainControl, sampleRate } = result.settings;
  console.log("");
  console.log(`錄音完成：${result.path}`);
  console.log(`麥克風：${result.device}（回音消除 ${echoCancellation}、降噪 ${noiseSuppression}、自動增益 ${autoGainControl}、${sampleRate} Hz）`);
  console.log("");
  const { stdout } = await exec(probe, ["--input", result.path, "--split", String(quiet)]);
  console.log(stdout);
  console.log(`各設定的 .opus 檔在 ${out}，可以播放聽聽看說話開頭有沒有被切掉。`);
} finally {
  clearInterval(ticker);
  cdp?.close();
  if (app.pid && app.exitCode === null) {
    await exec("taskkill.exe", ["/PID", String(app.pid), "/T", "/F"]).catch(() => app.kill());
  }
}
