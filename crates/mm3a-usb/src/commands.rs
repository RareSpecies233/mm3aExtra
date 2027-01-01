//! 所有 CLI 命令的纯逻辑实现；只通过 `DeviceBackend` / `HidTransport` 接触传输层。

use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};

use mm3a_protocol::{DeviceSnapshot, LedMode};
use serde::Serialize;

use crate::allowlist::{self, SnapshotPage};
use crate::cli::{BrightnessCommand, Cli, Command};
use crate::codec;
use crate::error::CliError;
use crate::output::{Runtime, SCHEMA_VERSION, emit_error, write_json_line, write_line};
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

const fn led_mode_name(mode: LedMode) -> &'static str {
    match mode {
        LedMode::Stock => "stock",
        LedMode::CustomRgb => "custom_rgb",
        LedMode::VuRhythm => "vu_rhythm",
    }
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

    let mut lines = Vec::new();
    lines.push(format!(
        "MM3A HID devices (VID 0x35D8 / PID 0x012E): {} found",
        devices.len()
    ));
    for device in &devices {
        lines.push(format!("  path: {}", device.path));
        lines.push(format!(
            "    vid=0x{:04X} pid=0x{:04X} interface={} usage_page=0x{:04X} usage=0x{:04X} vendor_collection={}",
            device.vendor_id,
            device.product_id,
            device.interface_number,
            device.usage_page,
            device.usage,
            device.is_mm3a() && device.is_vendor_collection()
        ));
        lines.push(format!(
            "    serial={} manufacturer={} product={}",
            device.serial_number.as_deref().unwrap_or("unknown"),
            device.manufacturer.as_deref().unwrap_or("unknown"),
            device.product.as_deref().unwrap_or("unknown")
        ));
    }
    match &output.firmware_version {
        Some(version) => lines.push(format!("firmware version: {version}")),
        None => lines.push(
            "firmware version: unknown (not queried; use --device <path> when multiple vendor collections exist)"
                .to_owned(),
        ),
    }
    lines.push(format!(
        "capabilities: unknown (verified=false; {CAPABILITIES_NOTE})"
    ));
    write_line(runtime.out, &lines.join("\n"))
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

    let mut lines = Vec::new();
    lines.push(
        "snapshot (HID 0x26 page=0, separate HID request; firmware_version not queried here):"
            .to_owned(),
    );
    lines.push(format!(
        "  track={:?} source={:?} master_volume={} muted={} eq_preset={:?} pre_gain_db={:.2}",
        snapshot.track,
        snapshot.source,
        snapshot.master_volume,
        snapshot.muted,
        snapshot.eq_preset,
        snapshot.pre_gain_db
    ));
    lines.push(format!(
        "  led: mode={:?} brightness={} rgb=({},{},{}) led_state={:?}",
        snapshot.led.mode,
        snapshot.led.brightness,
        snapshot.led.r,
        snapshot.led.g,
        snapshot.led.b,
        snapshot.led_state
    ));
    lines.push(format!(
        "  sample_rate_hz={:?} ldac_hires={} awake={} active_boot_slot={:?} sleep_timeout_sec={}",
        snapshot.sample_rate_hz,
        snapshot.ldac_hires,
        snapshot.awake,
        snapshot.active_boot_slot,
        snapshot.sleep.timeout_sec
    ));
    lines.push("telemetry (HID 0x26 page=1, separate HID request):".to_owned());
    lines.push(format!("  {}", telemetry.human_summary()));
    lines.push(format!(
        "note: {ATOMIC_NOTE}; snapshot and telemetry are NOT atomic."
    ));
    write_line(runtime.out, &lines.join("\n"))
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
    write_line(
        runtime.out,
        &format!(
            "brightness: {} mode: {} rgb: [{}, {}, {}]",
            config.brightness,
            led_mode_name(config.mode),
            config.r,
            config.g,
            config.b
        ),
    )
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
    write_line(
        runtime.out,
        &format!(
            "brightness set to {brightness} (stock subset, persist={persist}); readback verified: brightness={} mode={} rgb=[{}, {}, {}]",
            readback.brightness,
            led_mode_name(readback.mode),
            readback.r,
            readback.g,
            readback.b
        ),
    )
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

/// 固定策略：`watch` 始终轮询 `HID 0x26 page=1`，不使用也不混用 `0x3B`。
///
/// `max_samples = None` 时为生产模式（无限循环直到进程被 SIGINT/终止或单次请求失败）；
/// 测试注入 `Some(3)` 可有限次采样。单次请求超时/协议错误立即返回错误，不重试、不积压历史。
pub fn watch_loop(
    transport: &mut dyn HidTransport,
    timeout_ms: u64,
    interval_ms: u64,
    max_samples: Option<u64>,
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
        if seq > 0 {
            thread::sleep(Duration::from_millis(interval_ms));
        }
        let response = request_read(transport, &frame, timeout_ms, verbose, err)?;
        let telemetry = codec::decode_telemetry(&response)?;
        seq += 1;
        let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        on_sample(WatchSample::new(seq, elapsed_ms, telemetry))?;
    }
    Ok(())
}

fn run_watch(
    cli: &Cli,
    backend: &mut dyn DeviceBackend,
    runtime: &mut Runtime<'_>,
) -> Result<(), CliError> {
    let Command::Watch { interval_ms } = &cli.command else {
        return Err(CliError::usage("内部错误：不是 watch 命令"));
    };
    validate_interval_ms(*interval_ms)?;
    let mut transport = open_selected(cli, backend, runtime)?;
    let json = cli.global.json;
    let Runtime { out, err, verbose } = runtime;
    let verbose = *verbose;
    watch_loop(
        transport.as_mut(),
        cli.global.timeout_ms,
        *interval_ms,
        None,
        verbose,
        *err,
        |sample| {
            let line = if json {
                sample.to_json_line()?
            } else {
                sample.to_human_line()
            };
            write_line(*out, &line)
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
    let command = cli.command.name();
    let result = {
        let mut runtime = Runtime::new(stdout, stderr, cli.global.verbose);
        run_command(cli, backend, &mut runtime)
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            emit_error(cli.global.json, command, &error, stdout, stderr);
            error.exit_code()
        }
    }
}
