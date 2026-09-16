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

/// 命令包装器：其后的**内层命令**本身就是一个语句起点。
///
/// 为什么必须识别（真实缺口，已实测复现）：只认 `cmd /c` 时，
/// `cmd /c "shutdown /s"`（引号）、`powershell -Command "…"`、`bash -c '…'`、
/// `iex '…'`、`& '…'` 全部放行——把危险命令包一层即绕过全部语句级防护。
/// 这正是造成数据丢失事故那类命令（关机 / 删库）的等价写法。
///
/// 与 `openai/codex` 的做法一致（其 `exec_policy` 把包装命令降级为内层 argv 后再判定），
/// 但这里不引入解析器依赖：改用「识别包装器 + 在**剩余串**上递归扫描」。
///
/// 分两类（区别是内层命令如何被指定）：
/// - **取脚本参数**（`cmd /c`、`bash -c`、`powershell -Command` …）：内层命令是
///   **取脚本参数之后**的那个参数（见 [`WRAPPER_TAKE_SCRIPT`]）。
/// - **直接调用**（`iex`、`Invoke-Expression`、`sudo`、`nohup`、`xargs` …）：内层命令
///   紧随其后，无中间标志（见 [`WRAPPER_DIRECT`]）。
const WRAPPER_TAKE_SCRIPT: &[&str] = &[
    "cmd",
    "powershell",
    "powershell_ise",
    "pwsh",
    "bash",
    "sh",
    "zsh",
    "dash",
];

/// 见 [`WRAPPER_TAKE_SCRIPT`] 的说明：这些包装器其后的**第一个参数**就是内层命令。
///
/// `start-process` 不在此列：它的命令由 `-FilePath` 指定，不是紧邻参数，
/// 误把紧邻参数当命令会把普通参数当命令（假阳性）；故只在出现 `-filepath` 时按取脚本参数处理。
const WRAPPER_DIRECT: &[&str] = &["iex", "invoke-expression", "sudo", "doas", "nohup", "xargs"];

/// 包装器的「取脚本」参数：`cmd /c`、`bash -c`、`powershell -Command`、`sh -lc` …
/// 命中后，其后一个参数即内层命令，需递归扫描。
fn is_wrapper_script_flag(tok: &str) -> bool {
    let t = tok.trim_start_matches('/').trim_start_matches('-');
    matches!(
        t.to_lowercase().as_str(),
        "c" | "k"
            | "command"
            | "commandwithargs"
            | "lc"
            | "ec"
            | "encodedcommand"
            | "filepath"
            | "file"
    )
}

/// 递归扫描的最大深度。超过即视为「嵌套过深」——调用方按保守处理（见 [`statement_token_starts`]）。
///
/// 取 8 与 `openai/codex` 的 `MAX_DANGEROUS_COMMAND_WRAPPER_DEPTH` 一致；
/// 没有上限时 `bash -c 'bash -c "bash -c …"'` 可用无限嵌套耗尽栈。
const MAX_WRAPPER_DEPTH: usize = 8;

/// 扫描命令串，返回「语句/命令起始 token」的字节偏移。
///
/// 规则：在字符串（`'…'`、`"…"` 双引号含反引号转义）与 `#` 注释之外，
/// 把串首 / 分号 / 换行 / 管道 / `&` / 花括号 / 等号 / 逗号 / 小括号 /
/// 以及**命令包装器**（`cmd /c`、`bash -c`、`powershell -Command`、`iex`、`&` 调用运算符 …）
/// 之后的**首个内层命令**起点标记出来。效果：
/// - `python -c "...Read-Host..."` 的字符串内容会被跳过，不再误报；
/// - `$x = Read-Host` / `cd /tmp; ssh host` / `Get-Content x | less` 正常命中；
/// - `cmd /c del <路径>` 里的 `del`、`cmd /c "shutdown /s"` 引号内的 `shutdown`、
///   `bash -c 'rm -rf /appdata/roaming/coder'` 里的 `rm` 都按语句起点识别。
///
/// **为什么不能把引号当黑洞**：`cmd /c "…"` 是 cmd 处理含空格路径的标准写法，
/// 若引号串被整段吞掉，`expect_wrapped` 永不生效 → 包一层就绕过（已实测复现）。
/// 因此包装器后的引号串**进入内部继续扫描**（只在该位置，避免误伤普通字符串参数）。
///
/// 返回的偏移都在**原串**坐标系内（递归时用 `base` 换算）。
fn statement_token_starts(s: &str) -> Vec<usize> {
    let mut out = Vec::new();
    scan_statement_starts(s, 0, 0, &mut out);
    out.sort_unstable();
    out.dedup();
    out
}

/// [`statement_token_starts`] 的递归实现：`base` 是 `s` 在**原始命令串**中的起始偏移
/// （递归进入引号串/包装器剩余串时为非 0），用于把局部偏移换算回原串坐标。
fn scan_statement_starts(s: &str, base: usize, depth: usize, out: &mut Vec<usize>) {
    if depth > MAX_WRAPPER_DEPTH {
        return;
    }
    let b = s.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    let mut at_start = true;
    // `at_start` 为真时，该位置是否**真的在执行命令**（而非脚本块/表达式里的字符串）。
    //
    // 两者必须分开：`;`、换行、`|`、`&`、包装器之后 → 是命令位置；
    // `{` / `(` / `=` / `,` 之后 → 是**表达式位置**，紧随的引号串是普通字符串
    // （`catch { "del err: $_" }`），不能当内层命令递归。
    //
    // 历史教训：曾用「`at_start` 为真就递归引号串」，于是 PowerShell 的
    // `catch { "del err: $_" }; … "$env:APPDATA\coder\skills"` 里 `del` 被当成删除动词，
    // 与同一命令中的数据路径拼成**假阳性**（实测被误拦）。
    let mut cmd_position = true;
    // 已识别为包装器：下一个「取脚本」参数（`/c`、`-c`、`-Command` …）之后的参数是内层命令。
    let mut expect_wrapper_flag = false;
    // 已看到包装器的取脚本参数：下一个参数整体是内层命令串。
    let mut expect_wrapped_payload = false;
    while i < n {
        match b[i] {
            b' ' | b'\t' | b'\r' => i += 1,
            b'\n' | b';' => {
                at_start = true;
                cmd_position = true;
                expect_wrapper_flag = false;
                expect_wrapped_payload = false;
                i += 1;
            }
            b'|' => {
                at_start = true;
                cmd_position = true;
                i += 1;
            }
            // 脚本块/表达式定界符：之后可能跟字符串表达式，**不是**命令位置。
            b'{' | b'}' | b'(' | b')' | b'=' | b',' => {
                at_start = true;
                cmd_position = false;
                i += 1;
            }
            b'&' => {
                // PowerShell 调用运算符 `& <命令>` / `& "C:\path\cmd.exe"`：
                // 其后的 token 是命令，且**引号串内部也是命令**（不能当黑洞吞掉）。
                at_start = true;
                cmd_position = true;
                expect_wrapped_payload = true;
                i += 1;
            }
            b'#' => {
                // 注释直到行尾；行尾的换行交给 \n 分支重置 at_start
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'\'' | b'"' => {
                let quote = b[i];
                let inner_start = i + 1;
                let mut j = inner_start;
                while j < n {
                    if quote == b'"' && b[j] == b'`' && j + 1 < n {
                        j += 2;
                        continue;
                    }
                    if b[j] == quote {
                        break;
                    }
                    j += 1;
                }
                // 该引号串是否是「内层命令」：
                // - 包装器 payload 位置（`cmd /c "…"`、`& "…cmd.exe"`、`iex "…"`）：一定是；
                // - 真正的命令位置（`;`、换行、`|`、`&` 之后的引号串，如 `iex '…'`、
                //   `Invoke-Expression -Command '…'`）：也递归；
                // - **表达式位置**（`{`/`(`/`=`/`,` 之后）：是普通字符串，不递归。
                //
                // 最后一条是实测修复的**假阳性**：`catch { "del err: $_" }` 里的 `del`
                // 曾被当作删除动词，与同命令中的数据路径拼成误拦。
                if expect_wrapped_payload || cmd_position {
                    // 进入引号串内部扫描（坐标要加上 base + inner_start）。
                    scan_statement_starts(&s[inner_start..j], base + inner_start, depth + 1, out);
                }
                expect_wrapped_payload = false;
                at_start = false;
                cmd_position = false;
                i = if j < n { j + 1 } else { n };
            }
            _ => {
                // 包装器 payload：紧随包装器的那个 token 就是内层命令（如 `del`/`rm`）。
                // **必须先于 `at_start` 判定**——包装器后的 `expect_wrapped_payload` 为真时，
                // `at_start` 可能是 false（如 `sudo rm …`），嵌在 `at_start &&` 内会漏判。
                if expect_wrapped_payload
                    && (b[i].is_ascii_alphabetic() || matches!(b[i], b'_' | b'.' | b'\\' | b'/'))
                {
                    let end = token_end(s, i);
                    // 这一整个 token 就是内层命令，递归扫描它之后的**剩余串**
                    // （参数可能含目标路径，如 `del <路径>`）。
                    out.push(base + i);
                    scan_statement_starts(&s[end..], base + end, depth + 1, out);
                    expect_wrapped_payload = false;
                    at_start = false;
                    cmd_position = false;
                    i = end;
                    continue;
                }
                // 语句起始处的标识符起点（命令/路径形式）；'$' 等非命令字符不记录
                if at_start
                    && (b[i].is_ascii_alphabetic() || matches!(b[i], b'_' | b'.' | b'\\' | b'/'))
                {
                    let end = token_end(s, i);
                    let tok = norm_token(&s[i..end]);
                    let takes_script = WRAPPER_TAKE_SCRIPT.contains(&tok.as_str());
                    let direct = WRAPPER_DIRECT.contains(&tok.as_str());
                    out.push(base + i);
                    expect_wrapper_flag = takes_script;
                    // 直接调用型包装器：内层命令紧随其后（无中间标志）。
                    expect_wrapped_payload = direct;
                    at_start = false;
                    cmd_position = false;
                    i = end;
                    continue;
                }
                // 包装器后的取脚本参数（`/c`、`-c`、`-Command` …）
                if expect_wrapper_flag && matches!(b[i], b'/' | b'-') {
                    let end = token_end(s, i);
                    if is_wrapper_script_flag(&s[i..end]) {
                        expect_wrapper_flag = false;
                        expect_wrapped_payload = true;
                    }
                    cmd_position = true;
                    i = end;
                    continue;
                }
                expect_wrapper_flag = false;
                at_start = false;
                cmd_position = false;
                i += 1;
            }
        }
    }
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
    // 显式非交互口令形态：--passphrase / -pass pass:xxx / -pass file: / -pass env: / -pass stdin
    // / -passin（openssl 的现代写法）/ --batch / --no-tty
    //
    // `-pass ` 带尾空格只覆盖「`-pass` 作为独立参数」；openssl 推荐的 `-passin pass:xxx`
    // 形如 `-passin`，其 `-pass` 后紧跟 `i` 而非空格，故必须显式识别，否则这条**完全非交互**
    // 的调用会被误判为「需要交互输入口令」而拦截。
    let passphrase_ok = lower.contains("--passphrase")
        || lower.contains("-passin")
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

/// 把命令串归一化成便于子串匹配的形式：小写、去掉引号（`"`/`'`/反引号）、
/// 把连续空白折叠为**单个空格**。
///
/// 目的：让「加不加引号」「用几个空格」这类等价写法落到同一个探针串上。此前
/// `-name python` 只匹配无引号模板，`Stop-Process -Name 'python'`（单引号）、
/// `Get-Process -Name "node" | Stop-Process`（`-Name` 与进程名之间夹引号）、
/// `Stop-Process  -Name   python`（多空格）、`taskkill /IM 'python.exe'` 都能整体绕过拦截
/// ——同一危险操作的等价写法，拦截必须一致。
///
/// 去引号对这批模板是安全的：受保护名是纯字母词（python/node），不会与相邻词意外粘连成
/// 新词；归一化只可能让**更多**等价写法落入既有模板，不会引入跨词误判。
fn kill_probe(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_space = false;
    for ch in s.chars() {
        if ch == '"' || ch == '\'' || ch == '`' {
            continue;
        }
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.extend(ch.to_lowercase());
    }
    out
}

/// 按进程名杀 python/node 是危险的（同名进程全部误杀），拦截并引导端口终止。
pub fn check_blocked_kill(command: &str) -> Option<String> {
    let t = command.trim();
    // 归一化探针：小写 + 去引号 + 折叠空白，使等价写法共享同一匹配模板。
    let lower = kill_probe(t);
    let protected: &[(&str, &str)] = &[("python", "python.exe"), ("node", "node.exe")];

    let mut target: Option<String> = None;
    if lower.contains("taskkill") {
        for (stem, full) in protected {
            if lower.contains(&format!("/im {stem}"))
                || lower.contains(&format!("imagename eq {stem}"))
                || lower.contains(&format!("/im {full}"))
            {
                target = Some(full.to_string());
            }
        }
    }
    if target.is_none() && (lower.contains("stop-process") || lower.contains("spps")) {
        for (stem, full) in protected {
            if lower.contains(&format!("-name {stem}")) || lower.contains(&format!("-name {stem}*"))
            {
                target = Some(full.to_string());
            }
        }
    }
    // 管道形式：`Get-Process <名> | Stop-Process`（最常见的惯用写法，且不带 -Name）。
    // 只在管道两侧同现「取进程 + 终止」且取的是受保护名时拦截，避免误伤无关管道。
    if target.is_none() && (lower.contains("stop-process") || lower.contains("spps")) {
        for (stem, full) in protected {
            // 形如 get-process python / get-process -name python / gps python（引号已归一化）
            let fetches = lower.contains(&format!("get-process {stem}"))
                || lower.contains(&format!("get-process -name {stem}"))
                || lower.contains(&format!("gps {stem}"));
            if fetches {
                target = Some(full.to_string());
            }
        }
    }
    // wmic 按进程名删除：`wmic process where name='python.exe' delete`（归一化后即 name=python.exe）
    if target.is_none() && lower.contains("wmic") && lower.contains("delete") {
        for (stem, full) in protected {
            if lower.contains(&format!("name={full}"))
                || lower.contains(&format!("name='{full}'"))
                || lower.contains(&format!("name=\"{full}\""))
                || lower.contains(&format!("name='{stem}.exe'"))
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

/// 不可逆的**关机/重启/注销**命令。执行会让宿主立刻停机，中断所有正在运行的任务，
/// 并可能在系统层面打断 SQLite 的 WAL 收尾——对 7x24 长驻服务属于致命操作。
///
/// 判据是「语句首 token」：只拦命令位置，字符串/注释里的同名文本不误杀。
const DESTRUCTIVE_POWER: &[&str] = &[
    "shutdown",
    "restart-computer",
    "stop-computer",
    "logoff",
    "shutdown.exe",
];

/// 不可逆的**整目录/整盘删除与格式化**命令。
///
/// 这些命令一旦指向数据目录（`%APPDATA%\coder`）就会直接删掉 `data.db`，
/// 且 Windows 上 `del`/`rd` 默认不进回收站——无法恢复。
///
/// 只拦「命令位置」的调用；`Remove-Item` 是否危险取决于路径，由
/// [`check_destructive_ops`] 结合路径判定，不在这里无差别拦截。
const DESTRUCTIVE_DELETE: &[&str] = &["format", "diskpart"];

/// 会**毁掉数据库本体/数据目录**的命令基名（语句首 token，已归一化）。
///
/// 覆盖三类等价破坏：删除（`del`/`rm`/`rd`/…）、**移走或改名**（`move`/`mv`/`rename`，
/// 效果与删除相同——库文件从此不在原位，进程下次写入会重新建空库）、
/// **清空内容**（`clear-content`/`truncate`，把已提交数据抹成 0 字节）。
const DATA_DESTRUCTIVE_VERBS: &[&str] = &[
    "del",
    "erase",
    "rmdir",
    "rd",
    "rm",
    "remove-item",
    "ri",
    "move",
    "move-item",
    "mv",
    "rename-item",
    "ren",
    "clear-content",
    "clc",
    "truncate",
];

/// 数据目录 / 数据库文件的**路径标识**（小写、引号与反引号已去）。
///
/// 两类形态都算：
/// 1. **环境变量 / 绝对路径形态**：`%appdata%\coder`、`$env:appdata\coder`、
///    `\appdata\roaming\coder`、`/appdata/roaming/coder`、`~/.local/share/coder`、
///    `$env:userprofile`、`$home` 等主目录锚点（见常量注释）。
///    这些自带「用户配置目录」锚点，任何项目都不会误命中。
/// 2. **运行期真实数据目录**（`paths::data_dir()`，见 [`runtime_data_probes`]）。
///
/// **不使用裸相对片段 `coder\data.db` / `coder/data.db`**：它们没有任何锚点，
/// 会让**无关项目**里恰好存在的 `coder` 目录被误拦——实测
/// `rm -f packages\coder\data.db`、`del website\coder\data.db`、`rm -f a/coder/data.db`
/// 全部被拦（都是正常项目路径）。要判真实数据目录，就用 `data_dir()` 的绝对路径。
const DATA_PATH_PROBES: &[&str] = &[
    "%appdata%\\coder",
    "$env:appdata\\coder",
    "$env:appdata$sep",
    "\\appdata\\roaming\\coder",
    "/appdata/roaming/coder",
    "appdata/roaming/coder",
    "appdata\\roaming\\coder",
    // 用户主目录锚点：`del $env:USERPROFILE\...\coder\data.db`、`~/.local/share/coder`、
    // `$HOME/...` 等变体不再依赖 env 展开即可命中（数据目录通常位于主目录之下）。
    "$env:userprofile",
    "$home",
    "~/.local/share/coder",
    "/.local/share/coder",
    ".local/share/coder",
];

/// 运行期数据目录探针：把**本进程实际使用的**数据目录（`paths::data_dir()`）转成
/// 小写、正反斜杠统一后的路径前缀，用于精确判定「删除动作是否指向真实数据目录」。
///
/// 为什么必须运行期取：数据目录可经 `CODER_DATA_DIR` 覆盖，且随用户/机器不同
/// （`C:\Users\<用户>\AppData\Roaming\coder`）。写死 `coder\data.db` 这类相对片段
/// 既会漏（自定义目录）又会误伤（无关项目的 `coder` 目录）。
///
/// 返回值为（不带尾分隔符的）目录路径与库文件路径两个探针。
fn runtime_data_probes() -> Vec<String> {
    let dir = crate::paths::data_dir();
    let mut out = Vec::new();
    for p in [dir.clone(), dir.join("data.db")] {
        let s = p.to_string_lossy().to_lowercase().replace('\\', "/");
        let s = s.trim_end_matches('/').to_string();
        if !s.is_empty() {
            out.push(s);
        }
    }
    out
}

/// 数据目录下**可自由增删**的维护性子目录（相对数据目录）。
///
/// 这些目录装的是用户自建内容（技能、子代理定义），**不是**服务状态：
/// `<数据目录>/skills/<名>` 与 `<数据目录>/agents/<名>` 的删除/重建是正常维护动作，
/// 删掉它们不会丢会话历史或设置，服务下轮扫目录时会自然重建索引。
///
/// 因此对「严格位于这些子目录**之下**」的目标放行删除；数据目录根、`data.db*`、
/// `mcp.json`、`plugins.json` 以及其它任何子路径**一律保持保护**。
const MAINTENANCE_SUBDIRS: &[&str] = &["skills", "agents"];

/// 折叠路径中的 `..` 与 `.` 段（词法折叠，不访问文件系统）。
///
/// 为什么必须有：`del <数据目录>/skills/../data.db` 的**字面量**以 `/skills/` 开头，
/// 若不折叠就会被误判为「技能目录内的维护操作」而放行——实际目标却是主库。
/// 折叠后该路径变成 `<数据目录>/data.db`，落在受保护侧。
///
/// 只处理路径语义，不做符号链接解析（命令尚未执行，无法也无必要解析）。
///
/// 返回 `None` 表示折叠后**爬到了根之上**（如 `a/../../x`）：词法上不可确定最终位置，
/// 调用方按保守处理（不剔除、保持拦截）。
fn fold_dot_segments(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                out.pop()?;
            }
            s => out.push(s),
        }
    }
    Some(out.join("/"))
}

/// 保守版本的路径归一化：尽力折叠 `..`；若折叠失败（爬出根）则**原样返回**。
///
/// 原样返回时 `..` 仍在串内，[`strip_maintenance_targets`] 会因此拒绝剔除任何目标，
/// 于是 `mentions_data_path` 仍能看到数据目录前缀并拦截——即「不确定就拦」。
fn normalize_paths(s: &str) -> String {
    let lower = s.to_lowercase().replace('\\', "/");
    fold_dot_segments(&lower).unwrap_or(lower)
}

/// 把命令串里「指向数据目录下维护性子目录」的路径**剔除**，返回剩余串。
///
/// 目的：让 [`mentions_data_path`] 只在「仍存在受保护的数据路径」时才为真。
/// 逐个匹配 `数据目录/<子目录>` 前缀，并把该前缀**连同其后的路径段**一起删掉。
///
/// 入参须已经 [`normalize_paths`] 归一化（小写、反斜杠转 `/`、`..` 已折叠），
/// 否则前缀与 `..` 的判定都会失真。
///
/// 边界：前缀右侧必须是分隔符或串尾，否则不是真正的路径边界（如 `skillsx` 不匹配 `skills`）。
fn strip_maintenance_targets(normalized: &str) -> String {
    let mut bases: Vec<String> = DATA_PATH_PROBES
        .iter()
        .map(|p| p.replace('\\', "/"))
        .collect();
    bases.extend(runtime_data_probes());
    bases.sort_unstable();
    bases.dedup();

    let mut s = normalized.to_string();
    for base in bases {
        let base = base.trim_end_matches('/').to_string();
        if base.is_empty() {
            continue;
        }
        for sub in MAINTENANCE_SUBDIRS {
            let prefix = format!("{base}/{sub}");
            let mut search_from = 0usize;
            while let Some(rel) = s[search_from..].find(&prefix) {
                let at = search_from + rel;
                let after = at + prefix.len();
                let boundary = s[after..].chars().next();
                if boundary.is_some_and(|c| c != '/') {
                    search_from = after;
                    continue;
                }
                // 一路吃到「不是路径段」的字符为止（空格/引号/分号/管道等）
                let mut end = after;
                for (i, c) in s[after..].char_indices() {
                    if c.is_whitespace()
                        || matches!(
                            c,
                            '"' | '\'' | '`' | ';' | '|' | '&' | '(' | ')' | ',' | '>' | '<' | '*'
                        )
                    {
                        break;
                    }
                    end = after + i + c.len_utf8();
                }
                s.replace_range(at..end, " ");
                search_from = at + 1;
            }
        }
    }
    s
}

/// 命令串中是否出现「指向 coder 数据目录/数据库本体」的路径片段。
///
/// 先查与环境无关的形态（`%appdata%\coder` 等），再查运行期真实数据目录的绝对路径。
///
/// 判定前先经 [`strip_maintenance_targets`] 剔除「数据目录下维护性子目录」的目标，
/// 使删除技能/子代理目录这类正常维护动作不再命中；库文件与其它数据文件不受影响。
fn mentions_data_path(lower: &str) -> bool {
    let stripped = strip_maintenance_targets(&normalize_paths(lower));
    if DATA_PATH_PROBES
        .iter()
        .any(|p| stripped.contains(&p.replace('\\', "/")))
    {
        return true;
    }
    runtime_data_probes()
        .iter()
        .any(|p| stripped.contains(p.as_str()))
}

/// 语句首 token 是否为数据破坏动作，或形如 `Format-Volume D:` / `rmdir /s /q <path>`
/// 这类带参数的删除动作。`rm`/`rd` 等 Windows 命令的删除意图靠「动词 + 目标路径」共同确定，
/// 因此这里只判动词，路径由调用方 [`mentions_data_path`] 判定。
fn is_data_destructive_verb(command: &str) -> bool {
    for start in statement_token_starts(command) {
        let end = token_end(command, start);
        let tok = norm_token(&command[start..end]);
        if DATA_DESTRUCTIVE_VERBS.contains(&tok.as_str()) {
            return true;
        }
    }
    false
}

/// 关键数据路径的判定结果：命中说明命令可能毁掉数据库本体或数据目录。
///
/// 两个条件必须**同时**成立才拦截：
/// 1. 存在数据破坏动作——按**语句首 token** 判定（与 `check_destructive_ops` 的
///    关机/磁盘命令同款口径），而不是子串匹配；
/// 2. 命令中出现指向数据目录/库文件的路径片段——且该路径**不在**维护性子目录内
///    （见 [`MAINTENANCE_SUBDIRS`]：`skills/`、`agents/` 下的增删是正常需求）。
///
/// 为何不能用子串匹配「`rm `」：实测会把大量正常词误伤——`transform data.db to json`、
/// `confirm data.db exists`、`perform`/`inform`/`norm`/`form`/`deform` 全都含子串 `rm `，
/// 于是这些**完全无害**的命令被拦截（实测行为清单已复现）。改为语句 token 后，
/// `inform` 这类词不再被当作删除动词，而 `rm -rf <路径>` 仍按 token `rm` 命中。
fn protectable_data_path(command: &str) -> Option<&'static str> {
    let lower = kill_probe(command);
    if !is_data_destructive_verb(command) {
        return None;
    }
    if mentions_data_path(&lower) {
        return Some("coder 数据目录/数据库文件");
    }
    None
}

/// 执行前检查：拦截「不可逆且会破坏长驻服务状态」的命令。
///
/// 为何必须有（真实事故）：用户通过手机让 AI 执行了一条关机命令，当晚进程被强杀；
/// 次日发现 `data.db` 被重置、而未被 DB 管理的 `mcp.json` 仍然完好——这不是数据库
/// 损坏后自动重建（代码里**不存在**该路径），而是 `data.db*` 被删除后由运行中的进程
/// 重新创建了一个空库。删除与关机的门此前是完全敞开的：本模块原先只拦交互式命令
/// 和「按名杀 python/node」。
///
/// 拦截范围刻意收窄到三类**确定不可逆、且与长驻服务冲突**的操作：
/// 1. 关机/重启/注销（`shutdown` / `Restart-Computer` / `Stop-Computer` / `logoff`）；
/// 2. 磁盘级破坏（`format` / `diskpart`）；
/// 3. **毁掉数据目录/数据库本体**的动作：删除、移走、改名、清空
///    （`del`/`rm`/`Remove-Item`/`move`/`Rename-Item`/`clear-content` …）
///    且命令中出现指向 `%APPDATA%\\coder` 或库文件的路径。
///    例外：数据目录下 [`MAINTENANCE_SUBDIRS`]（`skills/`、`agents/`）**内部**的
///    删除放行——那是用户自建内容，增删是正常维护，不影响库文件与设置。
///
/// 三类判定均按**语句首 token**（`statement_token_starts`），并识别
/// `cmd /c <命令>` 包装后的内层命令；既避免子串误伤（`inform data.db` 这类词），
/// 也避免包装绕过。
///
/// 不拦普通 `Remove-Item <业务文件>` / `del tmp.txt` / `move build\\a.o`：
/// 正常开发任务要删改文件，无差别拦截会让工具不可用（YAGNI 也要求不为想象中的风险加限制）。
/// 返回 Some 表示拦截并附带替代方案。
pub fn check_destructive_ops(command: &str) -> Option<String> {
    let t = command.trim();
    if t.is_empty() {
        return None;
    }

    // 语句级扫描：只看命令/语句首 token，避免误杀字符串/注释里的说明文字。
    for start in statement_token_starts(t) {
        let end = token_end(t, start);
        let tok = norm_token(&t[start..end]);
        if DESTRUCTIVE_POWER.contains(&tok.as_str()) {
            return Some(destructive_blocked(
                &format!("`{tok}` 会关机/重启/注销宿主，中断所有任务并可能损坏数据库"),
                &format!("destructive-power:{tok}"),
                t,
                "计划任务/定时维护请用 run_background 注册任务，不要停机关机；\n\
                 • 需要重启服务请让外部 watchdog 处理，不要在命令里关机",
            ));
        }
        if DESTRUCTIVE_DELETE.contains(&tok.as_str()) {
            return Some(destructive_blocked(
                &format!("`{tok}` 是磁盘级破坏操作（格式化/分区），不可逆"),
                &format!("destructive-disk:{tok}"),
                t,
                "确认目标后如需分区管理请在系统磁盘管理界面手动执行",
            ));
        }
    }

    // 删除动作指向数据目录/数据库本体：单独判定（需同时看动作与路径）
    if let Some(what) = protectable_data_path(t) {
        return Some(destructive_blocked(
            &format!("删除命令指向 {what}，会直接毁掉会话历史与设置"),
            "destructive-data:data-dir",
            t,
            "• 备份数据库请用复制而非移动/删除：Copy-Item \"$env:APPDATA\\coder\\data.db\" backup.db\n\
             • 清理空间请用 coder 自带的周期维护（自动截断 WAL、回收空闲页），无需手工删库",
        ));
    }
    None
}

/// 破坏性命令的拦截文案（区别于交互式命令的替代方案清单）。
fn destructive_blocked(reason: &str, rule: &str, cmd: &str, advice: &str) -> String {
    format!(
        "命令已被拦截（未执行）：{reason}。\n命中规则: {rule}\n\
         这类操作不可逆，且会让服务丢失数据或不可用。\n\
         替代方案：\n{advice}\n\
         被拦截的命令: {}",
        cmd.chars().take(200).collect::<String>()
    )
}

/// 执行后 stderr 的交互失败模式识别，返回追加的提示。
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

    /// 回归护栏：openssl 推荐的**非交互**口令写法 `-passin pass:xxx`
    /// （以及 `-passin env:/file:/stdin:`）必须放行。
    ///
    /// 旧实现只识别 `"-pass "`（`pass` 后跟空格）：`-passin` 的 `pass` 后紧跟 `i`，
    /// 匹配不上 → 这条**完全不需要交互**的解密调用被误拦，用户只能改脚本绕开该工具。
    #[test]
    fn openssl_passin_非交互口令放行() {
        assert_eq!(
            check_interactive("openssl enc -d -aes-256-cbc -in a.enc -out a -passin pass:secret"),
            None,
            "-passin pass:xxx 是非交互写法，不应拦截"
        );
        assert_eq!(
            check_interactive("openssl enc -d -in a.enc -out a -passin env:MY_PASS"),
            None
        );
        assert_eq!(
            check_interactive("openssl enc -in a -out b -passin file:key.txt"),
            None
        );
        // 未给任何非交互口令标记时仍拦截（保持原防护强度）
        assert!(check_interactive("openssl enc -in a -out b").is_some());
        assert!(check_interactive("gpg -d secret.gpg").is_some());
        // 语句首不是 openssl/gpg 时不套用该规则
        assert_eq!(check_interactive("cat notes.txt -passin pass:x"), None);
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

    /// 按进程名终止的后台任务防护：除 taskkill/Stop-Process -Name 外，惯用的**管道形式**
    /// `Get-Process <名> | Stop-Process` 与 wmic 删除也必须拦截（此前后者全部绕过）。
    #[test]
    fn 阻断的按名杀进程_含管道与wmic形式() {
        // 管道形式（最常见、且不带 -Name，此前绕过）
        assert!(check_blocked_kill("Get-Process python | Stop-Process").is_some());
        assert!(check_blocked_kill("Get-Process -Name python | Stop-Process -Force").is_some());
        assert!(check_blocked_kill("gps node | Stop-Process").is_some());
        assert!(check_blocked_kill("get-process \"python\" | spps").is_some());
        // wmic 删除
        assert!(
            check_blocked_kill("wmic process where \"name='python.exe'\" delete").is_some(),
            "wmic 按名删除应拦截"
        );
        // 既有形式仍拦截
        assert!(check_blocked_kill("taskkill /F /IM python.exe").is_some());
        assert!(check_blocked_kill("Stop-Process -Name node").is_some());

        // 假阳性护栏：与受保护进程无关的管道/查询不拦截
        assert_eq!(
            check_blocked_kill("Get-Process chrome | Stop-Process"),
            None,
            "非受保护进程不应拦截"
        );
        assert_eq!(
            check_blocked_kill("Get-Process python"),
            None,
            "只查询不终止"
        );
        assert_eq!(
            check_blocked_kill("Get-Process | Where-Object CPU -gt 50"),
            None
        );
        assert_eq!(
            check_blocked_kill("taskkill /F /PID 1234"),
            None,
            "按 PID 精准终止应放行"
        );
        assert_eq!(
            check_blocked_kill("wmic process where \"name='chrome.exe'\" delete"),
            None
        );
    }

    /// 等价写法必须同样拦截：引号（单/双/反引号）+ 多余空白不得成为绕过口子。
    /// 此前这些形式全部漏网——同一危险操作的写法差异不该改变判定结果。
    #[test]
    fn 阻断的按名杀进程_引号与空白等价写法不绕过() {
        // 单引号
        assert!(check_blocked_kill("Stop-Process -Name 'python'").is_some());
        assert!(check_blocked_kill("taskkill /IM 'python.exe'").is_some());
        assert!(check_blocked_kill("Get-Process 'node' | Stop-Process").is_some());
        // -Name 与进程名之间夹引号
        assert!(check_blocked_kill("Get-Process -Name \"node\" | Stop-Process").is_some());
        assert!(check_blocked_kill("Get-Process -Name \"python\" | Stop-Process -Force").is_some());
        // 多余空白 + 大小写混合 + 反引号
        assert!(check_blocked_kill("Stop-Process   -Name    python").is_some());
        assert!(check_blocked_kill("STOP-PROCESS -NAME NODE").is_some());
        assert!(check_blocked_kill("gps `python` | Stop-Process").is_some());
        // wmic 双引号 / 无引号变体
        assert!(
            check_blocked_kill("wmic process where name=\"python.exe\" delete").is_some(),
            "wmic 双引号变体应拦截"
        );
        assert!(check_blocked_kill("Stop-Process -Name python*").is_some());

        // 归一化不得制造跨词误判：非受保护名/仅查询仍放行
        assert_eq!(check_blocked_kill("Stop-Process -Name 'chrome'"), None);
        assert_eq!(
            check_blocked_kill("Get-Process -Name 'chrome' | Stop-Process"),
            None
        );
        assert_eq!(
            check_blocked_kill("Get-Process python | Select-Object Id"),
            None
        );
        assert_eq!(check_blocked_kill("taskkill /F /PID 4321"), None);
        assert_eq!(
            check_blocked_kill("wmic process where name='nodejs.exe' delete"),
            None,
            "仅前缀相近的其它进程名不应误伤"
        );
    }

    /// 破坏性命令防护：关机/重启/格式化/删数据目录必须拦下，普通删文件放行。
    ///
    /// 背景（真实事故）：手机端 AI 执行了一条关机命令 → 进程被强杀 → 次日 `data.db`
    /// 被重置。原有 guard 只拦交互式命令与按名杀 python/node，这条路径毫无防护。
    #[test]
    fn 破坏性命令_关机与格式化与删数据目录被拦() {
        // 关机/重启/注销（含 .exe 与全路径写法）
        assert!(
            check_destructive_ops("shutdown /s /t 0").is_some(),
            "关机必须拦截"
        );
        assert!(check_destructive_ops("Restart-Computer -Force").is_some());
        assert!(check_destructive_ops("Stop-Computer").is_some());
        assert!(check_destructive_ops("logoff").is_some());
        assert!(check_destructive_ops(r"C:\Windows\System32\shutdown.exe /s").is_some());
        assert!(check_destructive_ops("cd /tmp; shutdown -h now").is_some());

        // 磁盘级破坏
        assert!(check_destructive_ops("format D: /FS:NTFS /Q").is_some());
        assert!(check_destructive_ops("diskpart /s script.txt").is_some());

        // 删除指向 coder 数据目录 / 数据库本体
        assert!(
            check_destructive_ops(r#"Remove-Item "$env:APPDATA\coder" -Recurse -Force"#).is_some(),
            "删数据目录必须拦截"
        );
        assert!(
            check_destructive_ops(r"del %APPDATA%\coder\data.db").is_some(),
            "删主库必须拦截"
        );
        assert!(check_destructive_ops(r"rm -rf /appdata/roaming/coder").is_some());

        // 字符串/注释里的说明文字不误杀
        assert_eq!(
            check_destructive_ops(r#"echo "关机命令是 shutdown /s""#),
            None,
            "字符串里的 shutdown 不应触发拦截"
        );
        assert_eq!(check_destructive_ops("# 注意：不要执行 shutdown"), None);
    }

    /// 回归护栏（修复了真实的**假阳性**）：「含 `rm ` 子串的正常词」不得被当成删除动作。
    ///
    /// 旧实现用 `lower.contains("rm ")` 判定删除动作，于是任何含子串 `rm ` 的单词都命中：
    /// 实测 `transform data.db to json` / `confirm data.db exists` / `perform` / `inform` /
    /// `norm` / `form` / `deform` 这些**完全无害**的命令，只要顺带提到数据文件就被拦截。
    /// 现按语句首 token 判定删除动词，这些词不再命中。
    #[test]
    fn 破坏性命令_rm子串不误伤正常词() {
        for c in [
            r"transform $env:APPDATA\coder\data.db to json",
            r"confirm $env:APPDATA\coder\data.db exists",
            r"perform $env:APPDATA\coder\data.db check",
            r"inform $env:APPDATA\coder\data.db owner",
            r"norm $env:APPDATA\coder\data.db",
            r"form $env:APPDATA\coder\data.db schema",
            r"deform $env:APPDATA\coder\data.db",
            r"Get-Content $env:APPDATA\coder\data.db",
            r"Select-String -Path $env:APPDATA\coder\data.db",
        ] {
            assert_eq!(
                check_destructive_ops(c),
                None,
                "含 rm 子串的正常命令不应被拦截: {c}"
            );
        }
        // 反向：真正的删除动作仍必须拦截（证明不是把整条规则削掉了）
        assert!(check_destructive_ops(r"del %APPDATA%\coder\data.db").is_some());
        assert!(check_destructive_ops(r"rm -rf /appdata/roaming/coder").is_some());
    }

    /// 回归护栏（补上了真实的**假阴性**）：移走 / 改名 / 清空数据库本体，效果与删除等价——
    /// 库文件从此不在原位，进程下次写入会重建空库，已提交数据（含仅存在于 `-wal` 的部分）丢失。
    /// 旧实现只识别删除动词，这三类全部放行。
    #[test]
    fn 破坏性命令_移走改名清空数据库也被拦() {
        for c in [
            r"move $env:APPDATA\coder\data.db gone.txt",
            r"Move-Item $env:APPDATA\coder\data.db D:\tmp\x.db",
            r"Rename-Item $env:APPDATA\coder\data.db x.db",
            r"ren $env:APPDATA\coder\data.db x.db",
            r"clear-content $env:APPDATA\coder\data.db",
        ] {
            assert!(
                check_destructive_ops(c).is_some(),
                "移走/改名/清空数据库必须拦截: {c}"
            );
        }
        // 假阳性护栏：对普通业务文件做同样动作应放行（否则工具不可用）
        assert_eq!(check_destructive_ops(r"move build\a.o build\b.o"), None);
        assert_eq!(check_destructive_ops(r"Rename-Item src\a.rs b.rs"), None);
        assert_eq!(check_destructive_ops(r"clear-content logs\app.log"), None);
    }

    /// 回归护栏（补上了 `cmd /c` 包装的**绕过口子**）：`cmd /c <命令>` 里的命令
    /// 也必须按语句起点识别，否则把危险命令包一层就能绕过全部拦截。
    #[test]
    fn 破坏性命令_cmd_c包装不绕过() {
        assert!(
            check_destructive_ops(r"cmd /c del %APPDATA%\coder\data.db").is_some(),
            "cmd /c del 数据库必须拦截"
        );
        assert!(check_destructive_ops(r"cmd.exe /c del %APPDATA%\coder\data.db").is_some());
        assert!(check_destructive_ops(r"cmd /c rd /s /q %APPDATA%\coder").is_some());
        assert!(
            check_destructive_ops(r"cmd /c shutdown /s").is_some(),
            "cmd /c 包装的关机也必须拦截"
        );
        // 假阳性护栏：cmd /c 执行无害命令应放行
        assert_eq!(check_destructive_ops(r"cmd /c dir"), None);
        assert_eq!(check_destructive_ops(r"cmd /c echo hello"), None);
    }

    /// 回归护栏（修复了真实**假阳性**）：「数据路径」判定不得用**无锚点的相对片段**
    /// `coder\data.db`，否则无关项目里恰好存在的 `coder` 目录会被误拦。
    ///
    /// 实测旧实现会拦下这些**正常项目路径**：`packages\coder\data.db`、`website\coder\data.db`、
    /// `vendor\coder\data.db`、`a/coder/data.db`。根因是 `coder\data.db` 不带任何
    /// 「这是本应用数据目录」的锚点。现改为「带 appdata 锚点的形态 + 运行期真实数据目录绝对路径」。
    #[test]
    fn 破坏性命令_无关项目的coder目录不误拦() {
        for c in [
            r"rm -f packages\coder\data.db",
            r"del website\coder\data.db",
            r"rm -rf vendor\coder\data.db",
            r"rm -f a/coder/data.db",
            r"rm -f myproject\coder\data.db",
            r"rm -rf project\coder",
        ] {
            assert_eq!(
                check_destructive_ops(c),
                None,
                "无关项目里恰好叫 coder 的目录不应被拦: {c}"
            );
        }
        // 常见项目清理一律放行
        for c in [
            r"rm -rf node_modules",
            r"rm -rf target",
            r"rm -rf dist build",
            r"Remove-Item -Recurse -Force target",
            r"rd /s /q target\debug",
            r"rm -rf coder/target",
            r"del .\data.db",
            r"rm -f app.db",
            r"del tests\fixtures\sample.db",
            r"git clean -fdx",
        ] {
            assert_eq!(check_destructive_ops(c), None, "正常项目清理不应被拦: {c}");
        }
    }

    /// 回归护栏：**运行期真实数据目录**（`paths::data_dir()`，可被 `CODER_DATA_DIR` 覆盖）
    /// 下的任何删除都必须拦下——这是「删除指向数据目录」判定的**主判据**，
    /// 写死相对片段既漏（自定义目录）又误伤（无关项目）。
    #[test]
    fn 破坏性命令_运行期数据目录被拦() {
        let dir = crate::paths::data_dir();
        let dir_s = dir.to_string_lossy().to_string();
        for c in [
            format!(r"{dir_s}\data.db"),
            format!(r"{dir_s}\data.db-wal"),
            format!(r"{dir_s}\mcp.json"),
            dir_s.clone(),
        ] {
            let cmd = format!("del {c}");
            assert!(
                check_destructive_ops(&cmd).is_some(),
                "删除真实数据目录内容必须拦截: {cmd}"
            );
            let cmd2 = format!("Remove-Item -Recurse -Force {c}");
            assert!(
                check_destructive_ops(&cmd2).is_some(),
                "递归删除真实数据目录必须拦截: {cmd2}"
            );
        }
        // 带 appdata 锚点的形态与环境变量写法同样拦（不依赖测试机的具体用户名）
        for c in [
            r"del %APPDATA%\coder\data.db",
            r"del $env:APPDATA\coder\data.db",
            r"rm -rf /appdata/roaming/coder",
            r"rm -f ~/AppData/Roaming/coder/data.db",
        ] {
            assert!(
                check_destructive_ops(c).is_some(),
                "appdata 锚点形态必须拦截: {c}"
            );
        }
    }

    /// 回归护栏（补上了**包装器**绕过口子）：把危险命令包一层不得绕过语句级防护。
    ///
    /// 为什么必须有：`cmd /c` 原先靠「`cmd` 之后下一字符是 `/`」识别 `/c`，
    /// 但 `cmd /c "…"` 的下一字符是 `"` → 引号串被整段吞掉 → 内层命令永不被识别。
    /// 实测以下形态**全部放行**（而 `cmd /c shutdown /s` 已被拦）：
    /// `cmd /c "shutdown /s"`、`cmd /c "del …data.db"`、`powershell -Command "…"`、
    /// `bash -c '…'`、`iex '…'`、`& '…'`。加引号是 cmd 处理含空格路径的标准写法，
    /// 即**无需刻意构造**就能绕过造成数据丢失事故的那类命令。
    #[test]
    fn 破坏性命令_包装器与引号不绕过() {
        // 应拦：取脚本参数型包装器（含引号与不含量两种写法）
        for c in [
            r#"cmd /c "shutdown /s /t 0""#,
            r#"cmd /c "del %APPDATA%\coder\data.db""#,
            r"cmd /c rd /s /q %APPDATA%\coder",
            r"cmd /c del %APPDATA%\coder\data.db",
            r"cmd /k del %APPDATA%\coder\data.db",
            r#"powershell -Command "del $env:APPDATA\coder\data.db""#,
            r#"powershell.exe -Command "shutdown /s""#,
            r#"pwsh -c "shutdown /s""#,
            r"bash -c 'rm -rf /appdata/roaming/coder'",
            r"sh -c 'rm -f /appdata/roaming/coder/data.db'",
        ] {
            assert!(
                check_destructive_ops(c).is_some(),
                "包装器 + 内层危险命令必须拦截: {c}"
            );
        }
        // 应拦：直接调用型包装器与 PowerShell 调用运算符
        for c in [
            r"iex 'shutdown /s /t 0'",
            r"Invoke-Expression -Command 'shutdown -s'",
            r#"& "C:\Windows\System32\shutdown.exe" /s"#,
            r"& 'shutdown' /s",
            r"sudo rm -rf /appdata/roaming/coder",
        ] {
            assert!(
                check_destructive_ops(c).is_some(),
                "直接调用型包装器必须拦截: {c}"
            );
        }

        // 假阳性护栏：说明性文本与无害包装调用一律放行（否则工具不可用）
        for c in [
            r#"powershell -Command "Write-Host 'shutdown 文档'""#,
            r"echo 'rm -rf /tmp/x'",
            r#"python -c 'print("shutdown")'"#,
            r#"python -c "print('rm -rf /')""#,
            r"Get-Content docs\shutdown.md",
            r"cmd /c dir",
            r"cmd /c echo hello",
            r"bash -c 'echo hello'",
            r"iex 'Write-Host hi'",
            r"echo hello",
        ] {
            assert_eq!(check_destructive_ops(c), None, "无害命令不应被拦: {c}");
        }
    }

    /// 回归护栏（假阴性修复）：数据目录下**维护性子目录**（`skills/`、`agents/`）内的
    /// 删除/重建是正常需求，必须放行——技能目录本来就要反复增删。
    ///
    /// 背景：此前任何指向数据目录的删除都被拦，用户想清理废弃技能
    /// （`Remove-Item -Recurse -Force ...\coder\skills\skill-creator`）也删不掉，
    /// 属于「拦对了但没有放行通道」。
    #[test]
    fn 破坏性命令_维护性子目录放行() {
        let dir = crate::paths::data_dir();
        let d = dir.to_string_lossy().to_string();
        for c in [
            format!(r#"Remove-Item -Recurse -Force "{d}\skills\skill-creator""#),
            format!(r#"Remove-Item -Recurse -Force "{d}\skills\skill-creator""#),
            format!(r"rm -rf {d}\skills\my-skill"),
            format!(r"rm -rf {d}/skills/my-skill"),
            format!(r"del {d}\skills\old-skill\SKILL.md"),
            format!(r"Remove-Item -Recurse -Force {d}\agents\my-agent.md"),
            format!(r"ri -Recurse -Force {d}\agents"),
            format!(r"rmdir /s /q {d}\skills\foo"),
            r"rm -rf %APPDATA%\coder\skills\foo".to_string(),
            r"rm -rf $env:APPDATA\coder\skills\foo".to_string(),
            r"rm -rf /appdata/roaming/coder/agents/foo".to_string(),
        ] {
            assert_eq!(
                check_destructive_ops(&c),
                None,
                "数据目录下维护性子目录的删除是正常需求，应放行: {c}"
            );
        }
    }

    /// 放行**不得**成为绕过口子：数据目录本体、库文件与其它数据文件仍必须拦。
    #[test]
    fn 破坏性命令_维护性子目录放行不泄漏() {
        let dir = crate::paths::data_dir();
        let d = dir.to_string_lossy().to_string();
        for c in [
            // 数据目录本体
            format!(r"rm -rf {d}"),
            format!(r#"Remove-Item -Recurse -Force "{d}""#),
            r"rm -rf %APPDATA%\coder".to_string(),
            // 库文件与 WAL/SHM
            format!(r"del {d}\data.db"),
            format!(r"rm -f {d}\data.db-wal"),
            r"rm -f %APPDATA%\coder\data.db".to_string(),
            // 其它受保护的数据文件
            format!(r"del {d}\mcp.json"),
            format!(r"del {d}\plugins.json"),
            // 前缀相邻但不是子目录边界（`skillsx` 不是 `skills`）
            format!(r"rm -rf {d}\skillsx"),
            // 借 `..` 爬出维护目录、实际指向主库（关键绕过用例）
            format!(r"del {d}\skills\..\data.db"),
            format!(r"rm -f {d}/skills/../data.db"),
            format!(r#"Remove-Item -Force "{d}\skills\..\data.db""#),
        ] {
            assert!(
                check_destructive_ops(&c).is_some(),
                "受保护数据不得因维护目录例外被放行: {c}"
            );
        }
    }

    /// 主目录锚点变体：`$env:USERPROFILE` / `$HOME` / `~` 形态的数据目录删除必须拦。
    ///
    /// 旧探针只覆盖 `%appdata%\coder` 等固定形态，`
    /// `del $env:USERPROFILE\AppData\Roaming\coder\data.db` 会绕过；
    /// 补充主目录锚点后必须命中。
    #[test]
    fn 破坏性命令_主目录锚点变体不绕过() {
        for c in [
            r"del $env:USERPROFILE\AppData\Roaming\coder\data.db",
            r"del $env:userprofile\AppData\Roaming\coder\data.db",
            r"rm -f $HOME/.local/share/coder/data.db",
            r"rm -rf ~/.local/share/coder",
            r"Remove-Item -Recurse -Force $env:USERPROFILE\AppData\Roaming\coder",
        ] {
            assert!(
                check_destructive_ops(c).is_some(),
                "主目录锚点形态的数据删除不得绕过: {c}"
            );
        }
        // 无关项目路径不误拦（保护栏）
        assert_eq!(
            check_destructive_ops("rm -f packages/userprofile/data.db"),
            None,
            "无删除动词+数据目录锚点共现的普通路径不得拦"
        );
    }

    /// 假阳性护栏：**脚本块里的字符串表达式**不是命令，其中的删除类词不得触发拦截。
    ///
    /// 实测缺陷（`scan_statement_starts` 的 `{` 分支）：`{` 会把位置重置为「语句起点」，
    /// 紧随的引号串被当成内层命令递归，于是 `catch { "del err: $_" }` 里的 `del`
    /// 变成了「数据破坏动词」，与同一命令中的 `$env:APPDATA\coder\skills` 拼成误拦。
    /// 实测被误拦的真实命令是「删会话 + 顺手列 skills 目录」这类完全无害的运维调用。
    ///
    /// 修复方式：区分「命令位置」与「表达式位置」——`;`/换行/`|`/`&`/包装器之后是前者，
    /// `{`/`(`/`=`/`,` 之后是后者，只有前者才递归引号串。
    #[test]
    fn 破坏性命令_脚本块字符串表达式不误拦() {
        for c in [
            // 真实被误拦形态：catch 分支字符串里出现 del
            r#"Invoke-RestMethod -Method Delete -Uri "http://127.0.0.1:7610/api/sessions/x"; try { } catch { "del err: $_" }; Get-ChildItem "$env:APPDATA\coder\skills" -Force"#,
            r#"try { Remove-Item $x } catch { "rm -f $env:APPDATA\coder\skills\a" }"#,
            r#"if ($x) { "move %APPDATA%\coder\skills\a" }"#,
            r#"$msg = "del $env:APPDATA\coder\skills\a""#,
            r#"Write-Output ("del C:\Users\me\AppData\Roaming\coder\skills\a")"#,
        ] {
            assert_eq!(
                check_destructive_ops(c),
                None,
                "脚本块/赋值/括号里的字符串是数据而非命令，不应拦截: {c}"
            );
        }
        // 反向：同样是「引号包命令」的真命令位置，仍必须拦（证明没开口子）
        for c in [
            r#"iex 'del $env:APPDATA\coder\skills\..\data.db'"#,
            r#"'del $env:APPDATA\coder\data.db'"#,
        ] {
            assert!(
                check_destructive_ops(c).is_some(),
                "命令位置的引号串仍须拦截: {c}"
            );
        }
    }

    /// 假阳性护栏：正常开发删改文件、查看数据目录都必须放行——否则工具不可用。
    #[test]
    fn 破坏性命令_普通删文件与只读访问放行() {
        assert_eq!(check_destructive_ops("Remove-Item build\\tmp.log"), None);
        assert_eq!(check_destructive_ops("del tmp.txt"), None);
        assert_eq!(check_destructive_ops("rm -rf node_modules"), None);
        assert_eq!(check_destructive_ops("rd /s /q target\\debug"), None);
        // 只读访问数据目录：不是删除动作，放行
        assert_eq!(
            check_destructive_ops(r"Get-ChildItem $env:APPDATA\coder"),
            None,
            "仅列目录不应拦截"
        );
        assert_eq!(
            check_destructive_ops(r#"Copy-Item "$env:APPDATA\coder\data.db" backup.db"#),
            None,
            "备份（复制）不应拦截"
        );
        // 空命令
        assert_eq!(check_destructive_ops(""), None);
        assert_eq!(check_destructive_ops("   "), None);
    }
}
