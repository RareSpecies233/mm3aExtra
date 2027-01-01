//! `mm3a-fw` 命令行入口：固件获取、检查、差异、构建、验证与受控 BLE FF15 刷写。

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde::Serialize;

use mm3a_fw::build::{build_firmware, render_human as render_build};
use mm3a_fw::diff::{diff_files, render_human as render_diff, write_report};
use mm3a_fw::error::FwError;
use mm3a_fw::fetch::{default_output_dir, fetch_official, render_human as render_fetch};
use mm3a_fw::flash::{FlashArgs, render_human as render_flash, run_flash};
use mm3a_fw::inspect::{inspect_file, render_human as render_inspect};
use mm3a_fw::verify::{VerifyOptions, render_human as render_verify, verify_file};

#[derive(Debug, Parser)]
#[command(
    name = "mm3a-fw",
    version,
    about = "MOONDROP MM3A 固件工具：获取/检查/差异/构建/验证/受控 BLE FF15 刷写（不接触设备除非显式 flash 且已授权）"
)]
struct Cli {
    /// 仅向 stderr 输出额外诊断。
    #[arg(long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 固件镜像相关子命令。
    Firmware {
        #[command(subcommand)]
        command: FirmwareCommand,
    },
}

#[derive(Debug, Subcommand)]
enum FirmwareCommand {
    /// 获取官方 1.2.5 `.fot` 并校验（默认写入 firmware-cache/）。
    Fetch {
        /// 仅支持 1.2.5；不会自动获取未知版本。
        #[arg(long, default_value = "1.2.5")]
        version: String,
        /// 输出目录（默认 $MM3A_FIRMWARE_CACHE 或当前目录 firmware-cache/）。
        #[arg(long)]
        output: Option<PathBuf>,
        /// 即使已有有效缓存也重新下载；下载内容校验失败绝不覆盖缓存。
        #[arg(long)]
        force: bool,
        /// stdout 输出单行 JSON。
        #[arg(long)]
        json: bool,
    },
    /// 只读检查 `.fot` 容器、解密摘要与 profile 识别。
    Inspect {
        /// 待检查的 `.fot` 文件。
        file: PathBuf,
        /// stdout 输出单行 JSON。
        #[arg(long)]
        json: bool,
    },
    /// 比较两个 `.fot` 的明文差异与补丁锚点对照。
    Diff {
        /// 修改前镜像。
        before: PathBuf,
        /// 修改后镜像。
        after: PathBuf,
        /// stdout 输出单行 JSON。
        #[arg(long)]
        json: bool,
        /// 另外把完整 JSON 报告写入该路径。
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// 从官方 1.2.5 基线构建修改版镜像（调用自有构建器并复核）。
    Build {
        /// profile 名称（v2-lite/v2-full/v2-debug/v2-mini）或自定义 TOML 路径。
        #[arg(long)]
        profile: String,
        /// 官方 1.2.5 基线 `.fot`（只读）。
        #[arg(long)]
        baseline: PathBuf,
        /// 输出镜像（仓库内只允许 artifacts/ 或 firmware-cache/）。
        #[arg(long)]
        out: PathBuf,
        /// 审计清单 JSON 输出路径（默认 `<out>.build.json`）。
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// 同时应用 XRES 静音提示音包（可选构建选项）。
        #[arg(long)]
        xres_silent_pack: bool,
        /// 允许覆盖已有输出文件。
        #[arg(long)]
        force: bool,
        /// stdout 输出单行 JSON。
        #[arg(long)]
        json: bool,
    },
    /// 静态门禁 + 从官方基线重建的逐字节复核；可选 Unicorn 仿真。
    Verify {
        /// 待验证的 `.fot` 文件。
        file: PathBuf,
        /// 期望的 profile；与内容识别不一致时退出 5。
        #[arg(long)]
        profile: Option<String>,
        /// 官方 1.2.5 基线（默认 firmware-cache/MM3A-1.2.5.fot）。
        #[arg(long)]
        baseline: Option<PathBuf>,
        /// 额外运行离线 Unicorn 仿真；skipped 不算 pass（退出 5）。
        #[arg(long)]
        unicorn: bool,
        /// stdout 输出单行 JSON。
        #[arg(long)]
        json: bool,
    },
    /// 受控 BLE FF15 刷写（仅 BLE；--dry-run 只预检与输出计划）。
    Flash {
        /// 待刷写的 `.fot` 镜像（必须通过静态验证）。
        #[arg(long)]
        image: PathBuf,
        /// BLE 外设 peripheral id 或广播名片段；仅一个候选时可省略。
        #[arg(long)]
        device: Option<String>,
        /// 官方 1.2.5 基线（修改版静态验证用，默认 firmware-cache/MM3A-1.2.5.fot）。
        #[arg(long)]
        baseline: Option<PathBuf>,
        /// 只做文件校验、BLE 连接/预检并输出计划，不发送 Auth/Version/Start/任何数据块。
        #[arg(long)]
        dry_run: bool,
        /// 真实刷写必须显式给出；缺少时直接拒绝（退出 8）。
        #[arg(long)]
        yes: bool,
        /// 非交互终端下确认已拔掉 USB-C 线。
        #[arg(long)]
        ack_usb_unplugged: bool,
        /// 非交互终端下确认供电稳定。
        #[arg(long)]
        ack_stable_power: bool,
        /// 等待每个 FF14 通知的超时毫秒（1000..=300000，默认 90000）。
        #[arg(long, default_value_t = 90_000)]
        ack_timeout_ms: u64,
        /// 分片之间的发送间隔毫秒（0..=1000，默认 20）。
        #[arg(long, default_value_t = 20)]
        pacing_ms: u64,
        /// BLE 扫描时长毫秒（500..=30000，默认 3000）。
        #[arg(long, default_value_t = 3_000)]
        scan_timeout_ms: u64,
        /// stdout 输出单行 JSON。
        #[arg(long)]
        json: bool,
    },
}

impl FirmwareCommand {
    fn label(&self) -> &'static str {
        match self {
            Self::Fetch { .. } => "firmware fetch",
            Self::Inspect { .. } => "firmware inspect",
            Self::Diff { .. } => "firmware diff",
            Self::Build { .. } => "firmware build",
            Self::Verify { .. } => "firmware verify",
            Self::Flash { .. } => "firmware flash",
        }
    }
    fn json(&self) -> bool {
        match self {
            Self::Fetch { json, .. } | Self::Inspect { json, .. } | Self::Diff { json, .. } => {
                *json
            }
            Self::Build { json, .. } | Self::Verify { json, .. } => *json,
            Self::Flash { json, .. } => *json,
        }
    }
}

fn print_value<T: Serialize>(json: bool, report: &T, human: String) -> Result<(), FwError> {
    if json {
        let line = serde_json::to_string(report)
            .map_err(|err| FwError::input(format!("无法序列化输出：{err}")))?;
        println!("{line}");
    } else {
        print!("{human}");
    }
    Ok(())
}

fn run_firmware(command: FirmwareCommand, verbose: bool) -> Result<(), FwError> {
    match command {
        FirmwareCommand::Fetch {
            version,
            output,
            force,
            json,
        } => {
            if version != "1.2.5" {
                return Err(FwError::input(format!(
                    "仅支持已登记官方版本 1.2.5，收到 `{version}`"
                )));
            }
            let dir = output.unwrap_or_else(default_output_dir);
            if verbose {
                eprintln!("fetch: version={version}, output_dir={}", dir.display());
            }
            let report = fetch_official(&dir, force)?;
            print_value(json, &report, render_fetch(&report))
        }
        FirmwareCommand::Inspect { file, json } => {
            if verbose {
                eprintln!("inspect: {}", file.display());
            }
            let report = inspect_file(&file)?;
            print_value(json, &report, render_inspect(&report))
        }
        FirmwareCommand::Diff {
            before,
            after,
            json,
            report,
        } => {
            if verbose {
                eprintln!(
                    "diff: before={}, after={}",
                    before.display(),
                    after.display()
                );
            }
            let diff = diff_files(&before, &after)?;
            if let Some(report_path) = report {
                write_report(&report_path, &diff)?;
                if verbose {
                    eprintln!("diff: report written to {}", report_path.display());
                }
            }
            print_value(json, &diff, render_diff(&diff))
        }
        FirmwareCommand::Build {
            profile,
            baseline,
            out,
            manifest,
            xres_silent_pack,
            force,
            json,
        } => {
            let report = build_firmware(
                &profile,
                &baseline,
                &out,
                manifest.as_deref(),
                xres_silent_pack,
                force,
            )?;
            print_value(json, &report, render_build(&report))
        }
        FirmwareCommand::Verify {
            file,
            profile,
            baseline,
            unicorn,
            json,
        } => {
            let report = verify_file(
                &file,
                &VerifyOptions {
                    requested_profile: profile,
                    baseline,
                    unicorn,
                },
            )?;
            print_value(json, &report, render_verify(&report))
        }
        FirmwareCommand::Flash {
            image,
            device,
            baseline,
            dry_run,
            yes,
            ack_usb_unplugged,
            ack_stable_power,
            ack_timeout_ms,
            pacing_ms,
            scan_timeout_ms,
            json,
        } => {
            let report = run_flash(&FlashArgs {
                image,
                device,
                baseline,
                dry_run,
                yes,
                ack_usb_unplugged,
                ack_stable_power,
                ack_timeout_ms,
                pacing_ms,
                scan_timeout_ms,
            })?;
            print_value(json, &report, render_flash(&report))
        }
    }
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().collect();
    let json_hint = raw_args.iter().any(|arg| arg == "--json");
    let cli = match Cli::try_parse_from(&raw_args) {
        Ok(cli) => cli,
        Err(err) => {
            use clap::error::ErrorKind;
            return match err.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                    print!("{err}");
                    ExitCode::SUCCESS
                }
                _ => {
                    if json_hint {
                        let fw = FwError::usage(err.to_string().trim().to_owned());
                        println!("{}", fw.to_json("mm3a-fw").to_string());
                    } else {
                        eprint!("{err}");
                    }
                    ExitCode::from(1)
                }
            };
        }
    };
    let Cli { verbose, command } = cli;
    let Command::Firmware { command } = command;
    let label = command.label();
    let json = command.json();
    match run_firmware(command, verbose) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if json {
                if let Ok(line) = serde_json::to_string(&err.to_json(label)) {
                    println!("{line}");
                }
            } else {
                eprintln!("错误：{}", err.message);
            }
            ExitCode::from(u8::try_from(err.kind.exit_code()).unwrap_or(5))
        }
    }
}
