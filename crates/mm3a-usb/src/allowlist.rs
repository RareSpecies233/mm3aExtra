//! 整个 crate 唯一允许构造并发送 USB HID 帧的白名单模块。
//!
//! 暴露的编码器只有：
//! - `firmware_version_read`：`HID 0x0C` 只读（`info`）；
//! - `status_snapshot_read`：`HID 0x26 page=0/1` 只读（`status`/`watch`/探针）；
//! - `led_ctrl_read`：`HID 0x25` 只读；
//! - `led_ctrl_set_brightness`：`HID 0x25` 固定 `Stock(mode=0)`、非零以外的 RGB 固定全零的最小亮度子集写入。
//!
//! 不提供任意 raw 帧、`0x3A`、`0x05`、`0x2F`、`0x01/0x04` 保存、OTA、清配对、关机、音量或 RGB 写入入口。
//! 所有编码委托给 `mm3a_protocol::hid` 的权威编码器，并由测试固定完整 64 字节向量。

use mm3a_protocol::constants::HID_REPORT_LEN;
use mm3a_protocol::hid::{self, HidCommand};
use mm3a_protocol::{LedConfig, LedMode};

use crate::error::CliError;

/// `HID 0x26` 仅允许的两个分页；类型层面排除 `page >= 2`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotPage {
    Status = 0,
    Telemetry = 1,
}

fn encode_error(err: &mm3a_protocol::ProtocolError) -> CliError {
    CliError::protocol(format!("固定白名单帧编码失败：{err}"))
}

/// `HID 0x0C` 固件版本只读请求。
pub fn firmware_version_read() -> Result<[u8; HID_REPORT_LEN], CliError> {
    hid::encode_hid_read(HidCommand::FirmwareVersion, &[]).map_err(|err| encode_error(&err))
}

/// `HID 0x26` 状态快照（page=0）或遥测（page=1）只读请求。
pub fn status_snapshot_read(page: SnapshotPage) -> Result<[u8; HID_REPORT_LEN], CliError> {
    hid::encode_status_snapshot_read(page as u8).map_err(|err| encode_error(&err))
}

/// `HID 0x25` LED 配置只读请求。
pub fn led_ctrl_read() -> Result<[u8; HID_REPORT_LEN], CliError> {
    hid::encode_hid_read(HidCommand::LedCtrl, &[]).map_err(|err| encode_error(&err))
}

/// `HID 0x25` 亮度写入的最小安全子集。
///
/// 固定载荷（6 字节）：`[mode=0 (Stock), brightness, 0, 0, 0, persist]`。
/// `persist` 只在 `--persist` 时为 1；否则为 0（默认不写 Flash）。
/// 不提供 mode=1/2 或非零 RGB 的入口。
pub fn led_ctrl_set_brightness(
    brightness: u8,
    persist: bool,
) -> Result<[u8; HID_REPORT_LEN], CliError> {
    let config = LedConfig::from_mode(LedMode::Stock, brightness, [0, 0, 0], persist);
    hid::encode_led_ctrl_write(&config).map_err(|err| encode_error(&err))
}
