# noq-proto 1.4.0 的改动

来源为 [crates.io 的 1.4.0 发布包](https://crates.io/crates/noq-proto/1.4.0)，对应 [noq-v1.4.0](https://github.com/n0-computer/noq/tree/34f75c49f93de5e2ff943483cabc5b6d0c5df918/noq-proto)。发布包 SHA-256 为 `c01a35be3ed37558c8db69554419f24eff8a63599b54f711bbe3863ec727c47d`。保留 [MIT](LICENSE-MIT) 和 [Apache-2.0](LICENSE-APACHE) 许可、原署名及独立测试用的 Cargo.lock，省略 .cargo_vcs_info.json。工作区根 Cargo.toml 的 `[patch.crates-io]` 让 noq、iroh、rc-net 和桌面端使用同一份实现。

[rcY #40](https://github.com/YChen0317/rcY/issues/40) 涉及的三处逻辑在上游 1.7.0 仍存在。升级时先对照下表和回归用例，逐项移除上游已修复的部分。

| 文件 | 本地改动与原因 |
|---|---|
| `src/connection/mod.rs`、`src/connection/spaces.rs` | 发送判断与组包共用 ACK 路径筛选。已验证且有可用 CID 的路径自行确认，Backup 也能独立发 ACK。未验证、已弃用或缺 CID 的路径仍可由数据路径代发。保留握手及连接关闭时的处理。参考 [#799](https://github.com/n0-computer/noq/issues/799)、[#801](https://github.com/n0-computer/noq/pull/801)。 |
| `src/tests/multipath.rs`、`src/tests/util.rs` | 测试路由可按目的地址设延迟。在 60 ms 中转和 2 ms 直连上，每 500 ms 探活，覆盖双方一致选直连、两路都可用、两端首选不同三种情况，断言逐路 PATH_ACK 和直连 RTT 峰值。 |
| `src/congestion/bbr3/mod.rs` | 用首个非零 ACK 往返时间校准启动速率。结束上一轮应用受限状态后，独立判断是否进入下一轮。回归覆盖零时长样本和三分钟心跳后恢复发送。见 [#800](https://github.com/n0-computer/noq/issues/800)、[#852](https://github.com/n0-computer/noq/issues/852)、[#873](https://github.com/n0-computer/noq/issues/873)、[#936](https://github.com/n0-computer/noq/pull/936)。 |
| `src/connection/pacing.rs` | 显式速率与窗口模式都只在上次被限速、32 ms 内再次轮询时允许补发，最多 256 个 MTU。后续轮询不延长补偿，速率参数变化时裁剪余额。正常突发目标仍为 2 ms。测试覆盖 15.625 ms 定时器、空闲和降速。见 [#882](https://github.com/n0-computer/noq/issues/882)、[#939](https://github.com/n0-computer/noq/issues/939)。 |
| `src/connection/ack_frequency.rs`、`src/connection/mod.rs`、`src/connection/spaces.rs` | 记录已发送和已接受的 `ACK_FREQUENCY` 参数。发帧时通知全部已有路径的拥塞控制器，新建多路径时继承阈值、重排阈值与拥塞参数；`poll_transmit` 改用 `|=` 保留丢包重传标记。回归覆盖后建路径立即确认及丢包重传。 |
| `src/connection/paths.rs`、`src/connection/stats.rs`、`src/connection/mod.rs`、`src/tests/mod.rs` | [#41](https://github.com/YChen0317/rcY/issues/41) 在 `PathStats.min_rtt` 提供 ACK 实测的最小 RTT，首次采样前为 `None`。握手测试覆盖 2 ms 局域网和恰好等于初始估计的 150 ms 路径。 |
| `src/congestion.rs`、`src/connection/paths.rs`、`src/connection/mod.rs` | [#41](https://github.com/YChen0317/rcY/issues/41) 每次 RTT 更新后、丢包检测前，向控制器提供扣除 ACK 延迟后的本次样本和平滑值。默认控制器忽略该通知。`src/congestion/bbr3/mod.rs` 提供 ProbeRTT 是否仍在等候排空的只读状态，让短路径在排空后立即恢复窗口。 |
| `src/config/transport.rs` | 清理一行上游文档注释末尾的空格。 |

保留 iroh 的 500 ms 会话探活。rc-net 在 1.5 秒内未见回包时把路径视为过期，iroh 客户端在 2 秒后可关闭失活路径。降低频率会减少故障切换前的探测机会。

从工作区根目录验证依赖和回归。

```sh
cargo tree --locked -i noq-proto
cargo test --locked --manifest-path vendor/noq-proto/Cargo.toml --lib
cargo test --locked -p rc-net -p rc-proto -p remote-control --no-default-features
```
