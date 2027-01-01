# HANDOFF — mm3aExtra 起始状态

> 更新时间：2027-01-01
> 当前阶段：仓库已准备，尚未实现新工具，未执行任何设备写操作。

## 1. 任务

在新仓库 `mm3aExtra` 中实现：

- 日常 USB CLI：亮度读写、状态快照、VU、采样率；
- 固件工具链：官方与修改版 `.fot` 的获取、检查、构建、验证、差异报告与受控 BLE 刷写；
- 最小自定义固件 `v2-mini` 的构建准备。

用户当前明确需要的固件能力只有：

1. 系统原生音量；
2. 禁用所有自动休眠；
3. 指示灯亮度可调；
4. 原子状态快照、VU、采样率遥测；
5. 兼容当前官方 App。

**不要求** 18 段 PEQ、动态休眠开关、BLE F31、RGB、VU 律动、平衡、单声道、游戏低延迟、输入切换等。若沿用 `v2-lite` 会附带部分额外能力，必须在文档中明确它们不是验收要求。

## 2. 已完成的准备工作

- 创建独立 Git 仓库 `mm3aExtra`。
- 复制 `mm3a-studio` 工作树到 `reference/mm3a-studio/`（不含 `.git`，上游 HEAD `746bfde`）。这是只读参考，不是本仓库的发布代码。
- 缓存官方 1.2.5 `.fot` 到 `firmware-cache/MM3A-1.2.5.fot`（Git 忽略），SHA-256 已复核。
- 写入本仓库自己的需求、流程、协议、任务文档与 Agent 约束。
- 添加官方固件下载校验脚本 `tools/fetch_official_firmware.py`。

## 3. 已独立核实的固件事实

这些结论来自对官方 1.2.5 与 `reference/mm3a-studio` 的静态、离线核对，不代表任何自定义镜像已经实机通过：

- 官方 1.2.5 `.fot`：857,088 B，SHA-256 `e5e65eb57442ca1118b0a94057cb71356153391c5880666329cc04fe9c74a95e`，`FOT\0`，Boot Tag `QUEN`。
- `.fot` 的 `XCOD` 可按仓库公开的 LFSR 参数解密（多项式 `0xA3000000`，`XCOD` 基密钥 `0xCFD86F58`，按扇区 CRC 调钥）；重打包会重算扇区 CRC、聚合 CRC、区域表 CRC、INFO 头校验与镜像头。
- 使用独立脚本核对：67 个补丁锚点原字节全部吻合；27 个声明代码洞在明文里全为零；三档 bundle 所有 `expectBytes` 全部吻合，补丁区间无重叠。
- 三档规模（明文改动字节数）：`v2-lite` 12 洞 / 62 块 / 1,971 B；`v2-full` 24 洞 / 96 块 / 6,563 B；`v2-debug` 27 洞 / 101 块 / 7,695 B。
- UAC1 音量恢复：原厂 `XCOD+0xC798` 是去掉 Feature Unit 的 21 B 链；`XCOD+0xEC9C` 保留了带 `FU ID=2` 的 31 B 链。`Module A` 以 13 字节原地补丁让描述符生成器改用后者，193 B → 203 B。
- 这条音量是 BT8961B 固件在 I2S 输出前执行的数字主音量，不是 macOS 软件音量，不是 DSP `PRE_GAIN`，也不是 ACM8625S 的数字音量。
- `v2-lite` 的静态 `no-idle` 在汇编中封住 1,139 秒无信号待机、180 秒蓝牙断连关机、9,000 秒开机自动关机；它不提供运行时开关，也不禁用手动关机。
- `v2-full` 的 `HID 0x25` 亮度/`HID 0x26` 快照/`HID 0x3B` 遥测与 18 段 PEQ 偶合在同一批模块中；做 `v2-mini` 必须裁剪，不能只改 profile 名称。

### 3.1 本仓库准备阶段已实际运行的检查（2027-01-01）

- `python3 tools/fetch_official_firmware.py --verify-only` → 通过。
- `python3 tools/fetch_official_firmware.py`（缓存命中）→ 通过。
- `python3 tools/fetch_official_firmware.py --json` → 通过，单行 JSON。
- `python3 reference/mm3a-studio/firmware/tools/mm3a_fot_tool.py inspect firmware-cache/MM3A-1.2.5.fot` → 完整性通过，XCOD/XRES 聚合 CRC 与组件哈希已打印。
- `python3 reference/mm3a-studio/firmware/tools/build_patch.py --validate-profiles` → 三档静态元数据校验通过；输出明确提示**未检测到 `clang`/`ld.lld`**，因此本次没有运行编译、补丁构建或 Unicorn 仿真。

下一次开工先解决工具链缺失，或记录为阻塞；不要把“元数据校验通过”写成“固件构建/仿真通过”。

## 4. 关键兼容性陷阱

### 4.1 官方手机 App 的 BLE PEQ 保存

- 原厂 `F5 0x0A06` 在写到最后一段（索引 7）时自动写 Flash。
- `v2-full`/`v2-debug` 的 `v2_gaia_f5_0a06_hook` 将其改成纯 RAM，必须由私有 `F31 op 0x10` 才持久化。
- 官方网页走 USB HID，可使用原厂 `0x01`/`0x04` 保存；但官方手机 App 不会发私有 F31。
- 因此 `v2-mini` 不应启用 `v2-full` 的 BLE PEQ 改写，除非另行验证官方手机 App 的保存行为。
- `v2-lite` 未拦截 BLE F5，保住了原厂自动保存语义。

### 4.2 新 profile 需要全链路注册

现有工具只支持 `v2-lite`/`v2-full`/`v2-debug`：

- `firmware/baselines/manifest.json` 的 `nvramLayout.profileIds` 只有 1/2/3；
- `crates/mm3a-fot/src/patcher.rs` 只内嵌三份 bundle，检测函数只认三档；
- OTA 服务的 `OtaTargetProfile`、检测结果、前端类型也只认三档。

新增 `v2-mini` 必须同时处理 profile ID、bundle、检测/识别、OTA 目标、文档和测试。不要复用旧 ID。

### 4.3 原生 HID 输入报告尚未定论

- 旧 HANDOFF 的实机探针记录：在 macOS 通过 IOKit `IOHIDDeviceSetReport` 可以写，但原厂从未收到输入报告；只有 Chrome WebHID 收到。
- 上游项目却使用 `hidapi` 的 `read_timeout` 作为原生 HID 读取方式，并声称已实机使用。
- 两者冲突。**这是 Gate 0，必须先用最小探针在当前 Mac 上验证 `0x26`/`0x3B` 回包是否能经 `hidapi` 读到。** 在验证前不要假设原生 HID 回包可用，也不要直接写完整 UI。

### 4.4 刷写和回滚边界

- 官方仅支持 BLE FF15 无线 OTA；项目明确禁止 USB HID `0x3A` 与 MSC `0xF0` 有线刷写。
- `XCOD` 单 Bank 原地覆写；刷写中断电、BLE 异常或刷入坏补丁都可能硬砖。
- 没有已验证的 UART/USB/Mask ROM 救砖路径。
- 官方 1.2.5 回滚包只在设备仍能启动并可建立 BLE 时有用。
- 从原厂首次刷入自定义镜像仍走原厂 OTA 路径；刷后可能蓝灯待机，需要长按 2–3 秒开机。`v2` 的 Module D 自动复位保护只对后续 `v2→v2` 升级生效。

## 5. 上游文档中需要警惕的矛盾

- README 宣称已发布 `v1.0.0`、全平台安装包和 Sigstore 证明；核查时 GitHub Releases 为空、无 tag，仓库也无 `LICENSE` 文件。
- README 称“已实机验证”，但架构文档仍把“真实 UAC1 枚举”“立即断连 250 ms 冷启”等列为待实机验证；真机签收表的日期、哈希、日志、签名均为空。
- 文档多处使用“完全零磨损”“随时无损回滚”等绝对措辞；实际 PEQ 保存仍会写 Flash，断电仍可能硬砖。
- 上游的 `v2-full` 文档把 HID `0x25`/`0x26` 与 18 段 PEQ/动态休眠捆在一起；做最小固件必须读汇编源码确认依赖，不要照抄 README 的功能表。

## 6. 下一步（建议顺序）

1. **Gate 0 传输探针**：设计并运行最小只读 HID 探针（不刷机、不写设备参数），确认 macOS `hidapi` 是否能收到 `0x26`/`0x3B` 回包；同时记录 IOKit/Chrome WebHID 对照结果。
2. **明确工具边界**：`mm3a-usb` 日常 CLI 与 `mm3a-fw` 固件工具分开；刷写仅在后者。
3. **先做只读与离线可复现**：`mm3a-fw inspect`、`fetch`、`verify`，再实现 `build`，最后才是 `flash`。
4. **`v2-mini` 设计**：从 `v2-lite` 复用 UAC1 + 静态 no-idle，从 `v2-full` 只取亮度与快照/遥测，写清模块依赖、NVRAM 字节、HID 帧格式、profile ID。
5. **兼容性矩阵**：官方网页 USB、官方手机 App BLE、系统音量、禁休眠、亮度、遥测、恢复出厂/手动关机。
6. **实机前**：静态门禁、离线模拟、测试向量、mock 传输；实机只由用户在明确授权后做。

## 7. 未决事项

- 官方客户端兼容性的具体版本基线（Hub 网页版本、手机 App 版本/平台）。
- `mm3a-usb` 的亮度默认是临时还是持久化（当前规格建议默认临时，`--persist` 才写 Flash）。
- `v2-mini` 的 profile ID 分配（不要复用 1/2/3）。
- 原生 HID 读取不可用时：修改 HID 输入报告声明，还是改用 BLE。
- 亮度持久化使用新的 NVRAM 字段还是复用 `v2_cfg_t` 的未用字节。
