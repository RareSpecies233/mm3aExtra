//! 调用自有的声明式 RV32IMC 构建器生成修改版 `.fot`，并用内嵌 bundle 做逐字节复核。

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use mm3a_fot::{apply_patch_bundle, builtin_patch_bundle, sha256_hex};
use serde::Serialize;
use serde_json::{Value, json};

use crate::error::FwError;
use crate::fetch::validate_official_125;
use crate::inspect::{SCHEMA_VERSION, inspect_bytes, read_image};
use crate::repo::{augmented_path, locate_repo_root, select_python};

#[derive(Debug, Clone, Serialize)]
pub struct BuildReport {
    pub schema_version: u32,
    pub ok: bool,
    pub command: &'static str,
    pub profile: String,
    pub v2_profile_id: u8,
    pub profile_source: String,
    pub inheritance_chain: Vec<String>,
    pub baseline_path: String,
    pub baseline_sha256: String,
    pub output_path: String,
    pub output_sha256: String,
    pub output_size_bytes: usize,
    pub manifest_path: String,
    pub applied_patch_count: usize,
    pub total_changed_bytes: usize,
    pub xres_silent_pack: bool,
    /// `byte_identical` 表示 Rust 内嵌 bundle 重建结果与构建器产物逐字节一致；
    /// `not_embedded_custom_profile` 表示该 TOML 未内嵌（只完成构建器自身门禁与容器检查）。
    pub static_reproduction: String,
    pub static_verified: bool,
    pub checks: Vec<String>,
}

fn absolute_normalized(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                out.push(component.as_os_str());
            }
        }
    }
    out
}

/// 仓库跟踪区内的构建产物只允许落到 `artifacts/` 或 `firmware-cache/`；仓库外路径不受限。
fn ensure_artifact_location(path: &Path, repo_root: &Path) -> Result<(), FwError> {
    let candidate = absolute_normalized(path);
    let root = std::fs::canonicalize(repo_root).unwrap_or_else(|_| absolute_normalized(repo_root));
    if let Ok(relative) = candidate.strip_prefix(&root) {
        let first = relative.components().next().and_then(|c| match c {
            Component::Normal(name) => name.to_str(),
            _ => None,
        });
        if !matches!(first, Some("artifacts" | "firmware-cache")) {
            return Err(FwError::input(format!(
                "为保护 Git 跟踪区，仓库内构建产物只能写入 artifacts/ 或 firmware-cache/；拒绝 `{}`",
                candidate.display()
            )));
        }
    }
    Ok(())
}

fn resolve_profile_arg(repo_root: &Path, profile_arg: &str) -> PathBuf {
    let is_path =
        profile_arg.ends_with(".toml") || profile_arg.contains('/') || profile_arg.contains('\\');
    if is_path {
        let candidate = PathBuf::from(profile_arg);
        if candidate.is_absolute() {
            candidate
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(candidate)
        }
    } else {
        repo_root
            .join("firmware")
            .join("patches")
            .join("profiles")
            .join(format!("{profile_arg}.toml"))
    }
}

fn required_str<'a>(manifest: &'a Value, key: &str) -> Result<&'a str, FwError> {
    manifest
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| FwError::build_verify(format!("构建器审计清单缺少字符串字段 `{key}`")))
}

fn required_usize(manifest: &Value, key: &str) -> Result<usize, FwError> {
    manifest
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| FwError::build_verify(format!("构建器审计清单缺少整数字段 `{key}`")))
}

/// 构建 `profile_arg`（名称或自定义 TOML 路径）并做构建后复验。
pub fn build_firmware(
    profile_arg: &str,
    baseline: &Path,
    output: &Path,
    manifest_out: Option<&Path>,
    xres_silent_pack: bool,
    force: bool,
) -> Result<BuildReport, FwError> {
    let repo_root = locate_repo_root();
    let profile_path = resolve_profile_arg(&repo_root, profile_arg);
    if !profile_path.is_file() {
        return Err(FwError::input(format!(
            "未找到 profile 定义 `{}`",
            profile_path.display()
        )));
    }
    let baseline_bytes = read_image(baseline)?;
    validate_official_125(&baseline_bytes).map_err(|err| {
        FwError::new(
            err.kind,
            format!("基线不是有效的官方 1.2.5：{}", err.message),
        )
        .with_details(err.details.unwrap_or(Value::Null))
    })?;

    let out_abs = absolute_normalized(output);
    let baseline_abs = absolute_normalized(baseline);
    if out_abs == baseline_abs {
        return Err(FwError::input(
            "拒绝把构建产物写回官方基线文件；请使用不同 --out 路径",
        ));
    }
    ensure_artifact_location(output, &repo_root)?;
    if output.exists() && !force {
        return Err(FwError::input(format!(
            "输出文件 `{}` 已存在；如确需覆盖请加 --force",
            output.display()
        )));
    }

    let manifest_path = manifest_out.map_or_else(
        || PathBuf::from(format!("{}.build.json", output.display())),
        Path::to_path_buf,
    );
    ensure_artifact_location(&manifest_path, &repo_root)?;

    let python = select_python(&repo_root);
    let builder = repo_root.join("firmware/tools/build_patch.py");
    let mut command = Command::new(&python);
    command
        .arg(&builder)
        .arg("--profile")
        .arg(&profile_path)
        .arg("--baseline")
        .arg(baseline)
        .arg("--out")
        .arg(output)
        .arg("--manifest-out")
        .arg(&manifest_path);
    if xres_silent_pack {
        command.arg("--xres-silent-pack");
    }
    command.current_dir(&repo_root);
    command.env("PATH", augmented_path());

    let output_result = command.output().map_err(|err| {
        FwError::build_verify(format!("无法启动构建器 `{}`：{err}", python.display()))
    })?;
    if !output_result.status.success() {
        let stdout = String::from_utf8_lossy(&output_result.stdout);
        let stderr = String::from_utf8_lossy(&output_result.stderr);
        return Err(FwError::build_verify(format!(
            "构建器失败（退出码 {:?}）：{}",
            output_result.status.code(),
            stderr.trim()
        ))
        .with_details(json!({
            "profile": profile_arg,
            "stdout_tail": stdout.chars().rev().take(2000).collect::<String>().chars().rev().collect::<String>(),
            "stderr_tail": stderr.chars().rev().take(2000).collect::<String>().chars().rev().collect::<String>(),
        })));
    }

    let manifest_text = fs::read_to_string(&manifest_path).map_err(|err| {
        FwError::build_verify(format!(
            "构建器声称成功但无法读取审计清单 `{}`：{err}",
            manifest_path.display()
        ))
    })?;
    let manifest: Value = serde_json::from_str(&manifest_text)
        .map_err(|err| FwError::build_verify(format!("构建器审计清单不是合法 JSON：{err}")))?;
    let profile = required_str(&manifest, "profileId")?.to_owned();
    let v2_profile_id = u8::try_from(
        manifest
            .get("v2ProfileId")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    )
    .map_err(|_| FwError::build_verify("审计清单 v2ProfileId 越界"))?;
    let manifest_baseline_sha = required_str(&manifest, "baselineSha256")?.to_owned();
    let manifest_output_sha = required_str(&manifest, "outputSha256")?.to_owned();
    let manifest_output_size = required_usize(&manifest, "outputSizeBytes")?;
    let applied_patch_count = required_usize(&manifest, "appliedPatchCount")?;
    let total_changed_bytes = required_usize(&manifest, "totalChangedBytes")?;
    let inheritance_chain = manifest
        .get("inheritanceChain")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let out_bytes = read_image(output)?;
    let actual_sha = sha256_hex(&out_bytes);
    if out_bytes.len() != manifest_output_size || actual_sha != manifest_output_sha {
        return Err(
            FwError::build_verify("构建产物的大小/SHA-256 与构建器审计清单不一致").with_details(
                json!({
                    "expected_sha256": manifest_output_sha,
                    "actual_sha256": actual_sha,
                    "expected_size": manifest_output_size,
                    "actual_size": out_bytes.len(),
                }),
            ),
        );
    }
    let baseline_sha = sha256_hex(&baseline_bytes);
    if baseline_sha != manifest_baseline_sha {
        return Err(FwError::build_verify(
            "构建器审计清单记录的 baselineSha256 与输入基线不一致",
        ));
    }

    let inspect = inspect_bytes(&output.display().to_string(), &out_bytes)?;
    if inspect.profile != profile {
        return Err(FwError::build_verify(format!(
            "产物 profile 识别为 `{}`，但构建器声明为 `{profile}`",
            inspect.profile
        )));
    }

    let mut checks = vec![
        "builder_exit_zero".to_owned(),
        "manifest_sha256_and_size_match".to_owned(),
        "container_integrity".to_owned(),
        "content_profile_detection".to_owned(),
    ];
    let static_reproduction;
    let static_verified;
    match builtin_patch_bundle(&profile, xres_silent_pack) {
        Ok(bundle) => {
            let artifact = apply_patch_bundle(&baseline_bytes, &bundle).map_err(|err| {
                FwError::build_verify(format!("Rust 内嵌 bundle 静态复核失败：{err}"))
            })?;
            if artifact.fot_bytes != out_bytes {
                return Err(FwError::build_verify(
                    "Rust 内嵌 bundle 重建产物与构建器输出不是逐字节一致",
                )
                .with_details(json!({
                    "rust_rebuild_sha256": artifact.output_sha256,
                    "builder_output_sha256": actual_sha,
                })));
            }
            checks.push("rust_bundle_rebuild_byte_identical".to_owned());
            static_reproduction = "byte_identical".to_owned();
            static_verified = true;
        }
        Err(_) => {
            static_reproduction = "not_embedded_custom_profile".to_owned();
            static_verified = false;
            checks.push("rust_bundle_rebuild_not_available".to_owned());
        }
    }

    Ok(BuildReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        command: "firmware build",
        profile,
        v2_profile_id,
        profile_source: profile_path.display().to_string(),
        inheritance_chain,
        baseline_path: baseline.display().to_string(),
        baseline_sha256: baseline_sha,
        output_path: output.display().to_string(),
        output_sha256: actual_sha,
        output_size_bytes: out_bytes.len(),
        manifest_path: manifest_path.display().to_string(),
        applied_patch_count,
        total_changed_bytes,
        xres_silent_pack,
        static_reproduction,
        static_verified,
        checks,
    })
}

pub fn render_human(report: &BuildReport) -> String {
    format!(
        "profile: {} (id={}, source={})\nbaseline: {} sha256={}\noutput: {} size={} sha256={}\nmanifest: {}\npatches: {} chunks, changed_bytes={}, xres_silent_pack={}\nstatic_reproduction: {} (verified={})\nchecks: {}\n",
        report.profile,
        report.v2_profile_id,
        report.profile_source,
        report.baseline_path,
        report.baseline_sha256,
        report.output_path,
        report.output_size_bytes,
        report.output_sha256,
        report.manifest_path,
        report.applied_patch_count,
        report.total_changed_bytes,
        report.xres_silent_pack,
        report.static_reproduction,
        report.static_verified,
        report.checks.join(", ")
    )
}
