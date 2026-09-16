//! Shell 探测：pwsh > powershell > bash（排除 WSL）> cmd。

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

#[cfg(test)]
mod tests {
    use super::*;

    /// `exclude_contains` 排除分支：命中排除子串的候选必须被跳过、继续向后查找。
    ///
    /// 这是 `detect()` 用来排除 System32 下 WSL bash 的唯一机制（WSL 的路径语义与
    /// Git Bash 不同，误选会让所有命令在错误的文件系统视图下执行）。
    /// 用一个自有目录构造可控的 PATH，避免依赖本机实际安装。
    #[test]
    fn find_in_path_排除分支生效() {
        let root = std::env::temp_dir().join(format!("coder-shell-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // 第一个目录：在 system32 风格路径下放一个「该被排除」的候选
        let excluded_dir = root.join("System32");
        // 第二个目录：放一个正常候选
        let normal_dir = root.join("bin");
        std::fs::create_dir_all(&excluded_dir).unwrap();
        std::fs::create_dir_all(&normal_dir).unwrap();
        std::fs::write(excluded_dir.join("bash.exe"), b"x").unwrap();
        std::fs::write(normal_dir.join("bash.exe"), b"y").unwrap();

        let path = std::env::join_paths([excluded_dir.clone(), normal_dir.clone()]).unwrap();
        // 保存并替换 PATH（进程级环境变量，测试内串行使用；恢复放 finally 段）
        let saved = std::env::var_os("PATH");

        std::env::set_var("PATH", &path);
        // 不排除时应命中最前面的（System32 里的那个）
        assert_eq!(
            find_in_path("bash.exe", None),
            Some(excluded_dir.join("bash.exe"))
        );
        // 排除 system32 后必须跳过它、命中第二个
        assert_eq!(
            find_in_path("bash.exe", Some("system32")),
            Some(normal_dir.join("bash.exe")),
            "命中排除子串的候选应被跳过（否则会误选 WSL bash）"
        );
        // 找不到任何候选时返回 None
        assert_eq!(find_in_path("no-such-tool-xyz.exe", None), None);

        match saved {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `detect()` 必须返回可用的 shell 描述：程序名非空、flag 与 shell 类型自洽。
    /// 不做「必须是某个特定 shell」的断言（不同机器环境不同），只验证不变量。
    #[test]
    fn detect_返回自洽描述() {
        let sh = detect();
        assert!(!sh.name.is_empty(), "shell 名称不应为空");
        assert!(!sh.program.as_os_str().is_empty(), "shell 程序路径不应为空");
        // flag 与 shell 类型必须自洽：PowerShell 用 -Command，其余用 -c//C
        if sh.is_powershell {
            assert_eq!(sh.flag, "-Command", "PowerShell 应使用 -Command");
        } else {
            assert!(
                sh.flag == "-c" || sh.flag == "/C",
                "非 PowerShell 应使用 -c 或 /C，实际 {}",
                sh.flag
            );
        }
    }
}
