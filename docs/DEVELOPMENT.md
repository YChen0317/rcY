# rcY 开发与验证

从[仓库协作指南](../AGENTS.md)选入口，按本次改动读对应部分。需要操作步骤或配置示例时查 [rcY 使用指南](RCY_MOD_GUIDE.md)。

[代码地图](#代码地图) · [构建与测试](#构建与测试) · [协议与兼容性](#协议与兼容性) · [真机验收](#真机验收) · [发布与更新](#发布与更新)

## 代码地图

[工作区清单](../Cargo.toml)定义成员、版本、构建配置和本地补丁。`apps/` 放应用，`crates/` 放共享库和移动端桥接。主控端发起操作，被控端负责授权和执行。

| 需求 | 相关模块 |
| --- | --- |
| 连接与授权 | [rc-ident](../crates/rc-ident/src/) 管密钥、连接码和设备证明。[rc-node](../crates/rc-node/src/) 管通讯录、准入策略和诊断。[rc-net](../crates/rc-net/src/) 管发现、QUIC、路径选择和拥塞控制 |
| 数据与会话 | [rc-proto](../crates/rc-proto/src/) 定义消息、剪贴板、分片重排和扩展通道。[rc-stream](../crates/rc-stream/src/) 负责视频分片、FEC 和调度。[rc-audio](../crates/rc-audio/src/) 负责音频编解码与播放缓冲。[rc-viewer](../crates/rc-viewer/src/) 负责主控会话、显示记忆与媒体接收 |
| Android | [Kotlin 界面和状态](../apps/rc-android/app/src/main/java/com/rc/android/) 中的 `ui/TouchGestureLogic.kt`、`ui/FullscreenScreen.kt`、`state/SessionService.kt`。`nativebridge/RcNative.kt` 对接 [JNI](../crates/rc-android/src/lib.rs) |
| iOS / iPadOS | [Swift 和 C 接口](../apps/rc-ios/README.md)对接 [rc-ios](../crates/rc-ios/src/lib.rs)。两种移动端共用 [rc-mobile](../crates/rc-mobile/src/) 的引擎、存储、文件和诊断 |
| 自建中转 | [rc-relay](../apps/rc-relay/README.md) 管成员、访客、证书和 TUI。服务端策略见 [policy.rs](../apps/rc-relay/src/policy.rs)，UDP 快速通道见 [iroh-relay 补丁说明](../vendor/iroh-relay/PATCHES.md) |

### 桌面端

从 [main.rs](../apps/remote-control/src/main.rs) 的 `Cmd` 和 [desktop_modules.rs](../apps/remote-control/src/desktop_modules.rs) 的平台映射追踪调用。[build.rs](../apps/remote-control/build.rs) 根据目标系统和 `desktop` feature 设置 `win_mac_desktop` 或 `linux_desktop`。表中 `plugins/` 从仓库根目录算起，其余路径相对 [apps/remote-control/src/](../apps/remote-control/src/)。

| 现象 | 排查顺序 |
| --- | --- |
| 大厅与托盘状态不同步 | `lobby/ui/rcy_panel.rs` → `rcy.rs` 的配置校验 → `rcy/manager.rs`、`rcy/scenes.rs` → `node/request.rs` 的快照 → `lobby/tray.rs` 或 `mac/lobby_tray.rs` |
| 接管或断线后键鼠卡住 | `node/hosting.rs` 的准入与会话方向 → `plugins/kvm/host/` 下的 `arbitration.rs`、`daemon.rs` 和 `network.rs` → 同目录 `windows.rs` 或 `mac.rs` 的输入和释放 |
| 终端或 SSH 连接停住 | `term/client.rs` → `term/protocol.rs` 和 `term/host.rs` → `plugins/ssh/host/wsl.rs` 或 `term_proc.rs`。Unix 子进程实现见 `unix/term_proc.rs` |
| 文件传输失败 | 拖放先看 `view/session.rs`、`sessions.rs` 和 `plugins/files/host/browser.rs`。同步先看 `plugins/files/host/` 下的 `sync_config.rs`、`sync.rs`、`sync_index.rs`。剪贴板另看 `clipsync.rs`、`clipfiles.rs`、`rcy/markup.rs` 和各平台 `clipboard.rs` |
| 屏幕选择或还原异常 | `view/control.rs`、`quality.rs` 和 [display_memory.rs](../crates/rc-viewer/src/display_memory.rs) 管请求与偏好。Windows 被控端看 `privacy/mod.rs`、`vdisplay/manager.rs`、`host.rs` |
| 操作系统差异 | Windows 窗口和工具栏在 `window/`、`toolbar/`。macOS 看 `mac/`。Linux 看 `linux/` 和 `unix/`，区分 X11、Wayland 和无头构建 |

`spikes/nettest`、`spikes/netshape` 是工作区成员，[desktop-probe](../spikes/desktop-probe/TESTING.md) 有独立清单和锁文件。`vendor/` 下的本地补丁和 [FFmpeg 头文件](../apps/remote-control/vendor/ffmpeg-headers/) 都参与构建。

## 构建与测试

在仓库根目录使用 Rust stable、CMake 和目标平台的 C/C++ 工具链。日常用 debug。`release`、`android-dist`、`ios-dist` 开启完整 LTO，留给明确要求的发版、包体验证或性能测试。依赖变动先核对 [crate_dag.rs](../crates/rc-proto/tests/crate_dag.rs) 的约束，普通调试保留锁文件。

### 内置桌面插件

[插件目录及更新方法](../plugins/README.md)列出 KVM、远程 SSH 和远程文件与同步的源仓库。`src/lib.rs` 编译成独立的 Cargo 包，`host/` 随桌面程序编译。在插件仓库测试并提交，再用 `python3 tools/plugins.py update` 导入指定提交。核对暂存的快照和 [lock.json](../plugins/lock.json)，在主仓库验证后再跑对应平台的桌面回归。

```sh
python3 tools/plugins.py check
cargo test --locked -p rcy-kvm-plugin -p rcy-ssh-plugin -p rcy-files-plugin
```

### 共享库和 Linux

```sh
cargo test --locked -p rc-ident -p rc-proto -p rc-stream
cargo test --locked -p rc-proto --test crate_dag
cargo test --locked -p rc-mobile -p rc-viewer --lib
cargo test --locked -p rc-relay
cargo check --locked -p remote-control --no-default-features
cargo test --locked -p remote-control --no-default-features
```

首条已包含依赖测试，第二条可单跑。Linux 无头版只验证 CLI 与无头路径，文件传输测试使用非 root 用户。Linux 桌面默认启用 Wayland，依赖列表见 [release.yml](../.github/workflows/release.yml) 的 `linux` 任务。仅 X11 版本使用 `--no-default-features --features desktop`。参见 [Linux 打包说明](../apps/remote-control/src/linux/PACKAGING.md)和[无头版 CI](../.github/workflows/linux-headless.yml)。

### Windows 和 macOS

Windows 安装 Visual Studio C++、Windows SDK 并用 MSVC。macOS 安装 Xcode 工具，作为被控端时需打包成 [Mac 应用](guides/macos.md#构建与打包)并授予权限。

```sh
cargo check --locked -p remote-control --tests
cargo test --locked -p remote-control --bin remote-control -- rcy:: term::kvm term::wsl
cargo test --locked -p remote-control --bin remote-control -- files::sync files::browser
cargo build --locked -p remote-control
```

根据改动替换过滤词。测试输出中确认相关用例确实执行，完整过滤列表见 [rcY CI](../.github/workflows/rcy-ci.yml) 的 `windows` 和 `macos` 任务。用 `target/debug/remote-control`（Windows 加 `.exe`）核对 `--version` 和相关子命令的 `--help`。跨平台 `cargo check --target …` 只做静态检查。

Windows x64 安装版复用同一次构建的便携 EXE。将 Inno Setup 7.1.1 的 `ISCC.exe` 加入 PATH 后，在仓库根目录用 PowerShell 打包，版本取自 EXE 的产品版本。

```powershell
ISCC.exe "/DBinary=$PWD\target\debug\remote-control.exe" "/O$PWD\target\debug" apps\remote-control\windows\rcY.iss
```

CI 的[打包脚本](../.github/scripts/package-windows.ps1)会核对编译器摘要，另建旧版本号的测试包，在干净的 Windows 运行器上执行[安装、服务升级与卸载测试](../.github/scripts/test-windows-installer.ps1)。测试会实际注册和移除系统服务。

验证大厅从公共节点切回局域网时，运行 `cargo test --locked -p remote-control --features relay-tests --bin remote-control -- node::peer:: lobby::ui::tests::route_explanation`。测试在回环地址启动临时中转，把测试端点使用的公共节点域名解析到本机，模拟同一设备更换监听端口。覆盖自动恢复、对端拒绝和握手期间的重试。默认构建不启用中转服务端。

只看大厅外观时，可在 Windows 或 macOS 用 [preview 功能](../apps/remote-control/Cargo.toml)加载模拟设备列表。将密钥路径指向新的测试目录。此模式没有真实节点、托盘或网络，不能验证连接状态。

```sh
cargo run --locked -p remote-control --features preview --bin remote-control -- lobby --key target/preview/device.key
```

### 移动端

Android 调试环境与 [CI](../.github/workflows/rcy-ci.yml) 的 `android` 任务对齐，使用 JDK 17、SDK 35、NDK、Gradle 8.11.1、cargo-ndk 和 `aarch64-linux-android`。改 JNI 后重建动态库，再组装 APK。仅改 Kotlin 逻辑可先跑单元测试。

```sh
cargo ndk -t arm64-v8a -P 29 -o apps/rc-android/app/src/main/jniLibs build --locked -p rc-android
gradle --no-daemon -p apps/rc-android :app:testDebugUnitTest
gradle --no-daemon -p apps/rc-android :app:assembleDebug
```

APK 在 `apps/rc-android/app/build/outputs/apk/debug/`。核对 Gradle 报告有通过的测试。iOS 可先在任意平台运行 `python3 -I apps/rc-ios/scripts/check-bridge.py`，再按 [iOS 开发说明](../apps/rc-ios/README.md)在 Mac 上运行模拟器测试和调试构建。

## 协议与兼容性

参考 [扩展常量](../crates/rc-proto/src/extensions.rs) 和 [终端协议](../apps/remote-control/src/term/protocol.rs)。沿用 `rc/term/1` 和原有 `OPEN` 类型 1–5。9 和 10 保留。每条扩展流先验证身份和权限，客户端匹配完整的 `READY` 后才发送业务数据。

| OPEN | READY | 与旧端互通 |
| --- | --- | --- |
| 6 · WslSsh | `v2/rcy/wsl-ssh/1` | 直连用原始 SSH，池化连接先协商分帧，详见 [WSL SSH](RCY_MOD_GUIDE.md#windows-主機和-wsl-ssh) |
| 7 · KvmInput | `v2/rcy/kvm/1` | 仅客户端声明平台后才加 `/windows` 或 `/macos`。仅在 `OPEN.cwd` 提供 `rcy/kvm-bounds/1` 或其 `/auto` 形式时回传桌面尺寸，否则沿用归一化位移 |
| 8 · FileSync | `v2/rcy/file-sync/1` | 通过 `END` 的 `rcy/file-sync/root/1` 探测接收目录标识。旧主机回空 `DONE` 时继续用原清单格式 |
| 11 · FileBrowse | `v2/rcy/file-browse/1` 或 `v2/rcy/file-browse/2` | 用 v1 可选字段探测。进阶操作先在 `OPEN.cwd` 提供 `rcy/file-browse/2`，收到 v2 确认才发送 JSON 请求 |

后台流不占用桌面或普通终端名额。人工批准的主桌面只额外允许该设备在当前可控会话内防覆盖拖放，不能借此列目录、下载或打开终端。锁屏按策略检查，撤权、降级或节点停止要结束相关流。旧主机仍执行自己的准入规则。

Android 握手可附带已保存的屏幕规格。用共同基线 `926b9ca6` 的测试数据核对 `rc/desktop/3` 和 `rc/files/1` 的只读会话、文本、文件与续传。保留旧版 `rcy.json`、`rcy-sync.json` 和 `vdisplay-view.txt` 的读取能力。增加配置字段要测试旧文件、默认值和重新序列化，避免写出旧版会拒绝的可选默认字段。

## 真机验收

使用独立配置、可丢弃的数据和有人值守的测试设备。记录两端版本、主控方向、连接路径、复现动作和结果。按改动选择以下场景。

- **会话与隐私**。分别测试 Windows 服务和普通模式。同时启动 SSH、文件浏览与同步，再由手机连接桌面，检查后台任务不抢占桌面。撤权、锁屏、停止节点、替换主会话后检查流和拖放是否按权限结束。验证 UAC、Winlogon、驱动失联和异常退出后能恢复物理屏和输入。另见[压力测试说明](../tools/stress/README.md)。
- **KVM 与输入**。双端互设自动连接，测试有线和无线切换、断网重连、第三台设备接管、控制无关设备。检查负坐标、多屏热插拔、游戏限制光标、单按 Shift、切换输入法、失焦和 F12 释放。macOS 另查辅助功能、输入监控、定位、安全键盘输入和 ⌃⌘Esc。
- **WSL SSH**。验证 SSH 半关闭、重连、端口占用和第 17 条并发连接。只在专用测试发行版检查空闲终止，包括 `WSL_UTF8=1`、BusyBox 和交互式 tty1。确认终止前不会影响其他工作。
- **文件与剪贴板**。覆盖同名拖放、超过 512 项、多个磁盘、OneDrive 重定向、锁定重试和拒绝删除非空目录。互传 HTML、RTF、图片和图片网址，检查旧端降级为纯文本。macOS 另测全屏拖放和 Finder 延迟粘贴超时。
- **同步**。重启后只恢复 `enabled` 和 `resume_on_startup` 均为 `true` 的任务。确认旧任务和已停止的任务保持暂停。用样本验证「立即同步」和 `--verify` 都能推送差异并覆盖同路径文件。验证隐藏文件、忽略规则、监听溢出、目的目录重叠、同名来源和源端删除。保持源文件不变，切换到空的接收目录，检查自动补齐和旧目录保留。最后一个任务结束后检查托盘状态和空闲负载。
- **显示与移动端**。Windows、macOS 和 Android 主控分别改变 DPI 并重连，确认部分还原时其他槽位不丢失、只读会话不改变偏好。手机接管和断开时检查 KVM 暂停与恢复。另测旧版握手和浏览 v1。iOS 见[真机清单](../apps/rc-ios/TESTING.md)。

## 发布与更新

- [rcY CI](../.github/workflows/rcy-ci.yml) 在 PR 和推送到 `main` 时检查 Linux、Windows、macOS。PR 或分支推送改动 `apps/rc-android/`、`apps/rc-relay/`、`crates/`、`vendor/`、`.cargo/`、根目录 Cargo 清单及锁文件、rcY CI、Release 或 `verify-android-elf.py` 时也会检查 Android。手动选择 `target=all` 和 `profile=debug` 可生成 Windows、macOS 和 Android 调试包。iOS 有[独立工作流](../.github/workflows/ios.yml)。
- 在装有 Python 3、PyYAML、Bash、Git、Node.js 和 jq 的 Linux 上运行 `python3 -I .github/scripts/test-release.py`，用样本验证发布流程。
- [Release](../.github/workflows/release.yml) 核对 [Cargo.toml](../Cargo.toml) 版本与 [CHANGELOG.md](../CHANGELOG.md) 中独占一行的 `## v<版本>`。演练时留空 `tag`，按[发布验收清单](RELEASE_CHECKLIST.md)核对产物。平台选择、签名和各端更新来源见[发行说明](RCY_MOD_GUIDE.md#發行與更新來源)。
- [中转镜像](../.github/workflows/rc-relay-docker.yml) 单独发布到 `ghcr.io/ychen0317/rc-relay`。从仓库根目录构建可用 `docker build -f apps/rc-relay/Dockerfile -t rc-relay .`。
