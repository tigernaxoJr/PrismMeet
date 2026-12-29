// node tools/recorder-bench/run.mjs target/release/PrismMeet.exe <out-dir> [seconds=60] [tracks=0,1,5,10,20]
import { execFile, spawn } from "node:child_process";
import { mkdir, mkdtemp, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { connect, sleep, waitFor } from "../screen-share-e2e/cdp.mjs";

const [exeArg, outArg, secondsArg = "60", tracksArg = "0,1,5,10,20"] = process.argv.slice(2);
const seconds = Number(secondsArg);
const tracks = tracksArg.split(",").map(Number);
if (!exeArg || !outArg || !Number.isSafeInteger(seconds * 10) || seconds < 0.1
    || tracks.some((n) => !Number.isSafeInteger(n) || n < 0)) {
  throw new Error("Usage: node run.mjs <exe> <out-dir> [seconds=60] [tracks=0,1,5,10,20]");
}
const exe = resolve(exeArg);
const out = resolve(outArg);
await mkdir(out, { recursive: true });
const procScript = fileURLToPath(new URL("../screen-share-e2e/proc.ps1", import.meta.url));
const exec = promisify(execFile);
const flag = "meetp2p.recorderBench";
const benchReady = "typeof window.__prismRecorderBench === 'function'";

async function snapshot(pid) {
  const started = performance.now();
  const { stdout } = await exec("powershell.exe", ["-NoProfile", "-File", procScript, "-RootPid", String(pid)]);
  const sample = JSON.parse(stdout);
  if (sample.procs === 0) throw new Error(`No processes under PID ${pid}`);
  return { ...sample, atMs: (started + performance.now()) / 2 };
}

async function freePort() {
  const server = createServer();
  await new Promise((resolveReady, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolveReady);
  });
  const { port } = server.address();
  await new Promise((resolveClose) => server.close(resolveClose));
  return port;
}

async function connectToApp(port) {
  for (let i = 0; i < 60; i++) {
    try { return await connect(port); } catch { await sleep(500); }
  }
  throw new Error(`No app CDP page on port ${port}`);
}

async function measure(n) {
  const profile = await mkdtemp(join(out, "wv-"));
  const port = await freePort();
  const app = spawn(exe, [], {
    env: {
      ...process.env,
      PRISMMEET_RECORDINGS_DIR: out,
      WEBVIEW2_USER_DATA_FOLDER: profile,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    },
    stdio: "ignore",
  });
  let cdp;
  let timeout;
  let midTimer;
  try {
    if (!app.pid) await new Promise((_, reject) => app.once("error", reject));
    cdp = await connectToApp(port);
    await waitFor(cdp, "document.readyState === 'complete' && !!document.querySelector('#app')");
    if (await cdp.evaluate(benchReady)) throw new Error("Recorder benchmark exposed before opt-in");
    await cdp.evaluate(`localStorage.setItem(${JSON.stringify(flag)}, '1')`);
    await cdp.send("Page.reload", { ignoreCache: true });
    await waitFor(cdp, benchReady);
    await sleep(1500);

    const before = await snapshot(app.pid);
    let mid;
    midTimer = setTimeout(() => { mid = snapshot(app.pid).catch(() => undefined); }, seconds * 500);
    const bench = await Promise.race([
      cdp.evaluate(`window.__prismRecorderBench(${n}, ${seconds})`, true),
      new Promise((_, reject) => {
        timeout = setTimeout(() => reject(new Error(`CDP timeout at N=${n}`)), (seconds + 25) * 1000);
      }),
    ]);
    const after = await snapshot(app.pid);
    const middle = await mid;
    const elapsed = (after.atMs - before.atMs) / 1000;
    return {
      n, seconds, ...bench,
      cpuSingleCorePct: (after.cpu_s - before.cpu_s) / elapsed * 100,
      peakSampledWorkingSetMiB: Math.max(before.ws_mb, middle?.ws_mb ?? 0, after.ws_mb),
      peakSampledPrivateMiB: Math.max(before.private_mb, middle?.private_mb ?? 0, after.private_mb),
      processSamples: { before, middle, after },
    };
  } finally {
    clearTimeout(timeout);
    clearTimeout(midTimer);
    cdp?.close();
    if (app.pid && app.exitCode === null) {
      await exec("taskkill.exe", ["/PID", String(app.pid), "/T", "/F"]).catch(() => app.kill());
    }
  }
}

const results = [];
const report = join(out, `ipc-${seconds}s-${Date.now()}.json`);
console.log(`Writing measurements to ${report}`);
for (const n of tracks) {
  console.log(`Measuring N=${n} for ${seconds}s`);
  const row = await measure(n);
  results.push(row);
  await writeFile(report, JSON.stringify(results, null, 2));
  const { processSamples, ...summary } = row;
  console.log(JSON.stringify(summary));
  if (row.firstError) throw new Error(`N=${n}: ${row.firstError}`);
}
