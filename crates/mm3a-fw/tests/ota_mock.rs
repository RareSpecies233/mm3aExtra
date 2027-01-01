//! `mm3a-fw flash` 的 BLE FF15 OTA 驱动 mock 测试（不接触任何真实设备）。

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use mm3a_fot::{FOT_BLOCKS, build_start_reply};
use mm3a_fw::error::{ErrorKind, FwError};
use mm3a_fw::flash::{OtaChannel, SessionOptions, drive_ota_session};

fn official_firmware() -> Option<Vec<u8>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .parent()?
        .join("firmware-cache/MM3A-1.2.5.fot");
    match fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(_) => {
            if std::env::var("MM3A_REQUIRE_FIRMWARE").as_deref() == Ok("1") {
                panic!("MM3A_REQUIRE_FIRMWARE=1 但缺少官方缓存 {}", path.display());
            }
            eprintln!("SKIP: 缺少官方缓存 {}", path.display());
            None
        }
    }
}

struct MockChannel {
    mtu: usize,
    connected: bool,
    queue: VecDeque<Vec<u8>>,
    events: Rc<RefCell<Vec<String>>>,
    writes: Vec<Vec<u8>>,
    reads: Vec<u64>,
    blocks_started: usize,
    version_reply: Vec<u8>,
    start_reply: Vec<u8>,
    block_ack_override: Option<(usize, Vec<u8>)>,
    timeout_block: Option<usize>,
    error_block: Option<(usize, Vec<u8>)>,
    drains: usize,
}

impl MockChannel {
    fn new(events: Rc<RefCell<Vec<String>>>) -> Self {
        Self {
            mtu: 247,
            connected: true,
            queue: VecDeque::new(),
            events,
            writes: Vec::new(),
            reads: Vec::new(),
            blocks_started: 0,
            version_reply: vec![0x91, 0x00, 0x01, 0x40, 0x00],
            start_reply: build_start_reply(0, 512, 244, 1).to_vec(),
            block_ack_override: None,
            timeout_block: None,
            error_block: None,
            drains: 0,
        }
    }
}

impl OtaChannel for MockChannel {
    fn write_ota(&mut self, data: &[u8]) -> Result<(), FwError> {
        assert!(self.connected, "mock 已断开连接却仍在写入");
        self.writes.push(data.to_vec());
        if data == [0xCC, 0xAA, 0x55, 0xEE, 0x12, 0x19, 0xE4] {
            self.events.borrow_mut().push("auth".to_owned());
        } else if data == [0x91, 0x00, 0x01] {
            self.queue.push_back(self.version_reply.clone());
            self.events.borrow_mut().push("version".to_owned());
        } else if data.starts_with(&[0x91, 0x01]) {
            self.queue.push_back(self.start_reply.clone());
            self.events.borrow_mut().push("start".to_owned());
        } else if data.first() == Some(&0xA0) {
            let block = self.blocks_started;
            self.blocks_started += 1;
            if self.timeout_block == Some(block) {
                self.events
                    .borrow_mut()
                    .push(format!("block:{block}:no_ack"));
                return Ok(());
            }
            if let Some((target, ack)) = &self.error_block
                && *target == block
            {
                self.queue.push_back(ack.clone());
                self.events
                    .borrow_mut()
                    .push(format!("block:{block}:error_ack"));
                return Ok(());
            }
            if let Some((target, ack)) = &self.block_ack_override
                && *target == block
            {
                self.queue.push_back(ack.clone());
                self.events
                    .borrow_mut()
                    .push(format!("block:{block}:override_ack"));
                return Ok(());
            }
            if block + 1 == FOT_BLOCKS {
                self.queue.push_back(vec![0x90, 0x8B, 0xFF]);
                self.events.borrow_mut().push("final_ack_queued".to_owned());
            } else {
                #[allow(clippy::cast_possible_truncation)]
                let seq = ((block + 2) & 0xFF) as u8;
                self.queue.push_back(vec![0x90, seq, 0x00]);
            }
        } else {
            assert_eq!(
                data.first(),
                Some(&0x20),
                "意外的写入前缀：{:02X?}",
                &data[..data.len().min(4)]
            );
        }
        Ok(())
    }

    fn read_ota(&mut self, timeout_ms: u64) -> Result<Option<Vec<u8>>, FwError> {
        self.reads.push(timeout_ms);
        Ok(self.queue.pop_front())
    }

    fn drain_stale(&mut self) -> Result<usize, FwError> {
        self.drains += 1;
        Ok(0)
    }

    fn negotiated_mtu(&self) -> usize {
        self.mtu
    }

    fn is_connected(&self) -> bool {
        self.connected
    }

    fn disconnect(&mut self) {
        self.connected = false;
        self.events.borrow_mut().push("disconnect".to_owned());
    }
}

fn options() -> SessionOptions {
    SessionOptions {
        ack_timeout_ms: 1234,
        pacing_ms: 0,
        post_commit_hold_ms: 5000,
    }
}

#[test]
fn mock_ota_full_1674_blocks_holds_connection_after_final_ack() {
    let Some(image) = official_firmware() else {
        return;
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut channel = MockChannel::new(Rc::clone(&events));
    let sleeps = Rc::new(RefCell::new(Vec::new()));
    let sleep_sink = Rc::clone(&sleeps);
    let event_sink = Rc::clone(&events);
    let report = drive_ota_session(&mut channel, &image, &options(), |ms| {
        sleep_sink.borrow_mut().push(ms);
        event_sink.borrow_mut().push(format!("sleep:{ms}"));
    })
    .unwrap();

    assert_eq!(report.blocks_total, FOT_BLOCKS);
    assert_eq!(report.blocks_sent, FOT_BLOCKS);
    assert_eq!(report.fragments_written, FOT_BLOCKS * 3);
    assert_eq!(report.writes_total, 3 + FOT_BLOCKS * 3);
    assert_eq!(report.notifications_read, 2 + FOT_BLOCKS);
    assert_eq!(report.final_ack_hex, "908BFF");
    assert_eq!(report.min_hold_ms, 5000);
    assert!(report.still_connected_after_hold);
    assert!(report.final_state.starts_with("HoldingPostCommit"));
    assert_eq!(channel.drains, 1);
    assert_eq!(
        *sleeps.borrow(),
        vec![5000],
        "pacing=0 时只应有终块后的保连等待"
    );
    assert!(!channel.connected, "保连结束后才允许断开");
    let events = events.borrow();
    let n = events.len();
    assert!(n >= 3);
    assert_eq!(events[n - 3], "final_ack_queued");
    assert_eq!(
        events[n - 2],
        "sleep:5000",
        "保连等待必须发生在终块 ACK 之后"
    );
    assert_eq!(events[n - 1], "disconnect", "保连完成前不得主动断开");
    assert_eq!(channel.queue.len(), 0);
    let last = channel.writes.last().unwrap();
    assert_eq!(last.first().copied(), Some(0x20));
    assert!(last.len() <= 244);
}

#[test]
fn mock_ota_version_reply_mismatch_stops_before_start() {
    let Some(image) = official_firmware() else {
        return;
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut channel = MockChannel::new(events);
    channel.version_reply = vec![0x91, 0x00, 0x01, 0x40, 0x01];
    let err = drive_ota_session(&mut channel, &image, &options(), |_| {}).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Transport);
    assert_eq!(err.kind.exit_code(), 7);
    assert_eq!(
        channel.writes.len(),
        2,
        "仅允许发送 Auth + Version，不得发 Start"
    );
    assert!(channel.connected, "驱动器出错时不自动断开/重连");
    assert_eq!(err.details.unwrap()["blocks_sent"], 0);
}

#[test]
fn mock_ota_device_error_code_stops_without_retry() {
    let Some(image) = official_firmware() else {
        return;
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut channel = MockChannel::new(events);
    channel.error_block = Some((0, vec![0x90, 0x02, 0x0B]));
    let err = drive_ota_session(&mut channel, &image, &options(), |_| {}).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Transport);
    assert!(
        err.message.contains("ReadbackCrcMismatch"),
        "错误消息应保留设备错误码：{}",
        err.message
    );
    assert_eq!(
        channel.writes.len(),
        3 + 3,
        "首块 3 分片后必须停止，不得重试"
    );
    assert_eq!(channel.blocks_started, 1);
    let details = err.details.unwrap();
    assert_eq!(details["blocks_sent"], 0);
    assert_eq!(details["fragments_written"], 3);
    assert!(details["note"].as_str().unwrap().contains("未重试"));
}

#[test]
fn mock_ota_ack_timeout_reports_partial_progress_and_stops() {
    let Some(image) = official_firmware() else {
        return;
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut channel = MockChannel::new(events);
    channel.timeout_block = Some(5);
    let err = drive_ota_session(&mut channel, &image, &options(), |_| {}).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Transport);
    assert!(err.message.contains("超时"), "{}", err.message);
    assert_eq!(channel.blocks_started, 6, "只应发送到第 5 块，之后停止");
    assert_eq!(channel.writes.len(), 3 + 6 * 3);
    assert_eq!(channel.reads.last(), Some(&1234));
    let details = err.details.unwrap();
    assert_eq!(details["blocks_sent"], 5);
    assert_eq!(details["fragments_written"], 18);
}

#[test]
fn mock_ota_wrong_sequence_ack_rejected() {
    let Some(image) = official_firmware() else {
        return;
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut channel = MockChannel::new(events);
    // 第 1 块期望 seq=0x03（(1+2)&0xFF），故意返回 0x04。
    channel.block_ack_override = Some((1, vec![0x90, 0x04, 0x00]));
    let err = drive_ota_session(&mut channel, &image, &options(), |_| {}).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Transport);
    assert!(err.message.contains("序号不匹配"), "{}", err.message);
    assert_eq!(channel.blocks_started, 2);
    assert_eq!(channel.writes.len(), 3 + 2 * 3);
    assert_eq!(err.details.unwrap()["blocks_sent"], 1);
}

#[test]
fn mock_ota_rejects_too_small_mtu_before_any_write() {
    let Some(image) = official_firmware() else {
        return;
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut channel = MockChannel::new(events);
    channel.mtu = 22; // payload limit 19 < OTA_MIN_ATT_PAYLOAD(20)
    let err = drive_ota_session(&mut channel, &image, &options(), |_| {}).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Precheck);
    assert_eq!(err.kind.exit_code(), 9);
    assert!(channel.writes.is_empty());
}

#[test]
fn mock_ota_refuses_disconnected_channel_before_any_write() {
    let Some(image) = official_firmware() else {
        return;
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut channel = MockChannel::new(events);
    channel.connected = false;
    let err = drive_ota_session(&mut channel, &image, &options(), |_| {}).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Transport);
    assert!(channel.writes.is_empty());
}

#[test]
fn flash_cli_requires_yes_and_ack_flags_before_any_ble_access() {
    use mm3a_fot::{apply_patch_bundle, builtin_patch_bundle};
    use std::process::Command;

    let Some(bytes) = official_firmware() else {
        return;
    };
    let bundle = builtin_patch_bundle("v2-mini", false).unwrap();
    let artifact = apply_patch_bundle(&bytes, &bundle).unwrap();
    let dir = std::env::temp_dir().join(format!(
        "mm3a-fw-flash-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    fs::create_dir_all(&dir).unwrap();
    let image: PathBuf = dir.join("mini.fot");
    fs::write(&image, &artifact.fot_bytes).unwrap();
    let bin = env!("CARGO_BIN_EXE_mm3a-fw");

    let no_yes = Command::new(bin)
        .args(["firmware", "flash", "--json", "--image"])
        .arg(&image)
        .output()
        .unwrap();
    assert_eq!(no_yes.status.code(), Some(8));
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8(no_yes.stdout).unwrap()).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "user_unconfirmed");
    assert_eq!(value["error"]["exit_code"], 8);

    let yes_without_acks = Command::new(bin)
        .args(["firmware", "flash", "--json", "--yes", "--image"])
        .arg(&image)
        .output()
        .unwrap();
    assert_eq!(yes_without_acks.status.code(), Some(8));
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8(yes_without_acks.stdout).unwrap()).unwrap();
    assert_eq!(value["error"]["code"], "user_unconfirmed");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--ack-usb-unplugged")
    );
    fs::remove_dir_all(&dir).unwrap();
}
