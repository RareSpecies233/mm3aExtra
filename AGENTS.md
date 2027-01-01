# Agent 工作说明

你正在 `mm3aExtra` 仓库中工作。这个目录自包含，不需要访问父目录或原始 `mm3a-studio` 克隆。

## 使命

实现两个可执行程序（或两个清晰分离的子命令组）：

1. `mm3a-usb`：USB HID 日常 CLI，提供亮度控制与只读状态/VU/采样率。
2. `mm3a-fw`：固件生命周期工具，支持官方与修改版 MM3A `.fot` 的获取、检查、构建、验证、差异报告，以及在明确授权下的 BLE FF15 刷写。

同时准备最小自定义固件 `v2-mini` 的构建配置与代码。它应满足：

- 系统原生音量（UAC1 Feature Unit，17 档）；
- 静态禁用全部自动休眠/自动关机路径；
- 指示灯亮度 0–255；
- 只读状态快照、左右 VU、采样率；
- 保持当前官方网页与手机 App 的原厂协议行为。

## 开始前必读

按顺序阅读：

1. [HANDOFF.md](HANDOFF.md)
2. [docs/USBCLI_SPEC.md](docs/USBCLI_SPEC.md)
3. [docs/FIRMWARE_TOOL_SPEC.md](docs/FIRMWARE_TOOL_SPEC.md)
4. [docs/FIRMWARE_WORKFLOW.md](docs/FIRMWARE_WORKFLOW.md)
5. [docs/PROTOCOL_NOTES.md](docs/PROTOCOL_NOTES.md)
6. [docs/TASKS.md](docs/TASKS.md)

## 硬性规则

1. **未经用户当次明确授权，不连接、不写入、不刷写任何实体设备。** 可以编写代码、运行离线测试、解析本地文件、检查模拟/仿真。刷写真实设备必须由用户明确选择目标与镜像后再执行。
2. **不要把任何官方固件、解密区或补丁镜像提交到 Git。** `firmware-cache/` 和 `artifacts/` 已被忽略。检查 `git status`，避免强制添加。
3. **`reference/mm3a-studio/` 是只读参考快照。** 不要在那里修 bug 或做发布改动。需要复用/修改代码时，复制到本仓库自有的 `tools/` 或新 crate，并保留来源/提交说明。
4. **保持现有工作。** 本仓库的 `docs/`、`reference/mm3a-studio/` 与父工作区的原始 `MM3A-mini-cli-spec.md` 不可随意删除或重命名。
5. **先验证传输通道，再做完整 CLI。** 原厂 HID 输入报告是否能在 macOS 通过 `hidapi` 读到存在矛盾，见 [HANDOFF.md](HANDOFF.md) 的 Gate 0。在确认前不要围绕“能读回包”写完整 UI。
6. **新固件 profile 不能复用其他档位的 ID。** 当前上游的 Rust 补丁器、OTA 识别、前端类型只认识 `v2-lite`/`v2-full`/`v2-debug`。新的 `v2-mini` 需要独立的 profile ID、bundle、识别逻辑与 OTA 目标支持；或者先在工具中明确标为“未注册实验镜像”，不得伪装成旧档位。
7. **官方 App 兼容优先于功能数量。** 不要启用 `v2-full` 的 BLE F5 纯 RAM 改写、`F31`、18 段 PEQ、动态休眠、平衡、单声道、游戏模式等非目标功能，除非用户明确批准并完成兼容性验证。
8. **日常 CLI 不带刷机能力。** 刷机只在 `mm3a-fw` 的显式子命令中发生，且要有清晰的二次确认、目标身份校验和失败退出。
9. **不要向官方源写回任何内容。** 本仓库不实现社区账号、云同步、遥测或自动更新。

## 技术选择

- 日常 CLI：Rust + `clap` 4 + `hidapi` + `serde_json`；首版不要 Tauri、daemon、SQLite、WebView、Tokio 或 BLE。
- 固件工具：优先 Python 复用 `reference/mm3a-studio/firmware/tools/` 的构建/校验能力，或 Rust 新写；不要重写 LFSR、CRC、`.fot` 容器解析和 OTA 协议。若要复用，先把需要的代码脱离上游快照复制到本仓库自有目录，再用测试固定行为。
- 构建环境若需要 RISC-V LLVM/Unicorn，先检查本机已有工具；没有时记录为阻塞，不要伪造验证结果。
- 输出应可脚本化：JSON 到 stdout，诊断到 stderr，退出码稳定。

## 参考快照中最重要的位置

| 需求 | 参考位置 |
|---|---|
| 功能/能力矩阵 | `reference/mm3a-studio/docs/FEATURE_TREE.md` |
| 硬件协议权威规范 | `reference/mm3a-studio/docs/HARDWARE_PROTOCOL_SPEC.md` |
| 固件构建/仿真命令 | `reference/mm3a-studio/firmware/README.md` |
| 三档 profile 配置 | `reference/mm3a-studio/firmware/patches/profiles/` |
| 已编译补丁 bundle | `reference/mm3a-studio/firmware/patches/bundles/` |
| RV32IMC 汇编补丁 | `reference/mm3a-studio/firmware/patches/src/` |
| `.fot` 容器/补丁器 | `reference/mm3a-studio/crates/mm3a-fot/`、`reference/mm3a-studio/firmware/tools/` |
| BLE OTA 状态机 | `reference/mm3a-studio/crates/mm3a-fot/src/ota.rs` |
| HID 原生传输 | `reference/mm3a-studio/crates/mm3a-transport/src/native_hid.rs` |
| 真机安全边界 | `reference/mm3a-studio/SECURITY.md`、`reference/mm3a-studio/docs/REAL_DEVICE_VERIFICATION_SOP.md` |
| 早期研究交接 | `docs/PRIOR_RESEARCH_HANDOFF.md`（部分结论已被新项目修正） |

## 完成标准

- 每个新工具都有可复现命令、退出码、JSON 示例和单元测试。
- 固件构建能从官方 1.2.5 + 自有 profile 生成可复现的 `.fot`；不把官方二进制纳入 Git。
- 每个新 profile 经过静态锚点检查、不可变区检查、完整性重算与可用的仿真门禁；未运行的检查必须明确标注“未运行”。
- 在与真实设备交互前，先完成 Gate 0 的传输探针设计或离线 mock 测试；实际刷写与兼容性结论必须来自用户授权的实机测试，不能编造。
- 更新 `HANDOFF.md` 和 `docs/TASKS.md`，记录做了什么、证据在哪里、还剩什么。
