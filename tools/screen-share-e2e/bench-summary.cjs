// Summarise results/bench-*.json into markdown tables: mean and [min–max] per path x content.
const fs = require("fs");
const dir = process.argv[2] ?? `${__dirname}/results`;
const runs = fs.readdirSync(dir).filter((f) => f.startsWith("bench-")).map((f) => ({ f, ...JSON.parse(fs.readFileSync(`${dir}/${f}`)) }));
const ok = runs.filter((r) => !r.error);
const failed = runs.filter((r) => r.error);

const get = (o, p) => p.split(".").reduce((x, k) => (x == null ? x : x[k]), o);
// GPU engine counters occasionally return garbage (e.g. 3e12 %); anything above 100 % per engine
// type is dropped and counted.
let gpuOutliers = 0;
const gpu = (v) => (typeof v === "number" && v > 100 ? (gpuOutliers++, null) : v);
const stat = (vals, digits = 1) => {
  const v = vals.filter((x) => typeof x === "number" && Number.isFinite(x));
  if (!v.length) return "—";
  const mean = v.reduce((a, b) => a + b, 0) / v.length;
  const f = (x) => x.toFixed(digits);
  return v.length === 1 ? f(mean) : `${f(mean)} [${f(Math.min(...v))}–${f(Math.max(...v))}]`;
};
const uniq = (vals) => [...new Set(vals.filter((x) => x != null).map(String))].join(" / ") || "—";

const rows = [
  ["量測次數（每次量測秒數）", (rs) => `${rs.length}（${uniq(rs.map((r) => r.measured_s))} s）`],
  ["功能檢查（分享／顯示／停止／重開／再停止）", (rs) => `${rs.filter((r) => Object.values(r.checks).every((v) => v === true || typeof v === "string")).length}/${rs.length} 全過`],
  ["編碼格式／編碼器", (rs) => uniq(rs.map((r) => `${get(r, "sender.codec")} ${get(r, "sender.encoder")}`))],
  ["硬體編碼（powerEfficientEncoder）", (rs) => uniq(rs.map((r) => get(r, "sender.hw_encoder")))],
  ["傳送解析度", (rs) => uniq(rs.map((r) => get(r, "sender.size")))],
  ["接收解析度", (rs) => uniq(rs.map((r) => get(r, "receiver.size")))],
  ["擷取影格／秒（進入編碼前）", (rs) => stat(rs.map((r) => get(r, "sender.captured_frames") / r.measured_s))],
  ["編碼影格率 fps", (rs) => stat(rs.map((r) => get(r, "sender.fps_encoded")))],
  ["傳送碼率 kbps", (rs) => stat(rs.map((r) => get(r, "sender.kbps")), 0)],
  ["平均編碼時間 ms／幀", (rs) => stat(rs.map((r) => get(r, "sender.avg_encode_ms")), 2)],
  ["接收解碼影格率 fps", (rs) => stat(rs.map((r) => get(r, "receiver.fps_decoded")))],
  ["接收端丟幀 framesDropped", (rs) => stat(rs.map((r) => get(r, "receiver.frames_dropped")), 0)],
  ["凍結次數 freezeCount", (rs) => stat(rs.map((r) => get(r, "receiver.freezes")), 0)],
  ["封包遺失", (rs) => stat(rs.map((r) => get(r, "receiver.packets_lost")), 0)],
  ["接收 jitter buffer ms", (rs) => stat(rs.map((r) => get(r, "receiver.avg_jitter_buffer_ms")))],
  ["畫面延遲 p50 ms", (rs) => stat(rs.map((r) => get(r, "latency_ms.p50")), 0)],
  ["畫面延遲 p90 ms", (rs) => stat(rs.map((r) => get(r, "latency_ms.p90")), 0)],
  ["延遲樣本數（未解出）", (rs) => `${stat(rs.map((r) => get(r, "latency_ms.n")), 0)}（${stat(rs.map((r) => (get(r, "latency_ms.misses") ?? 0) + (get(r, "latency_ms.outOfRange") ?? 0)), 0)}）`],
  ["分享端 CPU（單核 %）", (rs) => stat(rs.map((r) => get(r, "presenter.cpu_pct_one_core")))],
  ["分享端 working set MB", (rs) => stat(rs.map((r) => get(r, "presenter.ws_mb")), 0)],
  ["分享端 private MB", (rs) => stat(rs.map((r) => get(r, "presenter.private_mb")), 0)],
  ["分享端 GPU 3D %", (rs) => stat(rs.map((r) => gpu(get(r, "gpu.a.3d"))), 2)],
  ["分享端 GPU Copy %", (rs) => stat(rs.map((r) => get(r, "gpu.a.copy")), 2)],
  ["分享端 GPU VideoEncode %", (rs) => stat(rs.map((r) => get(r, "gpu.a.videoencode")), 2)],
  ["接收端 CPU（單核 %）", (rs) => stat(rs.map((r) => get(r, "viewer.cpu_pct_one_core")))],
  ["接收端 working set MB", (rs) => stat(rs.map((r) => get(r, "viewer.ws_mb")), 0)],
  ["接收端 GPU 3D %", (rs) => stat(rs.map((r) => gpu(get(r, "gpu.b.3d"))), 2)],
  ["接收端 GPU VideoDecode %", (rs) => stat(rs.map((r) => get(r, "gpu.b.videodecode")), 2)],
  ["內容產生程序 CPU（單核 %）", (rs) => stat(rs.map((r) => get(r, "content_process.cpu_pct_one_core")))],
];

for (const content of ["static", "scroll", "motion"]) {
  const sys = ok.filter((r) => r.content === content && r.path === "system");
  const nat = ok.filter((r) => r.content === content && r.path === "native");
  console.log(`\n### ${content}\n\n| 指標 | 系統預設 | 原生擷取 |\n|---|---|---|`);
  for (const [name, fn] of rows) console.log(`| ${name} | ${sys.length ? fn(sys) : "—"} | ${nat.length ? fn(nat) : "—"} |`);
}
if (gpuOutliers) console.log(`
（剔除 GPU 計數器異常值 ${gpuOutliers} 筆：單一引擎 > 100%）`);
if (failed.length) {
  console.log("\n失敗的執行：");
  for (const r of failed) console.log(`- ${r.path}/${r.content}: ${r.error.split("\n")[0]}`);
}
