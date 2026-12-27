# 批量部署与远程运维

用一份配置或批量码将多台 **Windows 被控电脑** 加入主控列表。授权单向生效，被控端不能反控主控端。请妥善保管导出的配置、批量码和中转码，仅用于获授权管理的设备。

> [!IMPORTANT]
> Windows 远程更新需配置更新签名公钥。当前可在两端分别打开「设置 → 软件更新」，或从 [rcY Releases](https://github.com/YChen0317/rcY/releases) 下载。操作前确保仍有其他方式登录目标电脑。

先用同一版本的 `SHA256SUMS` 核对下载的便携版（例如 `rcY-v0.2.0-windows-x64.exe`）。在目标电脑上复制到固定目录，命名为 `remote-control.exe`，从这里安装服务或启用开机自启。服务会记录启动路径，升级时请在原路径替换程序，保留已有的自定义文件名。

下面假定 `remote-control.exe` 在 PATH 中。如果直接在程序目录打开 PowerShell，请使用 `.\remote-control.exe`。

## 一、开启运维界面（默认隐藏）

在主控端运行 `remote-control.exe set fleet on` 显示批量部署面板和右键「远程配置」。要隐藏时再执行 `remote-control.exe set fleet off`。界面隐藏后仍可用命令行。

![远程运维与批量部署设置面板](images/fleet-deploy-settings.png)

---

## 二、批量部署新电脑

### 方式 1：导出 `deploy.toml`（发给他人双击安装）

1. 主控端打开 **设置 → 远程运维与批量部署**，按需勾选 **仅被控模式** 和 **安装后台服务**，点 **导出 `deploy.toml`**（保存在 `%LOCALAPPDATA%\remote-control\deploy-export\deploy.toml`，自动填入批量码与当前中转）。
2. 将 `remote-control.exe` 与 `deploy.toml` 放进同一文件夹发给目标电脑，双击 `remote-control.exe` 即可自动完成配置、安装服务并上线入组。
3. 生效后原 `deploy.toml` 会自动删除，同目录仅保留不含任何凭据的 `deploy.toml.applied` 完成回执（可直接删掉）。

### 方式 2：复制 PowerShell 一键命令

在主控端点击 **复制 PowerShell 命令**，到目标电脑的管理员 PowerShell（程序所在目录）粘贴执行。命令通过临时文件完成配置并在结束后自动清理，不留残留文件。

### 方式 3：命令行 / 脚本部署

**主控端**按需选择一条命令。第三条会作废未使用的批量码。

```text
remote-control.exe code --batch                               # 默认 24 小时、50 台
remote-control.exe code --batch --ttl 48 --max-devices 100    # 自定义有效期与上限
remote-control.exe code --batch --revoke                      # 随时作废（不影响已入组设备）
```

**被控端**在管理员 PowerShell 中配置并安装服务。把 `rcr1…` 和 `rcb1…` 分别换成中转码和主控批量码。纯局域网可省去 `relay "rcr1…"`。

```powershell
remote-control.exe set relay "rcr1…" public off host-only on allow "rcb1…"
remote-control.exe install-service
```

> 通过中转跨网部署时请带上中转码 `rcr1…`。使用 Ghost / Sysprep 克隆系统母盘时**不要打包 `%APPDATA%\remote-control\device.key`**，避免克隆机设备 ID 冲突。

---

## 三、日常远程运维

### 远程改配置与统一换中转

- **统一换中转**：主控端 **设置 → 自建中转** 配好新中转，点 **同步到全部在线设备**。
- **改单台配置**：设备卡片右键 → **远程配置**，可开关公网辅助、局域网发现、开机上线、锁屏控制、插电防休眠、仅被控模式，或同步本机中转。

### 更换或增删主控电脑

给已装好的被控电脑新增主控（如换新电脑、加同事协作），或移除旧主控时，在被控端本地或远程终端执行以下命令（即时生效，无需重启服务）：

```text
# 新增主控（推荐用新主控生成的批量码 rcb1…，被控机会主动报到，自动出现在对方列表，同网跨网通用）
remote-control.exe set allow <新主控的批量码 rcb1…>

# 移除旧主控并立即断开连接（可在旧主控端用 remote-control id 查看其设备 ID）
remote-control.exe set revoke <旧主控设备ID>
```

> **批量码和设备 ID 怎么选？** 批量码 `rcb1…` 包含主控身份、入组凭证和连接信息，被控端可主动报到。`set allow <设备ID>` 只在本机添加免确认授权，不通知主控端。主控已经能发现该电脑时才适合直接填设备 ID。

### 安装位置与权限

程序放在 `C:\Program Files` 等受保护目录时，远程操作 UAC 弹窗需要先安装后台服务。

## 四、参考与速查

### 连接相关的 4 种标识

| 名称 | 格式 | 用途 | 有效期与限制 |
| --- | --- | --- | --- |
| **中转码** | `rcr1…` | 加入自建中转 | 长期有效，所有设备共用 |
| **连接码** | `rc1…` | 临时连接单台电脑（`remote-control code`） | 1 小时，单次有效 |
| **批量码** | `rcb1…` | 主控端批量装机自动入组（`code --batch`） | 默认 24 小时 / 50 台，可随时作废 |
| **设备 ID** | 64 个十六进制字符 | 由设备密钥确定，用于 `revoke` 或命令行指定目标 | 更换密钥后改变 |

### `deploy.toml` 配置示例

```toml
# 显示名称，留空默认用计算机名
name = "Lab-PC-01"

# 推荐填批量码（rcb1…），上线后自动入组；设备 ID 仅开启本机免确认（仅同局域网自动发现或主控已有该设备记录时可用）
allow = [
  "rcb1..."
]

# 自建中转（跨网部署时保留）
relays = [
  "rcr1..."
]
relay_primary = true

# 开关项（省略按默认）
public_relays = false
lan_visible = true
boot_online = true
lock_control = true
stay_awake = true
host_only = true
ai_admin = true

# 部署动作
install_service = true
open_lobby = false
```

### set 参数速查

在被控端使用 `remote-control.exe set <设置> <值>`，同一条命令可设置多项。

| 设置 | 值 | 说明 |
| --- | --- | --- |
| `relay` | `rcr1…` | 加入自建中转（可重复填写多个，自动择优） |
| `allow` | `rcb1…` / `rc1…` / 设备 ID | 使用批量码主动入组，设备 ID 仅开启本机免确认 |
| `revoke` | 设备 ID 或 `rc1…` | 撤销该主控权限并立即断开连接 |
| `public` / `lan` | `on` / `off` | 公网辅助连接 / 局域网发现 |
| `name` | 名称（`""` 用计算机名） | 设备名称 |
| `language` | `auto` / `zh` / `en` | 界面语言 |
| `boot` / `lock` / `awake` | `on` / `off` | 开机自启 / 锁屏控制 / 插电防休眠（需后台服务） |
| `host-only` | `on` / `off` | 仅被控模式（隐藏主控入口） |
| `fleet` | `on` / `off` | 显示 / 隐藏设置页「远程运维与批量部署」及右键「远程配置」 |
| `ai-admin` | `on` / `off` | 允许 AI 或 CLI 使用 `--admin` 请求提权，默认开启，需要后台服务 |

### 运维命令速查

以下是独立命令的语法速查。尖括号标记需要替换的值，方括号标记可选参数。安装和卸载请按需选择。

```text
# 身份与连接码
remote-control.exe id
remote-control.exe code [--json]
remote-control.exe code --batch [--ttl 24] [--max-devices 50] [--json]
remote-control.exe code --batch --revoke

# 部署与配置
remote-control.exe deploy --config .\deploy.toml [--no-service]
remote-control.exe set relay rcr1… public off host-only on allow <rcb1…>
remote-control.exe set revoke <旧主控ID>
remote-control.exe set fleet on

# 后台服务
remote-control.exe service-status
remote-control.exe install-service
remote-control.exe uninstall-service

# 远程管理（脚本批量调用）
remote-control.exe ctl admin-get-config <目标设备ID>
remote-control.exe ctl admin-set-config <目标设备ID> "host_only=1\nstay_awake=0"
```

### 常见问题

| 问题 | 原因 | 处理方式 |
| :--- | :--- | :--- |
| 部署后主控列表没出现该电脑 | 批量码过期/满额/已作废，或跨网漏填 `rcr1…` 中转码 | 主控重新生成批量码，并确认配置含自建中转码 |
| 远程改配置提示「无权限」 | 对方未将本机设为「我的设备」 | 在对方设为「我的设备」，或重新用 `deploy.toml` / `set allow` 授权 |
| 克隆后的电脑互相顶下线 | 系统母盘打包了 `device.key` | 保留原机密钥。在克隆机上停止服务，备份并移出被复制的密钥，重启服务后重新配对 |
| 在线但无版本号、远程管理超时 | 可能存在版本差异 | 核对两端版本并手动更新 |
| 本机隔离测试不想影响现有服务 | 默认共用 `%APPDATA%\remote-control\device.key` | 加 `--key C:\Temp\test\device.key`（部署加 `--no-service`，大厅加 `--own-node`） |
