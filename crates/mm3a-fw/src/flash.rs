//! `mm3a-fw firmware flash`：受控 BLE FF15 OTA。
//!
//! 设计边界：
//! - 只允许 BLE `FF12/FF14/FF15`，不存在任何有线刷写入路径；
//! - 文件必须先通过 `verify_file` 静态验证（未知 profile 拒绝）；
//! - 真实刷写必须显式 `--yes`；TTY 下额外输入 `FLASH` 确认，非 TTY 下还必须
//!   `--ack-usb-unplugged` 与 `--ack-stable-power`；
//! - 失败不重试、不自动修复、不回滚已发送字节；终块 ACK 后强制保持连接 ≥5 秒。

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::time::Duration;

use mm3a_fot::{
    BleFf15OtaMachine, FOT_BLOCK_SIZE, FOT_BLOCKS, OtaAction, OtaMachineConfig, OtaMachineError,
};
use mm3a_protocol::constants::{
    HID_STALE_DRAIN_LIMIT, OTA_DEFAULT_TOKEN, OTA_MAX_ATT_PAYLOAD, OTA_MIN_POST_COMMIT_HOLD_MS,
};
use mm3a_protocol::gaia;
use mm3a_transport::native_ble::{
    DiscoveredBlePeripheral, NativeBleTransport, scan_mm3a_ble_peripherals,
};
use mm3a_transport::{BleTransport, GaiaTransport};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use crate::error::{ErrorKind, FwError};
use crate::inspect::SCHEMA_VERSION;
use crate::verify::{VerifyOptions, verify_file};

pub const DEFAULT_ACK_TIMEOUT_MS: u64 = 90_000;
pub const DEFAULT_PACING_MS: u64 = 20;
pub const DEFAULT_SCAN_TIMEOUT_MS: u64 = 3_000;

/// 同步 OTA 通道抽象（真实实现封装 `NativeBleTransport`，测试使用 mock）。
pub trait OtaChannel {
    fn write_ota(&mut self, data: &[u8]) -> Result<(), FwError>;
    fn read_ota(&mut self, timeout_ms: u64) -> Result<Option<Vec<u8>>, FwError>;
    fn drain_stale(&mut self) -> Result<usize, FwError>;
    fn negotiated_mtu(&self) -> usize;
    fn is_connected(&self) -> bool;
    fn disconnect(&mut self);
}

#[derive(Debug, Clone, Copy)]
pub struct SessionOptions {
    pub ack_timeout_ms: u64,
    pub pacing_ms: u64,
    pub post_commit_hold_ms: u64,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            ack_timeout_ms: DEFAULT_ACK_TIMEOUT_MS,
            pacing_ms: DEFAULT_PACING_MS,
            post_commit_hold_ms: OTA_MIN_POST_COMMIT_HOLD_MS,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TransferReport {
    pub blocks_total: usize,
    pub blocks_sent: usize,
    pub fragments_written: usize,
    pub writes_total: usize,
    pub notifications_read: usize,
    pub final_ack_hex: String,
    pub min_hold_ms: u64,
    pub still_connected_after_hold: bool,
    pub final_state: String,
}

fn transport_error(message: impl Into<String>) -> FwError {
    FwError::new(ErrorKind::Transport, message)
}

fn machine_error(err: OtaMachineError) -> FwError {
    match err {
        OtaMachineError::PayloadLimitTooSmall { .. } => {
            FwError::new(ErrorKind::Precheck, format!("OTA 预检失败：{err}"))
        }
        OtaMachineError::InvalidFot(_) => {
            FwError::new(ErrorKind::Integrity, format!("OTA 镜像校验失败：{err}"))
        }
        other => transport_error(format!("OTA 状态机拒绝：{other}")),
    }
}

fn with_progress(
    err: FwError,
    blocks_sent: usize,
    fragments_written: usize,
    writes_total: usize,
    notifications_read: usize,
) -> FwError {
    err.with_details(json!({
        "blocks_total": FOT_BLOCKS,
        "blocks_sent": blocks_sent,
        "fragments_written": fragments_written,
        "writes_total": writes_total,
        "notifications_read": notifications_read,
        "note": "失败即停止；未重试、未回滚已发送字节、未自动修复",
    }))
}

fn read_required<C: OtaChannel>(channel: &mut C, timeout_ms: u64) -> Result<Vec<u8>, FwError> {
    match channel.read_ota(timeout_ms)? {
        Some(notification) => Ok(notification),
        None => Err(transport_error(format!(
            "等待 FF14 通知超时（{timeout_ms} ms）"
        ))),
    }
}

/// 驱动完整 OTA 状态机；`sleep_ms` 便于测试注入无等待的睡眠器。
pub fn drive_ota_session<C: OtaChannel, F: FnMut(u64)>(
    channel: &mut C,
    image: &[u8],
    options: &SessionOptions,
    mut sleep_ms: F,
) -> Result<TransferReport, FwError> {
    if !channel.is_connected() {
        return Err(transport_error("BLE 未连接，拒绝开始 OTA"));
    }
    let local_mtu_payload = channel
        .negotiated_mtu()
        .saturating_sub(3)
        .min(OTA_MAX_ATT_PAYLOAD);
    let config = OtaMachineConfig {
        token: OTA_DEFAULT_TOKEN,
        local_mtu_payload,
        min_post_commit_hold_ms: options.post_commit_hold_ms.max(OTA_MIN_POST_COMMIT_HOLD_MS),
        require_fresh_session: true,
    };
    let mut machine = BleFf15OtaMachine::new(image.to_vec(), config).map_err(machine_error)?;

    let mut blocks_sent = 0_usize;
    let mut fragments_written = 0_usize;
    let mut writes_total = 0_usize;
    let mut notifications_read = 0_usize;
    let mut action = machine.start().map_err(machine_error)?;

    let fail = |err: FwError,
                blocks_sent: usize,
                fragments_written: usize,
                writes_total: usize,
                notifications_read: usize| {
        with_progress(
            err,
            blocks_sent,
            fragments_written,
            writes_total,
            notifications_read,
        )
    };

    if let Err(err) = channel.drain_stale() {
        return Err(fail(err, 0, 0, 0, 0));
    }

    let (final_ack, min_hold_ms) = loop {
        match action {
            OtaAction::SendAuthAndVersion {
                auth_packet,
                version_packet,
            } => {
                if let Err(err) = channel.write_ota(&auth_packet) {
                    return Err(fail(
                        err,
                        blocks_sent,
                        fragments_written,
                        writes_total,
                        notifications_read,
                    ));
                }
                writes_total += 1;
                if options.pacing_ms > 0 {
                    sleep_ms(options.pacing_ms);
                }
                if let Err(err) = channel.write_ota(&version_packet) {
                    return Err(fail(
                        err,
                        blocks_sent,
                        fragments_written,
                        writes_total,
                        notifications_read,
                    ));
                }
                writes_total += 1;
                let rsp = match read_required(channel, options.ack_timeout_ms) {
                    Ok(rsp) => rsp,
                    Err(err) => {
                        return Err(fail(
                            err,
                            blocks_sent,
                            fragments_written,
                            writes_total,
                            notifications_read,
                        ));
                    }
                };
                notifications_read += 1;
                action = match machine.on_notification(&rsp) {
                    Ok(action) => action,
                    Err(err) => {
                        return Err(fail(
                            machine_error(err),
                            blocks_sent,
                            fragments_written,
                            writes_total,
                            notifications_read,
                        ));
                    }
                };
            }
            OtaAction::SendStart { packet } => {
                if let Err(err) = channel.write_ota(&packet) {
                    return Err(fail(
                        err,
                        blocks_sent,
                        fragments_written,
                        writes_total,
                        notifications_read,
                    ));
                }
                writes_total += 1;
                let rsp = match read_required(channel, options.ack_timeout_ms) {
                    Ok(rsp) => rsp,
                    Err(err) => {
                        return Err(fail(
                            err,
                            blocks_sent,
                            fragments_written,
                            writes_total,
                            notifications_read,
                        ));
                    }
                };
                notifications_read += 1;
                action = match machine.on_notification(&rsp) {
                    Ok(action) => action,
                    Err(err) => {
                        return Err(fail(
                            machine_error(err),
                            blocks_sent,
                            fragments_written,
                            writes_total,
                            notifications_read,
                        ));
                    }
                };
            }
            OtaAction::SendBlockFragments {
                block_index,
                fragments,
                ..
            } => {
                for (frag_idx, fragment) in fragments.iter().enumerate() {
                    if frag_idx > 0 && options.pacing_ms > 0 {
                        sleep_ms(options.pacing_ms);
                    }
                    if let Err(err) = channel.write_ota(fragment) {
                        return Err(fail(
                            err.with_details(json!({ "failed_block_index": block_index })),
                            blocks_sent,
                            fragments_written,
                            writes_total,
                            notifications_read,
                        ));
                    }
                    writes_total += 1;
                    fragments_written += 1;
                }
                let ack = match read_required(channel, options.ack_timeout_ms) {
                    Ok(ack) => ack,
                    Err(err) => {
                        return Err(fail(
                            err,
                            blocks_sent,
                            fragments_written,
                            writes_total,
                            notifications_read,
                        ));
                    }
                };
                notifications_read += 1;
                action = match machine.on_notification(&ack) {
                    Ok(action) => action,
                    Err(err) => {
                        return Err(fail(
                            machine_error(err),
                            blocks_sent,
                            fragments_written,
                            writes_total,
                            notifications_read,
                        ));
                    }
                };
                blocks_sent = block_index + 1;
            }
            OtaAction::HoldPostCommit {
                min_hold_ms,
                final_ack,
            } => {
                break (final_ack, min_hold_ms.max(options.post_commit_hold_ms));
            }
        }
    };

    // 收到 90 8B FF 后：仅睡眠保连，不再写任何字节，也不在保连期内主动断开。
    let hold_ms = min_hold_ms.max(OTA_MIN_POST_COMMIT_HOLD_MS);
    sleep_ms(hold_ms);
    let still_connected_after_hold = channel.is_connected();
    channel.disconnect();
    let final_state = format!("{:?}", machine.state());

    Ok(TransferReport {
        blocks_total: FOT_BLOCKS,
        blocks_sent,
        fragments_written,
        writes_total,
        notifications_read,
        final_ack_hex: hex(&final_ack),
        min_hold_ms: hold_ms,
        still_connected_after_hold,
        final_state,
    })
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02X}");
    }
    out
}

struct BleChannel {
    runtime: Runtime,
    transport: NativeBleTransport,
}

impl OtaChannel for BleChannel {
    fn write_ota(&mut self, data: &[u8]) -> Result<(), FwError> {
        self.runtime
            .block_on(BleTransport::write_ota(&self.transport, data))
            .map_err(|err| transport_error(format!("BLE FF15 写入失败：{err}")))
    }

    fn read_ota(&mut self, timeout_ms: u64) -> Result<Option<Vec<u8>>, FwError> {
        self.runtime
            .block_on(BleTransport::read_ota_notification(
                &self.transport,
                timeout_ms,
            ))
            .map_err(|err| transport_error(format!("BLE FF14 读取失败：{err}")))
    }

    fn drain_stale(&mut self) -> Result<usize, FwError> {
        self.runtime
            .block_on(BleTransport::drain_stale_ota_notifications(
                &self.transport,
                HID_STALE_DRAIN_LIMIT,
            ))
            .map_err(|err| transport_error(format!("排空陈旧 FF14 通知失败：{err}")))
    }

    fn negotiated_mtu(&self) -> usize {
        BleTransport::negotiated_mtu(&self.transport)
    }

    fn is_connected(&self) -> bool {
        BleTransport::is_connected(&self.transport)
    }

    fn disconnect(&mut self) {
        let _ = self
            .runtime
            .block_on(BleTransport::disconnect(&self.transport));
    }
}

#[derive(Debug, Clone)]
pub struct FlashArgs {
    pub image: PathBuf,
    pub device: Option<String>,
    pub baseline: Option<PathBuf>,
    pub dry_run: bool,
    pub yes: bool,
    pub ack_usb_unplugged: bool,
    pub ack_stable_power: bool,
    pub ack_timeout_ms: u64,
    pub pacing_ms: u64,
    pub scan_timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlashReport {
    pub schema_version: u32,
    pub ok: bool,
    pub command: &'static str,
    pub mode: String,
    pub dry_run: bool,
    pub image: String,
    pub image_sha256: String,
    pub profile: String,
    pub static_verified: bool,
    pub device: Value,
    pub precheck: Value,
    pub plan: Value,
    pub transfer: Option<TransferReport>,
    pub notes: Vec<String>,
}

fn validate_options(args: &FlashArgs) -> Result<(), FwError> {
    if !(1_000..=300_000).contains(&args.ack_timeout_ms) {
        return Err(FwError::usage("--ack-timeout-ms 必须在 1000..=300000 之间"));
    }
    if args.pacing_ms > 1_000 {
        return Err(FwError::usage("--pacing-ms 必须在 0..=1000 之间"));
    }
    if !(500..=30_000).contains(&args.scan_timeout_ms) {
        return Err(FwError::usage("--scan-timeout-ms 必须在 500..=30000 之间"));
    }
    Ok(())
}

fn confirm_real_flash(args: &FlashArgs, profile: &str, sha256: &str) -> Result<(), FwError> {
    if !args.yes {
        return Err(FwError::new(
            ErrorKind::Unconfirmed,
            "真实 BLE FF15 刷写必须显式传入 --yes；未发送任何 OTA 字节",
        ));
    }
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    if !interactive {
        if !(args.ack_usb_unplugged && args.ack_stable_power) {
            return Err(FwError::new(
                ErrorKind::Unconfirmed,
                "非交互终端刷写必须同时提供 --ack-usb-unplugged 与 --ack-stable-power",
            ));
        }
        return Ok(());
    }

    eprintln!("即将通过 BLE FF15 单 Bank 原地刷写：");
    eprintln!("  镜像 profile: {profile}");
    eprintln!("  镜像 SHA-256: {sha256}");
    eprintln!("刷写中断电、BLE 异常或坏镜像可能造成不可恢复的硬砖；没有已实现的救砖路径。");
    eprintln!("请先拔掉 USB-C 线、保持稳定供电，并关闭官方网页/手机 App/其他 BLE 工具。");
    eprintln!("首次从原厂刷入后可能蓝灯待机，需长按旋钮 2–3 秒开机；回刷 1.2.5 走同一路径。");
    eprint!("如确认继续，请输入 FLASH（其它任何输入都会取消）：");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() || line.trim() != "FLASH" {
        return Err(FwError::new(
            ErrorKind::Unconfirmed,
            "未输入 FLASH，已取消刷写；未发送任何 OTA 字节",
        ));
    }
    Ok(())
}

fn map_scan_error(err: impl std::fmt::Display) -> FwError {
    FwError::new(ErrorKind::Device, format!("BLE 扫描/设备发现失败：{err}"))
}

fn select_peripheral(
    devices: Vec<DiscoveredBlePeripheral>,
    selector: Option<&str>,
) -> Result<DiscoveredBlePeripheral, FwError> {
    if devices.is_empty() {
        return Err(FwError::new(
            ErrorKind::Device,
            "未发现通过 GATT 服务核验（1100/FF12）的 MM3A BLE 外设；确认设备处于蓝牙模式并靠近主机",
        ));
    }
    if let Some(selector) = selector {
        let found: Vec<&DiscoveredBlePeripheral> = devices
            .iter()
            .filter(|device| {
                device
                    .identity
                    .peripheral_id
                    .as_deref()
                    .is_some_and(|id| id == selector)
                    || device
                        .identity
                        .advertised_name
                        .as_deref()
                        .is_some_and(|name| name == selector || name.contains(selector))
            })
            .collect();
        return match found.as_slice() {
            [only] => Ok((*only).clone()),
            [] => Err(FwError::new(
                ErrorKind::Device,
                format!("未找到匹配 `{selector}` 的 MM3A BLE 外设"),
            )),
            _ => Err(FwError::new(
                ErrorKind::Device,
                format!("`{selector}` 匹配到多个 BLE 外设，请使用更精确的 peripheral id"),
            )),
        };
    }
    if devices.len() > 1 {
        let choices = devices
            .iter()
            .filter_map(|device| device.identity.peripheral_id.clone())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(FwError::new(
            ErrorKind::Device,
            format!("发现多个 MM3A BLE 外设，请用 --device 指定其一：{choices}"),
        ));
    }
    Ok(devices.into_iter().next().expect("non-empty checked above"))
}

async fn open_and_precheck(
    args: &FlashArgs,
) -> Result<(NativeBleTransport, Value, Value), FwError> {
    let devices = scan_mm3a_ble_peripherals(Duration::from_millis(args.scan_timeout_ms))
        .await
        .map_err(map_scan_error)?;
    let chosen = select_peripheral(devices, args.device.as_deref())?;
    let device_info = json!({
        "peripheral_id": chosen.identity.peripheral_id,
        "advertised_name": chosen.identity.advertised_name,
        "service_uuids": chosen.identity.service_uuids,
        "has_gaia_service": chosen.has_gaia_service,
        "has_ota_service": chosen.has_ota_service,
    });
    let advertised_name = chosen.identity.advertised_name.clone();
    let transport = NativeBleTransport::connect(chosen.peripheral, advertised_name)
        .await
        .map_err(|err| {
            FwError::new(
                ErrorKind::Device,
                format!("BLE 连接或 GATT 服务身份校验失败：{err}"),
            )
        })?;

    if !transport.has_ota_characteristics() || !transport.has_gaia_characteristics() {
        let _ = BleTransport::disconnect(&transport).await;
        return Err(FwError::new(
            ErrorKind::Device,
            format!(
                "设备缺少必要 GATT 特征：has_ota={}（需 FF15/FF14），has_gaia={}（需 1101/1102）",
                transport.has_ota_characteristics(),
                transport.has_gaia_characteristics()
            ),
        ));
    }

    let timeout_ms = args.ack_timeout_ms;
    let precheck_result: Result<(String, String, usize), FwError> = async {
        let stale = BleTransport::drain_stale_gaia_notifications(&transport, HID_STALE_DRAIN_LIMIT)
            .await
            .map_err(|err| transport_error(format!("排空陈旧 GAIA 通知失败：{err}")))?;
        GaiaTransport::write_gaia(&transport, &gaia::f0_get_device_name())
            .await
            .map_err(|err| transport_error(format!("GAIA F0 设备名查询写入失败：{err}")))?;
        let name_rsp = GaiaTransport::read_gaia_notification(&transport, timeout_ms)
            .await
            .map_err(|err| transport_error(format!("GAIA F0 设备名响应读取失败：{err}")))?
            .ok_or_else(|| transport_error(format!("GAIA F0 设备名响应超时（{timeout_ms} ms）")))?;
        let model = gaia::decode_f0_device_name_response(&name_rsp)
            .map_err(|err| transport_error(format!("GAIA F0 设备名响应无效：{err}")))?;
        if model != "MOONDROP MM3A" {
            return Err(FwError::new(
                ErrorKind::Device,
                format!("目标设备型号为 `{model}`，不是 `MOONDROP MM3A`，拒绝刷写"),
            ));
        }
        GaiaTransport::write_gaia(&transport, &gaia::f0_get_firmware_version())
            .await
            .map_err(|err| transport_error(format!("GAIA F0 固件版本查询写入失败：{err}")))?;
        let version_rsp = GaiaTransport::read_gaia_notification(&transport, timeout_ms)
            .await
            .map_err(|err| transport_error(format!("GAIA F0 固件版本响应读取失败：{err}")))?
            .ok_or_else(|| {
                transport_error(format!("GAIA F0 固件版本响应超时（{timeout_ms} ms）"))
            })?;
        let version = gaia::decode_f0_firmware_version_response(&version_rsp)
            .map_err(|err| transport_error(format!("GAIA F0 固件版本响应无效：{err}")))?;
        Ok((model, version, stale))
    }
    .await;

    let (model, firmware_version, stale_drained) = match precheck_result {
        Ok(values) => values,
        Err(err) => {
            let _ = BleTransport::disconnect(&transport).await;
            return Err(err);
        }
    };
    let mtu = BleTransport::negotiated_mtu(&transport);
    let precheck = json!({
        "model": model,
        "firmware_version": firmware_version,
        "stale_gaia_notifications_drained": stale_drained,
        "ota_characteristics_present": true,
        "gaia_characteristics_present": true,
        "negotiated_mtu": mtu,
        "local_att_payload_limit": mtu.saturating_sub(3).min(OTA_MAX_ATT_PAYLOAD),
        "manual_confirmations": {
            "usb_unplugged_ack": args.ack_usb_unplugged,
            "stable_power_ack": args.ack_stable_power,
        },
        "usb_disconnect_auto_detection": "not_implemented_in_this_cli",
    });
    Ok((transport, device_info, precheck))
}

/// 执行 flash 子命令（`--dry-run` 或真实刷写）。
pub fn run_flash(args: &FlashArgs) -> Result<FlashReport, FwError> {
    validate_options(args)?;
    let verify = verify_file(
        &args.image,
        &VerifyOptions {
            requested_profile: None,
            baseline: args.baseline.clone(),
            unicorn: false,
        },
    )?;
    if !verify.verified {
        return Err(FwError::new(
            ErrorKind::Precheck,
            format!(
                "镜像未通过静态验证（profile={}），拒绝在未识别/未验证镜像上刷写",
                verify.profile
            ),
        )
        .with_details(json!({
            "profile": verify.profile,
            "verdict": verify.verdict,
            "sha256": verify.sha256,
        })));
    }
    let image_bytes = std::fs::read(&args.image)
        .map_err(|err| FwError::input(format!("无法读取镜像 `{}`：{err}", args.image.display())))?;

    if !args.dry_run {
        confirm_real_flash(args, &verify.profile, &verify.sha256)?;
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| {
            FwError::new(
                ErrorKind::Device,
                format!("无法初始化 BLE 异步运行时：{err}"),
            )
        })?;
    let (transport, device_info, precheck) = runtime.block_on(open_and_precheck(args))?;
    let mut channel = BleChannel { runtime, transport };
    let negotiated_payload = channel
        .negotiated_mtu()
        .saturating_sub(3)
        .min(OTA_MAX_ATT_PAYLOAD);
    let plan = json!({
        "protocol": "BLE FF15/FOTA (only)",
        "wired_ota": "forbidden_not_implemented",
        "blocks_total": FOT_BLOCKS,
        "block_size_bytes": FOT_BLOCK_SIZE,
        "token_hex": format!("0x{OTA_DEFAULT_TOKEN:08X}"),
        "fresh_session_required": true,
        "att_payload_limit": negotiated_payload,
        "ack_timeout_ms": args.ack_timeout_ms,
        "pacing_ms": args.pacing_ms,
        "min_post_commit_hold_ms": OTA_MIN_POST_COMMIT_HOLD_MS,
        "final_ack_expected": "90 8B FF",
        "retry_on_failure": false,
        "auto_rollback": false,
        "dry_run_commit_sent": false,
    });
    let mut notes = vec![
        "仅支持 BLE FF15；不存在 USB HID 0x3A 或 MSC 0xF0 有线刷写路径。".to_owned(),
        "单 Bank 原地擦写；中途断电/断连/坏镜像可能导致不可恢复的硬砖，没有已验证的救砖路径。"
            .to_owned(),
        "本工具不会自动重试、自动回滚或自动修复。".to_owned(),
    ];

    let transfer = if args.dry_run {
        channel.disconnect();
        notes.push("dry-run：只做文件校验、BLE 连接/预检与计划输出；未发送 Auth/Version/Start/任何数据块。".to_owned());
        None
    } else {
        let options = SessionOptions {
            ack_timeout_ms: args.ack_timeout_ms,
            pacing_ms: args.pacing_ms,
            post_commit_hold_ms: OTA_MIN_POST_COMMIT_HOLD_MS,
        };
        let result = drive_ota_session(&mut channel, &image_bytes, &options, |ms| {
            std::thread::sleep(Duration::from_millis(ms));
        });
        match result {
            Ok(report) => {
                notes.push(format!(
                    "终块 90 8B FF 后已等待 {} ms 才断开；保连期内无写入。",
                    report.min_hold_ms
                ));
                Some(report)
            }
            Err(err) => {
                channel.disconnect();
                return Err(err);
            }
        }
    };

    Ok(FlashReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        command: "firmware flash",
        mode: if args.dry_run { "dry_run" } else { "executed" }.to_owned(),
        dry_run: args.dry_run,
        image: args.image.display().to_string(),
        image_sha256: verify.sha256,
        profile: verify.profile,
        static_verified: true,
        device: device_info,
        precheck,
        plan,
        transfer,
        notes,
    })
}

pub fn render_human(report: &FlashReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "mode: {}\nimage: {}\nsha256: {}\nprofile: {}\nstatic_verified: {}\n",
        report.mode, report.image, report.image_sha256, report.profile, report.static_verified
    ));
    out.push_str(&format!(
        "device: {}\nprecheck: {}\nplan: {}\n",
        serde_json::to_string(&report.device).unwrap_or_default(),
        serde_json::to_string(&report.precheck).unwrap_or_default(),
        serde_json::to_string(&report.plan).unwrap_or_default()
    ));
    if let Some(transfer) = &report.transfer {
        out.push_str(&format!(
            "transfer: blocks={}/{}, fragments={}, writes={}, notifications={}, final_ack={}, hold_ms={}, still_connected_after_hold={}, final_state={}\n",
            transfer.blocks_sent,
            transfer.blocks_total,
            transfer.fragments_written,
            transfer.writes_total,
            transfer.notifications_read,
            transfer.final_ack_hex,
            transfer.min_hold_ms,
            transfer.still_connected_after_hold,
            transfer.final_state
        ));
    }
    for note in &report.notes {
        out.push_str(&format!("note: {note}\n"));
    }
    out
}
