//! 比较两个 `.fot`：容器摘要、明文 `XCOD`/`XRES` 变化区间与 profile 锚点对照。

use std::fs;
use std::path::Path;

use mm3a_fot::{
    baseline_manifest, builtin_patch_bundle, detect_fot_profile_from_bytes, known_official_version,
    sha256_hex, unpack_fot,
};
use serde::Serialize;
use serde_json::json;

use crate::error::FwError;
use crate::inspect::{SCHEMA_VERSION, read_image};

#[derive(Debug, Clone, Serialize)]
pub struct ImageIdentity {
    pub path: String,
    pub size_bytes: usize,
    pub sha256: String,
    pub profile: String,
    pub known_official_version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ByteRange {
    pub start: usize,
    pub end_exclusive: usize,
    pub length: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TouchedCave {
    pub id: String,
    pub start: usize,
    pub end_exclusive: usize,
    pub changed_bytes: usize,
}

/// 某内置补丁包与前后镜像的锚点匹配情况（仅作审阅线索，不构成安全结论）。
#[derive(Debug, Clone, Serialize)]
pub struct BundleMatch {
    pub profile: String,
    pub total_chunks: usize,
    pub expect_match_before: usize,
    pub patch_match_after: usize,
    pub fully_applied: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SectionChanges {
    pub boot_header: bool,
    pub boot_loader: bool,
    pub info_block: bool,
    pub region_table: bool,
    pub boot_page: bool,
    pub xcod: bool,
    pub xres: bool,
    pub xres_padded: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffReport {
    pub schema_version: u32,
    pub ok: bool,
    pub command: &'static str,
    pub before: ImageIdentity,
    pub after: ImageIdentity,
    pub identical: bool,
    pub size_changed: bool,
    pub xcod_changed: bool,
    pub xres_changed: bool,
    pub xcod_modified_bytes: usize,
    pub xres_modified_bytes: usize,
    /// `XCOD` 实际改动中不落在任何已声明代码洞（`codeCaves`）内的字节数；
    /// 原地钩子补丁会出现在这里，不能仅凭洞内统计宣称全部改动已归类。
    pub xcod_modified_bytes_outside_caves: usize,
    pub xcod_changed_ranges: Vec<ByteRange>,
    pub xres_changed_ranges: Vec<ByteRange>,
    pub touched_caves: Vec<TouchedCave>,
    pub bundle_candidates: Vec<BundleMatch>,
    pub container_sections_changed: SectionChanges,
    pub notes: Vec<String>,
}

fn detect_profile(bytes: &[u8], raw_sha256: &str) -> Result<String, FwError> {
    if let Some(version) = known_official_version(raw_sha256) {
        return Ok(format!("stock-{version}"));
    }
    let (detected, _silent) = detect_fot_profile_from_bytes(bytes)
        .map_err(|err| FwError::integrity(format!("profile 识别失败：{err}")))?;
    Ok(detected.unwrap_or("unknown").to_owned())
}

/// 逐字节比较两个切片，返回差异字节数与连续变化区间。
pub fn compare_slices(before: &[u8], after: &[u8]) -> (usize, Vec<ByteRange>) {
    let max_len = before.len().max(after.len());
    let mut changed = 0_usize;
    let mut ranges = Vec::new();
    let mut run_start: Option<usize> = None;
    for idx in 0..max_len {
        let differs = before.get(idx) != after.get(idx);
        if differs {
            changed += 1;
            if run_start.is_none() {
                run_start = Some(idx);
            }
        } else if let Some(start) = run_start.take() {
            ranges.push(ByteRange {
                start,
                end_exclusive: idx,
                length: idx - start,
            });
        }
    }
    if let Some(start) = run_start {
        ranges.push(ByteRange {
            start,
            end_exclusive: max_len,
            length: max_len - start,
        });
    }
    (changed, ranges)
}

pub fn diff_bytes(
    before_label: &str,
    before_bytes: &[u8],
    after_label: &str,
    after_bytes: &[u8],
) -> Result<DiffReport, FwError> {
    let before_sha = sha256_hex(before_bytes);
    let after_sha = sha256_hex(after_bytes);
    let before_img = unpack_fot(before_bytes).map_err(|err| {
        FwError::integrity(format!("before 镜像无效：{err}")).with_details(json!({
            "path": before_label,
            "sha256": before_sha,
        }))
    })?;
    let after_img = unpack_fot(after_bytes).map_err(|err| {
        FwError::integrity(format!("after 镜像无效：{err}")).with_details(json!({
            "path": after_label,
            "sha256": after_sha,
        }))
    })?;

    let before_profile = detect_profile(before_bytes, &before_sha)?;
    let after_profile = detect_profile(after_bytes, &after_sha)?;

    let (xcod_modified_bytes, xcod_changed_ranges) =
        compare_slices(&before_img.xcod, &after_img.xcod);
    let (xres_modified_bytes, xres_changed_ranges) =
        compare_slices(&before_img.xres, &after_img.xres);

    let manifest = baseline_manifest()
        .map_err(|err| FwError::build_verify(format!("内嵌基线台账不可用：{err}")))?;
    let mut touched_caves = Vec::new();
    let mut changed_inside_caves = 0_usize;
    for cave in &manifest.code_caves {
        let Ok((start, end_inclusive)) = cave.xcod_range() else {
            continue;
        };
        let end_exclusive = end_inclusive + 1;
        let mut inside = 0_usize;
        for range in &xcod_changed_ranges {
            let lo = range.start.max(start);
            let hi = range.end_exclusive.min(end_exclusive);
            if hi > lo {
                inside += hi - lo;
            }
        }
        if inside > 0 {
            changed_inside_caves += inside;
            touched_caves.push(TouchedCave {
                id: cave.id.clone(),
                start,
                end_exclusive,
                changed_bytes: inside,
            });
        }
    }
    let xcod_modified_bytes_outside_caves =
        xcod_modified_bytes.saturating_sub(changed_inside_caves);

    let mut bundle_candidates = Vec::new();
    for profile in manifest.nvram_layout.profile_ids.values() {
        let Ok(bundle) = builtin_patch_bundle(profile, false) else {
            continue;
        };
        let mut expect_match_before = 0_usize;
        let mut patch_match_after = 0_usize;
        for chunk in &bundle.patches {
            let start = chunk.xcod_offset as usize;
            if let Some(slice) = before_img
                .xcod
                .get(start..start.saturating_add(chunk.expect_bytes.len()))
                && slice == chunk.expect_bytes.as_slice()
            {
                expect_match_before += 1;
            }
            if let Some(slice) = after_img
                .xcod
                .get(start..start.saturating_add(chunk.patch_bytes.len()))
                && slice == chunk.patch_bytes.as_slice()
            {
                patch_match_after += 1;
            }
        }
        let total_chunks = bundle.patches.len();
        bundle_candidates.push(BundleMatch {
            profile: profile.clone(),
            total_chunks,
            expect_match_before,
            patch_match_after,
            fully_applied: total_chunks > 0
                && expect_match_before == total_chunks
                && patch_match_after == total_chunks,
        });
    }

    let container_sections_changed = SectionChanges {
        boot_header: before_img.boot_header != after_img.boot_header,
        boot_loader: before_img.boot_loader != after_img.boot_loader,
        info_block: before_img.info_block != after_img.info_block,
        region_table: before_img.region_table != after_img.region_table,
        boot_page: before_img.boot_page != after_img.boot_page,
        xcod: before_img.xcod != after_img.xcod,
        xres: before_img.xres != after_img.xres,
        xres_padded: before_img.xres_padded != after_img.xres_padded,
    };

    let mut notes = Vec::new();
    if before_profile == "unknown" || after_profile == "unknown" {
        notes.push("至少一侧是未识别镜像：仅报告通用结构与差异，不宣称功能正确。".to_owned());
    }
    if xcod_changed_ranges.len() > 1 {
        notes.push("XCOD 存在多个不连续变化区间，请结合 touched_caves 审阅。".to_owned());
    }
    notes.push("差异本身不构成安全、相容或可刷写结论；刷写前必须完成 verify。".to_owned());

    Ok(DiffReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        command: "firmware diff",
        before: ImageIdentity {
            path: before_label.to_owned(),
            size_bytes: before_bytes.len(),
            sha256: before_sha,
            profile: before_profile.clone(),
            known_official_version: known_official_version(&before_img.fot_sha256)
                .map(ToOwned::to_owned),
        },
        after: ImageIdentity {
            path: after_label.to_owned(),
            size_bytes: after_bytes.len(),
            sha256: after_sha,
            profile: after_profile.clone(),
            known_official_version: known_official_version(&after_img.fot_sha256)
                .map(ToOwned::to_owned),
        },
        identical: before_bytes == after_bytes,
        size_changed: before_bytes.len() != after_bytes.len(),
        xcod_changed: xcod_modified_bytes > 0,
        xres_changed: xres_modified_bytes > 0,
        xcod_modified_bytes,
        xres_modified_bytes,
        xcod_modified_bytes_outside_caves,
        xcod_changed_ranges,
        xres_changed_ranges,
        touched_caves,
        bundle_candidates,
        container_sections_changed,
        notes,
    })
}

pub fn diff_files(before: &Path, after: &Path) -> Result<DiffReport, FwError> {
    let before_bytes = read_image(before)?;
    let after_bytes = read_image(after)?;
    diff_bytes(
        &before.display().to_string(),
        &before_bytes,
        &after.display().to_string(),
        &after_bytes,
    )
}

/// 将报告写入 `--report` 指定路径（父目录自动创建，UTF-8 JSON + 末尾换行）。
pub fn write_report(path: &Path, report: &DiffReport) -> Result<(), FwError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            FwError::input(format!("无法创建报告目录 `{}`：{err}", parent.display()))
        })?;
    }
    let mut text = serde_json::to_string_pretty(report)
        .map_err(|err| FwError::input(format!("无法序列化差异报告：{err}")))?;
    text.push('\n');
    fs::write(path, text)
        .map_err(|err| FwError::input(format!("无法写入差异报告 `{}`：{err}", path.display())))
}

pub fn render_human(report: &DiffReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "before: {} size={} sha256={} profile={}\n",
        report.before.path, report.before.size_bytes, report.before.sha256, report.before.profile
    ));
    out.push_str(&format!(
        "after: {} size={} sha256={} profile={}\n",
        report.after.path, report.after.size_bytes, report.after.sha256, report.after.profile
    ));
    out.push_str(&format!("identical: {}\n", report.identical));
    out.push_str(&format!(
        "XCOD: changed={} modified_bytes={} ranges={}\n",
        report.xcod_changed,
        report.xcod_modified_bytes,
        report.xcod_changed_ranges.len()
    ));
    for range in &report.xcod_changed_ranges {
        out.push_str(&format!(
            "  0x{:06X}..0x{:06X} ({} bytes)\n",
            range.start, range.end_exclusive, range.length
        ));
    }
    out.push_str(&format!(
        "XRES: changed={} modified_bytes={} ranges={}\n",
        report.xres_changed,
        report.xres_modified_bytes,
        report.xres_changed_ranges.len()
    ));
    if report.touched_caves.is_empty() {
        out.push_str("touched_caves: none\n");
    } else {
        let parts: Vec<String> = report
            .touched_caves
            .iter()
            .map(|cave| format!("{} ({} B)", cave.id, cave.changed_bytes))
            .collect();
        out.push_str(&format!("touched_caves: {}\n", parts.join(", ")));
    }
    out.push_str(&format!(
        "xcod_modified_bytes_outside_caves: {}\n",
        report.xcod_modified_bytes_outside_caves
    ));
    out.push_str("bundle_candidates:\n");
    for candidate in &report.bundle_candidates {
        out.push_str(&format!(
            "  {}: expect_before={}/{}, patch_after={}/{}, fully_applied={}\n",
            candidate.profile,
            candidate.expect_match_before,
            candidate.total_chunks,
            candidate.patch_match_after,
            candidate.total_chunks,
            candidate.fully_applied
        ));
    }
    let sections = &report.container_sections_changed;
    out.push_str(&format!(
        "container_sections_changed: boot_header={} boot_loader={} info_block={} region_table={} boot_page={} xcod={} xres={} xres_padded={}\n",
        sections.boot_header,
        sections.boot_loader,
        sections.info_block,
        sections.region_table,
        sections.boot_page,
        sections.xcod,
        sections.xres,
        sections.xres_padded
    ));
    for note in &report.notes {
        out.push_str(&format!("note: {note}\n"));
    }
    out
}
