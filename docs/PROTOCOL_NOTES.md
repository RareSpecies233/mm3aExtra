# 协议与固件速查

本文件是接手 Agent 的索引，不是替代上游权威规范。精确字节与错误码以 `reference/mm3a-studio/docs/HARDWARE_PROTOCOL_SPEC.md` 和反汇编报告为准。

## 1. 设备与接口

- USB：`VID 0x35D8`，`PID 0x012E`。
- 接口：UAC1 AudioControl、UAC1 AudioStreaming、HID（HID 有中断 IN `0x82` 与 OUT `0x02`，最大包 64 B）。
- 原厂 HID Report Descriptor 95 B；关键 Report ID `0x4B` 输入/输出各 63 B（加报告 ID 后 64 B），`0x54` 同构。
- 原厂 HID 输入 Report `0x4B` 在描述符中声明为 `Const`（`81 03`），输出为 Data。旧实测中 macOS IOKit 收不到其输入报告，Chrome WebHID 可以。
- HID 协议帧（`0x4B`）：`[reportId][OP][CMD][LEN][payload 0..60][padding]`，OP `0x01` 写、`0x80` 读；无帧序号/校验和，单进程独占。
- UAC1：bcdADC 1.0，24-bit/96 kHz；原厂 `Feature Unit ID=2` 被描述符生成器移除。

## 2. UAC1 音量与主音量

- Module A 将描述符生成器从 21 B 无 FU 链切换到已有 31 B 链：
  - `XCOD+0xC798`：`IT 1 → OT 3`，无 Feature Unit。
  - `XCOD+0xEC9C`：`IT 1 → FU 2 (bmaControls=0x03) → OT 3`。
- 13 B 原地补丁范围：`XCOD+0xC58A..0xC62A`，配置描述符 193 B → 203 B。
- UAC1 SET_CUR → `0x1000CE36 → 0x1000C028 → 0x10021020`（`bsp_set_volume`）→ `SYS+0x05 = 0x4E4F1`（0..16）→ `0x14300` Q15 增益斜坡；在 I2S DMA TX 前逐样本应用。
- 执行芯片是 BT8961B，不是 ACM8625S；ACM8625S 的数字音量保持固定。
- 17 档映射：`0..16`，约 `-45.0..0.0 dB`；UAC1 的 dB 请求会在固件侧量化成档位。
- `HID 0x24` / BLE `F31 op 0x04` 是 `v2-full` 的私有主音量入口，最终调用同一个 `0x10021020`；它们不是 UAC1 协议本身。
- 旧研究的 DSP `PRE_GAIN` 是另一个对象：`0x24FF2..0x24FF3`，`1/60 dB`，HiFi4 自定义 PEQ 路径，仅 `EQ_ACTIVE=0x3F` 时生效；不是主音量。

## 3. 自动休眠/关机路径

- 1,139 s 无信号待机：XCOD `0x0038DE`。
- 180 s 蓝牙断连关机：XCOD `0x01E92C`。
- 9,000 s 开机自动关机：XCOD `0x024C6E`（`OFF_DEFAULT`）。
- `v2-lite` 的静态 no-idle 直接 NOP/绕过这些路径；不占用 `R0` 动态门控。
- 手动关机、实体按键、USB/BLE 电源命令仍应可用；禁用的是自动路径。
- 原厂 `HID 0x2E` 仅临时关机定时，不能控制 1,139 s 无信号待机；读回有 E-08 bug。

## 4. 灯光与遥测

- 实时 VU：L `*(u16*)0x14366`，R `*(u16*)0x1436A`，合计 `*(u16*)0x14368`，范围 16-bit。
- 采样率：`*(u8*)0x4E53E`（`SYS+0x52`）；`0=48k`、`1=44.1k`、`10=96k`、`11=88.2k`。
- `HID 0x25`（`v2-full`）：`LEN=2..6`，`[mode,bri,R?,G?,B?,persist?]`；`mode=0` 原厂色，`1` 自定义 RGB，`2` VU 律动；`bri=0` 全黑。亮度 0..255；显式 `persist`。
- `HID 0x26`（`v2-full`）：只读；`LEN=0` 或 `in[4]∈{0,1}`；`page=0` 24 B 核心快照；`page=1` VU/BT/采样率遥测；`page>=2` 拒绝。
- `HID 0x3B`（`v2-full`/`v2-debug`）：只读，14 B VU/BT/采样率遥测；`v2-full` 实现位于 `module_v21_ext.S`。
- 亮度缩放钩子：XCOD `0x0285B8`（`v2_led_filter_commit`）。建议只取亮度分支，不要把 RGB/VU 律动一起带入 `v2-mini`。

## 5. HID 命令速查

| CMD | 名称 | 原厂 1.2.5 | v2 相关 | 本项目用途 |
|---|---|---|---|---|
| `0x01` | EQ_SAVE_FLASH | No-op | 真实显式提交 | 官方 App 保存/兼容性 |
| `0x04` | OFFSET_SAVE_FLASH | No-op | 真实显式提交 | 官方 App 保存/兼容性 |
| `0x05` | 清蓝牙配对并关机 | 有 | 保留 | 禁止由日常工具发送 |
| `0x09` | PEQ_BAND | 8 段，触发条件会写 Flash | 原厂/`v2-lite` 8 段；`v2-full` 18 段 | 不纳入 `v2-mini` |
| `0x0F` | EQ_ACTIVE | 写并触发保存 | `v2` 可延后到显式保存 | 兼容性测试用 |
| `0x23` | PRE_GAIN | 每次变动写 Flash | 仅 RAM，显式保存才落盘 | 兼容性测试用 |
| `0x24` | MASTER_VOL（私有） | No-op | `v2-full` | 不纳入 `v2-mini` |
| `0x25` | LED_CTRL（私有） | No-op | `v2-full` | 亮度 |
| `0x26` | STATUS_SNAPSHOT（私有） | No-op | `v2-full`/`v2-debug` | 快照、遥测 |
| `0x2D` | INPUT_SOURCE | No-op | `v2-lite`+ | 非必需（可能随 lite 附带） |
| `0x2E` | OFF_TIMER | 有，读回 bug | 修复版 | 不使用 |
| `0x30` | LR_REVERSE | GET bug，SET 不生效 | 修复版 | 非必需（可能随 lite 附带） |
| `0x39` | AUTO_SLEEP | 被忽略 | `v2-full` 动态开关 | `v2-mini` 不实现 |
| `0x3B` | VU_TELEMETRY（私有） | No-op | `v2-full`/`v2-debug` | 可选快速遥测 |
| `0x3A` | 有线 USB OTA（私有实验） | — | 禁止/未发布 | 禁止 |
| `0x3D`/`0x3E` | 声学校准/调试（私有） | — | `v2-full`/`v2-debug` | 不纳入 |

## 6. 蓝牙与 OTA

- 蓝牙服务：GAIA `00001100-...`（写 `1101` / 通知 `1102`）与升级服务 `FF12`（`FF14` 通知/`FF15` 写）。
- 原厂 `F5`（`0x0A`）：8 段 PEQ/预设；`0x0A05` 读 60 B，`0x0A06` 写 PEQ+PreGain。
- 原厂 BLE `F5 0x0A06` 在写到索引 7 /末尾时自动写 Flash。`v2-full` 改成纯 RAM，由 `F31 op 0x10` 显式保存——官方手机 App 不会发 F31，可能保存失败。因此 `v2-mini` 保留原厂 F5 语义。
- 原厂 `F14` 提示音持久化，`F16` LDAC，`F24` 远程关机，`F30` L/R（RAM）。
- OTA 仅 BLE FF15：
  - `CC AA 55 EE 12 19 E4` → `91 00 01` → `91 00 01 40 00`；
  - Start `91 01 02 40 00 <token LE>`；
  - 1,674 × 512 B；终块 ACK `90 8B FF`；
  - 收到终块后保持 ≥5 s；首次从原厂刷入可能需要长按 2–3 s 开机。
- `v2` 的 Module D 改提交后 3,000 ms 延迟为 250 ms，且保护 iCache 解锁竞态；只对已运行 `v2` 的后续升级有效。
- 有线 USB OTA（HID `0x3A` / MSC `0xF0`）没有发布，没有已验证恢复路径，禁止启用。

## 7. 已知文档矛盾与实施注意事项

- 旧研究：IOKit 无法读原厂 HID 输入报告；上游 Rust：`hidapi::read_timeout` 可读。尚未定论，先做 Gate 0 探针。
- README 宣称 `v1.0.0`/真机验证，但核查时无 release/tag、签收表关键字段为空；不要把这些宣称当作验收证据。
- “零磨损”只指编辑期间不写 Flash；显式保存、持久化亮度、其他配置保存仍写 Flash。
- “回滚”只在设备仍可启动并建立 BLE 时成立；不是救砖。
- 现有 `v2-full` 的 BLE F5 改写与官方手机 App 不兼容；不要直接套用。
- 现有三档 profile ID 与检测逻辑硬编码；新档位必须单独注册。

## 8. 参考索引（都在本仓库 reference 目录内）

- `reference/mm3a-studio/docs/HARDWARE_PROTOCOL_SPEC.md`（协议/地址权威规范）
- `reference/mm3a-studio/docs/FEATURE_TREE.md`（功能与兼容边界）
- `reference/mm3a-studio/firmware/README.md`（构建/仿真命令）
- `reference/mm3a-studio/docs/research/reports/04-firmware-hid-uac-gaia-re.md`（UAC1/HID/Flash 磨损）
- `reference/mm3a-studio/docs/research/reports/05-firmware-audio-dsp-acm8625s-re.md`（主音量 vs PRE_GAIN）
- `reference/mm3a-studio/docs/research/reports/11-unified-firmware-v2-blueprint.md`（v2 全文与优先级）
- `reference/mm3a-studio/docs/research/ARCHITECTURE_DECISIONS.md`（ADR-001..008 与自相矛盾披露）
- `reference/mm3a-studio/SECURITY.md`（刷机红线）

