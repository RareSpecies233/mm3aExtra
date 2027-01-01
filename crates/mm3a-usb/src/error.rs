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
