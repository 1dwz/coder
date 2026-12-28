//! Shell 探测：pwsh > powershell > bash（排除 WSL）> cmd。

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct ShellInfo {
    pub program: PathBuf,
    pub flag: &'static str,
    pub name: String,
    /// PowerShell 系（强制 UTF-8 输出编码）
    pub is_powershell: bool,
}

/// 把 shell 程序名或路径映射成稳定 key：取最后一个路径段的 stem、折小写后匹配
/// `pwsh` / `powershell` / `bash` / `cmd`，认不出来时返回 `"shell"`。
///
/// 抽成纯函数是为了让五个分支（含 `.exe`、大写、带路径）都能在单测里覆盖；
/// [`ShellInfo::key`] 只负责把实测的 `program` 喂进来。
pub fn shell_key(program: &str) -> &'static str {
    let Some(stem) = std::path::Path::new(program)
        .file_stem()
        .and_then(|s| s.to_str())
    else {
        return "shell";
    };
    let lower = stem.to_ascii_lowercase();
    match lower.as_str() {
        "pwsh" => "pwsh",
        "powershell" => "powershell",
        "bash" => "bash",
        "cmd" => "cmd",
        _ => "shell",
    }
}

impl ShellInfo {
    /// 实测 shell 的稳定标识：取程序文件名的 stem 小写（`pwsh` / `powershell` /
    /// `bash` / `cmd`），认不出来时返回 `"shell"`。
    ///
    /// 这是环境段 `<env shell="…">` 属性与正文的唯一来源：判据读的是真正探测到的
    /// 程序路径，而不是 `detect` 分支里的字面量，因此属性与正文不会各说各的。
    pub fn key(&self) -> &'static str {
        shell_key(&self.program.to_string_lossy())
    }
}

fn find_in_path(name: &str, exclude_contains: Option<&str>) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(name);
        if p.is_file() {
            if let Some(ex) = exclude_contains {
                if p.to_string_lossy().to_lowercase().contains(ex) {
                    continue;
                }
            }
            return Some(p);
        }
    }
    None
}

/// 只找 **POSIX shell**（非 WSL 的 `bash`），找不到返回 `None`。
///
/// 与 [`detect`] 分开是因为两者服务的是不同来源的命令：`run_command` 跑**模型当场写的**
/// 命令（本机习惯的 shell 最合适），而 hook 跑的是**用户早就写好的 claude / codex 脚本**
/// ——那几乎全是 POSIX 写法（`jq`、`grep`、`$CLAUDE_PROJECT_DIR`）。用 pwsh 去跑它们，
/// 失败形态是「hook 静默不生效」，用户看不出是 shell 选错了。
///
/// 排除路径里含 `system32` 的 `bash.exe`：那是 WSL，路径语义与 Windows 不一致。
///
/// **PATH 上找不到时还要看标准安装位置**（2026-12-07 本机实测）：Git for Windows 装在
/// `C:\Program Files\Git`，而 `PATH` 上只有它的 `cmd` 目录（或干脆只有 `git.exe` 的包装）。
/// 那种形态下以前会静默落到 pwsh：用户的 claude / codex 脚本一条都不生效、也不报错——
/// 正是本函数要避免的那种失败。
pub fn detect_posix() -> Option<ShellInfo> {
    let found = find_in_path("bash.exe", Some("system32"))
        .or_else(|| posix_candidates().into_iter().find(|p| p.is_file()));
    found.map(|p| ShellInfo {
        program: p,
        flag: "-c",
        name: "Git Bash".into(),
        is_powershell: false,
    })
}

/// Git for Windows 的候选安装位置（按常见程度排序）。
///
/// 只用于 [`detect_posix`]，不影响 [`detect`]：`run_command` 仍用本机习惯的 shell，
/// 「去猜一个没在 PATH 上的解释器」是 hook 层独有的需求。
fn posix_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        let Some(base) = std::env::var_os(var) else {
            continue;
        };
        let base = PathBuf::from(base);
        out.push(base.join("Git").join("bin").join("bash.exe"));
        out.push(
            base.join("Programs")
                .join("Git")
                .join("bin")
                .join("bash.exe"),
        );
    }
    out
}

pub fn detect() -> ShellInfo {
    if let Some(p) = find_in_path("pwsh.exe", None) {
        return ShellInfo {
            program: p,
            flag: "-Command",
            name: "PowerShell 7 (pwsh)".into(),
            is_powershell: true,
        };
    }
    if let Some(p) = find_in_path("powershell.exe", None) {
        return ShellInfo {
            program: p,
            flag: "-Command",
            name: "Windows PowerShell".into(),
            is_powershell: true,
        };
    }
    // System32 下的 bash.exe 是 WSL，路径语义不同，排除
    if let Some(p) = find_in_path("bash.exe", Some("system32")) {
        return ShellInfo {
            program: p,
            flag: "-c",
            name: "Git Bash".into(),
            is_powershell: false,
        };
    }
    let comspec = std::env::var_os("COMSPEC")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("cmd.exe"));
    ShellInfo {
        program: comspec,
        flag: "/C",
        name: "cmd.exe".into(),
        is_powershell: false,
    }
}

#[cfg(test)]
mod tests;
