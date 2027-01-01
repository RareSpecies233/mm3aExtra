# 固件获取、修改、验证与刷写流程

本文件给接手 Agent 和操作者使用。命令是流程说明，不代表当前已执行。涉及真实设备的步骤必须得到用户当次明确授权。

## 0. 基线

- 设备：MM3A，`VID 0x35D8` / `PID 0x012E`，BT8961B（RV32IMC）+ 双 ACM8625S。
- 官方基线：1.2.5，857,088 B。
- SHA-256：`e5e65eb57442ca1118b0a94057cb71356153391c5880666329cc04fe9c74a95e`。
- 官方 URL：`https://cdn.moondroplab.tech/ota-config-file/SUt5OPW3Gc9Ami4Xk2Kr6.fot`。
- 上游参考：`reference/mm3a-studio/`（HEAD `746bfde` 快照）。

## 1. 获取与初检官方基线

```bash
python3 tools/fetch_official_firmware.py
```

默认写入 `firmware-cache/MM3A-1.2.5.fot`。脚本会校验大小、SHA-256、`FOT\0`、Boot Tag `QUEN`、ROM Product ID `0xC6A3A868`。

也可调用上游检查器（只读）：

```bash
python3 reference/mm3a-studio/firmware/tools/mm3a_fot_tool.py inspect \
  firmware-cache/MM3A-1.2.5.fot
```

原始官方 `.fot` 禁止提交到 Git。当前 `firmware-cache/` 已被 `.gitignore` 忽略。

## 2. 理解现有三档

现有 profile 位于：

- `reference/mm3a-studio/firmware/patches/profiles/v2-lite.toml`
- `reference/mm3a-studio/firmware/patches/profiles/v2-full.toml`
- `reference/mm3a-studio/firmware/patches/profiles/v2-debug.toml`

对应 bundle：

- `reference/mm3a-studio/firmware/patches/bundles/v2-lite.json`
- `reference/mm3a-studio/firmware/patches/bundles/v2-full.json`
- `reference/mm3a-studio/firmware/patches/bundles/v2-debug.json`

现有档位与本项目需求：

| 需求 | 原厂 1.2.5 | v2-lite | v2-full | v2-mini 计划 |
|---|---|---|---|---|
| 系统原生 UAC1 音量 | 无 | 有 | 有 | 有 |
| 禁用所有自动休眠 | 无（仅有限关机定时） | 静态 no-idle | 动态可开关 | 静态 no-idle |
| LED 亮度 0..255 | 无 | 无 | 有 | 有（仅亮度） |
| 快照 / VU / 采样率 | 无 | 无 | 有 | 有（只读） |
| 18 段 PEQ | 无（原厂 8 段） | 8 段 | 18 段 | 不启用 |
| BLE F5 持久化语义 | 原厂自动保存 | 同原厂 | 需 F31 保存 | 保持原厂 |

上游现有构建器可直接复现现有三档。不要把 `v2-full` 直接交给只想要最小功能且要求官方 App 兼容的用户，原因见 `HANDOFF.md`。

## 3. 构建现有三档（参考基线，不是最终 v2-mini）

在 `reference/mm3a-studio/` 中，完整命令见 `firmware/README.md`。典型命令：

```bash
python3 firmware/tools/build_patch.py \
  --profile firmware/patches/profiles/v2-lite.toml \
  --baseline /path/to/MM3A-1.2.5.fot \
  --out /tmp/v2-lite.fot \
  --manifest-out /tmp/v2-lite.build.json
```

构建器会调用 RISC-V LLVM 工具链（`clang`/`ld.lld`/`llvm-objcopy`），执行六重静态门禁，解密官方明文 XCOD、应用补丁、重新加密并重算容器逐级 CRC。它不会修改官方基线文件。

## 4. 新增 v2-mini：必须先完成的代码工作

这不是复制一个 TOML 就结束。至少要处理：

1. **Profile 配置**：在自有工作区建立 `v2-mini` 的 TOML，选择启用模块与汇编源；不要直接使用 `v2-full` 的模块全集。
2. **Profile ID**：在 `firmware/baselines/manifest.json` 的 `nvramLayout.profileIds` 增加独立 ID（例如 4 → `v2-mini`）。不要在旧 ID 上挂新名称。
3. **Bundle**：生成并保存 `v2-mini.json`，其中包含每个补丁块的期望原字节、补丁字节、锚点与所需洞位；不要手工改 bundle 而不改源码。
4. **Rust 补丁器**：上游 `crates/mm3a-fot/src/patcher.rs` 只内嵌三档 bundle、只识别三档；需加入 `v2-mini` 或让本仓库工具只走自有构建路径。
5. **Profile 检测**：修改 `detect_fot_profile_from_bytes` 或本仓库自己的检测逻辑。检测不能只凭 SHA-256，因为每个修改版哈希都不同。必须区分 stock / v2-lite / v2-full / v2-debug / v2-mini / unknown。
6. **OTA 目标类型**：上游 `OtaTargetProfile`、检测结果、前端 DTO/类型、列表均只含三档。如果沿用上游 OTA 向导，需全链路添加 `v2-mini`；否则使用本仓库独立刷写器并禁止上游向导误刷。
7. **能力检测**：设备运行时如何判定自己运行的是 `v2-mini`？建议使用只读 HID 能力探测或快照中的标识，不要只依赖容易相同的 HID 回复。若新增能力位，必须给官方 App 留出忽略未知位/未知命令的空间。
8. **文档与测试**：profile 列表、bundle 对照、静态门禁、构建/验证测试、兼容矩阵都必须更新。

### 4.1 功能来源建议

| 功能 | 可复用部分 | 注意 |
|---|---|---|
| UAC1 音量 | `v2-lite` Module A：`module_a_uac1_fu2`，13 B 原地补丁 | 必须保留原厂 17 档与主音量执行路径；不要触碰 DSP `PRE_GAIN` |
| 静态禁休眠 | `module_b_ram_sleep.S` 的 `#else`（非 FULL）分支 | 覆盖 1,139 s、180 s、9,000 s 三条路径；不提供 App 开关 |
| 亮度 | `v2-full` 的 `v2_led_filter_commit` 仅取亮度部分 | 避免带入 RGB、VU 律动；需要设计最小 NVRAM 持久化 |
| 快照/遥测 | `v2-full` 的 `0x26`/`0x3B` 相关函数 | 需检查对 `v2_cfg` 的依赖，剥离 18 段 PEQ、动态休眠等字段 |
| 官方兼容 | 原厂 HID/BLE 处理与 8 段 F5 | 不要启用 `module_peq_18band` 对 `0x0A06` 的改写；不要加 BLE F31 |

## 5. 验证流程

### 5.1 静态门禁（每包必须）

- 官方基线精确大小与 SHA-256；
- `FOT\0`、Boot Tag `QUEN`、ROM Product ID `0xC6A3A868`；
- 所有补丁锚点 `expectBytes` 匹配；
- 代码洞在原始明文 XCOD 中全零；
- 补丁范围不重叠、不越过洞位；
- 不可变区域（boot loader、boot header、INFO、region table 之外不必要区域）未变化；
- 重打包后容器 DERE 校验、扇区 CRC、聚合 CRC、头部/镜像头一致；
- 构建产物长度严格等于 `857,088 B`。

### 5.2 仿真（有环境时必须跑）

上游提供 Unicorn RV32IMC 验证与大块往返用例。运行前先检查环境；缺依赖要写 `skipped`，不能把未跑当通过。可参考上游 `firmware/README.md` 的 `MM3A_OFFICIAL_FW_DIR=...` 命令。

### 5.3 原厂 App 兼容性

- 官方 Hub 网页（USB HID）：原厂功能读写与保存；
- 官方手机 App（BLE）：特别注意 `F5` 8 段 PEQ 保存后重启是否保留；
- 不得用私有 F31 要求官方 App 才能正常保存。

## 6. 刷写流程（仅 `mm3a-fw firmware flash`，用户授权后）

### 6.1 准备

- 两份镜像：待刷的修改版 `.fot`、官方 1.2.5 回滚 `.fot`；
- 音箱切到稳定蓝牙模式；
- **拔掉 USB-C 线**（BLE OTA 环境规则；减少 USB 干扰与并发）；
- 稳定交流供电，关闭官方网页/手机 App/其他 BLE 工具；
- `--dry-run` 先演练完整预检，不提交。

### 6.2 BLE FF15 协议要点

1. Auth：`CC AA 55 EE 12 19 E4`（7 B，无设备回复）。
2. Version Query：`91 00 01` → 期望 `91 00 01 40 00`。
3. Start：`91 01 02 40 00 FF FF FF FF`（9 B）→ 14 B 回复，包含 cursor/block/peer_limit/ready；默认要求 fresh session。
4. 1,674 × 512 B 分片，`seq` 从 2 开始按分片递增；每块等待 ACK `90 <blk_seq> <status>`。
5. 终块精确 ACK `90 8B FF`；随后保持连接 **至少 5 秒**，不可主动断开。
6. 错误码（`0x01` 同版本、`0x03` 头损坏、`0x0B` 读回 CRC、`0x40` 序列错误等）必须停下，不重试盲刷。

实现可参考 `reference/mm3a-studio/crates/mm3a-fot/src/ota.rs` 与 `reference/mm3a-studio/apps/studio/src-tauri/src/services/ota_service.rs`。

### 6.3 首次刷入 vs 后续升级

- 原厂 1.2.5 首次刷入自定义镜像：仍走原厂 OTA 路径；提交后可能蓝灯待机，需长按旋钮约 2–3 秒开机。
- 已在 `v2` 上：`v2` 的 Module D 可将提交后复位延迟缩短至 250 ms 并自动复位；这是后续 `v2→v2` 的保护，不是首次刷入的普遍保证。
- 回刷官方 1.2.5：走同一 BLE OTA；回滚成功也只在设备仍可启动并广播 BLE 时成立。

### 6.4 硬边界

- `XCOD` 单 Bank 原地擦写；中途断电、BLE 异常、坏补丁都可能导致不可恢复的硬砖。
- 没有已验证的有线 USB/UART/Mask ROM 救砖方案。
- 原厂 1.2.5 回滚包不能救无法启动的设备。
- 不要把“有回滚包”说成“随时可无损恢复”。

## 7. 推荐实施顺序

1. Gate 0：只读传输探针；
2. `mm3a-fw fetch/inspect/diff` 与测试；
3. `v2-mini` 模块边界、profile 注册、bundle；
4. 离线构建与静态/仿真验证；
5. `mm3a-usb` 只读命令；
6. 亮度写入与持久化；
7. `mm3a-fw flash --dry-run` + mock；
8. 仅在用户明确授权后进行真机 OTA 与官方 App 兼容测试。

