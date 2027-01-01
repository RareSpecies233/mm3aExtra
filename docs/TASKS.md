# 任务清单

> 规则：每个里程碑都有可验证产出；未运行的检查写“未运行”，不得写成通过。
> 涉及真实设备的任务只有在用户当次明确授权后才能执行。
> 更新时间：2027-01-01。证据与命令见 [HANDOFF.md](../HANDOFF.md)、[V2MINI_DESIGN.md](V2MINI_DESIGN.md)。

## M0 — 仓库准备（已完成）

- [x] 创建独立 `mm3aExtra` 仓库与 `.gitignore`
- [x] 复制上游参考快照到 `reference/mm3a-studio/`（只读参考，不含 `.git`）
- [x] 缓存并复核官方 1.2.5 `.fot`
- [x] 编写 `AGENTS.md`、`HANDOFF.md`、工具规格、固件流程、协议笔记
- [x] 编写官方固件下载校验脚本
- [x] 运行下载/校验脚本、上游 `.fot` 检查器与 profile 静态校验（见 HANDOFF §2）

## M1 — 传输探针与工具脚手架

- [x] 选定项目布局：`crates/mm3a-usb`、`crates/mm3a-fw`、自有复制的 `mm3a-protocol`/`mm3a-fot`/`mm3a-transport`、`firmware/` 构建树
- [x] 初始化 Rust workspace（Cargo.toml/Cargo.lock）
- [x] 实现最小 HID 只读探针 `mm3a-hid-probe`（只发 `0x26 page=0`，等待 `0x4B` 回包；不写设备）
- [x] 2027-01-01 原厂 1.2.5 实机只读检查（用户授权 USB 检查、先不刷固件）：`mm3a-usb info` 经 `hidapi` 成功枚举设备并读回固件版本 `1.2.5`（HID `0x0C`），证明原生读通道对本机原厂响应可用
- [x] 记录原厂基线探针结果：`mm3a-hid-probe` 成功写入 `0x26 page=0` 请求，1,000 ms（1,011 ms）与 2,500 ms（2,512 ms）均无回包、退出码 3；原厂 1.2.5 不实现 `0x26`，属预期超时，不能据此判定 v2-mini
- [x] 2027-01-01 18:32 起在已刷入 `v2-mini` 的设备上验证 `HID 0x26`：`mm3a-hid-probe` 收到合法 64 B 回包（4 ms，`profile_id=4`）；`mm3a-usb status` 的 page0/page1 均解码成功，`track=V2Mini`
- [x] 根据 Gate 0 结果更新 HANDOFF（已记录原厂基线结果、v2-mini 刷后通过结果与受控对照：`info`/探针/`status`/`brightness get` 后 USB 节点数保持 3，未复现切蓝牙断开）

完成标准：能确定、可复现地说明“原生 HID 回包在这个 Mac/固件上到底是否可用”——**已达成**：原厂 1.2.5 的 `0x0C` 可用、`0x26` 不支持超时；`v2-mini` 的 `0x26 page=0/1` 回包可用（4 ms）。

## M2 — `mm3a-fw` 离线能力（已完成）

- [x] `fetch`：下载/复核官方 1.2.5；已有则复用；已有但无效时拒绝覆盖（除非 `--force`）；下载内容先校验再原子落盘
- [x] `inspect`：官方、三档修改版、`v2-mini`、未知修改版输出结构摘要与识别结果（不靠文件名/整包哈希识别修改版）
- [x] `diff`：明文 XCOD/XRES 变化区间、变化字节数、洞内/洞外字节、命中代码洞、bundle 锚点对照、区域变化
- [x] JSON 契约（`schema_version`/`ok`/`command`；错误对象）与退出码固定
- [x] 单元/集成测试：损坏/截断、大小错、未知 profile、哈希/完整性、JSON 干净输出、fetch 复用/拒绝/失败不落盘
- [x] 产物只写 `firmware-cache/`、`artifacts/` 或仓库外；构建器强制检查
- [x] 实测：`MM3A_REQUIRE_FIRMWARE=1 cargo test -p mm3a-fw`（offline_cli 16 项全过）

完成标准：完全离线、只读地检查官方与修改版镜像；不需要连接设备。——已达成。

## M3 — `v2-mini` 最小固件设计（已完成）

- [x] 从源码确认最小模块依赖并裁剪：UAC1 Module A 13 B；静态 no-idle（3 条路径）；仅亮度 LED；只读 `0x26` 快照/遥测
- [x] 确认亮度持久化使用既有 `v2_cfg` 字节（Page0 0xC0..0xCF，亮度在 cfg 偏移 6 / NVRAM 0xC6）；不新增 NVRAM 字段
- [x] 定义新 profile ID `4`（manifest `nvramLayout.profileIds` + protocol 常量 + Rust 识别）
- [x] 在自有工作区建立独立 `v2-mini.toml`、`module_mini.S`、`v2-mini.json` bundle（48 块 / 1414 B）
- [x] 自有补丁器/检测逻辑加入 `v2-mini`（`builtin_patch_bundle`、`detect_fot_profile_from_bytes`、`FirmwareTrack::V2Mini`）
- [x] 能力检测：`HID 0x26 page=0` 返回 `profile_id=4`；不依赖旧 profile 假名
- [x] 写明每个新 HID 命令的帧格式、长度、错误回复、回读（`docs/V2MINI_DESIGN.md` §5）
- [x] 列出与原厂命令语义差异表，确认未改写 BLE F5（静态锚点保持原厂字节）

完成标准：形成可审阅的 `v2-mini` 设计说明与 profile，不只是复制 TOML。——已达成。

## M4 — 固件构建与静态校验（已完成）

- [x] 工具链检查（Homebrew LLVM 22.1.8 + lld；Python venv 含 unicorn/capstone/pyelftools）
- [x] 从官方 1.2.5 + `v2-mini` 生成 `.fot`（857,088 B；SHA-256 `21818b14…0dc42`；48 块 / 1414 B）
- [x] 构建不修改官方缓存文件（只读基线）
- [x] 锚点、零洞、重叠、不可变区域、CRC 级联重算全部通过（构建器 + Rust `apply_patch_bundle` 逐字节重建一致）
- [x] 与已有三档构建行为回归对照（v2-lite 62/1971、v2-full 96/6563、v2-debug 101/7695，均逐字节一致）
- [x] 输出构建清单：基线 SHA、产物 SHA、profile、改动统计（`artifacts/v2-mini/v2-mini.build.json`，Git 忽略）

完成标准：离线可复现产出 `v2-mini.fot`，未把任何固件文件加入 Git。——已达成。

## M5 — 离线仿真与验证（已完成离线部分）

- [x] 能运行时执行 Unicorn 测试（`firmware/tools/mm3a_mini_unicorn_verify.py` M-01..M-07 全 PASS；`v2-lite`/`v2-full`/`v2-debug` 三档经 `mm3a-fw firmware verify --unicorn --json` 全部 exit 0 / `verified_static_and_unicorn`）
- [x] 验证 UAC1 203 B 描述符生成路径与 17 档 EP0 音量（仿真）
- [x] 验证三条静态禁自动休眠/关机路径（1,139 s tick 仿真、180 s 钩子/仿真、9,000 s c.nop 静态断言）
- [x] 验证亮度写入与持久化只影响目标 RAM/NVRAM 字段（仿真；persist=0 不写 Flash、persist=1 写 0xC0 且 CRC 可解码）
- [x] 验证 `0x26` 长度/字段/错误路径（仿真）；`0x3B` 明确**不实现**，由 `0x26 page=1` 提供遥测
- [x] 验证未启用 BLE F31、18 段 PEQ、动态休眠等非目标模块（21 个排除锚点保持原厂字节 + 洞位检查）
- [ ] 真实硬件上的长时行为（1,139 s/9,000 s、官方 App 等）——**未运行，需授权**

完成标准：可复查的验证日志与退出码；未把 skipped 记为 pass。——离线部分已达成。

## M6 — `mm3a-usb` 日常 CLI（离线完成；只读实机验证通过；写入未运行）

- [x] `info`
- [x] `status [--json]`
- [x] `watch [--json] [--interval-ms] [--line]`
- [x] `brightness get`
- [x] `brightness set <0..255> [--persist]`
- [x] 统一超时、退出码、错误模型（1..6）
- [x] mock HID 单元测试（119 项通过：107 库 + 12 二进制；含固定 64 B 帧向量、回读、超时/错包/错误 JSON、电平表处理与全屏循环 mock）
- [x] 只允许 `0x25` 亮度子集、`0x26` 只读；可选 `0x3B` 未实现
- [x] 不包含 OTA、raw 写、清配对、关机、音量
- [x] 2027-01-01 `v2-mini` 实机只读验证：`mm3a-usb info`、`mm3a-hid-probe`、`status --json`、`brightness get --json` 全部 exit 0；`status` 识别 `V2Mini`、自动休眠关闭、采样率 96 kHz；`watch` 全屏与 `--line` 经伪终端只读实测（Ctrl-C 恢复终端退出 0；逐行 7 样本无 ANSI）
- [x] 人类可用性优化（2027-01-01）：`help`/`help-all`/`--help-all` 一次看全；中文人类输出与错误提示；TTY 少量颜色（非 TTY/`NO_COLOR`/`--json`/`--line` 无 ANSI）；`watch` 约 20 Hz 精简全屏（数值与条形图分行，声音条满宽最多 200 列；主音量 16 格，前置增益并入主音量行数值；dBFS 固定 5 字符宽度，raw 固定 5 位；原始 1s P1/P99 与会话峰、dBFS 平滑/峰值保持/会话峰；`C/c` 仅重置峰值保持、dBFS 会话峰与原始会话峰；统一“可能存在削波”文案；终端恢复守卫；首帧清屏一次，后续行级差分，单次写入无尾换行，彩色条 ANSI 同色段合并），默认 `--interval-ms 50`（可显式 20），只显示实测刷新 Hz；`--line`/非 TTY 逐行；`--json` 字段、退出码、HID 行为不变；clippy 0 警告；Release 已重编

完成标准：离线 mock 全绿；Gate 0 通过后才在实机做只读验证；写入测试单独授权。——只读部分已达成；写入测试未运行。

- [ ] 最新双电平表/20 Hz 全屏的真机伪终端验证（2027-01-01 因设备被用户既有 `./mm3a-usb watch --interval-ms 20` 进程独占未运行；mock 循环/渲染/处理单测通过）
## M7 — `mm3a-fw` 构建/验证/刷写（代码与 mock 完成；真实刷写已执行）

- [x] `build`：调用离线构建器，生成并校验修改版镜像（支持已有三档 + v2-mini；逐字节复核）
- [x] `verify`：静态门禁 + `--unicorn` 实际运行专用/上游仿真；skipped/fail 不被算作 pass
- [x] OTA mock 状态机测试：正常 1,674 块、版本应答错、设备错误码、ACK 超时、错序、MTU 过小、初始断连、终块 ACK 与 ≥5 s 保连顺序（8 项）
- [x] `flash --dry-run`：2027-01-01 实机 BLE 预检通过（exit 0；唯一 `MOONDROP MM3A`，GAIA/FOTA 特征齐全，GAIA F0 型号与固件 1.2.5，MTU 256 / ATT 244，1,674 块计划；`dry_run_commit_sent=false`、`transfer=null`，未发送任何 OTA 字节）
- [x] `flash`：显式 `--yes` + TTY 输入 `FLASH` 额外确认；无 TTY 下无 `--yes` 或缺少 ack 旗标拒绝（mock/CLI 测试退出 8）
- [ ] 刷写前确认镜像、目标设备、BLE 模式、USB 断开、稳定供电：镜像/BLE 服务/GAIA F0 型号与版本已实现；**USB 是否拔线未自动检测**，依赖交互提示或 `--ack-usb-unplugged`；供电依赖 `--ack-stable-power`
- [x] 终块后强制保持连接 ≥5 秒（驱动实现 + mock 顺序断言）
- [x] 失败不盲重试、不自动修复、不自动回滚（mock 断言发送停止与真实进度）
- [x] 官方 1.2.5 回滚走同一路径（stock 镜像通过静态验证，代码未区分回滚）
- [x] 刷写功能不进入 `mm3a-usb`
- [x] 真实 BLE 扫描/连接/预检/刷写——2027-01-01 18:19:56–18:23:08 用户明确授权后执行：dry-run 预检通过；真实刷写 exit 0，1,674/1,674 块、5,022 分片、5,025 次写入、1,676 次通知，终块 ACK `90 8B FF`，保连 5,000 ms 后正常断开（stderr 为空，无重试/回滚）；**刷后设备行为尚未验证**

完成标准：mock 覆盖安全状态机；真机刷写只由用户明确发起。——真机刷写已由用户明确授权并发起，终块 ACK 已收到；刷后运行验证见 M8。

## M8 — 兼容性与实机验证（需用户逐项授权；仅快照/VU 读数已验证）

- [ ] 官方 Hub 网页 USB：枚举、系统音量、PEQ/EQ、保存、其他原厂开关
- [ ] 官方手机 App BLE：F5 8 段 PEQ 保存后重启仍保留
- [ ] 系统音量 17 档、静音/取消静音、反复切换无异常
- [ ] 禁自动休眠：1,139 s、9,000 s、180 s 三类路径均不触发
- [ ] 手动关机/实体按键正常
- [ ] 亮度 0/128/255 与 `--persist` 重启保持
- [x] 快照与 VU/采样率读数（2027-01-01 v2-mini 实机：`status --json` 成功；`track=V2Mini`、`source=Usb`、`master_volume=3`、`muted=false`、`sleep.auto_sleep_enabled=false`、`led.brightness=255`、采样率 96 kHz、`telemetry.left=1/right=1/average=0`、`bt_state=0`、`clipping=false`；`watch` 未单独运行）
- [ ] 官方 App 不误触发升级或覆盖自定义固件
- [ ] 记录设备、平台、版本、镜像 SHA、步骤、结果、原始证据路径

完成标准：填写真实签名/日期与日志路径；未完成项保持未完成。

## 待用户决定

- 官方 App 兼容性的具体版本基线；
- 亮度 `set` 是否默认持久化（当前实现/规格为默认临时，`--persist` 才写 Flash）；
- 是否保留 `v2-lite` 附带的 L/R、输入切换、切源软静音（**当前 v2-mini 不启用**）；
- 原生 HID 输入若不可读：改 HID 描述符还是走 BLE；
- 是否把 `v2-mini` 作为长期自定义 profile（需要维护上游变更）；
- 新仓库是否以及采用何种许可证。
