//! `mm3a-usb` clap 4 参数定义与真实后端入口。

use std::ffi::OsString;
use std::io::{IsTerminal, Write};

use clap::{Args, CommandFactory, Parser, Subcommand};

use crate::commands::execute_with_backend_with_terminal;
use crate::error::CliError;
use crate::human;
use crate::output::{emit_error, handle_parse_failure};
use crate::transport::RealHidBackend;

pub const TIMEOUT_MIN_MS: u64 = 100;
pub const TIMEOUT_MAX_MS: u64 = 5_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 1_000;
pub const DEFAULT_INTERVAL_MS: u64 = 50;

pub fn parse_timeout_ms(text: &str) -> Result<u64, String> {
    let value: u64 = text
        .parse()
        .map_err(|_| format!("超时必须为 {TIMEOUT_MIN_MS}..{TIMEOUT_MAX_MS} 的整数（毫秒）"))?;
    if (TIMEOUT_MIN_MS..=TIMEOUT_MAX_MS).contains(&value) {
        Ok(value)
    } else {
        Err(format!(
            "超时必须在 {TIMEOUT_MIN_MS}..{TIMEOUT_MAX_MS} ms 范围内，实际为 {value}"
        ))
    }
}

pub fn parse_interval_ms(text: &str) -> Result<u64, String> {
    let value: u64 = text
        .parse()
        .map_err(|_| "间隔必须为 20..1000 的整数（毫秒）".to_owned())?;
    if (20..=1_000).contains(&value) {
        Ok(value)
    } else {
        Err(format!("间隔必须在 20..1000 ms 范围内，实际为 {value}"))
    }
}

pub fn parse_brightness(text: &str) -> Result<u8, String> {
    let value: i64 = text
        .parse()
        .map_err(|_| "亮度必须为 0..255 的整数".to_owned())?;
    u8::try_from(value).map_err(|_| format!("亮度必须在 0..255 范围内，实际为 {value}"))
}

#[derive(Debug, Clone, Args)]
pub struct GlobalArgs {
    /// 指定 HID 设备路径（多台设备或自动发现失败时使用；路径可用 info 查看）
    #[arg(long, global = true, value_name = "PATH")]
    pub device: Option<String>,

    /// 单次 HID 请求超时毫秒数（100..=5000）
    #[arg(
        long,
        global = true,
        value_name = "MS",
        default_value_t = DEFAULT_TIMEOUT_MS,
        value_parser = parse_timeout_ms
    )]
    pub timeout_ms: u64,

    /// 向 stderr 输出额外诊断（原始帧、耗时等；不污染 stdout）
    #[arg(long, global = true)]
    pub verbose: bool,

    /// 输出单行 JSON / JSON Lines（适合脚本；不使用颜色或全屏刷新）
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Debug, Clone, Subcommand)]
#[command(disable_help_subcommand = true)]
pub enum BrightnessCommand {
    /// 读取当前亮度（HID 0x25 READ）
    #[command(
        after_long_help = "示例：\n  mm3a-usb brightness get\n  mm3a-usb brightness get --json\n  mm3a-usb brightness get --verbose\n\n只读操作：读取亮度、模式与 RGB 保留值，不写设备。\n默认中文输出；--verbose 额外显示 RGB 保留值。"
    )]
    Get,
    /// 设置亮度（Stock 模式、RGB 全零的最小亮度子集；默认不写 Flash）
    #[command(
        after_long_help = "示例：\n  mm3a-usb brightness set 128             临时设置（只改 RAM，立即生效）\n  mm3a-usb brightness set 128 --persist   持久化到 Flash（重启后保留）\n  mm3a-usb brightness set 255 --json      脚本模式\n\n亮度范围 0..=255；0 为最暗/熄灭，255 为原始最大亮度。\n默认只改 RAM 并立即生效，不写 Flash；加 --persist 才写入 NVRAM。\n写入后会立即回读确认，回读不一致将报错退出。"
    )]
    Set {
        /// 目标亮度（0..=255；0 最暗/熄灭，255 最大）
        #[arg(value_name = "0..255", value_parser = parse_brightness)]
        brightness: u8,
        /// 持久化到 Flash（写入 NVRAM，重启后保留；默认仅本次生效）
        #[arg(long)]
        persist: bool,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// 列出匹配 VID 0x35D8 / PID 0x012E 的 HID 设备；可只读查询固件版本（0x0C）
    #[command(
        after_long_help = "示例：\n  mm3a-usb info\n  mm3a-usb info --json\n  mm3a-usb --device <路径> info\n\n只读操作：枚举设备并通过 HID 0x0C 查询固件版本，不写设备。\n默认只显示选中设备的关键信息；加 --verbose 查看全部 HID 接口与原始字段。"
    )]
    Info,
    /// 分别读取 HID 0x26 page=0（状态快照）与 page=1（VU/采样率遥测）；两者非原子
    #[command(
        after_long_help = "示例：\n  mm3a-usb status\n  mm3a-usb status --json\n  mm3a-usb status --verbose\n\n分别读取 page=0 状态快照与 page=1 实时遥测，两者是两次独立请求，\n不是同一时刻的原子快照（--json 中 atomic=false）。\n只读操作，需要设备运行 v2-mini 或兼容固件。"
    )]
    Status,
    /// 固定轮询 HID 0x26 page=1；TTY 默认精简全屏（约 20 Hz 重绘；固定宽度电平/原始 1s 统计/C 重置峰值/可能存在削波），--line 逐行；轮询默认 50 ms（20..=1000）
    #[command(
        after_long_help = "示例：\n  mm3a-usb watch                    全屏刷新（仅 TTY；按 Ctrl-C 退出）\n  mm3a-usb watch --interval-ms 20   更高采样率（50 Hz 轮询；链路不稳时可能丢样）\n  mm3a-usb watch --line             逐行输出（无清屏/无颜色）\n  mm3a-usb watch --json             输出 JSON Lines（始终逐行）\n\n全屏画面约 20 Hz 本地重绘（50 ms tick）；page=1 遥测按 --interval-ms 轮询（默认 50 ms ≈ 20 Hz，范围 20..=1000 ms）。\n精简布局：\n  页眉：设备名 · 采样率 · 轮询间隔 · 实测刷新 Hz\n  第二行：可能存在削波 · 可能存在削波次数 · 按 Ctrl-C 退出，按 C 重置峰值记录\n  主音量（16 格）· 静音 · 前置增益数值（不画条，不拉宽）\n  分区排版：先原始区（左/右/综合三路的原始数值行 + 满宽原始条，全部排在一起），\n          空行后处理区（左/右 电平、综合 平均的数值行 + 满宽 dBFS 条）；不再按声道交替。\n          原始数值行含当前 raw + 1s低1% + 1s高1% + 原始会话峰；底部条 ◆=峰值保持\n所有可变数值固定宽度：dBFS 字段固定 5 字符（符号 + 两位整数位 + 小数点 + 一位小数；整数不足补空格），\n如 -22.1 / -0.3；raw 值右对齐 5 位；数值变化不会导致行长度抖动。\n原始 1s低1%/1s高1%：最近 1 秒原始 u16 样本的 P1/P99 线性插值（少于 2 个样本显示 —），不增加 HID 请求。\n快捷键：C 或 c 仅把峰值保持、dBFS 会话峰与原始会话峰重置为当前采样基线；不清 1s 窗口、可能存在削波次数、平滑与实时电平。\n“可能存在削波”= 设备标志或采样峰值 >= 0xFE00（约 99.2% 满刻度）；不代表真实波形削波或必然失真，\n采样间隔内的事件也可能漏检；次数按采样帧累计、退出清零，不是设备终身计数；--json 保留 clipping 字段以兼容脚本。\n渲染：首帧清屏一次，后续按行差分只重写变化行（绝对定位+清行尾）；差分单次写入、无尾换行；彩色条按连续同色段合并 ANSI，不逐格输出转义。\n\nstdout 不是终端时自动使用逐行模式；--line 与 --json 只输出 page=1 遥测（不额外读取 page=0），\n--json 始终输出无 ANSI 的 JSON Lines。"
    )]
    Watch {
        /// page=1 轮询间隔毫秒数（20..=1000；默认 50 ms ≈ 20 Hz）
        #[arg(
            long,
            value_name = "MS",
            default_value_t = DEFAULT_INTERVAL_MS,
            value_parser = parse_interval_ms
        )]
        interval_ms: u64,
        /// 强制逐行输出（不用全屏刷新；无颜色、无清屏，适合管道与日志）
        #[arg(long)]
        line: bool,
    },
    /// 显示全部命令的完整帮助（等同于 mm3a-usb help）
    #[command(
        after_long_help = "示例：\n  mm3a-usb help-all\n  mm3a-usb --help-all\n  mm3a-usb help\n\n一次性列出全部子命令的用法、参数、示例与注意事项。"
    )]
    HelpAll,
    /// 读取或设置指示灯亮度（HID 0x25）
    #[command(
        subcommand,
        after_long_help = "子命令：\n  get  读取当前亮度\n  set  设置亮度（默认只改 RAM；--persist 才持久化）\n\n查看单个子命令帮助：mm3a-usb help brightness get 或 mm3a-usb brightness set --help"
    )]
    Brightness(BrightnessCommand),
}

impl Command {
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Status => "status",
            Self::Watch { .. } => "watch",
            Self::HelpAll => "help-all",
            Self::Brightness(BrightnessCommand::Get) => "brightness get",
            Self::Brightness(BrightnessCommand::Set { .. }) => "brightness set",
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "mm3a-usb",
    version,
    disable_help_subcommand = true,
    about = "MOONDROP MM3A 日常 USB HID CLI：亮度、只读状态、VU 与采样率",
    long_about = "只发送白名单命令：HID 0x0C 版本读取、0x26 page=0/1 只读、0x25 亮度读取与 Stock 最小亮度子集写入。不提供刷机、OTA、清配对、关机或音量写入。",
    after_long_help = "常用示例：\n  mm3a-usb info                         查看设备与固件版本\n  mm3a-usb status                       中文状态快照与遥测\n  mm3a-usb watch                        全屏实时电平表（约 20 Hz 重绘；默认 50 ms 轮询）\n  mm3a-usb watch --line                 逐行输出遥测（无全屏、无颜色）\n  mm3a-usb brightness get               读取当前亮度\n  mm3a-usb brightness set 128           临时设置亮度（不写 Flash）\n  mm3a-usb brightness set 128 --persist 持久化亮度\n\n全局参数（--device、--timeout-ms、--verbose、--json）可放在命令前或命令后。\n脚本请使用 --json；人类可读输出默认中文。\n一次查看全部命令完整帮助：mm3a-usb help（或 mm3a-usb help-all / --help-all）"
)]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,
    #[command(subcommand)]
    pub command: Command,
}

fn guess_command(raw_args: &[OsString]) -> String {
    let words: Vec<String> = raw_args
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let has = |word: &str| words.iter().any(|item| item == word);
    if has("brightness") {
        if has("get") {
            "brightness get".to_owned()
        } else if has("set") {
            "brightness set".to_owned()
        } else {
            "brightness".to_owned()
        }
    } else if has("info") {
        "info".to_owned()
    } else if has("status") {
        "status".to_owned()
    } else if has("watch") {
        "watch".to_owned()
    } else if has("help-all") || has("--help-all") {
        "help-all".to_owned()
    } else {
        "mm3a-usb".to_owned()
    }
}

/// `mm3a-usb help-all` 或 `mm3a-usb --help-all`（允许全局选项在前）。
fn is_help_all_request(raw_args: &[OsString]) -> bool {
    let mut skip_value = false;
    for arg in raw_args.iter().skip(1) {
        let word = arg.to_string_lossy();
        if skip_value {
            skip_value = false;
            continue;
        }
        match word.as_ref() {
            "--help-all" => return true,
            "--device" | "--timeout-ms" | "--interval-ms" => {
                skip_value = true;
            }
            _ if word.starts_with('-') => {}
            "help-all" => return true,
            _ => return false,
        }
    }
    false
}

/// 解析 `mm3a-usb help [命令路径...]`；返回 `None` 表示不是 help 调用。
fn parse_help_request(raw_args: &[OsString]) -> Option<Vec<String>> {
    let mut after_help = false;
    let mut path = Vec::new();
    let mut skip_value = false;
    for arg in raw_args.iter().skip(1) {
        let word = arg.to_string_lossy().into_owned();
        if skip_value {
            skip_value = false;
            continue;
        }
        if !after_help {
            match word.as_str() {
                "--device" | "--timeout-ms" | "--interval-ms" => skip_value = true,
                "help" => after_help = true,
                _ if word.starts_with('-') => {}
                _ => return None,
            }
        } else if !word.starts_with('-') {
            path.push(word);
        }
    }
    after_help.then_some(path)
}

fn render_children(
    parent: &clap::Command,
    prefix: &str,
    out: &mut dyn Write,
) -> std::io::Result<()> {
    for sub in parent.get_subcommands() {
        let name = sub.get_name();
        if name == "help" {
            continue;
        }
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix} {name}")
        };
        let has_children = sub
            .get_subcommands()
            .any(|child| child.get_name() != "help");
        if has_children {
            render_children(sub, &path, out)?;
            continue;
        }
        let mut rendered = sub.clone().bin_name(format!("mm3a-usb {path}"));
        writeln!(out, "\n{}", "─".repeat(72))?;
        writeln!(out, "命令：mm3a-usb {path}")?;
        writeln!(out, "{}", rendered.render_long_help())?;
    }
    Ok(())
}

/// 一次性输出总览与全部叶子命令的完整帮助（由 clap 定义生成，避免手写漂移）。
pub fn print_all_help(out: &mut dyn Write) -> std::io::Result<()> {
    let command = Cli::command();
    let mut top = command.clone();
    writeln!(out, "{}", top.render_long_help())?;
    render_children(&command, "", out)?;
    out.flush()
}

/// 渲染单个命令路径（如 `["brightness", "set"]`）的长帮助；未知路径返回 `Ok(false)`。
pub fn print_command_help(path: &[String], out: &mut dyn Write) -> std::io::Result<bool> {
    let mut cursor = Cli::command();
    let mut full = String::new();
    for segment in path {
        let Some(mut child) = cursor
            .get_subcommands()
            .find(|command| command.get_name() == segment.as_str())
            .cloned()
        else {
            return Ok(false);
        };
        if !full.is_empty() {
            full.push(' ');
        }
        full.push_str(segment);
        child = child.bin_name(format!("mm3a-usb {full}"));
        cursor = child;
    }
    writeln!(out, "{}", cursor.render_long_help())?;
    out.flush()?;
    Ok(true)
}

pub fn run_real_cli(cli: &Cli, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let mut backend = RealHidBackend::new();
    let is_tty = std::io::stdout().is_terminal();
    let color = is_tty && human::color_allowed();
    execute_with_backend_with_terminal(cli, &mut backend, stdout, stderr, is_tty, color)
}

pub fn run_from_args(args: &[OsString]) -> i32 {
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();
    if is_help_all_request(args) {
        return match print_all_help(&mut out) {
            Ok(()) => 0,
            Err(error) => {
                let _ = writeln!(err, "错误：写入帮助输出失败：{error}");
                3
            }
        };
    }
    if let Some(path) = parse_help_request(args) {
        if path.is_empty() {
            return match print_all_help(&mut out) {
                Ok(()) => 0,
                Err(error) => {
                    let _ = writeln!(err, "错误：写入帮助输出失败：{error}");
                    3
                }
            };
        }
        return match print_command_help(&path, &mut out) {
            Ok(true) => 0,
            Ok(false) => {
                let json = args
                    .iter()
                    .skip(1)
                    .any(|arg| arg.to_string_lossy() == "--json");
                let error = CliError::usage(format!(
                    "未知命令路径：mm3a-usb {}（运行 mm3a-usb help 查看全部命令）",
                    path.join(" ")
                ));
                emit_error(json, "help", &error, &mut out, &mut err)
            }
            Err(error) => {
                let _ = writeln!(err, "错误：写入帮助输出失败：{error}");
                3
            }
        };
    }
    match Cli::try_parse_from(args.iter().cloned()) {
        Ok(cli) => run_real_cli(&cli, &mut out, &mut err),
        Err(clap_error) => {
            let command = guess_command(args);
            handle_parse_failure(args, &clap_error, &command, &mut out, &mut err)
        }
    }
}
