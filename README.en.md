<div align="center">
  <img src="apps/remote-control/assets/icon.svg" width="84" alt="Remote Control" />
  <h1>rcY · Remote Control</h1>
  <p><a href="README.md">简体中文</a> · <strong>English</strong></p>
  <p>
    <img src="https://img.shields.io/badge/Platform-Windows%2010%2F11%20%7C%20macOS%2013%2B%20(Beta)%20%7C%20Linux%20(Beta)%20%7C%20Android%2010%2B%20%7C%20iOS%2016%2B%20(Beta)-475569?style=flat-square" alt="Platform" />
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-64748b?style=flat-square" alt="License" /></a>
  </p>
  <p><strong>Remote desktop, terminal and file transfer without an account</strong></p>
  <p>Rust &amp; iroh · Up to 4K / 144 fps / 4:4:4 · KVM · WSL SSH · One-way folder sync</p>
  <p>
    <a href="https://github.com/YChen0317/rcY/releases"><strong>rcY Releases</strong></a> ·
    <a href="docs/RCY_MOD_GUIDE.md">Feature guide</a> ·
    <a href="#use-an-ai-assistant-to-change-rcy">AI coding</a> ·
    <a href="docs/DEVELOPMENT.md">Development</a>
  </p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/lobby-devices-en.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/images/lobby-devices-en-light.png" />
    <img src="docs/images/lobby-devices-en.png" width="800" alt="Remote Control Lobby" />
  </picture>
</div>

**rcY 0.1.2** targets Windows x64 hosts with Windows x64, macOS ARM64 and Android ARM64 controllers. Download the matching package from [rcY Releases](https://github.com/YChen0317/rcY/releases). Check the assets listed for that version. Upstream builds lack the rcY extensions.

On Windows and Mac, open **Plugins** for [KVM, Remote SSH and Remote Files & Sync](plugins/README.md). Upgrade both ends together to keep SSH sessions independent of desktop drag and drop. Android can remember virtual displays and scaling. See the [rcY guide](docs/RCY_MOD_GUIDE.md) and [release checklist](docs/RELEASE_CHECKLIST.md), both in Chinese.

> [!IMPORTANT]
> **Before upgrading**, back up settings, indexes and destination files. One-way sync overwrites matching paths and leaves deletions local. Legacy watches stay paused even with `enabled: true`. Review the destination and choose **Start watching** to resume them on startup. Cross-version connections can fail, so check any self-hosted relay too.

## Quick start

**Windows 10 / 11 x64** releases offer an installer ending in `-windows-x64-setup.exe`. Run it as an administrator and launch rcY from Start. Run a newer installer to upgrade in place. The Windows row below describes the portable build. Both builds let you enable the background service separately in Settings.

Check the [changelog](CHANGELOG.md) and the assets for your version. For other targets, see the [build guide in Chinese](docs/DEVELOPMENT.md).

Starting with the next release, filenames will include the full version and any suffix such as `-rc.1`. The examples below use `v0.2.0`. Existing releases such as `v0.1.2` keep their original filenames. Verify each download against the same release’s `SHA256SUMS` before installing. When upgrading, keep the installed path and filename.

| Device | Installation and use |
| --- | --- |
| Windows 10 / 11 x64 | Download `rcY-v0.2.0-windows-x64.exe`. Before enabling startup or installing the service, copy it to a permanent folder as `remote-control.exe` and run it there. Install the background service from Settings to interact with elevated windows, UAC prompts or the sign-in screen. Lock-screen control requires a device in My Devices |
| [macOS 13+](docs/guides/macos.md) (beta, guide in Chinese) | Choose `rcY-v0.2.0-macos-arm64.zip` for Apple silicon or the `macos-x64` ZIP for Intel. Extract `rcY-v0.2.0.app`, rename it to `Remote Control.app` and move it to Applications before launching. Grant Screen Recording and Accessibility on the host. Enable login startup for menu bar access |
| [Linux](apps/remote-control/src/linux/PACKAGING.md) (beta) | Choose an `amd64` or `arm64` package, such as `rcY-v0.2.0-linux-amd64-desktop.deb`. Use `desktop` for X11 and Wayland, `desktop-legacy` for older X11 systems, or `headless` for terminal and file transfer |
| [Android 10+](docs/guides/android.en.md) | Install `rcY-v0.2.0-android-arm64.apk` on an arm64 device. Use the window hub, trackpad, direct touch, hardware keyboard and mouse, virtual gamepad or custom key layouts |
| [iOS / iPadOS 16+](docs/guides/ios.en.md) (beta) | Sign and sideload `rcY-v0.2.0-ios-arm64-unsigned.ipa`. Supports Picture in Picture, Apple Pencil and external keyboards and mice on iPad |

1. Open the lobby on the host. On the same LAN, select the computer on the controller. Across networks, paste or scan the host's `rc1…` connection code.
2. Review the request on the host. Enable automatic approval only for trusted devices. Phones and tablets act as controllers only.
3. Use the toolbar to switch displays, change quality or enable audio. Windows hosts support virtual displays, independent windows and Xbox controllers. Windows and macOS hosts support privacy mode. If Windows fails to lock during recovery, it may expose the desktop. Test privacy mode with someone at the host.

Web clients, Windows ARM64, microphone forwarding, HDR, AV1 and USB redirection are currently unsupported.

## rcY features

The links below open the detailed Chinese guide.

| Task | Start here |
| --- | --- |
| Share a keyboard and mouse | [KVM](docs/RCY_MOD_GUIDE.md#鍵鼠共享-kvm) needs a direct physical LAN connection between Windows or macOS computers. Press `F12` to regain local control |
| Reach WSL from VS Code | [Set up WSL SSH](docs/RCY_MOD_GUIDE.md#windows-主機和-wsl-ssh) on Windows, then run `remote-control wsl-ssh-config laptop` to generate an SSH entry |
| Transfer a few files or browse folders | [Drag and drop and remote browsing](docs/RCY_MOD_GUIDE.md#拖放與按需瀏覽) preserve existing files on name collisions. Remote deletions bypass the recycle bin |
| Push folder changes | Enable [one-way sync](docs/RCY_MOD_GUIDE.md#單向資料夾同步) on the receiver. **Matching destination files are replaced.** Source deletions do not propagate |
| Adjust shortcuts, clipboard or display preferences | See [input and display settings](docs/RCY_MOD_GUIDE.md#桌面輸入剪貼簿與顯示). Read-only sessions skip display restoration |

## Networking and deployment

- **Connection failure**. Run `remote-control doctor` on a desktop or open network diagnostics in Settings. The persistent node prefers UDP port 47820 and can fall back to another port. There is no default free traffic relay.
- **Across networks**. On Windows or Android, configure the EasyTier plugin with the same room and password. Alternatively, [deploy rc-relay](apps/rc-relay/README.en.md) and paste the `rcr1…` relay code on each device. See the [home relay guide](docs/guides/home-relay.en.md) for residential connections and Raspberry Pi. KVM still requires a physical LAN.
- **Windows fleets**. See [batch deployment and remote administration in Chinese](docs/guides/remote-deploy.md) for `deploy.toml`, enrollment codes, settings and revocation. Exclude `device.key` from cloned images.

## Use an AI assistant on a paired computer

Open **Plugins → AI Integration** on Windows or macOS and install the remote-control Skill for Claude Code or Codex. Confirm the target and its permissions. Commands run as a regular user by default. On Windows hosts, `remote-control set ai-admin off` disables elevation requests.

Choose one command at a time and replace `laptop` with a paired device name. `shot` requires a Windows host. These examples assume the program is on PATH. In PowerShell use `.\remote-control.exe` for an executable in the current directory.

```sh
remote-control devices
remote-control shell laptop
remote-control exec laptop "git status"
remote-control cp --exclude target ./src laptop:Desktop
remote-control windows laptop --filter Notepad
remote-control shot laptop
```

<details>
<summary>Windows and macOS desktop command reference</summary>

| Command | What it does |
|---|---|
| `remote-control` | Open the lobby window |
| `devices` | List devices and online status (`--json`) |
| `view <device>` | Open a remote desktop session window directly |
| `code` | Print a one-time connection code `rc1…` (`--json`). Add `--batch` on a controller to issue a reusable batch enrollment code (`--ttl` / `--max-devices` / `--revoke`) |
| `shell <device>` | Interactive remote shell (PowerShell on Windows, zsh on macOS, login shell on Linux) |
| `exec <device> "<command>"` | Run a remote command (`--shell`, `--stdin`, `-f`, `--timeout`, `--detach`). Windows hosts also accept `--admin` |
| `cp <from> <to>` | Copy files/folders (`--exclude`, `--max-size`, `device:path` for remote side) |
| `windows <device>` | List remote windows (`--filter`, `--wait`, `--json`) |
| `shot <device> [out]` | Capture remote screen (Windows host only, JPEG by default, `--hwnd`, `--monitor`, `--region`, `--vdisplay`, `--format`) |
| `ui <action> <device>` | Drive remote GUI (Windows host only, `tree` / `invoke` / `set-value` / `click` / `type` / `key` / `scroll` / `focus`) |
| `vdisplay <action>` | Manage local virtual displays and driver (Windows only, `status` / `install` / `uninstall` / `add` / `list` / `close`) |
| `deploy --config <file>` | Provision settings and install the service from `deploy.toml` (Windows only) |
| `set <setting> <value> …` | Change local settings. See the Windows options below |
| `install-service` / `uninstall-service` | Install / remove background service (Windows only, admin) |
| `service-status` | Show background service status (Windows only) |
| `doctor` | Diagnose IPv6, firewall, TUN, and relays |
| `id` / `host` | Print device ID / stay online headless |
| `kvm` / `rcy-config` | Configure KVM, allowed networks and session settings. Press `F12` to return locally |
| `wsl-ssh-config` / `wsl-proxy` / `wsl-tunnel` | Generate settings and reach WSL on a Windows host through OpenSSH or a local port |
| `sync <device> <folder>` | Push changes one way. `--watch` monitors changes and `--verify` recomputes hashes before sending differences |
| `update` | CLI updates require the Windows update signing key. Use Settings → Software Update for local updates |

</details>

<details>
<summary>Windows <code>set</code> options</summary>

| Setting | Value | In the window / Notes |
|---|---|---|
| `relay` | relay code `rcr1…` | Private Relays (repeatable, auto-selects best route) |
| `allow` | `rcb1…` / `rc1…` / 64-char device ID | Use `rcb1…` for enrollment. A device ID only enables local auto-accept |
| `revoke` | device ID or `rc1…` code | Revoke controller authorization and disconnect active sessions |
| `public` / `lan` | `on` / `off` | Public Relay Assist / LAN Discovery |
| `name` | name (`""` for computer name) | Device Name |
| `language` | `auto` / `zh` / `en` | Language |
| `boot` / `lock` / `awake` | `on` / `off` | Auto-start / Lock-screen / Keep awake (service) |
| `host-only` | `on` / `off` | Host Only (hides controller UI) |
| `fleet` | `on` / `off` | Show / hide Fleet & remote-config UI in Settings |
| `ai-admin` | `on` / `off` | Allow CLI elevation in service mode (on by default) |

</details>

## Use an AI assistant to change rcY

[Open an Issue](https://github.com/YChen0317/rcY/issues/new) to describe a bug or feature. Then tell Codex to “investigate #N” for a diagnosis or “fix #N” to make and test a change. Replace `N` with the issue number.

Codex follows [AGENTS.md](AGENTS.md). For other assistants, attach that file. The [development guide in Chinese](docs/DEVELOPMENT.md) maps features to code, build commands, compatibility rules and device checks.

Describe the devices involved, the action, the expected result and any behavior to preserve. For example, try one of these requests.

> I control a Mac from a Windows PC. Shift sometimes stays down when I switch back. Fix it and add a regression test. Keep F12 as the return shortcut and existing shortcut mapping. Tell me how to verify on both machines.

> Add an optional resolution indicator to the Android fullscreen toolbar. Default it to off and remember the choice across reconnects. Use the existing Chinese and English settings, keep the desktop protocol unchanged and verify with a debug build.

## Updating and license

- Open **Settings → Software Update** to check [rcY Releases](https://github.com/YChen0317/rcY/releases) and read release notes. Stable (default) offers final versions. Pre-release includes both channels. Switching back never downgrades rcY. Checks run at launch, on channel changes and on request. Update now or set a reminder.
- Automatic updates are off by default. When enabled, rcY downloads and verifies a compatible package, then waits for sessions and transfers to finish. Approve installation when prompted. Linux uses the system package installer. On iOS, export the IPA, sign it and sideload it. Windows builds have no Authenticode signature. macOS bundles use ad hoc signing and are not notarized.
- For manual installs, verify the download against `SHA256SUMS`. Before switching builds, stop sync, exit the app and stop any related background services. Keep the old build and a matching configuration backup. To roll back, restore both and recover overwritten files separately. See [Upgrade and rollback (Chinese)](docs/RCY_MOD_GUIDE.md#升級與回退).
- The Android release uses `com.rc.android`. In-app updates require the same certificate and a higher version code. The version code for `0.1.2` is `100500299`, higher than `100500199` for `0.1.1` and `100400002` for `1.4.0-rc.2`. A package signed by a different key cannot replace the installed app. Uninstalling clears app data. Use `com.rc.android.debug` for side-by-side testing.
- EasyTier is an optional external plugin. Windows and Android still use the [upstream plugin](https://github.com/Peteroooooooo/rc-easytier-plugin) and its CNB mirror. These sources distribute only the plugin.
- rcY is a fork of [Remote Control](https://github.com/Peteroooooooo/remote-control) under [AGPL-3.0](LICENSE). Find the corresponding source under [rcY tags](https://github.com/YChen0317/rcY/tags).
- Report vulnerabilities privately following the [security policy](SECURITY.md).
