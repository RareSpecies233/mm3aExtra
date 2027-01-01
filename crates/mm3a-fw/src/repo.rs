//! 定位本仓库资源、Python 解释器与官方基线缓存。

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// 优先使用 `MM3A_REPO_ROOT`；其次当前目录含 `firmware/tools/build_patch.py`；
/// 最后回退到编译期仓库路径（`crates/mm3a-fw/../..`）。
pub fn locate_repo_root() -> PathBuf {
    if let Some(root) = std::env::var_os("MM3A_REPO_ROOT") {
        return PathBuf::from(root);
    }
    if let Ok(cwd) = std::env::current_dir()
        && cwd.join("firmware/tools/build_patch.py").is_file()
    {
        return cwd;
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// 用于调用离线 Python 构建器/仿真器：`MM3A_PYTHON` > `<repo>/.venv/bin/python` > `python3`。
pub fn select_python(repo_root: &Path) -> PathBuf {
    if let Some(python) = std::env::var_os("MM3A_PYTHON") {
        return PathBuf::from(python);
    }
    let venv = repo_root.join(".venv/bin/python");
    if venv.is_file() {
        return venv;
    }
    PathBuf::from("python3")
}

pub fn default_baseline_path(repo_root: &Path) -> PathBuf {
    let cache = std::env::var_os("MM3A_FIRMWARE_CACHE")
        .map_or_else(|| repo_root.join("firmware-cache"), PathBuf::from);
    cache.join("MM3A-1.2.5.fot")
}

/// 在原有 PATH 前补充 Homebrew LLVM/lld 目录，使离线构建器能找到 RISC-V 工具链。
pub fn augmented_path() -> OsString {
    let existing = std::env::var_os("PATH");
    let mut parts: Vec<PathBuf> = vec![
        PathBuf::from("/opt/homebrew/opt/llvm/bin"),
        PathBuf::from("/opt/homebrew/opt/lld/bin"),
        PathBuf::from("/usr/local/opt/llvm/bin"),
        PathBuf::from("/usr/local/opt/lld/bin"),
    ];
    if let Some(existing) = &existing {
        parts.extend(std::env::split_paths(existing));
    }
    std::env::join_paths(parts).unwrap_or_else(|_err| existing.unwrap_or_default())
}
