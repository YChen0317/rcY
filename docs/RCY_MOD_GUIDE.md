# rcY 使用指南

[回到首頁](../README.md) · [程式碼、建置與測試](DEVELOPMENT.md) · [協定相容性](DEVELOPMENT.md#协议与兼容性) · [發行記錄](../CHANGELOG.md)

**先完成配對。** 使用 [rcY 發行版](https://github.com/YChen0317/rcY/releases)，兩端盡量選相同版本。上游 Remote Control 未包含這些擴充功能。本文以目前原始碼為準，部分功能可能尚未發行。首次測試 KVM 或隱私屏時，請保留可操作的本機鍵鼠與實體螢幕。

| 想做的事 | 從哪裡開始 |
| --- | --- |
| 兩台電腦共用鍵鼠 | 在 Windows 或 macOS 的實體區域網路內啟用 [鍵鼠共享 KVM](#鍵鼠共享-kvm)，在控制端設定穿越邊緣 |
| 透過 SSH 連入 WSL | 在 [Windows 主機](#windows-主機和-wsl-ssh) 啟用 SSH，再由用戶端複製連線設定 |
| 在桌面傳送檔案 | [拖放或瀏覽遠端目錄](#拖放與按需瀏覽)會保留同名檔案 |
| 持續推送資料夾 | 先閱讀[單向同步](#單向資料夾同步)的覆寫規則，再啟動工作 |
| 調整輸入法、剪貼簿、縮放或隱私屏 | 查看[各平台行為](#桌面輸入剪貼簿與顯示) |
| 排查連線、權限或同步問題 | 查看[常見問題](#常見問題) |
| 安裝新版或還原舊版 | 先看[升級與回退](#升級與回退)，核對備份、服務和監聽工作 |

## Windows 安裝版

Windows 10 / 11 x64 的發行附件中，檔名以 `-windows-x64-setup.exe` 結尾的是安裝版，另一個 EXE 是可直接執行的可攜版。核對 `SHA256SUMS` 後，以管理員權限安裝到 `%ProgramFiles%\rcY`。從開始功能表開啟 **rcY**，需要無人值守時再到設定啟用背景服務。

覆蓋升級時執行新版安裝包，裝置身分、配對和偏好設定留在原處。安裝程式會暫停及重新啟動正在執行的安裝版服務，已停止的服務維持停止。若服務仍指向可攜版，請先保留該檔案。要改用安裝版時，從開始功能表開啟 rcY，在背景服務設定選擇「切換至此版本」。

從托盤退出並關閉使用中的工作階段後，到 Windows「設定 → 應用程式」查看版本或解除安裝。解除安裝會一併移除指向安裝版的服務，保留 `%APPDATA%\remote-control` 內的資料及其他位置的可攜版。

## 升級與回退

1. 從 [rcY Releases](https://github.com/YChen0317/rcY/releases) 下載安裝包及同一版本的 `SHA256SUMS`，先核對摘要。以 `v0.2.0` 為例，Windows 執行 `Get-FileHash .\rcY-v0.2.0-windows-x64.exe -Algorithm SHA256`，macOS 執行 `shasum -a 256 rcY-v0.2.0-macos-arm64.zip`。請換成實際檔名，`v0.1.2` 等已發行版本仍使用原檔名。保留前一版安裝包，安排可在主機旁操作的時段，避免遠端操作時中斷唯一的連線。
2. 先停止監看、關閉接收和隱私屏，確認本機畫面及鍵鼠已復原。從托盤退出大廳，停止相關 CLI 和服務，再備份目前使用的設定檔、同步索引和收件目錄。保留 `settings.txt`、`rcy.json`、`rcy-sync.json`、`rcy-sync-index-*.json` 和 `vdisplay-view.txt`。裝置身分及配對資料（`device.key`、`devices.txt`）須妥善保管，切勿公開或複製到其他電腦。
3. 兩端都換成相同版本的 rcY。Windows 服務與 macOS 登入項會記錄啟動路徑。初次安裝時，先將 Windows 程式複製到固定目錄並命名為 `remote-control.exe`，或將解壓後的 `rcY-v0.2.0.app` 改名並移至 `/Applications/Remote Control.app`，再啟動。升級時在原路徑替換，保留自訂檔名。服務模式下若顯示版本落後，點選「更新背景服務」並完成系統授權，無須先解除安裝。更新會中斷現有連線。請核對執行檔與金鑰路徑。先以測試資料確認配對與收件目錄，再開啟接收並逐項選擇「啟動監聽」。舊工作只有 `enabled: true` 時會暫停。
4. 需要回退時再次停止相關程式及服務，使用舊版安裝包與升級前的對應設定、索引。新版能讀取舊版的網路規則。舊版可能拒絕 `trusted_ssids`、`trusted_gateway_macs`、`resume_on_startup`、`sync_receive_revision`、`wsl_host_revision`、`wsl_target_revision` 等未知欄位。另從備份還原被覆寫的檔案。恢復配對記錄前，先核對其間有沒有已撤銷的裝置，避免恢復舊權限。Android 的簽章與版本限制見[發行與更新來源](#發行與更新來源)。

## 設定

在桌面版的 **設定 → 外觀 → 大廳壁紙** 選擇本機 JPG、PNG 或 WebP 圖片。預設使用「柔霧」，也可選「原圖」、「暮色」、「晨光」或「側邊漸隱」。拖動遮罩強度即可預覽。大廳會等比裁切圖片以填滿視窗，遠端桌面畫面維持原樣。

圖片留在原處，`settings.txt` 旁的 `wallpaper.json` 只記錄路徑、預設和強度。按「移除」會保留原檔。移動圖片後，下次開啟大廳會恢復預設背景，可重新選圖。Linux 桌面版使用 `zenity` 選圖。

在大廳主畫面、Windows 托盤和 macOS 選單列可查看遠端桌面、鍵鼠共享 KVM、WSL SSH 傳輸、資料夾同步等同時進行的活動。僅開啟 WSL 監聽時，位址在選單詳情中顯示，開始轉送才算活動。最後一項結束後，節點連上中繼才會顯示線上待機，節點或中繼不可用時顯示離線。舊版節點未報告中繼狀態時，也可由活躍對端判斷連線。KVM 等候網路、重連或因桌面連線而暫停時，可在 KVM 外掛中檢查原因。

在大廳的 **外掛（Plugins）** 頁展開「鍵鼠共享 KVM」、「遠端 SSH」或「遠端檔案與同步」，選擇已配對的目標，按 **儲存設定**。每個外掛分開儲存。桌面快捷鍵與剪貼簿選項仍在「設定」。[外掛原始碼與維護方式](../plugins/README.md)。大廳和托盤可即時啟停 KVM 或 WSL 監聽。更換目標或監聽位址會結束舊的工作及其 SSH 連線。只對信任的裝置開啟免確認控制。以下範例使用配對名稱 `laptop`，設定中的自動啟動目標則需完整 ID。

`rcy.json` 與目前金鑰的 `settings.txt` 同目錄。預設路徑為 Windows 的 `%APPDATA%\remote-control` 或 macOS 的 `~/Library/Application Support/remote-control`。服務模式需核對服務使用的目錄。場景管理器監看設定目錄，以 200 毫秒合併 `rcy.json`、`rcy-sync.json` 的變更，也接受顯式重新載入。監看初始化失敗時每 30 秒檢查一次。大廳編輯器會在背景檢查檔案修改時間和大小，儲存時只更新已編輯的欄位。設定檔會拒絕未知欄位。

`sync_receive_revision`、`wsl_host_revision` 和 `wsl_target_revision` 是程式維護的修訂號。請在大廳變更同步接收及 WSL 設定，避免直接覆蓋修訂號。WSL 設定也可使用 `rcy-config`。

服務、大廳與獨立 CLI 透過本機節點交換活動及桌面對端。預設設定檔每秒更新執行中的跨程序工作，程序異常結束後記錄約 6 秒到期。自訂金鑰使用所屬節點和程序內狀態，避免資料混入預設設定檔。狀態報告不授予控制或檔案存取權。

<details>
<summary>展開 rcy.json 預設值</summary>

請只開啟需要的權限。空白的自動啟動欄位表示停用。

```json
{
  "kvm_enabled": false,
  "kvm_edge": "Right",
  "kvm_rtt_ms": 3.0,
  "trusted_ssids": [],
  "trusted_gateway_macs": [],
  "kvm_auto_peer": "",
  "wsl_ssh_enabled": false,
  "wsl_distro": "Ubuntu",
  "wsl_ssh_port": 2223,
  "wsl_idle_shutdown_secs": 900,
  "wsl_dedicated": false,
  "wsl_tunnel_peer": "",
  "wsl_tunnel_enabled": true,
  "wsl_listen": "127.0.0.1:2222",
  "clipboard_mib": 64,
  "smart_mac_keys": false,
  "smart_windows_keys": false,
  "capture_system_keys": true,
  "drop_target_dir": "Downloads",
  "drop_copy_remote_path": false,
  "match_display": false,
  "mac_local_ime": false,
  "sync_root_dir": "",
  "sync_receive": false
}
```

</details>

## 鍵鼠共享 KVM

兩端都執行 `kvm enable`。其餘指令在鍵鼠所在端執行。

```sh
remote-control kvm enable
remote-control kvm layout right
remote-control kvm detect
remote-control kvm status
remote-control kvm connect laptop
```

可選 `left`、`right`、`top`、`bottom`。從指定邊緣移入遠端，從相反邊緣移回。也可按 **Ctrl+Alt+Shift+K** 進入遠端中央，再按一次回到原來位置。長按只切換一次。**F12** 強制返回。macOS 使用實體 Control、Option、Shift 和 K。另一個終端可用 `remote-control kvm disable` 停用。

- Windows 使用整個虛擬桌面的外緣，支援負座標與滑鼠側鍵 XBUTTON1/2。遠端操作時將游標固定在目前螢幕內並隱藏。建議在登入使用者的大廳啟用，Session 0 仍有輸入限制。
- macOS 使用多螢幕桌面的外緣，支援觸控板的垂直與水平像素捲動。先授予輔助使用及輸入監控權限。遠端操作時解除滑鼠與游標的連動並隱藏游標。事件掛鉤連續逾時前五次會重新啟用，第六次停止擷取，正常事件會清零計數。
- 在本機按住滑鼠按鍵拖曳時，移到邊緣或按切換熱鍵都不會進入遠端。請先放開所有本機滑鼠按鍵（含側鍵），再移向邊緣或重按熱鍵。
- 兩端交接時非同步釋放修飾鍵。離開或中斷時由游標守衛復原。

### 受信任網路與延遲

`kvm detect` 顯示目前可取得的 SSID 及閘道 MAC。`kvm status` 顯示設定與節點回報的階段、RTT、直連 IP、符合的網路識別和暫停原因。若沒有相容的本機節點，CLI 會明確提示無法取得執行狀態。

`rcy-config` 可修改單一欄位。請把範例網路名稱和 MAC 換成探測值。重複指定同一選項可建立清單，`--clear-ssids`、`--clear-gateways` 可清空。自動啟動另用 `--kvm-auto-peer` 或 `--wsl-tunnel-peer` 指定完整裝置 ID。

```sh
remote-control rcy-config --ssid "Office Wi-Fi" --gateway-mac 02:11:22:33:44:55 --kvm-rtt-ms 3
remote-control rcy-config --wsl-listen 127.0.0.1:2222 --wsl-tunnel-enabled true
```

KVM 只向可直連的 LAN 位址撥號。兩端會檢查對端路由所屬的實體網卡和子網路，排除 VPN、EasyTier 和 TUN。IPv4 支援私有位址、鏈路本地位址與共用位址空間 `100.64.0.0/10`。IPv6 需同一網段且前綴長度至少 64。Wi-Fi 必須在同一張網卡上符合所有已填白名單。若同時填寫 SSID 和閘道 MAC，沒有 SSID 的實體有線網卡可憑符合的閘道 MAC 通過。只有 SSID 時不能用有線網路繞過；無法讀取名稱的 Wi-Fi 也不能視為有線。閘道 MAC 來自系統鄰居快取。macOS 如無法讀取 SSID，請檢查定位服務及啟動程式的權限。

預設進入門檻為 3 ms。啟用後連續 4 次採樣達到門檻，或單次超過兩倍門檻，會退回待機。網路探測逾時暫停輸入並重試。移動事件先合併，再與按鍵及點擊循序走可靠串流。

新版雙方互設自動連線時由配對 EndpointId 較小的一方控制，診斷會列出仲裁原因。若未宣告自動連線能力的舊版主動連入，新版會優先接受該連線，暫停向同一裝置的自動撥號，斷開後恢復。A、B 任一方正被其他裝置控制，或 A、B 正在彼此遠端桌面時，KVM 會暫停並釋放按鍵。A 主控無關的 C 時仍保留 A、B 間的鍵鼠與剪貼簿。舊版跨程序狀態沒有方向時會保守暫停。桌面結束後重新判斷條件。暫時斷線後退避重連，最長間隔 30 秒。明確拒絕或撤銷權限後停止重試。

主機和控制端會重新取得變更後的多螢幕範圍。使用新版尺寸資訊時，位移依目標桌面寬高換算。Windows 若有遊戲、RDP 或 VM 暫時限制游標，本次穿越會略過；解除限制後可再試。macOS 請在「隱私權與安全性」授予輔助使用及輸入監控權。在打包的 app 中探測 Wi-Fi 可觸發定位授權。開啟「安全鍵盤輸入」時請依診斷提示解除後再試。

## Windows 主機和 WSL SSH

### 在 Windows 主機準備 WSL

在 Windows 被控端上，只對信任的已配對控制端開啟「連入免確認」，並在「遠端 SSH」允許 WSL SSH 連線。免確認未開啟、桌面鎖定與 WSL SSH 未啟用有不同的錯誤提示。若舊版被控端只回傳鎖屏錯誤，請一併升級其背景服務。

在 WSL 安裝 `openssh-server`，將用戶端公鑰放入 Linux 使用者的 `~/.ssh/authorized_keys`。Windows 使用者可在 `%UserProfile%\.wslconfig` 設定回環轉送和虛擬機閒置時間（毫秒）。

```ini
[wsl2]
localhostForwarding=true
vmIdleTimeout=60000
```

在 WSL 的 `/etc/ssh/sshd_config` 設定下列選項，確認沒有其他對外的 `ListenAddress`。

```text
Port 2223
ListenAddress 127.0.0.1
PasswordAuthentication no
PermitRootLogin no
```

Ubuntu 24.04 若由 `ssh.socket` 接管連接埠，請先以 `sudo sshd -t` 檢查設定，在本機 WSL 主控台切換到 `ssh.service`，再確認監聽位址。

```sh
sudo systemctl disable --now ssh.socket
sudo systemctl enable --now ssh.service
sudo systemctl restart ssh.service
ss -ltn
```

可從主機 CLI 設定發行版、連接埠與回收策略。以下指令保留專用模式關閉。

```sh
remote-control rcy-config --wsl-ssh-enabled true --wsl-distro Ubuntu --wsl-ssh-port 2223 --wsl-dedicated false --wsl-idle-shutdown-secs 900
```

在 Windows 主機開啟 `wsl_ssh_enabled`，確認發行版名稱和連接埠一致。Windows 的 2223 埠需留給該 WSL 服務。主機先連回環位址，只有收到拒絕才用 `wsl.exe` 啟動 sshd，每 200 毫秒重試，整個啟動流程上限 35 秒。服務模式需由 WSL 擁有者登入主控台。SSH 仍會驗證主機指紋與金鑰。

### 在控制端連線

在 Windows 裝置選單按 **Copy WSL SSH config**，或執行 `remote-control wsl-ssh-config laptop` 產生帶有執行檔路徑的設定。將設定放入用戶端的 `~/.ssh/config`，供 OpenSSH 或 VS Code Remote-SSH 使用。若執行檔已在 PATH 中，也可以使用下列範例。

```sshconfig
Host rcy-wsl
    HostName rcy-wsl
    User your_linux_user
    ProxyCommand remote-control wsl-proxy laptop
    StrictHostKeyChecking ask
```

沒有 ProxyCommand 的程式可使用本機轉送。另一個終端連到 127.0.0.1 的 2222 埠。

```sh
remote-control wsl-tunnel laptop -L 127.0.0.1:2222
ssh -p 2222 your_linux_user@127.0.0.1
```

`-L` 與 `--listen` 等效。省略時使用 `wsl_listen`，只允許回環位址與非零連接埠。大廳可用 `wsl_tunnel_enabled` 啟停已選目標。若沒有本機節點，WSL 命令可用預設設定檔既有的 `devices.txt` 和 `device.key` 連至已配對的電腦。明確拒絕時不會繞過節點。每個 SSH 用戶端各自開啟串流並驗證版本。大廳綁定失敗時會顯示原因並以 1–30 秒退避重試，可按「立即重試」。主機最多允許 16 條並發 SSH 串流，超限回傳 ERROR。同一監聽器可重用連線，關閉單一串流不會中斷其他工作階段。

- **直連**的 `OPEN.text` 為空。`READY` 後立即雙向轉送原始 SSH 位元組，允許伺服器先送出識別字串。
- **透過大廳連線池**時，請求帶有 `OPEN.text = "rcy/wsl-frames/1"`。主機只在收到這個標記時，才於 `READY` 前回報分幀能力，用戶端確認版本後送出空的 `DATA`。主機等待確認最多 30 秒。逾時、提早結束或格式錯誤會關閉該串流，絕不在同一串流切換成原始 SSH。

舊主機若回覆相容的 `READY` 卻沒有宣告能力，用戶端會在讀取標準輸入前改用新的直連。為避免舊版主機仍用三秒探測，請同步升級兩端。

轉送期間每秒核對主機授權與目標。透過大廳或 CLI 停用 WSL SSH、變更目標發行版或連接埠，會中止舊連線。只改專用模式或閒置時間會取消先前的回收安排，既有 SSH 仍可使用。

### 專用發行版的閒置回收

**閒置終止會停止發行版內所有工作。** 只適合專用發行版，請勿用於平時開發或執行背景服務的環境。預設 `wsl_dedicated` 為 `false`，`wsl_idle_shutdown_secs` 預設 900 秒，設 0 可停用。

- 啟用後，只有 rcY 確認發行版已註冊且原本停止、由 rcY 冷啟動並成功建立轉送，才會在最後一條連線結束後開始計時。若連線前發行版已在執行，即使當時 sshd 沒有監聽，也不會因此取得終止權。
- 到期時會核對發行版執行個體、SSH 設定、回收策略及工作階段。服務模式還要核對同一次主控台登入。程式以 `ps` 檢查互動式終端及背景程序。若看到使用者工作、無法辨識的程序或無法確認閒置，會跳過終止。單次探測限時 5 秒，終止限時 15 秒。
- 檢查與終止之間仍可能出現新工作。請先用可捨棄的發行版測試，確認平時使用的發行版及背景工作不受影響。即使成功終止，其他 WSL 發行版及 Docker 仍可能占用記憶體。

## 桌面輸入、剪貼簿與顯示

### 快捷鍵與輸入法

- **macOS 檢視器與 KVM** 共用 `smart_mac_keys`。向非 Mac 主機傳送 ⌘ 與 A/C/F/L/N/O/P/R/S/T/V/W/X/Y/Z 的組合鍵時改用 Ctrl，可加 Shift。單按 ⌘ 仍代表 Win。可在會話選單切換。⌘C 在遠端終端可能中斷程式。
- **Windows 控制 Mac** 時，一般 Ctrl 快捷鍵沿用 Command。Mac 主機可在設定開啟 `smart_windows_keys`。識別到 Windows 控制端且前景為 Terminal、iTerm2、Ghostty、Alacritty、kitty、WezTerm、Warp、Warp Preview、Hyper、Tabby、Termius 或 Rio 時，Ctrl+C 會保留 Control+C。主機端修改設定後不必重連。未識別的終端及編輯器內嵌終端仍用既有映射。
- **macOS 本機輸入法** 預設關閉。設定或會話選單中啟用 `mac_local_ime` 後，本機組字、選字，提交的文字才以既有 `TextInput` 傳送。關閉則用實體按鍵。獲授權並聚焦時可透過 `capture_system_keys` 擷取 ⌘Tab、⌘Space。失焦會釋放鍵盤，⌃⌘Esc 在本機解除擷取。
- **Windows 檢視器** 預設擷取系統快捷鍵。在工具列關閉 `capture_system_keys` 後，本機輸入法、表情面板和語音輸入可提交文字。失焦時清理按鍵和輸入法狀態。

### 剪貼簿

- **剪貼簿** 支援文字、RTF、HTML、PNG 與檔案清單。桌面與 KVM 共用 `ClipOffer` 序號 0 宣告能力，格式 4 表示 RTF，5 表示 RTF 與 HTML。新版傳送 UTF-8 純文字長度、純文字和 HTML 片段，兩種表示一起計入 SHA-256 和大小限制。未宣告格式 5 的舊版或手機僅收到 HTML 的純文字版本。Windows 讀圖先試 PNG 再試 DIBV5、DIB。富文字優先於預覽圖，只有網址、圖片檔名或沒有富文字時有圖就先用圖。`clipboard_mib` 預設 64 MiB，可設 1–256 MiB，文字上限仍為 16 MiB。
- **複製檔案** 時，Windows 和 Mac 的傳送端與接收端會各自檢查清單大小及整批檔案的內容總量。檔案在複製後變更大小，延遲讀取可能失敗，請重新複製。大檔建議用拖放或檔案傳輸。Finder 另有每批 1 GiB 暫存限制，連續 60 秒沒有收到資料或連線結束時取消。已交給 Finder 的檔案延後清理。
- **同時連線多台電腦** 時，Windows 和 Mac 的遠端寫入會帶上本機剪貼簿標記，讓其他 rcY 監聽器略過。例如 A 與 B 共用 KVM，A 同時控制 C，從 C 同步到 A 的內容不應再自動傳給 B。第三方剪貼簿管理器若移除標記後重寫內容，rcY 可能視為本機新複製。傳送敏感資料前請關閉不需要的同步。

### 顯示記憶與隱私屏

- **顯示記憶** 依設定檔和對端裝置儲存。Windows 或 Mac 啟用 `match_display` 後，首次可寫連線會為虛擬螢幕填入本機解析度、刷新率和縮放。實體螢幕保留原解析度和刷新率，只會要求主機支援的最接近縮放，收到主機確認後才保存。沿用主機的閒置還原流程。既有設定優先，唯讀連線不發出還原要求。
- **Android** 建立虛擬螢幕時依裝置密度選擇縮放。可勾選下次連至此主機時還原虛擬螢幕，最多四個。桌面和 Android 記住虛擬螢幕後，主機確認的手動 DPI 會一併更新對應槽位，無須另開「記住縮放」。macOS 視窗移至其他螢幕時刷新本機螢幕參數，超過 3840×2160 時等比縮放並取偶數。若 Windows 主機僅還原部分螢幕，未成功的規格仍留在裝置偏好中。
- **Windows 實體隱私模式** 會在金鑰旁建立 `rcy-physical-active`。獨立看門狗繼承主機權杖，服務模式使用 SYSTEM。父程序異常退出或啟動時發現遺留標記，程式先核對會話和登入時間。若仍是同一次登入，會先嘗試鎖定 Windows，再重試恢復實體輸出。舊標記若缺少登入資訊，不會猜測要鎖定哪個使用者。每次啟用都會寫入新的識別碼，避免舊看門狗干擾新會話。確認實體輸出恢復後才刪除標記。

**恢復顯示不代表鎖屏成功。** 驅動連續三次保活失敗或斷線鎖定重試耗盡時，程式會嘗試解除本機輸入攔截並恢復顯示。若無法確認鎖定，本機可能出現未鎖定的桌面。首次測試請有人在場。異常復原時可查看金鑰旁 `rcy-privacy-recovery.txt` 中各自的 `lock` 和 `display` 結果。未能確認鎖定時會嘗試寫入 `rcy-privacy-lock-warning`。大廳偵測到這個檔案時會顯示「隱私屏安全警告」。請先在主機旁確認桌面安全，再按「我已知曉」。

## 拖放與按需瀏覽

### 拖放上傳

將檔案或資料夾拖進可控制的檢視器，每批最多 128 項，依序上傳並顯示項目進度和結果。Windows 的上傳提示會持續到任務結束，macOS 在全螢幕中也會顯示視窗內提示。`drop_target_dir` 只接受 `Downloads`（預設）或 `Desktop`。同名項目自動編號。啟用 `drop_copy_remote_path` 會將主機回報的原生絕對路徑逐行複製到本機剪貼簿，這次寫入不會同步回主機。

人工批准只允許同一裝置透過目前可控制的主桌面向上述目錄進行防覆寫拖放。主桌面斷線或被替換時會中止受該桌面授權的傳輸。新版大廳按裝置和用途分開建立拖放、背景工作（含 WSL SSH）與一般終端連線，避免結束拖放時連帶關閉 SSH。建議兩端同時升級。若撤銷裝置權限，該裝置的背景工作也會結束。唯讀、獨立視窗與受限工作階段本身均不授予拖放權限。列目錄、任意路徑上傳、下載和終端仍須各自通過准入。傳輸沿用 `Get`／`Put` 與 `FLAG_SAFE_FILE`，需對端確認 `COPY_READY`。一般 CLI `cp` 行為維持原樣。

### 瀏覽與管理檔案

在大廳裝置選單、Windows 工具列或 macOS 會話選單選「瀏覽遠端檔案」。檔案視窗會跟隨大廳的明暗主題與氛圍配色。切換主題時，兩側的勾選與傳輸進度都會保留。

左側是本機，初始位置為 `file_save_dir` 指定的收件目錄，預設為 `Downloads/RemoteControl`。右側是遠端主目錄。兩側可分別後退、回上層、重新整理或按「＋」新增資料夾。按路徑旁的下拉箭頭可切換主目錄、桌面、下載、文件、上層目錄或 Windows 磁碟機。也可輸入路徑（例如 `D:\Work`）後按 Enter。

1. 先在接收側開啟目的資料夾。在另一側勾選檔案或資料夾，按「傳送 →」上傳或「← 傳送」下載。全選只包含目前清單中符合篩選條件的項目。可將本機項目直接拖入右欄，或從右欄「…」開啟檔案選擇器。
2. 下方傳輸清單會逐項顯示進度、大小、傳送與接收路徑。排隊後切換目錄不會改變任務的目的地。同名項目自動編號，完成後可查看實際儲存路徑。暫停佇列會先傳完目前這一項，再等待按「繼續佇列」。可取消個別或全部傳輸。取消時已完成的檔案會保留，移除紀錄不會刪除檔案。
3. 點欄名可按名稱、修改日期、類型或大小排序。輸入檔名可即時篩選已載入項目，按「搜尋」可查詢整個目前目錄，每頁最多 512 項。目錄優先，檔名按不分大小寫的自然順序排列。舊主機不支援查詢資料夾大小時仍可下載。

選中單一遠端項目後，在右欄「…」中選擇重新命名或刪除並再次確認。刪除會永久移除單一檔案或空資料夾，不進回收筒。傳送時略過連結及特殊檔案。Windows 支援 OneDrive 雲端檔案標籤和位於使用者目錄內的 Desktop、Documents 重新導向，讀取雲端檔案可能觸發下載。

## 單向資料夾同步

**同步會取代目的端同路徑檔案。** 先在接收端開啟 `sync_receive`。所有獲授權的同步端預設共用 `Downloads/RemoteControl/Sync`。接收端可在 **外掛 → 遠端檔案與同步** 指定絕對路徑（`sync_root_dir`）並儲存，留空沿用原位置。子目錄預設取來源資料夾的最後一段名稱，也可用 `remote_subdir` 指定以斜線分隔的相對路徑。同一裝置的各項工作不可使用相同的目的地或互為上下層的子目錄。例如 `work` 和 `work/notes` 會衝突，`work` 和 `work-old` 則可並用。啟動傳輸前，程式還會以配對裝置 ID 核對同一程序中正在執行的工作，避免裝置別名造成重複寫入。同步不傳播刪除、不合併衝突，也不傳送空目錄或符號連結。來源不得與收件目錄重疊。可用檔案瀏覽器查看收件目錄。

**多台傳送端請分配不同的子目錄。** 同一接收程序會拒絕同時寫入相同檔案，但先後傳送仍會覆蓋。如果兩台電腦都同步 `notes`，可分別指定 `laptop/notes` 和 `desktop/notes`。

### 從命令列推送

```sh
remote-control sync laptop ./notes ./papers --exclude '*.tmp' --max-files 5000 --kib-per-sec 4096
remote-control sync laptop ./notes --verify
remote-control sync laptop ./notes --watch --concurrency 2 --scan-interval-secs 0 --max-file-mib 1024
remote-control sync laptop ./work/notes --remote-subdir projects/notes --include-hidden --exclude .env
```

| 選項 | 預設與行為 |
| --- | --- |
| `--remote-subdir`、`--include-hidden` | 自訂子目錄只適用單一來源。隱藏檔預設關閉。開啟後仍遵守忽略規則，請檢查 .env 等敏感資料。 |
| `--watch` | 預設只推送一次。啟用後由檔案系統事件觸發，以 400 毫秒合併變更路徑。遵守 `.gitignore`、`.ignore` 和 `--exclude`，掃描前剪除被排除的子樹。變更忽略規則時，重新檢查受影響的子目錄。 |
| `--verify` | 首次掃描時重算檔案雜湊並與接收端逐檔核對。搭配 `--watch` 和定時掃描時，定時掃描也會重新計算。仍會推送差異及覆寫同路徑檔案。 |
| `--scan-interval-secs` | 預設 0，停用週期掃描。監看時可指定正整數秒數重新核對本機中繼資料。 |
| `--max-file-mib`、`--max-files` | 單檔預設 1024 MiB，可設 1–1536 MiB。檔案數預設上限 10000，目錄深度上限 64。 |
| `--concurrency`、`--kib-per-sec` | 重用 QUIC 連線，預設 2 條串流，可設 1–8 條。每項工作共用預設 8192 KiB/s 的傳輸額度。 |

### 傳輸、索引與重試

傳輸時以 256 KiB 分塊計算 SHA-256，只傳接收端需要的區塊。接收端在同目錄組裝暫存檔，驗證並執行 `sync_all` 後，才會嘗試原子取代。傳輸期間會重查接收設定。最後取代前，接收端在設定鎖內檢查串流是否存續、接收開關、收件目錄、設定修訂號及原檔狀態。Windows 服務還會核對主控台登入。從 rcY 關閉接收或變更收件目錄，若設定先儲存，舊傳輸就無法再提交該檔案。已完成的檔案仍會保留。

單檔失敗會記錄錯誤，其他檔案可繼續。監看模式遇到斷線、暫時性 I/O 錯誤或來源在傳輸中變更，會退避重試，最長間隔 60 秒。收到監看器溢出通知時會自動全量核對。

`SyncIndex` 依裝置、來源目錄和工作分別儲存在 `rcy-sync-index-*.json`。一般掃描在檔案長度和毫秒修改時間相同時重用區塊雜湊。收到檔案變更通知時會重新計算。若遠端檔案曾被刪除，或本機工具保留了大小和修改時間，可用 `--verify` 或大廳的「立即同步」重新比對。兩者都可能寫入接收端，建議先備份。

兩端均升級後，傳送端會在使用索引前確認接收目錄。已啟用的監看工作即使沒有本機變更，也會每 60 秒核對一次目錄識別碼。識別碼未變時不會因此掃描本機目錄。若接收端改了 `sync_root_dir`，傳送端會自動重新核對所有檔案，重用本機區塊雜湊，只傳送新目錄缺少的區塊。舊目錄內容會保留。

同步沿用 v1 `READY`。傳送端以 `END` 的 `rcy/file-sync/root/1` 標記查詢能力，接收端以 `DONE` 回傳實際接收路徑的 SHA-256 摘要，不傳送絕對路徑。之後的 `Put` 帶有可選的 `receive_root`，若目錄已變更則拒絕該次寫入並重新核對。不支援查詢的舊主機若回傳空 `DONE`，傳送端繼續使用原有清單格式。舊傳送端無法自動辨識新目錄，切換目錄後須手動重新比對。

### 由大廳管理工作

在 **外掛 → 遠端檔案與同步 → 資料夾同步工作** 選擇已配對的電腦和本機來源，填入排除規則（每行一條）。新工作預設停止。可手動同步、開始監看、停止、編輯或移除。面板顯示配對名稱、目前檔案、總進度、速率、本地時間與最近錯誤。CLI 也會回報進度。Windows 暫時共用或鎖定衝突會重試，明確策略拒絕不重試。啟用接收和修改工作都會立即保存。

工作清單和索引位於目前設定檔旁的 `rcy-sync.json` 和 `rcy-sync-index-*.json`。移除工作時清理對應索引。結束大廳時會停止監看並保存索引。

**舊工作即使有 `enabled: true`，沒有 `resume_on_startup: true` 仍會暫停。** 請確認來源、配對裝置和收件子目錄，再按「啟動監聽」。這會將 `enabled` 和 `resume_on_startup` 都設為 `true`，之後大廳啟動才會恢復監看。「停止」會清除這兩個開關。若啟動時來源磁碟尚未連接，1 秒後重試，逐步延長至最多 60 秒。此時按「立即同步」會立即重試啟動監看。停止或移除工作會取消重試。以下範例需將來源路徑換成本機已有的資料夾。

```json
[
  {
    "id": "notes",
    "enabled": false,
    "resume_on_startup": false,
    "device": "laptop",
    "local_dir": "/Users/me/notes",
    "remote_subdir": "laptop/notes",
    "include_hidden": false,
    "excludes": ["*.tmp"],
    "kib_per_sec": 8192,
    "concurrency": 2,
    "scan_interval_secs": 0
  }
]
```

## 發行與更新來源

手動執行 [rcY CI](../.github/workflows/rcy-ci.yml) 或 [Release](../.github/workflows/release.yml) 時，可用 `macos_runner` 選擇 `macos-15` 或 `macos-26`。若 GitHub 提示 Apple Silicon 容量不足，可在同一提交選另一個映像重試。ARM64 測試會核對執行器架構。Android Debug 與 Release 都會從實際 APK 驗證 ARM64 原生庫的 ELF 區段是否支援 16 KiB 記憶體頁面。Release 先建置及檢查 APK，再檢查簽章設定。缺少正式憑證時 Android 作業會失敗，不上傳未簽章的 APK。

[Release](../.github/workflows/release.yml) 的 `auto` 在一般版本標籤或留空時選擇 `rcy`，預設產物為 Windows x64 安裝版和可攜版、macOS ARM64 ZIP 和 Android ARM64 APK。另可選 `pc`、`macos`、`android`、`linux`、`ios` 或 `all`。Intel Mac 需選 `macos` 或 `all`。發行標籤必須與工作區 `Cargo.toml` 及 `CHANGELOG.md` 相符。請先閱讀[發行驗收清單](RELEASE_CHECKLIST.md)。

下載檔名保留標籤中的完整版本。以 `android-v0.2.0-rc.1` 為例，下載檔為 `rcY-v0.2.0-rc.1-android-arm64.apk`，`latest.json` 中的下載網址以 `/android-v0.2.0-rc.1/rcY-v0.2.0-rc.1-android-arm64.apk` 結尾。`SHA256SUMS` 與 `latest.json` 維持固定名稱。

手動執行時將 `tag` 留空，會在建置後彙整 `rcy-release-bundle`，核對所選平台產物，產生 `SHA256SUMS` 和說明。若含 Android，還會驗證簽章、版本碼、APK 摘要及 `latest.json`。清單中的網址依預期標籤產生，演練本身不會建立標籤或發布 GitHub Release。

- Android 發行包沿用 `com.rc.android`，不同簽章無法直接覆蓋安裝。解除安裝會清除應用資料。並行測試可用 `com.rc.android.debug`。含 Android 的發行與演練都需要 `ANDROID_KEYSTORE_B64`、`ANDROID_KEYSTORE_PASSWORD`、`ANDROID_KEY_ALIAS` 和 `ANDROID_KEY_PASSWORD`，並核對簽章憑證指紋。金鑰與密碼應離線分開備份，切勿提交至倉庫。
- 在「設定 → 軟體更新」選擇通道。Stable（預設）只接收正式版，Pre-release 同時接收正式版和預發行版，按版本號選擇相容的最高版本。切回 Stable 不降版。啟動、切換通道及手動檢查都會讀取 [rcY Releases](https://github.com/YChen0317/rcY/releases)。可查看更新說明、立即更新或將同一版本的提醒延後 24 小時。
- 自動更新預設關閉。開啟後會下載並校驗安裝包，等遠端工作階段和檔案傳輸結束再安裝。依系統提示授權。Linux 交由系統套件安裝程式處理。iOS 匯出未簽名的 IPA，需重新簽名並側載。下載或校驗失敗可在原處重試。
- Android 讀取對應標籤的 `latest.json`，要求簽章一致且版本碼遞增。rcY 從 `0.1.1` 開始獨立編號。Android 版本碼從 `100400000` 起算，`0.2.2` 對應 `100600299`，可覆蓋同簽章的 `0.2.1-rc.1`（`100600101`）和 `0.2.0`（`100600099`）。
- 桌面本機更新信任 GitHub 的 HTTPS 發行來源，核對資產大小、GitHub 提供的 SHA-256 和同一標籤的 `SHA256SUMS`。這些摘要來自同一來源。Windows 未配置 `UPDATE_PUBLIC_KEY_HEX` 時停用命令列和遠端更新。將來啟用時需配對保管 Ed25519 私鑰 `UPDATE_SIGNING_KEY`，並先測試簽章、篡改及降版拒絕。`latest.json` 可同時包含 Android 和 Windows 的更新資料。未設定桌面簽章私鑰時會省略 Windows 資料。macOS、Linux 不讀取此清單。Windows 套件未做 Authenticode 簽章，macOS 採臨時簽章。
- [中繼映像](../.github/workflows/rc-relay-docker.yml) 使用獨立的 `relay-v<工作區版本>` 標籤，發布到 `ghcr.io/ychen0317/rc-relay`。手動留空只建置。候選版不更新 `latest`。Windows 和 Android 選用的 EasyTier 外掛仍由 [上游外掛倉庫](https://github.com/Peteroooooooo/rc-easytier-plugin) 與其 CNB 鏡像提供。

## 常見問題

| 現象 | 先檢查 |
| --- | --- |
| KVM 有配對卻無法穿越 | 跑 `remote-control kvm detect` 和 `remote-control kvm status`，核對實體網卡、受信任網路、RTT 及桌面接管狀態。卡住時按 F12 回到本機 |
| SSH 連不上 | 在 WSL 用 `ss -ltn` 確認 sshd 監聽 `127.0.0.1:2223`，再檢查控制端的 `127.0.0.1:2222` 是否被占用。這兩個連接埠可分別設定 |
| 能拖放卻不能瀏覽目錄 | 人工批准只允許向目前主桌面安全拖放。瀏覽、下載和終端需要各自的授權，舊主機也可能缺少進階操作 |
| 刪掉接收端檔案後沒有補回 | 在傳送端按「立即同步」或使用 `--verify` 重新比對。兩者都會推送差異，可能覆寫目的端檔案 |
