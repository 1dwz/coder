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

use crate::contracts::ExecuteResponse;

// 工具入口已切到 `tools` 子模块；本文件仍用 `exec`（`launch` 起进程 / 杀进程树）、
// `ShellInfo`（启动探测）与渲染层的 `fmt_task`（`settle` 的终态回执）。
use super::exec;
use super::shell::ShellInfo;
use view::fmt_task;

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
pub(crate) const DEFAULT_WAIT_SECS: u64 = 120;

/// `wait_task` 的**初始**轮询间隔（秒）。之后每轮 ×2，封顶 [`MAX_POLL_INTERVAL_SECS`]。
///
/// 抽成常量而不留在 `.unwrap_or(5)` 里：工具描述写着「默认 5s，最小 1s」，
/// 判据 `工具描述里的参数默认值与常量一致` 要拿它去比对（2026-11-24）。
pub(crate) const DEFAULT_POLL_INTERVAL_SECS: u64 = 5;
/// 指数退避的封顶（秒）。描述里写作「封顶 60」。
pub(crate) const MAX_POLL_INTERVAL_SECS: u64 = 60;
/// `poll_interval_secs` 的下界。描述里写作「最小 1」。
pub(crate) const MIN_POLL_INTERVAL_SECS: u64 = 1;

/// `get_task_output` 的 `max_lines` 缺省值。描述里写作「默认 200」。
pub(crate) const DEFAULT_OUTPUT_LINES: u64 = 200;
/// `get_task_output` 的 `max_lines` 上界。描述里写作「clamp 到 2000」。
pub(crate) const MAX_OUTPUT_LINES: u64 = 2000;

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

    /// 按 head/tail 取最多 max 行，返回 (文本, 是否截断, 是否丢失了请求方向的内容, 该侧**真实总行数**)。
    ///
    /// 第三个返回值用于区分「行数超 max 的常规截断」与「缓冲区已因超上限被裁剪，
    /// 请求方向的头部内容**已不可恢复**」：`trimmed=true` 时头部已被 `drain` 丢弃，
    /// 此时 `head` 只能返回现存的起始部分（其实是中段），必须显式告知调用方，
    /// 否则会把中段内容冒充「开头」误导模型。
    ///
    /// 第四个返回值（2026-12 补）：调用方常常只拿 `max + 1` 行去判断「后面还有没有」，
    /// 再把那段交给 `tools::limit::fit` 算「全文 N 行」。fit 只看得到传给它的文本，
    /// 于是「全文 201 行 / 还有 1 行未给出」——而真正没给的是后面几千行。
    /// 真实总量必须由**持有完整缓冲区的那一侧**给出，所以在这里一并返回。
    ///
    /// **ANSI 在这里剥**：本方法是后台任务输出的唯一读取出口（`fmt_task` /
    /// `get_task_output` / `list_snapshots` / `finish` 取尾后回注会话四条路径全经它）。
    /// 剥在读取侧而不在 `append`：`total_bytes` 记的是进程真实产出，写入侧改写会让读数失真。
    /// 理由与判据见 `text::strip_ansi_str`。
    pub fn lines_view(&self, mode: &str, max: usize) -> (String, bool, bool, usize) {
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
        let text = match crate::platform::text::strip_ansi_str(&joined) {
            std::borrow::Cow::Borrowed(_) => joined,
            std::borrow::Cow::Owned(clean) => clean,
        };
        (text, truncated, head_lost, total)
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

/// 整棵进程树的守卫：**`Drop` 即杀全组**。
///
/// Windows 用 Job Object（`tools/exec/job`），因为 `taskkill /T` 要求父进程还活着
/// ——shell 先退出时它只能看着孤儿（实测：`cmd /c start /b ping -n 45 …` 结束后
/// `ping` 仍在跑，而任务记录一小时后就被驱逐，那个进程从此无人管）。
///
/// Unix 用 `process_group` + `kill -9 -<pid>`，已在 `kill_tree` 里覆盖同一语义，
/// 因此这里退化成零大小类型，恒为 `None`。
#[cfg(windows)]
pub type TreeGuard = crate::tools::exec::job::JobGuard;
#[cfg(not(windows))]
pub type TreeGuard = ();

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
    /// 进程树守卫：任务终态时必须置 `None`（`Drop` 触发整组终止）。
    pub tree: Option<TreeGuard>,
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
    /// 为什么必须有：任务结束时要知道把结果送回哪个会话（见 `crate::engine::background_inject`），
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
/// 供注入回调（[`crate::engine::background_inject`]）使用。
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
    /// 由 `boot.rs::bootstrap` 在 `AppState` 建好后调用一次。重复登记不报错也不替换：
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
            // **终态即放掉进程树守卫**：`Drop` 会关 Job 句柄，内核随即终止该 Job 里
            // 还活着的一切——包括 shell 先退出后留下的孙进程（那正是 `taskkill /T`
            // 做不到的一半）。放在**置终态的同一临界区**：既不早（任务还在跑）也不晚
            // （否则孙进程会跟着在终态里活到注册表驱逐）。
            inner.tree = None;
            let (stdout_tail, out_trunc, _, _) = inner.stdout.lines_view("tail", FINISH_TAIL_LINES);
            let (stderr_tail, err_trunc, _, _) = inner.stderr.lines_view("tail", FINISH_TAIL_LINES);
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
                let (tail, truncated, _, _) = inner.stdout.lines_view("tail", 20);
                let (err_tail, err_truncated, _, _) = inner.stderr.lines_view("tail", 20);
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
        let killed = match lock_ok(&task.inner).pid {
            Some(pid) => exec::kill_tree(pid),
            // 根本没有 pid（还没起来就被取消）：进程树不存在，这条不构成失败。
            None => true,
        };
        if !killed {
            tracing::warn!(
                task = %task.id,
                "终止命令未成功：进程树可能仍残留（权限不足或已无此进程）——托盘状态已置 killed，但不要当作「已干净」"
            );
        }
        // 走唯一收敛点：置 killed + 放行看门狗 + 触发注入。
        // 并发窗口（另一线程刚好把它标成 completed）下 `finish` 返回 None，
        // 此时如实回报当前状态而不是「已终止」。
        let msg = match self.finish(&task, "killed", None) {
            Some(_) if killed => "已终止（整个进程树已杀）".to_string(),
            // **没验证成功就不要说已杀**：文案与日志必须一致地指向同一个事实。
            Some(_) => {
                "已置 terminated，但进程树清理未成功（详见日志），可能仍有残留进程".to_string()
            }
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

    /// **同时运行中的**后台任务上限。
    ///
    /// 为什么必须有：本文件的淘汰规则（[`Self::retain_recent`]）只管**终态**任务——
    /// 两条规则都显式跳过 `is_active()`，因为杀掉在跑的命令是破坏性动作。于是只要任务
    /// 都不结束，注册表就可以任意大：单任务驻留最高约 2 MB（stdout + stderr 各
    /// `OUT_TEXT_CAP`），500 个长命令接近 1 GB，而 `/api/health` 的 `tasks.total` 只是
    /// 如实报出 500，没有任何判据会说这是坏状态。
    ///
    /// 取 32：远超「一次任务里并行跑几十个长命令」的真实需求（本仓惯用并行度 3~6），
    /// 同时给「模型陷入 `run_background` 循环」一个明确的边界。撞上限时**拒绝而不是
    /// 淘汰**：手上本来就有 `wait_task` / `kill_task`，而内存没有对冲手段。
    pub const MAX_ACTIVE_TASKS: usize = 32;

    /// 当前运行中的任务数（`is_active()` 的条目）。
    ///
    /// **唯一实现是 [`Self::stats`]**：新增一份同样的 filter 会出现「两处判据各自演进」
    /// （日后给一处加过滤，上限判据就与读数分叉）。健康读数的 `tasks.running` 也走它。
    /// 运行中的任务数（真实读数：排除终态）。
    ///
    /// 只服务测试与诊断：`try_create` 不能先用它再插入（那是两道临界区，并发时可越过上限，
    /// 见 [`Self::try_create`] 的注释）。生产路径的上限判据就在持锁的那一段里。
    #[cfg(test)]
    pub fn active_count(&self) -> usize {
        self.stats().1
    }

    /// 驱逐已无用处的任务记录，使注册表保持有界。**只驱逐终态任务**，运行中的绝不触碰。
    ///
    /// 两条独立规则（任一命中即删）：
    /// 1. 保留窗口：`ended_at` 早于 `now - TERMINAL_KEEP_MS` 的终态任务；
    /// 2. 总量兜底：终态任务总数超过 `MAX_TASKS` 时，按 `ended_at` 升序淘汰最旧的，
    ///    直到回到上限内。
    ///
    /// **运行中的一批由 [`Self::MAX_ACTIVE_TASKS`] 在创建处把住**（见
    /// [`Self::try_create`]）：这里不淘汰它们，但也不允许它们无界增长。
    ///
    /// 在创建前调用（而非后台定时器）：注册表只在创建时增长，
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

    /// 构造一条任务记录并直接登记（**不检查上限**；测试专用）。
    ///
    /// 生产的每一次创建都经 [`Self::try_create`]——那里把「数个数」与「插进去」放在
    /// 同一个临界区，所以它用的是 [`Self::build_and_insert`]。这里只服务用例。
    #[cfg(test)]
    fn create(
        &self,
        command: &str,
        timeout: u64,
        session_id: Option<String>,
        run_id: Option<String>,
    ) -> Arc<Task> {
        self.retain_recent();
        let mut map = lock_ok(&self.tasks);
        self.build_and_insert(&mut map, command, timeout, session_id, run_id)
    }

    /// 构造 + 登记到**已持有的锁**里。
    ///
    /// 抽出来只为一件事：[`Self::try_create`] 把「数在跑几个」与「插进去」放进**同一个
    /// 临界区**。分处两处时两个并发调用会各自读到 `MAX_ACTIVE_TASKS - 1`，然后都插进去——
    /// 上限被越过（2026-12 审查 P3）。`std::Mutex` 不可重入，因此插入必须用调用方那把锁。
    fn build_and_insert(
        &self,
        map: &mut HashMap<String, Arc<Task>>,
        command: &str,
        timeout: u64,
        session_id: Option<String>,
        run_id: Option<String>,
    ) -> Arc<Task> {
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
                tree: None,
            }),
            done: tokio::sync::watch::channel(false).0,
        });
        map.insert(task.id.clone(), task.clone());
        task
    }

    /// 生产入口：创建任务记录，**运行中的总数撞 [`Self::MAX_ACTIVE_TASKS`] 时拒绝**。
    ///
    /// 与 `create` 的分工：`create` 是 `#[cfg(test)]` 的裸构造（用例要造任意规模的注册表
    /// 来验证淘汰规则）；生产的每一次创建都经由本函数——因此「能不能绕过上限」在
    /// **编译期**就有答案：用 `create` 的新生产调用点会直接编译失败。
    ///
    /// 拒绝文案必须可执行：模型要能从里面读出「先等完或先杀，再起新的」，
    /// 顺带给出当前在跑的任务清单，省一次查询。
    fn try_create(
        &self,
        command: &str,
        timeout: u64,
        session_id: Option<String>,
        run_id: Option<String>,
    ) -> anyhow::Result<Arc<Task>> {
        // 先修剪：让终态条目不会把「真实在跑几个」这条读数撑大。
        self.retain_recent();
        // **判上限与插入在同一个临界区**：分两处时两个并发调用会各自读到
        // `MAX_ACTIVE_TASKS - 1`，然后都插进去，上限被越过（2026-12 审查 P3）。
        // 锁住期间只做「数个数 + 构造 + 插入」，不 await、不调外部。
        let mut map = lock_ok(&self.tasks);
        let active = map
            .values()
            .filter(|t| lock_ok(&t.inner).is_active())
            .count();
        if active >= Self::MAX_ACTIVE_TASKS {
            // **先放锁**：`summary()` 会再拿同一把 `tasks` 锁，而 `std::Mutex` 不可重入。
            drop(map);
            anyhow::bail!(
                "已有 {active} 个后台任务在运行，达到上限 {}。先用 wait_task 等其中一些跑完，\
                 或用 kill_task 终止不需要的，再启动新的任务。当前内存中的任务: {}",
                Self::MAX_ACTIVE_TASKS,
                self.summary()
            );
        }
        Ok(self.build_and_insert(&mut map, command, timeout, session_id, run_id))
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
            // **必须紧接 spawn**：进程一进 Job 就归它管，而这里之前的任何一步
            // （写 stdin、建看门狗）都可能慢，慢的那段里孙进程已经起来了却不在 Job 里。
            #[cfg(windows)]
            {
                inner.tree = crate::tools::exec::job::assign(&child);
            }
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
        // 避免 8192 字节块边界切断 UTF-8 产生 U+FFFD）写入有界缓冲。
        //
        // 两个 handle 必须留着：收尾任务要等它们读到 EOF 才能取快照（见下方）。
        let mut pipes: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        if let Some(pipe) = child.stdout.take() {
            pipes.push(spawn_pipe_collector(
                pipe,
                task.clone(),
                sh.is_powershell,
                PipeKind::Stdout,
            ));
        }
        if let Some(pipe) = child.stderr.take() {
            pipes.push(spawn_pipe_collector(
                pipe,
                task.clone(),
                sh.is_powershell,
                PipeKind::Stderr,
            ));
        }

        // 结束回收
        let task_w = task.clone();
        let tm_w = self.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            let code = status.ok().and_then(|s| s.code());
            // **等两条输出管道读到 EOF 再取快照**：`child.wait()` 只保证"进程退出"，
            // 管道里残留的最后几行要等 collector 再被调度一次才进 `OutBuf`。而本仓自己的
            // 注释写着「报错与最终结论在最后一行」——不等就只能交付一段少了尾巴的输出。
            //
            // 备注（2026-12 实测）：这个窗口在正常退出路径下**窄到构造不出稳定的回归用例**
            // （试过 260 KB 输出 + 断言 `finish` 快照，删掉这段等待仍然绿）——所以本条
            // 是按契约加的不变量，不是某条已复现缺陷的守护。保留它因为代价为零：
            // 正常路径上 collector 几乎立刻就绪（测得 20000 行 < 20 ms）。
            //
            // 为什么是**有界**等待：超时/被 kill 的路径上进程可能还活着（看门狗先 finish
            // 再 kill_tree），那种情况下管道不会 EOF，无限等会把收尾任务挂死。
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                for h in pipes {
                    let _ = h.await;
                }
            })
            .await;
            // 终态收敛点（唯一）：置状态 + 取快照 + 放行看门狗 + 触发注入。
            // `finish` 自身幂等——看门狗已标 timed_out / `kill()` 已标 killed 时直接返回 None，
            // 不会把它们的终态覆盖成 completed。
            //
            // **收尾还要清一次进程组**（2026-12 对抗审查第十六轮 P2）。
            //
            // 为何 `child.wait()` 不意味着全收干净：子进程是 `sh -c "…"`，它 fork 出去的
            // 孙进程不被 `wait` 管。两条路径会留下孤儿：
            // ① 正常结束——shell 退出了但它启动的后台命令（`cmd &`、启动器 → 真实进程）还活着；
            // ② shell 被外部杀掉而孙进程存活。它们不在任何任务表里，注册表 1 小时后
            //    驱逐掉 pid 就**彻底无从回收**（占端口 / 持锁 / 吃 CPU）。
            //
            // **顺序先 finish 再杀**（与看门狗同一理由）：此路径上进程已经退出，
            // 若先杀再 finish，窗口里 PID 可能已被系统分配给别的进程 → 误杀无关进程。
            // 先 finish 拿到 Some 才动手，窗口自然关闭。
            let finish_status = if code == Some(0) {
                "completed"
            } else {
                "failed"
            };
            if tm_w.finish(&task_w, finish_status, code).is_some() {
                // 兜底（Unix 与 Job 建不起来的 Windows）：按 pid 试一次。
                if let Some(pid) = lock_ok(&task_w.inner).pid {
                    exec::kill_tree(pid);
                }
            }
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
fn spawn_pipe_collector<R>(
    mut pipe: R,
    task: Arc<Task>,
    is_powershell: bool,
    kind: PipeKind,
) -> tokio::task::JoinHandle<()>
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
    })
}

/// 把解码文本追加到任务对应的输出缓冲。
fn append_to(task: &Task, kind: PipeKind, text: &str) {
    let mut inner = lock_ok(&task.inner);
    match kind {
        PipeKind::Stdout => inner.stdout.append(text),
        PipeKind::Stderr => inner.stderr.append(text),
    }
}

/// 四个工具入口（`run_background` / `wait_task` / `get_task_output` / `kill_task`）。
/// 从本文件切出，见 `tools` 的模块文档。
mod tools;

// 对外仍以 `tools::tasks::<名字>` 暴露（`tools/mod.rs` 的分派与测试都不改）。
pub use tools::{get_task_output, kill_task, run_background, wait_task};

#[cfg(test)]
mod tests;

/// 渲染层（`wait_task` 回执 / 输出窗口切分）：从本文件切出，见 `view` 的模块文档。
pub mod view;
