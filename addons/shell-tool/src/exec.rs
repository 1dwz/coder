//! 同步命令执行核心：UTF-8 强制、stdin 支持、看门狗超时 + 进程树终止、
//! 头尾截断 + 全量输出落盘（参考 pi bash 扩展的 executeCommand）。

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use common::ExecuteResponse;

use crate::guard;
use crate::shell::ShellInfo;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const SYNC_DEFAULT_TIMEOUT: u64 = 60;
pub const SYNC_HARD_LIMIT: u64 = 300;
pub const ASYNC_DEFAULT_TIMEOUT: u64 = 3600;
pub const ASYNC_HARD_LIMIT: u64 = 86400;

const TRUNC_LINES: usize = 2000;
const HEAD_LINES: usize = 1000;
const TAIL_LINES: usize = 1000;
const MAX_BYTES: usize = 50 * 1024;

pub fn clamp_timeout(v: Option<u64>, default: u64, max: u64) -> u64 {
    v.unwrap_or(default).clamp(1, max)
}

/// 终止整个进程树（Windows: taskkill /F /T）
pub fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).output();
    }
}

/// 输出解码：PowerShell 已强制 UTF-8；其他 shell 先试 UTF-8，失败回退 GBK（中文 Windows 控制台）。
pub fn decode(bytes: &[u8], is_powershell: bool) -> String {
    if is_powershell {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::GBK.decode(bytes);
            cow.into_owned()
        }
    }
}

/// PowerShell 前缀强制 UTF-8 输出，避免默认 ANSI 代码页（如 GBK）打乱非 ASCII 字符。
pub fn resolved_command(sh: &ShellInfo, command: &str) -> String {
    if sh.is_powershell {
        format!(
            "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; \
             $OutputEncoding=[System.Text.Encoding]::UTF8; {command}"
        )
    } else {
        command.to_string()
    }
}

struct Truncated {
    text: String,
    total_lines: usize,
    by_lines: bool,
}

/// 头尾截断：超 2000 行保留头 1000 + 尾 1000；再超 50KB 按字节截尾。
fn truncate_head_tail(content: &str) -> Option<Truncated> {
    let total_lines = content.lines().count();
    if total_lines <= TRUNC_LINES && content.len() <= MAX_BYTES {
        return None;
    }
    let mut text = content.to_string();
    let mut by_lines = false;
    if total_lines > TRUNC_LINES {
        let lines: Vec<&str> = content.lines().collect();
        let head_end = HEAD_LINES.min(lines.len());
        let tail_start = lines.len().saturating_sub(TAIL_LINES);
        let omitted = total_lines.saturating_sub(HEAD_LINES + TAIL_LINES);
        text = format!(
            "{}\n\n... [中间省略 {} 行] ...\n\n{}",
            lines[..head_end].join("\n"),
            omitted,
            lines[tail_start..].join("\n")
        );
        by_lines = true;
    }
    if text.len() > MAX_BYTES {
        let mut end = MAX_BYTES;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text = format!("{}\n... [输出超出 {}KB，已按字节截断]", &text[..end], MAX_BYTES / 1024);
        by_lines = false;
    }
    Some(Truncated { text, total_lines, by_lines })
}

/// 全量输出落盘（临时目录），返回文件路径。
fn spill(content: &str) -> Option<String> {
    let dir = std::env::temp_dir().join("coder-shell-tool");
    std::fs::create_dir_all(&dir).ok()?;
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    let path = dir.join(format!("out-{ms}.txt"));
    std::fs::write(&path, content).ok()?;
    Some(path.to_string_lossy().into_owned())
}

fn compose(sh: &ShellInfo, so: &[u8], se: &[u8], exit: Option<i32>, timed_out: bool, timeout: u64, had_input: bool) -> String {
    let out = decode(so, sh.is_powershell);
    let err = decode(se, sh.is_powershell);
    let hint = if matches!(exit, Some(c) if c != 0) {
        guard::detect_interactive_error(&err, had_input)
    } else {
        None
    };

    // stdout 与 stderr 分段返回，来源可辨（合并会丢失来源且顺序不保证）
    let raw = if out.trim().is_empty() && err.trim().is_empty() {
        "(无输出)".to_string()
    } else if out.trim().is_empty() {
        format!("--- stderr ---\n{err}")
    } else if err.trim().is_empty() {
        out
    } else {
        format!("--- stdout ---\n{out}\n--- stderr ---\n{err}")
    };

    let mut text = match truncate_head_tail(&raw) {
        Some(t) => {
            let full = spill(&raw);
            let mode = if t.by_lines { "头尾保留" } else { "字节截断" };
            let mut s = t.text;
            s += &format!("\n⚠ 输出已截断（{}，共 {} 行）", mode, t.total_lines);
            if let Some(p) = full {
                s += &format!("；全量输出已保存: {p}");
            }
            s
        }
        None => raw,
    };

    if timed_out {
        text += &format!("\n\n[命令超时（{timeout}s），已终止整个进程树]");
    } else if let Some(c) = exit {
        if c != 0 {
            text += &format!("\n\nExit code: {c}");
            if let Some(h) = hint {
                text.push('\n');
                text += &h;
            }
        }
    }
    text
}

fn response(exit: Option<i32>, text: String) -> ExecuteResponse {
    if exit == Some(0) {
        ExecuteResponse::ok(text)
    } else {
        // 非零退出码是有效结果：ok=false 让调用方感知失败，output 仍携带完整输出
        ExecuteResponse { ok: false, output: Some(text), error: None }
    }
}

/// 同步执行一条命令（run_command 工具）。
pub async fn run_command(cwd: PathBuf, args: &serde_json::Value, sh: &ShellInfo) -> ExecuteResponse {
    let Some(command) = args.get("command").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 command 参数");
    };
    if command.trim().is_empty() {
        return ExecuteResponse::err("命令为空");
    }
    let timeout = clamp_timeout(args.get("timeout_secs").and_then(|v| v.as_u64()), SYNC_DEFAULT_TIMEOUT, SYNC_HARD_LIMIT);
    let input = args.get("input").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from);
    let env = args.get("env").and_then(|v| v.as_object()).cloned();

    if let Some(msg) = guard::check_interactive(command) {
        return ExecuteResponse::err(msg);
    }
    if let Some(msg) = guard::check_blocked_kill(command) {
        return ExecuteResponse::err(msg);
    }
    if !cwd.is_dir() {
        return ExecuteResponse::err(format!("工作目录不存在: {}", cwd.display()));
    }

    let mut cmd = tokio::process::Command::new(&sh.program);
    cmd.arg(sh.flag)
        .arg(resolved_command(sh, command))
        .current_dir(&cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    if let Some(env) = &env {
        for (k, v) in env {
            if let Some(v) = v.as_str() {
                cmd.env(k.as_str(), v);
            }
        }
    }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return ExecuteResponse::err(format!("启动命令失败: {e}")),
    };
    let pid = child.id();
    if let Some(input) = &input {
        if let Some(mut si) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            let _ = si.write_all(input.as_bytes()).await;
            let _ = si.shutdown().await;
        }
    }

    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");
    use tokio::io::AsyncReadExt;

    let mut so: Vec<u8> = Vec::new();
    let mut se: Vec<u8> = Vec::new();
    let run = async {
        let (r1, r2) = tokio::join!(stdout.read_to_end(&mut so), stderr.read_to_end(&mut se));
        r1.and(r2)?;
        let status = child.wait().await?;
        Ok::<_, std::io::Error>(status)
    };

    match tokio::time::timeout(Duration::from_secs(timeout), run).await {
        Ok(Ok(status)) => {
            let text = compose(sh, &so, &se, status.code(), false, timeout, input.is_some());
            response(status.code(), text)
        }
        Ok(Err(e)) => ExecuteResponse::err(format!("执行出错: {e}")),
        Err(_) => {
            if let Some(p) = pid {
                kill_tree(p);
            }
            // 给管道一点时间排空，尽量保留超时前的部分输出
            let _ = tokio::time::timeout(Duration::from_secs(5), async {
                let _ = tokio::join!(stdout.read_to_end(&mut so), stderr.read_to_end(&mut se));
                let _ = child.wait().await;
            })
            .await;
            let text = compose(sh, &so, &se, None, true, timeout, input.is_some());
            ExecuteResponse { ok: false, output: Some(text), error: None }
        }
    }
}
