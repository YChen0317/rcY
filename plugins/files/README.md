# rcY · 远程文件与同步

在设备菜单选择「浏览远端目录」。左栏显示本机，初始位置是设置中的接收目录。右栏显示远端。先在接收侧打开目标文件夹，再勾选另一侧的文件或文件夹，点对应的「发送」箭头。也可以把本机文件拖到右栏，或从右栏「…」选择上传、重命名和删除。

文件窗口跟随大厅的深浅色和氛围配色。切换主题会保留两侧的勾选和正在传输的任务。

每个选中项独立排队。传输列表显示进度和实际保存路径，同名项自动编号。最小化文件窗口后，队列继续传输。暂停队列会让当前项先传完，继续后按顺序传送剩余项。清除已结束的记录会保留文件。单向同步使用独立的规则，可能覆盖同名文件。

## 开发

此仓库维护 `rcy-files-plugin` 的独立逻辑和桌面适配代码。`src/lib.rs` 可用稳定版 Rust 独立测试。`host/` 通过 rcY 的模块路径使用宿主提供的配对、权限、平台和界面接口，需在兼容的 rcY 工作区联编。双栏窗口使用宿主提供的 chrono（clock）显示本地时间。变更这些接口时，请同步更新宿主和集成测试。

在本仓库执行 `cargo test`。提交修改后，从相邻的 rcY 仓库导入指定提交，并在 Windows 或 macOS 运行集成测试。

```sh
python3 tools/plugins.py update files ../rcy-files-plugin HEAD
cargo test --locked -p remote-control --bin remote-control -- files::sync files::browser lobby::browser_bridge lobby::ui::browser lobby::ui::rcy_panel
```

插件版本由本仓库的 Cargo.toml 决定。请在发布时同步更新版本号，并在宿主中重新生成 Cargo.lock。

代码源自 [YChen0317/rcY](https://github.com/YChen0317/rcY) 及 [Peteroooooooo/remote-control](https://github.com/Peteroooooooo/remote-control)。按 [AGPL-3.0-only](LICENSE) 分发。
