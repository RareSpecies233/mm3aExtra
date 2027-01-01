//! `mm3a-fw` 统一错误模型与稳定退出码。

use std::fmt;

use serde_json::Value;

/// 工具规格 `docs/FIRMWARE_TOOL_SPEC.md` §4 定义的退出码类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// 1：参数或用法错误。
    Usage,
    /// 2：输入缺失或参数无效。
    Input,
    /// 3：网络/下载失败。
    Network,
    /// 4：镜像完整性或格式校验失败。
    Integrity,
    /// 5：构建或验证失败。
    BuildVerify,
    /// 6：设备发现/身份校验失败。
    Device,
    /// 7：BLE 传输或刷写失败。
    Transport,
    /// 8：用户未确认/拒绝执行。
    Unconfirmed,
    /// 9：预检失败，未开始刷写。
    Precheck,
}

impl ErrorKind {
    pub const fn exit_code(self) -> i32 {
        match self {
            Self::Usage => 1,
            Self::Input => 2,
            Self::Network => 3,
            Self::Integrity => 4,
            Self::BuildVerify => 5,
            Self::Device => 6,
            Self::Transport => 7,
            Self::Unconfirmed => 8,
            Self::Precheck => 9,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Input => "input",
            Self::Network => "network",
            Self::Integrity => "integrity",
            Self::BuildVerify => "build_verify",
            Self::Device => "device_identity",
            Self::Transport => "ble_transport",
            Self::Unconfirmed => "user_unconfirmed",
            Self::Precheck => "precheck_failed",
        }
    }
}

/// 携带稳定类别、可读消息与可选结构化细节的错误。
#[derive(Debug, Clone)]
pub struct FwError {
    pub kind: ErrorKind,
    pub message: String,
    pub details: Option<Value>,
}

impl FwError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            details: None,
        }
    }

    #[must_use]
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Usage, message)
    }

    pub fn input(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Input, message)
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Network, message)
    }

    pub fn integrity(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Integrity, message)
    }

    pub fn build_verify(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::BuildVerify, message)
    }

    /// 输出给脚本消费者的失败对象（`ok=false`）。
    pub fn to_json(&self, command: &str) -> Value {
        let mut error = serde_json::Map::new();
        error.insert(
            "code".to_owned(),
            Value::String(self.kind.code().to_owned()),
        );
        error.insert("exit_code".to_owned(), Value::from(self.kind.exit_code()));
        error.insert("message".to_owned(), Value::String(self.message.clone()));
        if let Some(details) = &self.details {
            error.insert("details".to_owned(), details.clone());
        }
        serde_json::json!({
            "schema_version": 1,
            "ok": false,
            "command": command,
            "error": Value::Object(error),
        })
    }
}

impl fmt::Display for FwError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for FwError {}
