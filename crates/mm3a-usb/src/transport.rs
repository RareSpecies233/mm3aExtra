//! 可注入的 HID 传输抽象与真实 `hidapi` 适配层。
//!
//! 真实适配层只使用 `hidapi::HidApi` / `HidDevice::write` / `HidDevice::read_timeout`，
//! 所有命令逻辑依赖 [`HidTransport`] 与 [`DeviceBackend`] trait，单元测试完全离线。

use std::ffi::CString;
use std::fmt;

use hidapi::{HidApi, HidDevice};
use mm3a_protocol::constants::{HID_REPORT_ID, HID_REPORT_LEN, HID_USAGE_PAGE, USB_PID, USB_VID};
use thiserror::Error;

use crate::error::CliError;

const HID_MAX_REPORT_DESCRIPTOR_LEN: usize = 4_096;
const HID_LONG_ITEM_PREFIX: u8 = 0xFE;
const HID_ITEM_TYPE_GLOBAL: u8 = 0x01;
const HID_GLOBAL_TAG_REPORT_ID: u8 = 0x08;

/// `hidapi` 枚举到的、匹配目标 VID/PID 的 HID 接口摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial_number: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub interface_number: i32,
    pub usage_page: u16,
    pub usage: u16,
    pub release_number: u16,
}

impl DeviceInfo {
    #[must_use]
    pub const fn is_mm3a(&self) -> bool {
        self.vendor_id == USB_VID && self.product_id == USB_PID
    }

    /// MM3A 的 `0x4B` 控制报告位于 usage page `0x008C` 的厂商自定义 collection。
    /// 与上游参考实现一致，同时容许 `usage_page == 0`（部分平台不暴露 usage page）。
    #[must_use]
    pub const fn is_vendor_collection(&self) -> bool {
        self.usage_page == HID_USAGE_PAGE || self.usage_page == 0
    }
}

/// 传输层错误；`into_cli()` 决定稳定退出码。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TransportError {
    #[error("等待设备响应超时（{timeout_ms} ms）")]
    Timeout { timeout_ms: u64 },

    #[error("传输 I/O 错误：{message}")]
    Io { message: String },

    #[error("传输帧协议错误：{message}")]
    Protocol { message: String },

    #[error("设备身份/安全校验失败：{message}")]
    Identity { message: String },
}

impl TransportError {
    #[must_use]
    pub fn into_cli(self) -> CliError {
        match self {
            Self::Timeout { timeout_ms } => {
                CliError::timeout(format!("等待设备响应超时（{timeout_ms} ms）"))
            }
            Self::Io { message } => CliError::transport(message),
            Self::Protocol { message } => CliError::protocol(message),
            Self::Identity { message } => CliError::security_refused(message),
        }
    }
}

/// 面向 64 字节 `HID 0x4B` 帧的阻塞传输 trait（所有编解码/命令逻辑只依赖它）。
pub trait HidTransport {
    /// 写入完整 64 字节帧（`frame[0] = report id 0x4B`）。
    fn write_frame(&mut self, frame: &[u8; HID_REPORT_LEN]) -> Result<(), TransportError>;

    /// 在 `timeout_ms` 内读取一帧规范化后的 64 字节帧；超时返回 `Timeout`。
    fn read_frame(&mut self, timeout_ms: u64) -> Result<[u8; HID_REPORT_LEN], TransportError>;
}

/// 设备枚举、选择与打开的后端抽象（真实实现见 [`RealHidBackend`]）。
pub trait DeviceBackend {
    fn list_devices(&mut self) -> Result<Vec<DeviceInfo>, CliError>;

    fn open(&mut self, device: &DeviceInfo) -> Result<Box<dyn HidTransport>, CliError>;
}

/// 打开真实 `hidapi` 设备前再次强校验：仅目标 VID/PID 且属于厂商 vendor collection。
fn validate_open_target(device: &DeviceInfo) -> Result<(), CliError> {
    if !device.is_mm3a() {
        return Err(CliError::security_refused(format!(
            "设备 `{}` 的 VID/PID 为 0x{:04X}/0x{:04X}，不是 MM3A 的 0x{USB_VID:04X}/0x{USB_PID:04X}，拒绝打开",
            device.path, device.vendor_id, device.product_id
        )));
    }
    if !device.is_vendor_collection() {
        return Err(CliError::security_refused(format!(
            "路径 `{}` 的 HID usage_page=0x{:04X} 不是 MM3A vendor collection（0x{HID_USAGE_PAGE:04X} 或 0），拒绝打开",
            device.path, device.usage_page
        )));
    }
    Ok(())
}

/// 从枚举结果中选择目标设备：
/// - 显式 `--device <path>`：路径必须在 VID/PID 匹配列表内且必须是 vendor collection；
/// - 否则要求唯一 vendor collection，否则报告未找到或多设备歧义（退出码 2）。
pub fn select_device(
    devices: &[DeviceInfo],
    requested: Option<&str>,
) -> Result<DeviceInfo, CliError> {
    if let Some(path) = requested {
        let Some(device) = devices.iter().find(|device| device.path == path) else {
            return Err(CliError::not_found(format!(
                "未找到路径为 `{path}` 的 MM3A HID 设备（VID 0x{USB_VID:04X} / PID 0x{USB_PID:04X}）"
            )));
        };
        validate_open_target(device)?;
        return Ok(device.clone());
    }

    let candidates: Vec<&DeviceInfo> = devices
        .iter()
        .filter(|device| device.is_mm3a() && device.is_vendor_collection())
        .collect();
    match candidates.as_slice() {
        [] => Err(CliError::not_found(format!(
            "未找到 MM3A vendor HID 设备（VID 0x{USB_VID:04X} / PID 0x{USB_PID:04X}，usage_page 0x{HID_USAGE_PAGE:04X}）；请确认设备已连接且未被其他进程独占"
        ))),
        [only] => Ok((*only).clone()),
        many => {
            let paths = many
                .iter()
                .map(|device| device.path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(CliError::device_ambiguous(format!(
                "发现 {} 个可用的 MM3A vendor HID 接口，请使用 --device <path> 指定：{paths}",
                many.len()
            )))
        }
    }
}

/// 将 `hidapi` `read_timeout` 返回的字节规范化为含 report ID 的 64 字节帧。
///
/// hidapi 2.6.7 的 Rust 文档写明“编号报告的输入报告首字节是 Report ID”，但各平台/后端
/// 对 report ID 是否实际包含在返回缓冲区中存在差异：
/// - macOS `etc/hidapi/mac/hid.c` 的 `hid_report_callback` 把 `IOHIDDevice` 回调收到的
///   `report` 原样入队，上游 `mm3a-transport/src/native_hid.rs` 也直接按 64 字节含 ID 处理；
///   本仓库无法在无实机条件下确认所有 macOS 版本的行为；
/// - 因此这里保守地同时接受两种精确形态：
///   1. `len == 64` 且首字节为 `0x4B`：原样作为完整帧；
///   2. `len == 63` 且首字节不是 `0x4B`：视为 hidapi 剥离了 report ID 的报告载荷，确定性补回
///      首字节 `0x4B`，随后仍由 `mm3a-protocol` 严格校验 `(report_id, op, cmd, len)` 与载荷。
/// - 其余长度、64 字节但首字节非 `0x4B`、或 63 字节却以 `0x4B` 开头（疑似截断/歧义）一律
///   返回明确 `Protocol` 错误；绝不越界读取、不补零、不猜测内容。
pub fn normalize_read_frame(buf: &[u8]) -> Result<[u8; HID_REPORT_LEN], TransportError> {
    if buf.is_empty() {
        return Err(TransportError::Protocol {
            message: "hidapi 返回空回包（0 字节）".to_owned(),
        });
    }
    if buf.len() == HID_REPORT_LEN {
        let mut frame = [0_u8; HID_REPORT_LEN];
        frame.copy_from_slice(buf);
        if frame[0] == HID_REPORT_ID {
            return Ok(frame);
        }
        return Err(TransportError::Protocol {
            message: format!(
                "64 字节回包首字节不是 report id 0x{HID_REPORT_ID:02X}（实际 0x{:02X}），拒绝改写",
                frame[0]
            ),
        });
    }
    if buf.len() == HID_REPORT_LEN - 1 {
        if buf.first() == Some(&HID_REPORT_ID) {
            return Err(TransportError::Protocol {
                message: format!(
                    "63 字节回包以 report id 0x{HID_REPORT_ID:02X} 开头，疑似被截断的帧，拒绝补零",
                ),
            });
        }
        let mut frame = [0_u8; HID_REPORT_LEN];
        frame[0] = HID_REPORT_ID;
        frame[1..].copy_from_slice(buf);
        return Ok(frame);
    }
    Err(TransportError::Protocol {
        message: format!(
            "hidapi 返回 {} 字节，期望 {HID_REPORT_LEN}（含 report id）或 {}（不含 report id）；拒绝猜测",
            buf.len(),
            HID_REPORT_LEN - 1,
        ),
    })
}

/// 基于 `hidapi::HidDevice` 的真实传输实现。
#[derive(Debug)]
pub struct RealHidTransport {
    device: HidDevice,
}

impl RealHidTransport {
    #[must_use]
    pub fn new(device: HidDevice) -> Self {
        Self { device }
    }
}

impl HidTransport for RealHidTransport {
    fn write_frame(&mut self, frame: &[u8; HID_REPORT_LEN]) -> Result<(), TransportError> {
        // hidapi 2.6.7 `HidDevice::write` 文档与 mac/hid.c `set_report` 要求 data[0] 为
        // Report ID 并传完整报告（含 report ID）；上游 native_hid.rs 同样调用 `write(&frame)`
        // 发送 64 字节帧。绝不改用 feature report / EP0 SET_REPORT（设备会 STALL）。
        let written = self.device.write(frame).map_err(|err| TransportError::Io {
            message: format!("HID 写入失败：{err}"),
        })?;
        if written != frame.len() {
            return Err(TransportError::Io {
                message: format!(
                    "HID 写入不完整：期望 {} 字节，实际写入 {written} 字节",
                    frame.len()
                ),
            });
        }
        Ok(())
    }

    fn read_frame(&mut self, timeout_ms: u64) -> Result<[u8; HID_REPORT_LEN], TransportError> {
        let timeout = i32::try_from(timeout_ms).unwrap_or(i32::MAX);
        let mut buf = [0_u8; HID_REPORT_LEN];
        let read =
            self.device
                .read_timeout(&mut buf, timeout)
                .map_err(|err| TransportError::Io {
                    message: format!("HID 读取失败：{err}"),
                })?;
        if read == 0 {
            return Err(TransportError::Timeout { timeout_ms });
        }
        let Some(received) = buf.get(..read) else {
            return Err(TransportError::Protocol {
                message: format!("hidapi 返回长度 {read} 超过接收缓冲区 {} 字节", buf.len()),
            });
        };
        normalize_read_frame(received)
    }
}

/// 真实 `hidapi` 后端：枚举 VID/PID 匹配的 HID 接口，打开前校验 vendor collection，
/// 打开后校验报告描述符确实声明了 Report ID `0x4B`（fail-closed 身份校验）。
#[derive(Default)]
pub struct RealHidBackend {
    api: Option<HidApi>,
}

impl RealHidBackend {
    #[must_use]
    pub fn new() -> Self {
        Self { api: None }
    }
}

impl fmt::Display for DeviceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (VID 0x{:04X}, PID 0x{:04X}, interface {}, usage_page 0x{:04X})",
            self.path, self.vendor_id, self.product_id, self.interface_number, self.usage_page
        )
    }
}

impl DeviceBackend for RealHidBackend {
    fn list_devices(&mut self) -> Result<Vec<DeviceInfo>, CliError> {
        let api = HidApi::new()
            .map_err(|err| CliError::not_found(format!("hidapi 枚举初始化失败：{err}")))?;
        let mut devices = Vec::new();
        for info in api.device_list() {
            if info.vendor_id() != USB_VID || info.product_id() != USB_PID {
                continue;
            }
            devices.push(DeviceInfo {
                path: info.path().to_string_lossy().into_owned(),
                vendor_id: info.vendor_id(),
                product_id: info.product_id(),
                serial_number: info.serial_number().map(str::to_owned),
                manufacturer: info.manufacturer_string().map(str::to_owned),
                product: info.product_string().map(str::to_owned),
                interface_number: info.interface_number(),
                usage_page: info.usage_page(),
                usage: info.usage(),
                release_number: info.release_number(),
            });
        }
        self.api = Some(api);
        Ok(devices)
    }

    fn open(&mut self, device: &DeviceInfo) -> Result<Box<dyn HidTransport>, CliError> {
        validate_open_target(device)?;
        let Some(api) = self.api.as_ref() else {
            return Err(CliError::not_found(
                "内部错误：设备枚举尚未初始化".to_owned(),
            ));
        };
        let c_path = CString::new(device.path.as_str()).map_err(|_| {
            CliError::usage(format!(
                "无效的 HID 设备路径（包含 NUL 字节）：{}",
                device.path
            ))
        })?;
        let hid_device = api.open_path(&c_path).map_err(|err| {
            CliError::not_found(format!(
                "无法打开 HID 设备 `{}`（未找到、被其他进程占用或权限不足）：{err}",
                device.path
            ))
        })?;

        let mut desc_buf = [0_u8; HID_MAX_REPORT_DESCRIPTOR_LEN];
        let desc_len = hid_device
            .get_report_descriptor(&mut desc_buf)
            .map_err(|err| {
                CliError::security_refused(format!(
                    "无法读取 HID 报告描述符以校验设备身份（`{}`）：{err}",
                    device.path
                ))
            })?;
        if desc_len == 0 || desc_len > desc_buf.len() {
            return Err(CliError::security_refused(format!(
                "HID 报告描述符长度异常：{desc_len} 字节；身份校验失败"
            )));
        }
        if !report_descriptor_has_report_4b(&desc_buf[..desc_len]) {
            return Err(CliError::security_refused(format!(
                "HID 报告描述符未声明 Report ID 0x{HID_REPORT_ID:02X}；身份校验失败，拒绝通信"
            )));
        }
        Ok(Box::new(RealHidTransport::new(hid_device)))
    }
}

/// 按 USB HID 1.11 报告描述符 Short/Long Item 精确解析是否声明了 Report ID `0x4B`。
///
/// 逻辑沿用只读参考 `reference/mm3a-studio/crates/mm3a-transport/src/native_hid.rs`
/// （HEAD `746bfde`）中的 `report_descriptor_has_report_4b`（MIT）；不把其他 Item 载荷中
/// 巧合出现的 `[0x85, 0x4B]` 误判为匹配，截断/格式损坏时 fail-closed 返回 `false`。
#[must_use]
pub fn report_descriptor_has_report_4b(desc: &[u8]) -> bool {
    if desc.is_empty() {
        return false;
    }
    let mut found = false;
    let mut index = 0_usize;
    while index < desc.len() {
        let prefix = desc[index];
        if prefix == HID_LONG_ITEM_PREFIX {
            if index + 3 > desc.len() {
                return false;
            }
            let data_size = usize::from(desc[index + 1]);
            let Some(next) = index.checked_add(3).and_then(|v| v.checked_add(data_size)) else {
                return false;
            };
            if next > desc.len() {
                return false;
            }
            index = next;
            continue;
        }
        let size_code = prefix & 0x03;
        let data_size = match size_code {
            0 => 0_usize,
            1 => 1_usize,
            2 => 2_usize,
            _ => 4_usize,
        };
        let item_type = (prefix >> 2) & 0x03;
        let item_tag = (prefix >> 4) & 0x0F;
        let Some(data_end) = index.checked_add(1).and_then(|v| v.checked_add(data_size)) else {
            return false;
        };
        if data_end > desc.len() {
            return false;
        }
        if item_type == HID_ITEM_TYPE_GLOBAL
            && item_tag == HID_GLOBAL_TAG_REPORT_ID
            && data_size > 0
        {
            let mut report_id = 0_u32;
            for (shift, &byte) in desc[index + 1..data_end].iter().enumerate() {
                report_id |= u32::from(byte) << (shift * 8);
            }
            if report_id == u32::from(HID_REPORT_ID) {
                found = true;
            }
        }
        index = data_end;
    }
    found
}
