//! `mm3a-fw` 离线命令的集成测试。
//!
//! 需要官方 1.2.5 缓存的用例在缓存不存在时会显式打印 skip 并返回；
//! 设置 `MM3A_REQUIRE_FIRMWARE=1` 可把这些用例变成硬失败。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use mm3a_fot::{apply_patch_bundle, builtin_patch_bundle, repack_fot, sha256_hex, unpack_fot};
use mm3a_fw::diff::{compare_slices, diff_bytes};
use mm3a_fw::error::{ErrorKind, FwError};
use mm3a_fw::fetch::{
    EXPECTED_SHA256, EXPECTED_SIZE, OFFICIAL_FILENAME, fetch_official_impl, validate_official_125,
};
use mm3a_fw::inspect::{inspect_bytes, inspect_file};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <repo>/crates/mm3a-fw")
        .to_path_buf()
}

fn official_bytes() -> Option<Vec<u8>> {
    let path = repo_root().join("firmware-cache").join(OFFICIAL_FILENAME);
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

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let dir = std::env::temp_dir().join(format!("mm3a-fw-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mm3a-fw"))
}

#[test]
fn inspect_official_125_reports_stock_profile_and_digests() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    assert_eq!(bytes.len(), EXPECTED_SIZE);
    assert_eq!(sha256_hex(&bytes), EXPECTED_SHA256);

    let report = inspect_bytes("official", &bytes).unwrap();
    assert!(report.ok);
    assert_eq!(report.profile, "stock-1.2.5");
    assert_eq!(report.classification, "stock");
    assert!(report.recognized);
    assert_eq!(report.known_official_version.as_deref(), Some("1.2.5"));
    assert!(report.container.integrity_ok);
    assert_eq!(report.container.boot_tag, "QUEN");
    assert_eq!(report.container.rom_product_id, 0xC6A3_A868);
    assert_eq!(report.container.block_count, 1674);
    assert_eq!(report.decrypted.xres_entry_count, 163);
    assert_eq!(report.size_bytes, 857_088);
    assert!(!report.xres_silent_pack);
}

#[test]
fn inspect_recognizes_v2_lite_from_bytes_not_filename() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    let bundle = builtin_patch_bundle("v2-lite", false).unwrap();
    let artifact = apply_patch_bundle(&bytes, &bundle).unwrap();

    let report = inspect_bytes("renamed-stock.bin", &artifact.fot_bytes).unwrap();
    assert_eq!(report.profile, "v2-lite");
    assert_eq!(report.classification, "known_modified");
    assert!(report.recognized);
    assert!(report.known_official_version.is_none());
    assert_ne!(report.sha256, EXPECTED_SHA256);
    assert!(report.container.integrity_ok);
    assert_eq!(report.sha256, artifact.output_sha256);
}

#[test]
fn inspect_marks_valid_unknown_modification_as_unrecognized() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    let image = unpack_fot(&bytes).unwrap();
    let mut modified = image.xcod.clone();
    // 数据区单字节改动：容器仍合法，但不匹配任何已登记补丁包。
    modified[0x1000] ^= 0xFF;
    let unknown = repack_fot(&bytes, &modified, None).unwrap();

    let report = inspect_bytes("unknown", &unknown).unwrap();
    assert_eq!(report.profile, "unknown");
    assert_eq!(report.classification, "unrecognized");
    assert!(!report.recognized);
    assert!(report.known_official_version.is_none());
    assert!(report.container.integrity_ok);
}

#[test]
fn inspect_rejects_truncated_and_corrupted_images_as_integrity_errors() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    let truncated = inspect_bytes("truncated.fot", &bytes[..1024]).unwrap_err();
    assert_eq!(truncated.kind, ErrorKind::Integrity);
    assert_eq!(truncated.kind.exit_code(), 4);

    let mut corrupted = bytes.clone();
    corrupted[0x3000] ^= 0x01;
    let err = inspect_bytes("corrupted.fot", &corrupted).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Integrity);
    let details = err.details.expect("integrity error carries digest details");
    assert_eq!(details["size_bytes"], 857_088);
}

#[test]
fn diff_official_to_v2_lite_reports_ranges_caves_and_bundle_match() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    let bundle = builtin_patch_bundle("v2-lite", false).unwrap();
    let artifact = apply_patch_bundle(&bytes, &bundle).unwrap();

    let report = diff_bytes("stock", &bytes, "lite", &artifact.fot_bytes).unwrap();
    assert!(report.ok);
    assert!(!report.identical);
    assert!(!report.size_changed);
    assert_eq!(report.before.profile, "stock-1.2.5");
    assert_eq!(report.after.profile, "v2-lite");
    assert_eq!(report.xcod_modified_bytes, artifact.modified_xcod_bytes);
    assert_eq!(report.xres_modified_bytes, 0);
    assert!(!report.xres_changed);
    let total_range_bytes: usize = report.xcod_changed_ranges.iter().map(|r| r.length).sum();
    assert_eq!(total_range_bytes, report.xcod_modified_bytes);
    let total_cave_bytes: usize = report.touched_caves.iter().map(|c| c.changed_bytes).sum();
    assert!(!report.touched_caves.is_empty());
    // v2-lite：62 块共改 1,971 B；其中 1,825 B 在声明洞位内，146 B 是原地钩子（洞外）。
    assert_eq!(report.xcod_modified_bytes, 1971);
    assert_eq!(total_cave_bytes, 1825);
    assert_eq!(report.xcod_modified_bytes_outside_caves, 146);
    assert_eq!(
        total_cave_bytes + report.xcod_modified_bytes_outside_caves,
        report.xcod_modified_bytes
    );

    let lite = report
        .bundle_candidates
        .iter()
        .find(|c| c.profile == "v2-lite")
        .unwrap();
    assert_eq!(lite.expect_match_before, lite.total_chunks);
    assert_eq!(lite.patch_match_after, lite.total_chunks);
    assert!(lite.fully_applied);
    let full = report
        .bundle_candidates
        .iter()
        .find(|c| c.profile == "v2-full")
        .unwrap();
    assert!(!full.fully_applied);
}

#[test]
fn diff_self_is_identical_and_zero_changes() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    let report = diff_bytes("a", &bytes, "b", &bytes).unwrap();
    assert!(report.identical);
    assert!(!report.size_changed);
    assert_eq!(report.xcod_modified_bytes, 0);
    assert_eq!(report.xres_modified_bytes, 0);
    assert!(report.xcod_changed_ranges.is_empty());
    assert!(report.touched_caves.is_empty());
    for candidate in &report.bundle_candidates {
        assert_eq!(candidate.expect_match_before, candidate.total_chunks);
        assert!(!candidate.fully_applied);
    }
}

#[test]
fn diff_rejects_invalid_before_and_after_with_side_in_details() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    let garbage = vec![0_u8; 32];
    let before_err = diff_bytes("bad-before", &garbage, "ok", &bytes).unwrap_err();
    assert_eq!(before_err.kind, ErrorKind::Integrity);
    assert_eq!(before_err.details.unwrap()["path"], "bad-before");

    let after_err = diff_bytes("ok", &bytes, "bad-after", &garbage).unwrap_err();
    assert_eq!(after_err.kind, ErrorKind::Integrity);
    assert_eq!(after_err.details.unwrap()["path"], "bad-after");
}

#[test]
fn compare_slices_reports_contiguous_runs_and_length_tail() {
    let (count, ranges) = compare_slices(&[1, 2, 3, 4, 5], &[1, 9, 9, 4, 5, 6]);
    assert_eq!(count, 3);
    assert_eq!(ranges.len(), 2);
    assert_eq!((ranges[0].start, ranges[0].end_exclusive), (1, 3));
    assert_eq!((ranges[1].start, ranges[1].end_exclusive), (5, 6));
    let (count, ranges) = compare_slices(b"same", b"same");
    assert_eq!(count, 0);
    assert!(ranges.is_empty());
}

#[test]
fn fetch_impl_downloads_valid_official_bytes_then_reuses_cache() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    let dir = temp_dir("fetch-ok");
    let calls = AtomicUsize::new(0);
    let first = fetch_official_impl(&dir, false, |_url, temp_path| {
        calls.fetch_add(1, Ordering::SeqCst);
        fs::write(temp_path, &bytes).unwrap();
        Ok(())
    })
    .unwrap();
    assert!(first.downloaded);
    assert!(!first.reused);
    assert_eq!(first.sha256, EXPECTED_SHA256);
    assert_eq!(first.size_bytes, EXPECTED_SIZE);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let dest = dir.join(OFFICIAL_FILENAME);
    assert_eq!(fs::read(&dest).unwrap(), bytes);

    let second = fetch_official_impl(&dir, false, |_url, _temp| {
        panic!("有效缓存复用时不应调用下载器");
    })
    .unwrap();
    assert!(second.reused);
    assert!(!second.downloaded);
    assert_eq!(second.sha256, EXPECTED_SHA256);
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "临时文件必须清理");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fetch_impl_rejects_bad_download_and_leaves_no_destination() {
    let dir = temp_dir("fetch-bad");
    let err = validate_official_125(b"not a firmware").unwrap_err();
    assert_eq!(err.kind, ErrorKind::Integrity);
    assert_eq!(err.kind.exit_code(), 4);

    let result = fetch_official_impl(&dir, false, |_url, temp_path| {
        fs::write(temp_path, b"not a firmware").unwrap();
        Ok(())
    });
    let err = result.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Integrity);
    assert!(!dir.join(OFFICIAL_FILENAME).exists());
    let leftovers: Vec<_> = fs::read_dir(&dir).unwrap().filter_map(Result::ok).collect();
    assert!(leftovers.is_empty(), "失败的临时文件必须清理");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fetch_impl_refuses_to_overwrite_invalid_cache_without_force() {
    let dir = temp_dir("fetch-refuse");
    let dest = dir.join(OFFICIAL_FILENAME);
    fs::write(&dest, b"user data that is not official firmware").unwrap();
    let err = fetch_official_impl(&dir, false, |_url, _temp| {
        panic!("拒绝覆盖时不应调用下载器");
    })
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Integrity);
    assert_eq!(
        fs::read(&dest).unwrap(),
        b"user data that is not official firmware"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fetch_impl_force_failure_preserves_existing_valid_cache() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    let dir = temp_dir("fetch-force");
    fs::write(dir.join(OFFICIAL_FILENAME), &bytes).unwrap();
    let err = fetch_official_impl(&dir, true, |_url, temp_path| {
        fs::write(temp_path, b"corrupted re-download").unwrap();
        Ok(())
    })
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Integrity);
    assert_eq!(fs::read(dir.join(OFFICIAL_FILENAME)).unwrap(), bytes);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fetch_impl_maps_downloader_failure_to_network_exit_3() {
    let dir = temp_dir("fetch-net");
    let err = fetch_official_impl(&dir, false, |url, _temp| {
        Err(FwError::network(format!("simulated failure for {url}")))
    })
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Network);
    assert_eq!(err.kind.exit_code(), 3);
    assert!(!dir.join(OFFICIAL_FILENAME).exists());
    let leftovers: Vec<_> = fs::read_dir(&dir).unwrap().filter_map(Result::ok).collect();
    assert!(leftovers.is_empty());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cli_inspect_json_is_single_clean_object_and_missing_file_exits_2() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    let dir = temp_dir("cli");
    let firmware = dir.join("anything.phot");
    fs::write(&firmware, &bytes).unwrap();

    let output = cli()
        .args(["firmware", "inspect"])
        .arg(&firmware)
        .arg("--json")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "JSON 模式 stdout 只能有一行");
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["ok"], true);
    assert_eq!(value["command"], "firmware inspect");
    assert_eq!(value["profile"], "stock-1.2.5");
    assert!(output.stderr.is_empty());

    let missing = cli()
        .args(["firmware", "inspect", "/definitely/missing.fot", "--json"])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8(missing.stdout).unwrap()).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "input");
    assert_eq!(value["error"]["exit_code"], 2);
    assert_eq!(value["schema_version"], 1);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cli_diff_report_writes_json_file_and_usage_error_exits_1() {
    let Some(bytes) = official_bytes() else {
        return;
    };
    let dir = temp_dir("cli-diff");
    let stock = dir.join("stock.fot");
    fs::write(&stock, &bytes).unwrap();
    let bundle = builtin_patch_bundle("v2-lite", false).unwrap();
    let artifact = apply_patch_bundle(&bytes, &bundle).unwrap();
    let lite = dir.join("lite.fot");
    fs::write(&lite, &artifact.fot_bytes).unwrap();
    let report_path = dir.join("out").join("diff.json");

    let output = cli()
        .args(["firmware", "diff"])
        .arg(&stock)
        .arg(&lite)
        .args(["--json", "--report"])
        .arg(&report_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let stdout: serde_json::Value =
        serde_json::from_str(&String::from_utf8(output.stdout).unwrap()).unwrap();
    assert_eq!(stdout["after"]["profile"], "v2-lite");
    let from_file: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(stdout, from_file);

    let usage = cli()
        .args(["firmware", "inspect", "--no-such-flag", "--json"])
        .output()
        .unwrap();
    assert_eq!(usage.status.code(), Some(1));
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8(usage.stdout).unwrap()).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "usage");
    assert_eq!(value["error"]["exit_code"], 1);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn inspect_file_read_error_is_input_kind() {
    let err = inspect_file(Path::new("/definitely/not/here.fot")).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Input);
    assert_eq!(err.kind.exit_code(), 2);
}
