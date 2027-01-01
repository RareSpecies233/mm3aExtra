# mm3a-usb 日常 CLI 规格

> 状态（2027-01-01）：已按本规格实现并完成人类可用性与电平表优化（`crates/mm3a-usb`，103 项库测试 + 12 项二进制测试通过，clippy 0 警告；v2-mini 实机 `info`/`status`/`brightness get` 只读验证通过）。实现与规格的差异/限制见 `HANDOFF.md` §4。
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
mm3a-usb watch [--json] [--interval-ms 50] [--line]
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
- `watch`：默认每 50 ms 读取 `0x26 page=1`（范围 20..=1000 ms，可显式 `--interval-ms 20`）；TTY 下默认全屏约 20 Hz 重绘（Ctrl-C 恢复终端后退出），`--line` 强制逐行人类输出，非 TTY 自动逐行；`--json` 始终逐行输出 JSON Lines（无 ANSI）。轮询间隔与画面重绘解耦；显示实测采样/刷新 Hz。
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
- **`watch` 模式**：TTY 人类模式默认全屏：备用屏幕缓冲区 + 隐藏光标，约 20 Hz 本地重绘；每个声道同时显示保留的彩色原始 VU 条（线性 0..65535）与新增 dBFS 平滑电平条（-60..0 刻度、峰值保持 `◆`、会话峰、平滑值）；另有主音量条、前置增益条、静音与来自 page=0 的 profile/固件；显示“可能削波”状态/声道与本次可能削波次数（按采样统计）。退出时通过作用域守卫恢复光标并离开备用屏幕。HID 轮询默认 50 ms（约 20 Hz），page=0 快照约每秒刷新；两者独立读取。`--line`/`--json` 不额外读取 page=0，`--json` schema 不变。详见 §12。
- **行为不变**：白名单帧、HID 命令、读写顺序与退出码不变；所有新增展示逻辑均在人类输出层。

## 12. 电平表处理、颜色与“可能削波”（2027-01-01 实现）

- **刷新节奏**：全屏画面固定约 20 Hz（约 50 ms tick）本地重绘；HID `0x26 page=1` 轮询 `--interval-ms` 默认 50 ms（约 20 Hz，可 20..=1000；`--interval-ms 20` 约 50 Hz），按单调时钟调度、逾期 tick 丢弃不积压；抬头显示实测采样/刷新 Hz（少于 5 个间隔时显示 —），采样低于目标 90% 或重绘低于 18 Hz 时黄色提示。`page=0` 快照约每秒刷新，主音量/静音/前置增益/固件类型来自该快照，不宣称与 page=1 原子一致。默认 50 ms 而非 20 ms，避免 20 ms 轮询下的丢帧；需要更高采样时可显式指定。
- **布局与宽度**：全屏每个声道分四行（原始数值行 → 满宽原始条 → 电平/平滑/峰值保持/会话峰数值行 → 满宽电平条），数值行不含条状字符；声音条宽度=终端宽度（40..=200 列，`COLUMNS`，默认 80），主音量/前置增益条保持固定 16 格不拉宽。
- **原始条保留**：每个声道（左/右/综合）保留线性 `0..65535` 原始条与原始 u16 数值；原始条与处理条都按 dBFS 分区固定着色。
- **主机侧处理指标**（全部由 page=1 原始 u16 推导，不是设备校准 dBFS/RMS/SPL）：
  - 瞬时 dBFS：`raw==0 → −∞`，否则 `20·log10(raw/65535)`。
  - 平滑电平：上升即时跟随；回落向最新采样目标的指数衰减，时间常数 300 ms；用于电平条填充，内部底 -120 dBFS，显示刻度 -60..0 dBFS（低于 -60 仍显示真实推导数值，条压底）。
  - 峰值保持：新峰值到来时置为峰值并保持 1.5 s，之后按 20 dB/s 回落（内部底 -120 dBFS）；条上用 `◆` 标记并显示数值。
  - 会话峰值：本次 `watch` 启动以来的最高 dBFS，不衰减，退出 `watch` 后清零。
  - 综合声道使用固件上报的 `average`，同样换算/平滑/保持，不冒充真 RMS。
- **颜色分区**（仅 TTY 且无 `NO_COLOR`、`TERM != dumb` 时启用）：绿色 `< -18`、黄色 `-18..-6`、橙色 `-6..-1`、红色 `>= -1 dBFS`；已填充格亮色、未填充格暗灰 `░`，峰值保持标记 `◆` 白色加粗；数值按区间着色，会话峰青色；主音量/前置增益条蓝/青；静音/可能削波红色。`--line`、`--json`、非 TTY 无 ANSI。
- **“可能削波”语义**：人类输出（`watch` 全屏/`--line`、`status`、帮助）统一不再写“削波”而写“可能削波”；判定为设备标志或左右任一采样峰值 `>= 0xFE00`（65024/65535 ≈ 99.2% 满刻度）。它只是接近满刻度的阈值命中，不代表真实波形削波或必然失真，采样间隔内的事件也可能漏检。全屏可显示声道（左/右/左+右/是）。全屏“本次可能削波次数”按本次会话采样帧累计（每次采样命中 +1），退出清零，不是设备终身计数。`--line` 文本使用 `可能削波=否/是`；`--json` 保留原 `clipping` 布尔字段名与 schema 以兼容脚本。
- **测试证据**：2027-01-01：`mm3a-usb` 103 项库测试 + 12 项二进制测试通过，clippy 0 警告；包含 `meter.rs` 的 dBFS/分区/平滑/峰值保持/会话峰测试、双条/颜色/峰值标记渲染测试与全屏循环 mock 测试（20 Hz 重绘、20 ms 轮询、可能削波计数、停止标志）。
