//! 同步命令执行核心：UTF-8 强制、stdin 支持、看门狗超时 + 进程树终止、
//! 头尾截断 + 全量输出落盘。超时场景保留超时前已产生的部分输出。
//!
//! 流式解码（`PipeDecoder`）供后台任务采集使用：跨读取块边界保持多字节字符完整，
//! 杜绝 8192 字节块切断 UTF-8 产生的 U+FFFD 替换字符。

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::ExecuteResponse;
use tokio::sync::Mutex;

use super::guard;
use super::shell::ShellInfo;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const SYNC_DEFAULT_TIMEOUT: u64 = 60;
pub const SYNC_HARD_LIMIT: u64 = 300;
pub const ASYNC_DEFAULT_TIMEOUT: u64 = 3600;
pub const ASYNC_HARD_LIMIT: u64 = 86400;

const TRUNC_LINES: usize = 2000;
const HEAD_LINES: usize = 1000;
const TAIL_LINES: usize = 1000;
const MAX_BYTES: usize = 50 * 1024;
const MAX_CAPTURE_BYTES: usize = 8 * 1024 * 1024;

/// 流式解码器：把字节流逐块解码为文本，跨块边界保持多字节字符完整。
///
/// - PowerShell 系（强制 UTF-8）：UTF-8 前缀解码——只消费到最后一个完整字符，
///   残缺尾部留到下一块；流结束的残留若仍不合法则丢弃（绝不散布 U+FFFD）。
/// - 其他 shell（可能 GBK 控制台）：带状态的 GBK 解码器，天然处理跨块多字节。
pub enum PipeDecoder {
    Ps { pending: Vec<u8> },
    Gbk(encoding_rs::Decoder),
}

impl PipeDecoder {
    pub fn new(is_powershell: bool) -> Self {
        if is_powershell {
            Self::Ps {
                pending: Vec::new(),
            }
        } else {
            Self::Gbk(encoding_rs::GBK.new_decoder())
        }
    }

    /// 喂入一个字节块，返回可安全消费的完整文本（不含被截断的半字符）。
    pub fn push(&mut self, chunk: &[u8]) -> String {
        match self {
            Self::Ps { pending } => {
                pending.extend_from_slice(chunk);
                match std::str::from_utf8(pending) {
                    Ok(_) => String::from_utf8(std::mem::take(pending)).expect("valid utf8"),
                    Err(e) => {
                        let valid = e.valid_up_to();
                        if valid > 0 {
                            let s =
                                String::from_utf8(pending[..valid].to_vec()).expect("valid prefix");
                            pending.drain(..valid);
                            s
                        } else if let Some(err_len) = e.error_len() {
                            // 整个缓冲区只有非法字节（真实损坏，非边界截断）：丢弃该字节
                            pending.drain(..err_len);
                            String::new()
                        } else {
                            // 尾部是不完整的多字节字符，等待下一块补齐
                            String::new()
                        }
                    }
                }
            }
            Self::Gbk(dec) => {
                let mut s = String::new();
                let _ = dec.decode_to_string(chunk, &mut s, false);
                s
            }
        }
    }

    /// 流结束：flush 残留数据。
    pub fn finish(&mut self) -> String {
        match self {
            Self::Ps { pending } => {
                if pending.is_empty() {
                    return String::new();
                }

                String::from_utf8(std::mem::take(pending)).unwrap_or_default()
            }
            Self::Gbk(dec) => {
                let mut s = String::new();
                let _ = dec.decode_to_string(&[], &mut s, true);
                s
            }
        }
    }
}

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
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .output();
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
    total_bytes: usize,
    head_kept: usize,
    tail_kept: usize,
    by_lines: bool,
}

/// 头尾截断：超 2000 行保留头 1000 + 尾 1000；再超 50KB 按字节截尾。
fn truncate_head_tail(content: &str) -> Option<Truncated> {
    let total_lines = content.lines().count();
    let total_bytes = content.len();
    if total_lines <= TRUNC_LINES && total_bytes <= MAX_BYTES {
        return None;
    }
    let mut text = content.to_string();
    let mut by_lines = false;
    let (mut head_kept, mut tail_kept) = (0, 0);
    if total_lines > TRUNC_LINES {
        let lines: Vec<&str> = content.lines().collect();
        let head_end = HEAD_LINES.min(lines.len());
        let tail_start = lines.len().saturating_sub(TAIL_LINES);
        let omitted = total_lines.saturating_sub(HEAD_LINES + TAIL_LINES);
        head_kept = head_end;
        tail_kept = lines.len() - tail_start;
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
        text = format!(
            "{}\n... [输出超出 {}KB，已按字节截断]",
            &text[..end],
            MAX_BYTES / 1024
        );
    }
    Some(Truncated {
        text,
        total_lines,
        total_bytes,
        head_kept,
        tail_kept,
        by_lines,
    })
}

/// 全量输出落盘目录（`%TEMP%\coder-shell-tool`）。
pub fn spill_dir() -> PathBuf {
    std::env::temp_dir().join("coder-shell-tool")
}

/// 全量输出落盘（临时目录），返回文件路径。
fn spill(content: &str) -> Option<String> {
    let dir = spill_dir();
    std::fs::create_dir_all(&dir).ok()?;
    // 毫秒时间戳 + 进程内单调序号：同一毫秒内并发截断（如并发子代理）不会互相覆盖。
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("out-{ms}-{seq:04}.txt"));
    std::fs::write(&path, content).ok()?;
    Some(path.to_string_lossy().into_owned())
}

/// 清理落盘目录中**修改时间早于** `older_than` 前、且名为 `out-*.txt` 的历史文件，
/// 返回删除数量。目录不存在或个别文件删除失败都只跳过（不阻塞启动）。
///
/// 落盘文件只为「回看某条命令的完整输出」服务，单轮任务生命周期内即用完；
/// 不清理会让临时目录随运行时长无界增长（实测 7 天累积 23MB）。保留窗口取 24h，
/// 远大于单轮任务时长，不会误删仍可能被 read_file 读取的新文件。
pub fn cleanup_spill_dir(older_than: Duration) -> usize {
    let Some(cutoff) = std::time::SystemTime::now().checked_sub(older_than) else {
        return 0;
    };
    purge_spill_in(&spill_dir(), cutoff)
}

/// 删除 `dir` 中名为 `out-*.txt` 且 mtime 早于 `cutoff` 的普通文件，返回删除数量。
/// 抽成纯函数便于测试（用可控的 `cutoff` 覆盖「过期/未过期」两侧边界）。
fn purge_spill_in(dir: &std::path::Path, cutoff: std::time::SystemTime) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0; // 目录不存在 = 无落盘，正常情况
    };
    let mut removed = 0;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("out-") || !name.ends_with(".txt") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        // 取不到 mtime（文件系统不支持）时保守跳过，不猜删除。
        let Ok(mtime) = meta.modified() else { continue };
        if mtime < cutoff && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

// stdout/stderr/退出码/截断标记等并列输出维度；抽结构体不减少信息量。
#[allow(clippy::too_many_arguments)]
fn compose(
    sh: &ShellInfo,
    so: &[u8],
    se: &[u8],
    exit: Option<i32>,
    timed_out: bool,
    timeout: u64,
    had_input: bool,
    captured_overflow: bool,
) -> String {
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
            let mode = if t.by_lines {
                format!(
                    "共 {} 行 / {} 字节，保留头 {} 行 + 尾 {} 行（行数超 {} 触发）",
                    t.total_lines, t.total_bytes, t.head_kept, t.tail_kept, TRUNC_LINES
                )
            } else {
                format!(
                    "共 {} 行 / {} 字节，超过 {}KB 字节上限触发",
                    t.total_lines,
                    t.total_bytes,
                    MAX_BYTES / 1024
                )
            };
            let mut s = t.text;
            s += &format!("\n⚠ 输出已截断（{mode}）");
            if let Some(p) = full {
                s += &format!("；全量输出已保存: {p}");
            }
            s
        }
        None => raw,
    };

    // 采集层截断：原始输出超过了 MAX_CAPTURE_BYTES 上限，缓冲区被提前停止收集。
    // 必须显式告知——否则「共 N 行/N 字节」只反映已采集部分，模型会低报真实数据量。
    if captured_overflow {
        text += &format!(
            "\n\n⚠ 原始输出超过 {}MB 采集上限，超出部分未被捕获（下方统计仅含已采集内容）。\
             如需完整输出请将结果写入文件后用 read_file 分块读取。",
            MAX_CAPTURE_BYTES / (1024 * 1024)
        );
    }

    if timed_out {
        text +=
            &format!("\n\n[命令超时（{timeout}s），已终止整个进程树；进程未正常退出（无退出码）]");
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
    ExecuteResponse {
        ok: exit == Some(0),
        output: Some(text),
        error: None,
        exit_code: exit,
        duration_ms: None,
        encoding: None,
        bom: None,
        images: Vec::new(),
    }
}

/// 有界输出读取器：把管道内容收集进共享缓冲（上限 MAX_CAPTURE_BYTES），
/// 超限置 overflow 标记。与进程等待并发运行，保证超时后仍能取到已产生输出。
async fn pump_into<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    cap: usize,
    shared: Arc<Mutex<Vec<u8>>>,
    overflow: Arc<AtomicBool>,
) {
    use tokio::io::AsyncReadExt;
    let mut buf = [0u8; 8192];
    loop {
        let n = match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let mut g = shared.lock().await;
        let room = cap.saturating_sub(g.len());
        if room > 0 {
            g.extend_from_slice(&buf[..n.min(room)]);
        }
        if n > room {
            overflow.store(true, Ordering::Relaxed);
        }
    }
}

/// 同步执行一条命令（run_command 工具）。
///
/// 输出采集与进程等待并发：stdout/stderr 各自 pump 到共享缓冲；进程正常退出后
/// 等待读取任务排空；超时时先杀进程树，再排空管道——因此夸大的部分输出会保留，
/// 返回结构携带 `exit_code`（超时/被杀为 None）与 `duration_ms`。
pub async fn run_command(
    cwd: PathBuf,
    args: &serde_json::Value,
    sh: &ShellInfo,
) -> ExecuteResponse {
    let Some(command) = args.get("command").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 command 参数");
    };
    if command.trim().is_empty() {
        return ExecuteResponse::err("命令为空");
    }
    let timeout = clamp_timeout(
        args.get("timeout_secs").and_then(|v| v.as_u64()),
        SYNC_DEFAULT_TIMEOUT,
        SYNC_HARD_LIMIT,
    );
    let input = args
        .get("input")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);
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
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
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
    let mut stdin = child.stdin.take();
    let input_bytes = input.as_deref().map(|s| s.as_bytes().to_vec());
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");

    let so = Arc::new(Mutex::new(Vec::new()));
    let se = Arc::new(Mutex::new(Vec::new()));
    let so_ov = Arc::new(AtomicBool::new(false));
    let se_ov = Arc::new(AtomicBool::new(false));

    let mut readers = tokio::task::JoinSet::new();
    readers.spawn(pump_into(
        stdout,
        MAX_CAPTURE_BYTES,
        so.clone(),
        so_ov.clone(),
    ));
    readers.spawn(pump_into(
        stderr,
        MAX_CAPTURE_BYTES,
        se.clone(),
        se_ov.clone(),
    ));
    // stdin 写入独立任务：与读取并发避免管道互堵；子进程退出/被杀后写失败即自然结束
    let write_task = if let (Some(mut si), Some(bytes)) = (stdin.take(), input_bytes) {
        Some(tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let _ = si.write_all(&bytes).await;
            let _ = si.shutdown().await;
        }))
    } else {
        None
    };

    let started = std::time::Instant::now();
    let (wait_res, timed_out) = {
        let wait = child.wait();
        match tokio::time::timeout(Duration::from_secs(timeout), wait).await {
            Ok(res) => (res, false),
            Err(_) => {
                // 超时：先杀进程树，再短暂等待回收（管道将因此 EOF）
                if let Some(p) = pid {
                    kill_tree(p);
                }
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                (
                    Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "命令超时",
                    )),
                    true,
                )
            }
        }
    };
    // 排空读取任务（子进程已退出/被杀后很快 EOF）；2s 兜底防孙进程占管道导致悬挂
    let drain = async { while readers.join_next().await.is_some() {} };
    if tokio::time::timeout(Duration::from_secs(2), drain)
        .await
        .is_err()
    {
        readers.abort_all();
    }
    if let Some(wt) = write_task {
        let _ = tokio::time::timeout(Duration::from_secs(2), wt).await;
    }

    let exit = if timed_out {
        None
    } else {
        wait_res.ok().and_then(|s| s.code())
    };
    let so_bytes = so.lock().await.clone();
    let se_bytes = se.lock().await.clone();
    // 采集层是否有截断（原始输出超过 MAX_CAPTURE_BYTES）；此前该标记只写不读，导致超量输出被静默丢弃
    let captured_overflow = so_ov.load(Ordering::Relaxed) || se_ov.load(Ordering::Relaxed);
    let text = compose(
        sh,
        &so_bytes,
        &se_bytes,
        exit,
        timed_out,
        timeout,
        input.is_some(),
        captured_overflow,
    );
    let mut resp = response(exit, text);
    resp.duration_ms = Some(started.elapsed().as_millis() as u64);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_decoder_跨块多字节字符完整() {
        // 把「你好」的 UTF-8 字节切成块，模拟任意网络/管道边界，逐块喂入
        let s = "第一段中文内容：你好，世界！mixed english 检查。";
        let bytes = s.as_bytes();
        let mut dec = PipeDecoder::new(true);
        let mut out = String::new();
        let mut i = 0;
        // 用 1..=5 字节不等步长喂入，强制覆盖大量切割点
        let mut step = 1;
        while i < bytes.len() {
            let n = step.min(bytes.len() - i);
            out.push_str(&dec.push(&bytes[i..i + n]));
            i += n;
            step = step % 5 + 1;
        }
        out.push_str(&dec.finish());
        assert_eq!(out, s);
        assert!(!out.contains('\u{FFFD}'), "不得产生 U+FFFD: {out:?}");
    }

    /// 采集层截断必须显式告知：captured_overflow=true 时输出含「采集上限」提示，
    /// 否则超量输出被静默丢弃、统计低报真实数据量。
    #[test]
    fn compose_采集截断提示() {
        let sh = ShellInfo {
            name: "pwsh".into(),
            program: std::path::PathBuf::from("pwsh"),
            flag: "-Command",
            is_powershell: true,
        };
        // 正常：无提示
        let normal = compose(&sh, b"hello\n", b"", Some(0), false, 60, false, false);
        assert!(
            !normal.contains("采集上限"),
            "未溢出不应出现采集上限提示: {normal}"
        );

        // 溢出：必须有明确提示，且不影响既有内容
        let over = compose(&sh, b"hello\n", b"", Some(0), false, 60, false, true);
        assert!(over.contains("采集上限"), "溢出必须提示: {over}");
        assert!(over.contains("8MB"), "应写明上限大小: {over}");
        assert!(over.starts_with("hello"), "原有输出应保留: {over}");

        // 溢出 + 超时：两条提示共存
        let both = compose(&sh, b"partial\n", b"", None, true, 5, false, true);
        assert!(
            both.contains("采集上限") && both.contains("命令超时"),
            "两种提示应共存: {both}"
        );
    }

    #[test]
    fn pipe_decoder_非法字节不散布UFFFD() {
        // 完整合法 UTF-8 里混入一个坏字节：该字节被丢弃，输出其余内容且无 U+FFFD
        let mut good = "正常文本AB".as_bytes().to_vec();
        good.extend_from_slice(&[0xFF, 0xFE]); // 非法字节
        good.extend_from_slice("尾部OK".as_bytes());
        let mut dec = PipeDecoder::new(true);
        let out = dec.push(&good[..good.len() / 2]);
        let out2 = dec.push(&good[good.len() / 2..]);
        let out3 = dec.finish();
        let all = format!("{out}{out2}{out3}");
        assert!(
            !all.contains('\u{FFFD}'),
            "非法字节不应转成 U+FFFD: {all:?}"
        );
    }

    /// 清理落盘目录：只删 `out-*.txt` 且 mtime 早于阈值的文件；新文件与非 out- 文件保留。
    /// 用可控 cutoff 覆盖边界（不依赖写 mtime 的系统调用）。
    #[test]
    fn cleanup_spill_只删过期out文件() {
        use std::time::{Duration, SystemTime};
        let dir = std::env::temp_dir().join("coder-shell-tool-cleanup-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("out-1.txt"), "a").unwrap();
        std::fs::write(dir.join("out-2.txt"), "b").unwrap();
        std::fs::write(dir.join("keep.log"), "c").unwrap(); // 非 out-*.txt
        std::fs::write(dir.join("out-3.bin"), "d").unwrap(); // 非 .txt

        let now = SystemTime::now();
        // cutoff 在过去 → 所有文件都「未过期」，一个都不删
        assert_eq!(purge_spill_in(&dir, now - Duration::from_secs(3600)), 0);
        // cutoff 在很远的将来 → 两个 out-*.txt 都「过期」被删，其余保留
        assert_eq!(
            purge_spill_in(&dir, now + Duration::from_secs(3600)),
            2,
            "应删除 2 个 out-*.txt"
        );
        assert!(!dir.join("out-1.txt").exists());
        assert!(!dir.join("out-2.txt").exists());
        assert!(dir.join("keep.log").exists(), "非 out 文件应保留");
        assert!(dir.join("out-3.bin").exists(), "非 .txt 应保留");

        // 目录不存在 → 0，不 panic
        assert_eq!(
            purge_spill_in(&dir.join("no-such-dir"), now + Duration::from_secs(3600)),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncate_头部保留与统计信息() {
        let mut content = String::new();
        for i in 0..2500 {
            content.push_str(&format!("line {i}\n"));
        }
        let t = truncate_head_tail(&content).expect("应触发截断");
        assert!(t.by_lines);
        assert_eq!(t.total_lines, 2500);
        assert_eq!(t.head_kept, 1000);
        assert_eq!(t.tail_kept, 1000);
        assert!(t.text.starts_with("line 0"));
        assert!(t.text.contains("line 2499"));
    }
}
