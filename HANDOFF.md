# HANDOFF — mm3aExtra 实现状态

> 更新时间：2027-01-01
> 当前阶段：**v2-mini 已通过 BLE FF15 刷写并由终块 ACK 确认（2027-01-01 18:19:56–18:23:08）；尚未做刷后开机/USB 复测。**

## 1. 已交付（代码）

- `crates/mm3a-usb` → 可执行 `mm3a-usb`（日常 USB HID CLI）与 `mm3a-hid-probe`（Gate 0 只读探针）。
  - `info`、`status [--json]`、`watch [--json] [--interval-ms]`、`brightness get [--json]`、`brightness set <0..255> [--persist] [--json]`。
  - 唯一帧白名单：`0x0C` 读、`0x26 page=0/1` 读、`0x25` 读、`0x25` 固定 Stock 亮度写。无 raw 写、OTA、清配对、关机、音量。
  - 传输抽象 + mock；真实 `hidapi` 适配保守接受 64 B（含 `0x4B`）或 63 B（缺 `0x4B` 时补回）回包，其它形态报协议错误。
- `crates/mm3a-fw` → 可执行 `mm3a-fw`（固件生命周期工具）。
  - `firmware fetch --version 1.2.5 [--output DIR] [--force] [--json]`：curl 下载；已存在但无效时**拒绝覆盖**（除非 `--force`）；校验大小/SHA-256/容器/Boot Tag/ROM Product ID/官方版本。
  - `firmware inspect <file> [--json]`：任意 `.fot` 只读结构摘要、解密 XCOD/XRES 摘要、profile 分类（stock / known_modified / unrecognized）。
  - `firmware diff <before> <after> [--json] [--report PATH]`：XCOD/XRES 变化字节与连续区间、命中代码洞、洞外改动字节数、bundle 锚点对照。
  - `firmware build --profile <name|toml> --baseline <fot> --out <fot> [--manifest PATH] [--xres-silent-pack] [--force] [--json]`：调用自有 Python 构建器（RV32IMC LLVM），再用 Rust 内嵌 bundle 逐字节复核；仓库内输出只允许 `artifacts/` 或 `firmware-cache/`。
  - `firmware verify <file> [--profile NAME] [--baseline PATH] [--unicorn] [--json]`：静态门禁 + 从官方 1.2.5 与内嵌 bundle 逐字节重建比对；`--unicorn` 调对应仿真脚本，skipped/fail 不算 pass（退出 5）。
  - `firmware flash --image <fot> [--device SEL] [--dry-run] [--yes] [--ack-usb-unplugged] [--ack-stable-power] [--json]`：只走 BLE FF15；真实刷写需 `--yes`，TTY 下额外输入 `FLASH`，非 TTY 还需两个 ack 旗标；失败不重试、不自动回滚；终块 `90 8B FF` 后强制保持连接 ≥5 秒。
  - 退出码：1 用法 / 2 输入 / 3 网络 / 4 完整性 / 5 构建验证 / 6 设备身份 / 7 BLE 传输 / 8 未确认 / 9 预检。JSON 模式 stdout 恒为单对象（成功或 `{ok:false,error}`），诊断在 stderr。
- `firmware/` 为自有可改的构建树（复制自上游 746bfde 并扩展）：
  - 新增 `patches/profiles/v2-mini.toml`（独立 profile）、`patches/src/module_mini.S`、`patches/bundles/v2-mini.json`；
  - `module_b_core.S` 增加 `#ifdef V2_ENABLE_MINI` 的 RAM flags 清理；
  - `baselines/manifest.json` 增加 `"4": "v2-mini"`；
  - 新增 `tools/mm3a_mini_unicorn_verify.py`（v2-mini 专用离线验证）。
- `crates/mm3a-protocol`、`crates/mm3a-fot`、`crates/mm3a-transport` 为复制并扩展的自有代码：
  - `V2_PROFILE_ID_MINI = 4`、`FirmwareTrack::V2Mini`、快照/GAIA/策略解码支持；
  - `builtin_patch_bundle("v2-mini", …)` 内嵌、检测识别 v2-mini。
- `docs/V2MINI_DESIGN.md`：v2-mini 模块边界、HID 帧格式/错误回包、v2_cfg/NVRAM 字节、差异表与未验证项。

## 2. 实际运行的验证（2027-01-01）

环境：macOS arm64；rustc/cargo 1.101.0；Homebrew LLVM 22.1.8（clang/ld.lld/llvm-objcopy/llvm-objdump）；仓库 `.venv` 含 unicorn 2.1.4、capstone 5.0.7、pyelftools。

- `MM3A_REQUIRE_FIRMWARE=1 cargo test --workspace` → 全部通过。关键计数：
  - `mm3a-usb`：94 passed（84 库单测 + 10 二进制测试）；clippy 0 警告。
  - `mm3a-fw`：offline_cli 16 passed + **ota_mock 8 passed**（1674 块全流程、版本应答错、设备错误码、ACK 超时、错序、MTU 过小、初始断连、flash 未确认退出 8）。
  - `mm3a-protocol` / `mm3a-fot` / `mm3a-transport` 原有及扩展测试全部通过。
- `python firmware/tools/build_patch.py --validate-profiles` → 4 个 profile 通过。
- `mm3a-fw firmware build --profile v2-mini …` → 产物 857,088 B，SHA-256 `21818b1469f7448a9ebd3967dc312aa182bc7d108a89bf3cd36cd94285e0dc42`，48 块 / 1,414 B，不可变区与 XRES 未变；Rust 内嵌 bundle 重建逐字节一致。
- `mm3a-fw firmware verify artifacts/v2-mini/v2-mini.fot --unicorn --json` → `verified_static_and_unicorn`；v2-mini 专用 Unicorn 用例 **M-01..M-07 全 PASS**（详见 docs/V2MINI_DESIGN.md §7）。
- 既有三档回归：`v2-lite` `14aa8121758f97e3…`（62 块/1971 B）、`v2-full` `77fdbb27ae05af1f…`（96/6563）、`v2-debug` `6b3116127278837a…`（101/7695），均与内嵌 bundle 逐字节一致；三档均通过 `mm3a-fw firmware verify artifacts/regression/<profile>.fot --unicorn --json`（exit 0，`verified_static_and_unicorn`），上游 Unicorn 套件实际运行通过。
- `mm3a-fw firmware verify firmware-cache/MM3A-1.2.5.fot` → `verified_stock`；错误 profile 请求退出 5；缺失 Python 时 `--unicorn` 报 skipped 并退出 5。
- **已运行（2027-01-01，用户授权只读检查，先不刷固件）**：
  - `mm3a-hid-probe --json --timeout-ms 1000`：hidapi 枚举到 `DevSrvsID:4294977594`（VID `0x35D8` / PID `0x012E`），写入 64 B 只读请求 `4b802600…` 后 1,011 ms 超时，`received=false`，退出码 3。
  - 复测 `--timeout-ms 2500`：2,512 ms 超时，`received=false`，退出码 3（发送侧无错误；不是一次性偶发）。
  - `mm3a-usb info --json`：成功枚举 MOONDROP MM3A（序列号 `20170726905926`，interface 2，vendor collection usage page `0x008C`），并通过 **HID `0x0C` 读回固件版本 `1.2.5`**（`firmware_version_queried=true`）。
  - 结论：本机 `hidapi` 的写入与 `read_timeout` 对原厂支持的 `0x0C` 回包可用；原厂 1.2.5 本身不实现私有 `0x26`，因此其超时是预期结果，**不能据此判断 `v2-mini` 上 `0x26` 是否可达**。完整 Gate 0 需先获授权刷入 v2-mini 后复测；本次未刷写。
  - 本地证据保存于 `artifacts/notes/gate0-2027-01-01/`（Git 忽略）。
- **已运行（2027-01-01，用户授权 dry-run；设备已切蓝牙、USB 已拔）**：
  - `mm3a-fw firmware flash --dry-run --image artifacts/v2-mini/v2-mini.fot --json` → exit 0，`ok=true`，`mode=dry_run`，`dry_run_commit_sent=false`，`transfer=null`。
  - 发现唯一 `MOONDROP MM3A`（peripheral id `04431107-308e-a8b8-ceaf-96b46eed884b`， advertiser 名 `MOONDROP MM3A`），GATT 暴露 GAIA 服务 `00001100-…` 与 FOTA 服务 `0000ff12-…`，`has_gaia_service=true`、`has_ota_service=true`。
  - 连接后校验 GAIA/OTA 特征存在；GAIA F0 查询型号 `MOONDROP MM3A`、固件版本 `1.2.5`；协商 MTU 256（ATT 载荷 244）；陈旧 GAIA 通知清空 0 条。
  - 计划：1,674 × 512 B，token `0xFFFFFFFF`，fresh session，ACK 超时 90,000 ms，pacing 20 ms，保连 ≥5,000 ms，失败不重试/不自动回滚。
  - **未发送 OTA Auth / Version / Start / 任何数据块**；未刷写。本地证据在 `artifacts/notes/flash-dryrun-2027-01-01/`（Git 忽略）。
- **已运行（2027-01-01，用户明确授权真实刷写）**：
  - 刷前只读枚举确认 USB 未枚举到 MM3A（`mm3a-usb info` 退出 2），符合 USB 已拔。
  - 命令：`mm3a-fw firmware flash --image artifacts/v2-mini/v2-mini.fot --yes --ack-usb-unplugged --ack-stable-power --json`（非交互终端，双 ack 旗标由用户确认后提供）。
  - 结果：exit 0，stderr 为空；`mode=executed`；`blocks_sent=1674/1674`；`fragments_written=5022`；`writes_total=5025`（Auth+Version+Start+数据分片）；`notifications_read=1676`；终块 ACK `908BFF`；`min_hold_ms=5000`；`still_connected_after_hold=true`；`final_state=HoldingPostCommit {…}`。
  - 会话耗时约 3 分 12 秒（18:19:56–18:23:08 +0800）；保连期内无写入，保连完成后由工具断开。无重试、无自动回滚。证据在 `artifacts/notes/flash-executed-2027-01-01/`（Git 忽略）。
- **未运行（刷后）**：设备开机确认、USB 重新连接后的 `mm3a-hid-probe`/`mm3a-usb status`（`0x26`/Gate 0）复测、亮度写入/持久化、设备重启与官方 App 兼容性测试。

## 3. 复现命令

```bash
export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:$HOME/.cargo/bin:$PATH"
python3 -m venv .venv && .venv/bin/pip install unicorn capstone pyelftools   # 仅仿真需要

cargo test -p mm3a-usb
MM3A_REQUIRE_FIRMWARE=1 cargo test -p mm3a-fw
MM3A_REQUIRE_FIRMWARE=1 cargo test --workspace

# 构建 v2-mini（需要本地官方缓存；产物只写 Git 忽略目录）
.venv/bin/python firmware/tools/build_patch.py \
  --profile firmware/patches/profiles/v2-mini.toml \
  --baseline firmware-cache/MM3A-1.2.5.fot \
  --out artifacts/v2-mini/v2-mini.fot \
  --manifest-out artifacts/v2-mini/v2-mini.build.json

# 或走 CLI（自动补 PATH、用内嵌 bundle 复核）
cargo run -p mm3a-fw -- firmware build --profile v2-mini \
  --baseline firmware-cache/MM3A-1.2.5.fot --out artifacts/v2-mini/v2-mini.fot --force
cargo run -p mm3a-fw -- firmware verify artifacts/v2-mini/v2-mini.fot --unicorn --json
.venv/bin/python firmware/tools/mm3a_mini_unicorn_verify.py \
  --fot artifacts/v2-mini/v2-mini.fot --baseline firmware-cache/MM3A-1.2.5.fot

cargo run -p mm3a-usb -- --help
cargo run -p mm3a-usb --bin mm3a-hid-probe -- --help   # 不要运行于真机，除非已获授权
```

`firmware-cache/`、`artifacts/` 已 Git 忽略；`target/`、`.venv/` 也忽略。`Cargo.lock` 建议入库以固定依赖。

## 4. 关键设计决定 / 已知限制

- **v2-mini 亮度线协议**：沿用上游 `HID 0x25` 的 6 字节形状 `[mode=0, bri, 0,0,0, persist]`；固件拒绝非 Stock 模式、非零 RGB、persist 非 0/1、长度非 6。GET 返回 5 字节 `[0,bri,r,g,b]`。CLI 在 SET 后 GET 回读确认。没有引入独立的 RGB/VU 模式。
- **v2-mini 遥测**：实现 `0x26 page=0/1`；不实现 `0x3B`。`max_peq_bands=0`、`ext_cap_bits=0`。非法页/未知/不支持命令无回复（表现为超时），不伪造错误码。
- **v2-mini NVRAM**：复用 `v2_cfg`（Page0 0xC0..0xCF），亮度字节为 cfg 偏移 6；冷启只保留 `LR_REVERSE` 标志在 RAM（不回写），空/坏 CRC 用默认亮度 255 且零写入。
- **Flash 安全语义**：真实刷写缺 `--yes` / 非 TTY 缺 ack → 退出 8，且在 BLE 访问前返回（有测试）。`--dry-run` 仍会扫描/连接 BLE 并做文件与 GAIA F0 型号/版本预检，只是不发送 Auth/Version/Start/数据块。
- **真实 BLE 刷写已执行并收到终块 ACK**：dry-run 已验证扫描/GATT/GAIA F0；随后真实会话完成 1,674 块、收到 `90 8B FF` 并完成 ≥5 秒保连（详见 §2）。**刷后设备是否能正常开机、`v2-mini` 运行状态、`0x26` 回包与官方 App 兼容性尚未验证**；刷写过程的成功仅来自设备 ACK 与工具报告。USB 是否已拔线没有自动检测，依赖交互提示或非 TTY 的 `--ack-usb-unplugged`；供电稳定依赖用户确认。
- **原厂基线只读检查结果**：`hidapi` 在同一 Mac 上收到 `0x0C` 的输入报告（固件版本 `1.2.5`），说明旧“IOKit 完全收不到输入报告”的结论至少不适用于 hidapi 的 `read_timeout` 路径；回包实际是 64 B 还是 63 B 形态未记录原始字节。`0x26 page=0` 在原厂 1.2.5 上 1,000 ms 与 2,500 ms 均无回包（原厂不支持该私有命令，且 `status`/`watch` 依赖它）。**在 v2-mini 上复测 `0x26`/page1 之前，不能宣称 `status`/`watch` 实机可用。**
- **CLI 退出码边界**：`mm3a-usb` 对原厂不支持/不回复的私有命令按读超时退出 3（不是 5）；`Unsupported=5` 类型保留但无自动触发路径（设备没有显式 unsupported 帧）。`info` 能力字段为 `unknown`，不猜测固件版本。
- **verify 范围**：`--unicorn` 已对 v2-mini（专用 M-01..M-07）与既有三档 v2-lite/v2-full/v2-debug（上游套件）全部实际运行通过。stock 官方镜像的 `--unicorn` 标记为 not_applicable（仅哈希/结构验证）。
- **工具链依赖**：v2-mini 哈希基于 LLVM 22.1.8；换 LLVM 版本可能得到不同但静态合法的字节（可用 `mm3a-fw verify` 复核）。Python 构建/仿真依赖 `.venv` 或 `MM3A_PYTHON`。
- **许可**：上游快照/复制代码的许可仍未确认（见 THIRD_PARTY_NOTICES.md）；不要公开分发前未确认。

## 5. 下一步（全部需要用户当次明确授权）

1. **刷后 Gate 0 复测（待用户让设备开机并接回 USB）**：v2-mini 已于 18:23:08 收到终块 ACK；若设备蓝灯待机，按说明长按旋钮 2–3 秒开机，然后接回 USB。经用户确认后先运行 `mm3a-hid-probe`（`0x26 page=0`）与 `mm3a-usb status`，记录 `0x26 page=0/1` 原始回包长度、`profile_id=4` 与字段。此前原厂 1.2.5 上 `0x0C` 原生回包可用、`0x26 page=0` 因不支持而超时（1,000/2,500 ms，退出 3）。若 v2-mini 上仍无回包，再按 `docs/USBCLI_SPEC.md` §8 的 A/B/C 方案评估，不要擅自换路径。
2. 若 v2-mini 上只读 `status` 可用：单独授权做 `brightness set 0/128/255`（先不带 `--persist`，再做一次 `--persist` 重启保持）。
3. 固件：`v2-mini` 真实刷写已于 2027-01-01 18:23:08 完成并收到终块 ACK（保连 5,000 ms）；尚无刷后设备行为证据。若首次从原厂刷入后蓝灯待机，长按旋钮 2–3 秒开机；随后插 USB 做只读复测。之后才讨论官方 Hub 网页/手机 App 兼容性及亮度写入验证（均需逐项授权）。若设备无法启动或无法广播 BLE，只能如实报告，不存在已验证救砖路径。
4. 兼容性：官方 Hub 网页 USB（UAC1 17 档音量、原厂保存、PEQ/其他开关）、官方手机 App BLE（F5 8 段保存后重启仍保留）、静态 no-idle 长时路径、亮度重启保持、手动关机/按键。
5. 未决用户决策：官方客户端版本基线；亮度 `set` 默认临时 vs 持久（当前规格：默认临时，`--persist` 才写）；原生 HID 读不到时改描述符还是 BLE；是否长期维护 v2-mini 对上游的跟踪；新仓库许可证。

## 6. 关键参考

- 上游快照：`reference/mm3a-studio/`（只读，HEAD 746bfde）。
- 协议/硬件：`reference/mm3a-studio/docs/HARDWARE_PROTOCOL_SPEC.md`、`docs/PROTOCOL_NOTES.md`。
- 固件构建/仿真：`reference/mm3a-studio/firmware/README.md`；自有构建树 `firmware/`。
- 安全边界：`reference/mm3a-studio/SECURITY.md`、`docs/FIRMWARE_WORKFLOW.md` §6。
- 原准备阶段事实（官方哈希、三档规模、UAC1/休眠/亮度地址）保留在 `docs/PROTOCOL_NOTES.md` 与 `docs/V2MINI_DESIGN.md`。
