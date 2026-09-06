//! Shell 探测：pwsh > powershell > bash（排除 WSL）> cmd。
//! 参考 pi bash 扩展的 detectShell。

use std::path::PathBuf;

pub struct ShellInfo {
    pub program: PathBuf,
    pub flag: &'static str,
    pub name: String,
    /// PowerShell 系（强制 UTF-8 输出编码）
    pub is_powershell: bool,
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
