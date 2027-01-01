//! 遥测 JSON 输出结构与 `watch` 逐行渲染。

use std::fmt::Write as _;

use mm3a_protocol::StereoVuTelemetry;
use serde::Serialize;

use crate::error::CliError;
use crate::output::SCHEMA_VERSION;

/// 遥测 JSON：VU 保持固件原始 `u16` 量；采样率同时给出 `Hz`（未知码为 null）与原始码。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TelemetryOutput {
    pub left: u16,
    pub right: u16,
    pub average: u16,
    pub sample_rate_hz: Option<u32>,
    pub sample_rate_raw: u8,
    pub clipping: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bt_state: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bt_codec: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bt_latency_ms: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bt_game_mode: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bt_link_count: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_peq_bands: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ext_cap_bits: Option<u16>,
}

impl TelemetryOutput {
    #[must_use]
    pub fn from_decoded(decoded: StereoVuTelemetry, sample_rate_raw: u8) -> Self {
        Self {
            left: decoded.left_peak,
            right: decoded.right_peak,
            average: decoded.average_peak,
            sample_rate_hz: decoded.sample_rate_hz,
            sample_rate_raw,
            clipping: decoded.clipping,
            bt_state: decoded.bt_state,
            bt_codec: decoded.bt_codec,
            bt_latency_ms: decoded.bt_latency_ms,
            bt_game_mode: decoded.bt_game_mode,
            bt_link_count: decoded.bt_link_count,
            max_peq_bands: decoded.max_peq_bands,
            ext_cap_bits: decoded.ext_cap_bits,
        }
    }

    #[must_use]
    pub fn human_summary(&self) -> String {
        let rate = match self.sample_rate_hz {
            Some(hz) => format!("sample_rate_hz={hz}"),
            None => "sample_rate_hz=unknown".to_owned(),
        };
        let mut summary = format!(
            "L={} R={} AVG={} {} sample_rate_raw={} clipping={}",
            self.left, self.right, self.average, rate, self.sample_rate_raw, self.clipping
        );
        if let Some(bt_state) = self.bt_state {
            let _ = write!(summary, " bt_state={bt_state}");
        }
        summary
    }
}

/// `watch` 单次采样 JSON 对象（JSON Lines 的一行）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WatchSample {
    pub schema_version: u8,
    pub ok: bool,
    pub command: &'static str,
    pub seq: u64,
    pub elapsed_ms: u64,
    pub telemetry: TelemetryOutput,
}

impl WatchSample {
    pub fn to_json_line(&self) -> Result<String, CliError> {
        serde_json::to_string(self)
            .map_err(|err| CliError::protocol(format!("watch JSON 序列化失败：{err}")))
    }

    #[must_use]
    pub fn to_human_line(&self) -> String {
        format!(
            "seq={} elapsed_ms={} {}",
            self.seq,
            self.elapsed_ms,
            self.telemetry.human_summary()
        )
    }

    #[must_use]
    pub const fn new(seq: u64, elapsed_ms: u64, telemetry: TelemetryOutput) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            ok: true,
            command: "watch",
            seq,
            elapsed_ms,
            telemetry,
        }
    }
}
