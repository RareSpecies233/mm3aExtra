//! 真实二进制的参数错误/帮助路径测试：只调用不会触发 `hidapi` 设备访问的解析失败路径。

#![allow(clippy::assert_is_empty)]

use std::process::{Command, Output};

use serde_json::Value;

const USB_BIN: &str = env!("CARGO_BIN_EXE_mm3a-usb");
const PROBE_BIN: &str = env!("CARGO_BIN_EXE_mm3a-hid-probe");

fn run(bin: &str, args: &[&str]) -> Output {
    Command::new(bin)
        .args(args)
        .output()
        .expect("启动二进制失败")
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout 必须是 UTF-8")
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr 必须是 UTF-8")
}

fn parse_single_json_line(text: &str) -> Value {
    assert_eq!(text.lines().count(), 1, "stdout 应为单行 JSON：{text:?}");
    serde_json::from_str(text.trim_end()).expect("stdout 必须可解析为 JSON")
}

#[test]
fn usb_help_exits_0_without_touching_device() {
    let output = run(USB_BIN, &["--help"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("mm3a-usb"));
    assert!(stdout.contains("brightness"));
    assert!(stderr_text(&output).is_empty());
}

#[test]
fn usb_help_without_subcommand_or_help_all_lists_every_command() {
    for args in [&["help"][..], &["help-all"][..], &["--help-all"][..]] {
        let output = run(USB_BIN, args);
        assert_eq!(output.status.code(), Some(0), "args={args:?}");
        let stdout = stdout_text(&output);
        assert!(stderr_text(&output).is_empty(), "args={args:?}");
        for needle in [
            "命令：mm3a-usb info",
            "命令：mm3a-usb status",
            "命令：mm3a-usb watch",
            "命令：mm3a-usb brightness get",
            "命令：mm3a-usb brightness set",
            "示例：",
            "--line",
            "--persist",
        ] {
            assert!(stdout.contains(needle), "args={args:?} 缺少 `{needle}`");
        }
    }
}

#[test]
fn usb_help_single_command_still_works() {
    let output = run(USB_BIN, &["help", "brightness", "set"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("brightness set"));
    assert!(stdout.contains("--persist"));
    assert!(stdout.contains("示例："));
    assert!(stderr_text(&output).is_empty());

    let output = run(USB_BIN, &["--help"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("mm3a-usb help"));
    assert!(stdout.contains("watch --line"));
    assert!(stdout.contains("help-all"));
}

#[test]
fn probe_help_exits_0() {
    let output = run(PROBE_BIN, &["--help"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = stdout_text(&output);
    assert!(stdout.contains("mm3a-hid-probe"));
    assert!(stdout.contains("--timeout-ms"));
    assert!(stderr_text(&output).is_empty());
}

#[test]
fn usb_version_exits_0() {
    let output = run(USB_BIN, &["--version"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(stdout_text(&output).contains("mm3a-usb 0.1.0"));
    assert!(stderr_text(&output).is_empty());
}

#[test]
fn invalid_timeout_with_json_outputs_usage_error_json_stdout_exit_1() {
    let output = run(
        USB_BIN,
        &["mm3a-usb", "--json", "--timeout-ms", "50", "status"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr_text(&output).is_empty());
    let value = parse_single_json_line(&stdout_text(&output));
    assert_eq!(value["schema_version"].as_u64(), Some(1));
    assert_eq!(value["ok"].as_bool(), Some(false));
    assert_eq!(value["command"], "status");
    assert_eq!(value["error"]["code"], "usage");
    assert_eq!(value["error"]["exit_code"].as_i64(), Some(1));
}

#[test]
fn invalid_brightness_with_json_outputs_usage_error_json_stdout_exit_1() {
    let output = run(USB_BIN, &["mm3a-usb", "brightness", "set", "256", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr_text(&output).is_empty());
    let value = parse_single_json_line(&stdout_text(&output));
    assert_eq!(value["ok"].as_bool(), Some(false));
    assert_eq!(value["command"], "brightness set");
    assert_eq!(value["error"]["code"], "usage");
    assert_eq!(value["error"]["exit_code"].as_i64(), Some(1));
}

#[test]
fn invalid_interval_with_json_outputs_usage_error_json_stdout_exit_1() {
    let output = run(
        USB_BIN,
        &["mm3a-usb", "watch", "--interval-ms", "19", "--json"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr_text(&output).is_empty());
    let value = parse_single_json_line(&stdout_text(&output));
    assert_eq!(value["ok"].as_bool(), Some(false));
    assert_eq!(value["command"], "watch");
    assert_eq!(value["error"]["code"], "usage");
    assert_eq!(value["error"]["exit_code"].as_i64(), Some(1));
}

#[test]
fn invalid_args_without_json_write_only_to_stderr_exit_1() {
    let output = run(
        USB_BIN,
        &["mm3a-usb", "brightness", "get", "--timeout-ms", "99"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(!stderr_text(&output).is_empty());
}

#[test]
fn missing_subcommand_exits_1_with_stderr_only() {
    let output = run(USB_BIN, &[]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(!stderr_text(&output).is_empty());
}

#[test]
fn probe_invalid_timeout_with_json_outputs_usage_error_json_stdout_exit_1() {
    let output = run(
        PROBE_BIN,
        &["mm3a-hid-probe", "--json", "--timeout-ms", "99"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr_text(&output).is_empty());
    let value = parse_single_json_line(&stdout_text(&output));
    assert_eq!(value["schema_version"].as_u64(), Some(1));
    assert_eq!(value["ok"].as_bool(), Some(false));
    assert_eq!(value["command"], "probe");
    assert_eq!(value["error"]["code"], "usage");
    assert_eq!(value["error"]["exit_code"].as_i64(), Some(1));
}

#[test]
fn probe_invalid_args_without_json_write_only_to_stderr_exit_1() {
    let output = run(PROBE_BIN, &["mm3a-hid-probe", "--timeout-ms", "5001"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(!stderr_text(&output).is_empty());
}
