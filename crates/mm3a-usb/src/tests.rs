#![allow(clippy::assert_is_empty)]

use clap::Parser;
use mm3a_protocol::constants::{
    HID_OP_READ, HID_OP_WRITE, HID_REPORT_ID, HID_REPORT_LEN, HID_USAGE_PAGE, USB_PID, USB_VID,
};
use serde_json::Value;

use crate::allowlist::{self, SnapshotPage};
use crate::cli::{Cli, parse_brightness, parse_interval_ms, parse_timeout_ms};
use crate::codec;
use crate::commands::{execute_with_backend, validate_interval_ms, watch_loop};
use crate::error::{CliError, ErrorKind};
use crate::mock::{MockBackend, MockTransport, consumer_device, vendor_device, vendor_device_at};
use crate::output::emit_error;
use crate::probe::{ProbeCli, run_probe_with_backend};
use crate::transport::{
    TransportError, normalize_read_frame, report_descriptor_has_report_4b, select_device,
};
use crate::util::{hex_encode, hex_preview};

fn parse_cli(args: &[&str]) -> Cli {
    Cli::try_parse_from(args.iter().copied()).expect("CLI 参数应通过解析")
}

fn run_cli(args: &[&str], backend: &mut MockBackend) -> (i32, String, String) {
    let cli = parse_cli(args);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = execute_with_backend(&cli, backend, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).expect("stdout 必须是 UTF-8"),
        String::from_utf8(err).expect("stderr 必须是 UTF-8"),
    )
}

fn parse_json_line(text: &str) -> Value {
    assert_eq!(
        text.lines().count(),
        1,
        "stdout 必须恰好是一行 JSON，实际为：{text:?}"
    );
    assert!(text.ends_with('\n'), "JSON 行必须以换行结尾");
    serde_json::from_str(text.trim_end()).expect("stdout 必须是可解析 JSON")
}

fn assert_error_json(text: &str, command: &str, code: &str, exit_code: i64) -> Value {
    let value = parse_json_line(text);
    assert_eq!(value["schema_version"].as_u64(), Some(1));
    assert_eq!(value["ok"].as_bool(), Some(false));
    assert_eq!(value["command"], command);
    assert_eq!(value["error"]["code"], code);
    assert_eq!(value["error"]["exit_code"].as_i64(), Some(exit_code));
    assert!(
        value["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );
    value
}

fn response_frame(op: u8, cmd: u8, len: u8, payload: &[u8]) -> [u8; HID_REPORT_LEN] {
    assert!(payload.len() <= 60, "测试载荷超过 60 字节");
    let mut frame = [0_u8; HID_REPORT_LEN];
    frame[0] = HID_REPORT_ID;
    frame[1] = op;
    frame[2] = cmd;
    frame[3] = len;
    frame[4..4 + payload.len()].copy_from_slice(payload);
    frame
}

fn firmware_frame(version: &str) -> [u8; HID_REPORT_LEN] {
    response_frame(0x80, 0x0C, 0, version.as_bytes())
}

fn snapshot_payload() -> [u8; 24] {
    let mut payload = [0_u8; 24];
    payload[0] = 0x20; // V2 snapshot magic
    payload[1] = 2; // 上游当前支持的 profile id: v2-full
    payload[2] = 1; // InputSource::Usb
    payload[3] = 6; // internal mode USB
    payload[4] = 12; // master_volume
    payload[5] = 0; // muted
    payload[6] = 1; // EqPreset::Music
    payload[7..9].copy_from_slice(&(-60_i16).to_be_bytes()); // pre_gain 1/60 dB units = -1.0 dB
    payload[9] = 0; // lr_reverse
    payload[10] = 0; // v2_flags: LED stock, no auto sleep, no boot override
    payload[11..13].copy_from_slice(&300_u16.to_le_bytes()); // sleep timeout
    payload[13] = 128; // LED brightness
    payload[14] = 0;
    payload[15] = 0;
    payload[16] = 0;
    payload[17] = 0; // 48 kHz
    payload[18] = 0; // ldac hires
    payload[19] = 0; // prompt tone muted
    payload[20] = 0xFF; // follow last boot source
    payload[21] = 1; // led_state
    payload[22] = 1; // awake
    payload[23] = 0; // active boot slot
    payload
}

fn snapshot_frame() -> [u8; HID_REPORT_LEN] {
    response_frame(0x80, 0x26, 24, &snapshot_payload())
}

#[allow(clippy::too_many_arguments)]
fn telemetry_payload(
    left: u16,
    right: u16,
    average: u16,
    rate_raw: u8,
    clipping: u8,
    bt_state: u8,
    max_peq_bands: u8,
    ext_cap_bits: u16,
) -> [u8; 24] {
    let mut payload = [0_u8; 24];
    payload[0] = 0x21; // page=1 magic
    payload[1] = 0x01; // page 1
    payload[2..4].copy_from_slice(&left.to_le_bytes());
    payload[4..6].copy_from_slice(&right.to_le_bytes());
    payload[6..8].copy_from_slice(&average.to_le_bytes());
    payload[8] = rate_raw;
    payload[9] = clipping;
    payload[10] = bt_state;
    payload[11] = max_peq_bands;
    payload[12..14].copy_from_slice(&ext_cap_bits.to_le_bytes());
    payload
}

fn telemetry_frame(
    left: u16,
    right: u16,
    average: u16,
    rate_raw: u8,
    clipping: u8,
) -> [u8; HID_REPORT_LEN] {
    let payload = telemetry_payload(left, right, average, rate_raw, clipping, 1, 18, 1);
    response_frame(0x80, 0x26, 24, &payload)
}

fn led_frame(mode: u8, brightness: u8, rgb: [u8; 3]) -> [u8; HID_REPORT_LEN] {
    let payload = [mode, brightness, rgb[0], rgb[1], rgb[2]];
    response_frame(0x80, 0x25, 5, &payload)
}

fn expected_frame_hex(prefix: &[u8]) -> String {
    let mut frame = [0_u8; HID_REPORT_LEN];
    frame[..prefix.len()].copy_from_slice(prefix);
    hex_encode(&frame)
}

fn from_hex(text: &str) -> Vec<u8> {
    assert_eq!(text.len() % 2, 0, "十六进制字符串长度必须为偶数");
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("合法十六进制"))
        .collect()
}

mod allowlist_vectors {
    use super::*;

    #[test]
    fn firmware_version_read_frame_vector() {
        let frame = allowlist::firmware_version_read().unwrap();
        assert_eq!(
            hex_encode(&frame),
            expected_frame_hex(&[0x4B, 0x80, 0x0C, 0x00])
        );
        assert!(hex_encode(&frame).starts_with("4b800c00"));
        assert_eq!(frame.len(), 64);
    }

    #[test]
    fn status_snapshot_page0_frame_vector() {
        let frame = allowlist::status_snapshot_read(SnapshotPage::Status).unwrap();
        assert_eq!(
            hex_encode(&frame),
            expected_frame_hex(&[0x4B, 0x80, 0x26, 0x00])
        );
        assert!(hex_encode(&frame).starts_with("4b802600"));
    }

    #[test]
    fn status_snapshot_page1_frame_vector() {
        let frame = allowlist::status_snapshot_read(SnapshotPage::Telemetry).unwrap();
        assert_eq!(
            hex_encode(&frame),
            expected_frame_hex(&[0x4B, 0x80, 0x26, 0x01, 0x01])
        );
        assert!(hex_encode(&frame).starts_with("4b80260101"));
    }

    #[test]
    fn led_ctrl_read_frame_vector() {
        let frame = allowlist::led_ctrl_read().unwrap();
        assert_eq!(
            hex_encode(&frame),
            expected_frame_hex(&[0x4B, 0x80, 0x25, 0x00])
        );
    }

    #[test]
    fn brightness_set_frame_vectors_cover_boundaries_and_persist() {
        let cases: [(u8, bool, &[u8]); 6] = [
            (
                0,
                false,
                &[0x4B, 0x01, 0x25, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
            ),
            (
                128,
                false,
                &[0x4B, 0x01, 0x25, 0x06, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00],
            ),
            (
                255,
                false,
                &[0x4B, 0x01, 0x25, 0x06, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x00],
            ),
            (
                0,
                true,
                &[0x4B, 0x01, 0x25, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01],
            ),
            (
                128,
                true,
                &[0x4B, 0x01, 0x25, 0x06, 0x00, 0x80, 0x00, 0x00, 0x00, 0x01],
            ),
            (
                255,
                true,
                &[0x4B, 0x01, 0x25, 0x06, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x01],
            ),
        ];
        for (brightness, persist, prefix) in cases {
            let frame = allowlist::led_ctrl_set_brightness(brightness, persist).unwrap();
            assert_eq!(hex_encode(&frame), expected_frame_hex(prefix));
            // 固定不变量：Stock(mode=0)、RGB 全零、persist 只影响 payload 第 6 字节（frame[9]）。
            assert_eq!(frame[4], 0x00);
            assert_eq!(frame[5], brightness);
            assert_eq!(frame[6..9], [0x00, 0x00, 0x00]);
            assert_eq!(frame[9], u8::from(persist));
        }
        let without = allowlist::led_ctrl_set_brightness(128, false).unwrap();
        let with = allowlist::led_ctrl_set_brightness(128, true).unwrap();
        for (index, (a, b)) in without.iter().zip(with.iter()).enumerate() {
            if index == 9 {
                assert_eq!((*a, *b), (0, 1));
            } else {
                assert_eq!(a, b, "persist 只允许影响第 6 个 payload 字节");
            }
        }
    }
}

mod transport_tests {
    use super::*;

    #[test]
    fn normalize_accepts_64_byte_frame_with_report_id() {
        let frame = telemetry_frame(1, 2, 3, 0, 0);
        let normalized = normalize_read_frame(&frame).unwrap();
        assert_eq!(normalized, frame);
    }

    #[test]
    fn normalize_rejects_64_byte_frame_without_report_id() {
        let frame = telemetry_frame(1, 2, 3, 0, 0);
        let mut without_id = frame;
        without_id[0] = 0x80;
        let error = normalize_read_frame(&without_id).unwrap_err();
        assert!(matches!(error, TransportError::Protocol { .. }));
        assert_eq!(error.into_cli().exit_code(), 4);
    }

    #[test]
    fn normalize_prepends_report_id_for_63_byte_payload() {
        let frame = telemetry_frame(0x1234, 0x5678, 0x9ABC, 10, 0);
        let normalized = normalize_read_frame(&frame[1..]).unwrap();
        assert_eq!(normalized, frame);
        // 归一化后的帧仍必须通过严格四元组与载荷校验。
        let telemetry = codec::decode_telemetry(&normalized).unwrap();
        assert_eq!(telemetry.left, 0x1234);
    }

    #[test]
    fn normalize_rejects_ambiguous_63_byte_frame_starting_with_report_id() {
        let mut bytes = [0_u8; 63];
        bytes[0] = HID_REPORT_ID;
        let error = normalize_read_frame(&bytes).unwrap_err();
        assert!(matches!(error, TransportError::Protocol { .. }));
    }

    #[test]
    fn normalize_rejects_other_lengths_without_panicking() {
        for length in [0_usize, 1, 4, 32, 62, 65] {
            let bytes = vec![0x80_u8; length];
            let error = normalize_read_frame(&bytes).unwrap_err();
            assert!(
                matches!(error, TransportError::Protocol { .. }),
                "长度 {length} 必须被明确拒绝"
            );
        }
    }

    #[test]
    fn descriptor_parser_accepts_actual_mm3a_report_descriptor() {
        let descriptor_hex = concat!(
            "050c0901a1018501150025017501950a09b509b609cd09e209b7",
            "0a5b020a5c020a620209e909ea8102050b95010921810275059501",
            "8103c0058c0901a101854b7508953f09018103953f090291028554",
            "7508953f09038103953f09049102c0"
        );
        let descriptor = from_hex(descriptor_hex);
        assert_eq!(descriptor.len(), 95);
        assert!(report_descriptor_has_report_4b(&descriptor));
    }

    #[test]
    fn descriptor_parser_rejects_missing_truncated_and_payload_false_positive() {
        assert!(!report_descriptor_has_report_4b(&[]));
        assert!(!report_descriptor_has_report_4b(&[0x85, 0x54]));
        assert!(!report_descriptor_has_report_4b(&[0x06]));
        // Long Item（0xFE）载荷内巧合出现 0x85 0x4B，不能当作 Report ID 声明。
        assert!(!report_descriptor_has_report_4b(&[
            0xFE, 0x02, 0x01, 0x85, 0x4B
        ]));
        // 截断的 Long Item 必须 fail-closed。
        assert!(!report_descriptor_has_report_4b(&[
            0xFE, 0x03, 0x01, 0x85, 0x4B
        ]));
    }

    #[test]
    fn select_device_unique_vendor_collection_succeeds() {
        let devices = vec![vendor_device(), consumer_device()];
        let selected = select_device(&devices, None).unwrap();
        assert_eq!(selected.path, "mock://mm3a/vendor");
        assert!(selected.is_vendor_collection());
        assert_eq!(selected.usage_page, HID_USAGE_PAGE);
        assert_eq!(selected.vendor_id, USB_VID);
        assert_eq!(selected.product_id, USB_PID);
    }

    #[test]
    fn select_device_multiple_vendor_collections_is_ambiguous_exit_2() {
        let devices = vec![vendor_device(), vendor_device_at("mock://mm3a/vendor-2")];
        let error = select_device(&devices, None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::DeviceAmbiguous);
        assert_eq!(error.code(), "device_ambiguous");
        assert_eq!(error.exit_code(), 2);
    }

    #[test]
    fn select_device_requested_missing_is_not_found_exit_2() {
        let error = select_device(&[vendor_device()], Some("mock://missing")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
        assert_eq!(error.exit_code(), 2);
    }

    #[test]
    fn select_device_requested_non_vendor_is_security_refused_exit_6() {
        let devices = vec![vendor_device(), consumer_device()];
        let error = select_device(&devices, Some("mock://mm3a/consumer")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::SecurityRefused);
        assert_eq!(error.code(), "security_refused");
        assert_eq!(error.exit_code(), 6);
    }

    #[test]
    fn select_device_no_vendor_collection_is_not_found() {
        let error = select_device(&[consumer_device()], None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
        assert_eq!(error.exit_code(), 2);
    }

    #[test]
    fn transport_errors_map_to_stable_exit_codes() {
        let timeout = TransportError::Timeout { timeout_ms: 100 }.into_cli();
        assert_eq!((timeout.code(), timeout.exit_code()), ("timeout", 3));
        let io = TransportError::Io {
            message: "io".to_owned(),
        }
        .into_cli();
        assert_eq!((io.code(), io.exit_code()), ("transport", 3));
        let protocol = TransportError::Protocol {
            message: "protocol".to_owned(),
        }
        .into_cli();
        assert_eq!((protocol.code(), protocol.exit_code()), ("protocol", 4));
        let identity = TransportError::Identity {
            message: "identity".to_owned(),
        }
        .into_cli();
        assert_eq!(
            (identity.code(), identity.exit_code()),
            ("security_refused", 6)
        );
    }
}

mod codec_tests {
    use super::*;

    fn assert_protocol_error<T: std::fmt::Debug>(result: Result<T, CliError>) {
        let error = result.expect_err("畸形响应必须被拒绝");
        assert_eq!(error.kind(), ErrorKind::Protocol);
        assert_eq!(error.exit_code(), 4);
    }

    #[test]
    fn firmware_version_decodes_and_rejects_bad_tuple_or_short_packet() {
        let valid = firmware_frame("1.2.5");
        assert_eq!(codec::decode_firmware_version(&valid).unwrap(), "1.2.5");

        let mut wrong_report_id = valid;
        wrong_report_id[0] = 0x54;
        assert_protocol_error(codec::decode_firmware_version(&wrong_report_id));

        let mut wrong_op = valid;
        wrong_op[1] = 0x01;
        assert_protocol_error(codec::decode_firmware_version(&wrong_op));

        let mut wrong_cmd = valid;
        wrong_cmd[2] = 0x0D;
        assert_protocol_error(codec::decode_firmware_version(&wrong_cmd));

        let mut wrong_len = valid;
        wrong_len[3] = 1;
        assert_protocol_error(codec::decode_firmware_version(&wrong_len));

        assert_protocol_error(codec::decode_firmware_version(&valid[..10]));
        assert_protocol_error(codec::decode_firmware_version(&valid[..63]));
    }

    #[test]
    fn led_control_decodes_stock_and_custom_rgb_and_rejects_invalid_mode() {
        let stock = codec::decode_led_config(&led_frame(0, 128, [0, 0, 0])).unwrap();
        assert_eq!(stock.brightness, 128);
        assert_eq!(stock.mode, mm3a_protocol::LedMode::Stock);
        assert_eq!((stock.r, stock.g, stock.b), (0, 0, 0));

        let custom = codec::decode_led_config(&led_frame(1, 42, [1, 2, 3])).unwrap();
        assert_eq!(custom.brightness, 42);
        assert_eq!(custom.mode, mm3a_protocol::LedMode::CustomRgb);
        assert_eq!((custom.r, custom.g, custom.b), (1, 2, 3));

        assert_protocol_error(codec::decode_led_config(&led_frame(3, 42, [0, 0, 0])));
    }

    #[test]
    fn led_control_rejects_bad_tuple_and_short_packet() {
        let valid = led_frame(0, 64, [0, 0, 0]);
        let cases = [(0_usize, 0x54_u8), (1, 0x01), (2, 0x26), (3, 4), (3, 6)];
        for (index, value) in cases {
            let mut frame = valid;
            frame[index] = value;
            assert_protocol_error(codec::decode_led_config(&frame));
        }
        assert_protocol_error(codec::decode_led_config(&valid[..8]));
        assert_protocol_error(codec::decode_led_config(&valid[..63]));
    }

    #[test]
    fn status_snapshot_decodes_core_fields_and_accepts_empty_version() {
        let snapshot = codec::decode_status_snapshot(&snapshot_frame(), "1.2.5").unwrap();
        assert_eq!(snapshot.track, mm3a_protocol::FirmwareTrack::V2Full);
        assert_eq!(snapshot.firmware_version, "1.2.5");
        assert_eq!(snapshot.source, mm3a_protocol::InputSource::Usb);
        assert_eq!(snapshot.master_volume, 12);
        assert!(!snapshot.muted);
        assert_eq!(snapshot.led.brightness, 128);
        assert_eq!(snapshot.led.mode, mm3a_protocol::LedMode::Stock);
        assert_eq!(snapshot.sample_rate_hz, Some(48_000));
        assert_eq!(snapshot.sleep.timeout_sec, 300);
        assert_eq!(snapshot.led_state, Some(1));
        assert!(snapshot.awake);
        assert_eq!(snapshot.active_boot_slot, Some(0));

        let empty_version = codec::decode_status_snapshot(&snapshot_frame(), "").unwrap();
        assert_eq!(empty_version.firmware_version, "");
    }

    #[test]
    fn status_snapshot_rejects_bad_tuple_short_packet_and_invalid_payload() {
        let valid = snapshot_frame();
        for (index, value) in [(0_usize, 0x54_u8), (1, 0x01), (2, 0x25), (3, 23), (3, 25)] {
            let mut frame = valid;
            frame[index] = value;
            assert_protocol_error(codec::decode_status_snapshot(&frame, ""));
        }
        assert_protocol_error(codec::decode_status_snapshot(&valid[..20], ""));
        assert_protocol_error(codec::decode_status_snapshot(&valid[..63], ""));

        let mut bad_magic = valid;
        bad_magic[4] = 0xAB;
        assert_protocol_error(codec::decode_status_snapshot(&bad_magic, ""));

        let mut bad_volume = valid;
        bad_volume[4 + 4] = 17;
        assert_protocol_error(codec::decode_status_snapshot(&bad_volume, ""));

        let mut bad_led_flags = valid;
        bad_led_flags[4 + 10] = 0x44;
        assert_protocol_error(codec::decode_status_snapshot(&bad_led_flags, ""));
    }

    #[test]
    fn telemetry_decodes_raw_vu_sample_rate_and_capabilities() {
        let frame = telemetry_frame(0x1234, 0x00FF, 0x00A0, 10, 0);
        let telemetry = codec::decode_telemetry(&frame).unwrap();
        assert_eq!(telemetry.left, 0x1234);
        assert_eq!(telemetry.right, 0x00FF);
        assert_eq!(telemetry.average, 0x00A0);
        assert_eq!(telemetry.sample_rate_hz, Some(96_000));
        assert_eq!(telemetry.sample_rate_raw, 10);
        assert!(!telemetry.clipping);
        assert_eq!(telemetry.bt_state, Some(1));
        assert_eq!(telemetry.max_peq_bands, Some(18));
        assert_eq!(telemetry.ext_cap_bits, Some(1));
    }

    #[test]
    fn telemetry_unknown_rate_is_none_but_preserves_raw_code() {
        let frame = telemetry_frame(1, 2, 3, 7, 0);
        let telemetry = codec::decode_telemetry(&frame).unwrap();
        assert_eq!(telemetry.sample_rate_hz, None);
        assert_eq!(telemetry.sample_rate_raw, 7);
    }

    #[test]
    fn telemetry_sample_rate_code_mapping_and_raw_preservation() {
        let cases = [
            (0_u8, Some(48_000_u32)),
            (1, Some(44_100)),
            (10, Some(96_000)),
            (11, Some(88_200)),
            (2, None),
            (255, None),
        ];
        for (raw, expected_hz) in cases {
            let frame = telemetry_frame(1, 2, 3, raw, 0);
            let telemetry = codec::decode_telemetry(&frame).unwrap();
            assert_eq!(telemetry.sample_rate_hz, expected_hz, "raw={raw}");
            assert_eq!(telemetry.sample_rate_raw, raw);
        }
    }

    #[test]
    fn telemetry_clipping_flag_and_peak_threshold_are_reported() {
        let flag = codec::decode_telemetry(&telemetry_frame(1, 2, 3, 0, 1)).unwrap();
        assert!(flag.clipping);
        let peak = codec::decode_telemetry(&telemetry_frame(0xFFFF, 2, 3, 0, 0)).unwrap();
        assert!(peak.clipping);
        assert_eq!(peak.left, 0xFFFF);
    }

    #[test]
    fn telemetry_rejects_bad_tuple_and_short_packet() {
        let valid = telemetry_frame(1, 2, 3, 0, 0);
        for (index, value) in [(0_usize, 0x54_u8), (1, 0x01), (2, 0x25), (3, 23), (3, 14)] {
            let mut frame = valid;
            frame[index] = value;
            assert_protocol_error(codec::decode_telemetry(&frame));
        }
        assert_protocol_error(codec::decode_telemetry(&valid[..20]));
        assert_protocol_error(codec::decode_telemetry(&valid[..63]));

        let mut bad_header = valid;
        bad_header[4] = 0x22;
        assert_protocol_error(codec::decode_telemetry(&bad_header));
    }
}

mod cli_parse_tests {
    use super::*;

    #[test]
    fn global_options_work_before_and_after_subcommand() {
        let before = parse_cli(&[
            "mm3a-usb",
            "--device",
            "/dev/mock",
            "--timeout-ms",
            "250",
            "--verbose",
            "--json",
            "status",
        ]);
        let after = parse_cli(&[
            "mm3a-usb",
            "status",
            "--device",
            "/dev/mock",
            "--timeout-ms",
            "250",
            "--verbose",
            "--json",
        ]);
        for cli in [before, after] {
            assert_eq!(cli.global.device.as_deref(), Some("/dev/mock"));
            assert_eq!(cli.global.timeout_ms, 250);
            assert!(cli.global.verbose);
            assert!(cli.global.json);
            assert_eq!(cli.command.name(), "status");
        }
    }

    #[test]
    fn global_options_work_around_nested_brightness_set() {
        let cli = parse_cli(&[
            "mm3a-usb",
            "brightness",
            "--verbose",
            "set",
            "--persist",
            "128",
            "--device",
            "/dev/mock",
            "--timeout-ms",
            "250",
            "--json",
        ]);
        assert_eq!(cli.global.device.as_deref(), Some("/dev/mock"));
        assert_eq!(cli.global.timeout_ms, 250);
        assert!(cli.global.verbose);
        assert!(cli.global.json);
        assert_eq!(cli.command.name(), "brightness set");
        match cli.command {
            crate::cli::Command::Brightness(crate::cli::BrightnessCommand::Set {
                brightness,
                persist,
            }) => {
                assert_eq!(brightness, 128);
                assert!(persist);
            }
            other => panic!("解析到错误命令：{other:?}"),
        }
    }

    #[test]
    fn defaults_are_1000ms_timeout_50ms_watch_interval_no_persist() {
        let cli = parse_cli(&["mm3a-usb", "watch"]);
        assert_eq!(cli.global.timeout_ms, 1_000);
        assert!(!cli.global.verbose);
        assert!(!cli.global.json);
        assert_eq!(cli.global.device, None);
        match cli.command {
            crate::cli::Command::Watch { interval_ms, line } => {
                assert_eq!(interval_ms, 50);
                assert!(!line);
            }
            other => panic!("解析到错误命令：{other:?}"),
        }

        let cli = parse_cli(&["mm3a-usb", "brightness", "set", "0"]);
        match cli.command {
            crate::cli::Command::Brightness(crate::cli::BrightnessCommand::Set {
                brightness,
                persist,
            }) => {
                assert_eq!(brightness, 0);
                assert!(!persist);
            }
            other => panic!("解析到错误命令：{other:?}"),
        }
    }

    #[test]
    fn timeout_range_and_integer_validation() {
        for ok in ["100", "1000", "5000"] {
            assert!(parse_timeout_ms(ok).is_ok());
        }
        for bad in ["99", "5001", "-1", "abc", ""] {
            assert!(parse_timeout_ms(bad).is_err(), "timeout={bad}");
            let result = Cli::try_parse_from(["mm3a-usb", "--timeout-ms", bad, "info"]);
            assert!(result.is_err(), "timeout={bad}");
        }
    }

    #[test]
    fn interval_range_and_integer_validation() {
        for ok in ["20", "100", "1000"] {
            assert!(parse_interval_ms(ok).is_ok());
        }
        for bad in ["19", "1001", "0", "abc", "-5"] {
            assert!(parse_interval_ms(bad).is_err(), "interval={bad}");
            let result = Cli::try_parse_from(["mm3a-usb", "watch", "--interval-ms", bad]);
            assert!(result.is_err(), "interval={bad}");
        }
    }

    #[test]
    fn brightness_range_and_integer_validation() {
        for ok in ["0", "128", "255"] {
            assert!(parse_brightness(ok).is_ok());
        }
        for bad in ["256", "-1", "abc", "1.5", ""] {
            assert!(parse_brightness(bad).is_err(), "brightness={bad}");
            let result = Cli::try_parse_from(["mm3a-usb", "brightness", "set", bad]);
            assert!(result.is_err(), "brightness={bad}");
        }
    }

    #[test]
    fn missing_required_subcommand_arguments_are_usage_errors() {
        assert!(Cli::try_parse_from(["mm3a-usb"]).is_err());
        assert!(Cli::try_parse_from(["mm3a-usb", "brightness"]).is_err());
        assert!(Cli::try_parse_from(["mm3a-usb", "brightness", "set"]).is_err());
    }
}

mod info_tests {
    use super::*;

    #[test]
    fn info_json_lists_device_and_queries_firmware_version() {
        let transport = MockTransport::new();
        transport.queue_frame(firmware_frame("1.2.5"));
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "info", "--json"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["schema_version"].as_u64(), Some(1));
        assert_eq!(value["ok"].as_bool(), Some(true));
        assert_eq!(value["command"], "info");
        assert_eq!(value["devices"].as_array().map(Vec::len), Some(1));
        let device = &value["devices"][0];
        assert_eq!(device["path"], "mock://mm3a/vendor");
        assert_eq!(device["vendor_id"].as_u64(), Some(u64::from(USB_VID)));
        assert_eq!(device["vendor_id_hex"], "0x35D8");
        assert_eq!(device["product_id"].as_u64(), Some(u64::from(USB_PID)));
        assert_eq!(device["product_id_hex"], "0x012E");
        assert_eq!(device["interface_number"].as_i64(), Some(2));
        assert_eq!(device["serial_number"], "MOCK-SN-001");
        assert_eq!(device["manufacturer"], "MOONDROP");
        assert_eq!(device["product"], "MM3A");
        assert_eq!(device["usage_page"].as_u64(), Some(0x008C));
        assert_eq!(device["vendor_collection"].as_bool(), Some(true));
        assert_eq!(value["selected_path"], "mock://mm3a/vendor");
        assert_eq!(value["firmware_version_queried"].as_bool(), Some(true));
        assert_eq!(value["firmware_version"], "1.2.5");
        assert_eq!(value["capabilities"]["verified"].as_bool(), Some(false));
        assert_eq!(value["capabilities"]["led_brightness"], "unknown");
        assert_eq!(value["capabilities"]["status_snapshot"], "unknown");
        assert_eq!(value["capabilities"]["vu_telemetry"], "unknown");
        assert!(
            value["capabilities_note"]
                .as_str()
                .is_some_and(|note| !note.is_empty())
        );
        assert_eq!(
            transport.sent(),
            vec![allowlist::firmware_version_read().unwrap()]
        );
    }

    #[test]
    fn info_human_lists_device_and_firmware() {
        let transport = MockTransport::new();
        transport.queue_frame(firmware_frame("1.2.5"));
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "info"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        assert!(stdout.contains("mock://mm3a/vendor"));
        assert!(stdout.contains("设备："));
        assert!(stdout.contains("序列号："));
        assert!(stdout.contains("厂商 HID 接口：可用"));
        assert!(stdout.contains("固件版本：1.2.5"));
        assert!(!stdout.contains("Some("));
        assert!(!stdout.contains("usage_page="));
    }

    #[test]
    fn info_human_verbose_shows_all_interface_details() {
        let transport = MockTransport::new();
        transport.queue_frame(firmware_frame("1.2.5"));
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "info", "--verbose"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stdout.contains("全部 HID 接口（--verbose）"));
        assert!(stdout.contains("VID 0x35D8 / PID 0x012E"));
        assert!(stdout.contains("usage page 0x008C"));
        assert!(stdout.contains("扩展能力字段：未探测"));
    }

    #[test]
    fn info_no_device_exits_2_with_error_json_on_stdout() {
        let transport = MockTransport::new();
        let mut backend = MockBackend::new(Vec::new(), transport.clone());
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "info", "--json"], &mut backend);
        assert_eq!(code, 2);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "info", "not_found", 2);
        assert!(transport.sent().is_empty());
        assert_eq!(backend.open_calls, 0);
    }

    #[test]
    fn info_open_failure_exits_2() {
        let transport = MockTransport::new();
        let mut backend = MockBackend::single_vendor(transport);
        backend.open_error = Some(CliError::not_found("device busy"));
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "info", "--json"], &mut backend);
        assert_eq!(code, 2);
        assert!(stderr.is_empty());
        let value = assert_error_json(&stdout, "info", "not_found", 2);
        assert_eq!(value["error"]["message"], "device busy");
    }

    #[test]
    fn info_firmware_timeout_exits_3_json() {
        let transport = MockTransport::new();
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "info", "--json"], &mut backend);
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "info", "timeout", 3);
        assert_eq!(transport.sent().len(), 1);
    }

    #[test]
    fn info_firmware_protocol_error_exits_4_json() {
        let transport = MockTransport::new();
        let mut bad = firmware_frame("1.2.5");
        bad[2] = 0x0D;
        transport.queue_frame(bad);
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "info", "--json"], &mut backend);
        assert_eq!(code, 4);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "info", "protocol", 4);
    }

    #[test]
    fn info_multiple_vendor_collections_without_device_lists_without_query() {
        let transport = MockTransport::new();
        let mut backend = MockBackend::new(
            vec![vendor_device(), vendor_device_at("mock://mm3a/vendor-2")],
            transport.clone(),
        );
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "info", "--json"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["devices"].as_array().map(Vec::len), Some(2));
        assert!(value["selected_path"].is_null());
        assert_eq!(value["firmware_version_queried"].as_bool(), Some(false));
        assert!(value["firmware_version"].is_null());
        assert!(transport.sent().is_empty());
        assert_eq!(backend.open_calls, 0);
    }

    #[test]
    fn info_unique_vendor_collection_is_selected_even_with_consumer_interface_present() {
        let transport = MockTransport::new();
        transport.queue_frame(firmware_frame("1.2.5"));
        let mut backend =
            MockBackend::new(vec![vendor_device(), consumer_device()], transport.clone());
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "info", "--json"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["devices"].as_array().map(Vec::len), Some(2));
        assert_eq!(value["selected_path"], "mock://mm3a/vendor");
        assert_eq!(
            value["devices"][1]["vendor_collection"].as_bool(),
            Some(false)
        );
        assert_eq!(value["firmware_version"], "1.2.5");
        assert_eq!(transport.sent().len(), 1);
    }

    #[test]
    fn info_device_option_selects_vendor_and_rejects_consumer_or_missing() {
        let transport = MockTransport::new();
        transport.queue_frame(firmware_frame("1.2.5"));
        let mut backend =
            MockBackend::new(vec![vendor_device(), consumer_device()], transport.clone());
        let (code, stdout, stderr) = run_cli(
            &[
                "mm3a-usb",
                "info",
                "--json",
                "--device",
                "mock://mm3a/vendor",
            ],
            &mut backend,
        );
        assert_eq!(code, 0, "stderr={stderr}");
        let value = parse_json_line(&stdout);
        assert_eq!(value["selected_path"], "mock://mm3a/vendor");
        assert_eq!(value["firmware_version"], "1.2.5");

        let transport = MockTransport::new();
        let mut backend =
            MockBackend::new(vec![vendor_device(), consumer_device()], transport.clone());
        let (code, stdout, stderr) = run_cli(
            &[
                "mm3a-usb",
                "info",
                "--json",
                "--device",
                "mock://mm3a/consumer",
            ],
            &mut backend,
        );
        assert_eq!(code, 6);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "info", "security_refused", 6);
        assert!(transport.sent().is_empty());
        assert_eq!(backend.open_calls, 0);

        let transport = MockTransport::new();
        let mut backend = MockBackend::new(vec![vendor_device()], transport);
        let (code, stdout, stderr) = run_cli(
            &["mm3a-usb", "info", "--json", "--device", "mock://missing"],
            &mut backend,
        );
        assert_eq!(code, 2);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "info", "not_found", 2);
    }
}

mod status_tests {
    use super::*;

    fn status_backend(transport: &MockTransport) -> MockBackend {
        MockBackend::single_vendor(transport.clone())
    }

    #[test]
    fn status_json_reads_page0_then_page1_and_marks_not_atomic() {
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        transport.queue_frame(telemetry_frame(0x1234, 0x00FF, 0x00A0, 10, 0));
        let mut backend = status_backend(&transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "status", "--json"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["schema_version"].as_u64(), Some(1));
        assert_eq!(value["ok"].as_bool(), Some(true));
        assert_eq!(value["command"], "status");
        assert_eq!(value["atomic"].as_bool(), Some(false));
        assert!(
            value["atomic_note"]
                .as_str()
                .is_some_and(|note| note.contains("NOT an atomic"))
        );
        assert_eq!(value["snapshot"]["track"], "V2Full");
        assert_eq!(value["snapshot"]["firmware_version"], "");
        assert_eq!(value["snapshot"]["master_volume"].as_u64(), Some(12));
        assert_eq!(value["snapshot"]["led"]["brightness"].as_u64(), Some(128));
        assert_eq!(value["snapshot"]["sample_rate_hz"].as_u64(), Some(48_000));
        assert_eq!(
            value["snapshot"]["sleep"]["timeout_sec"].as_u64(),
            Some(300)
        );
        assert_eq!(value["telemetry"]["left"].as_u64(), Some(0x1234));
        assert_eq!(value["telemetry"]["right"].as_u64(), Some(0x00FF));
        assert_eq!(value["telemetry"]["average"].as_u64(), Some(0x00A0));
        assert_eq!(value["telemetry"]["sample_rate_hz"].as_u64(), Some(96_000));
        assert_eq!(value["telemetry"]["sample_rate_raw"].as_u64(), Some(10));
        assert_eq!(value["telemetry"]["clipping"].as_bool(), Some(false));
        assert_eq!(value["telemetry"]["max_peq_bands"].as_u64(), Some(18));
        assert_eq!(
            transport.sent(),
            vec![
                allowlist::status_snapshot_read(SnapshotPage::Status).unwrap(),
                allowlist::status_snapshot_read(SnapshotPage::Telemetry).unwrap(),
            ]
        );
    }

    #[test]
    fn status_human_output_separates_snapshot_and_telemetry_and_says_not_atomic() {
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        transport.queue_frame(telemetry_frame(0x1234, 0x00FF, 0x00A0, 10, 0));
        let mut backend = status_backend(&transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "status"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        assert!(stdout.contains("状态快照（HID 0x26 page=0）"));
        assert!(stdout.contains("实时遥测（HID 0x26 page=1）"));
        assert!(stdout.contains("不是同一时刻的原子快照"));
        assert!(stdout.contains("VU：左 4660  ·  右 255  ·  综合 160"));
        assert!(stdout.contains("96 kHz（原始码 10）"));
        assert!(stdout.contains("可能存在削波：否"));
        assert!(stdout.contains("主音量：12/16"));
        assert!(stdout.contains("自动休眠：关闭"));
        assert!(!stdout.contains("Some("));
        assert!(!stdout.contains("V2Full"));
        assert!(!stdout.contains("CustomPeq"));
        assert!(!stdout.contains("? "));
    }

    #[test]
    fn status_unknown_sample_rate_is_null_with_raw_code() {
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        transport.queue_frame(telemetry_frame(1, 2, 3, 7, 0));
        let mut backend = status_backend(&transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "status", "--json"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert!(value["telemetry"]["sample_rate_hz"].is_null());
        assert_eq!(value["telemetry"]["sample_rate_raw"].as_u64(), Some(7));
    }

    #[test]
    fn status_page0_timeout_exits_3_without_reading_page1() {
        let transport = MockTransport::new();
        let mut backend = status_backend(&transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "status", "--json"], &mut backend);
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "status", "timeout", 3);
        assert_eq!(
            transport.sent(),
            vec![allowlist::status_snapshot_read(SnapshotPage::Status).unwrap()]
        );
    }

    #[test]
    fn status_page1_timeout_exits_3_after_two_requests() {
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        let mut backend = status_backend(&transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "status", "--json"], &mut backend);
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "status", "timeout", 3);
        assert_eq!(transport.sent().len(), 2);
    }

    #[test]
    fn status_bad_page0_response_exits_4_and_stops_before_page1() {
        let transport = MockTransport::new();
        let mut bad = snapshot_frame();
        bad[0] = 0x54;
        transport.queue_frame(bad);
        let mut backend = status_backend(&transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "status", "--json"], &mut backend);
        assert_eq!(code, 4);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "status", "protocol", 4);
        assert_eq!(transport.sent().len(), 1);
    }

    #[test]
    fn status_bad_page1_response_exits_4() {
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        let mut bad = telemetry_frame(1, 2, 3, 0, 0);
        bad[2] = 0x25;
        transport.queue_frame(bad);
        let mut backend = status_backend(&transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "status", "--json"], &mut backend);
        assert_eq!(code, 4);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "status", "protocol", 4);
        assert_eq!(transport.sent().len(), 2);
    }

    #[test]
    fn status_verbose_only_writes_diagnostics_to_stderr() {
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        transport.queue_frame(telemetry_frame(1, 2, 3, 0, 0));
        let mut backend = status_backend(&transport);
        let (code, stdout, stderr) =
            run_cli(&["mm3a-usb", "status", "--json", "--verbose"], &mut backend);
        assert_eq!(code, 0);
        let _ = parse_json_line(&stdout);
        assert!(!stdout.contains("[verbose]"));
        assert!(stderr.contains("[verbose]"));
    }
}

mod brightness_tests {
    use super::*;

    #[test]
    fn brightness_get_json_returns_stock_brightness_mode_and_rgb() {
        let transport = MockTransport::new();
        transport.queue_frame(led_frame(0, 128, [0, 0, 0]));
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) =
            run_cli(&["mm3a-usb", "brightness", "get", "--json"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["schema_version"].as_u64(), Some(1));
        assert_eq!(value["ok"].as_bool(), Some(true));
        assert_eq!(value["command"], "brightness get");
        assert_eq!(value["brightness"].as_u64(), Some(128));
        assert_eq!(value["mode"], "stock");
        assert_eq!(value["rgb"], serde_json::json!([0, 0, 0]));
        assert_eq!(transport.sent(), vec![allowlist::led_ctrl_read().unwrap()]);
    }

    #[test]
    fn brightness_get_json_reports_custom_rgb_state_if_device_returns_it() {
        let transport = MockTransport::new();
        transport.queue_frame(led_frame(1, 42, [1, 2, 3]));
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) =
            run_cli(&["mm3a-usb", "brightness", "get", "--json"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["brightness"].as_u64(), Some(42));
        assert_eq!(value["mode"], "custom_rgb");
        assert_eq!(value["rgb"], serde_json::json!([1, 2, 3]));
    }

    #[test]
    fn brightness_get_human_output() {
        let transport = MockTransport::new();
        transport.queue_frame(led_frame(0, 255, [0, 0, 0]));
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "brightness", "get"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        assert!(stdout.contains("当前亮度：255/255"));
        assert!(stdout.contains("模式：原厂状态色（Stock）"));
        assert!(!stdout.contains("RGB："));
        assert!(!stdout.contains("Some("));
    }

    #[test]
    fn brightness_get_timeout_exits_3_json() {
        let transport = MockTransport::new();
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) =
            run_cli(&["mm3a-usb", "brightness", "get", "--json"], &mut backend);
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "brightness get", "timeout", 3);
    }

    #[test]
    fn brightness_get_strict_response_validation_exits_4_for_each_malformed_tuple() {
        let valid = led_frame(0, 128, [0, 0, 0]);
        let cases: [(&str, [u8; HID_REPORT_LEN]); 4] = [
            ("wrong_report_id", {
                let mut frame = valid;
                frame[0] = 0x54;
                frame
            }),
            ("wrong_op", {
                let mut frame = valid;
                frame[1] = 0x01;
                frame
            }),
            ("wrong_cmd", {
                let mut frame = valid;
                frame[2] = 0x26;
                frame
            }),
            ("wrong_len", {
                let mut frame = valid;
                frame[3] = 4;
                frame
            }),
        ];
        for (name, frame) in cases {
            let transport = MockTransport::new();
            transport.queue_frame(frame);
            let mut backend = MockBackend::single_vendor(transport);
            let (code, stdout, stderr) =
                run_cli(&["mm3a-usb", "brightness", "get", "--json"], &mut backend);
            assert_eq!(code, 4, "case={name}");
            assert!(stderr.is_empty(), "case={name}");
            assert_error_json(&stdout, "brightness get", "protocol", 4);
        }
        let transport = MockTransport::new();
        transport.queue_frame(led_frame(9, 128, [0, 0, 0]));
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) =
            run_cli(&["mm3a-usb", "brightness", "get", "--json"], &mut backend);
        assert_eq!(code, 4);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "brightness get", "protocol", 4);
    }

    #[test]
    fn brightness_set_default_writes_stock_subset_with_persist_zero_and_no_ack_wait() {
        let transport = MockTransport::new();
        transport.queue_frame(led_frame(0, 128, [0, 0, 0]));
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_cli(
            &["mm3a-usb", "brightness", "set", "128", "--json"],
            &mut backend,
        );
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["schema_version"].as_u64(), Some(1));
        assert_eq!(value["ok"].as_bool(), Some(true));
        assert_eq!(value["command"], "brightness set");
        assert_eq!(value["brightness"].as_u64(), Some(128));
        assert_eq!(value["persist"].as_bool(), Some(false));
        assert_eq!(value["mode"], "stock");
        assert_eq!(value["rgb"], serde_json::json!([0, 0, 0]));
        assert_eq!(value["verified"].as_bool(), Some(true));

        let set_frame = allowlist::led_ctrl_set_brightness(128, false).unwrap();
        let get_frame = allowlist::led_ctrl_read().unwrap();
        assert_eq!(transport.sent(), vec![set_frame, get_frame]);
        let sent = transport.sent();
        assert_eq!(sent[0][0], 0x4B);
        assert_eq!(sent[0][1], HID_OP_WRITE);
        assert_eq!(sent[0][2], 0x25);
        assert_eq!(sent[0][3], 0x06);
        assert_eq!(&sent[0][4..10], &[0x00, 128, 0x00, 0x00, 0x00, 0x00]);
        // SET 后只允许一次 GET 回读：总写 2 帧、读恰好 1 次，未等待不存在的 ACK。
        assert_eq!(transport.write_calls(), 2);
        assert_eq!(transport.read_calls(), 1);
        assert_eq!(transport.remaining_reads(), 0);
    }

    #[test]
    fn brightness_set_persist_only_changes_sixth_payload_byte() {
        let transport = MockTransport::new();
        transport.queue_frame(led_frame(0, 128, [0, 0, 0]));
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_cli(
            &[
                "mm3a-usb",
                "brightness",
                "set",
                "128",
                "--persist",
                "--json",
            ],
            &mut backend,
        );
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["persist"].as_bool(), Some(true));
        assert_eq!(value["brightness"].as_u64(), Some(128));
        let without = allowlist::led_ctrl_set_brightness(128, false).unwrap();
        let with = allowlist::led_ctrl_set_brightness(128, true).unwrap();
        let sent = transport.sent();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0], with);
        assert_eq!(sent[0][9], 1);
        for (index, (a, b)) in sent[0].iter().zip(without.iter()).enumerate() {
            if index != 9 {
                assert_eq!(a, b, "persist 不得改变除第 6 个 payload 字节外的任何字节");
            }
        }
        assert_eq!(sent[1], allowlist::led_ctrl_read().unwrap());
        assert_eq!(transport.read_calls(), 1);
    }

    #[test]
    fn brightness_set_boundaries_0_and_255_verified() {
        for (brightness, persist) in [(0_u8, false), (255_u8, true)] {
            let transport = MockTransport::new();
            transport.queue_frame(led_frame(0, brightness, [0, 0, 0]));
            let mut backend = MockBackend::single_vendor(transport.clone());
            let value = brightness.to_string();
            let mut args = vec!["mm3a-usb", "brightness", "set", &value, "--json"];
            if persist {
                args.push("--persist");
            }
            let (code, stdout, stderr) = run_cli(&args, &mut backend);
            assert_eq!(code, 0, "brightness={brightness} stderr={stderr}");
            assert!(stderr.is_empty());
            let parsed = parse_json_line(&stdout);
            assert_eq!(parsed["brightness"].as_u64(), Some(u64::from(brightness)));
            assert_eq!(parsed["persist"].as_bool(), Some(persist));
            assert_eq!(
                transport.sent()[0],
                allowlist::led_ctrl_set_brightness(brightness, persist).unwrap()
            );
        }
    }

    #[test]
    fn brightness_set_readback_mismatch_fails_exit_4_protocol() {
        let transport = MockTransport::new();
        transport.queue_frame(led_frame(0, 127, [0, 0, 0]));
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_cli(
            &["mm3a-usb", "brightness", "set", "128", "--json"],
            &mut backend,
        );
        assert_eq!(code, 4);
        assert!(stderr.is_empty());
        let value = assert_error_json(&stdout, "brightness set", "protocol", 4);
        assert!(
            value["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("回读不一致"))
        );
        assert_eq!(transport.sent().len(), 2);
        assert_eq!(transport.write_calls(), 2);
        assert_eq!(transport.read_calls(), 1);
    }

    #[test]
    fn brightness_set_get_timeout_after_set_exits_3() {
        let transport = MockTransport::new();
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_cli(
            &["mm3a-usb", "brightness", "set", "128", "--json"],
            &mut backend,
        );
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "brightness set", "timeout", 3);
        let sent = transport.sent();
        assert_eq!(sent.len(), 2, "SET 后必须发送 GET 回读");
        assert_eq!(sent[0][1], HID_OP_WRITE);
        assert_eq!(sent[1][1], HID_OP_READ);
        assert_eq!(sent[1][2], 0x25);
        assert_eq!(transport.read_calls(), 1);
    }

    #[test]
    fn brightness_set_write_error_exits_3_without_get() {
        let transport = MockTransport::new();
        transport.queue_write_error(TransportError::Io {
            message: "mock write failure".to_owned(),
        });
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_cli(
            &["mm3a-usb", "brightness", "set", "128", "--json"],
            &mut backend,
        );
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "brightness set", "transport", 3);
        assert_eq!(transport.sent().len(), 1, "SET 写入失败后不得继续发送 GET");
        assert_eq!(transport.read_calls(), 0);
    }

    #[test]
    fn brightness_set_human_output_mentions_verification() {
        let transport = MockTransport::new();
        transport.queue_frame(led_frame(0, 64, [0, 0, 0]));
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) =
            run_cli(&["mm3a-usb", "brightness", "set", "64"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        assert!(stdout.contains("64"));
        assert!(stdout.contains("已将亮度设为 64/255"));
        assert!(stdout.contains("仅本次生效（未写入 Flash）"));
        assert!(stdout.contains("回读确认：64/255"));
        assert!(!stdout.contains("persist=false"));
        assert_eq!(transport.sent()[0][9], 0);
    }
}

mod watch_tests {
    use super::*;

    fn run_watch_collect(
        transport: &mut MockTransport,
        timeout_ms: u64,
        interval_ms: u64,
        max_samples: Option<u64>,
    ) -> (Result<(), CliError>, Vec<String>, Vec<u8>) {
        let mut lines = Vec::new();
        let mut err = Vec::new();
        let result = watch_loop(
            transport,
            timeout_ms,
            interval_ms,
            max_samples,
            false,
            &mut err,
            |sample| {
                lines.push(sample.to_json_line()?);
                Ok(())
            },
        );
        (result, lines, err)
    }

    #[test]
    fn interval_validation_accepts_20_to_1000_and_rejects_outside() {
        for ok in [20_u64, 100, 1_000] {
            assert!(validate_interval_ms(ok).is_ok());
        }
        for bad in [0_u64, 19, 1_001] {
            let error = validate_interval_ms(bad).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage);
            assert_eq!(error.exit_code(), 1);
        }
    }

    #[test]
    fn watch_three_samples_emits_parseable_json_lines_with_monotonic_sequence() {
        let mut transport = MockTransport::new();
        for left in [11_u16, 22, 33] {
            transport.queue_frame(telemetry_frame(left, 200, 100, 0, 0));
        }
        let (result, lines, err) = run_watch_collect(&mut transport, 1_000, 20, Some(3));
        assert!(result.is_ok(), "watch failed: {result:?}");
        assert!(err.is_empty());
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|line| !line.contains('\n')));
        let values: Vec<Value> = lines
            .iter()
            .map(|line| serde_json::from_str(line).expect("每行必须是合法 JSON"))
            .collect();
        let mut previous_elapsed = 0_u64;
        for (index, value) in values.iter().enumerate() {
            assert_eq!(value["schema_version"].as_u64(), Some(1));
            assert_eq!(value["ok"].as_bool(), Some(true));
            assert_eq!(value["command"], "watch");
            assert_eq!(value["seq"].as_u64(), Some(index as u64 + 1));
            let elapsed = value["elapsed_ms"].as_u64().expect("elapsed_ms 必须存在");
            assert!(elapsed >= previous_elapsed, "elapsed_ms 必须单调不减");
            previous_elapsed = elapsed;
            assert_eq!(
                value["telemetry"]["left"].as_u64(),
                Some(11 + index as u64 * 11)
            );
            assert_eq!(value["telemetry"]["average"].as_u64(), Some(100));
            assert_eq!(value["telemetry"]["sample_rate_hz"].as_u64(), Some(48_000));
            assert_eq!(value["telemetry"]["sample_rate_raw"].as_u64(), Some(0));
        }
        // JSON Lines 合并后按行解析仍是 3 个对象，无任何额外诊断行。
        let combined = lines.join("\n");
        assert_eq!(combined.lines().count(), 3);
        assert!(combined.lines().all(|line| {
            serde_json::from_str::<Value>(line).is_ok()
                && line.starts_with('{')
                && line.ends_with('}')
        }));
        let expected_frame = allowlist::status_snapshot_read(SnapshotPage::Telemetry).unwrap();
        assert_eq!(transport.sent(), vec![expected_frame; 3]);
    }

    #[test]
    fn watch_timeout_after_one_sample_exits_3_bounded() {
        let mut transport = MockTransport::new();
        transport.queue_frame(telemetry_frame(1, 2, 3, 0, 0));
        let (result, lines, err) = run_watch_collect(&mut transport, 1_000, 20, Some(3));
        let error = result.expect_err("第二次读取无回包必须超时退出");
        assert_eq!(error.kind(), ErrorKind::Timeout);
        assert_eq!(error.exit_code(), 3);
        assert!(err.is_empty());
        assert_eq!(lines.len(), 1);
        assert_eq!(transport.sent().len(), 2);
    }

    #[test]
    fn watch_zero_max_samples_emits_nothing_and_sends_nothing() {
        let mut transport = MockTransport::new();
        let (result, lines, err) = run_watch_collect(&mut transport, 1_000, 20, Some(0));
        assert!(result.is_ok());
        assert!(lines.is_empty());
        assert!(err.is_empty());
        assert!(transport.sent().is_empty());
    }

    #[test]
    fn watch_invalid_interval_on_direct_call_is_usage_exit_1() {
        let mut transport = MockTransport::new();
        let (result, lines, _) = run_watch_collect(&mut transport, 1_000, 19, Some(3));
        let error = result.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
        assert_eq!(error.exit_code(), 1);
        assert!(lines.is_empty());
        assert!(transport.sent().is_empty());
    }

    #[test]
    fn watch_stops_on_malformed_response_without_retry() {
        let mut transport = MockTransport::new();
        let mut bad = telemetry_frame(1, 2, 3, 0, 0);
        bad[2] = 0x25;
        transport.queue_frame(bad);
        transport.queue_frame(telemetry_frame(1, 2, 3, 0, 0));
        let (result, lines, _) = run_watch_collect(&mut transport, 1_000, 20, Some(3));
        let error = result.expect_err("协议错误必须退出");
        assert_eq!(error.kind(), ErrorKind::Protocol);
        assert_eq!(error.exit_code(), 4);
        assert!(lines.is_empty());
        assert_eq!(transport.sent().len(), 1);
        assert_eq!(transport.remaining_reads(), 1, "不得消费后续帧或重试");
    }

    #[test]
    fn watch_human_lines_are_concise_and_include_raw_vu_and_rate() {
        let mut transport = MockTransport::new();
        for left in [1_u16, 2, 3] {
            transport.queue_frame(telemetry_frame(left, 10, 5, 7, 0));
        }
        let mut lines = Vec::new();
        let mut err = Vec::new();
        let result = watch_loop(
            &mut transport,
            1_000,
            20,
            Some(3),
            false,
            &mut err,
            |sample| {
                lines.push(sample.to_human_line());
                Ok(())
            },
        );
        assert!(result.is_ok());
        assert_eq!(lines.len(), 3);
        assert!(err.is_empty());
        for (index, line) in lines.iter().enumerate() {
            assert!(!line.contains('\n'), "人类可读行必须单行");
            assert!(line.starts_with(&format!("#{:04}", index + 1)));
            assert!(line.contains("VU 左="));
            assert!(line.contains("右="));
            assert!(line.contains("综合="));
            assert!(line.contains("未知采样率（原始码 7）"));
            assert!(line.contains("可能存在削波=否"));
        }
    }

    #[test]
    fn execute_watch_timeout_with_json_emits_error_json_to_stdout() {
        let transport = MockTransport::new();
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "watch", "--json"], &mut backend);
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "watch", "timeout", 3);
        assert_eq!(transport.sent().len(), 1);
    }
}

mod probe_tests {
    use super::*;

    fn probe_cli(json: bool) -> ProbeCli {
        ProbeCli {
            device: None,
            timeout_ms: 1_000,
            json,
        }
    }

    fn run_probe(cli: &ProbeCli, backend: &mut MockBackend) -> (i32, String, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_probe_with_backend(cli, backend, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).expect("stdout UTF-8"),
            String::from_utf8(err).expect("stderr UTF-8"),
        )
    }

    #[test]
    fn probe_json_success_sends_page0_read_once_and_reports_preview() {
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_probe(&probe_cli(true), &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["schema_version"].as_u64(), Some(1));
        assert_eq!(value["ok"].as_bool(), Some(true));
        assert_eq!(value["command"], "probe");
        assert_eq!(value["device_path"], "mock://mm3a/vendor");
        let request = allowlist::status_snapshot_read(SnapshotPage::Status).unwrap();
        assert_eq!(value["request_hex"], hex_encode(&request));
        assert_eq!(
            value["request_hex"].as_str().map(str::len),
            Some(128),
            "发送帧应完整输出 64 字节十六进制"
        );
        assert_eq!(value["received"].as_bool(), Some(true));
        assert_eq!(value["valid_response"].as_bool(), Some(true));
        assert!(value["elapsed_ms"].as_u64().is_some());
        assert_eq!(value["timeout_ms"].as_u64(), Some(1_000));
        let expected_preview = hex_preview(&snapshot_frame(), 32);
        assert!(expected_preview.ends_with("..."));
        assert_eq!(value["response_hex"], expected_preview);
        assert_eq!(value["response_len"].as_u64(), Some(64));
        assert!(value["error"].is_null());
        assert_eq!(transport.sent(), vec![request]);
        assert_eq!(transport.write_calls(), 1);
        assert_eq!(transport.read_calls(), 1);
    }

    #[test]
    fn probe_timeout_exits_3_with_details() {
        let transport = MockTransport::new();
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_probe(&probe_cli(true), &mut backend);
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["schema_version"].as_u64(), Some(1));
        assert_eq!(value["ok"].as_bool(), Some(false));
        assert_eq!(value["command"], "probe");
        assert_eq!(value["received"].as_bool(), Some(false));
        assert_eq!(value["valid_response"].as_bool(), Some(false));
        assert!(value["response_hex"].is_null());
        assert_eq!(value["response_len"].as_u64(), Some(0));
        assert_eq!(value["error"]["code"], "timeout");
        assert_eq!(value["error"]["exit_code"].as_i64(), Some(3));
        assert!(
            value["error"]["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty())
        );
        assert_eq!(
            value["request_hex"],
            hex_encode(&allowlist::status_snapshot_read(SnapshotPage::Status).unwrap())
        );
        assert_eq!(transport.sent().len(), 1);
    }

    #[test]
    fn probe_unexpected_response_is_reported_without_retry() {
        let transport = MockTransport::new();
        transport.queue_frame(led_frame(0, 128, [0, 0, 0]));
        transport.queue_frame(snapshot_frame());
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_probe(&probe_cli(true), &mut backend);
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["ok"].as_bool(), Some(false));
        assert_eq!(value["received"].as_bool(), Some(true));
        assert_eq!(value["valid_response"].as_bool(), Some(false));
        assert!(value["response_hex"].is_string());
        assert_eq!(value["error"]["code"], "unexpected_response");
        assert_eq!(value["error"]["exit_code"].as_i64(), Some(3));
        assert_eq!(transport.sent().len(), 1, "不得自动重试");
        assert_eq!(transport.read_calls(), 1);
        assert_eq!(transport.remaining_reads(), 1);
    }

    #[test]
    fn probe_not_found_exits_2_json_error() {
        let transport = MockTransport::new();
        let mut backend = MockBackend::new(Vec::new(), transport.clone());
        let (code, stdout, stderr) = run_probe(&probe_cli(true), &mut backend);
        assert_eq!(code, 2);
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["ok"].as_bool(), Some(false));
        assert_eq!(value["command"], "probe");
        assert_eq!(value["error"]["code"], "not_found");
        assert_eq!(value["error"]["exit_code"].as_i64(), Some(2));
        assert!(transport.sent().is_empty());
    }

    #[test]
    fn probe_human_success_prints_required_fields() {
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) = run_probe(&probe_cli(false), &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        assert!(stdout.contains("device_path: mock://mm3a/vendor"));
        assert!(stdout.contains("request_hex: 4b802600"));
        assert!(stdout.contains("received: true"));
        assert!(stdout.contains("valid_response: true"));
        assert!(stdout.contains("elapsed_ms:"));
        assert!(stdout.contains("response_hex:"));
        assert!(stdout.contains("response_len: 64"));
        assert!(stdout.contains("error: (none)"));
    }

    #[test]
    fn probe_write_error_exits_3_without_reading() {
        let transport = MockTransport::new();
        transport.queue_write_error(TransportError::Io {
            message: "mock write failure".to_owned(),
        });
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) = run_probe(&probe_cli(true), &mut backend);
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["ok"].as_bool(), Some(false));
        assert_eq!(value["received"].as_bool(), Some(false));
        assert_eq!(value["error"]["code"], "transport");
        assert_eq!(value["error"]["exit_code"].as_i64(), Some(3));
        assert_eq!(transport.sent().len(), 1);
        assert_eq!(transport.read_calls(), 0);
    }

    #[test]
    fn probe_rejects_consumer_collection_with_security_exit_6() {
        let transport = MockTransport::new();
        let mut backend =
            MockBackend::new(vec![vendor_device(), consumer_device()], transport.clone());
        let cli = ProbeCli {
            device: Some("mock://mm3a/consumer".to_owned()),
            timeout_ms: 1_000,
            json: true,
        };
        let (code, stdout, stderr) = run_probe(&cli, &mut backend);
        assert_eq!(code, 6);
        assert!(stderr.is_empty());
        let value = parse_json_line(&stdout);
        assert_eq!(value["ok"].as_bool(), Some(false));
        assert_eq!(value["command"], "probe");
        assert_eq!(value["error"]["code"], "security_refused");
        assert_eq!(value["error"]["exit_code"].as_i64(), Some(6));
        assert!(transport.sent().is_empty());
        assert_eq!(backend.open_calls, 0);
    }

    #[test]
    fn probe_cli_defaults_and_timeout_validation() {
        let defaults = ProbeCli::try_parse_from(["mm3a-hid-probe"]).unwrap();
        assert_eq!(defaults.timeout_ms, 1_000);
        assert!(!defaults.json);
        assert!(defaults.device.is_none());

        let parsed = ProbeCli::try_parse_from([
            "mm3a-hid-probe",
            "--json",
            "--device",
            "/dev/mock",
            "--timeout-ms",
            "250",
        ])
        .unwrap();
        assert!(parsed.json);
        assert_eq!(parsed.device.as_deref(), Some("/dev/mock"));
        assert_eq!(parsed.timeout_ms, 250);

        for bad in ["99", "5001", "abc"] {
            assert!(ProbeCli::try_parse_from(["mm3a-hid-probe", "--timeout-ms", bad]).is_err());
        }
    }
}

mod error_output_tests {
    use super::*;

    #[test]
    fn all_error_kinds_map_to_stable_exit_codes_and_codes() {
        let cases = [
            (CliError::usage("u"), ErrorKind::Usage, "usage", 1),
            (
                CliError::not_found("n"),
                ErrorKind::NotFound,
                "not_found",
                2,
            ),
            (
                CliError::device_ambiguous("a"),
                ErrorKind::DeviceAmbiguous,
                "device_ambiguous",
                2,
            ),
            (CliError::timeout("t"), ErrorKind::Timeout, "timeout", 3),
            (
                CliError::transport("i"),
                ErrorKind::Transport,
                "transport",
                3,
            ),
            (CliError::protocol("p"), ErrorKind::Protocol, "protocol", 4),
            (
                CliError::unsupported("s"),
                ErrorKind::Unsupported,
                "unsupported",
                5,
            ),
            (
                CliError::security_refused("r"),
                ErrorKind::SecurityRefused,
                "security_refused",
                6,
            ),
        ];
        for (error, kind, code, exit_code) in cases {
            assert_eq!(error.kind(), kind);
            assert_eq!(error.code(), code);
            assert_eq!(error.exit_code(), exit_code);
        }
    }

    #[test]
    fn json_error_is_single_structured_object_on_stdout_with_empty_stderr() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = emit_error(
            true,
            "brightness set",
            &CliError::unsupported("mock unsupported"),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 5);
        assert!(err.is_empty());
        let text = String::from_utf8(out).unwrap();
        let value = assert_error_json(&text, "brightness set", "unsupported", 5);
        assert_eq!(value["error"]["message"], "mock unsupported");
        assert_eq!(
            value.as_object().map(serde_json::Map::len),
            Some(4),
            "顶层只能有 schema_version/ok/command/error"
        );
    }

    #[test]
    fn non_json_error_goes_only_to_stderr() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = emit_error(
            false,
            "brightness set",
            &CliError::unsupported("mock unsupported"),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 5);
        assert!(out.is_empty());
        let text = String::from_utf8(err).unwrap();
        assert!(text.contains("错误："));
        assert!(text.contains("mock unsupported"));
        assert!(text.contains("提示："));
        assert!(text.contains("当前固件不支持"));
    }

    #[test]
    fn timeout_error_json_on_stdout_and_human_error_on_stderr_for_same_failure() {
        let transport = MockTransport::new();
        let mut backend = MockBackend::single_vendor(transport.clone());
        let (code, stdout, stderr) =
            run_cli(&["mm3a-usb", "brightness", "get", "--json"], &mut backend);
        assert_eq!(code, 3);
        assert!(stderr.is_empty());
        assert_error_json(&stdout, "brightness get", "timeout", 3);

        let transport = MockTransport::new();
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "brightness", "get"], &mut backend);
        assert_eq!(code, 3);
        assert!(stdout.is_empty());
        assert!(stderr.contains("错误："));
        assert!(stderr.contains("超时"));
        assert!(stderr.contains("提示："));
    }
}

mod human_ui_tests {
    use super::*;
    use crate::commands::execute_with_backend_with_terminal;
    use crate::human;
    use crate::telemetry::WatchSample;

    fn run_cli_terminal(
        args: &[&str],
        backend: &mut MockBackend,
        is_tty: bool,
        color: bool,
    ) -> (i32, String, String) {
        let cli = parse_cli(args);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code =
            execute_with_backend_with_terminal(&cli, backend, &mut out, &mut err, is_tty, color);
        (
            code,
            String::from_utf8(out).expect("stdout 必须是 UTF-8"),
            String::from_utf8(err).expect("stderr 必须是 UTF-8"),
        )
    }

    #[test]
    fn watch_line_flag_parses_and_defaults_to_fullscreen_capable_mode() {
        let cli = parse_cli(&["mm3a-usb", "watch"]);
        match cli.command {
            crate::cli::Command::Watch { line, .. } => assert!(!line),
            other => panic!("解析到错误命令：{other:?}"),
        }
        let cli = parse_cli(&["mm3a-usb", "watch", "--line"]);
        match cli.command {
            crate::cli::Command::Watch { line, .. } => assert!(line),
            other => panic!("解析到错误命令：{other:?}"),
        }
    }

    #[test]
    fn vu_bar_and_sample_rate_formatters_are_human_friendly() {
        assert_eq!(human::vu_bar(0, 10), "░".repeat(10));
        assert_eq!(human::vu_bar(u16::MAX, 10), "█".repeat(10));
        assert_eq!(human::vu_bar(32_768, 10), "█████░░░░░");
        assert_eq!(human::vu_bar(100, 0), "");
        assert_eq!(
            human::format_sample_rate(Some(44_100), Some(1)),
            "44.1 kHz（原始码 1）"
        );
        assert_eq!(human::format_sample_rate(Some(96_000), None), "96 kHz");
        assert_eq!(
            human::format_sample_rate(None, Some(7)),
            "未知采样率（原始码 7）"
        );
        assert_eq!(human::format_sample_rate(None, None), "未知采样率");
        assert_eq!(human::yes_no(true), "是");
        assert_eq!(human::yes_no(false), "否");
    }

    #[test]
    fn status_human_uses_chinese_labels_and_never_debug_enums() {
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        transport.queue_frame(telemetry_frame(0x1234, 0x00FF, 0x00A0, 10, 0));
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) = run_cli(&["mm3a-usb", "status"], &mut backend);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        assert!(stdout.contains("设备：MOONDROP MM3A（固件类型：v2-full）"));
        assert!(stdout.contains("状态快照（HID 0x26 page=0）"));
        assert!(stdout.contains("输入源：USB"));
        assert!(stdout.contains("主音量：12/16"));
        assert!(stdout.contains("静音：否"));
        assert!(stdout.contains("EQ 预设：音乐"));
        assert!(stdout.contains("左右反转：否"));
        assert!(stdout.contains("指示灯：亮度 128/255"));
        assert!(stdout.contains("模式：原厂状态色（Stock）"));
        assert!(stdout.contains("自动休眠：关闭"));
        assert!(stdout.contains("实时遥测（HID 0x26 page=1）"));
        assert!(stdout.contains("VU：左 4660  ·  右 255  ·  综合 160"));
        assert!(stdout.contains("96 kHz（原始码 10）"));
        assert!(stdout.contains("不是同一时刻的原子快照"));
        for debug in ["Some(", "None", "V2Full", "CustomPeq", "Music", "Usb"] {
            assert!(
                !stdout.contains(debug),
                "人类输出不应包含调试文本 {debug}: {stdout}"
            );
        }
    }

    #[test]
    fn color_only_applies_to_human_tty_output() {
        // TTY + color：人类输出含 ANSI 样式。
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        transport.queue_frame(telemetry_frame(0x1234, 0x00FF, 0x00A0, 10, 0));
        let mut backend = MockBackend::single_vendor(transport);
        let (code, colored, stderr) =
            run_cli_terminal(&["mm3a-usb", "status"], &mut backend, true, true);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(colored.contains("\x1b["));
        assert!(colored.contains("状态快照"));

        // 非 TTY：即使调用方误传 color=true 也不输出 ANSI。
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        transport.queue_frame(telemetry_frame(0x1234, 0x00FF, 0x00A0, 10, 0));
        let mut backend = MockBackend::single_vendor(transport);
        let (code, plain, _) = run_cli_terminal(&["mm3a-usb", "status"], &mut backend, false, true);
        assert_eq!(code, 0);
        assert!(!plain.contains("\x1b["));

        // JSON 永远不带 ANSI，即使 TTY + color。
        let transport = MockTransport::new();
        transport.queue_frame(snapshot_frame());
        transport.queue_frame(telemetry_frame(0x1234, 0x00FF, 0x00A0, 10, 0));
        let mut backend = MockBackend::single_vendor(transport);
        let (code, json_out, _) =
            run_cli_terminal(&["mm3a-usb", "status", "--json"], &mut backend, true, true);
        assert_eq!(code, 0);
        assert!(!json_out.contains("\x1b["));
        let value = parse_json_line(&json_out);
        assert_eq!(value["atomic"].as_bool(), Some(false));
        assert_eq!(value["snapshot"]["track"], "V2Full");
        assert_eq!(value["telemetry"]["left"].as_u64(), Some(0x1234));
    }

    #[test]
    fn dbfs_fixed_format_keeps_two_integer_digits_and_one_decimal() {
        assert_eq!(human::format_dbfs_fixed(Some(-22.1)), "-22.1");
        assert_eq!(human::format_dbfs_fixed(Some(-0.3)), " -0.3");
        assert_eq!(human::format_dbfs_fixed(Some(0.0)), "  0.0");
        assert_eq!(human::format_dbfs_fixed(Some(-96.3)), "-96.3");
        assert_eq!(human::format_dbfs_fixed(Some(-120.0)), "   -∞");
        assert_eq!(human::format_dbfs_fixed(None), "   -∞");
        for value in [-22.1, -0.3, 0.0, -96.3] {
            assert_eq!(
                human::format_dbfs_fixed(Some(value)).chars().count(),
                5,
                "dBFS 字段宽度必须固定为 5"
            );
        }
    }

    fn sample_raw_bank_stats() -> crate::meter::RawBankStats {
        crate::meter::RawBankStats {
            left: crate::meter::RawChannelStats {
                low_1pct: Some(4100),
                high_1pct: Some(4500),
                session_peak: Some(65000),
            },
            right: crate::meter::RawChannelStats {
                low_1pct: None,
                high_1pct: None,
                session_peak: Some(255),
            },
            average: crate::meter::RawChannelStats {
                low_1pct: Some(150),
                high_1pct: Some(200),
                session_peak: Some(160),
            },
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn watch_screen_renderer_is_simplified_fixed_width_and_full_width_bars() {
        let telemetry = codec::decode_telemetry(&telemetry_frame(0x1234, 0x00FF, 0x00A0, 10, 0))
            .expect("测试遥测帧必须可解码");
        let sample = WatchSample::new(3, 1_500, telemetry.clone());
        let snapshot =
            codec::decode_status_snapshot(&snapshot_frame(), "").expect("测试快照帧必须可解码");
        let mut meters = crate::meter::MeterBank::new();
        meters.apply_sample(&telemetry);
        let raw_stats = sample_raw_bank_stats();
        let screen = human::render_watch_screen(&human::WatchScreen {
            snapshot: Some(&snapshot),
            sample: &sample,
            meters: &meters,
            raw_stats: &raw_stats,
            clipping_count: 2,
            actual_frame_hz: Some(20.0),
            interval_ms: 50,
            width: 100,
            style: human::Style::plain(),
        });
        let left_db = crate::meter::raw_to_dbfs(0x1234).expect("非零原始值应有 dBFS");
        let left_field = human::format_dbfs_fixed(Some(left_db));
        for needle in [
            "MOONDROP MM3A  ·  采样率：96 kHz  ·  轮询间隔 50 ms  ·  刷新 20.0 Hz",
            "可能存在削波：否",
            "可能存在削波次数：",
            "按 Ctrl-C 退出，按 C 重置峰值记录",
            "主音量  ████████████░░░░  12/16  ·  静音：否  ·  前置增益",
            "-1.00 dB",
            "左声道  原始   4660 / 65535  ·  1s低1%  4100  ·  1s高1%  4500  ·  会话峰 65000",
            "右声道  原始    255 / 65535  ·  1s低1%     —  ·  1s高1%     —  ·  会话峰   255",
            "左声道  电平  -23.0 dBFS  平滑 -23.0  峰值保持 -23.0  会话峰 -23.0",
            "电平",
            "平均",
            "平滑",
            "峰值保持",
            "会话峰",
        ] {
            assert!(
                screen.contains(needle),
                "全屏画面缺少 `{needle}`：\n{screen}"
            );
        }
        assert!(screen.contains(&format!("{left_field} dBFS")));
        assert!(!screen.contains('\x1b'));
        assert!(!screen.ends_with('\n'), "全屏帧不使用尾换行，避免滚屏");
        for removed in [
            "v2-full",
            "固件 1.2.5",
            "序号",
            "已运行",
            "原始码",
            "刷新目标",
            "采样 49.8",
            "Some(",
        ] {
            assert!(
                !screen.contains(removed),
                "精简后不应出现 `{removed}`：\n{screen}"
            );
        }
        // 数值行与条形图分行；声音条占满传入的终端宽度（此处 100），共 6 条。
        let bar_lines: Vec<&str> = screen
            .lines()
            .filter(|line| !line.is_empty() && line.chars().all(|c| matches!(c, '█' | '░' | '◆')))
            .collect();
        assert_eq!(bar_lines.len(), 6, "每个声道应有原始条与电平条：\n{screen}");
        for line in &bar_lines {
            assert_eq!(line.chars().count(), 100, "声音条应占满终端宽度：{line}");
        }
        let left_raw_line = screen
            .lines()
            .find(|line| line.starts_with("左声道"))
            .expect("左声道原始数值行");
        assert!(!left_raw_line.contains(['█', '░', '◆']));
        let left_level_line = screen
            .lines()
            .find(|line| line.contains("电平") && line.contains("平滑"))
            .expect("左声道电平数值行");
        assert!(!left_level_line.contains(['█', '░', '◆']));
        // 分区排版：三路原始（数值+条）全部在前，之后才是三路电平/平均。
        let line_index = |prefix: &str| {
            screen
                .lines()
                .position(|line| line.starts_with(prefix))
                .unwrap_or_else(|| panic!("缺少以 `{prefix}` 开头的行：\n{screen}"))
        };
        let raw_left = line_index("左声道  原始");
        let raw_right = line_index("右声道  原始");
        let raw_avg = line_index("综合    原始");
        let proc_left = line_index("左声道  电平");
        let proc_right = line_index("右声道  电平");
        let proc_avg = line_index("综合    平均");
        assert!(
            raw_left < raw_right && raw_right < raw_avg && raw_avg < proc_left,
            "原始区必须在处理区之前：{raw_left},{raw_right},{raw_avg},{proc_left}"
        );
        assert!(
            proc_left < proc_right && proc_right < proc_avg,
            "处理区顺序应为左/右/综合：{proc_left},{proc_right},{proc_avg}"
        );
        // 电平行可见宽度固定：用不同数值再次渲染，行宽与字段布局不抖动。
        let mut low_telemetry = telemetry.clone();
        low_telemetry.left = 100;
        let low_sample = WatchSample::new(4, 2_000, low_telemetry.clone());
        let mut low_meters = crate::meter::MeterBank::new();
        low_meters.apply_sample(&low_telemetry);
        let low_screen = human::render_watch_screen(&human::WatchScreen {
            snapshot: Some(&snapshot),
            sample: &low_sample,
            meters: &low_meters,
            raw_stats: &raw_stats,
            clipping_count: 2,
            actual_frame_hz: Some(20.0),
            interval_ms: 50,
            width: 100,
            style: human::Style::plain(),
        });
        let visible_width = |line: &str| line.chars().count();
        let low_level_line = low_screen
            .lines()
            .find(|line| line.contains("电平") && line.contains("平滑"))
            .expect("低电平行");
        assert_eq!(
            visible_width(left_level_line),
            visible_width(low_level_line),
            "电平行不应随数值位数变化：\n{left_level_line}\n{low_level_line}"
        );

        let colored = human::render_watch_screen(&human::WatchScreen {
            snapshot: Some(&snapshot),
            sample: &sample,
            meters: &meters,
            raw_stats: &raw_stats,
            clipping_count: 0,
            actual_frame_hz: Some(20.0),
            interval_ms: 50,
            width: 100,
            style: human::Style::new(true),
        });
        assert!(colored.contains("\x1b["));
        assert!(colored.contains("\x1b[0m"));

        let clipped_telemetry =
            codec::decode_telemetry(&telemetry_frame(0x0100, 0xFE10, 0x0200, 0, 0))
                .expect("可能存在削波遥测帧必须可解码");
        assert!(clipped_telemetry.clipping);
        let clipped_sample = WatchSample::new(1, 50, clipped_telemetry.clone());
        let mut clipped_meters = crate::meter::MeterBank::new();
        clipped_meters.apply_sample(&clipped_telemetry);
        let empty_raw = crate::meter::RawBankStats::default();
        let screen_clipped = human::render_watch_screen(&human::WatchScreen {
            snapshot: None,
            sample: &clipped_sample,
            meters: &clipped_meters,
            raw_stats: &empty_raw,
            clipping_count: 5,
            actual_frame_hz: Some(20.0),
            interval_ms: 50,
            width: 80,
            style: human::Style::new(true),
        });
        assert!(screen_clipped.contains("\x1b[1;31m可能存在削波：右\x1b[0m"));
        assert!(screen_clipped.contains("可能存在削波次数：  5"));
        assert!(screen_clipped.contains("主音量  ░░░░░░░░░░░░░░░░  —"));
        assert!(screen_clipped.contains("前置增益  —"));
        assert!(screen_clipped.contains("静音：—"));
        assert!(screen_clipped.contains("1s低1%     —"));

        let mut muted_raw = snapshot_frame();
        muted_raw[4 + 5] = 1; // payload p[5] = muted
        let muted_snapshot =
            codec::decode_status_snapshot(&muted_raw, "").expect("静音测试快照必须可解码");
        assert!(muted_snapshot.muted);
        let muted_screen = human::render_watch_screen(&human::WatchScreen {
            snapshot: Some(&muted_snapshot),
            sample: &sample,
            meters: &meters,
            raw_stats: &raw_stats,
            clipping_count: 0,
            actual_frame_hz: Some(20.0),
            interval_ms: 50,
            width: 100,
            style: human::Style::new(true),
        });
        assert!(muted_screen.contains("静音：\x1b[1;31m是\x1b[0m"));
    }

    #[test]
    fn colored_raw_and_dbfs_bars_keep_original_scale_and_add_marker() {
        let colored = human::raw_vu_bar(u16::MAX, 24, human::Style::new(true));
        for code in [
            "\x1b[0;32m",
            "\x1b[0;33m",
            "\x1b[0;38;5;208m",
            "\x1b[0;1;31m",
        ] {
            assert!(colored.contains(code), "原始条缺少颜色 {code:?}");
        }
        assert!(
            colored.matches("\x1b[").count() <= 6,
            "连续同色格应合并 SGR，实际转义数 {}",
            colored.matches("\x1b[").count()
        );
        let plain = human::raw_vu_bar(u16::MAX, 24, human::Style::plain());
        assert_eq!(plain, "█".repeat(24));
        assert!(!plain.contains('\x1b'));
        assert_eq!(
            human::raw_vu_bar(0, 24, human::Style::plain()),
            "░".repeat(24)
        );

        let dbfs_plain = human::dbfs_meter_bar(-6.0, Some(-1.0), 24, human::Style::plain());
        assert_eq!(dbfs_plain.chars().count(), 24);
        assert!(dbfs_plain.contains('◆'));
        assert!(dbfs_plain.contains('█'));
        assert_eq!(
            human::dbfs_meter_bar(
                crate::meter::DBFS_INTERNAL_FLOOR_DB,
                None,
                24,
                human::Style::plain()
            ),
            "░".repeat(24)
        );
        let dbfs_colored = human::dbfs_meter_bar(-12.0, Some(-1.0), 24, human::Style::new(true));
        assert!(dbfs_colored.contains("\x1b[0;1;37m◆"));
        assert!(dbfs_colored.contains("\x1b[0;32m"));
        assert!(
            dbfs_colored.matches("\x1b[").count() <= 6,
            "电平条应只按颜色段输出 SGR，实际转义数 {}",
            dbfs_colored.matches("\x1b[").count()
        );
    }

    #[test]
    fn frame_diff_clears_once_and_rewrites_only_changed_rows() {
        let mut diff = human::FrameDiff::new();
        let first = diff.next_frame("alpha\nbeta\ngamma");
        assert!(first.starts_with("\x1b[2J"));
        assert_eq!(first.matches("\x1b[2J").count(), 1, "首帧只清屏一次");
        assert!(first.contains("\x1b[1;1H\x1b[2Kalpha"));
        assert!(first.contains("\x1b[2;1H\x1b[2Kbeta"));
        assert!(first.contains("\x1b[3;1H\x1b[2Kgamma"));
        assert!(!first.contains('\n'), "全屏差分不得输出换行");

        let same = diff.next_frame("alpha\nbeta\ngamma");
        assert!(same.is_empty(), "内容未变时应跳过写入：{same:?}");

        let changed = diff.next_frame("alpha\nBETA\ngamma");
        assert!(!changed.contains("\x1b[2J"), "后续帧不得清全屏");
        assert!(changed.contains("\x1b[2;1H\x1b[2KBETA"));
        assert!(!changed.contains("alpha"));
        assert!(!changed.contains("gamma"));
        assert!(!changed.contains('\n'));

        let shrunk = diff.next_frame("alpha");
        assert!(!shrunk.contains("\x1b[2J"), "行数减少也不得清全屏");
        assert!(!shrunk.contains("alpha"), "未变化的行不应重写");
        assert!(shrunk.contains("\x1b[2;1H\x1b[2K"));
        assert!(shrunk.contains("\x1b[3;1H\x1b[2K"));
        assert!(!shrunk.contains('\n'));
    }

    #[test]
    fn master_volume_bar_has_17_levels() {
        assert_eq!(human::master_volume_bar(0, 16), "░".repeat(16));
        assert_eq!(human::master_volume_bar(16, 16), "█".repeat(16));
        assert_eq!(human::master_volume_bar(3, 16), "███░░░░░░░░░░░░░");
        assert_eq!(human::master_volume_bar(200, 16), "█".repeat(16));
        assert_eq!(human::master_volume_bar(5, 0), "");
    }

    #[test]
    fn pre_gain_bar_uses_minus_24_to_0_db_visual_range() {
        assert_eq!(human::pre_gain_bar(0.0, 16), "█".repeat(16));
        assert_eq!(human::pre_gain_bar(-24.0, 16), "░".repeat(16));
        assert_eq!(human::pre_gain_bar(-30.0, 16), "░".repeat(16));
        assert_eq!(human::pre_gain_bar(-12.0, 16), "████████░░░░░░░░");
        assert_eq!(human::pre_gain_bar(-1.0, 16), "███████████████░");
        assert_eq!(human::pre_gain_bar(-2.0, 16), "███████████████░");
        assert_eq!(human::pre_gain_bar(f32::NAN, 16), "░".repeat(16));
        assert_eq!(human::pre_gain_bar(f32::NEG_INFINITY, 16), "░".repeat(16));
        assert_eq!(human::pre_gain_bar(-6.0, 0), "");
    }

    #[test]
    fn watch_line_uses_concise_chinese_fields_and_no_ansi() {
        let telemetry = codec::decode_telemetry(&telemetry_frame(0x1234, 0x00FF, 0x00A0, 10, 0))
            .expect("测试遥测帧必须可解码");
        let sample = WatchSample::new(12, 1_234, telemetry);
        let line = sample.to_human_line();
        assert!(!line.contains('\x1b'));
        assert!(!line.contains('\n'));
        assert!(line.starts_with("#0012"));
        assert!(line.contains("1.23s"));
        assert!(line.contains("VU 左=4660 右=255 综合=160"));
        assert!(line.contains("96.0 kHz"));
        assert!(line.contains("可能存在削波=否"));
        assert!(line.contains("BT=1"));
    }

    #[test]
    fn brightness_human_renderers_are_chinese_and_mention_scope() {
        let transport = MockTransport::new();
        transport.queue_frame(led_frame(0, 64, [0, 0, 0]));
        let mut backend = MockBackend::single_vendor(transport);
        let (code, stdout, stderr) = run_cli(
            &["mm3a-usb", "brightness", "set", "64", "--persist"],
            &mut backend,
        );
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stderr.is_empty());
        assert!(stdout.contains("已将亮度设为 64/255"));
        assert!(stdout.contains("已写入 Flash（持久化，重启后保留）"));
        assert!(stdout.contains("回读确认：64/255"));
        assert!(!stdout.contains("persist="));
    }

    #[test]
    fn print_all_help_lists_every_command_path_and_examples() {
        let mut output = Vec::new();
        crate::cli::print_all_help(&mut output).expect("生成全部帮助失败");
        let text = String::from_utf8(output).expect("帮助必须是 UTF-8");
        for needle in [
            "命令：mm3a-usb info",
            "命令：mm3a-usb status",
            "命令：mm3a-usb watch",
            "命令：mm3a-usb brightness get",
            "命令：mm3a-usb brightness set",
            "命令：mm3a-usb help-all",
            "--line",
            "--persist",
            "--interval-ms",
            "示例：",
            "mm3a-usb help",
        ] {
            assert!(text.contains(needle), "全部帮助缺少 `{needle}`：\n{text}");
        }
        assert!(
            !text.contains("Print this message"),
            "应隐藏 clap 内置 help 详情"
        );
    }
}
