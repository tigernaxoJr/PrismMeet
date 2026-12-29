# 會議存檔端對端測試（Windows）

在同一台電腦上啟動兩個 PrismMeet（Alice 主辦、Bob 訪客），透過 WebView2 的 DevTools Protocol 操作 UI，檢查房主的會議存檔。

```powershell
pnpm tauri build --no-bundle            # 產生內嵌前端的 release exe
cd tools/archive-e2e
node run.mjs ..\..\target\release\PrismMeet.exe            # 工作資料夾預設在 %TEMP%\meetp2p-archive-e2e
```

檢查的內容：

- **存檔結構**：`README.md`、`index.jsonl`，以及會議資料夾裡的 `meeting.json`、`chat.jsonl`、`chat.md`、`files/`、`recordings/`、`notes/`。
- **聊天紀錄**：先關閉「儲存聊天紀錄」，再打開後，之前的訊息會補寫進去，而且每則只寫一次。
- **分享的檔案**：主辦人和訪客分享的檔案內容與 SHA-256 都正確；同名檔案分開存成 `NOTES (2).txt`。
- **限速與暫停**：6 MB 檔案在 4 Mbps 下約需 12 秒；暫停期間傳輸量不變。
  - 暫停是直接呼叫 app 的 `archive_set_paused` 指令，模擬通話品質變差。
- **大小上限**：60 MB 檔案超過 50 MB 上限，不會自動下載。房主按「下載」、取消（不留下 `.part`）、再下載。
- **錄音**：錄音存在 `recordings/<時分秒>/`。

檔案選擇視窗用 `fill-dialog.ps1` 以 Win32 訊息填入路徑並按「開啟」。測試期間不要操作那兩個 PrismMeet 視窗。任何一項檢查失敗時，程式會以狀態碼 1 結束。
