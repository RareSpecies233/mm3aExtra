//! 仅用于单元测试的离线 HID mock（不暴露为生产 CLI 开关或环境变量）。

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use mm3a_protocol::constants::{HID_REPORT_LEN, USB_PID, USB_VID};

use crate::error::CliError;
use crate::transport::{DeviceBackend, DeviceInfo, HidTransport, TransportError};

#[derive(Debug, Default)]
struct MockState {
    sent: Vec<[u8; HID_REPORT_LEN]>,
    reads: VecDeque<Result<[u8; HID_REPORT_LEN], TransportError>>,
    write_results: VecDeque<Result<(), TransportError>>,
    read_calls: usize,
    write_calls: usize,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct MockTransport {
    state: Rc<RefCell<MockState>>,
}

impl MockTransport {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn queue_frame(&self, frame: [u8; HID_REPORT_LEN]) {
        self.state.borrow_mut().reads.push_back(Ok(frame));
    }

    pub(crate) fn queue_write_error(&self, error: TransportError) {
        self.state.borrow_mut().write_results.push_back(Err(error));
    }

    pub(crate) fn sent(&self) -> Vec<[u8; HID_REPORT_LEN]> {
        self.state.borrow().sent.clone()
    }

    pub(crate) fn remaining_reads(&self) -> usize {
        self.state.borrow().reads.len()
    }

    pub(crate) fn read_calls(&self) -> usize {
        self.state.borrow().read_calls
    }

    pub(crate) fn write_calls(&self) -> usize {
        self.state.borrow().write_calls
    }
}

impl HidTransport for MockTransport {
    fn write_frame(&mut self, frame: &[u8; HID_REPORT_LEN]) -> Result<(), TransportError> {
        let mut state = self.state.borrow_mut();
        state.write_calls += 1;
        state.sent.push(*frame);
        state.write_results.pop_front().unwrap_or(Ok(()))
    }

    fn read_frame(&mut self, timeout_ms: u64) -> Result<[u8; HID_REPORT_LEN], TransportError> {
        let mut state = self.state.borrow_mut();
        state.read_calls += 1;
        match state.reads.pop_front() {
            Some(result) => result,
            None => Err(TransportError::Timeout { timeout_ms }),
        }
    }
}

#[derive(Debug)]
pub(crate) struct MockBackend {
    pub(crate) devices: Vec<DeviceInfo>,
    pub(crate) list_error: Option<CliError>,
    pub(crate) open_error: Option<CliError>,
    pub(crate) transport: MockTransport,
    pub(crate) open_calls: usize,
    pub(crate) last_opened: Option<String>,
}

impl MockBackend {
    pub(crate) fn new(devices: Vec<DeviceInfo>, transport: MockTransport) -> Self {
        Self {
            devices,
            list_error: None,
            open_error: None,
            transport,
            open_calls: 0,
            last_opened: None,
        }
    }

    pub(crate) fn single_vendor(transport: MockTransport) -> Self {
        Self::new(vec![vendor_device()], transport)
    }
}

impl DeviceBackend for MockBackend {
    fn list_devices(&mut self) -> Result<Vec<DeviceInfo>, CliError> {
        if let Some(error) = &self.list_error {
            return Err(error.clone());
        }
        Ok(self.devices.clone())
    }

    fn open(&mut self, device: &DeviceInfo) -> Result<Box<dyn HidTransport>, CliError> {
        self.open_calls += 1;
        self.last_opened = Some(device.path.clone());
        if let Some(error) = &self.open_error {
            return Err(error.clone());
        }
        Ok(Box::new(self.transport.clone()))
    }
}

pub(crate) fn vendor_device() -> DeviceInfo {
    vendor_device_at("mock://mm3a/vendor")
}

pub(crate) fn vendor_device_at(path: &str) -> DeviceInfo {
    DeviceInfo {
        path: path.to_owned(),
        vendor_id: USB_VID,
        product_id: USB_PID,
        serial_number: Some("MOCK-SN-001".to_owned()),
        manufacturer: Some("MOONDROP".to_owned()),
        product: Some("MM3A".to_owned()),
        interface_number: 2,
        usage_page: 0x008C,
        usage: 0x0001,
        release_number: 0x0100,
    }
}

pub(crate) fn consumer_device() -> DeviceInfo {
    DeviceInfo {
        path: "mock://mm3a/consumer".to_owned(),
        vendor_id: USB_VID,
        product_id: USB_PID,
        serial_number: Some("MOCK-SN-001".to_owned()),
        manufacturer: Some("MOONDROP".to_owned()),
        product: Some("MM3A".to_owned()),
        interface_number: 2,
        usage_page: 0x000C,
        usage: 0x0080,
        release_number: 0x0100,
    }
}
