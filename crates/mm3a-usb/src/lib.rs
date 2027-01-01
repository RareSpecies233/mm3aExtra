//! `mm3a-usb` 库：白名单 HID 帧、传输抽象、命令逻辑与只读探针。
//!
//! 所有命令逻辑通过 [`transport::HidTransport`] / [`transport::DeviceBackend`] 注入，
//! 单元测试完全使用 mock，不访问真实 HID 设备。

pub mod allowlist;
pub mod cli;
pub mod codec;
pub mod commands;
pub mod error;
pub mod human;
pub mod meter;
pub mod output;
pub mod probe;
pub mod telemetry;
pub mod transport;
pub mod util;

#[cfg(test)]
mod mock;
#[cfg(test)]
mod tests;
