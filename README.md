# mm3aExtra

面向 MOONDROP MM3A 的最小工具仓库：一个日常 USB CLI，加一套固件获取、检查、构建、验证和刷写工具。本目录是自包含的，接手 Agent 不需要访问父目录。

> 状态：2027-01-01 准备就绪，尚未实现任何新工具，也未向任何设备写入。
> 工作起点：先读 [AGENTS.md](AGENTS.md)，再读 [HANDOFF.md](HANDOFF.md)。

## 两个产品

1. **`mm3a-usb`**：日常小工具，走 USB HID。读取状态快照、VU、采样率；调节指示灯亮度。系统音量由 macOS 的 UAC1 驱动直接控制，不由本工具实现。详见 [docs/USBCLI_SPEC.md](docs/USBCLI_SPEC.md)。
2. **`mm3a-fw`**：固件生命周期工具，覆盖官方与修改版镜像的获取、检查、构建、验证、差异报告和 BLE FF15 刷写。刷写入口必须与日常 CLI 隔离并受显式确认保护。详见 [docs/FIRMWARE_TOOL_SPEC.md](docs/FIRMWARE_TOOL_SPEC.md)。

## 目标固件

最终自定义档位暂名 `v2-mini`，预期只包含：

- UAC1 原生音量/静音；
- 静态禁用全部自动休眠/自动关机路径；
- 指示灯亮度调节（`0..255`）；
- 只读状态快照、左右 VU 和采样率；
- 保持官方网页与手机 App 的原厂协议行为。

完整范围、非目标与验收条件见 [docs/USBCLI_SPEC.md](docs/USBCLI_SPEC.md)、[docs/FIRMWARE_TOOL_SPEC.md](docs/FIRMWARE_TOOL_SPEC.md)。

## 目录

| 路径 | 内容 |
|---|---|
| `AGENTS.md` | 接手 Agent 的必读约束与工作方式 |
| `HANDOFF.md` | 当前事实、已验证结论、已知坑、下一步 |
| `docs/USBCLI_SPEC.md` | 日常 CLI 的功能、命令、技术栈与验收 |
| `docs/FIRMWARE_TOOL_SPEC.md` | 固件工具命令、阶段门禁、官方/修改版镜像语义 |
| `docs/FIRMWARE_WORKFLOW.md` | 获取、修改、构建、验证、刷写的具体流程 |
| `docs/PROTOCOL_NOTES.md` | HID/BLE/UAC1/电源/亮度/遥测协议速查 |
| `docs/TASKS.md` | 里程碑、任务与完成标准 |
| `reference/mm3a-studio/` | 上游仓库快照，只读参考；包含完整固件补丁、文档与仿真器 |
| `firmware-cache/` | 本地官方 1.2.5 `.fot`（Git 忽略）及说明 |
| `tools/` | 本仓库自己的新脚本与工具代码 |
| `artifacts/` | 本地构建与测试产物（Git 忽略） |

## 已准备的自包含材料

- `reference/mm3a-studio/`：上游完整工作树（不含 `.git`），约 1,033 个文件。固件汇编、Python 构建器、Unicorn 仿真、Rust 协议/打包器、文档都在其中。
- `firmware-cache/MM3A-1.2.5.fot`：官方 1.2.5 基线，857,088 字节，SHA-256 `e5e65eb57442ca1118b0a94057cb71356153391c5880666329cc04fe9c74a95e`。该文件被 `.gitignore` 排除，不得提交。
- `tools/fetch_official_firmware.py`：重新下载并校验基线的脚本。

## 不要做什么

- 不要在未获用户明确、当次授权时连接、写入或刷写任何设备。
- 不要把官方 `.fot`、解密后的 `XCOD`、构建出的补丁镜像提交进 Git。
- 不要把 `reference/mm3a-studio/` 当作本仓库的发布源码直接修改；需要修改时把必要部分复制/迁移到 `tools/` 或其他清晰归属的位置，并记录来源。
- 不要直接启用 `v2-full` 的 BLE `F5 0x0A06` 改写或 `F31`；它们会破坏官方手机 App 的原厂保存语义，除非先解决兼容性。
- 不要用 `v2-lite`/`v2-full`/`v2-debug` 的已有 profile ID 表示新固件；新 profile 需要自己的 ID 与识别支持。
- 不要把“兼容官方 App”理解为“不会被官方 App 的固件更新覆盖”。

## 上游许可提示

上游 README 宣称 MIT，但快照中未发现 `LICENSE` 文件。详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。在公开分发前需确认许可；当前仅作为本地研究参考。

