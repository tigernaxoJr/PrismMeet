# 雙軌螢幕分享：系統預設 / 原生擷取

使用者可以在「視訊設定」選單的「螢幕擷取方式」切換兩條路徑：

| 路徑 | 擷取 | 編碼與傳送 | 觀看端 |
|---|---|---|---|
| **系統預設**（預設值） | WebView 的 `getDisplayMedia()` | WebView 內的 WebRTC（既有的 mesh 連線） | 瀏覽器 `RTCPeerConnection` |
| **原生擷取** | Rust：Windows 用 WGC（`windows-capture`）；macOS 用 libwebrtc 內建的 ScreenCaptureKit 擷取器加系統內容選擇器 | 原生 libwebrtc（LiveKit `libwebrtc` crate），每位觀看者一條只傳送的 PeerConnection | 同上，另外建立一條只接收的 `RTCPeerConnection` |

設定存在 `localStorage['meetp2p.screenCapture']`。沒有這個值時一律走系統預設，既有使用者的行為不變。修改後會在下一次開始分享時生效。

## 原生路徑的資料流

```text
WGC 影格(GPU) ──readback──▶ BGRA(CPU) ──libyuv──▶ I420 ──▶ NativeVideoSource ──▶ libvpx/…編碼 ──▶ SRTP
   └ 超過 fps 上限的影格在 readback 前就丟棄             (libwebrtc：頻寬估測、丟幀、解析度／fps 調整)
WASAPI process loopback（排除本程式的程序樹）──▶ 10 ms i16 ──▶ NativeAudioSource ──▶ Opus ──▶ SRTP
```

- **IPC：** Tauri IPC 只傳信令（SDP、ICE）和統計資料；未壓縮影格不經過 IPC，也不進入 JavaScript。
- **複製次數：** 每張影格在我們這一側會做 1 次 GPU→CPU 讀回和 1 次色彩轉換。I420 緩衝區每張重新配置，因為它會和編碼器共用，不能重複使用。這不是零拷貝。
- **背壓：**
  - 以「影格到達時間」控制在 `max_fps`（預設 30）以內，多出來的影格在讀回之前就丟掉。
  - 我們這一側不排佇列。編碼器跟不上時，由 libwebrtc 自己丟幀或降解析度。
  - 退化策略設為 `MaintainResolution`，優先保持文字清晰。
- **靜態畫面：** WGC 和 ScreenCaptureKit 只在畫面變化時送出影格，所以靜止時每秒重送最後一張。這樣新加入的觀看者和遺失關鍵幀的觀看者都能補到畫面。
- **編碼器：** 在 Windows 上，libwebrtc 回報的後端只有 `Auto / Software / PreEncoded`，實測協商出來的是 VP8（libvpx），`powerEfficientEncoder = false`。**沒有使用硬體編碼。**
- **信令：** 透過既有房間信令傳送 `{ nscreen: { from: "sender" | "viewer", sdp | candidate } }`，房間協定本身不需要修改。
  - 原生端永遠是 offerer，不會和 WebView 的 mesh 連線發生 glare（雙方同時送出 offer 的衝突）。
  - 兩端都會暫存比 offer／answer 先到的 ICE candidate。
- **相容性：** 簡報者用原生擷取時，觀看者也必須是這個版本。舊版會忽略 `nscreen` 訊號，看不到這個簡報。系統預設路徑的相容性不受影響。

## 套件比較與選擇

以下資料都是在 2026-12 用 `cargo info` 或下載原始碼查核的。

| 套件 | 版本／授權 | 平台 | 查核結果 | 結論 |
|---|---|---|---|---|
| `libwebrtc`（LiveKit） | 0.4.2 / Apache-2.0 | Win / mac / Linux / 行動平台 | 綁定 Google libwebrtc。建置時從 GitHub 下載預編譯靜態庫，Windows 版用 `/MT`。內含 PeerConnection、編碼器、頻寬估測、DesktopCapturer（Windows 只有軟體編碼）。 | **採用**：負責編碼和 WebRTC，以及 macOS 擷取 |
| `windows-capture` | 2.0.1 / MIT | Windows | WGC。本機實測主螢幕 39 fps，讀回約 1.3 ms。 | **採用**：Windows 擷取 |
| libwebrtc 內建 DesktopCapturer（Windows） | 同上 | Windows | 綁定 API 不能選擇擷取後端。本機實測每張 750–800 ms（約 1 fps），從 frame 座標判斷退回了 DXGI/GDI。 | Windows 不用 |
| `scap` | 上游 0.0.8 停在 2025；crates.io 最新為 helmerapp 分支 0.1.0-beta.1 / MIT | Win / mac / Linux | 只做擷取，沒有 WebRTC。上游已停止維護。Windows 後端也是 WGC。 | 不採用：比 windows-capture 多一層，又沒有維護 |
| `xcap` | 0.9.11 / Apache-2.0 | Win / mac / Linux | 主要用於截圖，錄影功能還是 WIP。 | 不採用 |
| `webrtc`（webrtc-rs） | 0.21.2 / MIT・Apache-2.0 | 純 Rust | 沒有影像編碼器，也沒有擷取。頻寬估測和編碼位元率之間的連動要自己做。 | 不採用：等於重寫 libwebrtc 已經有的功能 |

GStreamer `webrtcbin` 這次沒有評估（LGPL，執行期依賴多）。

## 建置需求

- 第一次建置時會從 GitHub 下載預編譯的 libwebrtc，需要網路。
- **Windows：** `.cargo/config.toml` 對整個 workspace 開啟 `+crt-static`。原因是預編譯的 libwebrtc 用 `/MT`，不一致時會出現 LNK2038。
- MSVC 有 260 字元的路徑限制。`target` 目錄的路徑太深時，libwebrtc 的標頭檔會找不到。實測發生過，`C:\workspace\meetp2p\target` 沒有問題。
- release exe 約 46.7 MB（有靜態連結 libwebrtc）。加入原生路徑之前的大小沒有量測。

## macOS（僅程式碼生成與建置設計，無實機測試）

> **測試狀態備註：** 目前專案沒有 macOS 實機可供測試，macOS 路徑完全由程式碼生成與 CI workflow 定義，尚未在實體 Mac 上編譯或驗證。

macOS 的設計依 Apple 文件：
- 使用 ScreenCaptureKit 和 `SCContentSharingPicker`，這需要 macOS 14 以上，所以 `support()` 會擋掉 14 以前的版本。
- 硬體編碼使用 `libwebrtc` 內建的 `ObjCVideoEncoderFactory`（VideoToolbox）。
- Apple 文件仍建議在擷取前取得「螢幕與系統錄音」權限。系統選擇器能不能免除這個權限，沒有官方保證。
- `Info.plist` 已補上麥克風和攝影機的使用說明。
- 簽章時要用 `Entitlements.plist`（audio-input、camera）。

`.github/workflows/macos-build.yml` 只做編譯、無擷取的單元測試和打包檢查。目前 repo 沒有設定 remote，這個 workflow **還沒有執行過**，macOS 的程式碼**還沒有編譯過**。

macOS 的原生路徑目前沒有電腦音訊，因為 `meetp2p-capture` 還沒有 macOS 的音訊後端。

## Linux（已接上原生擷取與 VAAPI / NVENC 偵測，尚未在 Linux 實機測試）

- 透過 `libwebrtc::desktop_capturer::DesktopCapturer`（X11 / PipeWire）實作螢幕與視窗擷取（[capture_lin.rs](file:///C:/workspace/meetp2p/crates/meetp2p-native-share/src/imp/capture_lin.rs)）。
- 硬體編碼由 `webrtc-sys` 在建置期偵測 `libva`（VAAPI）與 `CUDA_HOME`（NVENC），執行期透過 `dlopen` 自動載入；偵測到硬體後端時自動偏好 H.264，否則退回軟體 VP9。
- 注意：需在 Linux 環境實際建置與測試（目前僅在 Windows 環境完成程式碼與架構對接）。

## Windows 效能比較（2026-12-02）

完整數據：
- `tools/screen-share-e2e/results/round1/summary-round1.md`（修正前）
- `tools/screen-share-e2e/results/round2/summary.md`（最終版本）
- 每次執行的原始 JSON 放在同一個資料夾。

### 測試條件

| 項目 | 系統預設 | 原生擷取 | 是否一致 |
|---|---|---|---|
| 擷取目標 | 副螢幕整個畫面，1920×1080，60 Hz，縮放 100% | 同左 | 一致 |
| 擷取 API | WebView2 的 getDisplayMedia（Chromium 內部使用哪種後端無法從外部確認） | Windows.Graphics.Capture（windows-capture） | **不同** |
| 來源選擇 | `--use-fake-ui-for-media-stream` 自動選 screen:0:0，**跳過選擇視窗** | App 內的原生選擇器 | 不同（不影響量測） |
| 游標 | 不含（getSettings 回報 cursor: never） | 含（游標不在被擷取的螢幕上） | 不同，影響可忽略 |
| 目標影格率／碼率上限 | 30 fps / 2.5 Mbps（bitratePlan） | 30 fps / 2.5 Mbps | 一致 |
| 退化策略 | contentHint "detail"（保持解析度） | MaintainResolution | 意圖一致，實作屬於不同 libwebrtc |
| WebRTC 實作 | WebView2 Runtime 158.0.4370.45 內建 | LiveKit 預編譯 libwebrtc（tag webrtc-a545de4，M150 以後） | **不同** |
| 編碼器 | VP8 libvpx 軟體編碼 | VP8 libvpx 軟體編碼 | codec 一致，但 libvpx 版本和參數可能不同 |
| 接收端 | 1 個，WebView2 RTCPeerConnection | 同左 | 一致 |
| 網路 | 同一台機器的兩個實例，本機直連，無遺失 | 同左 | 一致 |
| 硬體 | i 系列 CPU、12 個邏輯核心；GPU 為 Intel UHD 730 和 GTX 1660 SUPER | 同左 | 一致 |
| 背景負載 | 同時有其他應用程式在跑（約 2 核） | 同左 | 一致，但會隨時間變動 |

**測試內容：** 擷取的螢幕被一個置頂的全螢幕內容視窗完整覆蓋。
- **static：** 密集文字，只有左上角的時間條碼每 15 ms 更新。
- **scroll：** 全螢幕文字以每秒 240 px 平滑捲動。
- **motion：** ffplay 全螢幕播放 1080p30 的 ffmpeg 合成影片（Mandelbrot 縮放動畫加逐格雜訊，約 63 Mbps）。這是**合成影片，不是實拍影片**。

**每次執行的流程：**
1. 啟動 A（簡報端）和 B（接收端）。
2. 功能檢查：分享、B 確認收到 1080p、停止、B 確認畫面消失、重新分享、B 再次收到。
3. 暖機 10 秒。
4. 量測約 66–70 秒（目標 60 秒，加上快照時間）。
5. 停止，B 確認畫面消失。

**次數：** 每個「路徑 × 內容」組合 3 次，每輪交替兩條路徑的先後順序。

**失敗與補跑：** 測試工具在大廳頁面載入逾時共 3 次（第一輪 1 次、第二輪 2 次），都在同一個版本上補跑。失敗的檔案保留在 `results-failed/`。

### 量測方法

- **CPU：** A 和 B 各自的程序樹（exe 本身加上它的 WebView2 子程序）在量測期間的 user + kernel 時間，除以經過時間，以「單核 %」表示。兩個程序樹分開計算。另外單獨記錄內容產生程序（content.ps1 或 ffplay）的 CPU。
- **記憶體：** 量測結束時兩個程序樹各自的 working set 和 private bytes。
- **GPU：** Windows 的 `GPU Engine` 效能計數器，依 PID 把兩個程序樹的各引擎（3D、Copy、VideoEncode、VideoDecode）使用率分別加總，每秒取樣一次。有 1 筆計數器異常值（超過 1×10¹² %）已剔除。
- **影格率、碼率、丟幀：**
  - 系統預設：A 的 outbound-rtp 和 media-source 統計。
  - 原生擷取：Rust 端的擷取計數器，加上 libwebrtc 的 outbound-rtp 統計。
  - 接收端：B 的 inbound-rtp。
  - 都取量測前後兩次快照的差值。
- **畫面延遲：**
  - 內容視窗用 `GetSystemTimePreciseAsFileTime`（和 JS `Date.now()` 是同一個時鐘）把毫秒時間畫成條碼。
  - B 每 250 ms 從收到的 `<video>` 擷取左上角區域並解碼條碼，和自己的時鐘相減。
  - 包含的環節：畫面合成、擷取、編碼、本機傳送、jitter buffer、解碼、video 元素。
  - 精度限制：
    - 條碼重繪週期 15 ms，螢幕更新 16.7 ms。
    - 讀到的是 video 元素「當下最新的一張」，不是實際顯示到螢幕的時間，可能有一張影格的偏差，約 33 ms，低影格率時更大。
    - 只在條碼有出現的影格上取樣。
  - 綜合誤差大約 ±1–2 張影格。
- **接收端干擾：**
  - B 和 A 在同一台機器上，B 的解碼和延遲探針（約 4 次／秒的小區域讀回）會和 A 搶 CPU。
  - 內容產生程序也在同一台機器上：scroll 約 65% 單核，motion 約 125–130% 單核。
  - 這兩者在兩條路徑中都存在，但會放大雜訊。

### 結果（最終版本，第二輪，每格 3 次，平均 [最小–最大]）

| 內容 | 指標 | 系統預設 | 原生擷取 |
|---|---|---|---|
| static | 傳送／接收解析度 | 1920×1080 | 1920×1080 |
| | 編碼影格率 | 27.5 [27.4–27.6] | 28.9 [27.3–30.1] |
| | 碼率 kbps | 142 [138–145] | 152 [141–169] |
| | 每幀編碼時間 ms | 9.6 [9.2–9.9] | 13.8 [8.4–19.9] |
| | 丟幀／凍結 | 0 / 0 | 0 / 0–1 |
| | 延遲 p50 / p90 ms | 166 / 186 | 174 [106–264] / 205 [124–287] |
| | 接收 jitter buffer ms | 40.5 | 104 [27–205] |
| | 分享端 CPU（單核 %） | 138 [132–148] | 132 [92–184] |
| | 分享端 working set／private MB | 954 / 705 | 594 / 383 |
| | 分享端 GPU 3D／VideoEncode % | 7.0 / 0 | 5.4 / 0 |
| scroll | 編碼影格率 | 20.3 [16.2–23.9] | **13.1 [7.5–21.4]** |
| | 碼率 kbps | 2517 | 2237 |
| | 每幀編碼時間 ms | 18.9 [16.5–20.8] | **36.5 [19.6–50.4]** |
| | 凍結次數 | 8 [4–14] | **21 [17–23]** |
| | 延遲 p50 / p90 ms | 271 / 388 | 290 / **611** |
| | 分享端 CPU（單核 %） | 182 [169–193] | 146 [140–150] |
| | 分享端 working set／private MB | 958 / 716 | 592 / 380 |
| | 分享端 GPU 3D／VideoEncode % | 5.8 / 0 | 3.4 / 0 |
| motion | 編碼影格率 | 5.2 [5.1–5.4] | 5.1 [5.1–5.1] |
| | 碼率 kbps | 2498 | 2439 |
| | 每幀編碼時間 ms | 26.8 | 26.4 |
| | 凍結次數 | 1 | 1 |
| | 延遲 p50 / p90 ms | 379 / 714 | **309 / 606** |
| | 分享端 CPU（單核 %） | 115 [114–116] | **70 [68–72]** |
| | 分享端 working set／private MB | 938 / 704 | 592 / 379 |
| | 分享端 GPU 3D／VideoEncode % | 4.7 / 0 | 2.8 / 0 |

**所有組合共同的結果：**
- 封包遺失 0，接收端 framesDropped 0。
- 接收端 CPU 24–34% 單核，working set 約 680 MB，兩條路徑接近。
- 兩條路徑都沒有使用 GPU 的 VideoEncode／VideoDecode 引擎，和 `powerEfficientEncoder = false` 一致，確認都是軟體編碼和軟體解碼。

**motion 只有約 5 fps 的原因：** 兩條路徑都受 2.5 Mbps 上限和「保持解析度」的設定限制。這不是擷取方式造成的。

### 解讀

1. **原生路徑在 scroll 不如系統預設。**
   - libwebrtc 在原生路徑上 6 次中有 3 次進入 `qualityLimitationReason = cpu`，影格率掉到 7.5–10.5 fps，凍結也增加。第一輪 1/3 次，第二輪 2/3 次。
   - 系統預設路徑的 cpu 限制時間在所有執行中都是 0。
   - 原生路徑每幀的 libvpx 編碼時間在 static 和 scroll 都比較長。兩邊的 libvpx 版本、編碼參數和負載偵測門檻都不同，原因還沒確認，**不能歸因於擷取方式**。
2. **延遲沒有一致的優勢。**
   - 原生路徑只有在 motion 穩定較低：p50 低約 70 ms，p90 低約 100 ms，兩輪都一樣。
   - static：第一輪原生較低（125 對 173 ms），第二輪幾乎相同，而且原生的變異很大，主要來自接收端 jitter buffer 偶爾升高（最高 205 ms）。
   - scroll：被 CPU 限制的那幾次，原生延遲明顯較高。
3. **資源使用穩定較低：**
   - 分享端 working set 少約 360 MB，private 少約 320 MB。原因是不需要 WebView 端的擷取與編碼管線。
   - 分享端 CPU 在 scroll 和 motion 較低（−20% 到 −40%）。static 兩者在誤差範圍內。
4. **限速修正的影響（第一輪 → 第二輪）：**
   - static 的原生影格率從 22.5 提升到 28.9 fps。
   - 但送進編碼器的影格變多，scroll 就更容易觸發 CPU 限制。

**結論：** 本次數據**只部分支持**「原生路徑效能接近系統預設」：
- static：影格率、解析度、碼率、延遲大致接近。
- motion：原生較好。
- scroll：原生較差（影格率較低、凍結較多、p90 延遲較高）。

這是在一台 12 核、背景負載高的 Windows 機器上量到的結果，不能推論到其他機器或 macOS。

**後續可以嘗試的改善（都還沒驗證）：**
- 原生路徑改用 H.264 或 VP9，或調整 libvpx 參數，再比較每幀編碼時間。
- 原生路徑的 fps 上限依負載自動調降。
- 調查 jitter buffer 偶發升高的原因。

### 未測項目

- 真實影片檔（本次用合成影片）。
- 多位接收端。
- 真實網路（NAT、TURN、遺失、頻寬受限）。
- HiDPI。
- 低負載機器。
- 實際聽音驗證回音。
- 系統預設路徑的選擇視窗本身（被測試旗標跳過）。
- 原生路徑的硬體編碼：此版本的 libwebrtc 在 Windows 只有軟體編碼後端。
- Linux 與 macOS。

### 功能情境

除了每次效能測試都先做的「分享、顯示、停止、重開、再停止」檢查之外（36 次有效執行全部通過），`tools/screen-share-e2e/scenarios.mjs` 的 13 項也全部通過：
- 設定持久化
- 取消選擇器
- 分享中途加入的參與者收得到畫面
- 原生路徑有音訊軌
- 停止／開始 3 次後仍只有一條連線
- 分享的視窗被關閉時自動停止，並通知簡報者
- 觀看端移除簡報
- 原生啟動失敗時顯示原因，詢問後才改用系統預設
- 改用一次之後，設定仍是原生

## 第三輪：Windows MFT H.264 硬體編碼與優化後實測（2026-12-02）

在 `third_party/webrtc-sys` 新增 `MfVideoEncoderFactory` / `MfH264Encoder`（Windows Media Foundation 硬體 H.264 MFT，支援同步與非同步 MFT；偵測到硬體後端時自動優先 H.264，無硬體 GPU 編碼器環境則自動退回軟體 VP9），並進行以下優化：
- 改用 `PeakConstrainedVBR`（取代 `CBR`）並關閉 B-frame（`AVEncMPVDefaultBPictureCount = 0`），避免突發場景位元率過衝觸發發送端掉幀凍結。
- `SetRates()` 變更幅度 < 5% 時略過 `ICodecAPI` 寫入。
- 3 槽可重用 NV12 `IMFSample` / `IMFMediaBuffer` 緩衝池，降低逐幀 COM 配置。
- 非同步 MFT 輸出以 `MF_EVENT_FLAG_NO_WAIT` 排空佇列事件。

### 實測結果（Windows 12 核、`NVIDIA H.264 Encoder MFT`、`hw_encoder = true`，各 60 秒單次量測）

| 內容 | 編碼／解碼 FPS | 凍結次數（總秒數） | 延遲 p50 / p90 ms | 碼率 kbps | 平均編碼 ms／幀 | 分享端 CPU（單核 %） | 分享端／接收端 GPU Encode／Decode % |
|---|---|---|---|---|---|---|---|
| static | **29.7** | **0（0 s）** | **99 / 117** | 241 | 10.09 | **34.3%** | 20.87% / 12.56% |
| scroll | **29.7** | **0（0 s）** | **115 / 134** | 441 | 10.59 | **41.6%** | 20.22% / 12.58% |
| motion | **16.7** | **1（0.22 s）** | **98 / 236** | 2419 | **8.55** | **33.3%** | 7.91% / 5.30% |

- 全數通過「分享／顯示／停止／重開／再停止」功能檢查，封包遺失與接收端 `framesDropped` 皆為 0。
- 與先前軟體 VP8（系統預設）相比：分享端 CPU 降幅約 **62–76%**（`107.5–167.9%` → `33.3–41.6%`），`working set` 減少約 **370–390 MB**，`motion` 影格率由 `5.3 fps` 提升至 `16.7 fps`（`p50/p90` 由 `379/714 ms` 降至 `98/236 ms`）。
