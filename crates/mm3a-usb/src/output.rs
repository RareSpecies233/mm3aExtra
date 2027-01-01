//! 输出分流：成功 JSON 单行到 stdout，错误 JSON 到 stdout，非 JSON 诊断到 stderr。

use std::ffi::OsString;
use std::io::Write;

use serde::Serialize;

use crate::error::{CliError, EXIT_USAGE};
use crate::human::Style;

pub const SCHEMA_VERSION: u8 = 1;

pub struct Runtime<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    pub verbose: bool,
    pub style: Style,
    pub is_tty: bool,
}

impl<'a> Runtime<'a> {
    pub fn new(out: &'a mut dyn Write, err: &'a mut dyn Write, verbose: bool) -> Self {
        Self {
            out,
            err,
            verbose,
            style: Style::plain(),
            is_tty: false,
        }
    }

    pub fn with_terminal(
        out: &'a mut dyn Write,
        err: &'a mut dyn Write,
        verbose: bool,
        style: Style,
        is_tty: bool,
    ) -> Self {
        Self {
            out,
            err,
            verbose,
            style,
            is_tty,
        }
    }
}

#[derive(Serialize)]
struct ErrorOutput<'a> {
    schema_version: u8,
    ok: bool,
    command: &'a str,
    error: ErrorDetail<'a>,
}

#[derive(Serialize)]
struct ErrorDetail<'a> {
    code: &'a str,
    exit_code: i32,
    message: &'a str,
}

pub fn write_json_line<T: Serialize>(out: &mut dyn Write, value: &T) -> Result<(), CliError> {
    let line = serde_json::to_string(value)
        .map_err(|err| CliError::transport(format!("JSON 序列化失败：{err}")))?;
    writeln!(out, "{line}")
        .and_then(|()| out.flush())
        .map_err(|err| CliError::transport(format!("写入 stdout 失败：{err}")))
}

pub fn write_line(out: &mut dyn Write, line: &str) -> Result<(), CliError> {
    writeln!(out, "{line}")
        .and_then(|()| out.flush())
        .map_err(|err| CliError::transport(format!("写入 stdout 失败：{err}")))
}

/// 发射结构化错误：`--json` 时 stdout 恰好一行 JSON，非 JSON 时 stderr 一行人类可读错误。
pub fn emit_error(
    json_mode: bool,
    command: &str,
    error: &CliError,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    emit_error_with_style(json_mode, Style::plain(), command, error, stdout, stderr)
}

/// 与 `emit_error` 相同的退出码/JSON 逻辑；人类模式支持少量颜色与下一步提示。
pub fn emit_error_with_style(
    json_mode: bool,
    style: Style,
    command: &str,
    error: &CliError,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if json_mode {
        let payload = ErrorOutput {
            schema_version: SCHEMA_VERSION,
            ok: false,
            command,
            error: ErrorDetail {
                code: error.code(),
                exit_code: error.exit_code(),
                message: error.message(),
            },
        };
        if let Ok(line) = serde_json::to_string(&payload) {
            let _ = writeln!(stdout, "{line}");
            let _ = stdout.flush();
        }
    } else {
        let _ = writeln!(stderr, "{} {}", style.bad("错误："), error.message());
        let hint = error.kind().hint();
        if !hint.is_empty() {
            let _ = writeln!(stderr, "{} {}", style.label("提示："), hint);
        }
        let _ = stderr.flush();
    }
    error.exit_code()
}

/// clap 解析失败的统一出口：
/// - `--help` / `--version` 写 stdout 并返回 0；
/// - 参数错误若含 `--json`，stdout 输出结构化 JSON 错误并返回 1（不混 clap 文本）；
/// - 非 JSON 时把 clap 错误写 stderr 并返回 1。
pub fn handle_parse_failure(
    raw_args: &[OsString],
    err: &clap::Error,
    command: &str,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    use clap::error::ErrorKind;

    let rendered = err.render().to_string();
    if matches!(
        err.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
    ) {
        let _ = stdout.write_all(rendered.as_bytes());
        let _ = stdout.flush();
        return 0;
    }
    let json_mode = raw_args
        .iter()
        .skip(1)
        .any(|arg| arg.to_string_lossy() == "--json");
    if json_mode {
        let cli_error = CliError::usage(rendered.trim().to_owned());
        return emit_error(true, command, &cli_error, stdout, stderr);
    }
    let _ = stderr.write_all(rendered.as_bytes());
    let _ = writeln!(
        stderr,
        "\n提示：运行 mm3a-usb help 查看全部命令、参数与示例。"
    );
    let _ = stderr.flush();
    EXIT_USAGE
}
