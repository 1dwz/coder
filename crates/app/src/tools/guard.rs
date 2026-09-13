//! 命令预拦截与事后提示：
//! - 交互式命令执行前拦截并给出替代方案（语句级识别：只在命令/语句位置命中，
//!   不扫描字符串/注释内容——避免把 `python -c "...Read-Host..."` 之类误杀）
//! - 按进程名杀 python/node 等危险操作拦截，引导端口终止
//! - stderr 交互失败模式识别

/// 天然需要交互式终端的命令：命中「命令/语句首 token」
const INTERACTIVE_FIRST: &[&str] = &[
    "vi",
    "vim",
    "nvim",
    "nano",
    "emacs",
    "less",
    "more",
    "most",
    "ed",
    "joe",
    "micro",
    "ftp",
    "sftp",
    "telnet",
    "rlogin",
    "mysql",
    "psql",
    "sqlite3",
    "mongosh",
    "redis-cli",
    "passwd",
    "login",
    "htop",
    "top",
    "btop",
    "glances",
    "nmon",
    "iotop",
    "iftop",
    "mutt",
    "alpine",
    "newsboat",
    "lynx",
    "w3m",
    "cmus",
];
/// 默认需要交互式认证/终端、且易在脚本/巡检里误用的远程类命令（与工具文档一致：ssh 被拦截）
const REMOTE_TTY_FIRST: &[&str] = &["ssh", "scp"];
/// 不带脚本参数会进入 REPL 的解释器
const REPL_FIRST: &[&str] = &[
    "python", "python3", "ipython", "node", "deno", "bun", "irb", "pry", "ghci",
];
/// PowerShell 交互式 cmdlet：名称 → 用途说明
const PS_INTERACTIVE: &[(&str, &str)] = &[
    ("read-host", "Read-Host（等待用户交互输入）"),
    ("out-gridview", "Out-GridView（弹出 GUI 表格窗口）"),
    (
        "out-consolegridview",
        "Out-ConsoleGridView（弹出 GUI 表格窗口）",
    ),
    ("show-command", "Show-Command（弹出 GUI 命令窗口）"),
    (
        "connect-msolservice",
        "Connect-MsolService（交互式登录连接）",
    ),
    ("connect-azuread", "Connect-AzureAD（交互式登录连接）"),
    ("connect-graph", "Connect-Graph（交互式登录连接）"),
    (
        "connect-exchangeonline",
        "Connect-ExchangeOnline（交互式登录连接）",
    ),
];

/// 扫描命令串，返回「语句/命令起始 token」的字节偏移。
///
/// 规则：在字符串（`'…'`、`"…"` 双引号含反引号转义）与 `#` 注释之外，
/// 把串首 / 分号 / 换行 / 管道 / `&` / 花括号 / 等号 / 逗号 / 小括号之后的
/// 首个标识符起点标记出来。效果：
/// - `python -c "...Read-Host..."` 的字符串内容会被跳过，不再误报；
/// - `$x = Read-Host` / `cd /tmp; ssh host` / `Get-Content x | less` 正常命中。
fn statement_token_starts(s: &str) -> Vec<usize> {
    let b = s.as_bytes();
    let n = b.len();
    let mut starts = Vec::new();
    let mut i = 0usize;
    let mut at_start = true;
    while i < n {
        match b[i] {
            b' ' | b'\t' | b'\r' => i += 1,
            b'\n' | b';' => {
                at_start = true;
                i += 1;
            }
            b'|' | b'&' | b'{' | b'}' | b'(' | b')' | b'=' | b',' => {
                at_start = true;
                i += 1;
            }
            b'#' => {
                // 注释直到行尾；行尾的换行交给 \n 分支重置 at_start
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'\'' => {
                // 单引号字符串（'' 转义）
                i += 1;
                while i < n {
                    if b[i] == b'\'' {
                        if i + 1 < n && b[i + 1] == b'\'' {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'"' => {
                // 双引号字符串（反引号转义）
                i += 1;
                while i < n {
                    if b[i] == b'`' && i + 1 < n {
                        i += 2;
                        continue;
                    }
                    if b[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            _ => {
                // 语句起始处的标识符起点（命令/路径形式）；'$' 等非命令字符不记录
                if at_start
                    && (b[i].is_ascii_alphabetic() || matches!(b[i], b'_' | b'.' | b'\\' | b'/'))
                {
                    starts.push(i);
                }
                at_start = false;
                i += 1;
            }
        }
    }
    starts
}

/// 取 token 结束偏移：到空白或语句边界为止（`-o`、`a.b`、`.\a\b.py` 会整体取入，归一化时处理）。
fn token_end(s: &str, start: usize) -> usize {
    let b = s.as_bytes();
    let mut i = start;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace()
            || matches!(
                c,
                b';' | b'|' | b'&' | b'{' | b'}' | b'(' | b')' | b'=' | b',' | b'"' | b'\'' | b'#'
            )
        {
            break;
        }
        i += 1;
    }
    i
}

/// 归一化 token：去首尾引号、去路径前缀、去 .exe 后缀并转小写 → 命令基名。
fn norm_token(t: &str) -> String {
    let t = t.trim_matches(|c| c == '"' || c == '\'');
    let base = t.rsplit(['/', '\\']).next().unwrap_or(t);
    let base = base.strip_suffix(".exe").unwrap_or(base);
    base.to_lowercase()
}

/// 该语句在 token 结尾之后是否再没有参数（裸解释器/裸命令，会进 REPL / 交互）。
fn is_bare_statement(s: &str, after: usize) -> bool {
    let rest = s[after..].trim_start();
    rest.is_empty()
        || rest.starts_with(';')
        || rest.starts_with('|')
        || rest.starts_with('&')
        || rest.starts_with('}')
        || rest.starts_with(')')
        || rest.starts_with('#')
}

fn blocked(reason: &str, rule: &str, cmd: &str) -> String {
    format!(
        "命令已被拦截（未执行）：{reason}。\n命中规则: {rule}\n\
         替代方案：\n\
         • 用命令行参数/标志传数据，避免交互提示\n\
         • 用 input 参数传 stdin：{{\"command\":\"grep foo\",\"input\":\"a\\nfoo\\nb\"}}\n\
         • 用环境变量代替交互输入\n\
         • 编辑类操作改用 sed/awk 或 write_file 工具\n\
         • 长驻进程改用 run_background\n\
         被拦截的命令: {}",
        cmd.chars().take(200).collect::<String>()
    )
}

/// 执行前检查。返回 Some(说明) 表示拦截，None 表示放行。
pub fn check_interactive(command: &str) -> Option<String> {
    let t = command.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_lowercase();
    // 显式非交互口令形态：--passphrase / -pass pass:xxx / -pass file: / -pass env: / -pass stdin / --batch / --no-tty
    let passphrase_ok = lower.contains("--passphrase")
        || lower.contains("-pass ")
        || lower.contains("--batch")
        || lower.contains("--no-tty");

    for (idx, start) in statement_token_starts(t).into_iter().enumerate() {
        let end = token_end(t, start);
        let tok = norm_token(&t[start..end]);
        if tok.is_empty() {
            continue;
        }

        // 裸解释器：该语句没有脚本参数 → 进入交互式 REPL
        if REPL_FIRST.contains(&tok.as_str())
            && (is_bare_statement(t, end) || idx == 0 && t.split_whitespace().count() == 1)
        {
            return Some(blocked(
                &format!("`{tok}` 不带脚本参数会进入交互式 REPL"),
                &format!("interactive-repl:{tok}"),
                t,
            ));
        }
        if INTERACTIVE_FIRST.contains(&tok.as_str()) {
            return Some(blocked(
                &format!("`{tok}` 需要交互式终端"),
                &format!("interactive-tty:{tok}"),
                t,
            ));
        }
        if REMOTE_TTY_FIRST.contains(&tok.as_str()) {
            return Some(blocked(
                &format!("`{tok}` 默认需要交互式认证/终端，不适合无 TTY 环境执行"),
                &format!("interactive-tty:{tok}"),
                t,
            ));
        }
        if let Some((_, label)) = PS_INTERACTIVE
            .iter()
            .find(|(name, _)| *name == tok.as_str())
        {
            return Some(blocked(
                &format!("包含 PowerShell 交互式 cmdlet：{label}"),
                &format!("ps-cmdlet:{tok}"),
                t,
            ));
        }
        // gpg/openssl 口令交互：仅整条命令首语句判别（未显式禁用交互时拦截）
        if idx == 0 && (tok == "gpg" || tok == "gpg2" || tok == "openssl") && !passphrase_ok {
            return Some(blocked(
                &format!("`{tok}` 可能需要交互式输入口令"),
                &format!("interactive-passphrase:{tok}"),
                t,
            ));
        }
    }
    None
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
///
/// 只在命令**失败且 stderr 出现明确的「需要终端」信号**时给提示。模式必须足够具体：
/// 早期版本用 `"password"` / `"stdin"` / `"interactive"` 这类宽泛词，导致任何提及 password
/// 的普通报错（配置缺失、测试断言输出、密钥相关工具的正常错误）都被误判为交互问题，
/// 给模型错误的方向。现改为只匹配「终端不可用/等待输入」的确定性措辞。
pub fn detect_interactive_error(stderr: &str, had_input: bool) -> Option<String> {
    if stderr.trim().is_empty() {
        return None;
    }
    let lower = stderr.to_lowercase();
    // 明确的「无 TTY / 无法读取输入」信号（可命中）
    const STRONG: &[&str] = &[
        "not a tty",
        "stdin is not a tty",
        "no tty",
        "no terminal",
        "not a terminal",
        "inappropriate ioctl",
        "the input device is not a tty",
        "cannot read from stdin",
        "could not read from stdin",
        "failed to read from stdin",
        "请输入", // 中文 CLI 常见的「请输入…」等待输入提示
    ];
    // 泛指词：必须与「输入/终端」上下文同现才判定，避免 password/interactive 单独误伤
    let contextual = (lower.contains("password")
        && (lower.contains("prompt") || lower.contains("enter")))
        || (lower.contains("interactive") && (lower.contains("terminal") || lower.contains("tty")));
    let read_host = lower.contains("read-host"); // PowerShell 交互 cmdlet 的实际报错
    if !read_host && !contextual && !STRONG.iter().any(|p| lower.contains(p)) {
        return None;
    }
    let mut msg = "💡 该命令似乎需要交互式输入，但标准输入不可用。".to_string();
    if !had_input {
        msg += "\n可用 input 参数传入 stdin 内容。";
    }
    Some(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 取拦截消息里的命中规则字段（未拦截返回 ""）。
    fn blocked_rule(cmd: &str) -> String {
        check_interactive(cmd)
            .map(|msg| {
                msg.lines()
                    .find(|l| l.starts_with("命中规则: "))
                    .unwrap_or("")
                    .trim_start_matches("命中规则: ")
                    .to_string()
            })
            .unwrap_or_default()
    }

    #[test]
    fn 独立_ReadHost_及其赋值形态被拦截() {
        assert_eq!(blocked_rule("Read-Host '名字：'"), "ps-cmdlet:read-host");
        assert_eq!(
            blocked_rule("$x = Read-Host -Prompt 'ok?'"),
            "ps-cmdlet:read-host"
        );
        assert_eq!(
            blocked_rule("Get-ChildItem; Read-Host '确认'"),
            "ps-cmdlet:read-host"
        );
    }

    #[test]
    fn 字符串内容里的_ReadHost_不误杀() {
        // P2 回归：python -c 的字符串参数里出现 Read-Host，不应被拦截
        let cmd = "python -c \"\nimport io\ns=s.replace('Read-Host 保持一致','Read-Host 保持一致')\nprint(s)\n\"";
        assert_eq!(
            check_interactive(cmd),
            None,
            "python 字符串中的 Read-Host 不应触发拦截"
        );
        // 单引号包裹的 -c 参数同样不误杀
        let cmd2 = "python -c 's = s.replace(\"Read-Host\", \"x\")'";
        assert_eq!(check_interactive(cmd2), None);
        // PowerShell 自身字符串赋值也不误杀（只是文本）
        assert_eq!(check_interactive("$s = '文档提到 Read-Host 的用法'"), None);
    }

    #[test]
    fn ssh_scp_按文档拦截() {
        // P3：ssh 作为命令/语句首 token 一律拦截（与工具文档一致）
        assert_eq!(blocked_rule("ssh user@host"), "interactive-tty:ssh");
        assert_eq!(
            blocked_rule("ssh nonexistent-host -o ConnectTimeout=1 true"),
            "interactive-tty:ssh"
        );
        assert_eq!(blocked_rule("cd /tmp; ssh host"), "interactive-tty:ssh");
        assert_eq!(
            blocked_rule("scp a.txt user@host:/tmp/"),
            "interactive-tty:scp"
        );
        // ssh 出现在字符串内容里（如脚本说明）不拦截
        assert_eq!(
            check_interactive("python -c \"print('ssh user@host')\""),
            None
        );
        // ssh 作为参数而非命令不拦截
        assert_eq!(
            check_interactive("Get-Command ssh | Select-Object Source"),
            None
        );
    }

    #[test]
    fn 编辑器与分页器_按语句位置拦截() {
        assert_eq!(blocked_rule("vim file.txt"), "interactive-tty:vim");
        assert_eq!(blocked_rule("less a.log"), "interactive-tty:less");
        // 管道后的分页器也要拦截
        assert_eq!(
            blocked_rule("Get-Content big.txt | more"),
            "interactive-tty:more"
        );
        // 作为参数出现不拦截
        assert_eq!(check_interactive("Get-Content notes.md"), None);
    }

    #[test]
    fn REPL_裸解释器_拦截_带参数放行() {
        assert_eq!(blocked_rule("python"), "interactive-repl:python");
        assert_eq!(blocked_rule("python3"), "interactive-repl:python3");
        assert_eq!(blocked_rule("node"), "interactive-repl:node");
        assert_eq!(check_interactive("python script.py"), None);
        assert_eq!(check_interactive("python -c \"print(1)\""), None);
        // 语句中的裸解释器同样拦截
        assert_eq!(
            blocked_rule("git status; python"),
            "interactive-repl:python"
        );
    }

    #[test]
    fn gpg_openssl_口令交互规则() {
        assert!(check_interactive("openssl enc -aes-256-cbc -in a -out b").is_some());
        assert_eq!(
            check_interactive("openssl enc -aes-256-cbc -in a -out b -pass pass:123"),
            None
        );
        assert_eq!(check_interactive("gpg --batch --decrypt file.gpg"), None);
    }

    #[test]
    fn 注释与普通命令放行() {
        assert_eq!(check_interactive("# 文档示例：ssh 用法见下"), None);
        assert_eq!(check_interactive("echo hello"), None);
        assert_eq!(check_interactive("Get-ChildItem | Sort-Object Name"), None);
        assert_eq!(check_interactive(""), None);
    }

    /// stderr 交互识别：真阳性命中，宽泛词不再误伤。
    #[test]
    fn 交互失败识别_真阳性与假阳性() {
        // 真阳性：明确的「无 TTY / 等待输入」信号
        assert!(detect_interactive_error("the input device is not a tty", false).is_some());
        assert!(detect_interactive_error("fatal: could not read from stdin", false).is_some());
        assert!(detect_interactive_error("Read-Host : 无法读取输入", false).is_some());
        assert!(detect_interactive_error("Enter password: ", false).is_some());
        assert!(detect_interactive_error("error: no terminal available", false).is_some());
        // had_input=true 时不再提示「可用 input 传 stdin」
        let with = detect_interactive_error("not a tty", true).unwrap();
        assert!(
            !with.contains("input 参数"),
            "已传过 input 不应再建议: {with}"
        );

        // 假阳性（旧实现会误判）：普通报错里出现 password / stdin / interactive 但无终端语义
        assert_eq!(
            detect_interactive_error("ERROR: password field is required in config.toml", false),
            None,
            "提及 password 的配置错误不应被判为交互问题"
        );
        assert_eq!(
            detect_interactive_error("assertion failed: password length >= 8", false),
            None
        );
        assert_eq!(
            detect_interactive_error("warning: stdin buffer flushed", false),
            None
        );
        assert_eq!(
            detect_interactive_error("interactive mode is disabled by flag", false),
            None
        );
        assert_eq!(detect_interactive_error("tests: 3 failed", false), None);

        // 空 stderr 不提示
        assert_eq!(detect_interactive_error("", false), None);
        assert_eq!(detect_interactive_error("   \n", false), None);
    }
}
