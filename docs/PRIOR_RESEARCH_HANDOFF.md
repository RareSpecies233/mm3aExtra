# 历史资料：MOONDROP MM3A 音量控制研究（2026-01-01）

> **给接手 Agent 的说明**：这是进入 `mm3a-studio` 调研之前的原始 HANDOFF，仅用于保留用户早期目标、设备实测记录与已排除方向。
> 其中若干结论已被后续证据更新：`.fot` 的加密不是未知密钥流（参见 `docs/PROTOCOL_NOTES.md` 的 LFSR 参数）；Intel/IOKit 不可读 HID 输入报告与上游 `hidapi` 原生的说法仍有冲突（见 `HANDOFF.md` Gate 0）；“唯一可走固件补丁”的阶段判断不代表当前方案选择。不要直接依据本文件做实现决策。

---

# MOONDROP MM3A 音量控制研究 — 会话交接总结

> 写给下一个接手的 Agent。本文件是对整段会话的事实总结，**不包含任何需要恢复的工作区文件**（原工作区已被用户删除）。
> 最后更新：2026-01-01（会话结束于第 17 轮）

---

## 0. 一句话结论

MM3A 的 USB 音频接口**没有**标准音量控件，厂商 HID 通道里**也没有**音量命令（固件 1.2.5 实测 cmd 36 读写均无效；0–254 全命令空间只有 9 条有响应）。唯一可写的增益是 `PRE_GAIN`（cmd 35，Q8.8，-128…0 dB，实测有效），但**用户明确禁止再提 preGain 方案**（已有类似项目），也**禁止提纯 macOS 侧（虚拟声卡/驱动）方案**。现在唯一被允许的方向是「固件层面的可锻性补丁」：不拿密钥、靠官方版本差异反推常量改动、直接改密文字节。用户**明确要求不要烧录、不承担任何变砖风险**。目前停在「已静态定位 3 个单字节候选，等用户选择下一步」。

---

## 1. 任务与硬性约束（必须遵守）

| 项 | 内容 |
|---|---|
| 原始目标 | 为接在 Mac USB 上的 MOONDROP MM3A 音响开发一个能调节音量的软件 |
| 用户判定标准 | 「先做 cmd36 测试；如果 cmd36 不支持，做这个 app 就没有意义了」 |
| 测试方式 | **只编写并编译程序，所有测试由用户人工操作**（用户不想被调音量吓到） |
| 禁止方向 1 | **不要再提纯 macOS 侧方案**（虚拟声卡、AudioServerPlugIn 等） |
| 禁止方向 2 | **不要再提 preGain 方案**（已有类似项目） |
| 当前方向 | 固件可锻性反向补丁（malleability patch）：不需密钥，`C'[o] = C[o] ^ Δ` |
| 安全红线 | **不要烧录**、不写设备；用户「不想承担任何设备变砖的风险」 |
| 当前待决策 | 用户最后的问题是「能不能仅用部分来计算加密？」→ 已答复；之后用户要求写本总结 |

---

## 2. 设备与系统事实

- **设备**：MOONDROP MM3A USB 音响。VID `0x35d8`，PID `0x012e`，序列号 `20170726905926`，USB 2.0 12 Mb/s，默认输出设备，2 声道 96 kHz。
- **USB 接口结构**（libusb 实测）：
  - 接口 0：class 0x01 / subclass 0x01（AudioControl），0 端点
  - 接口 1：class 0x01 / subclass 0x02（AudioStreaming），0 端点
  - 接口 2：class 0x03 / subclass 0x00 / proto 0x00（HID），2 个**中断**端点：`0x82` IN、`0x02` OUT，maxpacket 64
- **CoreAudio 诊断**：MM3A 在 output/global scope、所有通道上 `VolumeScalar` / `VolumeDecibels` / `Mute` / `VolumeRange` 全部 `AudioObjectHasProperty = false`；owned objects 只有 `astr`（流，126）与 `evis`（127）。→ **系统层根本没有音量对象**，这不是 UI 问题，是 USB Audio 描述符里没有 Feature Unit。菜单栏音量键对它必然无效。
- **HID 报告描述符**（95 字节，libusb `desc` 实测）：
  ```
  05 0c 09 01 a1 01 85 01 15 00 25 01 75 01 95 0a 09 b5 09 b6 09 cd 09 e2 09 b7
  0a 5b 02 0a 5c 02 0a 62 02 09 e9 09 ea 81 02 05 0b 95 01 09 21 81 02 75 05 95 01
  81 03 c0 05 8c 09 01 a1 01 85 4b 75 08 95 3f 09 01 81 03 95 3f 09 02 91 02 85 54
  75 08 95 3f 09 03 81 03 95 3f 09 04 91 02 c0
  ```
  关键：Report ID 1 是 Consumer Control（音量加/减/静音位）；**Report ID 75 (0x4B)** 输入 63B 声明为 `81 03`（**Const 常量**）、输出 63B 为 `91 02`（Data）；Report ID 84 (0x54) 同构。

---

## 3. 厂商 HID 协议（逆向自 https://hub.moondroplab.tech/ 前端 bundle v1.6.5）

- 传输：WebHID，`reportId = 75`，**输入/输出各 63 字节**；`device.sendReport(75, data)`。
- 包格式：`[OP, CMD, LEN, payload…]`，`OP_WRITE = 0x01`，`OP_READ = 0x80`。
- **写命令是 fire-and-forget**（不等回应）；**读命令**发完后等一条 `inputreport`，按 `reportId` 匹配；超时 5 s。
- 已确认命令：

  | CMD | 名称 | 读 | 写 |
  |---|---|---|---|
  | 12 | FIRMWARE_VERSION | `80 0c 00` → `80 0c 00 "1.2.5"…` | — |
  | 15 | EQ_ACTIVE | `80 0f 00` → `80 0f 00 3f` | 1B |
  | 35 | PRE_GAIN | `80 23 00` → `80 23 02 lo hi`（int16 LE，Q8.8：`raw = dB × 256`，范围 −128.0…0.0，步进 0.1） | `01 23 02 lo hi` |
  | 36 | DEVICE_VOLUME | `80 24 00` → 无响应 | `01 24 01 v`（0…60）→ 无效 |
  | 39 | BATTERY_LEVEL | `80 27 00` → `0a` | — |
  | 40 | LED | `80 28 00` → `01` | — |
  | 43 / 46 / 48 | 未命名 | `01 10` / `01 44` / `00` | — |
  | 44 | SKU_SN | `80 2c 00` → `SN12345…` | — |
- 4 (OFFSET_SAVE_FLASH)：`01 04 00` 无 payload，把偏移存 flash。`duckPreGainOnEqWrite: true`：官方写 EQ 时会自动压低 preGain。
- 官方 bundle 中 MM3A 配置对象（`Me(kp,"config",…)`）**没有 `features` 字段** → `supportsDeviceVolume()` 返回 false → 官方 WebUI 的 MM3A 页面**不显示音量条**（用户在 Chrome 实测确认：能读 EQ，无固件版本、无音量条）。
- 含 cmd 36 的命令表属于另一款设备（AG Rays 等），不是 MM3A。

---

## 4. 实测记录（全部由用户手工执行）

1. **IOKit HID（Swift 探针）**：`IOHIDManagerOpen` / `IOHIDDeviceOpen` 均 rc=0，`SetReport(75, 63B)` rc=0，但 **永远收不到任何 input report**；`GetReport` 返回 `-536850432`（kIOReturnUnsupported）。即使用户已授予「输入监控」（`IOHIDCheckAccess(ListenEvent)` = granted），`listen 15` 拧旋钮仍零上报。
2. **libusb EP0 控制传输**：`GET_REPORT(75/84)`、`SET_REPORT(75)` 全部 `LIBUSB_ERROR_PIPE`（设备 STALL）→ 厂商通道只认中断端点 0x02/0x82。
3. **WebHID 本地测试页（Chrome，唯一能收包的路径）**：
   - `80 0c 00` → `80 0c 00 31 2e 32 2e 35 …` = 固件 **1.2.5**
   - `80 0f 00` → `80 0f 00 3f 00 …`
   - `80 24 00`（读音量）→ **两次均零响应**
   - `01 24 01 0a / 0x35 / 0x11 / 0x00`（写音量 10/53/17/0）→ **无确认、无声音变化**
4. **命令空间扫描**（WebHID，逐条 `80 <cmd> 00`，跳过 4/5/255）：
   - 0…127 仅 9 条有响应：**12、15、35、39、40、43、44、46、48**；**36/37/38 无响应**
   - 128…254：**全部无响应**
   - 结论：固件 1.2.5 实现的命令集就是这 9 条，没有隐藏音量命令。
5. **用户确认**：`preGain` 确实可用；在官方网站调 EQ 后也确实会被重置（duck）。用户也确认了 `set 5`（cmd 36）音量不变。

---

## 5. 已排除的方向（避免下一个 Agent 重复走）

- ❌ macOS 系统音量 / CoreAudio 属性（无音量对象）
- ❌ macOS 侧虚拟声卡 / 驱动（用户明确不做）
- ❌ preGain 方案（用户明确不再提）
- ❌ IOKit HID 输入报告（描述符声明为 Const，macOS 丢弃；Chrome WebHID 才收得到）
- ❌ libusb EP0 GET/SET_REPORT（STALL）
- ❌ 官方 Web UI 找音量条（MM3A 无 deviceVolume feature）
- ❌ 从 App 里挖升级密钥（App 只转发不透明 .fot 字节，见下）
- ❌ 从 OTA 服务商工具链拿加密算法（工具在服务端，产物里没有）
- ❌ 跨型号复用 keystream（不同型号密钥流不同，见 §8）

---

## 6. 固件获取（已验证的公开接口，无需鉴权）

App：`/Applications/Runner.app/Wrapper/Runner.app`（Flutter，`com.moondroplab.moondrop.moondropapp` 2.27.1）。

| 用途 | URL |
|---|---|
| 产品列表 | `https://cdn-service.moondroplab.tech/api/v1/products/all` |
| 单产品 OTA 记录 | `https://cdn-service.moondroplab.tech/api/v1/related-product-ota/search?productUuid=<uuid>`（参数名必须是 `productUuid`） |
| 全量 OTA 历史（197 条） | `https://cdn-service.moondroplab.tech/api/v1/ota-configs/all` |
| 固件本体 | `https://cdn.moondroplab.tech/<record.file>`（海外镜像 `https://kaigai.cdn.moondroplab.tech/`） |

- MM3A `productUuid = 7898e618-1559-4bf4-8edc-79924a796906`；产品记录：`chipType="bluetrumusb"`、`hasotaconfig=true`、`isTotalGainSupported=false`、`isPreGainSupported=false`、`eqBands=8`。
- 注意：`https://cdn-service.moondroplab.tech/api/v1/file/...` 返回 404，必须用 `cdn.moondroplab.tech`。

| 版本 | 文件（CDN basename） | 大小 | SHA-256 |
|---|---|---|---|
| **1.2.5**（设备当前；2026-08-07） | `SUt5OPW3Gc9Ami4Xk2Kr6.fot` | 857,088 | `e5e65eb57442ca1118b0a94057cb71356153391c5880666329cc04fe9c74a95e` |
| 1.2.4 | `sHMNAB9YnaHQoORLygxHa.fot` | 857,088 | `e138a9b5a7f9aea9a79e542872b9e8f77f63ae5919195697c497720100b86402` |
| 1.2.3 | `aelWBFCwrrZZrmm0tg3K5.fot` | 857,088 | `5c8d6b458c128f3de7fda964b8f91a9f4489759d2ee28ca1857d99d29c8f7d1c` |
| 1.2.2 | `JKyA4194V462DruyI36F6.bin` | 1,701,412 | `2627b736567cb342b4426242889615a5e9ba00e8c9eaf7d1c0668c2adf8a30f4` |

- 1.2.5 changelog（接口原文）：「1. 大幅降低指示灯亮度；2. 提升最大音量上限，优化音质表现；3. 优化部分使用场景下偶尔出现异常的问题。」（1.2.2/1.2.3/1.2.4 的 desc 为空）
- 1.2.2 是 **Qualcomm QCC514x** 包（`APPUHDR5` / `QCC514Xx` / 多段 `PARTDATA`，熵 7.07），与后续 `.fot`（Bluetrum）不是一套东西——早期物料/换芯片。

---

## 7. FOT 容器格式（已完全解出）

- **magic**：`FOT\0`（MM3A、0_FAC7，另有同类用 `POT\0`，配置包用 `DCF\0`）+ u32 `total_len`（= 文件长度 − 8）。
- **段头**：4 字节段名（每个字节 XOR 0x80）+ u32 len。段名：`INFO`、`DEV`、`AUZ`（仅 MM3A）、`DATA`、`XCOD`、`XRES`、`XEAD`（dcf 内层）。
- `INFO` body 前 4 字节是**租户/型号码**（MM3A = `QUEN`）。
- `DATA` body 为 u32 偏移表：MM3A = `0x200 / 0xd0000 / 0xd0200 / 0xd0400 / 0x100 / 0x100`。

**MM3A 1.2.5 区域**：

| 区域 | 范围 | 大小 | 熵 | 性质 |
|---|---|---|---|---|
| header | `0x000000..0x000200` | 512 | 1.694 | 明文段表 + 加密元数据 |
| **code** | `0x000200..0x0d0000` | 851,456 | 8.000 | 加密；载荷前 12B 是明文头（`00 7e 09 00 10 00 6a ed`） |
| **cfg** | `0x0d0000..0x0d0200` | 512 | 7.622 | 加密（三版完全相同） |
| dircopy | `0x0d0200..0x0d0400` | 512 | 1.694 | 与 header **逐字节相同**（已实测 True） |
| **tail** | `0x0d0400..0x0d1400` | 4,096 | 7.171 | **明文**：含 USB 描述符、字符串 `MOONDROP MM3A`、`BT-Photo`、配置表 |

tail 细节：`0xd0400` 64B 三版恒定高熵块；`0xd0440` 64B + `0xd0480` 2B **每版必变**；`0xd04c0` 起明文配置。

---

## 8. 可锻性分析（核心成果）

- 加密是 **XOR 密钥流**，且**同一硬件 ID 跨版本复用同一 keystream**：1.2.4 vs 1.2.5 的 code 区 92.64% 字节完全相同；1.2.3 vs 1.2.4 为 99.80%。→ `C1[i] ^ C2[i] == P1[i] ^ P2[i]`，**版本差异 = 明文差异**。
- **补丁公式**：`C'[o] = C[o] ^ Δ`，`Δ = C_old[o] ^ C_new[o]`。只需改 1 字节，不需要解密，不需要知道绝对值——「仅用部分」。用户最后追问的「仅用部分计算加密」即指此：可行，且这是流密码无扩散性的直接结果。

**差分统计**：

| 对比 | header | code | cfg | dircopy | tail |
|---|---|---|---|---|---|
| 1.2.3→1.2.4 | 19B/6 | **1643B / 20 runs** | 0 | 19B | 66B/1 |
| 1.2.4→1.2.5 | 19B/6 | **62963B / 446 runs** | 0 | 19B | 66B/1 |

**三个「孤立单字节」候选**（446 段中仅此 3 段是周围上百字节全同、只差 1 字节；且均 1.2.3==1.2.4、只在 1.2.5 变，与 changelog 三条数量/时机吻合）：

| 偏移 | 1.2.3 | 1.2.4 | 1.2.5 | xor Δ | 推断 |
|---|---|---|---|---|---|
| `0x022803` | 05 | 05 | 81 | **0x84** | **指示灯亮度**（`0x84=0xFF^0x7B`，满量程→≈48% = “大幅降低”；另两个按 0xFF 只得 96%/82%，不算大幅） |
| `0x024214` | 55 | 55 | 5e | **0x0b** | **最大音量上限**候选（changelog 第 2 条；紧随亮度偏移） |
| `0x091803` | 14 | 14 | 3a | **0x2e** | 稳定性修复候选（changelog 第 3 条） |

- 静态只能知 Δ，不知绝对值，故后两个**无法静态区分**。
- 已生成但**从未烧录**的测试镜像：1.2.4 的 `0x22803 ^= 0x84`（`led-test-1.2.4.fot`，仅 1 字节不同，其余 857087 字节一致）。原文件已被用户删除，可按 §8 公式重建：`firmware/mm3a-1.2.4-*.fot` 副本，偏移 `0x22803` 异或 `0x84`。

**完整性字段（最大风险）**：tail 中每版必变的 66 字节（`0xd0440..0xd0482`）极可能是哈希或签名。已排除的算法（对 `0..0xd0440`、`0x200..0xd0000`、整包、header、cfg、tail 等区间均不匹配）：md5、sha1、sha256、sha512、sha3-512、blake2b-64、crc32；恒定 64B 不是 P-256/secp256k1 曲线点；变化 64B 的两半恰是合法 EC x 坐标且 <n（符合 ECDSA/SM2 的 r,s，但随机 64B 有 25% 概率如此，仅弱证据）。→ 若设备校验它，任何改写都会被拒。

其他未解：code 区每 0x200 起点似乎有 1–2 字节字段，1.2.4→1.2.5 有 124 页的该字段变化，其中 37 页**只有这 2 字节变、页内其余全同**（讲不通“页 CRC”）。

---

## 9. 其他路线的结论

### 9.1 从 App 挖升级密钥 —— 死路
- 扫描 `Runner` / `App.framework/App` / 所有 Frameworks：AES S-box、AES Rcon、TEA delta、MD5 IV、SHA-256 K 常量只命中 `libav*`（ffmpeg），App 自身没有；ChaCha/Salsa sigma、Poly1305、RC4、CommonCrypto/SecKey 等只在 `Flutter.framework`（引擎 BoringSSL，供 TLS）。
- **FOT 容器常量一个都没有**：`FOT\0`、`DATA^0x80`(c4c1d4c1)、`XCOD^0x80`(d8c3cfc4)、`INFO^0x80`(c9cec6cf) 均不在 App 中；`.fot` 相关字符串仅 `blue-ota.fot`。
- → App 把 `.fot` 当**不透明字节流**转发，不解密、不解析；密钥在设备 bootloader / 固件侧。
- 官 WebUI 的 `BluetrumFirmwareParser.parse()` 与 `BluetrumUpgradeSdk.createHandshakeRequest()` 是 stub（直接 `throw new Error("… not implemented yet")`）。
- 相关符号：`BottomBluetrumOTADialog`、`initBluetrumFota`、`syncBluetrumVersion`、`/bluetrumusb` 等；`computeCrc32` 来自 `package:archive`（zip 用途）。

### 9.2 工具链拿算法 —— 死路
- 公共 S3 桶 `https://hellofairyota.s3.amazonaws.com`（可匿名列 238 个 key）：133 个 `.fot`、8 个 `.dcf`、62 json、15 hex16、5 bin、3 html、1 js、1 css、1 rar。文件名前缀数字=租户号（0_、18_、155_、180_、398_…）。
- 同格式语料样本：`0_FAC1_2.0.9.fot`、`0_FAC7_1.0.3.fot`、`155_FAC3_1.0.0.fot`、`155_FAC3_5.4.2.fot`、`180_M230_2.1.6.fot`、`18_FAC1_2.1.6.fot`、`398_M181_2.1.6.fot`、`398_M181_2.2.5.fot`、`398_M181_2.1.8.dcf`、`PBT-3035-0053_BSL78B_4.5.1.dcf`、`0_M1_1.0.0.rar`。
- 桶里只有产物：`editor.html`/`hellofairyOTA-editor.html` 只是 OTA 清单 JSON 编辑器（AWS SDK 上传），无加密逻辑；`ST17H66/0_FAC1_2.0.9.js`、`Bluetrum/0_FAC1_2.1.6.css` 是私有对象（AccessDenied）；`0_M1_1.0.0.rar` 解出只有一个 ESP32 `.bin`。中英文搜索+grep.app 均找不到该格式实现。
- 同格式公开研究（Manba One V2，`https://github.com/LopeKinz/Manba-One-V2-Firmware-tools`）：同样 FOT 容器，结论 `C = P ⊕ K`、keystream 按硬件 ID 绑定、同 ID 跨版本复用、异 ID 互不通用，546 种常规派生（RC4、AES-128/192/256 CTR/OFB、MD5/SHA-256 派生、IV=0/HW-ID 等）全部失败；密钥不在镜像里。
- 跨型号复用测试：下载同厂 `MOONDROP MOCA 1.2.5`（POT\0，INFO 租户码同样是 `QUEN`）、`PANDAER SP2 1.6.0`（租户码 `ZOOM`）、`EVO 2 .ufw`；MOCA 与 MM3A 1.2.5 的 code 区相同率仅 **0.37%**、PANDAER 0.35%（随机水平）→ keystream 按型号，不按租户。108 个产品里 `chipType=bluetrumusb` 的只有 MM3A 一款，无同平台兄弟。
- （语料内确有跨租户同文件：`180_M230_2.1.6.fot` 与 `18_FAC1_2.1.6.fot` 100% 相同；`155_FAC3_1.0.0` 与 `155_FAC3_5.4.2` 100% 相同。）

### 9.3 纯密码学时间估算
- 盲搜 128 位流密钥：2^128 ≈ 3.4×10^38 候选，10^12 次/秒 → ≈1.1×10^19 年（不可能）。
- 有已知明文 crib：只能解对应那几段（流密码无扩散，不能推广）。
- 字典枚举密钥派生：单机 8 核约 2×10^6 候选/秒 → 10^8≈1 分钟、10^10≈1.5 小时、10^11≈15 小时；预估成功率 <5%（Manba 的 546 种已失败）。

---

## 10. 当前状态与待决策（交给下一个 Agent 的起点）

1. 用户已把工作区删除；本文件是唯一持久产物。**没有运行中的服务、没有残留进程需要处理。**
2. 用户**尚未**在以下三条路中做最终选择：
   - **① 停在这里**：零风险，但无法确定音量字节，做不出工具；
   - **② 最小化实测**（用户目前**禁止**）：刷单字节 LED 测试镜像（`0x22803 ^= 0x84` on 1.2.4）；
   - **③ 继续纯静态、零写入**：研究官方 OTA 是否双分区/A-B 回滚、App 的 `OTA ERROR code` 列表、被拒时是否自动回滚，以评估 ② 的真实风险。
   上一轮我给用户的建议是「3 → 2」。
3. 用户最后一条实质提问「能不能仅用部分来计算加密？我不想承担任何设备变砖的风险」已答复：流密码性质决定「用部分已知明文只能解那段」，但补丁只需要 1 个字节的异或差 Δ，不需要解密——**已经做到零风险静态定位，但 3 个候选里无法静态区分后两个**。
4. 如果继续：**先不要对设备执行任何写操作/烧录**，除非用户明确授权。

---

## 11. 关键复现命令（工作区已删，需要时重建）

```bash
# 1) 拉取四版固件
mkdir -p firmware && cd firmware
curl -sS -o mm3a-1.2.5.fot https://cdn.moondroplab.tech/ota-config-file/SUt5OPW3Gc9Ami4Xk2Kr6.fot
curl -sS -o mm3a-1.2.4.fot https://cdn.moondroplab.tech/ota-config-file/sHMNAB9YnaHQoORLygxHa.fot
curl -sS -o mm3a-1.2.3.fot https://cdn.moondroplab.tech/ota-config-file/aelWBFCwrrZZrmm0tg3K5.fot
curl -sS -o mm3a-1.2.2.bin https://cdn.moondroplab.tech/ota-config-file/JKyA4194V462DruyI36F6.bin
shasum -a 256 *.fot *.bin

# 2) 差分找「孤立单字节」（纯 Python，无需任何依赖）
python3 - <<'PY'
a=open('firmware/mm3a-1.2.4.fot','rb').read(); b=open('firmware/mm3a-1.2.5.fot','rb').read()
lo,hi=0x200,0xd0000
runs=[]; s=None
for i in range(lo,hi):
    if a[i]!=b[i]:
        if s is None: s=i
    else:
        if s is not None: runs.append((s,i)); s=None
if s is not None: runs.append((s,hi))
print('runs:',len(runs))
for s,e in runs:
    if e-s==1: print(hex(s), 'xor=0x%02x'%(a[s]^b[s]))
PY

# 3) 生成单字节测试镜像（仅离线）
python3 - <<'PY'
d=bytearray(open('firmware/mm3a-1.2.4.fot','rb').read())
d[0x22803]^=0x84
open('led-test-1.2.4.fot','wb').write(d)
PY
```

- 若需重做 WebHID 测试页/探针：旧文件已删；要点见 §3/§4（Chrome `navigator.hid.requestDevice` 过滤 `vendorId:0x35d8, productId:0x012e`，`sendReport(75, bytes)`，监听 `inputreport`）。旧 Swift 探针编译必须带 `TMPDIR="$PWD/.tmp" -module-cache-path ./mc` 规避沙箱。旧 `fetch.py` 逻辑见 §6 的 URL 列表。

---

## 12. 参考链接

- 控制 Web 界面：https://hub.moondroplab.tech/（bundle `/assets/index-BiX0aPAV.js`，v1.6.5）
- 同格式固件研究：https://github.com/LopeKinz/Manba-One-V2-Firmware-tools
- 公开 FOT 语料桶：https://hellofairyota.s3.amazonaws.com
- 固件 CDN：https://cdn.moondroplab.tech/ （接口 https://cdn-service.moondroplab.tech/api/v1/…）
- 官方 App：`/Applications/Runner.app` → 内层 `Wrapper/Runner.app`（Flutter 2.27.1）
