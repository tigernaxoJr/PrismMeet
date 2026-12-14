# PrismMeet — 免 Server 真 P2P 安全協作工具架構設計書

> Zero-Server P2P Private Collaboration Tool
>
> 版本：V3.0（免自架 Server・純 Rust + Tauri 版）
> 文件狀態：精簡設計定稿（可直接進入實作）
> 核心技術：Rust / Tauri v2 / Vue 3 / `iroh` (QUIC P2P) / WebView 原生 WebRTC

---

## 1. 產品定位與核心理念

打造一支**單一執行檔、零伺服器部署**的跨平台桌面協作工具（Windows / macOS / Linux）。

沒有獨立後端、沒有 VPN 安裝、沒有公網入站 Port：
- **誰開房間，誰的 App 就是 Room Master（微型授權與內網資源閘道）**。
- **誰開麥克風、視訊或分享螢幕，誰就是該條影音流的 Master（原生 WebRTC 直傳給其他人）**。
- **房主關閉 App 或按下撤銷，所有連線與內網授權瞬間歸零（即用即焚）**。

---

## 2. 兩階段連線與打洞機制（免自架信令伺服器）

本架構完全不需要自架 WebSocket 信令伺服器或 Headscale，連線明確分為兩個階段：

```mermaid
sequenceDiagram
    participant M as Room Master (房主 App)
    participant R as 公共輕量 Relay / STUN (僅輔助打洞，不存資料)
    participant G1 as Guest A (訪客 App)
    participant G2 as Guest B (訪客 App)

    Note over M: 【階段一：建立控制與內網資源通道 (iroh QUIC)】
    M->>R: 啟動 iroh Endpoint，註冊可達位址
    M-->>G1: 房主複製「一次性邀請碼 Ticket」給訪客 (含 NodeId + 房間密鑰)
    G1->>R: 透過 Ticket 先經加密 Relay 觸達 Master
    G1<<->>M: 驗證房間密鑰 + 房主核准 + 背景自動 UDP NAT 打洞
    G1<<->>M: 打洞成功 → 自動無縫切換為 Direct P2P QUIC 直連！

    Note over M,G2: 【階段二：建立影音通道 (原生 WebRTC，誰的影音誰發)】
    G1->>M: (經 iroh) 送出螢幕分享 WebRTC Offer (SDP)
    M->>G2: (經 iroh) 轉發 Offer 給房間內其他成員
    G2->>M: (經 iroh) 回傳 WebRTC Answer + ICE Candidates
    M->>G1: (經 iroh) 轉回 Answer + ICE Candidates
    G1->>G2: WebRTC ICE 打洞成功 → 1080p 螢幕畫面直接從 G1 送到 G2 (不經 Master)
```

### 關鍵問題解答

1. **是先打洞，還是先有 Master？**
   - **先有 Master，再打洞**。房主按下「建立房間」的瞬間，房主本機的 App 就已經是 Room Master，產生一串包含 `Master NodeId + 一次性密鑰` 的邀請碼（Ticket）。
   - 訪客輸入邀請碼後，先透過 `iroh` 完成與 Master 的打洞與加密握手，正式加入房間。
2. **連線階段是用 WebRTC 嗎？**
   - **控制與內網資源通道**用 **`iroh`（純 Rust QUIC P2P）**：原生支援 NAT 穿透打洞與自動 Relay 備援，全程 TLS 1.3 端對端加密，連 Relay 節點都看不到資料內容。
   - **即時音視訊通道**用 **瀏覽器/WebView 內建標準 WebRTC**：`iroh` 通道建好後，Room Master 直接幫房間內所有人轉發 WebRTC 的 SDP / ICE 信令，省掉自架信令伺服器，同時免費享有瀏覽器級的回音消除（AEC3）、降噪與硬體編解碼。

---

## 3. 系統整體拓撲

```text
                  +-------------------------------------------+
                  |      Room Master（房主的 Tauri App）       |
                  |  ・房間管理（一次性邀請碼 / 核准 / 踢人）   |
                  |  ・WebRTC 信令轉發器（純轉發 SDP/ICE）     |
                  |  ・微型 Resource Gateway（白名單代理內網）  |
                  |     ├── 房主本機指定唯讀文件 (PDF/MD)       |
                  |     └── 房主內網連得到的私有 AI / RAG API   |
                  +-------------------------------------------+
                    / (iroh QUIC)        |        (iroh QUIC) \
                   /  控制 + 內網資源     |         控制 + 內網資源\
                  /                      |                      \
            +---------+             +---------+             +---------+
            | Guest A |<==WebRTC===>| Guest B |<==WebRTC===>| Guest C |
            +---------+  影音直傳    +---------+  影音直傳    +---------+
                 ^                                               ^
                 +================ WebRTC 影音直傳 ===============+
```

### 兩個平面完全分工
- **控制與資源平面（星狀，只走 `iroh`）**：
  - 所有訪客只跟 Room Master 溝通。
  - 房主不勾選分享的資源，訪客完全看不到也連不到；房主一鍵撤銷或關掉 App，存取立刻終止。
- **影音平面（誰發誰當 Master，走原生 WebRTC）**：
  - 語音、視訊、螢幕分享由「當下開啟的人」直接傳給房間內其他成員，**完全不佔用房主的上傳頻寬**。
  - 延遲最低（0 中轉），不需要寫任何 SFU 或原生音視訊引擎。

---

## 4. 技術棧選型（極簡雙語言）

| 模組 | 技術 | 職責 |
|---|---|---|
| **桌面外殼** | **Tauri v2** (Rust) | 單一執行檔打包（Windows / macOS / Linux），IPC 權限白名單 |
| **P2P 網路引擎** | **`iroh`** (純 Rust) | NAT 穿透打洞、QUIC 多工串流、端對端加密、公鑰身分驗證、自動 Relay 備援 |
| **微型資源代理** | **Rust (`reqwest`, `tokio`)** | 跑在 Room Master 內，依白名單代呼內部 AI/RAG API 或讀取授權檔案流，內建 `CancellationToken` 即時中斷 |
| **前端介面** | **Vue 3 + TypeScript** | 房間介面、權限開關、AI 對話面板、浮水印 PDF 檢視器 |
| **音視訊擷取與渲染** | **雙軌：WebView `getDisplayMedia()`（系統預設）／ Rust 原生擷取 + 原生 libwebrtc（`meetp2p-native-share`）** | 使用者在設定中選擇。原生路徑：Windows 以 WGC 擷取，macOS 以 ScreenCaptureKit 系統選擇器擷取（僅完成建置設計，未實測）；影格在原生端直接送入 libwebrtc 編碼與傳送，未壓縮像素不經過 IPC。系統音訊用 WASAPI Process Loopback 排除本程式的播放。詳見 [native-screen-share.md](native-screen-share.md) |

> **零外部依賴**：不需要 Go、不需要 Headscale、不需要 LiveKit Server、不需要 PostgreSQL、不需要 Docker。

---

## 5. 安全模型與零信任邊界

即使沒有中央伺服器，依然嚴格遵守零信任原則：

1. **房間邀請碼（Ticket）安全**：
   - 包含 `Master NodeId` + `Relay Hint` + `一次性 256-bit Room Secret`。
   - 預設啟用「**大廳等候室（房主手動按允許）**」，即使邀請碼外洩，未經房主點擊核准也無法進入房間或拿到任何資源權限。
2. **節點身分綁定**：
   - 每位訪客啟動時自動產生臨時 Ed25519 金鑰對（`Guest NodeId`），透過 `iroh` 底層 TLS 握手驗證身分，無法偽造他人身分。
3. **資源級最小授權（Resource Allowlist）**：
   - 房主必須明確新增並勾選要開放給特定訪客的資源（例如 `id: "local-rag"` 對應 `http://10.0.0.5:8000/v1/chat/completions`）。
   - 訪客請求只傳 `resource_id` + `action` + `payload`，**絕不接受訪客傳入 URL、IP 或檔案路徑**。
   - 內網 API Key 只存在房主本機記憶體/Keyring，絕不離開房主電腦。
4. **1 秒即時撤銷閉環**：
   - 房主點擊「撤銷某訪客資源」或「移出房間」時：
     1. 房主 Rust 端立即觸發該訪客的 `CancellationToken`，中斷進行中的 AI 串流 / 檔案傳輸。
     2. 立即關閉對應 `iroh` 連線，並廣播 `PeerRemoved` 指令讓房間內所有人關閉與該訪客的 `RTCPeerConnection`。
     3. 寫入本機 JSONL 稽核紀錄（時間、訪客名稱/NodeId、存取資源、操作、結果）。
5. **資料使用限制**：
   - 唯讀文件在前端疊加動態使用者浮水印（訪客名稱 + NodeId 縮寫 + 時間戳），停用下載按鈕（註：無法防範外部翻拍或系統截圖）。

---

## 6. 專案程式碼結構

```text
meetp2p/
├── Cargo.toml                  # Rust 根專案 (或 Workspace)
├── package.json                # Vue 3 前端依賴
├── src/                        # Vue 3 + TypeScript 前端
│   ├── views/
│   │   ├── LobbyView.vue       # 開房 / 輸入邀請碼加入
│   │   └── RoomView.vue        # 會議主畫面 + 授權資源分頁 + 房主權限面板
│   ├── composables/
│   │   ├── useWebRtcMesh.ts    # 誰的影音誰當 Master (RTCPeerConnection 管理)
│   │   └── useRoomChannel.ts   # 透過 Tauri IPC 與 Rust iroh 通訊
│   └── components/
│       ├── AiChatPanel.vue     # 私有 AI / RAG 串流對話面板
│       └── WatermarkDoc.vue    # 浮水印唯讀文件檢視器
│
└── src-tauri/                  # Tauri v2 純 Rust 核心
    └── src/
        ├── main.rs             # Tauri 入口與 IPC Command 註冊
        ├── p2p/
        │   ├── host.rs         # Room Master：接收連線、審核、廣播信令、管理撤銷
        │   ├── guest.rs        # Guest Client：解析 Ticket、連向 Master、接收事件
        │   └── protocol.rs     # iroh 串流訊息定義 (Auth / Signal / Resource / Revoke)
        ├── gateway/
        │   ├── proxy.rs        # 微型內網資源代理 (OpenAI/RAG SSE + 本地唯讀檔案)
        │   └── policy.rs       # 每個 Guest 的資源白名單與即時撤銷表
        └── audit.rs            # 本機 JSONL 稽核紀錄
```

---

## 7. 適用邊界與擴充路徑

| 項目 | 本方案（V3.0 免 Server 版）表現 |
|---|---|
| **語音 + 內網資源協作** | 輕鬆支援 **10+ 人** |
| **1 人螢幕分享 + 多人語音** | 依分享者上傳頻寬，一般家用 30–50M 上傳可穩撐 **5–10 人** |
| **全員同時開高畫質鏡頭** | 建議 **2–4 人**（超過可自動降為僅顯示講話者高畫質） |
| **嚴格雙邊企業防火牆** | `iroh` 自動走加密 Relay 保底連通；WebRTC 影音若直連失敗，可於設定頁填入自備 TURN 或切語音優先 |
| **未來升級路線** | 若日後需要 30+ 人大會議或 24 小時不關機，只需將 `gateway/` 與 `host.rs` 抽成無頭（headless）Rust 執行檔放到 VPS，再接上 LiveKit 即可平滑升級 |

---

## 8. 最小實作路線（2 週做出可用成品）

1. **Day 1–3（`iroh` 通訊與打洞閉環）**：
   - 建立 Tauri v2 + Vue 3 + `iroh` 專案。
   - 完成「房主開房產生 Ticket → 訪客輸入 Ticket 打洞連線 → 房主核准 → 雙向文字聊天與踢人」。
2. **Day 4–7（誰的影音誰當 Master）**：
   - 透過 `iroh` 轉發 WebRTC SDP / ICE 信令。
   - 實作語音通話 + 單人 1080p 螢幕分享（發起者直傳給房間內其他人）。
3. **Day 8–11（微型內網 Resource Gateway）**：
   - 房主可新增「本地唯讀 PDF」與「內網 OpenAI-Compatible RAG API」。
   - 實作針對特定訪客一鍵開通 / 一鍵撤銷（1 秒內中斷進行中的 AI SSE 串流並清空文件畫面）。
4. **Day 12–14（跨網實測與打包）**：
   - 用「家用 Wi-Fi ↔ 手機 4G/5G 熱點」實測 NAT 打洞成功率、螢幕分享延遲與撤銷速度。
   - 打包 Windows (`.exe`) 與 macOS (`.dmg`) 交付測試。
