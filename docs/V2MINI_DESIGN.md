# v2-mini 最小自定义固件设计

> 状态（2027-01-01）：离线构建 + 静态门禁 + 专用 Unicorn 仿真通过；**已通过 BLE FF15 实机刷写并完成刷后 USB 只读 Gate 0**（`0x26 page=0/1` 回包、`status` 识别 `V2Mini`）。亮度写入/持久化、官方 App 兼容性与长时禁休眠尚未验证。
> 产物在本地 `artifacts/v2-mini/v2-mini.fot`（Git 忽略），不得提交。

## 1. 身份与来源

| 项 | 值 |
|---|---|
| profile | `v2-mini` |
| `v2_profile_id` | `4`（独立新 ID，不复用 1/2/3） |
| manifest 登记 | `firmware/baselines/manifest.json` → `nvramLayout.profileIds["4"] = "v2-mini"` |
| 基线 | 官方 `1.2.5`，857,088 B，SHA-256 `e5e65eb57442ca1118b0a94057cb71356153391c5880666329cc04fe9c74a95e` |
| 构建输入 | `firmware/patches/profiles/v2-mini.toml` + `firmware/patches/src/module_mini.S` + 复用的上游模块源 |
| 本次产物 | 857,088 B，SHA-256 `21818b1469f7448a9ebd3967dc312aa182bc7d108a89bf3cd36cd94285e0dc42` |
| 规模 | 48 个补丁块，实际改动 1,414 B（洞内 1,303 B + 洞外原地钩子 111 B） |
| 工具链（实际使用） | Homebrew LLVM 22.1.8（clang / ld.lld / llvm-objcopy / llvm-objdump） |

产物哈希与 LLVM 版本有关；复核必须用 `mm3a-fw verify` 从同一基线与内嵌 bundle 做逐字节重建。

## 2. 模块边界

`v2-mini.toml` 是**独立 profile**（不继承 v2-lite/full/debug），只编译以下源：

| 源 | 作用 | 占用的洞位/钩子 |
|---|---|---|
| `module_b_core.S`（非 FULL 分支，加 `V2_ENABLE_MINI` 标志清理） | `0x01/0x04/0x09` Flash 磨损门控；`v2_cfg` 冷启加载与保存；`v2_crc8` | C2；钩子 `msg794_flash_wear_guard`、`boot_nvram_load` |
| `module_b_hid.S`（非 FULL 分支） | HID 低层分发：0x09 透传原厂、`0x01/0x04` 置提交请求、其余回原厂 | C1；钩子 `hid_low_dispatch` |
| `module_b_ram_sleep.S`（非 FULL 分支） | 静态禁用 1,139 s 无信号待机、180 s BT 断连关机、9,000 s 自动关机 | 钩子 `sleep_tick_gate`、`bt_disconnect_timeout`、`0x024C6E` c.nop |
| `module_d_ota.S` | OTA 断连保护（Module D） | C3；OTA 相关钩子 |
| `module_pop_guard.S` | 切源/重初始化防爆音保护（沿用 v2-lite 基线） | C18、C19；多个 pop 钩子 |
| `module_mini.S`（mm3aExtra 自有） | HID 0x25 亮度、HID 0x26 快照/遥测、WS2812B 亮度过滤、配置标志清理配合 | C6（HID/过滤）、C13（快照/VU 填充）；钩子 `hid_jt_25_led_ctrl`、`hid_jt_26_status_snapshot`、`led_ws2812b_filter` |
| `v2-lite.toml` 的 10 块 Module A 静态补丁（复制到 v2-mini.toml） | 13 B 原地 UAC1 FU ID=2 恢复 | 锚点 `uac1_fu2_cfg_descriptor` 内 10 处 |

实际声明并允许写入的洞位：`R1`（零初始化 v2_cfg RAM 镜像，保持全零）、`C1`、`C2`、`C3`、`C6`、`C13`、`C18`、`C19`。
其余洞位（含 `C7/C10/C15`、`R0/R2`、`C5`、`M1..M5`、`C8/C9/C11/C12/C14/C16/C17`）在产物中保持全零（专用 Unicorn 静态边界覆盖部分，`apply_patch_bundle` 检查其余）。

**明确未启用**：18 段 PEQ（`module_peq_18band.S`）、BLE F31（`module_c_gaia_f31.S`）、
`module_nvram_ext.S`、`module_v21_ext.S`、`mm3a_switch_*.S`（输入源切换、L/R、keepalive）、
`module_b_shared.S`（HID 0x30 修复）、`module_debug.S`。因此：

- 不改写 BLE `F5 0x0A05/0x0A06` 保存语义（静态测试断言这两个锚点仍为原厂字节）；
- 不提供动态休眠开关、自定义 RGB、VU 律动、HID 0x24 私有主音量、0x29/0x2A、0x2D/0x30、0x39、0x3B/0x3C/0x3D/0x3E；
- 不提供任何有线 OTA（0x3A / 0xF0 在构建器与 bundle 门禁中永久禁止）。

## 3. 保留并继承的功能

- **系统原生音量**：Module A 的 10 块补丁把 UAC1 配置描述符从 21 B 无 FU 链切到 31 B 的 `IT 1 → FU ID=2 → OT 3`（193 B → 203 B），17 档（0..16）主音量经 BT8961B I2S 前执行；不使用 DSP `PRE_GAIN`。
- **静态禁用自动休眠/关机**：`V2_ENABLE_FULL` 未定义，`module_b_ram_sleep.S` 走 `#else` 静态分支；不占用 R0，也不提供 App 开关。手动关机/按键不受该静态补丁影响。
- **Flash 提交门控**：保留 `0x01/0x04` 置提交请求、`0x09` 透传及 `v2_msg794_guard`（未请求时只 RAM 生效）。
- **OTA 断连保护 / 防爆音**：沿用 v2-lite 的 Module D 与 Pop Guard。

## 4. v2_cfg 与 NVRAM

`v2_cfg_t` 位于 NVRAM **Page 0** `0xC0..0xCF`（16 B），冷启时由 `v2_cfg_boot_load` 读到 RAM 镜像
`0x2BBE0..0x2BBEF`（XCOD 洞位 R1 对应区域在静置镜像中保持全零）。

| 偏移（cfg 内） | 大小 | 字段 | v2-mini 行为 |
|---:|---:|---|---|
| 0 | 2 | magic `0x3256` | 校验，不匹配则默认初始化 |
| 2 | 1 | schema_ver `1` | 校验 |
| 3 | 1 | flags | **仅在 RAM 中保留 `LR_REVERSE(0x01)`**；其余位清除、不回写 Flash |
| 4 | 2 | sleep_timeout_sec | 原样保存在 RAM，v2-mini 静态禁休眠故不生效；snapshot 仍上报原值 |
| 6 | 1 | led_brightness | 0..255；默认 `0xFF`；HID 0x25 读写；`persist=1` 才落盘 |
| 7..9 | 3 | custom_rgb | 保留读取值用于 GET 回显；v2-mini 不启用自定义 RGB/律动，亮度过滤只缩放原厂状态色 |
| 10 | 1 | boot_default_source | 原样保存/上报，无覆盖钩子，不应用 |
| 11..14 | 4 | reserved | 默认 0 |
| 15 | 1 | crc8 | CRC-8/SMBUS（poly 0x07，init 0）覆盖前 15 B；保存时由 `v2_cfg_save_sync` 重算 |

- 空/损坏/CRC 错的 NVRAM：使用默认值（magic `0x3256`、ver 1、flags 0、sleep 0、亮度 255、RGB 10/10/10、boot_src 0xFF），**零 Flash 写入**。
- 从旧 v2-full 残留 NVRAM 启动：只保留 LR_REVERSE，RAM 中清掉 AUTO_SLEEP / LED 模式位 / PROMPT_MUTE / BOOT_OVR / USB_KEEPALIVE，**不回写**。
- 亮度持久化：`HID 0x25` SET `persist=1` → 写 RAM `0x2BBE6` → 调 `stock_led_update` → `v2_cfg_save_sync` 写 Page0 0xC0..0xCF。`persist=0` 只改 RAM 并立即生效，不产生 Flash 写。
- 未决：复用既有 `v2_cfg` 字节是本阶段选择；未新增独立 NVRAM 字段。

## 5. HID 线协议（Report ID `0x4B`，固定 64 B 报告）

通用帧：`[0x4B][OP][CMD][LEN][payload LEN B][0x00 padding]`；GET `OP=0x80`，SET `OP=0x01`。
无帧序号/校验和；SET 成功无 ACK（与原厂/上游私有命令一致），GET 回复 64 B 报告、头部 `LEN` 为有效载荷长度。
非法帧与原厂未知命令一样**静默不回复并回到原厂返回路径**（不改变任何状态）；上层 CLI 看到的是读超时（退出 3），不伪称“不支持”。

### 5.1 `HID 0x25` LED_CTRL（仅亮度子集）

- **GET**：`4B 80 25 00` → 头部 `4B 80 25 05`，payload 5 B：`[mode=0(Stock), bri(0..255), r, g, b]`。
  `r,g,b` 是 `v2_cfg.custom_rgb` 的只读回显（默认 `0A 0A 0A`）；mode 恒为 0，不实现 CustomRgb(1)/VuRhythm(2)。
- **SET**：只接受 `LEN=6` 的 payload `[mode, bri, r, g, b, persist]`：
  - `mode` 必须为 `0`（Stock）；`r=g=b=0`（不允许自定义 RGB）；`persist ∈ {0,1}`；
  - `bri` 为任意 `u8`（0 表示全黑/熄灭，255 表示原始最大亮度）；
  - 任一条件不满足：零副作用拒绝，不回包；
  - 通过：写 `v2_cfg.led_brightness` → `stock_led_update` 立即应用 → 仅 `persist=1` 调 `v2_cfg_save_sync`（写 NVRAM）。
- CLI 固定发送：`4B 01 25 06 00 <bri> 00 00 00 <persist>`；写入后发一次 GET 回读确认亮度。SET 本身不等待“ACK”。
- 持久化/回读：`--persist` 后 GET 立即返回新值；复位后由 `v2_cfg_boot_load` 恢复（Unicorn 已仿真冷启恢复，实机未测）。

### 5.2 `HID 0x26` STATUS_SNAPSHOT（只读）

- **仅 GET**（SET 一律静默拒绝）。请求：page0 用 `4B 80 26 00`（也接受 `LEN=1, payload[0]=0`）；
  page1 用 `4B 80 26 01 01`。
- 响应固定 64 B 报告，头部 `4B 80 26 18`，payload 24 B：

**page=0（原子核心快照）**

| p 偏移 | 字段 | 说明 |
|---:|---|---|
| 0 | `v2_magic_ver` | `0x20` |
| 1 | `profile_id` | `4`（v2-mini） |
| 2 | `source` | `*(u8*)0x4E557` |
| 3 | `internal_mode` | `*(u8*)0x4E4C0` |
| 4 | `master_volume` | `*(u8*)0x4E4F1`（0..16） |
| 5 | `muted` | `*(u8*)0x4E575` bit1（值 0x02） |
| 6 | `eq_preset` | `*(u8*)0x4E4F4`（0..5/0x3F） |
| 7..9 | `pre_gain_60th` | `0x24FF2..0x24FF3` 原样两字节（BE i16，1/60 dB） |
| 9 | `lr_reverse` | `*(u8*)0x4E551` |
| 10 | `v2_flags` | 已被 boot 清理的 RAM flags（v2-mini 只会为 0 或 0x01） |
| 11..13 | `sleep_timeout_sec` | v2_cfg u16 LE（仅上报；不生效） |
| 13 | `led_brightness` | v2_cfg（0..255） |
| 14..17 | `custom_rgb` | v2_cfg 三个字节（只读保留） |
| 17 | `sample_rate_cls` | `*(u8*)0x4E53E`（0/1/10/11） |
| 18 | `ldac_hires` | `*(u8*)0x4E53B` |
| 19 | `prompt_tone_muted` | `*(u8*)0x4E54C` |
| 20 | `boot_default_source` | v2_cfg |
| 21 | `led_state` | `*(u8*)0x4E547` |
| 22 | `awake` | `*(u8*)0x4E55A` |
| 23 | `active_boot_slot` | `*(u8*)0x14490` |

**page=1（VU/采样率/BT 只读遥测）**

| p 偏移 | 字段 | 说明 |
|---:|---|---|
| 0 | magic | `0x21` |
| 1 | page | `0x01` |
| 2..4 | `left_peak` | `*(u16*)0x14366` LE，原始 0..65535 |
| 4..6 | `right_peak` | `*(u16*)0x1436A` LE |
| 6..8 | `average_peak` | `*(u16*)0x14368` LE |
| 8 | `sample_rate_cls` | `*(u8*)0x4E53E` |
| 9 | `clipping` | bit0=左声道峰值 ≥ 0xFE00，bit1=右声道峰值 ≥ 0xFE00 |
| 10 | `bt_state` | 原厂 `stock_bt_conn_state` 返回值 |
| 11 | `max_peq_bands` | **0**（无 18 段 PEQ 能力） |
| 12..14 | `ext_cap_bits` | **0x0000**（无扩展能力位） |

- `page >= 2`：静默拒绝，不回包、不改状态。不会把 page0/page1 宣称为同一时刻采集。
- **不实现 `HID 0x3B`**；仅 `0x26 page=1` 提供遥测。`0x3B` 读请求落到原厂路径无回复（超时）。

### 5.3 WS2812B 亮度过滤（`0x0285B8` 钩子）

原钩子（`jal ra, ...`）改为 `jal ra, v2_mini_led_filter_commit`。仅缩放原厂颜色三字节
`0x14344(B)/0x14348(G)/0x1434C(R)`：`out = (in * factor) >> 8`，其中 `factor = bri==0 ? 0 : bri+1`；
随后调用 `stock_led_rgb_commit` 并**立即恢复原始未缩放值**，避免多拍指数衰减。
忽略 flags 中的 RGB/VU 模式位（即使旧 NVRAM 残留），不读自定义 RGB。`bri=0` 时输出 `(0,0,0)`。

## 6. 与官方 1.2.5 的语义差异

| 功能/命令 | 官方 1.2.5 | v2-mini |
|---|---|---|
| UAC1 Feature Unit ID=2 / 17 档主音量 | 无（描述符生成器移除 FU） | 有（Module A 13 B + 203 B 描述符） |
| 1,139 s 无信号待机 / 180 s BT 断连关机 / 9,000 s 自动关机 | 原厂路径 | 静态禁用（三条路径） |
| 手动关机/按键/清配对 | 有 | 保留（日常 CLI 禁止调用） |
| `HID 0x09` PEQ | 8 段，部分写入触发 Flash | 透传原厂（仍 8 段、触发语义由原厂+磨损门控决定） |
| `HID 0x01/0x04` | No-op | 置 `v2_flash_commit_req` 并在 0x794 统一提交（磨损门控） |
| `HID 0x25` | No-op（不回复） | 仅亮度 GET/SET 子集（见 §5.1） |
| `HID 0x26` | No-op（不回复） | page0/page1 只读（见 §5.2） |
| `HID 0x24/0x29/0x2A/0x2D/0x30/0x39/0x3B/0x3C/0x3D/0x3E` | No-op 或原厂有限行为 | 不实现扩展；0x30/0x2D 等保持原厂行为，不宣称修复 |
| BLE `F5 0x0A06` 保存 | 索引 7 触发 Flash | **不变**（未编译 18 段模块，未改 F5 锚点） |
| BLE `F31` | 不支持 | 不支持（无 F31 分发/无私有 FSAVE） |
| `HID 0x3A` / MSC `0xF0` 有线 OTA | 不存在/禁止 | 永久禁止，未编译 |

## 7. 验证证据（本仓库实际运行）

1. `build_patch.py --validate-profiles`：4 份 profile 通过（含 v2-mini：48 块 / 1,414 B）。
2. `mm3a-fw firmware verify artifacts/v2-mini/v2-mini.fot --unicorn --json`：
   - 容器完整性、自官方 1.2.5 起六重静态门禁、与内嵌 bundle 逐字节重建一致；
   - 专用 Unicorn 用例 **M-01..M-07 全部 PASS**（脚本 `firmware/tools/mm3a_mini_unicorn_verify.py`）：
     - M-01 UAC1 FU2 203 B 描述符 + 17 档 EP0 音量；
     - M-02 静态禁休眠：静音 tick 不进 standby、BT 断连路径 a4=-1、9,000 s 钩子为 c.nop；
     - M-03 HID 0x25：GET 固定响应、默认 SET 只改 RAM/不写 NVRAM、persist SET 写入并通过 CRC 回读、5 种非法帧零副作用拒绝、亮度 0 接受；
     - M-04 HID 0x26：page0 完整 24 B 字段、page1 VU/采样率/BT/clip、page>=2 与 SET 拒绝、`max_peq_bands=0/ext_cap=0`；
     - M-05 亮度过滤：bri 0/1/128/255 × flags 0/0x04 共 8 组缩放正确且返回后恢复原始 RGB；
     - M-06 冷启：空 Flash 默认亮度 255、旧 NVRAM 合法 CRC 恢复亮度 77/时间 60 且 flags 仅留 LR_REVERSE、损坏 CRC 降级，全部启动零写入；
     - M-07 21 个排除功能锚点保持原厂字节。
3. 仿真抓到并已修复的两个缺陷：快照 `muted` 右移位数误写为位掩码 2（应为 1）；冷启标志清理误用相对 `V2_RAM_HI` 的偏移宏（应相对 cfg 基址 `s0`）。
4. 既有三档回归：`mm3a-fw build` 重建 v2-lite/v2-full/v2-debug 与内嵌 bundle 逐字节一致，静态 verify 全通过。

## 8. 未验证 / 风险

- **已真机验证（2027-01-01）**：BLE FF15 刷写完成（终块 `90 8B FF`、保连 5 s、exit 0）；刷后 USB HID 枚举正常；`mm3a-hid-probe` 的 `0x26 page=0` 回包合法（4 ms，64 B，`profile_id=4`）；`mm3a-usb status` 解码 page0/page1，`track=V2Mini`、`auto_sleep_enabled=false`、亮度 255、采样率 96 kHz、VU 读数可用；`brightness get` 返回 255。受控只读序列 `info → probe → status → brightness get` 每一步后 USB 节点数保持 3，未观察到探针导致切蓝牙/断开。
- **仍未真机验证**：UAC1 实际枚举与 17 档系统原生音量/静音、亮度 SET 可见变化与 `--persist` 重启保持、`watch` 单独长跑、官方 Hub 网页与官方手机 App（BLE F5 保存）兼容性、1,139 s/9,000 s/180 s 长时禁休眠、手动关机/实体按键。
- 硬件状态下的 `stock_led_update`/`stock_led_rgb_commit` 时序与真实 WS2812B 行为仅由仿真桩覆盖。
- 静态 no-idle 的 180 s 路径只做了钩子字节/`a4=-1` 仿真；1,139 s/9,000 s 依赖原厂分支映射，长时真机验证未做。
- 快照 `bt_state` 取自原厂 `stock_bt_conn_state`；不同固件状态下的语义未真机核对。
- Flash 写入次数与寿命：只有 `HID 0x25 … persist=1` 显式触发 v2_cfg 写；但 `0x01/0x04` 与 `0x09` 原厂保存路径仍可能写 Flash（未改变）。
- 真实 BLE 刷写链路（`mm3a-fw flash --dry-run`/真刷）未执行；仅完成 mock 驱动、静态预检与代码路径。
