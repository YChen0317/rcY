# AGENTS.md

这是个人长期维护的项目。默认用中文沟通，代码和文档沿用仓库现有风格。优先交付能实际使用、方便继续维护的成果。以下是长期偏好，具体任务以用户当次要求为准。

## 自主推进

理解用户想解决的问题，结合现有代码补齐合理细节。技术选型、工具、开发顺序和验证方式由你判断。目标明确就直接做，遇到障碍主动排查并尝试替代方案。只有关键信息缺失、方案会显著改变用户体验或需要额外授权时才提问。已经明确授权的事无需重复确认。

小改动直接处理。复杂任务按需要拆分，计划写到足够指导执行即可。优先复用已有实现，避免无关重构、额外依赖和只为走流程而创建的文档。用户只要求分析或提工单时，完成对应工作就停下。

## 开发与协作

根据任务决定是否并行，不设固定人数。独立模块可以分头开发，疑难问题可以从不同角度调查。多个会话同时写代码时，用 Worktree 或其他隔离环境分开工作，提前协调共享接口和容易冲突的文件。合并后验证模块能否一起工作。

接手已有任务时，先弄清当前分支、未提交的改动和最新进展，尽量接着做。要换对话时，留下足以继续工作的简短记录，指出改动在哪里、验证过什么、还有什么没解决。没有实际启动的任务不要标成进行中。

## 修复与验证

修 Bug 时尽量复现，依据证据定位原因。反复失败就重新检查假设和运行环境，避免在未经证实的补丁上继续叠加。不要通过忽略异常、关闭功能或削弱测试来掩盖问题。

验证范围跟着风险走。改界面就检查实际操作，改公共接口就关注受影响的调用方，改性能就比较相同条件下的结果。值得长期防范的 Bug 补上回归测试。缺少真机或依赖时，先完成能做的验证，再说明剩余风险和最短复测方法。

## GitHub 与发布

在用户授权范围内，自主决定是否需要 Issue、分支、PR 或文档更新。提交要便于理解和回退。处理已有工单时复用相关记录，修复合入并验收后确认工单已关闭，保留讨论历史。仍待用户实测的工单保持开放。

远程写入前核对仓库归属，默认只写自己的仓库。同步上游时保留本地定制、许可证和署名，按需要合并整批更新或挑选提交。不要把个人改动误发给原作者。

保护用户数据、密钥和未提交的工作。公开发布、付费、扩大权限及不可逆操作需要明确授权。只要测试包时不要发版。正式发布时确保源码版本、已验收的安装包和发布附件一致，并保留恢复路径。

汇报时先说结果，附必要的链接、验证证据和未完成项。明确区分本地完成、已推送、已合并和已发布。简单任务简短回复。




[按功能找代码](#9-rcy-项目速查) · [开发与测试](docs/DEVELOPMENT.md) · [发布验收](docs/RELEASE_CHECKLIST.md)



## rcY 项目速查

收到一句话需求时，先确定平台、主控端和被控端、触发动作与预期结果。能从代码确认的细节直接处理。先看目标平台的 `cfg`、Cargo features 和相邻测试，按用户描述的操作复测。

rcY 桌面端可主控或被控，Android 和 iOS 仅主控。桌面端给 Claude Code / Codex 安装的远控 Skill 由 [term/skill.rs](apps/remote-control/src/term/skill.rs) 生成。

以 `apps/`、`crates/`、`plugins/` 开头的路径相对仓库根目录，其余桌面路径相对 [apps/remote-control/src/](apps/remote-control/src/)。更多入口见[开发指南](docs/DEVELOPMENT.md)，功能和配置见 [rcY 使用指南](docs/RCY_MOD_GUIDE.md)。

| 用户提到 | 从这里读起 |
| --- | --- |
| 大厅、托盘、设置不生效 | `lobby/ui/`、`lobby/backend.rs`、`rcy.rs`、`rcy/manager.rs`、`rcy/scenes.rs`、`node/request.rs` |
| 配对、免确认、锁屏、撤权 | `crates/rc-ident/`、`crates/rc-node/src/policy.rs`、`node/hosting.rs`、`sessions.rs` |
| 黑屏、延迟、切屏、缩放 | `host.rs`、`view/`、`crates/rc-viewer/src/`、`crates/rc-stream/`、`privacy/`、`vdisplay/` |
| 键鼠穿屏、快捷键、输入法 | `plugins/kvm/host/`、`window/input.rs`、`mac/viewer.rs`、`keys.rs`、`inject.rs` |
| 终端、WSL SSH、CLI | `main.rs`、`term/protocol.rs`、`term/client.rs`、`term/host.rs`、`plugins/ssh/host/wsl.rs` |
| 拖放、同步、剪贴板 | `plugins/files/host/browser.rs`、`plugins/files/host/sync*.rs`、`clipsync.rs`、`clipfiles.rs` |
| 手机、平板 | `apps/rc-android/`、[iOS 开发说明](apps/rc-ios/README.md)、共享引擎 `crates/rc-mobile/` |
| 直连、中转、网络诊断 | `crates/rc-net/`、`crates/rc-node/src/doctor/`、`apps/rc-relay/` |

### 容易引入回归的地方

* `plugins/kvm/`、`plugins/ssh/`、`plugins/files/` 是锁定版本的源码快照。修改插件时先在对应的[源仓库](plugins/README.md)开发和测试，再用 `python3 tools/plugins.py update` 导入提交，核对快照及锁文件。
* [依赖测试](crates/rc-proto/tests/crate_dag.rs)限制跨 crate 依赖。`rc-node` 与 `rc-viewer` 互不依赖，iOS 和 Android 各自桥接 `rc-mobile`。纯协议层不引入网络运行时或音频编解码器。
* 扩展通道保留已有编号，逐条做准入检查，匹配完整 `READY` 后再发数据。测试拒绝、断开、撤权和旧端降级。后台任务不能借用桌面控制权。
* 拖放遇到重名时保留原文件。单向同步可以替换同路径文件，源端删除不传到接收端。用临时目录、独立测试密钥和样本验证，避免影响个人目录、生产设备或活动服务。日志和提交中不放密钥、配对码或签名材料。
* [Cargo.toml](Cargo.toml) 引用了本地补丁。改 `vendor/` 前查对应的 `PATCHES.md` 和构建引用，保留第三方许可。构建产物、签名、发版和上游合并按明确需求处理。

### 最小验证

从仓库根目录按改动选择。日常用 debug 和 `--locked`。完整平台条件及回归场景见[构建与测试](docs/DEVELOPMENT.md#构建与测试)。

    python3 tools/plugins.py check
    cargo test --locked -p rcy-kvm-plugin -p rcy-ssh-plugin -p rcy-files-plugin
    cargo test --locked -p rc-ident -p rc-proto -p rc-stream
    cargo test --locked -p rc-mobile -p rc-viewer --lib
    cargo test --locked -p remote-control --no-default-features  # Linux 无头版
    cargo check --locked -p remote-control --tests              # 目标桌面平台
    python3 -I apps/rc-ios/scripts/check-bridge.py               # iOS 接口
    git diff --check

无头版没有桌面界面。修改 Windows 或 macOS 的 KVM、同步、隐私屏时，如无法在对应系统验证，请标明缺口。纯文档修改检查相对链接、图片、锚点和示例，核对 `git status` 中的新文件。
