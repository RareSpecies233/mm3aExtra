//! `mm3a-fw firmware verify`：静态门禁、从官方基线逐字节重建对照，以及显式 Unicorn 仿真。

use std::path::{Path, PathBuf};
use std::process::Command;

use mm3a_fot::{apply_patch_bundle, builtin_patch_bundle};
use serde::Serialize;
use serde_json::{Value, json};

use crate::error::FwError;
use crate::fetch::validate_official_125;
use crate::inspect::{SCHEMA_VERSION, inspect_bytes, read_image};
use crate::repo::{default_baseline_path, locate_repo_root, select_python};

#[derive(Debug, Clone, Serialize)]
pub struct VerifyReport {
    pub schema_version: u32,
    pub ok: bool,
    pub command: &'static str,
    pub file: String,
    pub size_bytes: usize,
    pub sha256: String,
    pub profile: String,
    pub requested_profile: Option<String>,
    pub classification: String,
    pub xres_silent_pack: bool,
    /// 只有完成对应 profile 的验证才为 true；未知 profile 仅做结构检查时为 false。
    pub verified: bool,
    /// `verified_stock` / `verified_static` / `verified_static_and_unicorn` / `structure_only_unverified`。
    pub verdict: String,
    pub checks: Value,
    pub unicorn: Value,
    pub notes: Vec<String>,
}

pub struct VerifyOptions {
    pub requested_profile: Option<String>,
    pub baseline: Option<PathBuf>,
    pub unicorn: bool,
}

fn tail(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = chars.len().saturating_sub(max_chars);
    chars[start..].iter().collect()
}

fn run_unicorn(repo_root: &Path, image: &Path, profile: &str, baseline: &Path) -> Value {
    let mini = profile == "v2-mini";
    let script_name = if mini {
        "mm3a_mini_unicorn_verify.py"
    } else {
        "mm3a_unicorn_verify.py"
    };
    let script = repo_root.join("firmware/tools").join(script_name);
    if !script.is_file() {
        return json!({
            "status": "skipped",
            "runner": script_name,
            "reason": format!("未找到仿真脚本 `{}`", script.display()),
        });
    }
    let python = select_python(repo_root);
    let image_abs = std::fs::canonicalize(image).unwrap_or_else(|_| image.to_path_buf());
    let baseline_abs = std::fs::canonicalize(baseline).unwrap_or_else(|_| baseline.to_path_buf());

    let mut command = Command::new(&python);
    if mini {
        command
            .arg(&script)
            .arg("--fot")
            .arg(&image_abs)
            .arg("--baseline")
            .arg(&baseline_abs)
            .arg("--json");
    } else {
        let firmware_dir = baseline_abs
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        command
            .arg(&script)
            .arg("--require-firmware")
            .arg("--firmware-dir")
            .arg(&firmware_dir)
            .arg("--patched-fot")
            .arg(&image_abs)
            .arg("--profile")
            .arg(profile);
    }
    command.current_dir(repo_root);
    if let Some(parent) = baseline_abs.parent() {
        command.env("MM3A_OFFICIAL_FW_DIR", parent);
    }
    command.env("PYTHONDONTWRITEBYTECODE", "1");

    match command.output() {
        Err(err) => json!({
            "status": "skipped",
            "runner": script_name,
            "reason": format!("无法启动 `{}`：{err}", python.display()),
        }),
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let exit_code = output.status.code();
            let status = if output.status.success() {
                "pass"
            } else if stdout.contains("[SKIP]") || stderr.contains("[SKIP]") {
                "skipped"
            } else {
                "fail"
            };
            json!({
                "status": status,
                "runner": script_name,
                "exit_code": exit_code,
                "stdout_tail": tail(&stdout, 1600),
                "stderr_tail": tail(&stderr, 1600),
            })
        }
    }
}

pub fn verify_file(path: &Path, options: &VerifyOptions) -> Result<VerifyReport, FwError> {
    let bytes = read_image(path)?;
    let label = path.display().to_string();
    let inspect = inspect_bytes(&label, &bytes)?;
    let detected = inspect.profile.clone();
    let requested = options.requested_profile.clone();

    if let Some(expected) = &requested
        && expected != &detected
    {
        return Err(FwError::build_verify(format!(
            "profile 不匹配：请求 `{expected}`，镜像实际识别为 `{detected}`"
        ))
        .with_details(json!({
            "requested_profile": expected,
            "detected_profile": detected,
            "sha256": inspect.sha256,
        })));
    }

    // 官方原厂镜像：由登记哈希 + 容器完整性判定，无补丁仿真用例。
    if inspect.classification == "stock" {
        let unicorn = if options.unicorn {
            json!({
                "status": "not_applicable",
                "reason": "原厂 1.2.5 镜像没有补丁 Unicorn 回归用例；验证依据为登记 SHA-256 与容器完整性",
            })
        } else {
            json!({ "status": "not_requested" })
        };
        return Ok(VerifyReport {
            schema_version: SCHEMA_VERSION,
            ok: true,
            command: "firmware verify",
            file: label,
            size_bytes: inspect.size_bytes,
            sha256: inspect.sha256.clone(),
            profile: detected.clone(),
            requested_profile: requested,
            classification: inspect.classification.clone(),
            xres_silent_pack: inspect.xres_silent_pack,
            verified: true,
            verdict: "verified_stock".to_owned(),
            checks: json!({
                "container_integrity": inspect.container.integrity_ok,
                "official_version": inspect.known_official_version,
                "sha256_registered_in_manifest": true,
                "functional_semantics": "not_run_stock",
            }),
            unicorn,
            notes: vec!["官方镜像按登记哈希与容器完整性验证；未运行任何设备交互。".to_owned()],
        });
    }

    // 未知 profile：只报告通用结构，不宣称功能正确。
    if inspect.classification == "unrecognized" {
        if options.unicorn {
            return Err(FwError::build_verify(
                "镜像 profile 未识别，无法运行功能性 Unicorn 验证（仅结构完整）",
            )
            .with_details(json!({
                "profile": "unknown",
                "container_integrity": inspect.container.integrity_ok,
                "sha256": inspect.sha256,
            })));
        }
        return Ok(VerifyReport {
            schema_version: SCHEMA_VERSION,
            ok: true,
            command: "firmware verify",
            file: label,
            size_bytes: inspect.size_bytes,
            sha256: inspect.sha256.clone(),
            profile: detected,
            requested_profile: requested,
            classification: inspect.classification.clone(),
            xres_silent_pack: inspect.xres_silent_pack,
            verified: false,
            verdict: "structure_only_unverified".to_owned(),
            checks: json!({
                "container_integrity": inspect.container.integrity_ok,
                "profile_recognition": false,
                "functional_verification": "not_run_unknown_profile",
            }),
            unicorn: json!({ "status": "not_requested" }),
            notes: vec![
                "未知 profile：容器完整性通过，但未做功能/补丁语义验证，不得据此宣称可安全刷写。"
                    .to_owned(),
            ],
        });
    }

    let repo_root = locate_repo_root();
    let baseline = options
        .baseline
        .clone()
        .unwrap_or_else(|| default_baseline_path(&repo_root));
    let baseline_bytes = read_image(&baseline).map_err(|err| {
        FwError::input(format!(
            "静态复核需要官方 1.2.5 基线；{}（可用 --baseline 指定）",
            err.message
        ))
    })?;
    validate_official_125(&baseline_bytes).map_err(|err| {
        FwError::new(err.kind, format!("官方基线无效：{}", err.message))
            .with_details(err.details.unwrap_or(Value::Null))
    })?;

    let bundle = builtin_patch_bundle(&detected, inspect.xres_silent_pack).map_err(|err| {
        FwError::build_verify(format!("无法为 `{detected}` 加载内嵌补丁包：{err}"))
    })?;
    let artifact = apply_patch_bundle(&baseline_bytes, &bundle).map_err(|err| {
        FwError::build_verify(format!("静态门禁失败：{err}")).with_details(json!({
            "profile": detected,
            "baseline": baseline.display().to_string(),
        }))
    })?;
    if artifact.fot_bytes != bytes {
        return Err(FwError::build_verify(format!(
            "镜像与从官方 1.2.5 + `{detected}` bundle 的逐字节重建结果不一致"
        ))
        .with_details(json!({
            "profile": detected,
            "expected_sha256": artifact.output_sha256,
            "actual_sha256": inspect.sha256,
            "note": "可能是未登记的自定义修改、不同构建器版本或 XRES 静音包标志不一致；拒绝宣称可复现",
        })));
    }

    let mut checks = json!({
        "container_integrity": inspect.container.integrity_ok,
        "profile_recognition": true,
        "baseline_is_official_1_2_5": true,
        "baseline_sha256": artifact.baseline_sha256,
        "static_gates": [
            "baseline_sha256_exact",
            "forbidden_command_guards",
            "code_caves_declared_zero_and_no_overlap",
            "expect_bytes_and_patch_chunk_validation",
            "repack_with_sector_and_aggregate_crc",
            "readback_and_immutable_sections",
        ],
        "applied_patch_count": bundle.patches.len(),
        "modified_xcod_bytes": artifact.modified_xcod_bytes,
        "xres_silent_pack": inspect.xres_silent_pack,
        "byte_identical_to_rust_rebuild": true,
        "expected_output_sha256": artifact.output_sha256,
        "output_size_bytes": artifact.fot_bytes.len(),
    });

    let unicorn = if options.unicorn {
        let result = run_unicorn(&repo_root, path, &detected, &baseline);
        let status = result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("fail");
        if status != "pass" {
            return Err(FwError::build_verify(format!(
                "Unicorn 仿真未通过（status={status}）；未把 skipped/fail 计为 pass"
            ))
            .with_details(json!({
                "profile": detected,
                "sha256": inspect.sha256,
                "static_checks": checks,
                "unicorn": result,
            })));
        }
        if let Some(map) = checks.as_object_mut() {
            map.insert(
                "unicorn_simulation".to_owned(),
                Value::String("pass".to_owned()),
            );
        }
        result
    } else {
        json!({ "status": "not_requested" })
    };
    let verified_with_unicorn =
        options.unicorn && unicorn.get("status").and_then(Value::as_str) == Some("pass");

    Ok(VerifyReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        command: "firmware verify",
        file: label,
        size_bytes: inspect.size_bytes,
        sha256: inspect.sha256.clone(),
        profile: detected,
        requested_profile: requested,
        classification: inspect.classification.clone(),
        xres_silent_pack: inspect.xres_silent_pack,
        verified: true,
        verdict: if verified_with_unicorn {
            "verified_static_and_unicorn".to_owned()
        } else {
            "verified_static".to_owned()
        },
        checks,
        unicorn,
        notes: vec![
            "静态验证仅覆盖文件与指令/数据布局；真实硬件、BLE 与官方 App 兼容性仍未在真机验证。"
                .to_owned(),
        ],
    })
}

pub fn render_human(report: &VerifyReport) -> String {
    format!(
        "file: {}\nsize: {} bytes\nsha256: {}\nprofile: {} ({})\nverified: {}\nverdict: {}\nchecks: {}\nunicorn: {}\nnotes:\n{}",
        report.file,
        report.size_bytes,
        report.sha256,
        report.profile,
        report.classification,
        report.verified,
        report.verdict,
        serde_json::to_string(&report.checks).unwrap_or_else(|_| "{}".to_owned()),
        serde_json::to_string(&report.unicorn).unwrap_or_else(|_| "{}".to_owned()),
        report
            .notes
            .iter()
            .map(|note| format!("  - {note}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}
