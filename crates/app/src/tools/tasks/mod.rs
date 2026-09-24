//! 后台任务管理：
//! run_background 启动 → wait_task 自动等待 / get_task_output 读输出 / kill_task 终止。
//! 任务保存在内存中（主进程存活期内有效）。
//!
//! 7x24 运行约束：注册表必须**有界**。任务进入终态后其记录与输出缓冲仅剩「回看」价值，
//! 超过保留窗口即从注册表驱逐（见 `retain_recent`），否则 `tasks` 随任务总数单调增长、
//! 进程不重启则必然 OOM。看门狗亦须可取消，避免任务早已结束时仍空睡满整个超时窗口。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use common::ExecuteResponse;

use super::exec::{self, ASYNC_DEFAULT_TIMEOUT, ASYNC_HARD_LIMIT};
use super::shell::ShellInfo;
use super::ToolContext;

/// 取锁并**容忍中毒**：即便此前有线程持锁 panic，也继续使用内部数据而非再次 panic。
///
/// 任务注册表与任务状态都是纯内存、无「被 panic 破坏到不可用」不变式的数据（最坏是某个
/// 字段停在旧值），恢复使用远优于让一次 panic 永久毒化锁、导致此后所有 wait/kill/list
/// 全部 panic（整个后台任务功能报废、只能重启进程）。
fn lock_ok<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

const OUT_TEXT_CAP: usize = 1_000_000;
const OUT_TAIL_KEEP: usize = 512_000;

/// 终态任务的**保留窗口**：任务结束后仍可回看输出的时长。超过即从注册表驱逐。
/// 取 1 小时——远大于单轮任务中「启动后台任务→回头读输出」的间隔，
/// 又不至于让记录长期驻留（7x24 下这是内存有界的唯一保证）。
const TERMINAL_KEEP_MS: i64 = 60 * 60 * 1000;
/// 注册表**硬上限**：即便保留窗口内，终态任务数也不超过此值（超出按结束时间淘汰最旧）。
/// 兜底防止「一小时高密度调用 run_background」把内存顶穿：按单任务缓冲上限约 2MB 计，
/// 400 条封顶 ⇒ 最坏约 800MB，实际多数任务输出很小。
const MAX_TASKS: usize = 400;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn fmt_dur(ms: i64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    if ms < 60_000 {
        return format!("{:.1}s", ms as f64 / 1000.0);
    }
    format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1000)
}

/// 有界输出缓冲：超限保留尾部，记录总量供提示。
#[derive(Default)]
pub struct OutBuf {
    pub text: String,
    pub total_bytes: u64,
    pub trimmed: bool,
}

impl OutBuf {
    pub fn append(&mut self, s: &str) {
        self.total_bytes += s.len() as u64;
        self.text.push_str(s);
        if self.text.len() > OUT_TEXT_CAP {
            let mut cut = self.text.len() - OUT_TAIL_KEEP;
            while cut < self.text.len() && !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.drain(..cut);
            self.trimmed = true;
        }
    }

    /// 按 head/tail 取最多 max 行，返回 (文本, 是否截断, 是否丢失了请求方向的内容)。
    ///
    /// 第三个返回值用于区分「行数超 max 的常规截断」与「缓冲区已因超上限被裁剪，
    /// 请求方向的头部内容**已不可恢复**」：`trimmed=true` 时头部已被 `drain` 丢弃，
    /// 此时 `head` 只能返回现存的起始部分（其实是中段），必须显式告知调用方，
    /// 否则会把中段内容冒充「开头」误导模型。
    pub fn lines_view(&self, mode: &str, max: usize) -> (String, bool, bool) {
        let lines: Vec<&str> = self.text.lines().collect();
        let total = lines.len();
        let truncated = total > max || self.trimmed;
        // 头部已被裁剪不可恢复：仅当请求 head 且发生过 trim 时为真
        let head_lost = mode == "head" && self.trimmed;
        let slice: Vec<&str> = if mode == "head" {
            lines.into_iter().take(max).collect()
        } else if total > max {
            lines[total - max..].to_vec()
        } else {
            lines
        };
        (slice.join("\n"), truncated, head_lost)
    }
}

pub struct TaskInner {
    pub status: String, // running / completed / failed / killed / timed_out
    pub exit_code: Option<i32>,
    pub pid: Option<u32>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub stdout: OutBuf,
    pub stderr: OutBuf,
}

impl TaskInner {
    pub fn is_active(&self) -> bool {
        self.status == "running"
    }
    pub fn duration(&self) -> Option<i64> {
        match (self.started_at, self.ended_at) {
            (Some(s), Some(e)) => Some(e - s),
            (Some(s), None) => Some(now_ms() - s),
            _ => None,
        }
    }
}

pub struct Task {
    pub id: String,
    pub command: String,
    pub timeout: u64,
    pub created_at: i64,
    pub inner: Mutex<TaskInner>,
    /// 任务结束（正常退出 / 被杀 / 超时）时置 `true`。看门狗 `select!` 等待它，
    /// 任务结束即退出，不必空睡满整个 `timeout`。
    ///
    /// **只能通过 `send_replace` 写值，不得用 `send`**：`send` 在无接收者时返回 `Err`
    /// 且不改值，而看门狗是延迟 spawn 的（存在「任务先结束、看门狗后订阅」的窗口），
    /// 用 `send` 会让那个窗口里的置位变成静默 no-op，看门狗随后读到旧值 `false`
    /// 并空睡满整个 `timeout`。`send_replace` 无条件写值，值会被记住。
    pub done: tokio::sync::watch::Sender<bool>,
}

#[derive(Clone)]
pub struct TaskManager {
    tasks: Arc<Mutex<HashMap<String, Arc<Task>>>>,
    seq: Arc<AtomicU64>,
}

impl TaskManager {
    pub fn new() -> Self {
        Self {
            tasks: Arc::default(),
            seq: Arc::default(),
        }
    }

    pub fn get(&self, id: &str) -> Option<Arc<Task>> {
        lock_ok(&self.tasks).get(id).cloned()
    }

    /// 任务快照（只读，供 HTTP 面板展示）：按创建时间倒序，可选按状态过滤。
    ///
    /// **只读快照而非 `Arc<Task>`**：`Task` 内涵 `Mutex<TaskInner>` 与输出缓冲，
    /// 直接把引用交出去会让 HTTP 层自行持锁与序列化，容易与工具路径相互阻塞；
    /// 这里在持锁期间把需要的字段一次拷出（含输出尾预览），锁不跨函数边界。
    ///
    /// `limit` 夹到 1..=500，防一次拉出全表（注册表本身有 `MAX_TASKS` 上限，
    /// 此处是 HTTP 层的独立护栏）。
    pub fn list_snapshots(&self, status: Option<&str>, limit: usize) -> Vec<serde_json::Value> {
        let tasks = lock_ok(&self.tasks);
        let mut items: Vec<serde_json::Value> = tasks
            .values()
            .filter_map(|t| {
                let inner = lock_ok(&t.inner);
                if let Some(want) = status {
                    if inner.status != want {
                        return None;
                    }
                }
                let (tail, truncated, _) = inner.stdout.lines_view("tail", 20);
                Some(serde_json::json!({
                    "id": t.id,
                    "command": t.command,
                    "status": inner.status,
                    "exit_code": inner.exit_code,
                    "pid": inner.pid,
                    "timeout": t.timeout,
                    "created_at": t.created_at,
                    "started_at": inner.started_at,
                    "ended_at": inner.ended_at,
                    "duration_ms": inner.duration(),
                    "active": inner.is_active(),
                    "stdout_bytes": inner.stdout.total_bytes,
                    "stderr_bytes": inner.stderr.total_bytes,
                    "stdout_tail": tail,
                    "output_truncated": truncated,
                }))
            })
            .collect();
        // 按创建时间倒序（最新在前）；id 即时间序前缀，同毫秒时用 id 稳定次序。
        items.sort_by(|a, b| {
            let ka = (
                a["created_at"].as_i64().unwrap_or(0),
                a["id"].as_str().unwrap_or(""),
            );
            let kb = (
                b["created_at"].as_i64().unwrap_or(0),
                b["id"].as_str().unwrap_or(""),
            );
            kb.cmp(&ka)
        });
        items.truncate(limit.clamp(1, 500));
        items
    }

    /// 终止运行中的任务（整个进程树），供 HTTP 管理端点调用。
    ///
    /// 与工具 `kill_task` 同语义但**不依赖 `ToolContext`**：HTTP 层没有 run 上下文。
    /// 返回 `(是否存在, 终止后的状态描述)`：不存在则第一项为 false（HTTP 层据此回 404）。
    /// 已是终态的任务不重复杀，如实回报其状态（幂等）。
    pub fn kill(&self, id: &str) -> (bool, String) {
        let Some(task) = self.get(id) else {
            return (false, String::new());
        };
        let mut inner = lock_ok(&task.inner);
        if !inner.is_active() {
            return (true, format!("已是 {} 状态，无需终止", inner.status));
        }
        if let Some(pid) = inner.pid {
            exec::kill_tree(pid);
        }
        inner.status = "killed".into();
        inner.ended_at = Some(now_ms());
        drop(inner);
        // 让看门狗退出，不必等到超时才醒。
        // **必须用 `send_replace` 而非 `send`**：`send` 在 `receiver_count()==0` 时直接返回 `Err`
        // 且**不改值**，而看门狗是延迟 spawn 的（任务可能先结束、后订阅），此窗口内 `send`
        // 是静默 no-op——看门狗随后 `subscribe()` 拿到的是旧值 `false`，于是空睡满整个 timeout。
        // `send_replace` 无条件写值，订阅者后来者也能看到正确状态。
        task.done.send_replace(true);
        (true, "已终止（整个进程树已杀）".into())
    }

    /// 注册表规模自省：`(总数, 运行中数)`。健康端点据此暴露内存有界性指标。
    pub fn stats(&self) -> (usize, usize) {
        let tasks = lock_ok(&self.tasks);
        let active = tasks
            .values()
            .filter(|t| lock_ok(&t.inner).is_active())
            .count();
        (tasks.len(), active)
    }

    /// 当前内存中全部任务的 ID + 状态清单（供错误提示核对；按 ID 即时间序，最多列 20 条）
    pub fn summary(&self) -> String {
        let tasks = lock_ok(&self.tasks);
        if tasks.is_empty() {
            return "（无）".into();
        }
        let mut items: Vec<String> = tasks
            .values()
            .map(|t| format!("{}（{}）", t.id, lock_ok(&t.inner).status))
            .collect();
        items.sort();
        if items.len() > 20 {
            items = items.split_off(items.len() - 20);
            items.insert(0, "…（仅列最近 20 条）".into());
        }
        items.join(", ")
    }

    /// 驱逐已无用处的任务记录，使注册表保持有界。**只驱逐终态任务**，运行中的绝不触碰。
    ///
    /// 两条独立规则（任一命中即删）：
    /// 1. 保留窗口：`ended_at` 早于 `now - TERMINAL_KEEP_MS` 的终态任务；
    /// 2. 总量兜底：终态任务总数超过 `MAX_TASKS` 时，按 `ended_at` 升序淘汰最旧的，
    ///    直到回到上限内。
    ///
    /// 在 `create` 开头调用（而非后台定时器）：注册表只在创建时增长，
    /// 「增长前先修剪」天然把驻留量钉在上限附近，无需额外常驻任务。
    fn retain_recent(&self) {
        let cutoff = now_ms() - TERMINAL_KEEP_MS;
        let mut tasks = lock_ok(&self.tasks);

        // 规则 1：超期终态任务
        tasks.retain(|_, t| {
            let inner = lock_ok(&t.inner);
            inner.is_active() || inner.ended_at.is_none_or(|ended| ended >= cutoff)
        });

        // 规则 2：终态任务总量封顶（按结束时间淘汰最旧）
        if tasks.len() > MAX_TASKS {
            let mut terminal: Vec<(String, i64)> = tasks
                .iter()
                .filter_map(|(id, t)| {
                    let inner = lock_ok(&t.inner);
                    if inner.is_active() {
                        return None;
                    }
                    Some((id.clone(), inner.ended_at.unwrap_or(i64::MIN)))
                })
                .collect();
            let overflow = tasks.len() - MAX_TASKS;
            if !terminal.is_empty() && overflow > 0 {
                terminal.sort_by_key(|(_, ended)| *ended);
                for (id, _) in terminal.into_iter().take(overflow) {
                    tasks.remove(&id);
                }
            }
        }
    }

    fn create(&self, command: &str, timeout: u64) -> Arc<Task> {
        self.retain_recent();
        let id = format!(
            "t{}-{:04}",
            now_ms(),
            self.seq.fetch_add(1, Ordering::Relaxed) % 10000
        );
        let task = Arc::new(Task {
            id,
            command: command.to_string(),
            timeout,
            created_at: now_ms(),
            inner: Mutex::new(TaskInner {
                status: "running".into(),
                exit_code: None,
                pid: None,
                started_at: None,
                ended_at: None,
                stdout: OutBuf::default(),
                stderr: OutBuf::default(),
            }),
            done: tokio::sync::watch::channel(false).0,
        });
        lock_ok(&self.tasks).insert(task.id.clone(), task.clone());
        task
    }

    async fn launch(
        &self,
        task: Arc<Task>,
        sh: &ShellInfo,
        cwd: PathBuf,
        env: Option<serde_json::Map<String, serde_json::Value>>,
        input: Option<String>,
    ) -> Result<(), String> {
        let mut cmd = exec::build_process(sh, &task.command, &cwd, env.as_ref(), input.is_some());

        let mut child = cmd.spawn().map_err(|e| format!("启动后台任务失败: {e}"))?;
        {
            let mut inner = lock_ok(&task.inner);
            inner.pid = child.id();
            inner.started_at = Some(now_ms());
        }

        if let Some(input) = input {
            if let Some(mut si) = child.stdin.take() {
                // 后台任务启动不能等待 stdin 完整写入；否则不读 stdin 的进程
                // 会阻塞 run_background，且 watchdog 尚未建立。
                tokio::spawn(async move {
                    use tokio::io::AsyncWriteExt;
                    let _ = tokio::time::timeout(Duration::from_secs(30), async {
                        let _ = si.write_all(input.as_bytes()).await;
                        let _ = si.shutdown().await;
                    })
                    .await;
                });
            }
        }

        // 输出采集：stdout / stderr 各自独立 reader，用流式解码器逐块解码（跨块保持多字节字符完整，
        // 避免 8192 字节块边界切断 UTF-8 产生 U+FFFD）写入有界缓冲
        if let Some(pipe) = child.stdout.take() {
            spawn_pipe_collector(pipe, task.clone(), sh.is_powershell, PipeKind::Stdout);
        }
        if let Some(pipe) = child.stderr.take() {
            spawn_pipe_collector(pipe, task.clone(), sh.is_powershell, PipeKind::Stderr);
        }

        // 结束回收
        let task_w = task.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            let code = status.ok().and_then(|s| s.code());
            let mut inner = lock_ok(&task_w.inner);
            if inner.status != "running" {
                return; // watchdog 已标记 timed_out / kill_task 已标记 killed
            }
            inner.exit_code = code;
            inner.ended_at = Some(now_ms());
            inner.status = if code == Some(0) {
                "completed"
            } else {
                "failed"
            }
            .into();
            drop(inner);
            task_w.done.send_replace(true); // 通知看门狗立即退出，不必空睡满 timeout
        });

        // 看门狗：超时终止整个进程树。任务正常结束/被 kill 时被 `done` 提前唤醒，
        // 因此不会在任务早已结束后仍占用一个长定时器。
        //
        // 注意顺序：先查一次状态再 `notified()`。`Notify` 只唤醒「已在等待」的一方，
        // 若任务在 spawn 看门狗与首次 await 之间就结束了，通知会被错过；先查状态即覆盖该窗口。
        let task_t = task.clone();
        tokio::spawn(async move {
            let mut done_rx = task_t.done.subscribe();
            // 已结束（值已置 true）则无需看门狗
            if *done_rx.borrow() {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(task_t.timeout)) => {}
                _ = done_rx.changed() => return,
            }
            let mut inner = lock_ok(&task_t.inner);
            if inner.status == "running" {
                if let Some(pid) = inner.pid {
                    exec::kill_tree(pid);
                }
                inner.status = "timed_out".into();
                inner.ended_at = Some(now_ms());
            }
        });

        Ok(())
    }
}

/// 输出管道归属：stdout / stderr，决定解码后写入哪个缓冲。
#[derive(Clone, Copy)]
enum PipeKind {
    Stdout,
    Stderr,
}

/// 为一个输出管道启动采集任务：流式解码（跨块保持多字节字符完整，避免 8192 字节
/// 块边界切断 UTF-8 产生 U+FFFD）后追加进任务的有界缓冲。
///
/// stdout / stderr 共用同一实现，避免两份几乎相同的 reader 循环各自漂移。
fn spawn_pipe_collector<R>(mut pipe: R, task: Arc<Task>, is_powershell: bool, kind: PipeKind)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut buf = [0u8; 8192];
        let mut dec = exec::PipeDecoder::new(is_powershell);
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = dec.push(&buf[..n]);
                    if !text.is_empty() {
                        append_to(task.as_ref(), kind, &text);
                    }
                }
            }
        }
        let text = dec.finish();
        if !text.is_empty() {
            append_to(task.as_ref(), kind, &text);
        }
    });
}

/// 把解码文本追加到任务对应的输出缓冲。
fn append_to(task: &Task, kind: PipeKind, text: &str) {
    let mut inner = lock_ok(&task.inner);
    match kind {
        PipeKind::Stdout => inner.stdout.append(text),
        PipeKind::Stderr => inner.stderr.append(text),
    }
}

fn fmt_task(t: &Task, preview_lines: usize) -> String {
    let inner = lock_ok(&t.inner);
    let dur = inner
        .duration()
        .map(fmt_dur)
        .unwrap_or_else(|| "N/A".into());
    let mut s = format!(
        "任务:     {}\n命令:     {}\n状态:     {}\n退出码:   {}\n耗时:     {}",
        t.id,
        t.command,
        inner.status,
        inner
            .exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "N/A".into()),
        dur
    );
    let (out, _, _) = inner.stdout.lines_view("tail", preview_lines);
    if !out.trim().is_empty() {
        s += &format!("\n最近输出（尾 {preview_lines} 行）:\n{out}");
    }
    let (err, _, _) = inner.stderr.lines_view("tail", preview_lines);
    if !err.trim().is_empty() {
        s += &format!("\n最近错误:\n{err}");
    }
    s
}

// `ExecuteResponse` 作 Err 变体偏大（~152B），但它是工具层的统一返回类型，
// 换成 Box 会让所有工具调用点都多一次解引用；该函数在参数校验路径上，不在热路径。
#[allow(clippy::result_large_err)]
fn get_task(tm: &TaskManager, args: &serde_json::Value) -> Result<Arc<Task>, ExecuteResponse> {
    let Some(id) = args.get("task_id").and_then(|v| v.as_str()) else {
        return Err(ExecuteResponse::err("缺少 task_id 参数"));
    };
    tm.get(id).ok_or_else(|| {
        // 区分两种情形：任务仅存于内存，主进程重启后历史任务全部丢失；
        // 否则即 ID 无效。附上当前内存中的任务清单便于核对。
        let known = tm.summary();
        ExecuteResponse::err(format!(
            "任务 {id} 不存在。可能原因：① ID 无效（核对 run_background 返回的 task_id）；\
             ② 服务已重启，历史任务丢失（任务仅保存在内存中，需重新 run_background）。\n\
             当前内存中的任务: {known}"
        ))
    })
}

/// run_background：启动后台任务，立即返回 task_id。
pub async fn run_background(
    tm: &TaskManager,
    sh: &ShellInfo,
    cwd: PathBuf,
    args: &serde_json::Value,
) -> ExecuteResponse {
    let a = match exec::parse_command_args(args, ASYNC_DEFAULT_TIMEOUT, ASYNC_HARD_LIMIT) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };

    if !cwd.is_dir() {
        return ExecuteResponse::err(format!("工作目录不存在: {}", cwd.display()));
    }

    let task = tm.create(&a.command, a.timeout);
    if let Err(e) = tm.launch(task.clone(), sh, cwd, a.env, a.input).await {
        let mut inner = lock_ok(&task.inner);
        inner.status = "failed".into();
        inner.ended_at = Some(now_ms());
        drop(inner);
        task.done.send_replace(true); // 启动失败也要放掉看门狗
        return ExecuteResponse::err(e);
    }
    ExecuteResponse::ok(format!(
        "后台任务已启动。\n任务 ID: {}\n命令: {}\n超时: {}s\n\n\
         用 wait_task(task_id=\"{}\") 自动等待完成，或 get_task_output / kill_task 管理。",
        task.id, task.command, a.timeout, task.id
    ))
}

/// 等待期间的取消提示：明确告知「任务未结束、等待已中止、可用 get_task_output 查看进度」。
/// 文案必须能自证语义——模型据此继续下一轮而不是误以为后台任务失败。
fn cancelled_notice(task: &Task) -> String {
    let mut text = fmt_task(task, 20);
    text.push_str(
        "\n\n等待已中止：本次任务被用户取消，已停止等待该后台任务。\
         后台任务本身仍在运行（未被终止）；如需查看进度可用 get_task_output，\
         如需终止它可用 kill_task。",
    );
    text
}

///
/// 取消感知是必须的（而不是可选优化）：本函数的等待上限是 `ASYNC_HARD_LIMIT`（24 小时），
/// 而 agent 循环只在**每条工具调用之前**检查取消信号。若这里不感知取消，用户点「停止」后
/// agent 会一直挂在工具 `.await` 上——信号已发出但无人在等，直到工具自然返回才生效，
/// 表现为「停止按钮无效」。取消时返回一条明确说明，而不是静默丢弃。
pub async fn wait_task(
    tm: &TaskManager,
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    if !lock_ok(&task.inner).is_active() {
        return ExecuteResponse::ok(fmt_task(&task, 20));
    }
    // 进入等待前先查一次：取消可能发生在上一轮工具之后、本轮进入之前。
    if ctx.is_cancelled() {
        return ExecuteResponse::ok(cancelled_notice(&task));
    }
    // 本轮剩余可等待量：以**进程实际启动时刻**（`started_at`）为基准，与看门狗同一时钟。
    //
    // 为什么不能用 `created_at`：看门狗（`launch` 内 spawn）从**启动那一刻**起睡 `task.timeout` 秒。
    // `create()` 与进程真正 launch 之间还有可观的真实工作（spawn 进程、接管两条管道、
    // 起 stdin 写入任务），用创建时刻起算会把这段等待也算进已耗时，得到偏小的 `remaining`。
    //
    // 后果在「调用方不传 timeout_secs」时最严重——那时 `clamp_timeout` 的 default 就是
    // `remaining`：一旦 `saturating_sub` 打到 0、被 `.max(1)` 抬成 1 秒，`wait_task` 无论
    // 调用方期望等多久都只等 1 秒就返回「等待超时，任务仍在运行」，模型据此误判任务卡死
    // 或空转重试。（回归护栏：`wait_task_创建超期但刚启动时仍能等待到完成`，
    // 旧实现在该用例下实测报「等待超时（1s）」。）
    // `started_at` 为 None（尚未 launch）时退回创建时刻，语义与旧实现一致。
    let start_ref = lock_ok(&task.inner).started_at.unwrap_or(task.created_at);
    let elapsed = ((now_ms() - start_ref) / 1000).max(0) as u64;
    let remaining = task.timeout.saturating_sub(elapsed).max(1);
    let max_wait = exec::clamp_timeout(
        args.get("timeout_secs").and_then(|v| v.as_u64()),
        remaining,
        ASYNC_HARD_LIMIT,
    );
    let mut interval = Duration::from_secs(
        args.get("poll_interval_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(5)
            .clamp(1, 60),
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(max_wait);

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            let mut text = fmt_task(&task, 20);
            text += &format!("\n\n等待超时（{max_wait}s），任务仍在运行；可再次调用 wait_task 继续等待，或用 get_task_output 查看进度。");
            return ExecuteResponse::ok(text);
        }
        tokio::select! {
            _ = tokio::time::sleep(interval.min(remaining)) => {}
            // 取消：立即返回，把控制权交还 agent 循环（它会在下一处检查点优雅收尾）。
            // 后台任务本身**不**被杀：取消的是「本次 run 的等待」，不是用户的后台任务。
            _ = ctx.cancelled() => return ExecuteResponse::ok(cancelled_notice(&task)),
        }
        interval = interval.mul_f64(2.0).min(Duration::from_secs(60));
        if !lock_ok(&task.inner).is_active() {
            return ExecuteResponse::ok(fmt_task(&task, 20));
        }
        if tokio::time::Instant::now() >= deadline {
            let mut text = fmt_task(&task, 20);
            text += &format!(
                "\n\n等待超时（{max_wait}s），任务仍在运行；可再次调用 wait_task 继续等待，或用 get_task_output 查看进度。"
            );
            return ExecuteResponse::ok(text);
        }
    }
}

/// get_task_output：读取后台任务 stdout/stderr（head/tail + max_lines）。
pub async fn get_task_output(tm: &TaskManager, args: &serde_json::Value) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mode = args
        .get("read_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("tail");
    let max = args
        .get("max_lines")
        .and_then(|v| v.as_u64())
        .unwrap_or(200)
        .clamp(1, 2000) as usize;

    let inner = lock_ok(&task.inner);
    let mut text = format!("任务 {}（状态: {}）\n", task.id, inner.status);
    let (out, out_trunc, out_head_lost) = inner.stdout.lines_view(mode, max);
    if !out.trim().is_empty() {
        text += &format!("\n--- stdout（{mode}，最多 {max} 行）---\n{out}");
    }
    let (err, err_trunc, err_head_lost) = inner.stderr.lines_view(mode, max);
    if !err.trim().is_empty() {
        text += &format!("\n\n--- stderr（{mode}，最多 {max} 行）---\n{err}");
    }
    if out.trim().is_empty() && err.trim().is_empty() {
        text += "\n（暂无输出）";
    }
    let head_lost = out_head_lost || err_head_lost;
    if head_lost {
        // 缓冲区因超上限已裁剪，请求方向的头部内容不可恢复——返回的是现存起始段（实为中段），
        // 必须显式说明，否则模型会把中段当作「开头」。
        text += "\n\n[注意：输出超过缓冲上限，**开头部分已被丢弃且不可恢复**；\
                 以上 head 内容实为现存数据的起始段（中段）。如需更早内容，请让任务重跑并分段输出或写入文件。]";
    }
    if out_trunc || err_trunc {
        text += &format!(
            "\n\n[输出已截断（累计 {} 字节），可调整 read_mode/max_lines 查看更多]",
            inner.stdout.total_bytes.max(inner.stderr.total_bytes)
        );
    }
    ExecuteResponse::ok(text)
}

/// kill_task：终止运行中的后台任务（整个进程树）。
pub async fn kill_task(tm: &TaskManager, args: &serde_json::Value) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut inner = lock_ok(&task.inner);
    if !inner.is_active() {
        return ExecuteResponse::ok(format!(
            "任务 {} 已是 {} 状态，无需终止。",
            task.id, inner.status
        ));
    }
    if let Some(pid) = inner.pid {
        exec::kill_tree(pid);
    }
    inner.status = "killed".into();
    inner.ended_at = Some(now_ms());
    drop(inner);
    task.done.send_replace(true); // 让看门狗退出，不再等到超时才醒
    ExecuteResponse::ok(format!("任务 {} 已终止（整个进程树已杀）。", task.id))
}

#[cfg(test)]
mod tests;
