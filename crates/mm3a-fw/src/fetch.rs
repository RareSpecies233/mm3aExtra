//! 获取官方 1.2.5 `.fot` 并严格校验；默认只缓存到本地 `firmware-cache/`。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use mm3a_fot::{baseline_manifest, sha256_hex};
use serde::Serialize;
use serde_json::json;

use crate::error::FwError;
use crate::inspect::{SCHEMA_VERSION, inspect_bytes};

pub const OFFICIAL_VERSION: &str = "1.2.5";
pub const OFFICIAL_FILENAME: &str = "MM3A-1.2.5.fot";
pub const OFFICIAL_URL: &str =
    "https://cdn.moondroplab.tech/ota-config-file/SUt5OPW3Gc9Ami4Xk2Kr6.fot";
pub const EXPECTED_SIZE: usize = 857_088;
pub const EXPECTED_SHA256: &str =
    "e5e65eb57442ca1118b0a94057cb71356153391c5880666329cc04fe9c74a95e";
pub const EXPECTED_BOOT_TAG: &str = "QUEN";
pub const EXPECTED_ROM_PRODUCT_ID: u32 = 0xC6A3_A868;

#[derive(Debug, Clone, Serialize)]
pub struct FetchReport {
    pub schema_version: u32,
    pub ok: bool,
    pub command: &'static str,
    pub version: String,
    pub url: String,
    pub path: String,
    /// 复用了已存在且校验通过的缓存。
    pub reused: bool,
    /// 本次发起了下载并落盘。
    pub downloaded: bool,
    pub size_bytes: usize,
    pub sha256: String,
    pub boot_tag: String,
    pub rom_product_id: String,
    pub profile: String,
    pub integrity_ok: bool,
    pub checks: Vec<String>,
}

fn manifest_expectation(version: &str) -> Result<(usize, String), FwError> {
    let manifest = baseline_manifest()
        .map_err(|err| FwError::build_verify(format!("内嵌基线台账不可用：{err}")))?;
    let entry = manifest
        .firmware_versions
        .iter()
        .find(|entry| entry.version == version)
        .ok_or_else(|| {
            FwError::input(format!(
                "manifest.json 未登记官方版本 `{version}`；不会自动下载未知版本"
            ))
        })?;
    Ok((entry.size_bytes, entry.sha256.clone()))
}

/// 校验给定字节是否正是官方 1.2.5：大小、SHA-256、容器完整性、Boot Tag、ROM Product ID。
pub fn validate_official_125(bytes: &[u8]) -> Result<FetchReport, FwError> {
    let (expected_size, expected_sha) = manifest_expectation(OFFICIAL_VERSION)?;
    if expected_size != EXPECTED_SIZE || !expected_sha.eq_ignore_ascii_case(EXPECTED_SHA256) {
        return Err(FwError::build_verify(
            "内嵌基线台账中 1.2.5 的大小/哈希与工具内置常量不一致",
        ));
    }
    let actual_sha = sha256_hex(bytes);
    if bytes.len() != EXPECTED_SIZE {
        return Err(FwError::integrity(format!(
            "官方 1.2.5 大小错误：实际 {} 字节，期望 {} 字节",
            bytes.len(),
            EXPECTED_SIZE
        ))
        .with_details(json!({ "size_bytes": bytes.len(), "sha256": actual_sha })));
    }
    if !actual_sha.eq_ignore_ascii_case(EXPECTED_SHA256) {
        return Err(
            FwError::integrity(format!("官方 1.2.5 SHA-256 不匹配：实际 {actual_sha}"))
                .with_details(json!({ "size_bytes": bytes.len(), "sha256": actual_sha })),
        );
    }
    let inspect = inspect_bytes("<official-1.2.5>", bytes).map_err(|err| {
        FwError::integrity(format!("下载内容容器校验失败：{}", err.message))
            .with_details(json!({ "size_bytes": bytes.len(), "sha256": actual_sha }))
    })?;
    if inspect.container.boot_tag != EXPECTED_BOOT_TAG {
        return Err(FwError::integrity(format!(
            "Boot Tag 错误：实际 `{}`，期望 `{EXPECTED_BOOT_TAG}`",
            inspect.container.boot_tag
        )));
    }
    if inspect.container.rom_product_id != EXPECTED_ROM_PRODUCT_ID {
        return Err(FwError::integrity(format!(
            "ROM Product ID 错误：实际 0x{:08X}，期望 0x{EXPECTED_ROM_PRODUCT_ID:08X}",
            inspect.container.rom_product_id
        )));
    }
    if inspect.known_official_version.as_deref() != Some(OFFICIAL_VERSION) {
        return Err(FwError::integrity(format!(
            "容器 profile 识别结果不是官方 {OFFICIAL_VERSION}：{}",
            inspect.profile
        )));
    }

    Ok(FetchReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        command: "firmware fetch",
        version: OFFICIAL_VERSION.to_owned(),
        url: OFFICIAL_URL.to_owned(),
        path: String::new(),
        reused: false,
        downloaded: false,
        size_bytes: bytes.len(),
        sha256: actual_sha,
        boot_tag: inspect.container.boot_tag.clone(),
        rom_product_id: format!("0x{:08X}", inspect.container.rom_product_id),
        profile: inspect.profile.clone(),
        integrity_ok: inspect.container.integrity_ok,
        checks: vec![
            "size".to_owned(),
            "sha256".to_owned(),
            "container_integrity".to_owned(),
            "boot_tag".to_owned(),
            "rom_product_id".to_owned(),
            "official_version".to_owned(),
        ],
    })
}

fn is_valid_cache(path: &Path) -> Result<Option<FetchReport>, FwError> {
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(path)
        .map_err(|err| FwError::input(format!("无法读取现有缓存 `{}`：{err}", path.display())))?;
    validate_official_125(&bytes).map(Some)
}

fn temp_path_for(destination: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(OFFICIAL_FILENAME);
    destination.with_file_name(format!(".{name}.{}.{nanos}.tmp", std::process::id()))
}

fn download_with_curl(url: &str, temp_path: &Path) -> Result<(), FwError> {
    let output = Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--max-time",
            "180",
            "--user-agent",
            "mm3aExtra-fw/0.1",
            "--output",
        ])
        .arg(temp_path)
        .arg(url)
        .output()
        .map_err(|err| FwError::network(format!("无法启动 curl 下载 `{url}`：{err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(FwError::network(format!(
            "下载失败（curl 退出码 {:?}）：{}",
            output.status.code(),
            stderr.trim()
        ))
        .with_details(json!({ "url": url, "curl_status": output.status.code() })));
    }
    Ok(())
}

/// 可注入下载器的获取流程；测试用假下载器固定行为，不访问网络。
pub fn fetch_official_impl<F>(
    output_dir: &Path,
    force: bool,
    download: F,
) -> Result<FetchReport, FwError>
where
    F: FnOnce(&str, &Path) -> Result<(), FwError>,
{
    let destination = output_dir.join(OFFICIAL_FILENAME);

    if destination.exists() && !force {
        // 已存在但不是官方 1.2.5：拒绝覆盖，避免毁掉用户缓存/自定义镜像。
        return match is_valid_cache(&destination)? {
            Some(mut report) => {
                report.path = destination.display().to_string();
                report.reused = true;
                report.downloaded = false;
                Ok(report)
            }
            None => Err(FwError::integrity(format!(
                "现有缓存 `{}` 不是有效的官方 {OFFICIAL_VERSION}；拒绝覆盖（如确需重下请加 --force）",
                destination.display()
            ))),
        };
    }

    fs::create_dir_all(output_dir).map_err(|err| {
        FwError::input(format!(
            "无法创建输出目录 `{}`：{err}",
            output_dir.display()
        ))
    })?;
    let temp_path = temp_path_for(&destination);
    // 先创建空临时文件并立即关闭，后续由下载器覆盖写入。
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .and_then(|mut file| file.write_all(&[]))
        .map_err(|err| FwError::input(format!("无法创建临时文件：{err}")))?;

    let result = (|| -> Result<FetchReport, FwError> {
        download(OFFICIAL_URL, &temp_path)?;
        let bytes = fs::read(&temp_path)
            .map_err(|err| FwError::network(format!("下载完成但无法读取临时文件：{err}")))?;
        let mut report = validate_official_125(&bytes).map_err(|err| {
            FwError::new(err.kind, format!("下载内容校验失败：{}", err.message))
                .with_details(err.details.unwrap_or_else(|| json!({})))
        })?;
        fs::rename(&temp_path, &destination).map_err(|err| {
            FwError::input(format!(
                "无法把校验后的镜像移动到 `{}`：{err}",
                destination.display()
            ))
        })?;
        report.path = destination.display().to_string();
        report.reused = false;
        report.downloaded = true;
        Ok(report)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

/// 默认输出目录：`MM3A_FIRMWARE_CACHE` 环境变量优先，否则为当前目录下 `firmware-cache`。
pub fn default_output_dir() -> PathBuf {
    std::env::var_os("MM3A_FIRMWARE_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("firmware-cache"))
}

/// 从官方 CDN 获取或复用官方 1.2.5 镜像。只写本地文件，不接触任何设备。
pub fn fetch_official(output_dir: &Path, force: bool) -> Result<FetchReport, FwError> {
    fetch_official_impl(output_dir, force, download_with_curl)
}

pub fn render_human(report: &FetchReport) -> String {
    let state = if report.reused {
        "reused existing verified cache"
    } else {
        "downloaded and verified"
    };
    format!(
        "version: {}\nurl: {}\npath: {}\nstate: {}\nsize: {} bytes\nsha256: {}\nboot_tag: {}\nrom_product_id: {}\nprofile: {}\nintegrity_ok: {}\nchecks: {}\n",
        report.version,
        report.url,
        report.path,
        state,
        report.size_bytes,
        report.sha256,
        report.boot_tag,
        report.rom_product_id,
        report.profile,
        report.integrity_ok,
        report.checks.join(", ")
    )
}
