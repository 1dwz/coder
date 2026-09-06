//! 命令预拦截与事后提示（参考 pi bash 扩展）：
//! - 交互式命令执行前拦截并给出替代方案
//! - 按进程名杀 python/node 等危险操作拦截，引导端口终止
//! - stderr 交互失败模式识别

/// 天然需要交互式终端的命令首词
const INTERACTIVE_FIRST: &[&str] = &[
    "vi", "vim", "nvim", "nano", "emacs", "less", "more", "most", "ed", "joe", "micro",
    "ftp", "sftp", "telnet", "rlogin", "mysql", "psql", "sqlite3", "mongosh", "redis-cli",
    "passwd", "login", "htop", "top", "btop", "glances", "nmon", "iotop", "iftop",
    "mutt", "alpine", "newsboat", "lynx", "w3m", "cmus",
];
/// 不带脚本参数会进入 REPL 的解释器
const REPL_FIRST: &[&str] = &["python", "python3", "ipython", "node", "deno", "bun", "irb", "pry", "ghci"];
/// PowerShell 交互式 cmdlet
const PS_INTERACTIVE: &[&str] = &[
    "read-host", "out-gridview", "out-consolegridview", "show-command",
    "connect-msolservice", "connect-azuread", "connect-graph", "connect-exchangeonline",
];

/// 执行前检查。返回 Some(说明) 表示拦截，None 表示放行。
pub fn check_interactive(command: &str) -> Option<String> {
    let t = command.trim();
    if t.is_empty() {
        return None;
    }
    let first = t
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches('"')
        .to_lowercase();
    let words = t.split_whitespace().count();
    let lower = t.to_lowercase();

    let reason = if INTERACTIVE_FIRST.contains(&first.as_str()) {
        Some(format!("`{first}` 需要交互式终端"))
    } else if REPL_FIRST.contains(&first.as_str()) && words == 1 {
        Some(format!("`{first}` 不带脚本参数会进入交互式 REPL"))
    } else if PS_INTERACTIVE.iter().any(|k| lower.contains(k)) {
        Some("包含 PowerShell 交互式 cmdlet（如 Read-Host）".into())
    } else if first == "ssh" {
        Some("ssh 默认需要交互式认证/终端".into())
    } else if (first == "gpg" || first == "gpg2" || first == "openssl")
        && !lower.contains("--passphrase")
        && !lower.contains("--batch")
        && !lower.contains("--no-tty")
    {
        Some(format!("`{first}` 可能需要交互式输入口令"))
    } else {
        None
    }?;

    Some(format!(
        "命令已被拦截（未执行）：{reason}。\n\
         替代方案：\n\
         • 用命令行参数/标志传数据，避免交互提示\n\
         • 用 input 参数传 stdin：{{\"command\":\"grep foo\",\"input\":\"a\\nfoo\\nb\"}}\n\
         • 用环境变量代替交互输入\n\
         • 编辑类操作改用 sed/awk 或 fs-tool 的 write_file\n\
         • 长驻进程改用 run_background\n\
         被拦截的命令: {}",
        t.chars().take(200).collect::<String>()
    ))
}

/// 按进程名杀 python/node 是危险的（同名进程全部误杀），拦截并引导端口终止。
pub fn check_blocked_kill(command: &str) -> Option<String> {
    let t = command.trim();
    let lower = t.to_lowercase();
    let protected: &[(&str, &str)] = &[("python", "python.exe"), ("node", "node.exe")];

    let mut target: Option<String> = None;
    if lower.contains("taskkill") {
        for (stem, full) in protected {
            if lower.contains(&format!("/im {stem}"))
                || lower.contains(&format!("/im \"{stem}"))
                || lower.contains(&format!("imagename eq {stem}"))
                || lower.contains(&format!("/im {full}"))
            {
                target = Some(full.to_string());
            }
        }
    }
    if target.is_none() && (lower.contains("stop-process") || lower.contains("spps")) {
        for (stem, full) in protected {
            if lower.contains(&format!("-name {stem}"))
                || lower.contains(&format!("-name \"{stem}"))
                || lower.contains(&format!("-name {stem}*"))
            {
                target = Some(full.to_string());
            }
        }
    }

    let target = target?;
    Some(format!(
        "命令已被拦截（未执行）：按进程名终止 {target} 是危险的——系统里可能有多个同名进程会被全部误杀。\n\
         建议改用「端口终止」：\n\
         1. netstat -ano | findstr :<端口号> 找到 PID\n\
         2. taskkill /F /PID <PID> 精准终止\n\
         3. 或 PowerShell 一条命令：Stop-Process -Id (Get-NetTCPConnection -LocalPort <端口>).OwningProcess -Force\n\
         原命令: {}",
        t.chars().take(200).collect::<String>()
    ))
}

/// 执行后 stderr 的交互失败模式识别，返回追加的提示。
pub fn detect_interactive_error(stderr: &str, had_input: bool) -> Option<String> {
    if stderr.trim().is_empty() {
        return None;
    }
    let lower = stderr.to_lowercase();
    const PATS: &[&str] = &[
        "read-host", "not a tty", "stdin is not", "no terminal", "cannot read",
        "failed to read", "interactive", "password", "请输入", "stdin",
    ];
    PATS.iter().find(|p| lower.contains(**p))?;
    let mut msg = "💡 该命令似乎需要交互式输入，但标准输入不可用。".to_string();
    if !had_input {
        msg += "\n可用 input 参数传入 stdin 内容。";
    }
    Some(msg)
}
