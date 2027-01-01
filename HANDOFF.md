# HANDOFF — mm3aExtra 实现状态

> 更新时间：2027-01-01
> 当前阶段：**v2-mini 已通过 BLE FF15 刷写并由终块 ACK 确认；刷后 USB HID Gate 0 复测通过（`0x26 page=0/1` 回包，`status` 识别 `V2Mini`）。`mm3a-usb` 人类可用性与电平表优化已交付并重编 Release（默认 50 ms 轮询、约 20 Hz 重绘；SHA-256 `3429098c…3a6c`）。亮度写入/持久化与官方 App 兼容性尚未验证。**

## 1. 已交付（代码）

- `crates/mm3a-usb` → 可执行 `mm3a-usb`（日常 USB HID CLI）与 `mm3a-hid-probe`（Gate 0 只读探针）。
  - `info`、`status [--json]`、`watch [--json] [--interval-ms] [--line]`、`brightness get [--json]`、`brightness set <0..255> [--persist] [--json]`；`help`/`help-all`/`--help-all` 一次看全帮助。
  - 默认中文人类输出、TTY 少量颜色（非 TTY/`NO_COLOR`/`--json`/`--line` 无 ANSI）、中文 `错误：`+`提示：`；`watch` 在 TTY 默认约 20 Hz 精简全屏（备用屏幕、隐藏光标、Ctrl-C/异常恢复终端；数值行与条形图分行、声音条满宽，主音量保持 16 格、前置增益为数值不画条；原始 1s P1/P99 与会话峰、dBFS 平滑/峰值保持/会话峰、`C/c` 重置峰值保持与会话峰；保存彩色原始 VU 条与 dBFS 电平条）；人类文案统一为“可能存在削波”（阈值 `0xFE00`≈99.2% 满刻度，非真实削波判定；次数按采样累计）；`--line` 或非 TTY 自动逐行，`--json` 始终 JSON Lines。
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
  - `mm3a-usb`：119 passed（107 库单测 + 12 二进制测试）；clippy 0 警告（含 2027-01-01 人类可用性与电平表优化新增测试）。
  - `mm3a-fw`：offline_cli 16 passed + **ota_mock 8 passed**（1674 块全流程、版本应答错、设备错误码、ACK 超时、错序、MTU 过小、初始断连、flash 未确认退出 8）。
  - `mm3a-protocol` / `mm3a-fot` / `mm3a-transport` 原有及扩展测试全部通过。
- `python firmware/tools/build_patch.py --validate-profiles` → 4 个 profile 通过。
- `mm3a-fw firmware build --profile v2-mini …` → 产物 857,088 B，SHA-256 `21818b1469f7448a9ebd3967dc312aa182bc7d108a89bf3cd36cd94285e0dc42`，48 块 / 1,414 B，不可变区与 XRES 未变；Rust 内嵌 bundle 重建逐字节一致。
- `mm3a-fw firmware verify artifacts/v2-mini/v2-mini.fot --unicorn --json` → `verified_static_and_unicorn`；v2-mini 专用 Unicorn 用例 **M-01..M-07 全 PASS**（详见 docs/V2MINI_DESIGN.md §7）。
- 既有三档回归：`v2-lite` `14aa8121758f97e3…`（62 块/1971 B）、`v2-full` `77fdbb27ae05af1f…`（96/6563）、`v2-debug` `6b3116127278837a…`（101/7695），均与内嵌 bundle 逐字节一致；三档均通过 `mm3a-fw firmware verify artifacts/regression/<profile>.fot --unicorn --json`（exit 0，`verified_static_and_unicorn`），上游 Unicorn 套件实际运行通过。
- `mm3a-fw firmware verify firmware-cache/MM3A-1.2.5.fot` → `verified_stock`；错误 profile 请求退出 5；缺失 Python 时 `--unicorn` 报 skipped 并退出 5。
- **`mm3a-usb` 人类可用性优化（2027-01-01）**：
  - `help`（无参数）/ `help-all` / `--help-all` 一次输出顶层与全部叶子命令帮助（6 个命令小节；由 clap 定义递归生成）；`help <路径>` 仍可查看单命令；clap 自动英文 help 子命令已禁用。
  - 人类输出改中文（`info`/`status`/`watch` 逐行/`brightness get/set`/错误 `错误：`+`提示：`）；JSON 字段、单行格式、退出码与白名单帧完全不变。
  - 颜色仅在 TTY 且未设置 `NO_COLOR`、`TERM != dumb` 时启用；非 TTY / `--json` / `--line` 均无 ANSI。
  - `watch`：TTY 默认精简全屏（备用屏幕 + 隐藏光标 + 约 20 Hz 重绘）：页眉仅设备名/采样率/轮询间隔/实测刷新 Hz；第二行显示 可能存在削波/可能存在削波次数 + `按 Ctrl-C 退出，按 C 重置峰值记录`；主音量 16 格/静音/前置增益数值合并一行（不画前置增益条）；分区排版：先原始区（左/右/综合三路的原始数值行，含当前 raw + 1s低1% + 1s高1% + 原始会话峰，每行后跟满宽原始条），空行后处理区（左/右 电平、综合 平均的数值行，含瞬时 dBFS/平滑/峰值保持/会话峰、固定 5 字符宽度，每行后跟满宽电平条 `◆`=峰值保持）；不再按声道交替原始与电平；不再显示固件/profile、序号、运行时间、原始码、页脚。`C/c`（stty cbreak，退出恢复终端）仅重置峰值保持、dBFS 会话峰与原始会话峰为当前采样基线（不清 1 秒窗口、可能存在削波次数、平滑与实时电平）。`watch` 默认 `--interval-ms 50`（约 20 Hz 采样），画面约 20 Hz 重绘（50 ms tick）；`--interval-ms 20` 可选 50 Hz 采样但不作默认；tick/轮询按单调时钟调度、逾期丢弃不积压。`page=0` 快照约每秒刷新（主音量/静音/前置增益），全屏不再查询 `0x0C` 固件版本；`page=1` 原始 u16→dBFS 公式、颜色阈值、“可能存在削波”定义与 `C` 语义见 `docs/USBCLI_SPEC.md` §12；`--line`/`--json` 仍只读 page1。
  - 伪终端实测（只读真机）：`watch` 进入/退出备用屏幕序列完整、Ctrl-C 退出码 0、共 10 帧、含 `v2-mini` 与全部标签；`watch --line` 在 TTY 下输出 7 行样本、无 ANSI。真机只读 `info`/`status`/`brightness get` 中文显示已核对（当前设备亮度读数 0/255，未写设备）。
  - Release：`target/release/mm3a-usb`，约 1.3 MB，arm64 Mach-O，SHA-256 `3429098cc4b46f89d3b2dc53e2ba72f919c17848ff32ff65c62a5e4d96903a6c`；版本 `mm3a-usb 0.1.0`。
  - 最新电平表升级（2027-01-01）：新增 `crates/mm3a-usb/src/meter.rs`（raw u16→dBFS、分区、指数平滑 τ=300 ms、峰值保持 1.5 s 后 20 dB/s 回落、会话峰、1 秒原始窗口 P1/P99 线性插值）；保留每个声道原始线性条与 u16 数值并加入绿/黄/橙/红分区着色，新增 dBFS 平滑条、白色 `◆` 峰值保持标记与会话峰；全屏精简布局：数值行与条形图分行、声音条满宽（40..=200 列），主音量 16 格、静音、前置增益数值合并一行（前置增益不画条），不再显示固件/profile/序号/运行时间/原始码/页脚；dBFS 固定 5 字符宽度（空格补齐两位整数位 + 一位小数），raw 值固定 5 位右对齐；新增原始 1s低1%/1s高1% 与原始会话峰（少于 2 样本显示 `—`）；新增 `C/c` 快捷键（`stty -g`/`cbreak -echo`，退出恢复终端，无 unsafe）仅重置峰值保持、dBFS 会话峰与原始会话峰到当前采样基线（不清 1 秒窗口、削波次数、平滑与实时值）；人类文案统一使用“可能存在削波”（阈值 `0xFE00`≈99.2%，采样间隔可能漏检；JSON `clipping` 字段保留）。默认 `--interval-ms` 50 ms；全屏约 20 Hz 重绘并只显示实测刷新 Hz；主音量保持 16 格。107 库 + 12 二进制测试通过、clippy 0；新增 meter/固定宽度/1 秒统计/重置与全屏循环 mock 测试。全屏渲染优化（P0+P1）：首帧清屏一次，后续用 `FrameDiff` 行级差分只重写变化行并清理遗留行；差分单次 `write_all`+一次 flush，无尾换行；彩色条按连续同色段合并 SGR（满宽原始条 ≤5 段转义+复位）。未做真实终端尺寸探测/自动换行/DEC 同步更新。**最新 Release 的实机伪终端复验未运行**：设备被用户 `ttys000` 上既有 `./mm3a-usb watch --interval-ms 20`（PID 11997）独占，打开失败（exclusive access）；未杀用户进程、未写入设备。此前实机只读 PTY 结果对应更早版本。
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
- **已运行（2027-01-01 18:32 起，刷后只读复测，用户确认 USB 已连接）**：
  - 18:27 第一次复测时 `ioreg -p IOUSB` 显示 USB 总线上没有 MM3A（0 个匹配节点），`hidapi`/`mm3a-usb` 均 `not_found`；用户随后确认设备实际可用并接入 USB。18:32 起 `ioreg` 显示 `MOONDROP MM3A` 节点（3 个匹配条目）；**该缺失发生在打开任何 HID 设备之前，本次对照未复现“探针导致切蓝牙断开”**。
  - 受控只读序列：`info` → 复查 USB → `mm3a-hid-probe` → 复查 USB → `status` → 复查 USB → `brightness get`。每一步之后 `ioreg` 的 MOONDROP 节点数都保持 3，没有观察到模式切换或断开。
  - `mm3a-usb info --json` → exit 0；路径 `DevSrvsID:4294978224`，vendor collection usage page `0x008C` 存在；HID `0x0C` 读回版本字符串仍为 `1.2.5`（v2-mini 未修改版本号，不能据此判断 profile）。
  - `mm3a-hid-probe --json --timeout-ms 1000` → **exit 0，`received=true`、`valid_response=true`、`elapsed_ms=4`、`response_len=64`**；响应开头 `4b8026182004…`（`LEN=24`，payload `p[0]=0x20`、`p[1]=0x04` → `profile_id=4`）。
  - `mm3a-usb status --json` → exit 0，`atomic=false`；`snapshot.track=V2Mini`、`source=Usb`、`master_volume=3`、`muted=false`、`eq_preset=CustomPeq`、`lr_reverse=false`、`sleep.auto_sleep_enabled=false, timeout_sec=0`、`led: mode=stock, brightness=255, rgb=[10,10,10]`、`sample_rate_hz=96000`、`ldac_hires=true`、`prompt_tone_muted=true`、`awake=true`；`telemetry: left=1, right=1, average=0, sample_rate_hz=96000, sample_rate_raw=10, bt_state=0, clipping=false`（`max_peq_bands`/`ext_cap_bits` 未上报，符合 v2-mini 无 18 段能力）。
  - `mm3a-usb brightness get --json` → exit 0，`brightness=255, mode=stock, rgb=[10,10,10]`。
  - **未发送任何写帧**：未调用 `brightness set`、未 `--persist`、未重启、未再次刷写。证据在 `artifacts/notes/postflash-2027-01-01-run2/`（以及初次 not_found 的 `postflash-2027-01-01/`，Git 忽略）。
- **未运行（刷后）**：亮度 SET/`--persist`/重启保持、设备重启、官方 Hub 网页/手机 App 兼容性、长时禁休眠与手动关机验证。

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
- **真实 BLE 刷写与刷后只读验证已完成**：dry-run、刷写（终块 ACK、≥5 秒保连）、刷后 USB 枚举、`v2-mini` 运行识别（`track=V2Mini` 与 `0x26` 的 `profile_id=4`）以及 `brightness get` 均已实测。**未实测**：亮度 SET 与 `--persist`、重启后亮度保持、官方 Hub 网页/手机 App 兼容性、长时禁休眠、`watch` 单独运行；刷写过程成功依据设备 ACK 与工具报告。
- **Gate 0 已在 `v2-mini` 上通过**：`0x26 page=0` 回包合法（4 ms，64 B，`profile_id=4`），`status` 的 page0/page1 均可解码（`V2Mini`）。原厂 1.2.5 上仅 `0x0C` 可用、`0x26` 因不支持超时（1,000/2,500 ms）。`info` 的 `firmware_version` 仍显示 `1.2.5`（未改版本号）；识别 `v2-mini` 应看快照 `profile_id=4`/`track=V2Mini`。受控对照中未观察到探针切蓝牙/断开 USB；打开 HID 或模式切换的确切触发条件尚需进一步确认，USB 输入模式下目前稳定可用。
- **CLI 退出码边界**：`mm3a-usb` 对原厂不支持/不回复的私有命令按读超时退出 3（不是 5）；`Unsupported=5` 类型保留但无自动触发路径（设备没有显式 unsupported 帧）。`info` 能力字段为 `unknown`，不猜测固件版本。
- **verify 范围**：`--unicorn` 已对 v2-mini（专用 M-01..M-07）与既有三档 v2-lite/v2-full/v2-debug（上游套件）全部实际运行通过。stock 官方镜像的 `--unicorn` 标记为 not_applicable（仅哈希/结构验证）。
- **工具链依赖**：v2-mini 哈希基于 LLVM 22.1.8；换 LLVM 版本可能得到不同但静态合法的字节（可用 `mm3a-fw verify` 复核）。Python 构建/仿真依赖 `.venv` 或 `MM3A_PYTHON`。
- **许可**：上游快照/复制代码的许可仍未确认（见 THIRD_PARTY_NOTICES.md）；不要公开分发前未确认。

## 5. 下一步（全部需要用户当次明确授权）

1. **（已完成）刷后 Gate 0 只读复测**：`mm3a-hid-probe` 收到合法 `0x26 page=0` 回包（4 ms，64 B，`profile_id=4`）；`mm3a-usb status` 成功解码 page0/page1 并识别 `V2Mini`；`brightness get` 只读成功（255）。
2. **待单独授权：亮度写入与持久化**——先 `brightness set 128 --json`（不带 `--persist`，验证即时生效与 0x25 SET 回读）；再选择 0/255 与一次 `--persist`，重启确认亮度保持。当前尚无任何写帧。
3. **待授权：官方 Hub 网页 USB 兼容性**（枚举、UAC1 17 档系统音量/静音、原厂 PEQ/EQ 保存、其他原厂开关）与 **官方手机 App BLE 兼容性**（`F5 0x0A06` 8 段 PEQ 保存后重启仍保留、App 不误触发升级/覆盖自定义固件）；需要用户提供客户端版本基线。
4. **待授权/长时验证**：静态禁自动休眠的 1,139 s、9,000 s、180 s 路径真实等待测试；手动关机/实体按键；`watch` 实机长跑与 20–1000 ms 间隔；官方 App 同时打开时的行为。
5. 未决用户决策：官方客户端版本基线；亮度 `set` 默认临时 vs 持久（当前规格/实现：默认临时，`--persist` 才写）；打开 HID/输入源与 USB 枚举稳定性的精确关系（如遇到切蓝牙）；是否长期维护 v2-mini 对上游的跟踪；新仓库许可证。

## 6. 关键参考

- 上游快照：`reference/mm3a-studio/`（只读，HEAD 746bfde）。
- 协议/硬件：`reference/mm3a-studio/docs/HARDWARE_PROTOCOL_SPEC.md`、`docs/PROTOCOL_NOTES.md`。
- 固件构建/仿真：`reference/mm3a-studio/firmware/README.md`；自有构建树 `firmware/`。
- 安全边界：`reference/mm3a-studio/SECURITY.md`、`docs/FIRMWARE_WORKFLOW.md` §6。
- 原准备阶段事实（官方哈希、三档规模、UAC1/休眠/亮度地址）保留在 `docs/PROTOCOL_NOTES.md` 与 `docs/V2MINI_DESIGN.md`。
