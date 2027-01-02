# rcY 候选版验收清单

每次候选构建复制一份清单。记录提交 SHA、构建链接、系统和设备版本、验收人、实测结果及日志位置。未测试的项目保留空框。只用可丢弃的文件、测试账号和有人值守的主机做异常恢复测试。日志要移除设备标识、个人路径和剪贴板内容。

## 1. 冻结版本和构建来源

- [ ] 核对主线提交、工作区和锁定文件。用 `git diff --check`、`cargo metadata --locked --no-deps --format-version 1` 和 `python3 -I .github/scripts/test-release.py` 检查格式、依赖和发布脚本。离线测试需要 PyYAML、Bash、Git、Node.js、jq。
- [ ] 核实已分发的最高同签名 Android 版本。从 `0.1.1` 开始，Gradle 和发布清单共用 `gradle.properties` 中的版本码基数 `100400000`。核对 `0.2.2` 的版本码为 `100600299`，高于 `0.2.1-rc.1` 的 `100600101` 和 `0.2.0` 的 `100600099`。
- [ ] [rcY CI](../.github/workflows/rcy-ci.yml) 使用候选提交，手动选择 `target=all`。检查 Windows、macOS、Linux 和 Android 日志、忽略项和调试包。确认运行了同步、KVM、剪贴板、隐私、WSL、后台流及旧 Android 固定报文测试。
- [ ] [Release](../.github/workflows/release.yml) 使用同一提交，选择 `target=rcy`，**tag 留空**。核对四项 Android 签名凭据已就绪，见[使用指南](RCY_MOD_GUIDE.md#發行與更新來源)。签名失败、任何平台失败或作业被取消均不能放行。确认没有新增 GitHub 标签和 Release。

## 2. 验收演练产物

- [ ] 在干净的 Windows 10 / 11 x64 上核对安装版 `rcY-v<版本>-windows-x64-setup.exe` 和便携版各自的摘要。安装后从开始菜单启动，确认服务默认关闭。启用服务并配对，覆盖升级后核对应用版本、设备 ID、配对、设置、服务路径及开机选项，重连桌面。再从系统设置卸载，确认快捷方式、程序和对应服务已移除，用户数据和独立便携版保留。
- [ ] 下载 `rcy-release-bundle` 并解压。在 `release-dist` 目录执行 `sha256sum --check --strict SHA256SUMS`，macOS 可用 `shasum -a 256 -c SHA256SUMS`。核对 `release-notes.md` 描述当前版本和签名状态。
- [ ] 以 `v0.2.0-rc.1` 为例，下载包应以 `rcY-v0.2.0-rc.1-` 开头。将它们与正式版放在同一目录，核对版本、平台、架构和包类型。单平台标签只在下载网址的标签段保留平台前缀。核对 `SHA256SUMS` 中的文件名，以及 `latest.json` 中各条目的摘要和下载网址。
- [ ] Windows x64 的 `rcY-v0.2.0-rc.1-windows-x64.exe` 未签 Authenticode。复制到固定目录并命名为 `remote-control.exe` 后，验证启动、`--version`、普通模式、安装服务、重启和卸载。原位升级前后用 `.\remote-control.exe service-status` 核对服务路径，另查开机自启路径是否保持不变。
- [ ] macOS ARM64 的 `rcY-v0.2.0-rc.1-macos-arm64.zip` 使用临时签名且未公证。解压后执行 `codesign --verify --deep --strict rcY-v0.2.0-rc.1.app`。安装到 `/Applications/Remote Control.app`，验证首次授权、重新启动、登录项路径及权限被撤回的提示。
- [ ] 检查 macOS 的 `Contents/Info.plist`。`CFBundleIdentifier` 为 `com.rc.remote-control`，`CFBundleExecutable` 为 `remote-control`。上述示例中，`CFBundleShortVersionString` 为 `0.2.0`，`RCYFullVersion` 与命令行均为 `0.2.0-rc.1`，`CFBundleVersion` 为 `2.2.0fc1`。
- [ ] 用 Android SDK 的 `apksigner verify --print-certs rcY-v0.2.0-rc.1-android-arm64.apk` 对照工作流固定的 SHA-256 指纹。用 `aapt dump badging rcY-v0.2.0-rc.1-android-arm64.apk` 核对包名 `com.rc.android`、版本、版本码和 ARM64。将 APK 大小、哈希、版本码与 `latest.json` 逐一比对。演练时下载链接指向将来的标签，尚不可用。
- [ ] 全新安装、从旧版同签名覆盖升级、不同签名拒绝覆盖均符合预期。用备用设备或独立用户隔离不同签名的安装。桌面更新密钥缺失时清单不应含 Windows 条目，命令行和远程更新保持禁用。
- [ ] 在旧版「软件更新」中检查 Stable 和 Pre-release 的版本顺序、系统和架构、说明与稍后提醒。切回 Stable 不降级。核对 GitHub 资产摘要与 `SHA256SUMS`，验证损坏包被拒绝且可重试。开启自动更新，在会话和传输结束后验证授权、安装和重启。iOS 验证导出、重签和侧载。

## 3. 必测故障和兼容性

先按[升级与回退](RCY_MOD_GUIDE.md#升級與回退)备份配置、索引、安装包与收件目录。同步、拖放请同时升级双方。以下每一行单独记录通过或失败。

| 场景 | 操作与通过条件 |
| --- | --- |
| 旧任务升级 | 旧配置仅有 `enabled=true` 时重启保持暂停。核对目标，点击启动监听后重启才恢复。停止后重启仍保持停止。 |
| 取消写入 | 记录旧文件 SHA-256。用 `sync <设备> <目录> --kib-per-sec 1024` 慢传同名大文件。在一半时分别停用、停用再启用、切换收件目录、撤销设备、切换登录用户。旧文件哈希不变，临时文件清理，发送端可辨识中止。 |
| 冲突与校验 | 两台发送端同时写同一路径应能报告冲突。先后写入仍会覆盖，正式使用分配独立子目录。改写内容且保持长度和时间，检验监听、立即同步和 `--verify`。验证排除、断线重连、损坏块和源端删除不传播。 |
| 桌面与后台 | 经大厅保持 SSH 连续输出，另开浏览和目录同步，拖放大文件。关闭或替换主桌面，仅拖放停止。撤销配对时相关后台流全部停止。同名上传自动编号，只读拒绝，远程删除需要确认。 |
| 三机剪贴板 | A 与 B 使用 KVM，A 同时连接 C 的桌面。C 的文字、PNG、RTF、HTML 和文件在 A 可粘贴，不自动转给 B。反向复测。本地新复制正常。多文件总量超限或延迟粘贴前源文件已改动时应拒绝。关闭会重新复制内容的剪贴板管理器后再测。 |
| KVM 与输入 | Windows 双机和 Mac ↔ Windows 各测两个控制方向。四边、多屏负坐标、热插拔、热键、F12，拖动窗口时不跨屏。持修饰键断网、切换热点和手机接管后无粘键或双重输入。测试中文组字、终端 Ctrl+C、编辑器和焦点切换。 |
| WSL | 专用测试发行版分别测试已运行和冷启动、失败握手、双连接、重连和终止计时。验证普通用户无终端后台任务、交互终端、实例重启、切换用户和策略变更均阻止旧计时器终止。确认主机关闭 SSH 后旧连接断开，仅更改空闲策略不影响转发。 |
| 隐私屏 | Windows 普通及服务模式分别测 UAC、断线、驱动失联、宿主异常退出与重启。独立记录锁屏、物理屏可见和键鼠恢复，查看 `rcy-privacy-recovery.txt`。未确认锁屏应保留警告，旧看门狗不能干扰新会话。任何未锁桌面暴露均记录并重新评估无人值守使用。 |
| Android 互通 | 记录上游旧版和候选版 APK 的确切版本，分别连接新版 Windows。测试配对、首帧、声音、触控、文本、文件续传、重连和手机接管。候选版另测多虚拟屏分辨率、刷新率及 DPI 部分恢复。 |

## 4. 测量占用和决定是否发布

- [ ] 同一 Windows 主机依次运行托盘待机、仅 KVM、仅 SSH、活动桌面、断开后待机，每组 10 分钟。保持显示器和电源策略一致。用性能监视器或 Windows Performance Recorder 记录 rcY 及其子进程的 CPU、唤醒、网络、专用显存、GPU Video Encode 和 Video Decode。结合进程日志确认捕获帧与软编解码活动。缺失的计数器标为未知，不能填 0。
- [ ] 前三组应无持续视频采集或编解码，桌面组作为对照。记录相对待机的变化、KVM 心跳、SSH 授权检查和 UI 占用，确认离开桌面后采集停止，空闲时未持续扫描文件树。
- [ ] 用旧安装包和备份演练回退。确认没有恢复已撤销的信任，已覆盖文件从独立备份还原。
- [ ] 全部放行后才使用对应的 `v<版本>` 客户端标签。候选发布应标为 Pre-release，稳定版另升版本、重复演练并验证升级。单平台使用专属标签，中继仅用 `relay-v<版本>`。从公开下载地址重新核对哈希、签名和对应源代码。
