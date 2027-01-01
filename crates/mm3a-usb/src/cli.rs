//! `mm3a-usb` clap 4 参数定义与真实后端入口。

use std::ffi::OsString;
use std::io::Write;

use clap::{Args, Parser, Subcommand};

use crate::commands::execute_with_backend;
use crate::output::handle_parse_failure;
use crate::transport::RealHidBackend;

pub const TIMEOUT_MIN_MS: u64 = 100;
pub const TIMEOUT_MAX_MS: u64 = 5_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 1_000;
pub const DEFAULT_INTERVAL_MS: u64 = 100;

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
    /// 指定 HID 设备路径（自动发现失败或多台设备时使用）
    #[arg(long, global = true, value_name = "PATH")]
    pub device: Option<String>,

    /// 单次请求超时（毫秒，范围 100..5000）
    #[arg(
        long,
        global = true,
        value_name = "MS",
        default_value_t = DEFAULT_TIMEOUT_MS,
        value_parser = parse_timeout_ms
    )]
    pub timeout_ms: u64,

    /// 仅向 stderr 输出诊断信息
    #[arg(long, global = true)]
    pub verbose: bool,

    /// 成功与错误均向 stdout 输出单行 JSON（watch 为 JSON Lines）
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Debug, Clone, Subcommand)]
pub enum BrightnessCommand {
    /// 读取当前亮度（HID 0x25 READ）
    Get,
    /// 设置亮度（Stock 模式、RGB 全零的最小亮度子集；默认不写 Flash）
    Set {
        /// 亮度 0..255
        #[arg(value_name = "0..255", value_parser = parse_brightness)]
        brightness: u8,
        /// 持久化到 Flash（仅将 0x25 payload 第 6 字节置 1；默认 0）
        #[arg(long)]
        persist: bool,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// 列出匹配 VID 0x35D8 / PID 0x012E 的 HID 设备；可只读查询固件版本（0x0C）
    Info,
    /// 分别读取 HID 0x26 page=0（状态快照）与 page=1（VU/采样率遥测）；两者非原子
    Status,
    /// 固定轮询 HID 0x26 page=1（VU/采样率），逐行输出；间隔 20..1000 ms
    Watch {
        /// 轮询间隔（毫秒，范围 20..1000）
        #[arg(
            long,
            value_name = "MS",
            default_value_t = DEFAULT_INTERVAL_MS,
            value_parser = parse_interval_ms
        )]
        interval_ms: u64,
    },
    /// 读取或设置指示灯亮度（HID 0x25）
    #[command(subcommand)]
    Brightness(BrightnessCommand),
}

impl Command {
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Status => "status",
            Self::Watch { .. } => "watch",
            Self::Brightness(BrightnessCommand::Get) => "brightness get",
            Self::Brightness(BrightnessCommand::Set { .. }) => "brightness set",
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "mm3a-usb",
    version,
    about = "MOONDROP MM3A 日常 USB HID CLI：亮度、只读状态、VU 与采样率",
    long_about = "只发送白名单命令：HID 0x0C 版本读取、0x26 page=0/1 只读、0x25 亮度读取与 Stock 最小亮度子集写入。不提供刷机、OTA、清配对、关机或音量写入。"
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
    } else {
        "mm3a-usb".to_owned()
    }
}

pub fn run_real_cli(cli: &Cli, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let mut backend = RealHidBackend::new();
    execute_with_backend(cli, &mut backend, stdout, stderr)
}

pub fn run_from_args(args: &[OsString]) -> i32 {
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();
    match Cli::try_parse_from(args.iter().cloned()) {
        Ok(cli) => run_real_cli(&cli, &mut out, &mut err),
        Err(clap_error) => {
            let command = guess_command(args);
            handle_parse_failure(args, &clap_error, &command, &mut out, &mut err)
        }
    }
}
