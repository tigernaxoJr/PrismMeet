# PrismMeet

P2P 視訊會議桌面應用。沒有中央媒體伺服器,參加者以 WebRTC mesh 直接連線,信令與連線建立走 [iroh](https://github.com/n0-computer/iroh)。

## 特色

- **沒有媒體伺服器**:音視訊在參加者之間直接傳送,會議內容不經過第三方,也不需要自架 SFU。
- **全程加密**:控制、聊天、檔案走 iroh QUIC(TLS 1.3,Ed25519 公鑰驗證);音視訊走 WebRTC DTLS-SRTP。Relay 與 TURN 只轉送密文,看不到內容。
- **免註冊、免帳號**:主持人產生一次性邀請 Ticket(含 256-bit Room Secret),對方貼上即可入房。
- **自動打洞,失敗自動備援**:優先直連,連不上時自動改走加密 Relay。
- **原生螢幕分享**:系統擷取直送 libwebrtc,不經 webview,可同時分享系統音訊。
- **不限大小的檔案傳輸**:分享時只公告檔案資訊,位元組在對方下載時才經專用 QUIC 串流直接寫入磁碟,不先上傳、不佔記憶體,並顯示進度。下載完成的人會成為新的來源(做種)。
- **輕量的會議錄音**:VAD 閘控只錄有人說話的片段,Opus 編碼,檔案小。
- **Rust 打造的小體積桌面程式**:Tauri 2 外殼,支援 Windows、macOS、Linux。

## 功能

- P2P 多人語音、視訊會議(WebRTC mesh)
- 原生螢幕分享與系統音訊擷取(不經 webview,直接餵給 libwebrtc)
- 會議錄音:VAD 閘控 + Opus 編碼,可封存到本機
- 跨平台:Windows、macOS、Linux

## 怎麼使用

### 1. 安裝
到 [Releases](https://github.com/tigernaxoJr/PrismMeet/releases) 下載 `PrismMeet.exe`,雙擊就能開,不用安裝。

> Windows 若跳出「已保護您的電腦」,點「其他資訊」→「仍要執行」。

### 2. 開會(主辦人)
1. 打開程式,點上方的 **建立會議**。
2. 輸入你的**顯示名稱**,按 **建立並開始**。
3. 進入會議室後,點 **複製邀請碼**,用 LINE、Email 等任何方式傳給參加者。
4. 有人要加入時畫面會出現「請求加入」,按允許即可。

### 3. 加入會議(參加者)
1. 打開程式,停在 **加入會議**。
2. 輸入你的**顯示名稱**,把主辦人給你的**邀請碼**貼上。
3. 按 **加入**,等主辦人允許,就進入會議了。

### 4. 會議中可以做的事
- **麥克風、鏡頭**:點下方的圖示開關,旁邊的小箭頭可以換裝置。
- **分享螢幕**:點「分享螢幕」,選要分享的視窗或螢幕。
- **傳訊息、傳檔案**:在右側輸入訊息;點「分享檔案」按鈕,大檔案也可以,對方按「下載」才會開始傳。
- **錄音**:點錄音按鈕,結束後每位成員各存一個音檔,並告訴你存在哪裡。
- **離開**:點「離開會議」。

### 小提醒
- **邀請碼等於入場券**,只傳給你信任的人。
- 所有人的畫面和聲音直接互相傳送,中間沒有伺服器。
- 兩邊都在很嚴格的公司網路下時可能連不上,可以換手機熱點試試。

## 技術堆疊

- 桌面外殼:Tauri 2
- 前端:Vue 3、TypeScript、Vite、Tailwind CSS 4
- 後端:Rust(edition 2024),tokio、iroh

## 專案結構

| 路徑 | 說明 |
|---|---|
| `src/` | Vue 前端(`features/room`、`features/recorder`、`features/archive` 等) |
| `src-tauri/` | Tauri 應用,包含 command 與錄音、封存功能 |
| `crates/meetp2p-protocol` | 訊息協定 |
| `crates/meetp2p-p2p` | P2P 連線(host / guest) |
| `crates/meetp2p-gateway` | 閘道 |
| `crates/meetp2p-capture` | 系統音訊擷取 |
| `crates/meetp2p-native-share` | 原生螢幕分享 |
| `crates/meetp2p-recorder` | VAD、Opus 錄音 |
| `third_party/webrtc-sys` | 修補過的 webrtc-sys(以 `[patch.crates-io]` 引入) |
| `tools/` | 錄音效能與封存 E2E 工具 |
| `doc/` | [架構](doc/architecture.md)、[原生螢幕分享](doc/native-screen-share.md) |

## 開發

需要:Rust(stable)、Node.js、[pnpm](https://pnpm.io)、[Tauri 2 的系統相依套件](https://tauri.app/start/prerequisites/)。

```sh
pnpm install
pnpm tauri dev      # 開發模式
pnpm tauri build    # 打包
cargo test --workspace
```

Linux 若要擷取螢幕分享音訊(PipeWire),需安裝 `libpipewire-0.3-dev` 與 clang,並啟用 feature:

```sh
pnpm tauri dev -- --features pipewire
```

## 授權

MIT
