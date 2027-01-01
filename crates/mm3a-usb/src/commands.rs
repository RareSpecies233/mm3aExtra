//! 所有 CLI 命令的纯逻辑实现；只通过 `DeviceBackend` / `HidTransport` 接触传输层。

use std::io::{Read, Write};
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
use crate::meter::{MeterBank, RawBankStats, RawStatsBank};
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

/// 全屏模式抬头信息（只读、尽力而为）：初始 page=0 快照（主音量/静音/前置增益）。
/// 全屏不再显示固件版本/profile，因此不再查询 `0x0C`。
fn read_watch_snapshot(
    transport: &mut dyn HidTransport,
    timeout_ms: u64,
    verbose: bool,
    err: &mut dyn Write,
) -> Option<DeviceSnapshot> {
    let mut snapshot = None;
    if let Ok(frame) = allowlist::status_snapshot_read(SnapshotPage::Status)
        && let Ok(response) = request_read(transport, &frame, timeout_ms, verbose, err)
        && let Ok(decoded) = codec::decode_status_snapshot(&response, "")
    {
        snapshot = Some(decoded);
    }
    snapshot
}

#[cfg(unix)]
struct ResetKeyGuard {
    saved_settings: String,
}

#[cfg(unix)]
impl Drop for ResetKeyGuard {
    fn drop(&mut self) {
        let Ok(tty) = std::fs::File::open("/dev/tty") else {
            return;
        };
        let _ = std::process::Command::new("stty")
            .arg(&self.saved_settings)
            .stdin(std::process::Stdio::from(tty))
            .status();
    }
}

#[cfg(not(unix))]
struct ResetKeyGuard;

/// 全屏 `watch` 的 `C/c` 快捷键监听：用系统 `stty -g` 保存终端设置，
/// `stty cbreak -echo` 开启单键读取（保留 ISIG 让 Ctrl-C 继续触发现有信号处理）。
/// 输入线程只阻塞读取 stdin 并置位 `reset`，不阻塞 20 Hz 主循环；守卫析构时恢复终端属性。
/// 使用外部 `stty` 而不使用 `unsafe`（crate 禁止 unsafe code）。
#[cfg(unix)]
fn start_reset_key_listener(reset: Arc<AtomicBool>) -> Option<ResetKeyGuard> {
    use std::process::{Command, Stdio};

    let tty = std::fs::File::open("/dev/tty").ok()?;
    let saved = Command::new("stty")
        .arg("-g")
        .stdin(Stdio::from(tty))
        .output()
        .ok()?;
    if !saved.status.success() {
        return None;
    }
    let saved_settings = String::from_utf8(saved.stdout).ok()?.trim().to_owned();
    if saved_settings.is_empty() {
        return None;
    }
    let tty = std::fs::File::open("/dev/tty").ok()?;
    let entered = Command::new("stty")
        .args(["cbreak", "-echo"])
        .stdin(Stdio::from(tty))
        .status()
        .ok()?;
    if !entered.success() {
        return None;
    }
    thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buffer = [0_u8; 32];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    if buffer[..count]
                        .iter()
                        .any(|byte| *byte == b'c' || *byte == b'C')
                    {
                        reset.store(true, Ordering::SeqCst);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    });
    Some(ResetKeyGuard { saved_settings })
}

#[cfg(not(unix))]
fn start_reset_key_listener(_reset: Arc<AtomicBool>) -> Option<ResetKeyGuard> {
    None
}

#[derive(Debug, Clone, Copy, Default)]
struct FullscreenStats {
    clipping_count: u64,
    actual_frame_hz: Option<f32>,
}

#[derive(Debug, Default)]
struct RateCounter {
    intervals: u32,
    sum_secs: f64,
    last: Option<Instant>,
}

impl RateCounter {
    fn mark(&mut self, now: Instant) {
        if let Some(prev) = self.last {
            let dt = now.duration_since(prev).as_secs_f64();
            if dt > 0.0 {
                self.sum_secs += dt;
                self.intervals = self.intervals.saturating_add(1);
            }
        }
        self.last = Some(now);
    }

    fn hz(&self) -> Option<f32> {
        if self.intervals >= 5 && self.sum_secs > 0.0 {
            #[allow(clippy::cast_possible_truncation)]
            Some((f64::from(self.intervals) / self.sum_secs) as f32)
        } else {
            None
        }
    }
}

fn schedule_next(deadline: Instant, period: Duration, now: Instant) -> Instant {
    let next = deadline + period;
    if next <= now { now + period } else { next }
}

fn sleep_until(deadline: Instant, stop: Option<&AtomicBool>) {
    const MAX_SLICE: Duration = Duration::from_millis(10);
    loop {
        if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        thread::sleep(deadline.duration_since(now).min(MAX_SLICE));
    }
}

/// 全屏 `watch` 专用循环：画面固定约 20 Hz（50 ms tick）刷新；page=1 按 `interval_ms` 轮询；
/// page=0 快照约每 1 秒刷新一次（失败不终止轮询，下次窗口重试）。
/// tick 与轮询均按单调时钟调度并丢弃逾期槽位，不积压；page=0/page=1 独立读取，不宣称原子合并。
/// `reset` 置位时只重置峰值保持、dBFS 会话峰与原始会话峰（不改 1 秒窗口、削波计数与实时电平）。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn watch_loop_fullscreen(
    transport: &mut dyn HidTransport,
    timeout_ms: u64,
    interval_ms: u64,
    initial_snapshot: Option<DeviceSnapshot>,
    stop: Option<&AtomicBool>,
    reset: Option<&AtomicBool>,
    verbose: bool,
    err: &mut dyn Write,
    mut on_frame: impl FnMut(
        &WatchSample,
        Option<&DeviceSnapshot>,
        &MeterBank,
        &RawBankStats,
        FullscreenStats,
    ) -> Result<(), CliError>,
) -> Result<(), CliError> {
    validate_interval_ms(interval_ms)?;
    let telemetry_frame = allowlist::status_snapshot_read(SnapshotPage::Telemetry)?;
    let snapshot_frame = allowlist::status_snapshot_read(SnapshotPage::Status)?;
    let frame_period = Duration::from_millis(50);
    let poll_period = Duration::from_millis(interval_ms);
    let snapshot_period = Duration::from_millis(SNAPSHOT_REFRESH_MS);
    let start = Instant::now();
    let mut next_frame = start;
    let mut next_poll = start;
    let mut next_snapshot = if initial_snapshot.is_some() {
        start + snapshot_period
    } else {
        start
    };
    let mut last_advance = start;
    let mut snapshot = initial_snapshot;
    let mut last_telemetry: Option<TelemetryOutput> = None;
    let mut meters = MeterBank::new();
    let mut raw_stats = RawStatsBank::new();
    let mut sample_seq = 0_u64;
    let mut clipping_count = 0_u64;
    let mut frame_rate = RateCounter::default();
    loop {
        if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            break;
        }
        if reset.is_some_and(|flag| flag.swap(false, Ordering::SeqCst)) {
            meters.reset_peaks();
            raw_stats.reset_peaks();
        }
        let now = Instant::now();
        if now >= next_poll {
            let response = request_read(transport, &telemetry_frame, timeout_ms, verbose, err)?;
            let telemetry = codec::decode_telemetry(&response)?;
            if telemetry.clipping {
                clipping_count = clipping_count.saturating_add(1);
            }
            meters.apply_sample(&telemetry);
            raw_stats.push_sample(start.elapsed().as_secs_f64(), &telemetry);
            sample_seq = sample_seq.saturating_add(1);
            last_telemetry = Some(telemetry);
            next_poll = schedule_next(next_poll, poll_period, Instant::now());
        }
        let now = Instant::now();
        if now >= next_snapshot {
            if let Ok(response) = request_read(transport, &snapshot_frame, timeout_ms, verbose, err)
                && let Ok(decoded) = codec::decode_status_snapshot(&response, "")
            {
                snapshot = Some(decoded);
            }
            next_snapshot = schedule_next(next_snapshot, snapshot_period, Instant::now());
        }
        let now = Instant::now();
        if now < next_frame {
            let wake = next_frame.min(next_poll).min(next_snapshot);
            if wake > now {
                sleep_until(wake, stop);
            }
            continue;
        }
        let now = Instant::now();
        let dt_secs = now.duration_since(last_advance).as_secs_f32();
        meters.advance(dt_secs);
        last_advance = now;
        let Some(telemetry) = last_telemetry.as_ref() else {
            next_frame = schedule_next(next_frame, frame_period, Instant::now());
            continue;
        };
        frame_rate.mark(now);
        let elapsed = now.duration_since(start);
        let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        let display_sample = WatchSample::new(sample_seq, elapsed_ms, telemetry.clone());
        let raw_view = raw_stats.view(elapsed.as_secs_f64());
        let stats = FullscreenStats {
            clipping_count,
            actual_frame_hz: frame_rate.hz(),
        };
        on_frame(
            &display_sample,
            snapshot.as_ref(),
            &meters,
            &raw_view,
            stats,
        )?;
        next_frame = schedule_next(next_frame, frame_period, Instant::now());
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
        let initial_snapshot =
            read_watch_snapshot(transport.as_mut(), timeout_ms, verbose, &mut *runtime.err);
        let out = &mut *runtime.out;
        let err = &mut *runtime.err;
        let mut terminal = FullscreenTerminal::enter(out)?;
        let reset_requested = Arc::new(AtomicBool::new(false));
        let _key_guard = start_reset_key_listener(Arc::clone(&reset_requested));
        let width = human::terminal_width();
        let mut frame_diff = human::FrameDiff::new();
        let result = watch_loop_fullscreen(
            transport.as_mut(),
            timeout_ms,
            interval_ms,
            initial_snapshot,
            Some(&flag),
            Some(&reset_requested),
            verbose,
            err,
            |sample, snapshot, meters, raw_stats, stats| {
                let screen = human::render_watch_screen(&human::WatchScreen {
                    snapshot,
                    sample,
                    meters,
                    raw_stats,
                    clipping_count: stats.clipping_count,
                    actual_frame_hz: stats.actual_frame_hz,
                    interval_ms,
                    width,
                    style,
                });
                let diff = frame_diff.next_frame(&screen);
                if diff.is_empty() {
                    return Ok(());
                }
                terminal
                    .out
                    .write_all(diff.as_bytes())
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

#[cfg(test)]
mod fullscreen_loop_tests {
    use super::*;
    use crate::mock::MockTransport;
    use mm3a_protocol::constants::HID_REPORT_LEN;

    fn hid_response(cmd: u8, payload: &[u8]) -> [u8; HID_REPORT_LEN] {
        let mut frame = [0_u8; HID_REPORT_LEN];
        frame[0] = 0x4B;
        frame[1] = 0x80;
        frame[2] = cmd;
        frame[3] = u8::try_from(payload.len()).expect("payload length fits u8");
        frame[4..4 + payload.len()].copy_from_slice(payload);
        frame
    }

    fn snapshot_payload() -> [u8; 24] {
        let mut payload = [0_u8; 24];
        payload[0] = 0x20;
        payload[1] = 4; // v2-mini
        payload[4] = 8; // master_volume
        payload[6] = 1; // eq preset
        payload[7..9].copy_from_slice(&(-60_i16).to_be_bytes());
        payload[13] = 200;
        payload[14..17].copy_from_slice(&[10, 10, 10]);
        payload[17] = 10;
        payload[20] = 0xFF;
        payload[21] = 1;
        payload[22] = 1;
        payload
    }

    fn telemetry_payload(
        left: u16,
        right: u16,
        average: u16,
        rate_raw: u8,
        clipping: u8,
        bt_state: u8,
    ) -> [u8; 24] {
        let mut payload = [0_u8; 24];
        payload[0] = 0x21;
        payload[1] = 0x01;
        payload[2..4].copy_from_slice(&left.to_le_bytes());
        payload[4..6].copy_from_slice(&right.to_le_bytes());
        payload[6..8].copy_from_slice(&average.to_le_bytes());
        payload[8] = rate_raw;
        payload[9] = clipping;
        payload[10] = bt_state;
        payload
    }

    #[test]
    fn fullscreen_loop_redraws_fast_polls_and_counts_possible_clipping() {
        let transport = MockTransport::new();
        for index in 0..200_u32 {
            let left = u16::try_from(1_000 + index * 40).unwrap_or(u16::MAX);
            let right = left / 2;
            let average = left / 3;
            let clipping = u8::from(index.is_multiple_of(17));
            transport.queue_frame(hid_response(
                0x26,
                &telemetry_payload(left, right, average, 10, clipping, 1),
            ));
        }
        let snapshot = codec::decode_status_snapshot(&hid_response(0x26, &snapshot_payload()), "")
            .expect("测试快照必须可解码");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_from_callback = Arc::clone(&stop);
        let reset = Arc::new(AtomicBool::new(false));
        let reset_from_callback = Arc::clone(&reset);
        let mut frames = 0_u32;
        let mut last_clip_count = 0_u64;
        let mut last_frame_hz: Option<f32> = None;
        let mut meter_saw_raw = false;
        let mut raw_stats_seen = false;
        let mut last_raw_high: Option<u16> = None;
        let mut err = Vec::new();
        let mut transport_mut = transport.clone();
        let started = Instant::now();
        watch_loop_fullscreen(
            &mut transport_mut,
            200,
            20, // 50 Hz HID 轮询；画面固定较慢（目标 20 Hz）
            Some(snapshot),
            Some(&stop),
            Some(&reset),
            false,
            &mut err,
            |sample, snapshot, meters, raw_stats, stats| {
                frames += 1;
                assert!(snapshot.is_some());
                assert_eq!(sample.telemetry.sample_rate_hz, Some(96_000));
                last_clip_count = stats.clipping_count;
                last_frame_hz = stats.actual_frame_hz;
                meter_saw_raw |= meters.left.raw() > 0;
                raw_stats_seen |= raw_stats.left.session_peak.is_some();
                last_raw_high = raw_stats.left.high_1pct;
                if frames == 10 {
                    reset_from_callback.store(true, Ordering::SeqCst);
                }
                if frames >= 20 {
                    stop_from_callback.store(true, Ordering::SeqCst);
                }
                Ok(())
            },
        )
        .expect("全屏 mock 循环不应失败");
        let elapsed = started.elapsed();
        assert!(frames >= 20, "应至少渲染 20 帧，实际 {frames}");
        assert!(
            elapsed < Duration::from_secs(3),
            "20 帧耗时应远小于 3 秒，实际 {elapsed:?}"
        );
        assert!(meter_saw_raw, "MeterBank 应收到遥测原始值");
        assert!(raw_stats_seen, "RawStatsBank 应收到原始会话峰");
        assert!(last_raw_high.is_some(), "1 秒窗口应计算原始 1% high");
        assert!(last_clip_count >= 1, "至少一次采样命中可能存在削波");
        assert!(
            last_frame_hz.is_some_and(|hz| hz > 10.0),
            "重绘应有实质速率（目标约 20 Hz），实际 {last_frame_hz:?}"
        );
        let sent = transport.write_calls();
        assert!(sent >= 5, "应至少发出若干 0x26 读取请求，实际 {sent}");
        assert!(err.is_empty(), "verbose=false 时不应有诊断输出");
    }
}
