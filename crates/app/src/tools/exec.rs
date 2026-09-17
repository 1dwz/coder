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

use super::shell::ShellInfo;

/// 解码前用于「是否为合法 UTF-8」探查的字节数上限。
///
/// 上限存在的理由：`decode` 对非 PowerShell shell 要做「先试 UTF-8、失败再回退 GBK」的判定。
/// 朴素写法把整个缓冲（可达 `MAX_CAPTURE_BYTES` = 8MB）先解码一次仅为了问一句「是不是 UTF-8」，
/// 成功后再整体复制成 `String`——同一份数据被搬运三遍，且这一步在命令执行的关键路径上。
/// 只探查前缀即可判定：UTF-8 的多字节序列最长 4 字节，前 4KB 足以让「含中文/日文等
/// 非 ASCII 内容」的输入暴露非法序列；纯 ASCII 前缀则无论多长都是合法 UTF-8。
/// 边界情况：若前 4KB 恰好在多字节字符中间被截断，`from_utf8` 会报 `error_len() == None`
/// （即「尾部不完整」而非「序列非法」）——这种情况按合法处理，交由调用方的
/// `from_utf8_lossy` 兜底，不会误判成 GBK。
const DECODE_SNIFF_BYTES: usize = 4096;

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
///
/// 两个分支共用同一条约束：**未完成的尾字节必须留在本地缓冲**，绝不能依赖解码器
/// 内部状态跨调用存活。GBK 分支曾经在每次 `push` 里新建 `String` 再调
/// `decode_to_string(chunk, &mut s, false)`：该 API 把「不完整尾字节」留在**解码器内部**
/// 而非写进 `s`，下一轮传来的又是新缓冲，配对永远无法完成，`finish` 也吐不出来——
/// 实测任何输入（含生产用的 8192 字节块）都产出空串，且 `had_errors=false` 不报错，
/// 表现为「后台任务跑完了但输出全空」（见 `gbk_分支不丢输出` 回归测试）。
/// 故 GBK 分支改为在本地 `pending` 里拼接、并只在能确定完整序列时才消费（与 Ps 分支同构）。
pub enum PipeDecoder {
    Ps { pending: Vec<u8> },
    Gbk { pending: Vec<u8> },
}

impl PipeDecoder {
    pub fn new(is_powershell: bool) -> Self {
        if is_powershell {
            Self::Ps {
                pending: Vec::new(),
            }
        } else {
            Self::Gbk {
                pending: Vec::new(),
            }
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
            Self::Gbk { pending } => {
                pending.extend_from_slice(chunk);
                decode_gbk_complete(pending)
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
            Self::Gbk { pending } => {
                if pending.is_empty() {
                    return String::new();
                }
                // 流已结束，不可能再等来配对字节：整体（含不完整尾字节）按 GBK 宽容解码，
                // 坏字节降级为 U+FFFD 而不是静默丢弃，保证「有输出就有内容」。
                let (cow, _, _) = encoding_rs::GBK.decode(pending);
                let out = cow.into_owned();
                pending.clear();
                out
            }
        }
    }
}

/// 从 `pending` 起点消费**所有确定的完整 GBK 序列**，保留尾部可能不完整的字节。
///
/// GBK 是变长编码：ASCII 单字节（0x00–0x7F），其余为双字节（首字节 0x81–0xFE，
/// 次字节 0x40–0xFE 且不含 0x7F）。仅当双字节的首字节之后确实还有字节时才判定为完整，
/// 否则把它留在 `pending` 等下一块——这就是「跨块边界保持多字节字符完整」的实现。
/// 消费到的字节从 `pending` 头部 `drain`。
fn decode_gbk_complete(pending: &mut Vec<u8>) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    while i < pending.len() {
        let b = pending[i];
        if b < 0x80 {
            // ASCII：单字节，直接产出
            out.push(b as char);
            i += 1;
        } else if i + 1 < pending.len() {
            // 双字节序列已完整：交给 encoding_rs 做权威解码（含 GBK 扩展区/罕见码位）
            let pair = [pending[i], pending[i + 1]];
            let (cow, _, _) = encoding_rs::GBK.decode(&pair);
            out.push_str(&cow);
            i += 2;
        } else {
            // 只剩首字节：可能不完整，留给下一块
            break;
        }
    }
    if i > 0 {
        pending.drain(..i);
    }
    out
}

pub fn clamp_timeout(v: Option<u64>, default: u64, max: u64) -> u64 {
    v.unwrap_or(default).clamp(1, max)
}

/// `run_command` / `run_background` 共用的命令参数。
///
/// 两个入口的参数抽取规则必须**逐字一致**（`command` 必填且非空、`input` 空串视为未传、
/// `env` 只接受字符串值），否则同一条命令在同步与后台两条路径上的行为会分叉。
pub struct CommandArgs {
    pub command: String,
    pub timeout: u64,
    pub input: Option<String>,
    pub env: Option<serde_json::Map<String, serde_json::Value>>,
}

/// 解析命令参数；失败时返回可直接作为工具结果下发的错误响应。
///
/// 用 `Box<ExecuteResponse>` 而不直接返回 `ExecuteResponse`：该结构较大（含多个
/// `Option<String>` 与图片列表），直接放进 `Err` 会触发 clippy 的 `result_large_err`
/// （项目要求 clippy 零警告）。
///
/// `default_timeout` / `max_timeout` 由调用方按同步/后台语义给出
/// （后台默认 1 小时，同步默认 60 秒；硬顶分别 24 小时 / 5 分钟）。
pub fn parse_command_args(
    args: &serde_json::Value,
    default_timeout: u64,
    max_timeout: u64,
) -> Result<CommandArgs, Box<ExecuteResponse>> {
    let Some(command) = args.get("command").and_then(|v| v.as_str()) else {
        return Err(Box::new(ExecuteResponse::err("缺少 command 参数")));
    };
    if command.trim().is_empty() {
        return Err(Box::new(ExecuteResponse::err("命令为空")));
    }
    Ok(CommandArgs {
        command: command.to_string(),
        timeout: clamp_timeout(
            args.get("timeout_secs").and_then(|v| v.as_u64()),
            default_timeout,
            max_timeout,
        ),
        input: args
            .get("input")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from),
        env: args.get("env").and_then(|v| v.as_object()).cloned(),
    })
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
///
/// 非 PowerShell 分支的判定只看前 [`DECODE_SNIFF_BYTES`] 字节（理由见该常量文档）：
/// 输入合法时直接引用同一份缓冲零拷贝返回 `Cow::Borrowed`，不再整体复制一次 `String`。
pub fn decode<'a>(bytes: &'a [u8], is_powershell: bool) -> std::borrow::Cow<'a, str> {
    if is_powershell {
        return String::from_utf8_lossy(bytes);
    }
    let head_len = bytes.len().min(DECODE_SNIFF_BYTES);
    match std::str::from_utf8(&bytes[..head_len]) {
        Ok(_) => String::from_utf8_lossy(bytes),
        // 尾部不完整（error_len()==None）不是「非法序列」，按合法 UTF-8 处理。
        Err(e) if e.error_len().is_none() => String::from_utf8_lossy(bytes),
        Err(_) => encoding_rs::GBK.decode(bytes).0,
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

/// 构造一个已配置好的子进程命令（**同步与后台任务共用的唯一入口**）。
///
/// 这五个配置项--shell 程序 + 参数、固定 UTF-8 前缀、工作目录、三条管道、
/// 无窗口窗口 + `kill_on_drop`--在「同步命令」与「后台任务启动」两处必须**逐字一致**：
/// 漏掉 `kill_on_drop` 会在超时/取消时漏杀子进程树；漏掉 `creation_flags` 会在每次命令
/// 执行时弹黑窗（后台任务尤其明显）；漏传 `resolved_command` 会让中文输出变乱码。
/// 两处各自手写一份时，上述任一配置只能靠人眼对齐。
///
/// `input` 决定 stdin 是接管（`Some`）还是关闭（`None`）。
pub fn build_process(
    sh: &ShellInfo,
    command: &str,
    cwd: &std::path::Path,
    env: Option<&serde_json::Map<String, serde_json::Value>>,
    has_input: bool,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(&sh.program);
    cmd.arg(sh.flag)
        .arg(resolved_command(sh, command))
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if has_input {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    if let Some(env) = env {
        for (k, v) in env {
            if let Some(v) = v.as_str() {
                cmd.env(k.as_str(), v);
            }
        }
    }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.kill_on_drop(true);
    cmd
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
    captured_overflow: bool,
) -> String {
    let out = decode(so, sh.is_powershell);
    let err = decode(se, sh.is_powershell);
    // stdout 与 stderr 分段返回，来源可辨（合并会丢失来源且顺序不保证）
    let raw = if out.trim().is_empty() && err.trim().is_empty() {
        "(无输出)".to_string()
    } else if out.trim().is_empty() {
        format!("--- stderr ---\n{err}")
    } else if err.trim().is_empty() {
        out.into_owned()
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
    let a = match parse_command_args(args, SYNC_DEFAULT_TIMEOUT, SYNC_HARD_LIMIT) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    let (command, input, env) = (a.command.as_str(), a.input, a.env);

    if !cwd.is_dir() {
        return ExecuteResponse::err(format!("工作目录不存在: {}", cwd.display()));
    }

    let mut cmd = build_process(sh, command, &cwd, env.as_ref(), input.is_some());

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
        match tokio::time::timeout(Duration::from_secs(a.timeout), wait).await {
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
        a.timeout,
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
        let normal = compose(&sh, b"hello\n", b"", Some(0), false, 60, false);
        assert!(
            !normal.contains("采集上限"),
            "未溢出不应出现采集上限提示: {normal}"
        );

        // 溢出：必须有明确提示，且不影响既有内容
        let over = compose(&sh, b"hello\n", b"", Some(0), false, 60, true);
        assert!(over.contains("采集上限"), "溢出必须提示: {over}");
        assert!(over.contains("8MB"), "应写明上限大小: {over}");
        assert!(over.starts_with("hello"), "原有输出应保留: {over}");

        // 溢出 + 超时：两条提示共存
        let both = compose(&sh, b"partial\n", b"", None, true, 5, true);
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

    /// 未超限（行数与字节数都在界内）必须返回 None——截断判定不得误伤正常输出。
    #[test]
    fn truncate_未超限不截断() {
        assert!(truncate_head_tail("").is_none());
        assert!(truncate_head_tail("单行短文本").is_none());
        // 恰好等于行数上限：> 才截断，等号放行
        let exact = "x\n".repeat(TRUNC_LINES);
        assert_eq!(exact.lines().count(), TRUNC_LINES);
        assert!(
            truncate_head_tail(&exact).is_none(),
            "恰好 {TRUNC_LINES} 行不应触发截断"
        );
    }

    /// decode 的 GBK 回退分支：非 PowerShell shell 下，非 UTF-8 字节必须按 GBK 解码，
    /// 不得硬解成乱码。（此前该分支在测试里从未被走到——`compose` 测试只传 is_powershell=true 且输入为纯 ASCII。）
    #[test]
    fn decode_非powershell_回退GBK() {
        // "中文GBK测试" 的 GBK 字节（在 UTF-8 下是非法序列，必然触发回退）
        let gbk = [
            0xD6, 0xD0, 0xCE, 0xC4, 0x47, 0x42, 0x4B, 0xB2, 0xE2, 0xCA, 0xD4,
        ];
        assert_eq!(decode(&gbk, false), "中文GBK测试");
        // 合法 UTF-8 走直通，零拷贝借用原缓冲
        let utf8 = "中文OK".as_bytes();
        let d = decode(utf8, false);
        assert!(
            matches!(d, std::borrow::Cow::Borrowed(_)),
            "合法输入应零拷贝"
        );
        assert_eq!(d, "中文OK");
        // PowerShell 分支：强制按 UTF-8 宽容解码（非法字节降级为 U+FFFD，不猜测 GBK）
        let ps = decode(&gbk, true);
        assert!(!ps.contains("中文"), "PowerShell 分支不应做 GBK 猜测: {ps}");
    }

    /// decode 探查边界的回归：前 [`DECODE_SNIFF_BYTES`] 字节恰好切在多字节字符中间时，
    /// 必须判为合法 UTF-8（尾部不完整 ≠ 序列非法），不得误回退 GBK 而把整段解成乱码。
    #[test]
    fn decode_前缀截断在多字节字符中间不误判() {
        // 构造前缀长度恰好落在某个 3 字节汉字中间的输入
        let filler = "a".repeat(DECODE_SNIFF_BYTES - 1);
        let s = format!("{filler}中文字符");
        let bytes = s.as_bytes();
        assert!(
            std::str::from_utf8(bytes).is_ok(),
            "前置条件：整体应为合法 UTF-8"
        );
        // 前 4096 字节结尾落在「中」的第 2 个字节上
        assert!(std::str::from_utf8(&bytes[..DECODE_SNIFF_BYTES]).is_err());
        assert_eq!(decode(bytes, false), s, "不得因前缀截断误判为 GBK");
    }

    /// clamp_timeout 的三条分支：None 取默认、下界抬到 1、上界压到 max。
    /// 该函数决定 run_command / run_background / wait_task 的超时语义，此前无任何单测。
    #[test]
    fn clamp_timeout_三分支() {
        assert_eq!(clamp_timeout(None, 60, 300), 60, "None 应取默认值");
        assert_eq!(clamp_timeout(Some(120), 60, 300), 120, "区间内原样保留");
        assert_eq!(clamp_timeout(Some(0), 60, 300), 1, "低于下界抬到 1");
        assert_eq!(clamp_timeout(Some(99999), 60, 300), 300, "高于上界压到 max");
    }

    /// resolved_command 的两条分支：PowerShell 加 UTF-8 前缀，其他 shell 原样。
    /// 前缀缺失会让 pwsh 按 ANSI 代码页输出，非 ASCII 内容直接乱码。
    #[test]
    fn resolved_command_仅powershell加UTF8前缀() {
        let ps = ShellInfo {
            name: "pwsh".into(),
            program: PathBuf::from("pwsh"),
            flag: "-Command",
            is_powershell: true,
        };
        let got = resolved_command(&ps, "Write-Output '中'");
        assert!(got.contains("OutputEncoding"), "应设置输出编码: {got}");
        assert!(
            got.ends_with("Write-Output '中'"),
            "原命令应原样保留在末尾: {got}"
        );

        let sh = ShellInfo {
            name: "cmd".into(),
            program: PathBuf::from("cmd"),
            flag: "/C",
            is_powershell: false,
        };
        assert_eq!(resolved_command(&sh, "echo hi"), "echo hi");
    }

    /// pump_into 的采集上限：超过 cap 的部分不得进入缓冲，且必须置 overflow 标记。
    /// compose 的「采集上限」提示完全依赖这个标记——标记没置位，超量输出就被静默丢弃。
    #[tokio::test]
    async fn pump_into_超上限停止采集并置标记() {
        use std::sync::atomic::AtomicBool;
        let payload = [b'x'; 100];
        let shared = Arc::new(Mutex::new(Vec::new()));
        let overflow = Arc::new(AtomicBool::new(false));
        // cap = 40：只应收集前 40 字节，其余读出来但丢弃
        pump_into(&payload[..], 40, shared.clone(), overflow.clone()).await;
        assert_eq!(shared.lock().await.len(), 40, "缓冲应停在上限");
        assert!(
            overflow.load(Ordering::Relaxed),
            "超限必须置 overflow 标记，否则模型无法得知输出被截断"
        );

        // 未超限：不置标记，全部收集
        let shared2 = Arc::new(Mutex::new(Vec::new()));
        let ov2 = Arc::new(AtomicBool::new(false));
        pump_into(&payload[..], 100, shared2.clone(), ov2.clone()).await;
        assert_eq!(shared2.lock().await.len(), 100, "刚好等于上限应全部收集");
        assert!(!ov2.load(Ordering::Relaxed), "未超限不应置标记");

        // cap = 0：一个字节都不收，但必须置标记（否则等于静默丢弃）
        let shared3 = Arc::new(Mutex::new(Vec::new()));
        let ov3 = Arc::new(AtomicBool::new(false));
        pump_into(&payload[..], 0, shared3.clone(), ov3.clone()).await;
        assert!(shared3.lock().await.is_empty());
        assert!(ov3.load(Ordering::Relaxed), "cap=0 仍须告知有数据被丢弃");
    }

    /// PipeDecoder 的 GBK 分支（非 PowerShell shell）：**回归 `后台任务输出全空`**。
    ///
    /// 旧实现用 `decode_to_string(chunk, &mut s, false)` 逐块解码：该 API 把不完整尾字节
    /// 留在**解码器内部**而非写进新 `String`，下一轮又是新缓冲，配对永不成字，`finish` 也
    /// 吐不出来——实测任何输入（含生产用的 8192 字节块）都产出空串且 `had_errors=false`。
    /// 表现为「shell 非 PowerShell 时，run_background 采集到的输出恒为空且无任何提示」。
    /// 本测试逐一覆盖 1/2/3/5/7/8192 字节块长，确保跨任意块边界都逐字符还原。
    #[test]
    fn pipe_decoder_gbk分支不丢输出() {
        let src = "GBK 中文内容：测试跨块边界完整性。ABC123";
        let (gbk, _, had_errors) = encoding_rs::GBK.encode(src);
        assert!(!had_errors, "测试数据应可 GBK 编码");
        let bytes = gbk.to_vec();

        for step in [1usize, 2, 3, 5, 7, 8192] {
            let mut dec = PipeDecoder::new(false);
            let mut out = String::new();
            let mut i = 0;
            while i < bytes.len() {
                let n = step.min(bytes.len() - i);
                out.push_str(&dec.push(&bytes[i..i + n]));
                i += n;
            }
            out.push_str(&dec.finish());
            assert_eq!(out, src, "块长 {step} 应逐字符还原（旧实现恒返回空串）");
            assert!(!out.contains('\u{FFFD}'), "块长 {step} 不得掺入替换字符");
        }
    }

    /// GBK 分支的块边界：双字节字符被一切为二时，首字节必须留待下一块，不得提前消费或丢弃。
    #[test]
    fn pipe_decoder_gbk分支跨块保留半字符() {
        let (gbk, _, _) = encoding_rs::GBK.encode("中文字");
        let bytes = gbk.to_vec();
        assert_eq!(bytes.len(), 6, "3 个 GBK 汉字应为 6 字节");
        let mut dec = PipeDecoder::new(false);
        // 首块 1 字节 = 「中」的首字节，不构成完整序列 → 不产出、留在 pending
        assert_eq!(dec.push(&bytes[..1]), "", "单独的 GBK 首字节不应产出文本");
        // 补上第二字节 → 凑成「中」
        assert_eq!(dec.push(&bytes[1..2]), "中");
        // 一次喂剩余的 4 字节（两个完整汉字）
        assert_eq!(dec.push(&bytes[2..]), "文字");
        assert_eq!(dec.finish(), "", "已全部消费，finish 应无残留");
    }

    /// GBK 分支的 finish：流结束时若仍有孤立首字节（真实损坏），按 GBK 宽容解码，
    /// 不 panic、不静默丢弃（丢弃等于「有输出却读不到」）。
    #[test]
    fn pipe_decoder_gbk分支finish处理孤立字节() {
        let mut dec = PipeDecoder::new(false);
        // 0xD6 是「中」的首字节，单独出现即不完整
        let out = dec.push(&[0xD6]);
        assert_eq!(out, "", "不完整序列不应承诺产出");
        let tail = dec.finish();
        assert!(
            !tail.is_empty(),
            "finish 必须吐出残留（宽容解码），不得静默丢弃"
        );
        assert_eq!(dec.finish(), "", "finish 后状态应清空且幂等");
    }

    /// PipeDecoder::finish 的 Ps 分支在残留不完整时不得 panic（丢弃而非崩溃），
    /// 且已完成部分必须已返回。此前只覆盖了「pending 为空」的早退路径。
    #[test]
    fn pipe_decoder_finish_残留不完整不panic() {
        let mut dec = PipeDecoder::new(true);
        // 「中」的首字节单独喂入 → 属于不完整序列，push 返回空、留在 pending
        let partial = &"中".as_bytes()[..1];
        assert_eq!(dec.push(partial), "", "不完整字符不应产出文本");
        // finish 丢弃残留（不 panic、不散布 U+FFFD）
        let tail = dec.finish();
        assert!(tail.is_empty() || !tail.contains('\u{FFFD}'), "{tail:?}");

        // 正常完整输入：finish 之后状态清空，再 finish 返回空
        let mut dec2 = PipeDecoder::new(true);
        assert_eq!(dec2.push("完整文本".as_bytes()), "完整文本");
        assert_eq!(dec2.finish(), "");
        assert_eq!(dec2.finish(), "", "finish 应幂等");
    }
}
