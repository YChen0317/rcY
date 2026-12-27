<div align="center">
  <img src="apps/remote-control/assets/icon.svg" width="84" alt="Remote Control" />
  <h1>rcY · Remote Control</h1>
  <p><strong>简体中文</strong> · <a href="README.en.md">English</a></p>
  <p>
    <img src="https://img.shields.io/badge/Platform-Windows%2010%2F11%20%7C%20macOS%2013%2B%20(Beta)%20%7C%20Linux%20(Beta)%20%7C%20Android%2010%2B%20%7C%20iOS%2016%2B%20(Beta)-475569?style=flat-square" alt="Platform" />
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-64748b?style=flat-square" alt="License" /></a>
  </p>
  <p><strong>免账号的跨平台远程桌面、终端与文件传输工具</strong></p>
  <p>基于 Rust &amp; iroh · 最高 4K / 144 fps / 4:4:4 · 键鼠共享 KVM · WSL SSH · 单向文件夹同步</p>
  <p>
    <a href="https://github.com/YChen0317/rcY/releases"><strong>rcY 下载与版本记录</strong></a> ·
    <a href="docs/RCY_MOD_GUIDE.md">扩展功能</a> ·
    <a href="#用-ai-修改本仓库">AI 编程</a> ·
    <a href="docs/DEVELOPMENT.md">开发与测试</a>
  </p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/lobby-devices.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/images/lobby-devices-light.png" />
    <img src="docs/images/lobby-devices.png" width="800" alt="Remote Control 大厅界面" />
  </picture>
</div>

**rcY 0.1.2**面向 Windows x64 被控端和 Windows x64、macOS ARM64、Android ARM64 主控端。请在 [rcY Releases](https://github.com/YChen0317/rcY/releases) 下载对应安装包。上游安装包不含 rcY 扩展。

Windows 和 Mac 可在「插件」页配置[键鼠共享 KVM、远程 SSH 和远程文件与同步](plugins/README.md)。两端建议同时升级，避免结束桌面拖放时连带中断同一主机的 SSH。Android 支持虚拟屏与缩放记忆。详见 [rcY 使用指南](docs/RCY_MOD_GUIDE.md) 和[发布验收清单](docs/RELEASE_CHECKLIST.md)。

> [!IMPORTANT]
> **升级前**请备份配置、索引和目标目录。单向同步会覆盖同路径文件，不传播删除。旧任务即使设置了 `enabled: true` 也会暂停，核对目标后点「启动监听」才能恢复自动启动。大版本混用可能导致连接失败，请同时检查自建中转的兼容性。

## 快速上手

**Windows 10 / 11 x64** 可选两种下载。带 `-windows-x64-setup.exe` 后缀的是安装版，需要管理员权限，从开始菜单打开 rcY。运行新版安装包即可覆盖升级。下表 Windows 一行适用于便携版。两种版本都在设置中单独启用后台服务。详见[安装和卸载](docs/RCY_MOD_GUIDE.md#windows-安裝版)。

在[更新记录](CHANGELOG.md)中核对版本和功能。其他平台可按[开发指南](docs/DEVELOPMENT.md)构建。

从下次发布起，下载文件名包含完整版本号，候选版也保留 `-rc.1` 等后缀。下表以 `v0.2.0` 为例，`v0.1.2` 等已发布版本沿用原文件名。先按同一版本的 `SHA256SUMS` 核对下载文件，再安装。升级时保留原安装目录和文件名。

| 设备 | 安装与用途 |
| --- | --- |
| Windows 10 / 11 x64 | 下载 `rcY-v0.2.0-windows-x64.exe`。先复制到固定目录，命名为 `remote-control.exe`，从这里启动后再设置开机自启或安装服务。控制管理员窗口、UAC 或登录界面需要在设置中安装后台服务。锁屏控制仅对「我的设备」开放 |
| [macOS 13+](docs/guides/macos.md)（测试版） | Apple 芯片选 `rcY-v0.2.0-macos-arm64.zip`，Intel 选 `macos-x64` 包。解压后把 `rcY-v0.2.0.app` 改名为 `Remote Control.app`，拖入「应用程序」再启动。作为被控端需授权录屏和辅助功能，登录后可在菜单栏常驻 |
| [Linux](apps/remote-control/src/linux/PACKAGING.md)（测试版） | 选 `amd64` 或 `arm64` 包，如 `rcY-v0.2.0-linux-amd64-desktop.deb`。`desktop` 支持 X11 和 Wayland，`desktop-legacy` 面向较旧的 X11 系统，`headless` 提供终端和文件传输 |
| [Android 10+](docs/guides/android.md) | arm64 设备安装 `rcY-v0.2.0-android-arm64.apk`。支持导播台、触控板、直触、外接键鼠、虚拟手柄和键位布局 |
| [iOS / iPadOS 16+](docs/guides/ios.md)（测试版） | 下载 `rcY-v0.2.0-ios-arm64-unsigned.ipa` 后自行签名安装。支持画中画、Apple Pencil 和 iPad 外接键鼠 |

1. 在被控电脑打开大厅。同一局域网内，在主控端找到电脑并点「控制」。跨网络可复制 `rc1…` 连接码，主控端粘贴或扫码。
2. 在被控端核对请求并同意。只给自己信任的设备开启免确认。手机和平板仅作主控。
3. 连接后用工具栏切屏、调画质或开启声音。Windows 被控支持虚拟屏、独立副窗和 Xbox 手柄。Windows 和 macOS 被控支持隐私屏。Windows 故障恢复时若锁屏失败，桌面可能重新显示。首次测试隐私屏时请在被控端留人确认。

网页端、Windows ARM64、麦克风回传、真 HDR、AV1 和 USB 设备转发暂不支持。

## rcY 扩展

| 想做什么 | 从哪里开始 |
| --- | --- |
| 两台电脑共用键鼠 | [键鼠共享 KVM](docs/RCY_MOD_GUIDE.md#鍵鼠共享-kvm) 需要 Windows / macOS 两端在物理局域网直连。按 `F12` 强制返回本机 |
| 用 VS Code 连接 Windows 上的 WSL | [配置 WSL SSH](docs/RCY_MOD_GUIDE.md#windows-主機和-wsl-ssh)，再运行 `remote-control wsl-ssh-config laptop` 生成 SSH 配置 |
| 发几个文件或浏览目录 | [拖放与浏览](docs/RCY_MOD_GUIDE.md#拖放與按需瀏覽)遇到重名时保留原文件。远端手动删除不进回收站 |
| 持续推送一个文件夹 | [单向同步](docs/RCY_MOD_GUIDE.md#單向資料夾同步)需接收端明确开启。**会替换目标端同路径文件**，源端删除不会同步 |
| 调整快捷键、剪贴板或记住屏幕 | 见[输入与显示设置](docs/RCY_MOD_GUIDE.md#桌面輸入剪貼簿與顯示)，只读连接不会请求还原显示设置 |

## 连接与部署

- **直连失败**时，先在桌面端运行 `remote-control doctor` 或打开「设置 → 网络诊断」。常驻节点默认用 `47820/UDP`，端口占用时可变。没有默认的免费流量中转。
- **跨网**可在 Windows 或 Android 的插件页设置 EasyTier，两端使用相同房间和密码。也可[部署 rc-relay](apps/rc-relay/README.md)，将 `rcr1…` 中转码粘贴到各端。家宽或树莓派见[家庭中转指南](docs/guides/home-relay.md)。这些方式不满足 KVM 的物理局域网要求。
- **管理多台 Windows 电脑**见[批量部署与远程运维](docs/guides/remote-deploy.md)，包含 `deploy.toml`、批量码、`set` 参数和撤权操作。克隆系统时排除 `device.key`。

## 用 AI 操作已配对的电脑

在 Windows 或 macOS 桌面端「插件 → AI 集成」安装 Claude Code 或 Codex 的远控 Skill。先核对目标设备和操作权限。远程命令默认以普通用户运行，Windows 被控端可通过 `remote-control set ai-admin off` 禁用管理员请求。

将 `laptop` 换成自己的设备名，逐条选择需要的命令。`shot` 需要 Windows 被控端。以下示例假设程序在 PATH 中，Windows 当前目录下的程序可写成 `.\remote-control.exe`。

```sh
remote-control devices
remote-control shell laptop
remote-control exec laptop "git status"
remote-control cp --exclude target ./src laptop:Desktop
remote-control windows laptop --filter 记事本
remote-control shot laptop
```

<details>
<summary>展开 Windows / macOS 桌面端常用命令</summary>

| 命令 | 作用 |
| --- | --- |
| `remote-control` | 打开大厅窗口 |
| `devices` | 列出设备及在线状态（支持 `--json`） |
| `view <设备>` | 直接打开指定设备的远程桌面会话窗口 |
| `code` | 生成一次性连接码 `rc1…`（`--json` 看详情）。主控加 `--batch` 生成批量装机码（`--ttl` / `--max-devices` / `--revoke`） |
| `shell <设备>` | 进入远程交互式终端（Windows 为 PowerShell，macOS 为 zsh，Linux 为登录 shell） |
| `exec <设备> "<命令>"` | 远程执行命令（支持 `--shell`、`--stdin`、`-f`、`--timeout`、`--detach`，`--admin` 仅限 Windows） |
| `cp <源> <目标>` | 传文件或文件夹（支持 `--exclude`、`--max-size`，远程侧写 `设备:路径`） |
| `windows <设备>` | 列出远程窗口（支持 `--filter`、`--wait`、`--json`） |
| `shot <设备> [输出路径]` | 远程截屏（仅 Windows 被控，默认 JPEG，支持 `--hwnd`、`--monitor`、`--region`、`--vdisplay`、`--format`） |
| `ui <子命令> <设备>` | 远程操控界面（仅 Windows 被控，`tree` / `invoke` / `set-value` / `click` / `type` / `key` / `scroll` / `focus`） |
| `vdisplay <子命令>` | 管理本机虚拟屏与驱动（仅 Windows，`status` / `install` / `uninstall` / `add` / `list` / `close`） |
| `deploy --config <文件>` | 按 `deploy.toml` 一键初始化配置并安装服务（仅 Windows） |
| `set <设置> <值> …` | 修改本机配置，见 [Windows 参数速查](docs/guides/remote-deploy.md#set-参数速查) |
| `install-service` / `uninstall-service` | 安装 / 卸载后台服务（仅 Windows，需管理员） |
| `service-status` | 查看后台服务状态（仅 Windows） |
| `doctor` | 网络诊断（IPv6 / 防火墙 / 中转） |
| `id` / `host` | 显示本机 设备 ID / 无窗口后台在线 |
| `kvm` / `rcy-config` | 配置 KVM、网络白名单及场景开关。`F12` 返回本机 |
| `wsl-ssh-config` / `wsl-proxy` / `wsl-tunnel` | 生成配置，通过 OpenSSH 或本机端口连接 Windows 上的 WSL |
| `sync <设备> <目录>` | 单向同步。`--watch` 持续监听，`--verify` 重新计算内容摘要并推送差异 |
| `update` | 命令行更新需要 Windows 更新签名公钥。本机更新请用「设置 → 软件更新」 |

</details>

## 用 AI 修改本仓库

可以直接在 [Issues 提需求](https://github.com/YChen0317/rcY/issues/new)。拿到编号后，告诉 Codex「调查 #编号」来定位原因，或「修复 #编号」来改代码并验证。

Codex 按 [AGENTS.md](AGENTS.md) 协作。用其他助手时可以附上这份文件。代码入口、调试构建、协议兼容和真机验收见[开发指南](docs/DEVELOPMENT.md)。

说清在哪台设备上做什么、期望看到什么，以及哪些行为要保持不变。可以直接这样提需求。

> 我用 Windows 键鼠控制 Mac。切回本机后偶尔卡住 Shift。请修复并补回归测试，保留 F12 强制返回和原来的快捷键映射。告诉我怎么在两台电脑上复测。

> 给 Android 全屏工具栏加一个显示当前分辨率的开关，默认关闭，重连后保留选择。沿用现有中英文设置，不改桌面端协议。请用调试构建验证。

## 更新与许可

- 在「设置 → 软件更新」查看 [rcY Releases](https://github.com/YChen0317/rcY/releases) 的适用版本和更新说明。默认 Stable 只接收正式版，Pre-release 同时接收正式版和预发布版，切回 Stable 不降级。启动和切换通道时自动检查，也可以手动检查、立即更新或稍后提醒。
- 自动更新默认关闭。开启后，下载并校验匹配的安装包，等会话和文件传输结束再安装。按系统提示授权，Linux 通过系统软件安装器更新，iOS 需导出 IPA 重新签名侧载。Windows 程序未做 Authenticode 签名，macOS 包采用临时签名且未经公证。
- 手动下载时，从相应版本的 `SHA256SUMS` 核对文件摘要。换版前先停止同步、退出程序并停止相关后台服务，保留原安装包及对应配置备份。回退时恢复匹配的程序和配置，另行还原已被覆盖的文件。详见[升级与回退](docs/RCY_MOD_GUIDE.md#升級與回退)。
- Android 发布包为 `com.rc.android`。应用内更新要求同签名且版本码更高。`0.1.2` 的版本码为 `100500299`，高于 `0.1.1` 的 `100500199` 和 `1.4.0-rc.2` 的 `100400002`。不同证书的同名应用无法直接覆盖，卸载会清除应用数据。并行测试可用 `com.rc.android.debug`。
- EasyTier 是可选的外部插件。Windows 和 Android 继续使用[上游插件仓库](https://github.com/Peteroooooooo/rc-easytier-plugin)及其 CNB 镜像。这两个来源仅用于插件。
- rcY 派生自 [Remote Control](https://github.com/Peteroooooooo/remote-control)，遵循 [AGPL-3.0](LICENSE) 许可。对应源码见 [rcY 版本标签](https://github.com/YChen0317/rcY/tags)。
- 发现安全漏洞请按[安全政策](SECURITY.md)私下报告。
