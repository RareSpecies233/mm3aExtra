//! 只读检查 `.fot` 容器并识别已知 profile。

use std::fs;
use std::path::Path;

use mm3a_fot::{
    FotInspection, baseline_manifest, detect_fot_profile_from_bytes, inspect_fot,
    known_official_version, sha256_hex, unpack_fot,
};
use serde::Serialize;
use serde_json::json;

use crate::error::FwError;

pub const SCHEMA_VERSION: u32 = 1;

/// 解密后 `XCOD`/`XRES` 的摘要。
#[derive(Debug, Clone, Serialize)]
pub struct DecryptedDigest {
    pub xcod_sha256: String,
    pub xcod_size: usize,
    pub xres_sha256: String,
    pub xres_size: usize,
    pub xres_entry_count: usize,
}

/// `mm3a-fw firmware inspect --json` 的完整报告。
#[derive(Debug, Clone, Serialize)]
pub struct InspectReport {
    pub schema_version: u32,
    pub ok: bool,
    pub command: &'static str,
    pub path: String,
    pub size_bytes: usize,
    pub sha256: String,
    /// 例如 `stock-1.2.5`、`v2-lite`、`v2-mini` 或 `unknown`。
    pub profile: String,
    /// `stock` / `known_modified` / `unrecognized`。
    pub classification: String,
    pub recognized: bool,
    pub known_official_version: Option<String>,
    pub xres_silent_pack: bool,
    pub container: FotInspection,
    pub decrypted: DecryptedDigest,
}

/// 读取文件；I/O 失败归类为输入错误（退出码 2）。
pub fn read_image(path: &Path) -> Result<Vec<u8>, FwError> {
    fs::read(path).map_err(|err| {
        FwError::input(format!("无法读取镜像 `{}`：{err}", path.display()))
            .with_details(json!({ "path": path.display().to_string() }))
    })
}

/// 对任意容器字节做只读检查；未知修改版也返回结构信息而不拒绝读取。
pub fn inspect_bytes(path_label: &str, bytes: &[u8]) -> Result<InspectReport, FwError> {
    let raw_sha256 = sha256_hex(bytes);
    let raw_size = bytes.len();
    let container = inspect_fot(bytes).map_err(|err| {
        FwError::integrity(format!("镜像完整性/格式校验失败：{err}")).with_details(json!({
            "path": path_label,
            "size_bytes": raw_size,
            "sha256": raw_sha256,
        }))
    })?;
    let image = unpack_fot(bytes).map_err(|err| {
        FwError::integrity(format!("镜像解密失败：{err}")).with_details(json!({
            "path": path_label,
            "size_bytes": raw_size,
            "sha256": raw_sha256,
        }))
    })?;

    let known = known_official_version(&container.fot_sha256).map(ToOwned::to_owned);
    let (detected, xres_silent_pack) = detect_fot_profile_from_bytes(bytes).map_err(|err| {
        FwError::integrity(format!("profile 识别失败：{err}")).with_details(json!({
            "path": path_label,
            "size_bytes": raw_size,
            "sha256": raw_sha256,
        }))
    })?;

    let profile = if let Some(version) = &known {
        format!("stock-{version}")
    } else if let Some(profile) = detected {
        profile.to_owned()
    } else {
        "unknown".to_owned()
    };
    let classification = if known.is_some() {
        "stock"
    } else if detected.is_some() {
        "known_modified"
    } else {
        "unrecognized"
    };

    let decrypted = DecryptedDigest {
        xcod_sha256: sha256_hex(&image.xcod),
        xcod_size: image.xcod.len(),
        xres_sha256: sha256_hex(&image.xres),
        xres_size: image.xres.len(),
        xres_entry_count: container.xres_entry_count.unwrap_or(0),
    };

    Ok(InspectReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        command: "firmware inspect",
        path: path_label.to_owned(),
        size_bytes: raw_size,
        sha256: raw_sha256,
        profile,
        classification: classification.to_owned(),
        recognized: known.is_some() || detected.is_some(),
        known_official_version: known,
        xres_silent_pack,
        container,
        decrypted,
    })
}

/// 读取并检查一个 `.fot` 文件。
pub fn inspect_file(path: &Path) -> Result<InspectReport, FwError> {
    let bytes = read_image(path)?;
    inspect_bytes(&path.display().to_string(), &bytes)
}

pub fn render_human(report: &InspectReport) -> String {
    let mut out = String::new();
    out.push_str(&format!("file: {}\n", report.path));
    out.push_str(&format!("size: {} bytes\n", report.size_bytes));
    out.push_str(&format!("sha256: {}\n", report.sha256));
    out.push_str(&format!(
        "profile: {} ({}, recognized={})\n",
        report.profile, report.classification, report.recognized
    ));
    out.push_str(&format!(
        "container: integrity_ok={}, blocks={}, boot_tag={}, rom_product_id=0x{:08X}\n",
        report.container.integrity_ok,
        report.container.block_count,
        report.container.boot_tag,
        report.container.rom_product_id
    ));
    for region in &report.container.regions {
        out.push_str(&format!(
            "region {}: flash_addr=0x{:08X}, size={}, sha256={}\n",
            region.name, region.flash_addr, region.size, region.sha256
        ));
    }
    out.push_str(&format!(
        "decrypted XCOD: size={}, sha256={}\n",
        report.decrypted.xcod_size, report.decrypted.xcod_sha256
    ));
    out.push_str(&format!(
        "decrypted XRES: size={}, entries={}, sha256={}\n",
        report.decrypted.xres_size, report.decrypted.xres_entry_count, report.decrypted.xres_sha256
    ));
    out.push_str(&format!("xres_silent_pack: {}\n", report.xres_silent_pack));
    // 读取一次性嵌入的基线台账，确认 manifest 自身可用；不据此宣称镜像安全。
    if let Ok(manifest) = baseline_manifest() {
        out.push_str(&format!(
            "baseline_manifest: schema={}, patch_baseline={}\n",
            manifest.schema_version, manifest.current_patch_baseline
        ));
    }
    out
}
