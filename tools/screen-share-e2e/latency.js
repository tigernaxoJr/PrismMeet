// Glass-to-glass latency probe, run in the VIEWER (B). B draws a timestamp barcode on its own
// window; the presenter (A) captures the whole screen (B's window included); B decodes the
// barcode from the received video and compares with its own clock (same machine, same clock).
(() => {
  if (window.__lat) return;
  const BLOCK = 14, BITS = 22, MOD = 1 << BITS;
  const bar = document.createElement("div");
  bar.style.cssText = "position:fixed;left:0;top:0;z-index:2147483647;display:flex;pointer-events:none";
  const cells = [];
  const sentinel = ["#f00", "#0f0", "#f00", "#0f0"];
  for (let i = 0; i < sentinel.length + BITS; i++) {
    const d = document.createElement("div");
    d.style.cssText = `width:${BLOCK}px;height:${BLOCK}px;background:${sentinel[i] ?? "#000"}`;
    bar.appendChild(d); cells.push(d);
  }
  // The timestamp source is an external native window (tsbar.ps1); WebView2 may stop painting
  // when another app has focus, so the in-page bar is only a fallback.
  if (!window.__latExternal) document.body.appendChild(bar);
  const draw = () => {
    const t = Date.now() % MOD;
    for (let b = 0; b < BITS; b++) cells[sentinel.length + b].style.background = (t >> (BITS - 1 - b)) & 1 ? "#fff" : "#000";
    requestAnimationFrame(draw);
  };
  requestAnimationFrame(draw);

  const canvas = document.createElement("canvas");
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  const samples = [];
  let misses = 0, outOfRange = 0, lastDbg = null;
  const pickVideo = () =>
    [...document.querySelectorAll("video")].filter((v) => v.videoWidth > 0).sort((a, b) => b.videoWidth * b.videoHeight - a.videoWidth * a.videoHeight)[0];
  // Relative tests: the desktop may be dimmed (e.g. behind a system dialog).
  const isR = (d, i) => d[i] > 80 && d[i] > 2.5 * d[i + 1] + 20 && d[i] > 2.5 * d[i + 2] + 20;
  const isG = (d, i) => d[i + 1] > 80 && d[i + 1] > 2.5 * d[i] + 20 && d[i + 1] > 2.5 * d[i + 2] + 20;
  const sample = () => {
    const v = pickVideo();
    if (!v) return;
    const now = Date.now();
    const W = v.videoWidth, H = v.videoHeight;
    // Optional crop (window.__latRegion = {w, h} in 1920x1080 units from the top-left): reading
    // back only where the bar is keeps the probe's own load on the viewer small.
    const reg = window.__latRegion;
    const RW = reg ? Math.min(W, Math.ceil(reg.w * W / 1920)) : W;
    const RH = reg ? Math.min(H, Math.ceil(reg.h * H / 1080)) : Math.ceil(H * 0.6);
    canvas.width = RW; canvas.height = RH;
    ctx.drawImage(v, 0, 0, RW, RH, 0, 0, RW, RH);
    const scale = W / (screen.width * devicePixelRatio);
    const blk = BLOCK * devicePixelRatio * scale;
    const img = ctx.getImageData(0, 0, RW, RH).data;
    const at = (x, y) => (Math.round(y) * RW + Math.round(x)) * 4;
    for (let y = 1; y < RH - blk; y += 2) {
      for (let x = 1; x < RW - blk * (4 + BITS); x += 2) {
        const i = at(x, y);
        if (!isR(img, i)) continue;
        // centre of first block: walk to the block's centre from its top-left-ish hit
        const cy = y + blk / 2, cx0 = x + blk / 2;
        if (!isR(img, at(cx0, cy)) || !isG(img, at(cx0 + blk, cy)) || !isR(img, at(cx0 + 2 * blk, cy)) || !isG(img, at(cx0 + 3 * blk, cy))) continue;
        const ref = img[at(cx0, cy)]; // red channel of the red block = full brightness here
        let t = 0;
        for (let b = 0; b < BITS; b++) {
          const j = at(cx0 + (4 + b) * blk, cy);
          const lum = img[j] + img[j + 1] + img[j + 2];
          t = (t << 1) | (lum > 1.5 * ref ? 1 : 0);
        }
        const lat = (((now % MOD) - t) % MOD + MOD) % MOD;
        if (lat < 5000) samples.push(lat); else { outOfRange++; lastDbg = { t, now: now % MOD, x, y, blk, ref }; }
        return;
      }
    }
    misses++;
  };
  const timer = setInterval(sample, 250);
  window.__lat = {
    reset: () => { samples.length = 0; misses = 0; },
    result: () => {
      const s = [...samples].sort((a, b) => a - b);
      const q = (p) => s.length ? s[Math.min(s.length - 1, Math.floor(p * s.length))] : null;
      return { n: s.length, misses, outOfRange, lastDbg, p50: q(0.5), p90: q(0.9), min: s[0] ?? null, max: s[s.length - 1] ?? null };
    },
    stop: () => { clearInterval(timer); bar.remove(); },
  };
})();
