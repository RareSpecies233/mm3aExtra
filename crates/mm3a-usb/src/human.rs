//! 中文人类可读渲染、终端颜色与 `watch` 全屏画面。
//!
//! 本模块只影响人类输出（stdout 非 JSON 模式）与 stderr 诊断；不参与任何 HID 编码/解码。

use std::fmt::Write as _;

use mm3a_protocol::constants::VU_CLIPPING_PEAK_THRESHOLD;
use mm3a_protocol::{DeviceSnapshot, EqPreset, FirmwareTrack, InputSource, LedMode};

use crate::meter::{self, MeterBank, MeterZone, RawBankStats};
use crate::telemetry::{TelemetryOutput, WatchSample};
use crate::transport::DeviceInfo;

/// 终端 ANSI 样式开关；非 TTY、`NO_COLOR` 或 `TERM=dumb` 时关闭。
#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub color: bool,
}

impl Style {
    #[must_use]
    pub const fn plain() -> Self {
        Self { color: false }
    }

    #[must_use]
    pub const fn new(color: bool) -> Self {
        Self { color }
    }

    fn paint(self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    #[must_use]
    pub fn title(&self, text: &str) -> String {
        self.paint("1", text)
    }

    #[must_use]
    pub fn accent(&self, text: &str) -> String {
        self.paint("1;36", text)
    }

    #[must_use]
    pub fn label(&self, text: &str) -> String {
        self.paint("2", text)
    }

    #[must_use]
    pub fn info(&self, text: &str) -> String {
        self.paint("36", text)
    }

    #[must_use]
    pub fn good(&self, text: &str) -> String {
        self.paint("32", text)
    }

    #[must_use]
    pub fn warning(&self, text: &str) -> String {
        self.paint("33", text)
    }

    #[must_use]
    pub fn bad(&self, text: &str) -> String {
        self.paint("1;31", text)
    }
}

/// 颜色仅在 TTY 且用户未设置 `NO_COLOR`、`TERM != dumb` 时启用。
#[must_use]
pub fn color_allowed() -> bool {
    std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").map_or(true, |term| term != "dumb")
}

/// 终端宽度（用于 `watch` 全屏 VU 条）；优先 `COLUMNS`，回退 80 列并限制在 40..=120。
#[must_use]
pub fn terminal_width() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|width| *width >= 40)
        .unwrap_or(80)
        .clamp(40, 200)
}

#[must_use]
pub const fn yes_no(value: bool) -> &'static str {
    if value { "是" } else { "否" }
}

#[must_use]
pub const fn track_label(track: FirmwareTrack) -> &'static str {
    match track {
        FirmwareTrack::Stock125 => "原厂 1.2.5",
        FirmwareTrack::V2Lite => "v2-lite",
        FirmwareTrack::V2Full => "v2-full",
        FirmwareTrack::V2Debug => "v2-debug",
        FirmwareTrack::V2Mini => "v2-mini",
    }
}

#[must_use]
pub const fn source_label(source: InputSource) -> &'static str {
    match source {
        InputSource::Bluetooth => "蓝牙",
        InputSource::Usb => "USB",
        InputSource::Aux => "AUX",
        InputSource::Optical => "光纤",
        InputSource::Coax => "同轴",
    }
}

#[must_use]
pub const fn eq_label(eq: EqPreset) -> &'static str {
    match eq {
        EqPreset::Monitor => "监听",
        EqPreset::Music => "音乐",
        EqPreset::Cinema => "影院",
        EqPreset::Game => "游戏",
        EqPreset::HiddenFlat4 | EqPreset::HiddenFlat5 => "隐藏平直",
        EqPreset::CustomPeq => "自定义 PEQ",
    }
}

#[must_use]
pub const fn led_mode_label(mode: LedMode) -> &'static str {
    match mode {
        LedMode::Stock => "原厂状态色（Stock）",
        LedMode::CustomRgb => "自定义 RGB",
        LedMode::VuRhythm => "VU 律动",
    }
}

/// 采样率：给人类显示 kHz（保留必要小数），未知码保留并显示“未知采样率”；可选附原始码。
#[must_use]
pub fn format_sample_rate(hz: Option<u32>, raw: Option<u8>) -> String {
    match hz {
        Some(hz) => {
            let text = if hz % 1_000 == 0 {
                format!("{} kHz", hz / 1_000)
            } else {
                format!("{:.1} kHz", f64::from(hz) / 1_000.0)
            };
            match raw {
                Some(raw) => format!("{text}（原始码 {raw}）"),
                None => text,
            }
        }
        None => match raw {
            Some(raw) => format!("未知采样率（原始码 {raw}）"),
            None => "未知采样率".to_owned(),
        },
    }
}

/// VU 原始量（0..65535）到固定宽度条；0 为空条，65535 为满条。
#[must_use]
pub fn vu_bar(value: u16, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let filled = (usize::from(value) * width) / usize::from(u16::MAX);
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

fn zone_ansi(zone: MeterZone) -> &'static str {
    match zone {
        MeterZone::Green => "32",
        MeterZone::Yellow => "33",
        MeterZone::Orange => "38;5;208",
        MeterZone::Red => "1;31",
    }
}

fn render_meter_bar(
    width: usize,
    filled: usize,
    marker_col: Option<usize>,
    style: Style,
    zone_at: impl Fn(usize) -> MeterZone,
) -> String {
    let width = width.max(1);
    let filled = filled.min(width);
    let mut out = String::new();
    if !style.color {
        for idx in 0..width {
            let cell = if marker_col == Some(idx) {
                "◆"
            } else if idx < filled {
                "█"
            } else {
                "░"
            };
            out.push_str(cell);
        }
        return out;
    }
    // 合并连续同色格的 SGR：一条满宽彩色条通常只需 4–6 段转义，而不是逐格输出。
    let mut active: Option<&'static str> = None;
    for idx in 0..width {
        let (code, cell): (&'static str, &'static str) = if marker_col == Some(idx) {
            ("1;37", "◆")
        } else if idx < filled {
            (zone_ansi(zone_at(idx)), "█")
        } else {
            ("2;90", "░")
        };
        if active != Some(code) {
            out.push_str("\x1b[0;");
            out.push_str(code);
            out.push('m');
            active = Some(code);
        }
        out.push_str(cell);
    }
    if active.is_some() {
        out.push_str("\x1b[0m");
    }
    out
}

/// 保留原始线性 `0..65535` 条的填充方式，但每个格按该位置对应的 dBFS 区间着色。
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn raw_vu_bar(raw: u16, width: usize, style: Style) -> String {
    let width = width.max(1);
    let filled = (usize::from(raw) * width) / usize::from(u16::MAX);
    render_meter_bar(width, filled, None, style, |idx| {
        let fraction = (idx as f32 + 0.5) / width as f32;
        let db = 20.0 * fraction.log10();
        meter::zone_for_dbfs(db)
    })
}

/// 平滑电平的 dBFS 条（显示刻度 -60..0 dBFS），并在峰值保持位置画 `◆` 标记。
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn dbfs_meter_bar(smooth_db: f32, hold_db: Option<f32>, width: usize, style: Style) -> String {
    let width = width.max(1);
    let span = 0.0 - meter::DBFS_DISPLAY_MIN_DB;
    let fraction = ((smooth_db - meter::DBFS_DISPLAY_MIN_DB) / span).clamp(0.0, 1.0);
    let filled = ((fraction * width as f32).round() as usize).min(width);
    let marker_col = hold_db.map(|hold| {
        let hold_fraction = ((hold - meter::DBFS_DISPLAY_MIN_DB) / span).clamp(0.0, 1.0);
        ((hold_fraction * width as f32).floor() as usize).min(width - 1)
    });
    render_meter_bar(width, filled, marker_col, style, |idx| {
        let db = meter::DBFS_DISPLAY_MIN_DB
            + ((idx as f32 + 0.5) / width as f32) * (0.0 - meter::DBFS_DISPLAY_MIN_DB);
        meter::zone_for_dbfs(db)
    })
}

fn status_note(style: Style) -> String {
    format!(
        "  {}",
        style.label("提示：快照与遥测为两次独立读取，不是同一时刻的原子快照。")
    )
}

fn telemetry_rate(telemetry: &TelemetryOutput) -> String {
    format_sample_rate(telemetry.sample_rate_hz, Some(telemetry.sample_rate_raw))
}

/// “可能存在削波”是否命中：设备标志位或任一采样峰值达到近满刻度阈值 `0xFE00`。
fn possible_clipping(telemetry: &TelemetryOutput) -> bool {
    telemetry.clipping
        || telemetry.left >= VU_CLIPPING_PEAK_THRESHOLD
        || telemetry.right >= VU_CLIPPING_PEAK_THRESHOLD
}

/// 返回（声道描述，是否命中）。
fn possible_clipping_channels(telemetry: &TelemetryOutput) -> (&'static str, bool) {
    let left = telemetry.left >= VU_CLIPPING_PEAK_THRESHOLD;
    let right = telemetry.right >= VU_CLIPPING_PEAK_THRESHOLD;
    if left && right {
        ("左+右", true)
    } else if left {
        ("左", true)
    } else if right {
        ("右", true)
    } else if telemetry.clipping {
        ("是", true)
    } else {
        ("否", false)
    }
}

fn possible_clipping_text(telemetry: &TelemetryOutput, style: Style) -> String {
    let (channels, hit) = possible_clipping_channels(telemetry);
    let text = format!("可能存在削波：{channels}");
    if hit { style.bad(&text) } else { text }
}

/// `status` 的中文分组输出。
#[must_use]
pub fn render_status(
    snapshot: &DeviceSnapshot,
    telemetry: &TelemetryOutput,
    style: Style,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "设备：MOONDROP MM3A（固件类型：{}）",
        style.accent(track_label(snapshot.track))
    ));
    lines.push(style.accent("状态快照（HID 0x26 page=0）"));
    lines.push(format!(
        "  输入源：{}  ·  主音量：{}/16  ·  静音：{}",
        source_label(snapshot.source),
        snapshot.master_volume,
        yes_no(snapshot.muted)
    ));
    lines.push(format!(
        "  前置增益：{:+.2} dB  ·  EQ 预设：{}  ·  左右反转：{}",
        snapshot.pre_gain_db,
        eq_label(snapshot.eq_preset),
        yes_no(snapshot.lr_reverse)
    ));
    lines.push(format!(
        "  指示灯：亮度 {}/255  ·  模式：{}",
        snapshot.led.brightness,
        led_mode_label(snapshot.led.mode)
    ));
    lines.push(format!(
        "  采样率：{}  ·  LDAC：{}  ·  唤醒：{}",
        format_sample_rate(snapshot.sample_rate_hz, None),
        yes_no(snapshot.ldac_hires),
        yes_no(snapshot.awake)
    ));
    lines.push(format!(
        "  自动休眠：{}  ·  提示音静音：{}  ·  USB 保持：{}",
        if snapshot.sleep.auto_sleep_enabled {
            format!("开启（{} 秒）", snapshot.sleep.timeout_sec)
        } else {
            "关闭".to_owned()
        },
        yes_no(snapshot.prompt_tone_muted),
        yes_no(snapshot.usb_keepalive_enabled)
    ));
    lines.push(format!(
        "  启动槽：{}  ·  LED 状态：{}",
        snapshot
            .active_boot_slot
            .map_or_else(|| "—".to_owned(), |slot| slot.to_string()),
        snapshot
            .led_state
            .map_or_else(|| "—".to_owned(), |state| state.to_string())
    ));
    lines.push(String::new());
    lines.push(style.accent("实时遥测（HID 0x26 page=1）"));
    lines.push(format!(
        "  VU：左 {}  ·  右 {}  ·  综合 {}  ·  {}",
        telemetry.left,
        telemetry.right,
        telemetry.average,
        possible_clipping_text(telemetry, style)
    ));
    lines.push(format!(
        "  采样率：{}  ·  BT 状态：{}",
        telemetry_rate(telemetry),
        telemetry
            .bt_state
            .map_or_else(|| "—".to_owned(), |state| state.to_string())
    ));
    lines.push(status_note(style));
    lines.join("\n")
}

/// `watch` 逐行人类输出（不含 ANSI；适合管道与日志）。
#[must_use]
pub fn watch_line(sample: &WatchSample) -> String {
    let telemetry = &sample.telemetry;
    let mut line = format!(
        "#{:04}  {:>6.2}s  VU 左={} 右={} 综合={}  {}  可能存在削波={}",
        sample.seq,
        f64::from(u32::try_from(sample.elapsed_ms).unwrap_or(u32::MAX)) / 1_000.0,
        telemetry.left,
        telemetry.right,
        telemetry.average,
        match telemetry.sample_rate_hz {
            Some(hz) => format!("{:.1} kHz", f64::from(hz) / 1_000.0),
            None => format!("未知采样率（原始码 {}）", telemetry.sample_rate_raw),
        },
        if possible_clipping(telemetry) {
            "是"
        } else {
            "否"
        }
    );
    if let Some(bt_state) = telemetry.bt_state {
        let _ = write!(line, "  BT={bt_state}");
    }
    line
}

/// `watch --line` / `status` 调试用的单行遥测摘要（保持全部原始数值）。
#[must_use]
pub fn telemetry_summary(telemetry: &TelemetryOutput) -> String {
    let mut summary = format!(
        "VU 左={} 右={} 综合={}  {}  可能存在削波={}",
        telemetry.left,
        telemetry.right,
        telemetry.average,
        telemetry_rate(telemetry),
        if possible_clipping(telemetry) {
            "是"
        } else {
            "否"
        }
    );
    if let Some(bt_state) = telemetry.bt_state {
        let _ = write!(summary, "  BT={bt_state}");
    }
    summary
}

/// `watch` 全屏画面（TTY 默认）；调用方负责清屏/备用屏幕切换。
#[must_use]
pub fn master_volume_bar(volume: u8, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let filled = (usize::from(volume.min(16)) * width) / 16;
    format!(
        "{}{}",
        "█".repeat(filled.min(width)),
        "░".repeat(width.saturating_sub(filled))
    )
}

/// 前置增益条的视觉范围：-24 dB（空）… 0 dB（满）。实际 dB 值仍按快照原值显示，
/// 低于 -24 dB（协议允许低至 -128 dB）时条为空，不做数值截断。
const PRE_GAIN_BAR_MIN_DB: f32 = -24.0;
const PRE_GAIN_BAR_MAX_DB: f32 = 0.0;

/// 前置增益（≤ 0 dB，越接近 0 dB 条越满）到固定宽度条。
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub fn pre_gain_bar(db: f32, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if !db.is_finite() {
        return "░".repeat(width);
    }
    let clamped = db.clamp(PRE_GAIN_BAR_MIN_DB, PRE_GAIN_BAR_MAX_DB);
    let fraction = (clamped - PRE_GAIN_BAR_MIN_DB) / (PRE_GAIN_BAR_MAX_DB - PRE_GAIN_BAR_MIN_DB);
    let filled = (fraction * width as f32).round().max(0.0) as usize;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

/// 全屏 `watch` 一帧所需的全部信息。
pub struct WatchScreen<'a> {
    pub snapshot: Option<&'a DeviceSnapshot>,
    pub sample: &'a WatchSample,
    pub meters: &'a MeterBank,
    pub raw_stats: &'a RawBankStats,
    pub clipping_count: u64,
    pub actual_frame_hz: Option<f32>,
    pub interval_ms: u64,
    pub width: usize,
    pub style: Style,
}

/// 固定 5 字符宽度的 dBFS 字段：符号 + 两位整数位 + 小数点 + 一位小数。
/// 不足两位整数用前导空格（如 `-22.1`、` -0.3`）；`raw=0`、低于 `-99.9` 或非有限值
/// 使用同宽 `-∞` 占位，确保数值变化时字段宽度不变。
#[must_use]
pub fn format_dbfs_fixed(db: Option<f32>) -> String {
    match db {
        Some(value) if value.is_finite() && value >= -99.95 => {
            format!("{:>5.1}", value.min(0.0))
        }
        _ => format!("{:>5}", "-∞"),
    }
}

fn styled_dbfs(db: Option<f32>, style: Style) -> String {
    let text = format_dbfs_fixed(db);
    match db {
        Some(value) if value.is_finite() && value >= -99.95 => {
            style.paint(zone_ansi(meter::zone_for_dbfs(value)), &text)
        }
        _ => style.label(&text),
    }
}

fn format_optional_raw(value: Option<u16>) -> String {
    value.map_or_else(|| format!("{:>5}", "—"), |raw| format!("{raw:>5}"))
}

/// `watch` 全屏画面（TTY 默认，固定约 20 Hz 重绘）；调用方负责清屏/备用屏幕切换。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_watch_screen(frame: &WatchScreen<'_>) -> String {
    let width = frame.width.clamp(40, 200);
    // 声音条尽可能吃满终端宽度；主音量/前置增益不参与拉宽。
    let bar_width = width;
    let telemetry = &frame.sample.telemetry;
    let style = frame.style;
    let mut lines = Vec::new();
    let refresh = frame
        .actual_frame_hz
        .map_or_else(|| "—".to_owned(), |hz| format!("{hz:.1}"));
    lines.push(style.title(&format!(
        "MOONDROP MM3A  ·  采样率：{}  ·  轮询间隔 {} ms  ·  刷新 {refresh:>4} Hz",
        format_sample_rate(telemetry.sample_rate_hz, None),
        frame.interval_ms
    )));
    let possible = possible_clipping(telemetry);
    let channels_label = possible_clipping_channels(telemetry).0;
    let clip_text = if possible {
        style.bad(&format!("可能存在削波：{channels_label}"))
    } else {
        format!("可能存在削波：{channels_label}")
    };
    lines.push(format!(
        "{clip_text}  ·  可能存在削波次数：{:>3}  ·  {}",
        frame.clipping_count,
        style.label("按 Ctrl-C 退出，按 C 重置峰值记录")
    ));
    lines.push(String::new());
    let (volume_bar, volume_text, muted_text, pre_gain_text) = match frame.snapshot {
        Some(snapshot) => {
            let bar = master_volume_bar(snapshot.master_volume, 16);
            let bar = if style.color { style.info(&bar) } else { bar };
            let muted = if snapshot.muted {
                style.bad("是")
            } else {
                style.good("否")
            };
            let pre_gain = format!("{:>6.2} dB", snapshot.pre_gain_db);
            let pre_gain = if style.color {
                style.info(&pre_gain)
            } else {
                pre_gain
            };
            (
                bar,
                format!("{:>2}/16", snapshot.master_volume),
                muted,
                pre_gain,
            )
        }
        None => (
            "░".repeat(16),
            "—".to_owned(),
            "—".to_owned(),
            "—".to_owned(),
        ),
    };
    lines.push(format!(
        "主音量  {volume_bar}  {volume_text}  ·  静音：{muted_text}  ·  前置增益  {pre_gain_text}"
    ));
    lines.push(String::new());
    // 原始区：三路原始数值与满宽原始条放在一起。
    let raw_channels = [
        ("左声道", &frame.meters.left, &frame.raw_stats.left),
        ("右声道", &frame.meters.right, &frame.raw_stats.right),
        ("综合  ", &frame.meters.average, &frame.raw_stats.average),
    ];
    for (label, channel, raw_view) in raw_channels {
        let raw = channel.raw();
        let raw_value = channel.instantaneous_dbfs().map_or_else(
            || style.label(&format!("{raw:>5}")),
            |db| style.paint(zone_ansi(meter::zone_for_dbfs(db)), &format!("{raw:>5}")),
        );
        lines.push(format!(
            "{label}  原始  {raw_value} / 65535  ·  1s低1% {}  ·  1s高1% {}  ·  会话峰 {}",
            format_optional_raw(raw_view.low_1pct),
            format_optional_raw(raw_view.high_1pct),
            format_optional_raw(raw_view.session_peak)
        ));
        lines.push(raw_vu_bar(raw, bar_width, style));
    }
    lines.push(String::new());
    // 处理区：三路电平/平均数值与满宽 dBFS 条放在一起，不再与原始区交替。
    let processed_channels = [
        ("左声道", &frame.meters.left, "电平"),
        ("右声道", &frame.meters.right, "电平"),
        ("综合  ", &frame.meters.average, "平均"),
    ];
    for (label, channel, processed_label) in processed_channels {
        let instant = styled_dbfs(channel.instantaneous_dbfs(), style);
        let smooth = styled_dbfs(channel.smooth_display_dbfs(), style);
        let hold = styled_dbfs(channel.hold_dbfs(), style);
        let peak = styled_dbfs(channel.session_peak_dbfs(), style);
        lines.push(format!(
            "{label}  {processed_label}  {instant} dBFS  平滑 {smooth}  峰值保持 {hold}  会话峰 {peak}"
        ));
        lines.push(dbfs_meter_bar(
            channel.smooth_db(),
            channel.hold_dbfs(),
            bar_width,
            style,
        ));
    }
    lines.join("\n")
}

/// 全屏行级差分绘制器。
///
/// 首帧只清屏一次并写入所有行；后续帧只输出发生变化的行（绝对 CUP + EL(2K) + 内容），
/// 并清除行数减少后遗留的旧行。输出不含换行符，因此行尾不会触发终端滚屏；
/// 内容完全未变时返回空字符串，调用方应跳过写入。
#[derive(Debug)]
pub struct FrameDiff {
    previous: Vec<String>,
    first: bool,
}

impl Default for FrameDiff {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameDiff {
    #[must_use]
    pub fn new() -> Self {
        Self {
            previous: Vec::new(),
            first: true,
        }
    }

    /// 计算下一帧需要写出的终端字节（UTF-8 字符串）；内容相同则返回空串。
    #[must_use]
    pub fn next_frame(&mut self, frame: &str) -> String {
        let lines: Vec<&str> = if frame.is_empty() {
            vec![""]
        } else {
            frame.split('\n').collect()
        };
        let mut out = String::new();
        if self.first {
            // 仅进入全屏后的首帧清屏一次；后续帧绝不再输出 2J。
            out.push_str("\x1b[2J");
            self.first = false;
            for (index, line) in lines.iter().enumerate() {
                let _ = write!(out, "\x1b[{};1H\x1b[2K{line}", index + 1);
            }
        } else {
            for (index, line) in lines.iter().enumerate() {
                if self.previous.get(index).is_none_or(|old| old != line) {
                    let _ = write!(out, "\x1b[{};1H\x1b[2K{line}", index + 1);
                }
            }
            if lines.len() < self.previous.len() {
                for index in lines.len()..self.previous.len() {
                    let _ = write!(out, "\x1b[{};1H\x1b[2K", index + 1);
                }
            }
        }
        self.previous = lines.iter().map(|line| (*line).to_owned()).collect();
        out
    }
}

/// `info` 的中文输出；`target` 为唯一选定设备时显示摘要，否则列出全部候选。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn render_info(
    devices: &[DeviceInfo],
    target: Option<&DeviceInfo>,
    firmware_version: Option<&str>,
    style: Style,
    verbose: bool,
) -> String {
    let mut lines = Vec::new();
    if let Some(selected) = target {
        let serial = selected.serial_number.as_deref().unwrap_or("未知");
        lines.push(style.title(&format!(
            "设备：{}",
            selected.product.as_deref().unwrap_or("MOONDROP MM3A")
        )));
        lines.push(format!("  序列号：{serial}"));
        lines.push(format!("  路径：{}", selected.path));
        let has_vendor = devices.iter().any(|device| {
            device.path == selected.path && device.is_mm3a() && device.is_vendor_collection()
        });
        if has_vendor {
            lines.push(format!(
                "  厂商 HID 接口：{}",
                style.good("可用（usage page 0x008C）")
            ));
        } else {
            lines.push(format!(
                "  厂商 HID 接口：{}",
                style.bad("不可用（未找到 usage page 0x008C）")
            ));
        }
        lines.push(format!(
            "  固件版本：{}",
            firmware_version.unwrap_or("未查询")
        ));
        let interfaces = devices
            .iter()
            .filter(|device| device.path == selected.path)
            .count();
        if interfaces > 1 && !verbose {
            lines.push(format!(
                "  （该设备共 {interfaces} 个 HID 接口；使用 --verbose 查看全部）"
            ));
        }
    } else {
        let mut paths: Vec<&str> = Vec::new();
        for device in devices {
            if !paths.contains(&device.path.as_str()) {
                paths.push(device.path.as_str());
            }
        }
        lines.push(style.title(&format!(
            "找到 {} 个 MM3A 设备路径（{} 个 HID 接口）：",
            paths.len(),
            devices.len()
        )));
        for (index, path) in paths.iter().enumerate() {
            let first = devices
                .iter()
                .find(|device| device.path == *path)
                .expect("path came from devices");
            let vendor = devices.iter().any(|device| {
                device.path == *path && device.is_mm3a() && device.is_vendor_collection()
            });
            lines.push(format!(
                "  {}) {}  ·  序列号 {}  ·  厂商接口 {}",
                index + 1,
                first.product.as_deref().unwrap_or("MOONDROP MM3A"),
                first.serial_number.as_deref().unwrap_or("未知"),
                if vendor { "可用" } else { "不可用" }
            ));
            lines.push(format!("     路径：{path}"));
        }
        lines.push(
            "  固件版本：未查询（存在多个候选设备；请用 --device <路径> 指定后重试）".to_owned(),
        );
    }
    if verbose {
        lines.push(String::new());
        lines.push(style.accent("全部 HID 接口（--verbose）"));
        for device in devices {
            lines.push(format!(
                "  路径 {}：VID 0x{:04X} / PID 0x{:04X}  ·  接口 {}  ·  usage page 0x{:04X} / usage 0x{:04X}  ·  厂商集合 {}",
                device.path,
                device.vendor_id,
                device.product_id,
                device.interface_number,
                device.usage_page,
                device.usage,
                if device.is_mm3a() && device.is_vendor_collection() {
                    "是"
                } else {
                    "否"
                }
            ));
            lines.push(format!(
                "    序列号 {}  ·  厂商 {}  ·  产品 {}  ·  release 0x{:04X}",
                device.serial_number.as_deref().unwrap_or("未知"),
                device.manufacturer.as_deref().unwrap_or("未知"),
                device.product.as_deref().unwrap_or("未知"),
                device.release_number
            ));
        }
        lines.push(
            "  扩展能力字段：未探测、未验证（CLI 不根据版本字符串或枚举信息猜测固件功能支持）"
                .to_owned(),
        );
    }
    lines.join("\n")
}

#[must_use]
pub fn render_brightness_get(
    brightness: u8,
    mode: LedMode,
    rgb: [u8; 3],
    style: Style,
    verbose: bool,
) -> String {
    let mut text = format!(
        "当前亮度：{brightness}/255  ·  模式：{}",
        led_mode_label(mode)
    );
    if verbose {
        let _ = write!(text, "  ·  RGB：{}, {}, {}", rgb[0], rgb[1], rgb[2]);
    }
    let _ = style;
    text
}

#[must_use]
pub fn render_brightness_set(
    brightness: u8,
    persist: bool,
    mode: LedMode,
    rgb: [u8; 3],
    style: Style,
    verbose: bool,
) -> String {
    let scope = if persist {
        style.good("已写入 Flash（持久化，重启后保留）")
    } else {
        "仅本次生效（未写入 Flash）".to_owned()
    };
    let mut text = format!(
        "已将亮度设为 {brightness}/255\n生效范围：{scope}\n回读确认：{brightness}/255  ·  模式：{}",
        led_mode_label(mode)
    );
    if verbose {
        let _ = write!(text, "  ·  RGB：{}, {}, {}", rgb[0], rgb[1], rgb[2]);
    }
    text
}
