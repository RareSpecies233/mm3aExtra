//! 对 `mm3a_protocol::hid` 严格解码器的薄包装与采样率原始码提取。

use mm3a_protocol::hid;
use mm3a_protocol::{DeviceSnapshot, LedConfig, sample_rate_from_sys52};

use crate::error::CliError;
use crate::telemetry::TelemetryOutput;

fn map_protocol(context: &str, err: &mm3a_protocol::ProtocolError) -> CliError {
    CliError::protocol(format!("{context}：{err}"))
}

pub fn decode_firmware_version(buf: &[u8]) -> Result<String, CliError> {
    hid::decode_firmware_version_response(buf).map_err(|err| map_protocol("固件版本响应无效", &err))
}

pub fn decode_status_snapshot(
    buf: &[u8],
    firmware_version: impl Into<String>,
) -> Result<DeviceSnapshot, CliError> {
    hid::decode_status_snapshot_response(buf, firmware_version)
        .map_err(|err| map_protocol("状态快照响应无效", &err))
}

pub fn decode_led_config(buf: &[u8]) -> Result<LedConfig, CliError> {
    hid::decode_led_ctrl_response(buf).map_err(|err| map_protocol("亮度响应无效", &err))
}

/// 严格调用上游 `decode_vu_telemetry_response`（校验 report id/op/cmd/len 与载荷），
/// 然后从已严格校验的 64 字节帧 `payload[8]`（即 `buf[12]`）保留上游结构体丢弃的采样率原始码。
pub fn decode_telemetry(buf: &[u8]) -> Result<TelemetryOutput, CliError> {
    let decoded =
        hid::decode_vu_telemetry_response(buf).map_err(|err| map_protocol("遥测响应无效", &err))?;
    let raw = buf
        .get(12)
        .copied()
        .ok_or_else(|| CliError::protocol("遥测响应缺少采样率原始码字节"))?;
    if decoded.sample_rate_hz != sample_rate_from_sys52(raw) {
        return Err(CliError::protocol(format!(
            "遥测采样率解码不一致：原始码 0x{raw:02X}"
        )));
    }
    Ok(TelemetryOutput::from_decoded(decoded, raw))
}
