//! 只读 `mm3a-hid-probe`：发送一次 `HID 0x26 page=0` 读取并等待 `0x4B` 回包。
//! 不发送任何写命令、不自动重试；仅用于传输层诊断（Gate 0）。

use std::ffi::OsString;
use std::io::Write;
use std::time::Instant;

use clap::Parser;
use mm3a_protocol::constants::HID_SNAPSHOT_PAYLOAD_LEN;
use mm3a_protocol::constants::{HID_OP_READ, HID_REPORT_ID};
use mm3a_protocol::hid::HidCommand;
use serde::Serialize;

use crate::allowlist::{self, SnapshotPage};
use crate::cli::parse_timeout_ms;
use crate::error::CliError;
use crate::output::{
    SCHEMA_VERSION, emit_error, handle_parse_failure, write_json_line, write_line,
};
use crate::transport::{DeviceBackend, RealHidBackend, TransportError, select_device};
use crate::util::{hex_encode, hex_preview};

const RESPONSE_PREVIEW_BYTES: usize = 32;
const PROBE_EXIT_FAILURE: i32 = 3;

#[derive(Debug, Parser)]
#[command(
    name = "mm3a-hid-probe",
    version,
    about = "只读 MM3A HID 0x26 page=0 传输探针：绝不写设备、不自动重试"
)]
pub struct ProbeCli {
    /// 指定 HID 设备路径（默认自动选择唯一 vendor collection）
    #[arg(long, value_name = "PATH")]
    pub device: Option<String>,

    /// 等待回包的超时（毫秒，范围 100..5000）
    #[arg(long, value_name = "MS", default_value_t = 1_000, value_parser = parse_timeout_ms)]
    pub timeout_ms: u64,

    /// 向 stdout 输出单行 JSON 结果（含失败详情）
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Serialize)]
struct ProbeErrorJson {
    code: &'static str,
    exit_code: i32,
    message: String,
}

#[derive(Debug, Serialize)]
struct ProbeOutput {
    schema_version: u8,
    ok: bool,
    command: &'static str,
    device_path: String,
    request_hex: String,
    received: bool,
    valid_response: bool,
    elapsed_ms: u64,
    timeout_ms: u64,
    response_hex: Option<String>,
    response_len: usize,
    error: Option<ProbeErrorJson>,
}

fn emit_probe_output(
    json_mode: bool,
    output: &ProbeOutput,
    stdout: &mut dyn Write,
) -> Result<(), CliError> {
    if json_mode {
        return write_json_line(stdout, output);
    }
    let mut lines = vec![
        format!("device_path: {}", output.device_path),
        format!("request_hex: {}", output.request_hex),
        format!("received: {}", output.received),
        format!("valid_response: {}", output.valid_response),
        format!("elapsed_ms: {}", output.elapsed_ms),
        format!("timeout_ms: {}", output.timeout_ms),
        format!(
            "response_hex: {}",
            output.response_hex.as_deref().unwrap_or("(none)")
        ),
        format!("response_len: {}", output.response_len),
    ];
    if let Some(error) = &output.error {
        lines.push(format!(
            "error: [{}] exit={} {}",
            error.code, error.exit_code, error.message
        ));
    } else {
        lines.push("error: (none)".to_owned());
    }
    write_line(stdout, &lines.join("\n"))
}

fn report_early_error(
    json_mode: bool,
    error: &CliError,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    emit_error(json_mode, "probe", error, stdout, stderr)
}

/// 用注入的 backend 运行探针（单元测试用 mock；真实二进制用 `RealHidBackend`）。
pub fn run_probe_with_backend(
    cli: &ProbeCli,
    backend: &mut dyn DeviceBackend,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let devices = match backend.list_devices() {
        Ok(devices) => devices,
        Err(error) => return report_early_error(cli.json, &error, stdout, stderr),
    };
    let selected = match select_device(&devices, cli.device.as_deref()) {
        Ok(device) => device,
        Err(error) => return report_early_error(cli.json, &error, stdout, stderr),
    };
    // 唯一允许的探针请求：固定 HID 0x26 page=0 只读。
    let request = match allowlist::status_snapshot_read(SnapshotPage::Status) {
        Ok(frame) => frame,
        Err(error) => return report_early_error(cli.json, &error, stdout, stderr),
    };
    let mut transport = match backend.open(&selected) {
        Ok(transport) => transport,
        Err(error) => return report_early_error(cli.json, &error, stdout, stderr),
    };

    let request_hex = hex_encode(&request);
    let start = Instant::now();
    let mut received = false;
    let mut response: Option<[u8; 64]> = None;
    let mut failure: Option<ProbeErrorJson> = None;

    match transport.write_frame(&request) {
        Err(error) => {
            failure = Some(ProbeErrorJson {
                code: "transport",
                exit_code: PROBE_EXIT_FAILURE,
                message: format!("发送 HID 0x26 page=0 请求失败：{error}"),
            });
        }
        Ok(()) => match transport.read_frame(cli.timeout_ms) {
            Err(error) => {
                let code = match error {
                    TransportError::Timeout { .. } => "timeout",
                    TransportError::Protocol { .. } => "protocol",
                    TransportError::Io { .. } | TransportError::Identity { .. } => "transport",
                };
                failure = Some(ProbeErrorJson {
                    code,
                    exit_code: PROBE_EXIT_FAILURE,
                    message: format!("未收到有效回包：{error}"),
                });
            }
            Ok(frame) => {
                received = true;
                let expected_cmd = HidCommand::StatusSnapshot.as_u8();
                let valid = frame[0] == HID_REPORT_ID
                    && frame[1] == HID_OP_READ
                    && frame[2] == expected_cmd
                    && frame[3] == HID_SNAPSHOT_PAYLOAD_LEN;
                if !valid {
                    failure = Some(ProbeErrorJson {
                        code: "unexpected_response",
                        exit_code: PROBE_EXIT_FAILURE,
                        message: format!(
                            "收到回包但不是预期的 0x4B 0x26 page=0 读取响应：report_id=0x{:02X} op=0x{:02X} cmd=0x{:02X} len={}",
                            frame[0], frame[1], frame[2], frame[3]
                        ),
                    });
                }
                response = Some(frame);
            }
        },
    }

    let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let response_hex = response
        .as_ref()
        .map(|frame| hex_preview(frame, RESPONSE_PREVIEW_BYTES));
    let response_len = response.as_ref().map_or(0, |frame| frame.len());
    let ok = failure.is_none();
    let exit_code = failure.as_ref().map_or(0, |error| error.exit_code);
    let output = ProbeOutput {
        schema_version: SCHEMA_VERSION,
        ok,
        command: "probe",
        device_path: selected.path.clone(),
        request_hex,
        received,
        valid_response: ok && received,
        elapsed_ms,
        timeout_ms: cli.timeout_ms,
        response_hex,
        response_len,
        error: failure,
    };
    let _ = emit_probe_output(cli.json, &output, stdout);
    exit_code
}

pub fn run_real_probe_with_writers(
    cli: &ProbeCli,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let mut backend = RealHidBackend::new();
    run_probe_with_backend(cli, &mut backend, stdout, stderr)
}

pub fn run_from_args(args: &[OsString]) -> i32 {
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();
    match ProbeCli::try_parse_from(args.iter().cloned()) {
        Ok(cli) => run_real_probe_with_writers(&cli, &mut out, &mut err),
        Err(clap_error) => handle_parse_failure(args, &clap_error, "probe", &mut out, &mut err),
    }
}
