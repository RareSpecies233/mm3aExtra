//! 主机侧电平表处理：原始 `u16` → dBFS、平滑、峰值保持、会话峰值与颜色分区。
//!
//! 这里的值全部由 `HID 0x26 page=1` 的原始峰值推导，不是设备提供的校准 dBFS/RMS/SPL。

use crate::telemetry::TelemetryOutput;

/// 电平条显示下限（dBFS）；低于该值的条压到底，但数值仍显示真实推导值。
pub const DBFS_DISPLAY_MIN_DB: f32 = -60.0;
/// 内部静音底（与显示下限分开，便于平滑/保持连续衰减）。
pub const DBFS_INTERNAL_FLOOR_DB: f32 = -120.0;
/// 平滑电平的回落时间常数（秒）；上升为即时跟随。
pub const SMOOTH_TAU_SECS: f32 = 0.3;
/// 峰值保持时长（秒）。
pub const PEAK_HOLD_SECS: f32 = 1.5;
/// 峰值保持到期后的回落速度（dB/s）。
pub const PEAK_DECAY_DB_PER_SEC: f32 = 20.0;
/// 电平条颜色分区：绿色 < -18、黄色 -18..-6、橙色 -6..-1、红色 >= -1 dBFS。
pub const ZONE_YELLOW_DB: f32 = -18.0;
pub const ZONE_ORANGE_DB: f32 = -6.0;
pub const ZONE_RED_DB: f32 = -1.0;

/// 由原始 16-bit 峰值推导的 dBFS；`raw == 0` 表示静音（−∞）。
#[must_use]
pub fn raw_to_dbfs(raw: u16) -> Option<f32> {
    if raw == 0 {
        None
    } else {
        Some(20.0 * (f32::from(raw) / 65535.0).log10())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterZone {
    Green,
    Yellow,
    Orange,
    Red,
}

/// 按 dBFS 判定颜色分区；阈值点归入更高一级（-18 → 黄，-6 → 橙，-1 → 红）。
#[must_use]
pub fn zone_for_dbfs(db: f32) -> MeterZone {
    if db >= ZONE_RED_DB {
        MeterZone::Red
    } else if db >= ZONE_ORANGE_DB {
        MeterZone::Orange
    } else if db >= ZONE_YELLOW_DB {
        MeterZone::Yellow
    } else {
        MeterZone::Green
    }
}

/// 单声道电平表状态。
#[derive(Debug, Clone)]
pub struct MeterChannel {
    raw: u16,
    target_db: f32,
    smooth_db: f32,
    hold_db: f32,
    hold_timer_s: f32,
    session_peak_db: Option<f32>,
}

impl Default for MeterChannel {
    fn default() -> Self {
        Self {
            raw: 0,
            target_db: DBFS_INTERNAL_FLOOR_DB,
            smooth_db: DBFS_INTERNAL_FLOOR_DB,
            hold_db: DBFS_INTERNAL_FLOOR_DB,
            hold_timer_s: 0.0,
            session_peak_db: None,
        }
    }
}

impl MeterChannel {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 送入一次新的原始采样（不推进时间）：上升即时跟随、更新会话峰与峰值保持。
    pub fn apply_sample(&mut self, raw: u16) {
        self.raw = raw;
        let Some(db) = raw_to_dbfs(raw) else {
            self.target_db = DBFS_INTERNAL_FLOOR_DB;
            return;
        };
        self.target_db = db;
        if db > self.smooth_db {
            self.smooth_db = db;
        }
        if self.session_peak_db.is_none_or(|peak| db > peak) {
            self.session_peak_db = Some(db);
        }
        if db > self.hold_db {
            self.hold_db = db;
            self.hold_timer_s = PEAK_HOLD_SECS;
        }
    }

    /// 按真实经过时间推进平滑电平与峰值保持；`dt_secs` 必须 >= 0。
    pub fn advance(&mut self, dt_secs: f32) {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        if self.smooth_db > self.target_db {
            let decay = (-dt_secs / SMOOTH_TAU_SECS).exp();
            self.smooth_db = self.target_db + (self.smooth_db - self.target_db) * decay;
            if self.smooth_db - self.target_db < 0.05 {
                self.smooth_db = self.target_db;
            }
        } else {
            self.smooth_db = self.target_db;
        }

        if self.hold_timer_s > 0.0 {
            let before = self.hold_timer_s;
            self.hold_timer_s = (self.hold_timer_s - dt_secs).max(0.0);
            let after_hold = dt_secs - before;
            if after_hold > 0.0 {
                self.hold_db =
                    (self.hold_db - PEAK_DECAY_DB_PER_SEC * after_hold).max(DBFS_INTERNAL_FLOOR_DB);
            }
        } else {
            self.hold_db =
                (self.hold_db - PEAK_DECAY_DB_PER_SEC * dt_secs).max(DBFS_INTERNAL_FLOOR_DB);
        }
    }

    #[must_use]
    pub const fn raw(&self) -> u16 {
        self.raw
    }

    /// 最新采样的瞬时 dBFS（raw == 0 时为 None，UI 显示 −∞）。
    #[must_use]
    pub fn instantaneous_dbfs(&self) -> Option<f32> {
        raw_to_dbfs(self.raw)
    }

    /// 用于条形的平滑 dB 值（内部底为 -120）。
    #[must_use]
    pub const fn smooth_db(&self) -> f32 {
        self.smooth_db
    }

    /// 平滑值的可读 dBFS；衰减到内部底时为 None。
    #[must_use]
    pub fn smooth_display_dbfs(&self) -> Option<f32> {
        if self.smooth_db <= DBFS_INTERNAL_FLOOR_DB + 0.05 {
            None
        } else {
            Some(self.smooth_db)
        }
    }

    /// 峰值保持值；从未采到非零值（或已衰减到内部底）时为 None。
    #[must_use]
    pub fn hold_dbfs(&self) -> Option<f32> {
        if self.hold_db <= DBFS_INTERNAL_FLOOR_DB + 0.05 {
            None
        } else {
            Some(self.hold_db)
        }
    }

    #[must_use]
    pub const fn session_peak_dbfs(&self) -> Option<f32> {
        self.session_peak_db
    }
}

/// 左/右/综合（固件上报平均值）三路电平表状态。
#[derive(Debug, Clone, Default)]
pub struct MeterBank {
    pub left: MeterChannel,
    pub right: MeterChannel,
    pub average: MeterChannel,
}

impl MeterBank {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply_sample(&mut self, telemetry: &TelemetryOutput) {
        self.left.apply_sample(telemetry.left);
        self.right.apply_sample(telemetry.right);
        self.average.apply_sample(telemetry.average);
    }

    pub fn advance(&mut self, dt_secs: f32) {
        self.left.advance(dt_secs);
        self.right.advance(dt_secs);
        self.average.advance(dt_secs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(actual: Option<f32>, expected: f32) {
        let actual = actual.expect("expected Some dBFS");
        assert!(
            (actual - expected).abs() < 0.05,
            "expected {expected}±0.05, got {actual}"
        );
    }

    #[test]
    fn raw_to_dbfs_and_zones() {
        assert_eq!(raw_to_dbfs(0), None);
        approx(raw_to_dbfs(65535), 0.0);
        approx(raw_to_dbfs(32768), -6.0206);
        approx(raw_to_dbfs(65024), -0.0678);
        assert_eq!(zone_for_dbfs(-30.0), MeterZone::Green);
        assert_eq!(zone_for_dbfs(-18.0), MeterZone::Yellow);
        assert_eq!(zone_for_dbfs(-12.0), MeterZone::Yellow);
        assert_eq!(zone_for_dbfs(-6.0), MeterZone::Orange);
        assert_eq!(zone_for_dbfs(-1.0), MeterZone::Red);
        assert_eq!(zone_for_dbfs(0.0), MeterZone::Red);
    }

    #[test]
    fn attack_is_instant_and_release_uses_tau() {
        let mut channel = MeterChannel::new();
        channel.apply_sample(65535);
        assert_eq!(channel.smooth_db(), 0.0);
        channel.apply_sample(32768); // target ≈ -6.02 dBFS
        channel.advance(0.3);
        approx(
            Some(channel.smooth_db()),
            -6.0206 * (1.0 - (-1.0_f32).exp()),
        );
        assert_eq!(channel.raw(), 32768);
    }

    #[test]
    fn peak_hold_holds_then_decays_and_session_peak_stays() {
        let mut channel = MeterChannel::new();
        channel.apply_sample(46341); // ≈ -3.0 dBFS
        let high = raw_to_dbfs(46341).unwrap();
        approx(channel.hold_dbfs(), high);
        channel.advance(1.4);
        approx(channel.hold_dbfs(), high);
        channel.advance(0.2); // 0.1 s beyond the 1.5 s hold → -2 dB decay
        approx(channel.hold_dbfs(), high - 2.0);
        channel.apply_sample(10000);
        approx(channel.session_peak_dbfs(), high);
        channel.advance(1.0);
        assert!(channel.hold_dbfs().unwrap() < high - 2.0);
        approx(channel.session_peak_dbfs(), high);
    }

    #[test]
    fn meter_bank_maps_three_channels() {
        let telemetry = TelemetryOutput {
            left: 65535,
            right: 32768,
            average: 1000,
            sample_rate_hz: Some(48_000),
            sample_rate_raw: 0,
            clipping: false,
            bt_state: Some(0),
            bt_codec: None,
            bt_latency_ms: None,
            bt_game_mode: None,
            bt_link_count: None,
            max_peq_bands: None,
            ext_cap_bits: None,
        };
        let mut bank = MeterBank::new();
        bank.apply_sample(&telemetry);
        assert_eq!(bank.left.raw(), 65535);
        assert_eq!(bank.right.raw(), 32768);
        assert_eq!(bank.average.raw(), 1000);
        approx(bank.left.smooth_display_dbfs(), 0.0);
        approx(bank.right.smooth_display_dbfs(), -6.0206);
        assert!(bank.average.smooth_display_dbfs().unwrap() < -30.0);
    }
}
