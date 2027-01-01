# mm3aExtra

面向 MOONDROP MM3A 的最小工具仓库：日常 USB CLI + 固件获取、检查、差异化、构建、验证与受控 BLE 刷写工具，以及最小自定义固件 `v2-mini`。本目录自包含，不需要访问父目录。

> 状态：2027-01-01 离线实现与验证完成；**已实机刷写 `v2-mini` 并完成刷后 USB 只读 Gate 0**（`0x26 page=0/1` 回包，`status` 识别 `V2Mini`）。
> `mm3a-usb` 人类可用性优化已完成：`help` 一次看全、中文输出、TTY 少量颜色；`watch` 固定约 20 Hz 精简全屏（数值与条形图分行，声音条满宽；固定宽度 dBFS/raw 字段；原始 1s P1/P99 与会话峰；dBFS 平滑/峰值保持/会话峰；`C` 仅重置峰值保持与会话峰；默认 HID 轮询 50 ms）。
> 尚未验证：亮度写入/持久化、官方 Hub 网页与手机 App 兼容性、长时禁休眠等；后续实机测试仍需用户逐项明确授权。
> 工作起点：先读 [AGENTS.md](AGENTS.md)，再读 [HANDOFF.md](HANDOFF.md)。

## 两个产品

1. **`mm3a-usb`**（`crates/mm3a-usb`）：日常 USB HID CLI。`info` / `status` / `watch` 只读状态快照（`0x26 page=0`）与 VU/采样率遥测（`page=1`）；`brightness get/set` 通过 `0x25` 的 Stock 亮度子集读写 0..255，默认只改 RAM，`--persist` 才写 NVRAM；SET 后回读确认。不提供音量、PEQ、刷机、关机、清配对。默认中文人类输出、TTY 少量颜色；`mm3a-usb help` / `help-all` 一次列出全部命令的用法、示例与注意事项；`watch` 在 TTY 下默认约 20 Hz 精简全屏（Ctrl-C 恢复终端；首帧清屏一次，后续行级差分只重写变化行，单次写入无尾换行，彩色条按连续同色段合并 ANSI；分区排版：先三路原始数值与满宽彩色原始条，空行后三路电平/平均数值与满宽 dBFS 条（含 ◆）；原始值含 1s低1%/1s高1%（P1/P99 线性插值）与原始会话峰；dBFS 固定宽度、平滑/峰值保持/会话峰；`C` 仅重置峰值保持与会话峰；主音量/前置增益/静音精简一行；文案统一“可能存在削波”；HID 轮询默认 50 ms，可用 `--interval-ms 20`），`watch --line` 逐行，`--json` 始终无颜色的 JSON Lines 且 schema 不变。另有只读 Gate 0 探针 `mm3a-hid-probe`。
2. **`mm3a-fw`**（`crates/mm3a-fw`）：固件生命周期工具。`firmware fetch / inspect / diff / build / verify / flash`。刷写只走 BLE FF15，真实刷写需显式 `--yes`（TTY 再输入 `FLASH`；非 TTY 还需 `--ack-usb-unplugged`、`--ack-stable-power`），终块后保持连接 ≥5 秒，失败不重试/不回滚。`--dry-run` 只做文件校验、BLE 预检与计划输出。

`v2-mini`（profile id `4`，独立于旧三档）只包含：UAC1 FU ID=2（17 档系统原生音量）、静态禁用三条自动休眠/关机路径、`HID 0x25` 亮度 0..255（仅 Stock、显式持久化）、`HID 0x26` 只读快照/遥测（`profile_id=4`，`max_peq_bands=0`）、保留原厂 BLE F5 保存语义。不启用 18 段 PEQ、BLE F31、动态休眠、自定义 RGB、VU 律动、输入切换、平衡、单声道、游戏模式、有线 OTA。设计见 [docs/V2MINI_DESIGN.md](docs/V2MINI_DESIGN.md)。

## 快速开始

```bash
export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:$HOME/.cargo/bin:$PATH"
# 仿真依赖（仅 verify --unicorn / 构建器 Python 需要；构建器本身只用标准库）
python3 -m venv .venv && .venv/bin/pip install unicorn capstone pyelftools

cargo test -p mm3a-usb
MM3A_REQUIRE_FIRMWARE=1 cargo test -p mm3a-fw
MM3A_REQUIRE_FIRMWARE=1 cargo test --workspace

cargo run -p mm3a-usb -- --help
cargo run -p mm3a-fw -- --help

# 人类可读使用（Release 二进制；help 一次看全）
./target/release/mm3a-usb help
./target/release/mm3a-usb info
./target/release/mm3a-usb status
./target/release/mm3a-usb watch            # TTY 全屏；Ctrl-C 退出
./target/release/mm3a-usb watch --line     # 逐行输出

# 构建并验证 v2-mini（需要本地官方缓存；产物只写 Git 忽略目录）
cargo run -p mm3a-fw -- firmware build --profile v2-mini \
  --baseline firmware-cache/MM3A-1.2.5.fot --out artifacts/v2-mini/v2-mini.fot --force
cargo run -p mm3a-fw -- firmware verify artifacts/v2-mini/v2-mini.fot --unicorn --json
```

`fetch` 默认使用 curl 与官方 URL；已有但校验失败的缓存会拒绝覆盖（除非 `--force`）。`verify` 对已知修改版会从官方 1.2.5 + 内嵌 bundle 逐字节重建比对；`--unicorn` 的 skipped/fail 不计为 pass。`mm3a-fw` 的 JSON 模式 stdout 恒为单行对象，错误用 `{schema_version, ok:false, error}` 表示。

## 目录

| 路径 | 内容 |
|---|---|
| `AGENTS.md` | 接手约束与工作方式 |
| `HANDOFF.md` | 当前事实、已运行验证、已知限制、下一步 |
| `docs/USBCLI_SPEC.md` | 日常 CLI 规格（实现状态见 HANDOFF） |
| `docs/FIRMWARE_TOOL_SPEC.md` | 固件工具规格与退出码 |
| `docs/FIRMWARE_WORKFLOW.md` | 获取、修改、构建、验证、刷写流程 |
| `docs/PROTOCOL_NOTES.md` | HID/BLE/UAC1/电源/亮度/遥测协议速查 |
| `docs/V2MINI_DESIGN.md` | **v2-mini 模块边界、HID 帧、NVRAM、差异表与验证证据** |
| `docs/TASKS.md` | 里程碑勾选状态与未运行项 |
| `crates/mm3a-usb/` | 日常 CLI + 只读探针（Rust） |
| `crates/mm3a-fw/` | 固件工具（Rust）；`tests/` 含 offline_cli 与 ota_mock |
| `crates/mm3a-fot/`、`crates/mm3a-protocol/`、`crates/mm3a-transport/` | 复制并扩展的上游纯逻辑/传输 crate（来源见 THIRD_PARTY_NOTICES） |
| `firmware/` | 自有构建树：profiles、bundles、RV32IMC 汇编、Python 构建/校验/仿真脚本（含新增 v2-mini 与 mini 验证器） |
| `reference/mm3a-studio/` | 上游仓库只读快照（HEAD `746bfde`） |
| `firmware-cache/` | 本地官方 1.2.5 `.fot`（Git 忽略） |
| `artifacts/` | 本地构建/验证产物与日志（Git 忽略） |
| `.venv/` | 本地 Python 仿真依赖（Git 忽略） |

## 不要做什么

- 未经用户明确、当次授权，不要运行 `mm3a-hid-probe` 打开真实设备、不要执行 `mm3a-usb` 针对真机的读写、不要运行 `mm3a-fw flash`。
- 不要把官方 `.fot`、解密出的 `XCOD`/`XRES`、构建产物或日志提交进 Git；`firmware-cache/`、`artifacts/` 已被忽略。
- 不要把 `reference/mm3a-studio/` 当作发布源码修改；修改只发生在自有 `crates/` 与 `firmware/`，并保留来源说明。
- 不要使用 `v2-lite`/`v2-full`/`v2-debug` 的 ID 伪装 `v2-mini`；不要重新启用 v2-full 的 BLE F5 改写或 F31 而未经官方 App 兼容验证。
- 不要把“有回滚包”理解为“随时可无损恢复”：单 Bank 原地擦写断电/异常可能硬砖，没有已验证的救砖路径。

## 已准备的基线与许可

- 官方 1.2.5 基线：857,088 B，SHA-256 `e5e65eb57442ca1118b0a94057cb71356153391c5880666329cc04fe9c74a95e`，本地缓存于 `firmware-cache/MM3A-1.2.5.fot`。
- 上游快照/复制代码的许可尚未确认（README 宣称 MIT，但快照无 LICENSE 文件）；详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。公开分发前须确认；不得把专有固件纳入 Git。
