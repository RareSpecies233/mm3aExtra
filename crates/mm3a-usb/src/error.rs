//! CLI 错误模型与稳定退出码映射。

use thiserror::Error;

pub const EXIT_USAGE: i32 = 1;
pub const EXIT_DEVICE_UNAVAILABLE: i32 = 2;
pub const EXIT_TIMEOUT_OR_TRANSPORT: i32 = 3;
pub const EXIT_PROTOCOL: i32 = 4;
pub const EXIT_UNSUPPORTED: i32 = 5;
pub const EXIT_SECURITY_REFUSED: i32 = 6;

/// 稳定错误类别；`code()` 是 JSON 中的机器可读错误码，`exit_code()` 是进程退出码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Usage,
    NotFound,
    DeviceAmbiguous,
    Timeout,
    Transport,
    Protocol,
    Unsupported,
    SecurityRefused,
}

impl ErrorKind {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::NotFound => "not_found",
            Self::DeviceAmbiguous => "device_ambiguous",
            Self::Timeout => "timeout",
            Self::Transport => "transport",
            Self::Protocol => "protocol",
            Self::Unsupported => "unsupported",
            Self::SecurityRefused => "security_refused",
        }
    }

    #[must_use]
    pub const fn exit_code(self) -> i32 {
        match self {
            Self::Usage => EXIT_USAGE,
            Self::NotFound | Self::DeviceAmbiguous => EXIT_DEVICE_UNAVAILABLE,
            Self::Timeout | Self::Transport => EXIT_TIMEOUT_OR_TRANSPORT,
            Self::Protocol => EXIT_PROTOCOL,
            Self::Unsupported => EXIT_UNSUPPORTED,
            Self::SecurityRefused => EXIT_SECURITY_REFUSED,
        }
    }

    /// 非 JSON 人类错误输出的下一步提示；不改变错误码或 JSON 输出。
    #[must_use]
    pub const fn hint(self) -> &'static str {
        match self {
            Self::Usage => "运行 mm3a-usb help 查看全部命令、参数与示例。",
            Self::NotFound => {
                "请确认设备已通过 USB 连接并处于 USB 输入模式，且未被官方 App 或其它工具占用；然后重试。"
            }
            Self::DeviceAmbiguous => {
                "请用 --device <路径> 指定目标设备；可先运行 mm3a-usb info 查看设备路径。"
            }
            Self::Timeout => {
                "设备未在超时时间内响应。可尝试增大 --timeout-ms，并确认设备运行 v2-mini 或兼容固件（0x26 为扩展命令）。"
            }
            Self::Transport => "USB 传输中断；请检查 USB 线缆与接口后重试。",
            Self::Protocol => {
                "设备返回了非预期数据；可加 --verbose 查看收发详情，并确认固件与连接稳定。"
            }
            Self::Unsupported => "当前固件不支持所请求功能；请确认已刷入 v2-mini 或兼容固件。",
            Self::SecurityRefused => {
                "已拒绝不安全的设备访问；请确认目标确为 MOONDROP MM3A（VID 0x35D8 / PID 0x012E）。"
            }
        }
    }
}

/// 统一 CLI 错误：类别决定稳定退出码，`message` 只用于人类诊断与 JSON `error.message`。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct CliError {
    kind: ErrorKind,
    message: String,
}

impl CliError {
    #[must_use]
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Usage, message)
    }

    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, message)
    }

    #[must_use]
    pub fn device_ambiguous(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::DeviceAmbiguous, message)
    }

    #[must_use]
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Timeout, message)
    }

    #[must_use]
    pub fn transport(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Transport, message)
    }

    #[must_use]
    pub fn protocol(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Protocol, message)
    }

    #[must_use]
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unsupported, message)
    }

    #[must_use]
    pub fn security_refused(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::SecurityRefused, message)
    }

    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        self.kind
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.kind.code()
    }

    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        self.kind.exit_code()
    }
}
