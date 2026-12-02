# 螢幕分享端對端測試（Windows）

在同一台電腦上啟動兩個 MeetP2P（A 簡報、B 觀看），透過 WebView2 的 DevTools Protocol 操作 UI。

```powershell
pnpm tauri build --no-bundle            # 產生內嵌前端的 release exe
cd tools/screen-share-e2e
node scenarios.mjs ..\..\target\release\meetp2p-desktop.exe          # 功能情境
node run.mjs ..\..\target\release\meetp2p-desktop.exe native 30      # 效能：原生擷取
node run.mjs ..\..\target\release\meetp2p-desktop.exe system 30      # 效能：系統預設
node summarize.cjs                                                    # 彙整 results/*.json
```

- `run.mjs` 會開一個置頂小視窗（`tsbar.ps1`），每約 15 ms 把目前時間畫成條碼；B 從收到的影像解碼後與自己的時鐘比較，得到「畫面到畫面」延遲（同一台機器、同一個時鐘）。
- 條碼視窗必須放在兩種模式都會擷取的同一個螢幕上：
  - 系統預設模式用 `--use-fake-ui-for-media-stream` 自動選 `screen:0:0`，不會出現 WebView2 的選擇視窗。
  - 原生模式在選擇器中點選 `E2E_NATIVE_SCREEN`（`primary` 或 `secondary`）指定的螢幕。
  - 用 `E2E_BAR_X` / `E2E_BAR_Y` 調整條碼視窗位置。
- CPU 是簡報端程序樹（app 本身加上它的 WebView2 子程序）在量測期間的 user + kernel 時間除以經過時間，以「單核 %」表示。
- 螢幕必須亮著，而且畫面持續在更新。螢幕關閉或被系統對話框暗化時，畫面合成可能停止，量不到延遲。
- `E2E_SHOT=1` 會把 B 收到的畫面存成 PNG。截圖含有真實桌面內容，請勿提交。

## 控制條件的效能矩陣

```bash
# 在 Git Bash 執行。動態內容需要 ffmpeg/ffplay，請先產生影片：
ffmpeg -f lavfi -i "mandelbrot=s=960x540:rate=30:start_scale=3:end_scale=0.0005" -t 30 \
  -vf "scale=1920:1080:flags=bicubic,hue=h=t*25,noise=alls=6:allf=t+u,format=yuv420p" \
  -c:v libx264 -preset veryfast -crf 20 "$TEMP/meetp2p-e2e/motion.mp4"
./matrix.sh ../../target/release/meetp2p-desktop.exe 60 10      # 2 條路徑 × 3 種內容 × 3 次
node bench-summary.cjs results                                   # 產生 markdown 表格
```

- `bench.mjs`：每次執行先做功能檢查（分享、接收、停止、重開），再量測：
  - A、B 兩個程序樹分開記錄的 CPU、記憶體、GPU 引擎使用率
  - 傳送與接收的影格率、碼率、丟幀、凍結
  - 畫面延遲
- `content.ps1`：在擷取的螢幕上顯示測試內容，模式有 `static`、`scroll`，或在影片上疊一個時間條碼（`bar`）。
