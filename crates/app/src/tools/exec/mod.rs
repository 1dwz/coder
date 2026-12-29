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

use crate::contracts::ExecuteResponse;
use tokio::sync::Mutex;

use super::shell::ShellInfo;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const SYNC_DEFAULT_TIMEOUT: u64 = 60;
pub const SYNC_HARD_LIMIT: u64 = 300;
pub const ASYNC_DEFAULT_TIMEOUT: u64 = 3600;
pub const ASYNC_HARD_LIMIT: u64 = 86400;

pub(crate) const TRUNC_LINES: usize = 2000;
const HEAD_LINES: usize = 1000;
const TAIL_LINES: usize = 1000;
pub(crate) const MAX_BYTES: usize = 50 * 1024;
/// 字节兜底触发时**真正留给模型**的尾部预览大小（字节）。
///
/// 旧实现在字节上限触发时保留最后 50KB 整段灌进上下文（2026-12 复盘 P1-5：一条写坏的
/// 命令产生 20,688 行 / 884KB，截完还塞回 5 万字节，一次吃掉大半上下文预算）。
/// 全量输出本来就已落盘（`stored`），所以这里只留一小段尾部预览（报错与最终结论在末尾），
/// 其余让模型按 `stored` 路径用 read_file / search_code 去读。
///
/// 只影响**字节预算**这一支：行数预算（头 1000 + 尾 1000）不变。
pub(crate) const PREVIEW_BYTES: usize = 8 * 1024;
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
                // 非法字节之后可能还跟着合法尾部（例如原生命令输出混入非 UTF-8 字节后
                // 继续打报错行）：逐段跳过非法字节并保留合法文本，只丢弃真正不完整的尾序列。
                let mut rest = std::mem::take(pending);
                let mut out = String::new();
                loop {
                    match std::str::from_utf8(&rest) {
                        Ok(s) => {
                            out.push_str(s);
                            break;
                        }
                        Err(e) => {
                            let valid = e.valid_up_to();
                            if valid > 0 {
                                out.push_str(
                                    std::str::from_utf8(&rest[..valid]).expect("valid prefix"),
                                );
                                rest.drain(..valid);
                            } else if let Some(err_len) = e.error_len() {
                                rest.drain(..err_len);
                            } else {
                                // 末尾半字符：按既定口径丢弃残留，不散布 U+FFFD。
                                break;
                            }
                        }
                    }
                }
                out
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

/// `run_command` / `background_run` 共用的命令参数。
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

/// 终止整个进程树（Windows: `taskkill /F /T`；Unix: 杀**整个进程组**）。
///
/// # 为什么 Unix 侧不能只 `kill -9 <pid>`
///
/// 子进程是由 shell 启动的（`sh -c "sleep 100"`），被 kill 的 `sh` 会死，但它
/// fork 出来的 `sleep` 不会——它被 init 收养、继续占着 CPU/端口/文件锁。
/// 对一个跑 `run_command` 的 7x24 服务来说，反复取消/超时就会攒下一串这种孤儿，
/// 且它们不在任何任务表里，**无从回收**（既没有 pid 记录也没有看门狗管它们）。
///
/// 所以 `build_process` 给子进程设了 `process_group(0)`（自成一组，pgid == pid），
/// 这里用 `kill -9 -<pid>` 打整个组。两处必须成对：少了 `process_group` 负号
/// 就指向一个不存在的组（或更糟：命中别的进程组）；少了负号则只杀 shell 本身。
///
/// 返回 `true` = 清理命令**真的执行成功**；`false` = 失败（权限不足 / 进程不存在 /
/// 无 `kill` 或 `taskkill` 命令）。
///
/// **为什么需要返回值**（2026-12 对抗审查第十六轮 P2）：旧实现把 `output()` 整个
/// `let _ =` 丢掉，而三处调用方都无条件回报「整个进程树已杀」——那是**没验证过就下的结论**。
/// 用户看到「已终止」、托盘却还列着它，两边不一致且无任何线索可归因。
pub fn kill_tree(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // `taskkill` 的退出码才是判据：0 = 至少杀了一个，1 = 没找到 / 无权限。
        // 对**已结束**的进程它是 1（桌上无事可做），所以正常退出路径上这里返回 false
        // 不代表出了事——调用方只在「我们确实指望它杀东西」的地方（cancel / 超时）把
        // false 当告警。
        match std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            Ok(o) => o.status.success(),
            Err(e) => {
                tracing::warn!(pid, "调用 taskkill 失败（进程树可能仍在跑）: {e}");
                false
            }
        }
    }
    #[cfg(not(windows))]
    {
        // 负 pid = 「向进程组发送信号」。先礼后兵没有意义（这里是被取消/超时后的
        // 兜底清理），直接用 SIGKILL 与其语义一致。
        let group = format!("-{pid}");
        let grouped = std::process::Command::new("kill")
            .args(["-9", &group])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if grouped {
            return true;
        }
        // 兜底：若 `process_group` 因平台差异未生效（如某些非 Linux 目标），
        // 组 kill 会失败，此时再按单 pid 杀一次，至少杀掉 shell 本身。
        // 组杀已成功时不再补杀单 pid：子进程可能已被 `wait()` 回收，PID 复用时
        // 会误杀无关进程。
        std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

/// Unix 取消兜底：`run_command` 的 future 被外层 `select!` 丢弃时，Drop 里杀掉整个进程组。
#[cfg(not(windows))]
struct KillTreeOnDrop {
    pid: Option<u32>,
    armed: bool,
}

#[cfg(not(windows))]
impl Drop for KillTreeOnDrop {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(pid) = self.pid {
            let _ = kill_tree(pid);
        }
    }
}

/// 输出解码：PowerShell 已强制 UTF-8；其他 shell 先试 UTF-8，失败回退 GBK（中文 Windows 控制台）。
///
/// 非 PowerShell 分支的判据是**整段**合法 UTF-8：`from_utf8` 成功时直接借用同一份缓冲
/// 零拷贝返回 `Cow::Borrowed`（**单遍扫描**，比「拷贝一次再 `String`」更省）。
///
/// 不要把它改回「只探查前缀」。曾经的实现只看前 4KB 是否合法 UTF-8，注释里写着
/// 「纯 ASCII 前缀则无论多长都是合法 UTF-8」——**这条推理是错的**：前缀是 ASCII 并不蕴含
/// 后缀是 UTF-8，它只说明「前 4KB 没给出 GBK 的证据」。于是中文 Windows 上
/// `cmd /c git …` / `java` / 旧工具那种「英文前缀 + GBK 中文报错」的形状会被整段按 UTF-8
/// 宽容解码，中文全变成 `����`，不报错、不告警，而模型与用户都靠这段输出判断失败原因。
/// 判据是「整段合法 UTF-8 才按 UTF-8」，没有第二种说法。
pub fn decode<'a>(bytes: &'a [u8], is_powershell: bool) -> std::borrow::Cow<'a, str> {
    if is_powershell {
        return String::from_utf8_lossy(bytes);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => std::borrow::Cow::Borrowed(s),
        // 尾部不完整（`error_len() == None`）不是「非法序列」，按合法 UTF-8 宽容解码：
        // 输出被 `MAX_CAPTURE_BYTES` 截断时正是这个形状，判成 GBK 会把前面整段 UTF-8 打乱。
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
    // Unix：让子进程自成进程组（`pgid == pid`），使 [`kill_tree`] 能用 `kill -9 -<pid>`
    // 打掉整组。sh 启动的命令会 fork 出孙进程（`sh -c "sleep 100"` 的 `sleep`），
    // 只杀 shell 会留下孤儿。两处必须成对：这里不设组，那边的负号就指向不存在的组。
    //
    // API 出自 `tokio::process::Command::process_group`（Unix 专有，等价于子进程里
    // `setpgid`），不需要额外导入 trait——它是 Tokio 自身的方法，不是 `CommandExt` 的。
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.kill_on_drop(true);
    cmd
}

/// 头尾截断：超 2000 行保留头 1000 + 尾 1000；再超 50KB 时**保尾**按字节切。
///
/// # 为什么字节兜底必须保尾（2026-11-20 实测缺陷）
///
/// 行数路径早就是「头 1000 + 尾 1000」，可一旦撞上 50KB 字节上限，旧实现用
/// [`crate::platform::text::truncate_bytes`] 从**头部**切——于是「25500 行、保留头 1000 + 尾 1000」
/// 那句提示看着成立，实际交出去的只有开头那 50KB：**尾巴（报错、失败用例、最终结论）
/// 恰恰是模型最需要的那几十行被砍掉了**，而提示里还写着「保留…+ 尾 1000 行」。
/// 改成按尾切后，两条路径的方向一致，也才与 `run_command` 描述的「保留头尾」相符。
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
        // 保尾（`limit::tail_bytes` 已处理字符边界，与 `text::truncate_bytes` 同一口径）。
        // 尾巴被切时头部的行数统计不再成立，所以 `by_lines` 降级为字节路径——
        // 否则提示会同时声称「保留了头 N 行 + 尾 M 行」与实际只剩一段尾巴。
        //
        // 只给尾部 `PREVIEW_BYTES` 预览（不是 50KB）：全量已落盘，50KB 整段进上下文
        // 会把上下文预算一次吃掉大半（2026-12 复盘 P1-5）。
        text = format!(
            "... [输出超出 {}KB，超出部分已省略，仅留末尾 {}KB 预览] ...\n{}",
            MAX_BYTES / 1024,
            PREVIEW_BYTES / 1024,
            super::limit::tail_bytes(&text, PREVIEW_BYTES)
        );
        by_lines = false;
        head_kept = 0;
        tail_kept = text.lines().count();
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
///
/// 命令输出的落盘与工具结果落盘（`tools::spill`）是**两个目录**：前者是「这条命令的
/// 完整 stdout/stderr」，后者是「这次工具调用的完整结果」，生产者与语义都不同。
pub fn spill_dir() -> PathBuf {
    std::env::temp_dir().join("coder-shell-tool")
}

/// 全量输出落盘（临时目录），返回文件路径。
fn spill(content: &str) -> Option<String> {
    let dir = spill_dir();
    std::fs::create_dir_all(&dir).ok()?;
    // 毫秒时间戳 + 进程内单调序号：同一毫秒内并发截断（如并发 run）不会互相覆盖。
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("out-{ms}-{seq:04}.txt"));
    // **原子写**：这个文件会被写进工具结果、供模型按路径回看完整输出。裸写在中途被杀
    // （看门狗重启、取消）时留下半截文件，而它**看起来**是「这条命令的全部输出」——
    // 模型会据此判断「后面没有报错」。与 `edit_file` 结果文件同一纪律
    // （见 `.coder/memory/数据与回收.md` 的「凡写工作区文件都必须走 `write_atomic`」）。
    crate::platform::text::write_atomic(&path, content).ok()?;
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
    crate::platform::tempfiles::purge_matching_in(
        &spill_dir(),
        cutoff,
        crate::platform::tempfiles::is_spill_file,
    )
}

/// 把 stdout/stderr 合成最终文本。
///
/// 返回 `(文本, 落盘路径)`：第二项只在**命令输出被截断且全文落盘成功**时是 `Some`。
/// 它必须回传而不是丢弃：`ExecuteResponse::stored` 是「完整输出在哪」的机器可读
/// 来源，丢了它就只能让模型从人话提示里拿正则抠路径。
#[allow(clippy::too_many_arguments)]
fn compose(
    sh: &ShellInfo,
    so: &[u8],
    se: &[u8],
    exit: Option<i32>,
    timed_out: bool,
    timeout: u64,
    captured_overflow: bool,
    kill_tree_ok: Option<bool>,
) -> (String, Option<String>) {
    let out = decode(so, sh.is_powershell);
    let err = decode(se, sh.is_powershell);
    // stdout 与 stderr 分段返回，来源可辨（合并会丢失来源且顺序不保证）
    //
    // 两者都空时必须**明说「跑了但没输出」**（2026-11-24，对账 SWE-agent 的 ACI 原则）：
    // 一句 `(无输出)` 只陈述了「空」，而空与「命令没执行 / 失败且未捕获」在模型眼里
    // 同形——它会去重跑一次或换命令。
    //
    // **但这句结论必须按实际结局分档**（2026-12 审查 P2）：旧实现无条件写「已执行成功」，
    // 而紧随其后的尾部还可能追加「Exit code: 1」甚至「命令超时」——同一段文本里两句话
    // 自相矛盾。触发极常见：`git diff --quiet`（无差异即 exit 1 且零输出）、
    // `Select-String -Quiet`、`x && echo ok` 这类「退出码即答案」的命令全是这种形态。
    let raw = if out.trim().is_empty() && err.trim().is_empty() {
        if timed_out {
            "(命令超时且没有产生任何输出)".to_string()
        } else {
            match exit {
                Some(0) | None => "(命令已执行成功，没有产生任何输出)".to_string(),
                Some(c) => format!("(命令已执行但失败（退出码 {c}），没有产生任何输出)"),
            }
        }
    } else if out.trim().is_empty() {
        format!("--- stderr ---\n{err}")
    } else if err.trim().is_empty() {
        out.into_owned()
    } else {
        format!("--- stdout ---\n{out}\n--- stderr ---\n{err}")
    };
    // 剥 ANSI：本函数是 `run_command` 结果文本的唯一生产者，剥在这里下游不可能漏。
    // 理由与判据见 `text::strip_ansi_str`（实测证据：库内 229/3245 条 tool 结果含 CSI）。
    let raw = match crate::platform::text::strip_ansi_str(&raw) {
        std::borrow::Cow::Borrowed(_) => raw,
        std::borrow::Cow::Owned(clean) => clean,
    };

    let mut stored: Option<String> = None;
    let mut text = match truncate_head_tail(&raw) {
        Some(t) => {
            let full = spill(&raw);
            stored = full.clone();
            let mode = if t.by_lines {
                format!(
                    "共 {} 行 / {} 字节，保留头 {} 行 + 尾 {} 行（行数超 {} 触发）",
                    t.total_lines, t.total_bytes, t.head_kept, t.tail_kept, TRUNC_LINES
                )
            } else {
                // 字节兜底：**只能说保了尾巴**。旧提示在这里仍写「保留头 1000 + 尾 1000 行」，
                // 而实际交出去的只有尾部一段——一处提示说两件事，且其中一件是假的。
                format!(
                    "共 {} 行 / {} 字节，只保留最后 {}KB 预览（字节上限 {}KB 触发；全量已落盘）",
                    t.total_lines,
                    t.total_bytes,
                    PREVIEW_BYTES / 1024,
                    MAX_BYTES / 1024
                )
            };
            let mut s = t.text;
            s += &format!("\n⚠ 输出已截断（{mode}）");
            if let Some(p) = full {
                // 续读必须给出**可执行**的下一步：只给路径、不说怎么读，
                // 模型会重跑整条命令（常见于构建输出）而不是去读文件。
                s += &format!(
                    "；全量输出已保存: {p}（用 read_file 配 start_line/end_line 分段读，\
                     或 search_code 直接定位 error/failed 那几行）"
                );
            } else {
                s += "；全量输出落盘失败，只能看到这一段";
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
        let tree = match kill_tree_ok {
            Some(true) => "已终止整个进程树",
            Some(false) => "终止进程树的命令未成功，可能仍有残留进程",
            None => "已尝试终止整个进程树",
        };
        text += &format!(
            "\n\n[命令超时（{timeout}s），{tree}；进程未正常退出（无退出码）。\
             若这是常驻、不会自己退出的进程（dev server / watch / 服务），改用 background_run 起]"
        );
    } else if let Some(c) = exit {
        if c != 0 {
            text += &format!("\n\nExit code: {c}");
        }
    }
    (text, stored)
}
fn response(exit: Option<i32>, text: String, stored: Option<String>) -> ExecuteResponse {
    ExecuteResponse {
        ok: exit == Some(0),
        output: Some(text),
        error: None,
        exit_code: exit,
        duration_ms: None,
        encoding: None,
        bom: None,
        images: Vec::new(),
        stored,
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
        // 带 cwd 与 shell 程序名：启动失败最常见的原因是工作目录不存在或程序不在 PATH 上，
        // 而裸 IO 错误只会给一个错误码，模型无从判断该改命令还是改目录。
        Err(e) => {
            return ExecuteResponse::err(format!(
                "启动命令失败: {}（在 {} 下，shell={}）。若提示找不到程序，改用可执行文件全路径；若提示目录不存在，先确认工作目录。",
                e,
                cwd.display(),
                sh.program.display()
            ))
        }
    };
    let pid = child.id();
    // Windows：Job Guard 的生命周期就是整条命令；future 被取消 drop 时关句柄 → 内核杀整棵树。
    #[cfg(windows)]
    let _job_guard = job::assign(&child);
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
    // Unix：取消（future 被 drop）时进程组不会自动清理，Drop 守卫兜底杀整棵树。
    #[cfg(not(windows))]
    let mut kill_guard = KillTreeOnDrop { pid, armed: true };
    let mut kill_tree_ok: Option<bool> = None;
    let (wait_res, timed_out) = {
        let wait = child.wait();
        match tokio::time::timeout(Duration::from_secs(a.timeout), wait).await {
            Ok(res) => (res, false),
            Err(_) => {
                // 超时：先杀进程树，再短暂等待回收（管道将因此 EOF）
                if let Some(p) = pid {
                    let ok = kill_tree(p);
                    kill_tree_ok = Some(ok);
                    #[cfg(not(windows))]
                    {
                        kill_guard.armed = false;
                    }
                    if !ok {
                        tracing::warn!(pid = p, "超时后终止进程树失败，可能仍有残留进程");
                    }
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
    // 进程已结束/已超时：守卫解除，不再对可能被复用的 PID 补杀。
    #[cfg(not(windows))]
    {
        kill_guard.armed = false;
    }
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
    let (text, stored) = compose(
        sh,
        &so_bytes,
        &se_bytes,
        exit,
        timed_out,
        a.timeout,
        captured_overflow,
        kill_tree_ok,
    );
    let mut resp = response(exit, text, stored);
    resp.duration_ms = Some(started.elapsed().as_millis() as u64);
    resp
}

#[cfg(test)]
mod ansi_e2e_tests;
#[cfg(test)]
mod tests;

/// Windows：把后台任务的整棵进程树挂进一个「关句柄即全杀」的 Job。
///
/// 为什么不在 `exec/mod.rs` 里直接写：这块逻辑有自己的不变量（限制先于 assign、
/// 守卫必须活到任务终态、失败只降级不阻塞），塞进 1000 行的执行核心里就没人能一眼看懂。
#[cfg(windows)]
pub mod job;
