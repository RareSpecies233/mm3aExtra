# mm3a-usb 日常 CLI 规格

> 状态（2027-01-01）：已按本规格实现并完成人类可用性优化（`crates/mm3a-usb`，97 项库测试 + 12 项二进制测试通过；v2-mini 实机 `info`/`status`/`brightness get` 只读验证通过）。实现与规格的差异/限制见 `HANDOFF.md` §4。
> 目标：在已安装 `v2-mini`（或兼容的新固件）的 MM3A 上，用 USB HID 读写少量状态与灯光。

## 1. 职责

`mm3a-usb` 是一个独立、无守护进程的 Rust 命令行程序。它只做：

- 读取状态快照；
- 读取左右 VU、综合 VU、采样率等遥测；
- 读取并设置指示灯亮度；
- 有界轮询并输出。

它不做：系统音量（由 macOS UAC1 驱动负责）、EQ/PEQ、刷机、OTA、清配对、关机、调试 I2C、账号、社区、AI、后台服务。

## 2. 先决条件

- 设备运行包含 UAC1、静态 `no-idle`、亮度、快照/遥测的最小自定义固件 `v2-mini`；
- 系统音量应已经作为标准 UAC1 音量出现，不依赖本 CLI；
- 目标为 macOS 优先。首版不承诺 Windows/Linux；
- 设备通过 USB 连接，使用 HID Report ID `0x4B`。

如果设备仍是原厂 1.2.5：本 CLI 只能读取原厂已有的部分状态；亮度扩展、`0x26` 快照等会返回不支持，不能假装成功。

## 3. 硬件/固件能力契约

固件侧必须提供：

1. **亮度**：采用仓库现有 `HID 0x25` 的亮度子集；CLI 只发送亮度相关字段，不发送 RGB、VU 律动模式。亮度范围 `0..255`，`0` 最暗/熄灭，`255` 原始最大亮度。
2. **快照**：`HID 0x26 page=0` 返回 24 字节核心状态。具体字段以 `reference/mm3a-studio/docs/HARDWARE_PROTOCOL_SPEC.md` 的 `0x26` 定义为准。
3. **遥测**：`HID 0x26 page=1` 返回 VU、采样率、蓝牙等只读字段。也可以实现 `HID 0x3B` 作为快速 VU/采样率读取。
4. **不修改原厂 BLE F5 保存语义**；日常 CLI 不依赖 BLE。

CLI 不应自行猜测固件是否支持某个扩展；通过读取/回包或固件版本/能力位判定，失败时退出非零。

## 4. 命令

```text
mm3a-usb info
mm3a-usb status [--json]
mm3a-usb watch [--json] [--interval-ms 100] [--line]
mm3a-usb brightness get [--json]
mm3a-usb brightness set <0..255> [--persist] [--json]
```

通用选项：

```text
--device <path>       自动发现失败或有多台设备时指定 HID 路径
--timeout-ms <n>      单次请求超时；默认 1000，范围 100..5000
--verbose             仅增加 stderr 诊断，不污染 stdout
```

行为：

- `info`：列设备路径、VID/PID、固件版本字符串、协议/能力信息，不做写操作。
- `status`：读取 `0x26 page=0` 和 `page=1`，分别输出 `snapshot` 与 `telemetry`；不得把两次读到的字段伪称为同一时刻的整体原子快照。
- `watch`：默认每 100 ms 读取 `0x26 page=1`；TTY 下默认全屏刷新（Ctrl-C 恢复终端后退出），`--line` 强制逐行人类输出，非 TTY 自动逐行；`--json` 始终逐行输出 JSON Lines（无 ANSI）。间隔范围 20..1000 ms。
- `brightness get`：读当前亮度。
- `brightness set`：即时改亮度；只有 `--persist` 才写 NVRAM。

## 5. JSON 输出原则

- 顶层必须有 `schema_version` 和 `ok` 字段；错误用结构化对象输出到 stdout 或 stderr（在规格实现时固定一种）。
- 字段名一经发布保持兼容；新增字段不破坏旧消费者。
- VU 使用固件的 `u16` 原始量（`0..65535`），若另给百分比必须明确是派生值。
- 采样率输出 Hz 以及原始码；映射 `0=48000`、`1=44100`、`10=96000`、`11=88200`，未知码保留并标记 `null` 的 `sample_rate_hz`。
- 不输出极端冗长日志；`watch` 只输出采样行。

## 6. 退出码

| 退出码 | 含义 |
|---:|---|
| 0 | 成功 |
| 1 | 参数或用法错误 |
| 2 | 未找到设备，或设备被其他进程占用 |
| 3 | 超时/传输错误 |
| 4 | 协议错误或设备返回错误码 |
| 5 | 当前固件不支持所请求功能 |
| 6 | 安全保护拒绝（例如收到异常响应或身份不符） |

## 7. 默认与技术栈

- Rust stable；
- `clap` 4（derive）做参数解析；
- `hidapi` 做 USB HID；
- `serde` + `serde_json`；
- `thiserror` 做错误类型，入口可选用 `anyhow`；
- 首版不需要 Tokio、BLE、数据库、daemon、Tauri、WebView、Python 运行时；
- 建议作为独立 crate 或 `tools/usbcli/` 下的独立工程；不要依赖完整 `mm3a-studio` 应用 crate。

参考实现方式：可以把 `reference/mm3a-studio/crates/mm3a-protocol` 中仅与 `0x25`/`0x26`/`0x3B` 相关的编解码复制到自有 `protocol` 模块，并写固定十六进制测试向量。

## 8. Gate 0：先证明能读回包

在写完整 CLI 前，必须先写一个最小只读探针并运行（只读，不刷机）：

1. 用 `hidapi` 打开 MM3A 的 vendor HID collection；
2. 发送 `HID 0x26 page=0` 或 `page=1`；
3. 确认 `read_timeout` 能收到带 Report ID `0x4B` 的回包；
4. 失败时记录 `errno`/超时/描述符细节，不自动改走其他未经批准的方式。

已知冲突：

- 旧研究记录 IOKit 原生 HID 读取从未收到输入报告，只有 Chrome WebHID 收到；
- 上游 Rust 项目却使用 `hidapi` 的 `read_timeout`。

若原生 HID 读不到：

- 方案 A：在 `v2-mini` 中调整 HID 输入报告声明，使其可被 macOS 原生栈接收；必须重新测试官方 WebHID；
- 方案 B：使用 BLE GATT 作为自定义控制/遥测通道；会引入 BLE 并发和 USB 模式保活，需用户批准；
- 方案 C：暂缓遥测，只完成系统音量和亮度（若亮度回包也需要读，则仍需解决）。

Gate 0 未通过前，`watch`/`status` 的完成只能算 mock 验证，不能宣称实机可用。

## 9. 验收

- [ ] `info` 无写操作，设备不在时退出 2。
- [ ] `status --json` 字段稳定；stdout 无诊断文本。
- [ ] `brightness set 0/128/255` 可见生效。
- [ ] 默认不改写 Flash；`--persist` 后重启保留。
- [ ] `watch` 在 20–1000 ms 间隔下不积累大量历史回包，不无限阻塞。
- [ ] 超时返回 3，不挂死。
- [ ] 只发送 `0x25` 亮度、`0x26` 读、可选 `0x3B` 读；没有 raw 写入、OTA、清配对、关机。
- [ ] 官方网页版同时打开时行为可预期（无法独占则明确报错，不抢写）。
- [ ] 全部单元测试使用 mock HID；实机测试需用户明确授权。

## 10. 相关参考

- `reference/mm3a-studio/docs/HARDWARE_PROTOCOL_SPEC.md`
- `reference/mm3a-studio/apps/studio/src/lib/stores/device/capabilities.ts`
- `reference/mm3a-studio/crates/mm3a-protocol/src/hid.rs`
- `reference/mm3a-studio/crates/mm3a-transport/src/native_hid.rs`
- `reference/mm3a-studio/firmware/patches/src/module_b_hid.S`
- `reference/mm3a-studio/firmware/patches/src/module_v21_ext.S`

## 11. 人类可用性（2027-01-01 实现）

- **帮助**：`mm3a-usb help`、`mm3a-usb help-all`、`mm3a-usb --help-all` 一次输出总览与全部命令（`info`/`status`/`watch`/`brightness get`/`brightness set`/`help-all`）的用法、参数、示例与注意事项；`mm3a-usb help <路径>` 显示单个命令帮助。帮助由 clap 定义递归生成，顶层 `--help` 保持简洁并提示查看全部帮助。
- **中文人类输出**：`info` 默认只显示选中设备关键信息（`--verbose` 展开全部接口/原始字段）；`status` 分组显示中文状态快照与遥测，枚举转可读名称，缺失字段显示“—”；`brightness get/set` 显示中文结果并说明是否持久化、是否回读确认；非 JSON 错误为中文 `错误：` + `提示：` 下一步建议。人类输出不出现 `Some(...)` 或 Rust 调试枚举名。
- **颜色**：仅 stdout 为 TTY 且未设置 `NO_COLOR`、`TERM != dumb` 时启用少量 ANSI 样式；非 TTY、`--json`、`--line` 均不输出 ANSI。JSON 字段、单行格式与退出码不变。
- **`watch` 模式**：TTY 人类模式默认全屏：备用屏幕缓冲区 + 隐藏光标，顶部显示设备/固件/profile、采样率、刷新间隔、序号、运行时间；中部以水平条和原始数值显示左/右/综合 VU，另有主音量条（0..16，16 格）、静音状态（是/否）与前置增益条（视觉范围 -24 dB 空 … 0 dB 满，16 格；右侧始终显示快照实际 dB 值，协议范围可低至 -128 dB，显示值不截断）；显示削波状态（红/绿）、本次 `watch` 会话的削波次数（每次遥测采样报告削波时 +1，主机侧统计、非设备终身计数）、BT 状态与 Ctrl-C 提示。退出（Ctrl-C、读取错误、超时）时通过作用域守卫恢复光标并离开备用屏幕。全屏启动时读取 `0x26 page=0` 快照与 `0x0C`，之后约每 1 秒刷新一次 page=0（用于主音量/静音/前置增益/固件类型/抬头），page=1 仍按 `--interval-ms` 轮询；page=0 与 page=1 是独立读取，不宣称原子合并。`--line` 输出无 ANSI 的逐行 page=1 样本（如 `#0001  0.00s  VU 左=1234 右=1100 综合=800  96.0 kHz  削波=否  BT=0`）；`--line`/`--json` 不额外读取 page=0，`--json` 保持原 JSON Lines schema。
- **行为不变**：白名单帧、HID 命令、读写顺序与退出码不变；所有新增展示逻辑均在人类输出层。
