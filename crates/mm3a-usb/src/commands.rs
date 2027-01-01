//! 所有 CLI 命令的纯逻辑实现；只通过 `DeviceBackend` / `HidTransport` 接触传输层。

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use mm3a_protocol::{DeviceSnapshot, LedMode};
use serde::Serialize;

use crate::allowlist::{self, SnapshotPage};
use crate::cli::{BrightnessCommand, Cli, Command};
use crate::codec;
use crate::error::CliError;
use crate::human::{self, Style};
use crate::output::{Runtime, SCHEMA_VERSION, emit_error_with_style, write_json_line, write_line};
use crate::telemetry::{TelemetryOutput, WatchSample};
use crate::transport::{DeviceBackend, DeviceInfo, HidTransport, select_device};
use crate::util::hex_encode;

const INTERVAL_MIN_MS: u64 = 20;
const INTERVAL_MAX_MS: u64 = 1_000;
const ATOMIC_NOTE: &str = "snapshot (HID 0x26 page=0) and telemetry (HID 0x26 page=1) are read by two separate HID requests; they are NOT an atomic snapshot of the same instant";
const CAPABILITIES_NOTE: &str =
    "能力字段未探测、未验证（unverified）；CLI 不根据版本字符串或枚举信息猜测固件功能支持";

#[derive(Debug, Serialize)]
struct DeviceJson {
    path: String,
    vendor_id: u16,
    vendor_id_hex: String,
    product_id: u16,
    product_id_hex: String,
    serial_number: Option<String>,
    manufacturer: Option<String>,
    product: Option<String>,
    interface_number: i32,
    usage_page: u16,
    usage_page_hex: String,
    usage: u16,
    release_number: u16,
    vendor_collection: bool,
}

impl From<&DeviceInfo> for DeviceJson {
    fn from(device: &DeviceInfo) -> Self {
        Self {
            path: device.path.clone(),
            vendor_id: device.vendor_id,
            vendor_id_hex: format!("0x{:04X}", device.vendor_id),
            product_id: device.product_id,
            product_id_hex: format!("0x{:04X}", device.product_id),
            serial_number: device.serial_number.clone(),
            manufacturer: device.manufacturer.clone(),
            product: device.product.clone(),
            interface_number: device.interface_number,
            usage_page: device.usage_page,
            usage_page_hex: format!("0x{:04X}", device.usage_page),
            usage: device.usage,
            release_number: device.release_number,
            vendor_collection: device.is_mm3a() && device.is_vendor_collection(),
        }
    }
}

#[derive(Debug, Serialize)]
struct CapabilitiesJson {
    verified: bool,
    led_brightness: &'static str,
    status_snapshot: &'static str,
    vu_telemetry: &'static str,
}

impl CapabilitiesJson {
    const fn unknown() -> Self {
        Self {
            verified: false,
            led_brightness: "unknown",
            status_snapshot: "unknown",
            vu_telemetry: "unknown",
        }
    }
}

#[derive(Debug, Serialize)]
struct InfoOutput {
    schema_version: u8,
    ok: bool,
    command: &'static str,
    devices: Vec<DeviceJson>,
    selected_path: Option<String>,
    firmware_version_queried: bool,
    firmware_version: Option<String>,
    capabilities: CapabilitiesJson,
    capabilities_note: &'static str,
}

#[derive(Debug, Serialize)]
struct StatusOutput<'a> {
    schema_version: u8,
    ok: bool,
    command: &'static str,
    atomic: bool,
    atomic_note: &'static str,
    snapshot: &'a DeviceSnapshot,
    telemetry: &'a TelemetryOutput,
}

#[derive(Debug, Serialize)]
struct BrightnessGetOutput {
    schema_version: u8,
    ok: bool,
    command: &'static str,
    brightness: u8,
    mode: LedMode,
    rgb: [u8; 3],
}

#[derive(Debug, Serialize)]
struct BrightnessSetOutput {
    schema_version: u8,
    ok: bool,
    command: &'static str,
    brightness: u8,
    persist: bool,
    mode: LedMode,
    rgb: [u8; 3],
    verified: bool,
}

fn request_read(
    transport: &mut dyn HidTransport,
    frame: &[u8; 64],
    timeout_ms: u64,
    verbose: bool,
    err: &mut dyn Write,
) -> Result<[u8; 64], CliError> {
    if verbose {
        let _ = writeln!(err, "[verbose] tx {}", hex_encode(frame));
    }
    if let Err(error) = transport.write_frame(frame) {
        if verbose {
            let _ = writeln!(err, "[verbose] write failed: {error}");
        }
        return Err(error.into_cli());
    }
    match transport.read_frame(timeout_ms) {
        Ok(response) => {
            if verbose {
                let _ = writeln!(err, "[verbose] rx {}", hex_encode(&response));
            }
            Ok(response)
        }
        Err(error) => {
            if verbose {
                let _ = writeln!(err, "[verbose] read failed: {error}");
            }
            Err(error.into_cli())
        }
    }
}

fn open_selected(
    cli: &Cli,
    backend: &mut dyn DeviceBackend,
    runtime: &mut Runtime<'_>,
) -> Result<Box<dyn HidTransport>, CliError> {
    let devices = backend.list_devices()?;
    if runtime.verbose {
        let _ = writeln!(
            runtime.err,
            "[verbose] enumerated {} HID interface(s) matching VID 0x35D8 / PID 0x012E",
            devices.len()
        );
    }
    let selected = select_device(&devices, cli.global.device.as_deref())?;
    if runtime.verbose {
        let _ = writeln!(
            runtime.err,
            "[verbose] selected device path: {}",
            selected.path
        );
    }
    backend.open(&selected)
}

fn run_info(
    cli: &Cli,
    backend: &mut dyn DeviceBackend,
    runtime: &mut Runtime<'_>,
) -> Result<(), CliError> {
    let devices = backend.list_devices()?;
    if devices.is_empty() {
        return Err(CliError::not_found(
            "未找到 MM3A HID 设备（VID 0x35D8 / PID 0x012E）；请确认设备已连接且未被其他进程独占",
        ));
    }

    let target: Option<DeviceInfo> = if cli.global.device.is_some() {
        Some(select_device(&devices, cli.global.device.as_deref())?)
    } else {
        let candidates: Vec<&DeviceInfo> = devices
            .iter()
            .filter(|device| device.is_mm3a() && device.is_vendor_collection())
            .collect();
        if candidates.len() == 1 {
            Some(candidates[0].clone())
        } else {
            None
        }
    };

    let mut firmware_version = None;
    let mut firmware_version_queried = false;
    if let Some(device) = &target {
        firmware_version_queried = true;
        if runtime.verbose {
            let _ = writeln!(
                runtime.err,
                "[verbose] reading firmware version (HID 0x0C) from {}",
                device.path
            );
        }
        let frame = allowlist::firmware_version_read()?;
        let mut transport = backend.open(device)?;
        let response = request_read(
            transport.as_mut(),
            &frame,
            cli.global.timeout_ms,
            runtime.verbose,
            runtime.err,
        )?;
        firmware_version = Some(codec::decode_firmware_version(&response)?);
    }

    let output = InfoOutput {
        schema_version: SCHEMA_VERSION,
        ok: true,
        command: "info",
        devices: devices.iter().map(DeviceJson::from).collect(),
        selected_path: target.as_ref().map(|device| device.path.clone()),
        firmware_version_queried,
        firmware_version,
        capabilities: CapabilitiesJson::unknown(),
        capabilities_note: CAPABILITIES_NOTE,
    };

    if cli.global.json {
        return write_json_line(runtime.out, &output);
    }

    let human = human::render_info(
        &devices,
        target.as_ref(),
        output.firmware_version.as_deref(),
        runtime.style,
        runtime.verbose,
    );
    write_line(runtime.out, &human)
}

fn run_status(
    cli: &Cli,
    backend: &mut dyn DeviceBackend,
    runtime: &mut Runtime<'_>,
) -> Result<(), CliError> {
    let mut transport = open_selected(cli, backend, runtime)?;

    let page0_frame = allowlist::status_snapshot_read(SnapshotPage::Status)?;
    let page0_response = request_read(
        transport.as_mut(),
        &page0_frame,
        cli.global.timeout_ms,
        runtime.verbose,
        runtime.err,
    )?;
    // 固件版本未知（status 不额外发送 0x0C）；按规格传空串，由上游解码器填充 snapshot.firmware_version。
    let snapshot = codec::decode_status_snapshot(&page0_response, "")?;

    let page1_frame = allowlist::status_snapshot_read(SnapshotPage::Telemetry)?;
    let page1_response = request_read(
        transport.as_mut(),
        &page1_frame,
        cli.global.timeout_ms,
        runtime.verbose,
        runtime.err,
    )?;
    let telemetry = codec::decode_telemetry(&page1_response)?;

    let output = StatusOutput {
        schema_version: SCHEMA_VERSION,
        ok: true,
        command: "status",
        atomic: false,
        atomic_note: ATOMIC_NOTE,
        snapshot: &snapshot,
        telemetry: &telemetry,
    };

    if cli.global.json {
        return write_json_line(runtime.out, &output);
    }

    let text = human::render_status(&snapshot, &telemetry, runtime.style);
    write_line(runtime.out, &text)
}

fn run_brightness_get(
    cli: &Cli,
    backend: &mut dyn DeviceBackend,
    runtime: &mut Runtime<'_>,
) -> Result<(), CliError> {
    let mut transport = open_selected(cli, backend, runtime)?;
    let frame = allowlist::led_ctrl_read()?;
    let response = request_read(
        transport.as_mut(),
        &frame,
        cli.global.timeout_ms,
        runtime.verbose,
        runtime.err,
    )?;
    let config = codec::decode_led_config(&response)?;
    let output = BrightnessGetOutput {
        schema_version: SCHEMA_VERSION,
        ok: true,
        command: "brightness get",
        brightness: config.brightness,
        mode: config.mode,
        rgb: [config.r, config.g, config.b],
    };
    if cli.global.json {
        return write_json_line(runtime.out, &output);
    }
    let text = human::render_brightness_get(
        config.brightness,
        config.mode,
        [config.r, config.g, config.b],
        runtime.style,
        runtime.verbose,
    );
    write_line(runtime.out, &text)
}

fn run_brightness_set(
    cli: &Cli,
    backend: &mut dyn DeviceBackend,
    runtime: &mut Runtime<'_>,
    brightness: u8,
    persist: bool,
) -> Result<(), CliError> {
    let mut transport = open_selected(cli, backend, runtime)?;

    let set_frame = allowlist::led_ctrl_set_brightness(brightness, persist)?;
    if runtime.verbose {
        let _ = writeln!(runtime.err, "[verbose] tx {}", hex_encode(&set_frame));
    }
    // 固件对 0x25 写入不回 ACK（fire-and-forget）；绝不等待不存在的 ACK，立即用 0x25 GET 回读验证。
    if let Err(error) = transport.write_frame(&set_frame) {
        if runtime.verbose {
            let _ = writeln!(runtime.err, "[verbose] write failed: {error}");
        }
        return Err(error.into_cli());
    }

    let get_frame = allowlist::led_ctrl_read()?;
    let response = request_read(
        transport.as_mut(),
        &get_frame,
        cli.global.timeout_ms,
        runtime.verbose,
        runtime.err,
    )?;
    let readback = codec::decode_led_config(&response)?;
    if readback.brightness != brightness {
        return Err(CliError::protocol(format!(
            "亮度回读不一致：请求 brightness={brightness}，设备返回 {}",
            readback.brightness
        )));
    }

    let output = BrightnessSetOutput {
        schema_version: SCHEMA_VERSION,
        ok: true,
        command: "brightness set",
        brightness,
        persist,
        mode: readback.mode,
        rgb: [readback.r, readback.g, readback.b],
        verified: true,
    };
    if cli.global.json {
        return write_json_line(runtime.out, &output);
    }
    let text = human::render_brightness_set(
        brightness,
        persist,
        readback.mode,
        [readback.r, readback.g, readback.b],
        runtime.style,
        runtime.verbose,
    );
    write_line(runtime.out, &text)
}

pub fn validate_interval_ms(interval_ms: u64) -> Result<(), CliError> {
    if (INTERVAL_MIN_MS..=INTERVAL_MAX_MS).contains(&interval_ms) {
        Ok(())
    } else {
        Err(CliError::usage(format!(
            "--interval-ms 必须在 {INTERVAL_MIN_MS}..={INTERVAL_MAX_MS} 范围内，实际为 {interval_ms}"
        )))
    }
}

fn sleep_interruptible(ms: u64, stop: Option<&AtomicBool>) {
    let mut remaining = ms;
    while remaining > 0 {
        if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            break;
        }
        let chunk = remaining.min(20);
        thread::sleep(Duration::from_millis(chunk));
        remaining -= chunk;
    }
}

/// 固定策略：`watch` 始终轮询 `HID 0x26 page=1`，不使用也不混用 `0x3B`。
///
/// `max_samples = None` 时为生产模式（无限循环直到 Ctrl-C 或单次请求失败）；
/// 测试注入 `Some(3)` 可有限次采样。单次请求超时/协议错误立即返回错误，不重试、不积压历史。
pub fn watch_loop(
    transport: &mut dyn HidTransport,
    timeout_ms: u64,
    interval_ms: u64,
    max_samples: Option<u64>,
    verbose: bool,
    err: &mut dyn Write,
    on_sample: impl FnMut(WatchSample) -> Result<(), CliError>,
) -> Result<(), CliError> {
    watch_loop_inner(
        transport,
        timeout_ms,
        interval_ms,
        max_samples,
        None,
        verbose,
        err,
        on_sample,
    )
}

#[allow(clippy::too_many_arguments)]
fn watch_loop_inner(
    transport: &mut dyn HidTransport,
    timeout_ms: u64,
    interval_ms: u64,
    max_samples: Option<u64>,
    stop: Option<&AtomicBool>,
    verbose: bool,
    err: &mut dyn Write,
    mut on_sample: impl FnMut(WatchSample) -> Result<(), CliError>,
) -> Result<(), CliError> {
    validate_interval_ms(interval_ms)?;
    let frame = allowlist::status_snapshot_read(SnapshotPage::Telemetry)?;
    let start = Instant::now();
    let mut seq = 0_u64;
    loop {
        if max_samples.is_some_and(|limit| seq >= limit) {
            break;
        }
        if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            break;
        }
        if seq > 0 {
            sleep_interruptible(interval_ms, stop);
            if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                break;
            }
        }
        let response = request_read(transport, &frame, timeout_ms, verbose, err)?;
        let telemetry = codec::decode_telemetry(&response)?;
        if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            break;
        }
        seq += 1;
        let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        on_sample(WatchSample::new(seq, elapsed_ms, telemetry))?;
    }
    Ok(())
}

const ENTER_FULLSCREEN: &[u8] = b"\x1b[?1049h\x1b[?25l";
const LEAVE_FULLSCREEN: &[u8] = b"\x1b[?25h\x1b[?1049l";
const CLEAR_HOME: &str = "\x1b[H\x1b[2J";

/// 备用屏幕 + 隐藏光标的作用域守卫：正常返回、错误返回或 panic 展开都会恢复终端。
struct FullscreenTerminal<'a> {
    out: &'a mut dyn Write,
    active: bool,
}

impl<'a> FullscreenTerminal<'a> {
    fn enter(out: &'a mut dyn Write) -> Result<Self, CliError> {
        out.write_all(ENTER_FULLSCREEN)
            .and_then(|()| out.flush())
            .map_err(|error| CliError::transport(format!("无法进入全屏终端模式：{error}")))?;
        Ok(Self { out, active: true })
    }

    fn leave(&mut self) -> Result<(), CliError> {
        if self.active {
            self.active = false;
            self.out
                .write_all(LEAVE_FULLSCREEN)
                .and_then(|()| self.out.flush())
                .map_err(|error| CliError::transport(format!("恢复终端失败：{error}")))?;
        }
        Ok(())
    }
}

impl Drop for FullscreenTerminal<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = self.out.write_all(LEAVE_FULLSCREEN);
            let _ = self.out.flush();
        }
    }
}

const SNAPSHOT_REFRESH_MS: u64 = 1_000;

/// 全屏模式抬头信息（只读、尽力而为）：初始 page=0 快照与 `0x0C` 固件版本。
fn read_watch_header(
    transport: &mut dyn HidTransport,
    timeout_ms: u64,
    verbose: bool,
    err: &mut dyn Write,
) -> (Option<DeviceSnapshot>, Option<String>) {
    let mut snapshot = None;
    let mut firmware_version = None;
    if let Ok(frame) = allowlist::status_snapshot_read(SnapshotPage::Status)
        && let Ok(response) = request_read(transport, &frame, timeout_ms, verbose, err)
        && let Ok(decoded) = codec::decode_status_snapshot(&response, "")
    {
        snapshot = Some(decoded);
    }
    if let Ok(frame) = allowlist::firmware_version_read()
        && let Ok(response) = request_read(transport, &frame, timeout_ms, verbose, err)
        && let Ok(version) = codec::decode_firmware_version(&response)
    {
        firmware_version = Some(version);
    }
    (snapshot, firmware_version)
}

/// 全屏 `watch` 专用循环：page=1 按 `interval_ms` 轮询；page=0 快照约每 1 秒刷新一次
/// （用于主音量条、静音状态与抬头 profile）。page=0 读取失败不会终止 page=1 轮询，
/// 下次刷新窗口仍会重试；两者是独立读取，不做原子性合并声明。
#[allow(clippy::too_many_arguments)]
fn watch_loop_fullscreen(
    transport: &mut dyn HidTransport,
    timeout_ms: u64,
    interval_ms: u64,
    initial_snapshot: Option<DeviceSnapshot>,
    stop: Option<&AtomicBool>,
    verbose: bool,
    err: &mut dyn Write,
    mut on_frame: impl FnMut(WatchSample, Option<&DeviceSnapshot>) -> Result<(), CliError>,
) -> Result<(), CliError> {
    validate_interval_ms(interval_ms)?;
    let telemetry_frame = allowlist::status_snapshot_read(SnapshotPage::Telemetry)?;
    let snapshot_frame = allowlist::status_snapshot_read(SnapshotPage::Status)?;
    let start = Instant::now();
    let mut seq = 0_u64;
    let mut snapshot = initial_snapshot;
    let mut last_snapshot_at = snapshot.as_ref().map(|_| Instant::now());
    loop {
        if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            break;
        }
        if seq > 0 {
            sleep_interruptible(interval_ms, stop);
            if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                break;
            }
        }
        let refresh_snapshot = last_snapshot_at
            .is_none_or(|at| at.elapsed() >= Duration::from_millis(SNAPSHOT_REFRESH_MS));
        if refresh_snapshot {
            if let Ok(response) = request_read(transport, &snapshot_frame, timeout_ms, verbose, err)
                && let Ok(decoded) = codec::decode_status_snapshot(&response, "")
            {
                snapshot = Some(decoded);
            }
            last_snapshot_at = Some(Instant::now());
        }
        let response = request_read(transport, &telemetry_frame, timeout_ms, verbose, err)?;
        let telemetry = codec::decode_telemetry(&response)?;
        if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            break;
        }
        seq += 1;
        let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        on_frame(
            WatchSample::new(seq, elapsed_ms, telemetry),
            snapshot.as_ref(),
        )?;
    }
    Ok(())
}

fn run_watch(
    cli: &Cli,
    backend: &mut dyn DeviceBackend,
    runtime: &mut Runtime<'_>,
) -> Result<(), CliError> {
    let Command::Watch { interval_ms, line } = &cli.command else {
        return Err(CliError::usage("内部错误：不是 watch 命令"));
    };
    let interval_ms = *interval_ms;
    validate_interval_ms(interval_ms)?;
    let mut transport = open_selected(cli, backend, runtime)?;
    let json = cli.global.json;
    let is_tty = runtime.is_tty;
    let verbose = runtime.verbose;
    let style = runtime.style;
    let timeout_ms = cli.global.timeout_ms;
    let want_fullscreen = is_tty && !json && !*line;

    let interrupted: Option<Arc<AtomicBool>> = if want_fullscreen {
        let flag = Arc::new(AtomicBool::new(false));
        let handler_flag = Arc::clone(&flag);
        match ctrlc::set_handler(move || {
            handler_flag.store(true, Ordering::SeqCst);
        }) {
            Ok(()) => Some(flag),
            Err(error) => {
                let _ = writeln!(
                    &mut *runtime.err,
                    "提示：无法启用全屏中断处理（{error}），已切换为逐行模式。"
                );
                None
            }
        }
    } else {
        None
    };

    if let Some(flag) = interrupted {
        let (initial_snapshot, firmware_version) =
            read_watch_header(transport.as_mut(), timeout_ms, verbose, &mut *runtime.err);
        let out = &mut *runtime.out;
        let err = &mut *runtime.err;
        let mut terminal = FullscreenTerminal::enter(out)?;
        let width = human::terminal_width();
        let mut clipping_count = 0_u64;
        let result = watch_loop_fullscreen(
            transport.as_mut(),
            timeout_ms,
            interval_ms,
            initial_snapshot,
            Some(&flag),
            verbose,
            err,
            |sample, snapshot| {
                if sample.telemetry.clipping {
                    clipping_count = clipping_count.saturating_add(1);
                }
                let screen = human::render_watch_screen(&human::WatchScreen {
                    firmware_version: firmware_version.as_deref(),
                    snapshot,
                    sample: &sample,
                    clipping_count,
                    interval_ms,
                    width,
                    style,
                });
                terminal
                    .out
                    .write_all(CLEAR_HOME.as_bytes())
                    .and_then(|()| terminal.out.write_all(screen.as_bytes()))
                    .and_then(|()| terminal.out.flush())
                    .map_err(|error| CliError::transport(format!("写入终端失败：{error}")))
            },
        );
        let leave_result = terminal.leave();
        result?;
        leave_result?;
        return Ok(());
    }

    let out = &mut *runtime.out;
    let err = &mut *runtime.err;
    watch_loop(
        transport.as_mut(),
        timeout_ms,
        interval_ms,
        None,
        verbose,
        err,
        |sample| {
            let line = if json {
                sample.to_json_line()?
            } else {
                sample.to_human_line()
            };
            write_line(out, &line)
        },
    )
}

pub fn run_command(
    cli: &Cli,
    backend: &mut dyn DeviceBackend,
    runtime: &mut Runtime<'_>,
) -> Result<(), CliError> {
    match &cli.command {
        Command::Info => run_info(cli, backend, runtime),
        Command::Status => run_status(cli, backend, runtime),
        Command::Watch { .. } => run_watch(cli, backend, runtime),
        Command::HelpAll => crate::cli::print_all_help(&mut *runtime.out)
            .map_err(|error| CliError::transport(format!("写入帮助输出失败：{error}"))),
        Command::Brightness(BrightnessCommand::Get) => run_brightness_get(cli, backend, runtime),
        Command::Brightness(BrightnessCommand::Set {
            brightness,
            persist,
        }) => run_brightness_set(cli, backend, runtime, *brightness, *persist),
    }
}

/// 执行已解析的 CLI；所有错误都按 `--json` 规则输出并返回稳定退出码。
pub fn execute_with_backend(
    cli: &Cli,
    backend: &mut dyn DeviceBackend,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    execute_with_backend_with_terminal(cli, backend, stdout, stderr, false, false)
}

/// 与 `execute_with_backend` 相同的命令/退出码逻辑，额外传入终端状态与颜色开关。
/// 非 TTY 或 `color=false` 时行为与 `execute_with_backend` 完全一致。
pub fn execute_with_backend_with_terminal(
    cli: &Cli,
    backend: &mut dyn DeviceBackend,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    is_tty: bool,
    color: bool,
) -> i32 {
    let command = cli.command.name();
    let style = Style::new(color && is_tty && !cli.global.json);
    let result = {
        let mut runtime = Runtime::with_terminal(stdout, stderr, cli.global.verbose, style, is_tty);
        run_command(cli, backend, &mut runtime)
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            emit_error_with_style(cli.global.json, style, command, &error, stdout, stderr);
            error.exit_code()
        }
    }
}

#[cfg(test)]
mod terminal_guard_tests {
    use super::*;

    #[test]
    fn fullscreen_terminal_enters_and_restores_on_drop() {
        let mut buffer = Vec::new();
        {
            let _terminal = FullscreenTerminal::enter(&mut buffer).expect("enter");
        }
        let text = String::from_utf8(buffer).expect("UTF-8");
        assert!(text.starts_with("\x1b[?1049h\x1b[?25l"));
        assert!(text.ends_with("\x1b[?25h\x1b[?1049l"));
    }

    #[test]
    fn fullscreen_terminal_leave_is_idempotent() {
        let mut buffer = Vec::new();
        {
            let mut terminal = FullscreenTerminal::enter(&mut buffer).expect("enter");
            terminal.leave().expect("leave");
            terminal.leave().expect("leave again");
        }
        let text = String::from_utf8(buffer).expect("UTF-8");
        assert_eq!(
            text.matches("\x1b[?25h\x1b[?1049l").count(),
            1,
            "重复 leave 不得重复写恢复序列"
        );
    }
}
