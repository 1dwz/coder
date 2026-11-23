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

/// `wait_task` **不传 `timeout_secs` 时的默认等待上限**。
///
/// 取 120s：一次工具轮停在工具里最多两分钟——超过这个尺度，模型看不到任何进展、用户
/// 只看到一行挂着的 `running`，而任务本身可能还要跑几十分钟（构建、`go test -race`、
/// 下载）。把一次等待切成多段的好处是每段之间都有一个**工具轮边界**：模型可以读输出、
/// 改做法、甚至决定杀掉它——这些在「一直等到结束」里一件也做不了。
///
/// 与 `poll_interval_secs` 的关系：退避从 5s 拥到 60s，120s 内恰好能将三档。
/// 再小会让短任务多走一轮往返，再大又会越过「人还能忍受的 UI 静默期」。
const DEFAULT_WAIT_SECS: u64 = 120;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// 任务的**累计输出字节数**（stdout + stderr，含已被缓冲裁剪掉的部分）。
///
/// `total_bytes` 记的是进程真实产出的字节，不受 `OUT_TEXT_CAP` 裁剪影响（见 `OutBuf::append`）
/// —— 因此它适合做「有没有在干活」的读数。反过来拿 `text.len()` 会在缓冲满后
/// 永远停在 `OUT_TAIL_KEEP` 上，一个正常满负荷输出的任务会被读成「没动静」。
fn output_bytes(task: &Task) -> u64 {
    let inner = lock_ok(&task.inner);
    inner.stdout.total_bytes + inner.stderr.total_bytes
}

/// 把这份终态的**交付归属**认领给 `who`（先认领者赢，幂等）。
///
/// 返回 `true` 表示本次认领成功。已在别人手里时返回 `false`，**不覆盖**原归属：
/// 覆盖会把「已经送出去过一次」这个事实抹掉，于是下一条路径会再送一次——
/// 这正是本字段要防的东西。
fn claim_delivery(task: &Task, who: Delivery) -> bool {
    let mut inner = lock_ok(&task.inner);
    match inner.delivery {
        Some(owner) => {
            tracing::debug!(
                task = %task.id,
                claimed_by = ?owner,
                wanted = ?who,
                "终态交付已归属其它出口，本次不再交付"
            );
            false
        }
        None => {
            inner.delivery = Some(who);
            true
        }
    }
}

/// 「非终态收尾」：把当前进展写成回执；但**若任务已在此刻终态**，改为交付终态。
///
/// # 为何每个出口都需重查（一个真实的丢结果竞态）
///
/// 取消 / 超时两个分支都会注册的 `WaiterGuard` 还活着的时候返回——而 `finish()` 在这段
/// 窗口里可能已经跑过一轮：它在锁内先置终态再看 `waiters`，看到 1 就**跳过了注入**（因它认为
/// 模型会从工具结果里看到）。若本次工具拿的是一句「等待超时，任务仍在运行」，那份终态
/// 就从两个出口同时消失了：注入被跳过、工具没交付它。而它已经在注册表里、再也等不到人来取。
///
/// 修法就是每个出口都重查一次终态：**谁最后离开，谁负责把结果带出去**。
fn settle(task: &Task, build_fallback: impl FnOnce() -> String) -> ExecuteResponse {
    if !lock_ok(&task.inner).is_active() {
        claim_delivery(task, Delivery::Tool);
        return ExecuteResponse::ok(fmt_task(task, 20));
    }
    ExecuteResponse::ok(build_fallback())
}

/// 「本次 `wait_task` 正在等这个任务」的 RAII 登记（Drop 时自动注销）。
///
/// # 为什么要它（而不是在几个 `return` 前各减一次）
///
/// `wait_task` 有多条出口：已终态直接返回、取消、等待完成、等待超时、panic。漏注销一次，
/// 这个任务的 `waiters` 就永远不为 0 —— `finish()` 于是**永远不注入**，而症状是
/// 「没人在等它的时候它也不吭声」，属于最难发现的一类缺陷（不报错、不报异常）。
/// Drop 是 Rust 唯一保证在**所有**出口（含 panic unwind）都跑到的地方。
struct WaiterGuard {
    task: Arc<Task>,
}

impl WaiterGuard {
    fn new(task: &Arc<Task>) -> Self {
        lock_ok(&task.inner).waiters += 1;
        Self { task: task.clone() }
    }
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        let mut inner = lock_ok(&self.task.inner);
        inner.waiters = inner.waiters.saturating_sub(1);
    }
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
    ///
    /// **ANSI 在这里剥**：本方法是后台任务输出的唯一读取出口（`fmt_task` /
    /// `get_task_output` / `list_snapshots` / `finish` 取尾后回注会话四条路径全经它）。
    /// 剥在读取侧而不在 `append`：`total_bytes` 记的是进程真实产出，写入侧改写会让读数失真。
    /// 理由与判据见 `text::strip_ansi_str`。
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
        let joined = slice.join("\n");
        // 绝大多数输出不含 ESC，`strip_ansi_str` 会零分配直接借回原串。
        let text = match crate::text::strip_ansi_str(&joined) {
            std::borrow::Cow::Borrowed(_) => joined,
            std::borrow::Cow::Owned(clean) => clean,
        };
        (text, truncated, head_lost)
    }
}

/// 终态结果的**交付归属**：同一份终态只能被交付一次，先认领者赢。
///
/// # 为什么必须有这一位（生产实测的重复交付）
///
/// 终态有两条出口：①工具结果（`wait_task` 的返回）；②会话注入
/// （`background_inject` 写一条 `[后台任务结束]` 的 user 消息）。
/// 旧实现两条**都无条件发**，判据只有「有没有活跃 run」。于是同一个事实在一轮里出现两份：
/// 生产库 `messages` 实测（会话 `e6a31b78…`，2026-10-28T22:25:11）——
/// `263570` 是 `wait_task` 的 tool 结果（整段任务输出），`263571` 是 `kind=background_task`
/// 的 user 消息（同一段任务输出），两条相差 0.2ms 落库。
/// 模型因此会为同一件事做两遍动作（下一轮日志：「收尾边界发现未注入的补入输入，已注入并继续本轮任务」）。
///
/// 交付归属只回答「这一份终态由谁送出去」，不回答「送得对不对」——后者由各自的路径负责。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// 已由**工具结果**交付（`wait_task` 返回了完整终态内容）。
    Tool,
    /// 已由**会话注入**交付（`[后台任务结束] <id>` 的 user 消息）。
    Inject,
}

pub struct TaskInner {
    pub status: String, // running / completed / failed / killed / timed_out
    pub exit_code: Option<i32>,
    pub pid: Option<u32>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub stdout: OutBuf,
    pub stderr: OutBuf,
    /// 终态已由谁交付（`None` = 尚未交付）。**判据唯一**，见 [`Delivery`] 的文档。
    ///
    /// 只在持 `task.inner` 锁时读改，「读 + 首写」因此天然是原子的，不需要 CAS。
    pub delivery: Option<Delivery>,
    /// **正在等这个任务**的 `wait_task` 调用数（RAII 登记，取消/超时/正常返回都会注销）。
    ///
    /// 为什么需要它：投不注入的判据不是「有没有活跃 run」，而是「模型会不会从工具结果里
    /// 看到这份终态」。有在飞的 `wait_task` 时答案是一定会——再注入一份就是同一件事说两遍。
    /// 生产实测的反例：`wait_task` 在飞时注入照样发生，同一份输出在库里占了两行
    /// （tool 结果 + `kind=background_task` 消息，相隔 0.2ms）。
    pub waiters: usize,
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
    /// **归属会话**：启动它的会话 id（`None` = 无会话上下文，如单元测试 / 无 run 的调用）。
    ///
    /// 为什么必须有：任务结束时要知道把结果送回哪个会话（见 `crate::background_inject`），
    /// 删会话时要知道哪些进程是它的（[`TaskManager::kill_by_session`]）。
    /// 没有任何归属的任务两项都做不了——只保留既有能力（工具层的 get/wait/kill）。
    pub session_id: Option<String>,
    /// 归属 run（仅追溯用：日志与任务面板；不参与路由决策——run 结束不影响会话仍在）。
    pub run_id: Option<String>,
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

/// 一条后台任务的**终态快照**：任务结束的那一刻把需要的信息一次拷出，
/// 供注入回调（[`crate::background_inject`]）使用。
///
/// 为什么快照而不是让回调拿 `Arc<Task>`：回调跑在任务结束路径上，若它回头去锁
/// `task.inner`，就与「拿 task 引用的其它路径」（get / wait / list）产生额外的锁竞争；
/// 而它需要的字段在终止那一刻就固定了，拷出来更简单也更难写错。
#[derive(Clone)]
pub struct TaskFinish {
    pub id: String,
    pub command: String,
    /// 终态：completed / failed / timed_out / killed
    pub status: &'static str,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<i64>,
    pub timeout: u64,
    /// 输出尾部（`lines_view("tail", N)` 的口径，已截断）。
    pub stdout_tail: String,
    pub stderr_tail: String,
    /// 输出是否存在被丢弃的内容（尾部取用时的 `truncated`）。
    pub output_truncated: bool,
    /// 归属（见 [`Task::session_id`]）。
    pub session_id: Option<String>,
    pub run_id: Option<String>,
}

/// 终态回调：任务进入终态时调用一次（**每个任务最多一次**，由 [`TaskManager::finish`] 保证）。
///
/// 为什么用回调而不是让 `TaskManager` 直接依赖 `AppState`：那会构成循环
/// （`TaskManager` ⊂ `BuiltinTools` ⊂ `AppState`）。回调在 `bootstrap` 里登记，
/// 把依赖方向倒过来（依赖倒置）。
///
/// **唯一的外部入口**：`BuiltinTools::set_finish_hook` 直接收 `Arc<FinishHook>`，
/// 因此本别名必须是 `pub`（不能再套一层 `Arc` 别名——两个名字表达同一件事只会让人猜哪个是真的）。
pub type FinishHook = dyn Fn(TaskFinish) + Send + Sync;

/// 注入文案里输出尾部的行数（与 `get_task_output` 默认值同量级）。
const FINISH_TAIL_LINES: usize = 40;

#[derive(Clone)]
pub struct TaskManager {
    tasks: Arc<Mutex<HashMap<String, Arc<Task>>>>,
    seq: Arc<AtomicU64>,
    /// 终态回调（**登记制**，见 [`TaskManager::set_finish_hook`]）。
    ///
    /// 未登记（单测 / 尚未接入的调用点）时终态只落库内、不注入——这是**刻意的**：
    /// 单元测试不应因未接服务而 panic，而「没有会话归属」本身就没有注入目标。
    hook: Arc<std::sync::OnceLock<Arc<FinishHook>>>,
}

impl TaskManager {
    pub fn new() -> Self {
        Self {
            tasks: Arc::default(),
            seq: Arc::default(),
            hook: Arc::new(std::sync::OnceLock::new()),
        }
    }

    /// 登记终态回调（**幂等**：重复登记以第一次为准）。
    ///
    /// 由 `main.rs::bootstrap` 在 `AppState` 建好后调用一次。重复登记不报错也不替换：
    /// 它意味着装配层写了两条相反的路径，静默替换会把这种错误藏起来
    /// （留有 `warn` 日志可查）。
    pub fn set_finish_hook(&self, hook: Arc<FinishHook>) {
        if self.hook.set(hook).is_err() {
            tracing::warn!("后台任务终态回调重复登记，已忽略后一次");
        }
    }

    /// 任务进入**终态**的唯一收敛点：置状态 → 取尾部输出快照 → 放行看门狗 → 触发注入。
    ///
    /// 为何必须收敛到一处：空完成（`child.wait()`）、超时看门狗、`kill()` 三个地方
    /// 原本各自写终态。新增「终态时注入」后，三处各写一遍必然漂移——
    /// 症状是「某种终态不注入」（不报错，最难发现的一类）。
    ///
    /// **幂等**：已是终态时直接返回 `None`（不重复触发注入、不覆盖 `duration_ms`）。
    /// 返回 `Some(快照)` 表示本次调用真的完成了终极化。
    pub fn finish(
        &self,
        task: &Task,
        status: &'static str,
        exit_code: Option<i32>,
    ) -> Option<TaskFinish> {
        // 「要不要注入」必须在**设终态的同一个临界区**里判定，不能放到锁外。
        //
        // 为何：两个出口的胜负完全由「谁先看见那份未交付的终态」决定（见 [`Delivery`]）：
        //   · 有 `wait_task` 在飞 → 模型会从工具结果里看到它，注入就是同一件事说两遍；
        //   · 没有 → 无人消费，必须注入。
        // 若先释锁再读 `waiters`，`wait_task` 就可能在这段窗口里注册或注销，
        // 两个出口于是各判一次各自的旧快照——重复或丢结果两种错都发生得了。
        let (snapshot, should_inject) = {
            let mut inner = lock_ok(&task.inner);
            if !inner.is_active() {
                return None; // 已终态：幂等返回，不重复触发
            }
            inner.status = status.into();
            inner.exit_code = exit_code;
            inner.ended_at = Some(now_ms());
            let (stdout_tail, out_trunc, _) = inner.stdout.lines_view("tail", FINISH_TAIL_LINES);
            let (stderr_tail, err_trunc, _) = inner.stderr.lines_view("tail", FINISH_TAIL_LINES);
            let snapshot = TaskFinish {
                id: task.id.clone(),
                command: task.command.clone(),
                status,
                exit_code,
                duration_ms: inner.duration(),
                timeout: task.timeout,
                stdout_tail,
                stderr_tail,
                output_truncated: out_trunc || err_trunc,
                session_id: task.session_id.clone(),
                run_id: task.run_id.clone(),
            };
            // 有人在拉 或 已被拉走 → 不注入。否则认领为注入。
            let should_inject = if inner.waiters > 0 {
                tracing::debug!(
                    task = %task.id,
                    waiters = inner.waiters,
                    "任务终态时仍有 wait_task 在等，结果由工具返回交付，不再注入会话"
                );
                false
            } else if inner.delivery.is_some() {
                false
            } else {
                inner.delivery = Some(Delivery::Inject);
                true
            };
            (snapshot, should_inject)
        };
        // 释放锁后再放行看门狗与回调：回调会读库 / 写库（还可能启动新 run），
        // 持锁调用会把任务锁变成全局串行点。
        task.done.send_replace(true);
        if !should_inject {
            return Some(snapshot);
        }
        if let Some(hook) = self.hook.get() {
            hook(snapshot.clone());
        } else if snapshot.session_id.is_some() {
            // 有归属却没人接：说明装配漏了登记（不是「无会话」这种正常情形）。
            // 只记日志不报错——任务本身已正常结束，不该因运维层漏配而失败。
            tracing::warn!(
                task = %snapshot.id,
                "后台任务已结束，但终态回调未登记，结果不会回注会话"
            );
        }
        Some(snapshot)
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
                // stdout 与 stderr 各取一份尾巴。
                //
                // 只给 stdout 是本仓实测过的形态：最常见的一类失败恰恰是「stdout 为空、
                // 错误全在 stderr」（`cargo build 2>&1 >/dev/null`、git 报错、
                // PowerShell Write-Error）。面板只拿得到 stdout_tail 时，那一行就只剩
                // 「失败」加零内容，而同一个任务的 `get_task_output` 明明两条流都能给。
                let (tail, truncated, _) = inner.stdout.lines_view("tail", 20);
                let (err_tail, err_truncated, _) = inner.stderr.lines_view("tail", 20);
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
                    "stderr_tail": err_tail,
                    // 任一被截断都要说出来：否则面板上「尾巴只有 20 行」看起来像全量。
                    "output_truncated": truncated || err_truncated,
                    // 归属：运维据此核对「这个任务属于哪个会话」；
                    // 无归属（单测/无 run 上下文）时为 null。
                    "session_id": t.session_id,
                    "run_id": t.run_id,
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
    ///
    /// 终态写入走唯一收敛点 [`TaskManager::finish`]：置状态、放行看门狗、触发注入回调。
    /// 杀进程树在 `finish` 之前：先杀再改状态，避免「状态已 killed 但进程还在跑」的窗口。
    pub fn kill(&self, id: &str) -> (bool, String) {
        let Some(task) = self.get(id) else {
            return (false, String::new());
        };
        // 幂等闸：已终态 → 如实回报，不重复杀、不重复触发注入。
        if !lock_ok(&task.inner).is_active() {
            return (
                true,
                format!("已是 {} 状态，无需终止", lock_ok(&task.inner).status),
            );
        }
        if let Some(pid) = lock_ok(&task.inner).pid {
            exec::kill_tree(pid);
        }
        // 走唯一收敛点：置 killed + 放行看门狗 + 触发注入。
        // 并发窗口（另一线程刚好把它标成 completed）下 `finish` 返回 None，
        // 此时如实回报当前状态而不是「已终止」。
        let msg = match self.finish(&task, "killed", None) {
            Some(_) => "已终止（整个进程树已杀）".to_string(),
            None => format!("已是 {} 状态，无需终止", lock_ok(&task.inner).status),
        };
        (true, msg)
    }

    /// 终止**属于某会话**的全部运行中后台任务（整个进程树）。
    ///
    /// 用于删除会话时的级联清理（`routes::delete_session`）。返回实际终止的任务数。
    ///
    /// 判据是 `Task.session_id` 精确匹配：其它会话的任务不受影响（不误杀）。
    /// 已终态的任务不重复杀（`finish` 幂等）。
    ///
    /// 为什么不在这里过滤「会话是否存在」：调用方（删会话）已经确认了会话存在，
    /// 这里只做「按会话杀」这一件事，判据唯一。
    pub fn kill_by_session(&self, session_id: &str) -> usize {
        // 先收集匹配的 id（持锁期间不做杀进程这种慢操作），再逐个复用 `kill`。
        let ids: Vec<String> = {
            let tasks = lock_ok(&self.tasks);
            tasks
                .values()
                .filter(|t| t.session_id.as_deref() == Some(session_id))
                .filter(|t| lock_ok(&t.inner).is_active())
                .map(|t| t.id.clone())
                .collect()
        };
        let mut n = 0;
        for id in &ids {
            let (found, msg) = self.kill(id);
            if found && !msg.contains("无需终止") {
                n += 1;
            }
        }
        n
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

    fn create(
        &self,
        command: &str,
        timeout: u64,
        session_id: Option<String>,
        run_id: Option<String>,
    ) -> Arc<Task> {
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
            session_id,
            run_id,
            inner: Mutex::new(TaskInner {
                status: "running".into(),
                exit_code: None,
                pid: None,
                started_at: None,
                ended_at: None,
                stdout: OutBuf::default(),
                stderr: OutBuf::default(),
                delivery: None,
                waiters: 0,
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
        let tm_w = self.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            let code = status.ok().and_then(|s| s.code());
            // 终态收敛点（唯一）：置状态 + 取快照 + 放行看门狗 + 触发注入。
            // `finish` 自身幂等——看门狗已标 timed_out / `kill()` 已标 killed 时直接返回 None，
            // 不会把它们的终态覆盖成 completed。
            let finish_status = if code == Some(0) {
                "completed"
            } else {
                "failed"
            };
            tm_w.finish(&task_w, finish_status, code);
        });

        // 看门狗：超时终止整个进程树。任务正常结束/被 kill 时被 `done` 提前唤醒，
        // 因此不会在任务早已结束后仍占用一个长定时器。
        //
        // 注意顺序：先查一次状态再 `notified()`。`Notify` 只唤醒「已在等待」的一方，
        // 若任务在 spawn 看门狗与首次 await 之间就结束了，通知会被错过；先查状态即覆盖该窗口。
        let task_t = task.clone();
        let tm_t = self.clone();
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
            // 顺序：**先走收敛点、再杀进程树**。
            //
            // `finish` 自己带幂等闸（非 running → None）。用它的返回值当闸门，而不是「先杀再 finish」：
            // 后者在「任务刚好在 `select!` 返回后、杀之前自行结束」的窗口里，
            // 会去杀一个**已被回收的 PID**——该 PID 可能已被系统分配给别的进程（误杀）。
            // 先 finish 则拿不到 Some 就不杀，窗口自然关闭。
            // 代价仅是「托盘状态早几毫秒变 timed_out」，而进程随即被真的终止。
            if tm_t.finish(&task_t, "timed_out", None).is_some() {
                if let Some(pid) = lock_ok(&task_t.inner).pid {
                    exec::kill_tree(pid);
                }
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
    ctx: &ToolContext,
) -> ExecuteResponse {
    let a = match exec::parse_command_args(args, ASYNC_DEFAULT_TIMEOUT, ASYNC_HARD_LIMIT) {
        Ok(a) => a,
        Err(resp) => return *resp,
    };

    if !cwd.is_dir() {
        return ExecuteResponse::err(format!("工作目录不存在: {}", cwd.display()));
    }

    // 归属：从带外上下文取（不从 args 取，避免私有键污染工具参数）。
    let task = tm.create(
        &a.command,
        a.timeout,
        ctx.session_id.clone(),
        ctx.run_id.clone(),
    );
    if let Err(e) = tm.launch(task.clone(), sh, cwd, a.env, a.input).await {
        // 启动失败：进程根本没起来，**不触发注入**（spec FR-007）。
        // 直接置终态而不走 `finish`：`finish` 会触发回调，而启动失败不是「任务跑完了」。
        //
        // 仍须写 `delivery`：不写的话这一份终态就是「未交付」的——将来任何人加一条
        // 「把未交付的终态补发出去」的清理逻辑，都会把一条**进程从未存在过**的任务当成
        // 跑完的任务报给用户。归属写成 `Tool` 是指「本次工具返回就是它的交付」，
        // 而下面那句错误响应正是那次返回。
        let mut inner = lock_ok(&task.inner);
        inner.status = "failed".into();
        inner.ended_at = Some(now_ms());
        inner.delivery = Some(Delivery::Tool);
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
///
/// # 为什么默认等待上限不是「任务剩余超时」（2026-10-28 生产实测后改）
///
/// 旧实现不传 `timeout_secs` 时默认值 = 任务剩余的**整个**超时预算（`run_background` 缺省
/// 3600s、上限 86400s）。于是一次 `wait_task` 会让这一轮 LLM 请求停在工具里长达 1~24 小时，
/// 期间：没有任何工具轮边界、没有新事件、界面只剩一行 `running`、模型也无法改用别的做法。
/// 生产日志里的形态就是它的反面证据——同一会话里 `wait_task` 前后隔着 **2 分 21 秒**
/// （22:22:50 `run_background` → 22:25:11 `wait_task` 返回），而这期间任务的输出一直在涨。
///
/// 改为 [`DEFAULT_WAIT_SECS`]：「等一会儿，还没完就把控制权交回去」。调用方要更久就显式传
/// `timeout_secs`（上限仍是 `ASYNC_HARD_LIMIT`），语义从「默认无限等」变成「默认等一段、
/// 明确要长等才长等」。
pub async fn wait_task(
    tm: &TaskManager,
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    // 已终态：直接返回终态内容，并**认领交付归属**——本次工具结果就是这份终态的交付。
    // 认领失败（已被会话注入送过了）不影响返回内容：模型看工具结果是它自己的上下文，
    // 与「有没有另投一份进会话」是两回事，这里只记一条日志，不改变模型看到的事实。
    if !lock_ok(&task.inner).is_active() {
        claim_delivery(&task, Delivery::Tool);
        return ExecuteResponse::ok(fmt_task(&task, 20));
    }
    // 登记「有人在等」：`finish()` 据此判定「模型会从工具结果里看到终态，不该再注入」。
    //
    // 必须是 **RAII**（[`WaiterGuard`]）：本函数有多条出口（已终态 / 取消 / 等待完成 /
    // 等待超时 / panic），任何一个忘了注销都会让这个任务**永久**不再注入——而症状是
    // 「没人在等它时它也不吭声」，最难发现的一类。
    let _waiter = WaiterGuard::new(&task);
    // **登记后必须重查一次终态**：上面那次检查与本行之间，任务可能刚好结束而 `finish()`
    // 已经看过一个「waiters=0」的快照——那份终态于是被它认领成了 `Inject`。
    // 此处重查后走与下面相同的收尾：认领 `Tool`（会被已有归属拦下，不会覆盖）并返回。
    //
    // 不重查的后果：`finish()` 注入一份、本次工具又返回一份，又是一次重复交付——
    // 而这正是本设计要消除的那个缺陷。
    if !lock_ok(&task.inner).is_active() {
        claim_delivery(&task, Delivery::Tool);
        return ExecuteResponse::ok(fmt_task(&task, 20));
    }
    // 进入等待前先查一次：取消可能发生在上一轮工具之后、本轮进入之前。
    //
    // 位置在**登记之后**：取消路径也让 `finish()` 看得到「刚才真有人在等」。提前注销换来的
    // 只是两个出口都不交付（丢结果）——而丢结果比多投一份严重得多。
    if ctx.is_cancelled() {
        return ExecuteResponse::ok(cancelled_notice(&task));
    }

    // 本轮剩余可等待量：以**进程实际启动时刻**（`started_at`）为基准，与看门狗同一时钟。
    //
    // 为什么不能用 `created_at`：看门狗（`launch` 内 spawn）从**启动那一刻**起睡 `task.timeout` 秒。
    // `create()` 与进程真正 launch 之间还有可观的真实工作（spawn 进程、接管两条管道、
    // 起 stdin 写入任务），用创建时刻起算会把这段等待也算进已耗时，得到偏小的 `remaining`。
    //
    // 后果在「调用方不传 timeout_secs」时最严重——那时默认值就取这个 `remaining`：
    // 一旦 `saturating_sub` 打到 0、被 `.max(1)` 抬成 1 秒，`wait_task` 无论
    // 调用方期望等多久都只等 1 秒就返回「等待超时，任务仍在运行」，模型据此误判任务卡死
    // 或空转重试。（回归护栏：`wait_task_创建超期但刚启动时仍能等待到完成`，
    // 旧实现在该用例下实测报「等待超时（1s）」。）
    // `started_at` 为 None（尚未 launch）时退回创建时刻，语义与旧实现一致。
    let start_ref = lock_ok(&task.inner).started_at.unwrap_or(task.created_at);
    let elapsed = ((now_ms() - start_ref) / 1000).max(0) as u64;
    // 任务的**执行时限**（看门狗口径），用作等待上限的硬顶：等过一个早已超时的任务没有意义。
    let remaining = task.timeout.saturating_sub(elapsed).max(1);
    // 默认等待量：`DEFAULT_WAIT_SECS` 与剩余执行时限取小。
    // 取小是为了不在任务即将被看门狗杀掉时还抱着它等——那种等待必然以 `timed_out` 收场。
    let default_wait = DEFAULT_WAIT_SECS.min(remaining);
    let max_wait = exec::clamp_timeout(
        args.get("timeout_secs").and_then(|v| v.as_u64()),
        default_wait,
        ASYNC_HARD_LIMIT,
    );
    let mut interval = Duration::from_secs(
        args.get("poll_interval_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(5)
            .clamp(1, 60),
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(max_wait);

    // 任务结束信号：`finish()`（正常退出 / 超时 / kill）与启动失败三处都会 `send_replace(true)`。
    //
    // **不订阅它就是真缺陷**（实测）：只有看门狗在 `select!` 里等 `done`，而本函数仅等
    // `sleep(interval)` 与取消信号——于是任务什么时候结束它**不知道**，只能等下一档退避睡完
    // 再去探一次 `is_active`。退避是指数翻倍的，第四档就到 40s（封顶 60s），所以在 60~120s
    // 这个最常见的时长区间，探测延迟可以长达 40s。
    //
    // 实测读数（生产库两条 `wait_task` 结果）：
    //   · 任务实际跑 56.5s，`wait_task` 返回 `duration_ms: 75033`；
    //   · 任务实际跑 52.2s，`wait_task` 返回 `duration_ms: 75030`。
    // 两者都精确落在 `5+10+20+40=75s`——任务早在 52s 就结束了，它还在睡第四个 40s 的觉。
    // 用户看到的就是「已经跑完的工具行一直挂着 running」，模型这边则是每条 wait 白烧掉
    // 几十秒的墙钟时间。
    let mut done_rx = task.done.subscribe();
    // 等待起点与「上一次输出量」：用来在等待超时时给出**进展读数**而不是只说「还在跑」。
    // 没有它，模型无法区分「正在产出的长任务」与「挂死的进程」，只能盲等或盲杀。
    let wait_started = std::time::Instant::now();
    let mut last_bytes = output_bytes(&task);

    loop {
        // 先看终态再看钟：`subscribe()` 只会观测**订阅之后**的变化，若任务在
        // 「上面那次 `is_active` 检查」与「本行订阅」之间结束，`changed()` 永远不会触发。
        // 把状态检查放在循环头，这一步就不依赖任何通知时序。
        if !lock_ok(&task.inner).is_active() {
            // 终态：本次工具结果即该终态的交付，认领下来（见 [`Delivery`]）。
            claim_delivery(&task, Delivery::Tool);
            return ExecuteResponse::ok(fmt_task(&task, 20));
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            // 进展读数：这段时间里输出涨了多少。
            // 它把「超时」分成两种可判断的情形，模型据此决定是继续等还是杀：
            //   · 字节数在涨 → 它在干活，继续 wait_task 或直接读输出；
            //   · 字节数没动 → 可能挂死，考虑 kill_task 或换个做法。
            let bytes = output_bytes(&task);
            let grew = bytes.saturating_sub(last_bytes);
            // `settle` 而不是直接返回：本出口持有 `WaiterGuard`，若任务恰恰在这段窗口里
            // 结束，`finish()` 会因为没有「未认领的终态」而跳过注入，而这里若只报「仍在运行」，
            // 那份终态就没人交付了（见 `settle` 的文档）。
            return settle(&task, || {
                let mut text = fmt_task(&task, 20);
                text += &format!(
                    "\n\n等待超时（{max_wait}s），任务仍在运行。\n\
                     这段等待内：输出 {}（累计 {} 字节），已运行 {}。\n\
                     输出在增长说明它在干活——可再次 wait_task 继续等，或用 get_task_output 看进度；\
                     输出长时间不增长则可能挂死，可考虑 kill_task 后换个做法。",
                    if grew > 0 {
                        format!("增长 {grew} 字节")
                    } else {
                        "**没有增长**".to_string()
                    },
                    bytes,
                    fmt_dur(wait_started.elapsed().as_millis() as i64)
                );
                text
            });
        }
        tokio::select! {
            _ = tokio::time::sleep(interval.min(remaining)) => {}
            // 取消：立即返回，把控制权交还 agent 循环（它会在下一处检查点优雅收尾）。
            // 后台任务本身**不**被杀：取消的是「本次 run 的等待」，不是用户的后台任务。
            // 同样走 `settle`：取消到真的离开这段代码之间，任务可能刚好结束。
            _ = ctx.cancelled() => return settle(&task, || cancelled_notice(&task)),
            // 任务结束：立即醒，不必空睡满当前退避档（见 `done_rx` 上方实测读数）。
            // `changed()` 在发送端已置位且本接收端未读过时会立即返回；
            // 若返回 `Err`（发送端被丢弃，意味着任务对象已无其它持有者），也直接进入下一轮复查。
            _ = done_rx.changed() => {}
        }
        last_bytes = output_bytes(&task);
        interval = interval.mul_f64(2.0).min(Duration::from_secs(60));
    }
}

/// 单侧输出的预算结果与切分已切到 [`view`]（渲染层与生命周期层改造动因不同）。
use view::{fit_side, fmt_task};

/// get_task_output：读取后台任务 stdout/stderr（head/tail + max_lines）。
pub async fn get_task_output(tm: &TaskManager, args: &serde_json::Value) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    // `read_mode` 只认 `head` / `tail`，非法值**报错**而不是静默当 tail
    // （2026-11-17）：模型写 `read_mode: "middle"` / `"first"` / `"begin"` 时会拿到
    // **另一端**的输出，而回执里没有任何线索——它会据此断言「开头没有报错」，
    // 而开头根���没给过它。这与「读不到 ≠ 没有」是同一族，只是伪装成了一次成功调用。
    //
    // 缺省（不传）仍是 `tail`：那是既有契约，也是「最近发生了什么」最常用的视角。
    let mode = match args.get("read_mode").and_then(|v| v.as_str()) {
        None => "tail",
        Some(m) if m == "head" || m == "tail" => m,
        Some(other) => {
            return ExecuteResponse::err(format!(
                "read_mode 只支持 \"head\" 或 \"tail\"，收到 {other:?}。\
                 想从头看用 head，想看最近用 tail（不传默认 tail）。"
            ))
        }
    };
    let max = args
        .get("max_lines")
        .and_then(|v| v.as_u64())
        .unwrap_or(200)
        .clamp(1, 2000) as usize;

    let inner = lock_ok(&task.inner);
    let mut text = format!("任务 {}（状态: {}）\n", task.id, inner.status);
    // 两侧各自走「行数 + 字节」两条预算（唯一实现在 [`limit::fit`]）。
    //
    // 为何必须加字节预算：`max_lines` 只限行数，而单行长度无上界——一条每秒刷一行的
    // 构建日志可以每行几千字符，`max_lines=2000` 就是几 MB 的工具结果。它会先落库、
    // 再进入后续每一轮请求，最后被 agent 层那句「让该工具把结果写入文件」的通用文案
    // 裁定——而这个工具根本没有该能力（与 `list_dir` 当年撞 512KB 完全同形）。
    // pi 的 bash 工具同样是「行数 + 字节两条预算，谁先到谁算」，并用
    // `truncateTail` 保尾：报错与最终结论在最后几行。
    let out_fit = fit_side(&inner.stdout, mode, max);
    let out = &out_fit.text;
    if !out.trim().is_empty() {
        text += &format!("\n--- stdout（{mode}，最多 {max} 行）---\n{out}");
    }
    let err_fit = fit_side(&inner.stderr, mode, max);
    let err = &err_fit.text;
    if !err.trim().is_empty() {
        text += &format!("\n\n--- stderr（{mode}，最多 {max} 行）---\n{err}");
    }
    if out.trim().is_empty() && err.trim().is_empty() {
        text += "\n（暂无输出）";
    }
    let head_lost = out_fit.head_lost || err_fit.head_lost;
    if head_lost {
        // 缓冲区因超上限已裁剪，请求方向的头部内容不可恢复——返回的是现存起始段（实为中段），
        // 必须显式说明，否则模型会把中段当作「开头」。
        text += "\n\n[注意：输出超过缓冲上限，**开头部分已被丢弃且不可恢复**；\
                 以上 head 内容实为现存数据的起始段（中段）。如需更早内容，请让任务重跑并分段输出或写入文件。]";
    }
    if out_fit.truncated || err_fit.truncated {
        // **按被截断的那一侧报数**，不能取两侧的 max。
        //
        // 真实后台任务常见「stdout 很大、stderr 只有几行警告」，`max_lines` 只够截断
        // stdout 而 stderr 完整。取 max 会报出 stdout 的字节数——与被截断内容无关的数字，
        // 而模型正是靠它判断「还剩多少要看」。（实测：stderr 400 字节被截断、
        // stdout 5001 字节完整，旧文案报 5001。）
        //
        // 文案取 [`limit::Fit::note`]：它自己会说清是行数先到还是字节先到、
        // 以及下一次该传什么——旧文案只会「可调整 read_mode/max_lines 查看更多」，
        // 不说往哪个方向调、调到多少，模型于是反复试探。
        let mut parts: Vec<String> = Vec::new();
        if out_fit.truncated {
            parts.push(format!("stdout {}", out_fit.note));
        }
        if err_fit.truncated {
            parts.push(format!("stderr {}", err_fit.note));
        }
        text += &format!("\n\n[{}]", parts.join("；"));
    }
    ExecuteResponse::ok(text)
}

/// kill_task：终止运行中的后台任务（整个进程树）。
pub async fn kill_task(tm: &TaskManager, args: &serde_json::Value) -> ExecuteResponse {
    let task = match get_task(tm, args) {
        Ok(t) => t,
        Err(e) => return e,
    };
    if !lock_ok(&task.inner).is_active() {
        return ExecuteResponse::ok(format!(
            "任务 {} 已是 {} 状态，无需终止。",
            task.id,
            lock_ok(&task.inner).status
        ));
    }
    if let Some(pid) = lock_ok(&task.inner).pid {
        exec::kill_tree(pid);
    }
    // 走唯一收敛点：置 killed + 放行看门狗 + 触发注入。
    // 并发窗口下 `finish` 返回 None（另一线程刚好把它标成终态），如实回报当前状态。
    let msg = match tm.finish(&task, "killed", None) {
        Some(_) => format!("任务 {} 已终止（整个进程树已杀）。", task.id),
        None => format!(
            "任务 {} 已是 {} 状态，无需终止。",
            task.id,
            lock_ok(&task.inner).status
        ),
    };
    ExecuteResponse::ok(msg)
}

#[cfg(test)]
mod tests;

/// 渲染层（`wait_task` 回执 / 输出窗口切分）：从本文件切出，见 `view` 的模块文档。
pub mod view;
