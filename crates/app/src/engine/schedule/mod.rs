//! 定时任务：一条「路径 + 指令 + 排期」，到点就开一轮**普通任务**。
//!
//! # 它不发明新的执行方式
//!
//! 到点时本模块只做三件事：为该任务**新建一条会话**（每次触发都新建，不复用任何旧会话）
//! → 用 `RunManager` 建一条 pending run → 经 [`crate::engine::runs::RunManager::spawn_run`]
//! 交给执行器。之后的一切（事件、终态、重启恢复、交付、取消）都走既有那条路——所以
//! 定时任务没有自己的状态机，也不会出现「定时跑的和手跑的不一样」。
//!
//! 旧会话保留为历史（不再被续写）：`scheduled_tasks.session_id` 记的是**最近一次触发
//! 新建的会话**（向后兼容字段，用户点得进去），不参与下次触发的会话选择。
//!
//! 守卫口径的迁移：每次触发各建新会话后，旧实现「同一任务共用一条专属会话」由
//! `idx_runs_one_active` 顺手提供的同任务串行化不再成立——「不叠加」改由 `trigger_lock`
//! （进程内互斥，把「重读任务行 → 判忙 → 新建会话 → 建 run → 记账」收进同一临界区）
//! 加 `scheduled_tasks.last_run_id` 指向的 run 状态共同保证。
//!
//! # 三条判据
//!
//! 1. **到点必推进排期**。无论本次触发成功、被跳过还是失败，`next_run_at` 都要
//!    算成下一次。否则那一行会被每一轮（[`TICK_SECS`] = 20 秒）重复捡起，
//!    一次配置错误就变成每 20 秒撞一次日志与权限。
//! 2. **不叠加、不排队**。该任务上一次触发的 run 仍是 `pending` / `running` → **跳过本次**
//!    并留痕（`last_skip_reason`），不建会话、不建 run、不塞队列。定时任务的意义是
//!    「定期看一眼」，不是「补跑所有错过的」。
//! 3. **逐条独立成败**。一条任务坏掉不得中止整轮（`7x24服务器标准.md`）：
//!    失败只记在它自己那一行上，其余任务照常触发。
//!
//! # 与「重启」的关系
//!
//! 进程停机期间错过的时刻**不补**：重启后的第一轮从「现在」重算下一次。
//! 补跑会在停机一天后突然开出一串并发任务，而那些时刻该做的事早已时过境迁。
//!
//! # 排期种类
//!
//! | `kind` | `spec` | 例 |
//! | --- | --- | --- |
//! | `cron` | 5 字段表达式（见 [`cron`]） | `0 9 * * 1-5`（工作日 9:00） |
//! | `interval` | 秒数（[`MIN_INTERVAL_SECS`]–[`MAX_INTERVAL_SECS`]） | `3600`（每小时） |

pub mod cron;

use crate::platform::db::{Db, NewScheduledTask, ScheduledTask, ScheduledTaskPatch};
use crate::platform::state::SharedState;

/// 定时任务数量上限（`insert_scheduled_task` 在同一条 SQL 里把关）。
///
/// 100 条远超真实用量（人手工维护的排期不会有上百条），同时让「某段代码每轮
/// 遍历全表」这类将来可能的实现仍有上界。
pub const MAX_SCHEDULES: i64 = 100;

/// 单轮最多触发多少条：进程停机后会有很多条同时到点，一次全触发等于给自己造惊群。
pub const MAX_TRIGGER_PER_ROUND: i64 = 20;

/// 到点检查的间隔（秒）。也决定「最多晚多久触发」的上界。
///
/// 取 20 而不是 60：`interval` 的下限是 60 秒，检查周期再大就会把「每 60 秒」
/// 排期跑成「每 120 秒」。20 秒相对 60 秒的下限留了三倍余量，同时每轮只是一条
/// 索引查询，代价可忽略。
pub const TICK_SECS: u64 = 20;

/// `interval` 排期的下限（秒）。低于 60 秒的「定时任务」实际是在打服务端。
pub const MIN_INTERVAL_SECS: u64 = 60;

/// `interval` 排期的上限（秒）= 366 天。更长的周期用 cron 表达更自然。
pub const MAX_INTERVAL_SECS: u64 = 366 * 24 * 3600;

/// 标题的字符上限（超出按字符截断，不按字节：中文标题不会被切成半个字）。
pub const MAX_TITLE_CHARS: usize = 60;

/// 指令正文的字节上限。与单条消息上限（1 MiB）分开：定时任务是「一条指令」，
/// 不是「一段可以粘贴进来的大文本」；64 KiB 足够写下任何操作说明。
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;

/// 一次到点检查的汇总读数（写日志用；0 的项不打印）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RoundReport {
    /// 真的建出了 run 的条数
    pub fired: usize,
    /// 因为上一次还在跑而跳过的条数
    pub skipped: usize,
    /// 触发失败的条数
    pub failed: usize,
    /// 排期无法解析、已被自动停用的条数
    pub disabled: usize,
}

/// 创建 / 更新时提交的草稿（尚未校验）。
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub title: String,
    pub cwd: String,
    pub prompt: String,
    pub kind: String,
    pub spec: String,
    pub enabled: bool,
}

/// 校验并归一之后的草稿 + 算好的 `next_run_at`。
#[derive(Debug, Clone)]
pub struct Normalized {
    pub title: String,
    pub cwd: String,
    pub prompt: String,
    pub kind: String,
    pub spec: String,
    pub enabled: bool,
    pub next_run_at: u64,
}

/// 触发的三种失败：**忙**（上一次还在跑，属于正常现象）、**已不存在**（锁内重读发现任务
/// 在调用方读快照之后被删了）与**真失败**。
#[derive(Debug, Clone)]
pub enum TriggerError {
    /// 上一次触发的 run 仍在跑（`pending` / `running`）：本次跳过，不重试
    Busy(String),
    /// 定时任务已不存在（锁内重读时发现已被删除）：HTTP 回 404，到点轮询静默略过
    NotFound(String),
    /// 建会话 / 建 run / 启动失败
    Failed(String),
}

/// 归一排期种类；不认识的种类返回可执行原因。
pub fn normalize_kind(kind: &str) -> Result<&'static str, String> {
    match kind.trim() {
        "" => Err("排期种类不能为空（cron 或 interval）".to_string()),
        k if k.eq_ignore_ascii_case(crate::platform::db::KIND_CRON) => {
            Ok(crate::platform::db::KIND_CRON)
        }
        k if k.eq_ignore_ascii_case(crate::platform::db::KIND_INTERVAL) => {
            Ok(crate::platform::db::KIND_INTERVAL)
        }
        other => Err(format!(
            "未知的排期种类「{other}」：只支持 cron（5 字段表达式）与 interval（间隔秒数）"
        )),
    }
}

/// 归一并校验排期表达式，返回**入库形态**。
///
/// cron 表达式只做空白折叠（不重排、不补全）：用户在界面上看到的就是自己写的那一行，
/// 而语义已由 [`cron::parse`] 校验过。
pub fn normalize_spec(kind: &str, spec: &str) -> Result<String, String> {
    match kind {
        crate::platform::db::KIND_CRON => {
            let collapsed = spec.split_whitespace().collect::<Vec<_>>().join(" ");
            cron::parse(&collapsed)?;
            Ok(collapsed)
        }
        crate::platform::db::KIND_INTERVAL => {
            let secs: u64 = spec
                .trim()
                .parse()
                .map_err(|_| format!("间隔排期需要一个整数秒数，实际是「{}」", spec.trim()))?;
            if !(MIN_INTERVAL_SECS..=MAX_INTERVAL_SECS).contains(&secs) {
                return Err(format!(
                    "间隔 {secs} 秒超出范围（允许 {MIN_INTERVAL_SECS}–{MAX_INTERVAL_SECS} 秒）"
                ));
            }
            Ok(secs.to_string())
        }
        // 调用方保证 kind 已归一；走到这里说明调用顺序错了，按内部错误报出。
        other => Err(format!(
            "未知的排期种类「{other}」（应先用 normalize_kind 归一）"
        )),
    }
}

/// 从 `from_secs` 起算下一次触发时刻。
///
/// 解析失败表示**库里那一行的排期已经不可用**（手改过库、或旧版本写进来的形态）：
/// 调用方据此停用该任务，而不是每轮再试一次。
pub fn next_run_at(kind: &str, spec: &str, from_secs: u64) -> Result<u64, String> {
    match kind {
        crate::platform::db::KIND_CRON => {
            let parsed = cron::parse(spec)?;
            parsed.next_after(from_secs).ok_or_else(|| {
                format!("cron 表达式「{spec}」在未来 8 年内不会触发（检查日与月的组合）")
            })
        }
        crate::platform::db::KIND_INTERVAL => {
            let secs: u64 = normalize_spec(kind, spec)?
                .parse()
                .map_err(|_| format!("间隔排期需要一个整数秒数，实际是「{spec}」"))?;
            from_secs
                .checked_add(secs)
                .ok_or_else(|| "间隔排期超出可表示的时间范围".to_string())
        }
        other => Err(format!("未知的排期种类「{other}」")),
    }
}

/// 校验并归一一次提交，算出 `next_run_at`。
///
/// 路径**必须真实存在**：定时任务没有人在旁边看着它失败，一个拼错的工作目录会
/// 让它每次到点都跑成「只读工作区」，而界面上只显示「跑过了」。宁可当场拒绝。
pub fn normalize(draft: &Draft, now: u64) -> Result<Normalized, String> {
    let title = draft.title.trim();
    if title.is_empty() {
        return Err("标题不能为空（它同时是该任务新建会话的标题）".to_string());
    }
    let title = crate::platform::text::truncate_chars(title, MAX_TITLE_CHARS);

    let cwd = draft.cwd.trim().to_string();
    if cwd.is_empty() {
        return Err("工作目录不能为空".to_string());
    }
    if !std::path::Path::new(&cwd).is_absolute() {
        return Err(format!(
            "工作目录必须是绝对路径（当前是「{cwd}」）：定时任务没有「当前目录」可参照"
        ));
    }
    if !crate::workspace::workspaces::dir_exists(&cwd) {
        return Err(format!(
            "工作目录不存在或不是目录：「{cwd}」。先确认路径（或先建出这个目录）再保存"
        ));
    }

    let prompt = draft.prompt.trim();
    if prompt.is_empty() {
        return Err("任务指令不能为空".to_string());
    }
    if prompt.len() > MAX_PROMPT_BYTES {
        return Err(format!(
            "任务指令过大（{} 字节，上限 {} 字节）",
            prompt.len(),
            MAX_PROMPT_BYTES
        ));
    }

    let kind = normalize_kind(&draft.kind)?.to_string();
    let spec = normalize_spec(&kind, &draft.spec)?;
    let enabled = draft.enabled;
    // 停用的任务也把下一次算出来：界面上要能回答「如果现在启用，它什么时候跑」。
    let next_run_at = next_run_at(&kind, &spec, now)?;
    Ok(Normalized {
        title,
        cwd,
        prompt: prompt.to_string(),
        kind,
        spec,
        enabled,
        next_run_at,
    })
}

/// 进程内**唯一**的定时任务触发锁（「判忙 → 新建会话 → 建 run → 记账」必须原子的那一段）。
///
/// 为什么必须有：每次触发都新建会话后，旧实现依赖「同一任务共用同一专属会话」的
/// `idx_runs_one_active` 顺带把同一任务的并发触发串行化已经失效——并发触发（20s tick 的
/// `run_due` 与 HTTP `POST /api/schedules/:id/run` 重叠，或两次立即运行）会各自建出**不同**
/// 会话，两边都能通过「上一次已终态」的判忙检查，于是同一任务并发双跑，而 `last_run_id`
/// 只能记一条、另一条正在跑的 run 永不被守卫看见。
///
/// 用法固定：`trigger` 入口拿锁，把「重读任务行 → 判忙 → 新建会话 → 建 run → 记账」整段
/// 放进临界区；锁内不得 `.await`（`std` 锁，`trigger` 是同步函数）。
fn trigger_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // 中毒也要继续：这把锁保护的是「同一任务的判忙与建 run 不要交错」，前一个持锁者
    // panic 之后库里状态仍然自洽（要么记账了、要么没记），`unwrap()` 会让此后每次触发
    // 都 panic（一个任务永远跑不了）。
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 上一次触发的 run 是否仍在跑（`pending` / `running` 视为活跃）。
///
/// 每次触发都新建会话，所以「上一次还在跑」不能再靠「目标会话里已有活跃 run」判断
/// （新建的会话必然空闲）；判据改看 `scheduled_tasks.last_run_id` 指向的那条 run。
/// 读库失败按 `Failed` 上抛：宁可本次记失败、下一轮再试，也不在不知道上一次是否结束
/// 的情况下再开一条并发 run。
fn previous_trigger_still_running(
    state: &SharedState,
    task: &ScheduledTask,
) -> Result<bool, TriggerError> {
    let Some(run_id) = task.last_run_id.as_deref() else {
        return Ok(false);
    };
    let run = state
        .db
        .get_run(run_id)
        .map_err(|e| TriggerError::Failed(format!("读取上一次任务状态失败：{e}")))?;
    Ok(match run {
        Some(r) => r.status == "pending" || r.status == "running",
        // run 已不存在（会话被删会清掉 last_run_id）：没有「上一次」可挡
        None => false,
    })
}

/// 为一次触发**新建一条会话**（每次触发都新建，不复用 `task.session_id`）。
///
/// 旧实现把 `scheduled_tasks.session_id` 当「该任务专属会话」：首次触发建出来、之后
/// 每次触发都复用它，于是一串轮次堆在同一条会话里（用户看到的「直接从旧会话开始」）。
/// 现在每次触发各建一条新会话，旧会话保留为历史（不再被续写）；`session_id` 仍由
/// [`Db::record_schedule_fired`] 记成「最近一次触发新建的会话」（向后兼容字段，不参与选择）。
fn create_session_for_trigger(
    state: &SharedState,
    task: &ScheduledTask,
) -> Result<String, TriggerError> {
    let title = format!("定时 · {}", task.title);
    let session = state
        .db
        .create_scheduled_session(&task.cwd, &title)
        .map_err(|e| TriggerError::Failed(format!("创建定时任务会话失败：{e}")))?;
    Ok(session.id)
}

/// 收回「刚建出来但本次没跑起来」的新会话。
///
/// 每次触发都会先建一条会话（它必然一条消息都没有）；建 run 失败时把它收回，否则侧栏
/// 会多一条没有任何消息的「定时 · X」，而下次触发还会再建一条——它们永远不会被任何
/// 回收项扫到（2026-12 审查 P3 的教训）。
fn drop_fresh_session(state: &SharedState, session_id: &str) {
    match state.db.delete_session(session_id) {
        Ok(()) => {
            // **会话级设置残留跟着走**（2026-12 审查 P2 的实测根因）：
            // `Db::delete_session` 只删库行，而 `session_presets` / 会话级模型选择存在
            // `settings` 表里（两张 map），清理责任在调用方。以前只有 HTTP 删会话那条路
            // 清过，而本函数是第二条删除路径——实测库里攒下了指向已删会话的条目
            // （`session_presets` 里 2 条孤儿）。
            // 不管的话它们永远不回收：会话已经没了，没有任何 UI 会再引用它们。
            if let Err(e) = crate::config::session_models::remove(&state.db, session_id) {
                tracing::warn!(session = %session_id, "收回空会话后，会话级模型残留剔除失败: {e:#}");
            }
            if let Err(e) = crate::config::session_thinking::remove(&state.db, session_id) {
                tracing::warn!(session = %session_id, "收回空会话后，会话级思考等级残留剔除失败: {e:#}");
            }
            if let Err(e) = crate::config::session_roles::remove(&state.db, session_id) {
                tracing::warn!(session = %session_id, "收回空会话后，会话级角色残留剔除失败: {e:#}");
            }
            tracing::info!(session = %session_id, "定时任务未跑起来，已收回刚建出的空会话")
        }
        Err(e) => tracing::warn!(
            session = %session_id,
            "定时任务未跑起来，收回空会话失败（侧栏会多一条空会话）: {e:#}"
        ),
    }
}

/// 触发一次：新建会话 → 建 run → 记账 → 交给执行器。
///
/// 返回 `(session_id, run_id)`；`session_id` 是**本次新建**的会话。失败路径分开报：
/// 上一次还在跑（`Busy`）/ 已被删除（`NotFound`）/ 建会话或建 run / 启动失败——
/// 它们的处置完全不同（前两个下一轮还能再试，`NotFound` 没有被触发的对象，最后一个是宿主缺陷）。
///
/// `next_run_at`：到点触发传 `Some(下一次时刻)`（推进排期）；立即运行传 `None`（保持库里
/// 重读到的当前排期不动——不拿调用方的旧快照写回，否则会覆盖并发 tick 刚推进的排期）。
///
/// 整个「重读 → 判忙 → 建会话 → 建 run → 记账」在同一把 `trigger_lock` 临界区内：
/// 每次触发各建新会话后，`idx_runs_one_active` 已不再串行化同一任务，并发触发靠这把锁挡住。
/// 记账（`record_schedule_fired`）下沉到这里，保证返回 Ok 时 `last_run_id` 已落库——
/// 下一个触发（无论 tick 还是 HTTP）才看得见「上一次还在跑」。
pub fn trigger(
    state: &SharedState,
    task: &ScheduledTask,
    next_run_at: Option<u64>,
) -> Result<(String, String), TriggerError> {
    // 同一任务的并发触发必须串行：锁不跟 `.await` 一起跨（同步临界区，返回时释放）。
    let _guard = trigger_lock();

    // 锁内**重读最新行**：入参 `task` 只是调用方拿到的快照，并发下可能已经过期——
    // 判忙必须看库里的 last_run_id，写回排期也必须基于最新行（见函数文档）。
    let fresh = match state.db.get_scheduled_task(&task.id) {
        Ok(Some(t)) => t,
        // 调用方读到快照之后、拿到锁之前任务被删了：这不是失败（没有可触发的东西），
        // 单独一类——HTTP 据此回 404（与 handler 开头的「不存在」同口径），而不是 500。
        Ok(None) => {
            return Err(TriggerError::NotFound(format!(
                "定时任务 {} 已不存在（可能已被删除）",
                task.id
            )))
        }
        Err(e) => {
            return Err(TriggerError::Failed(format!(
                "读取定时任务最新状态失败：{e}"
            )))
        }
    };

    // ① 上一次的同一任务还在跑 → 跳过（不排队、不叠加）。判据在重读后的 last_run_id 上，
    //    不在会话上：本次要新建的会话必然空闲，拿它判忙永远判不出东西。
    if previous_trigger_still_running(state, &fresh)? {
        return Err(TriggerError::Busy(
            "上一次的同一任务还在跑，本次跳过（不排队、不叠加）".to_string(),
        ));
    }
    // ② 每次触发都新建一条会话：旧会话保留为历史，不再往后写。
    let session_id = create_session_for_trigger(state, &fresh)?;
    let run = match state
        .runs
        .create_with_images(&session_id, &fresh.prompt, None)
    {
        Ok(r) => r,
        Err(e) if e.is::<crate::platform::db::SessionBusy>() => {
            // 刚建出的会话理论上不可能有别的活跃 run；真撞上说明有并发者抢先用了同一会话。
            drop_fresh_session(state, &session_id);
            return Err(TriggerError::Busy(
                "上一次的同一任务还在跑，本次跳过（不排队、不叠加）".to_string(),
            ));
        }
        Err(e) if e.is::<crate::platform::db::SessionGone>() => {
            return Err(TriggerError::Failed(format!(
                "定时任务刚新建的会话在写入前消失了：{e}"
            )))
        }
        Err(e) => {
            drop_fresh_session(state, &session_id);
            return Err(TriggerError::Failed(format!("创建任务失败：{e}")));
        }
    };
    if !state.runs.spawn_run(&run.id) {
        // 装配不完整（启动回调没登记）：任务已入库但没人跑。如实留痕，
        // 它停在 pending，下一次进程重启的恢复调度会捡起它。
        return Err(TriggerError::Failed(
            "任务已入库但未能启动（宿主装配不完整）：它会停在 pending，重启后的恢复调度会捡起它"
                .to_string(),
        ));
    }
    // ③ 记账与建 run 同处临界区：返回 Ok 之前 last_run_id 必须已落库（否则下一个并发触发
    //    仍看到旧值）。写回排期用重读后的 fresh 值（`None` 时也不碰旧快照的 next_run_at）。
    let next = next_run_at.unwrap_or(fresh.next_run_at);
    if let Err(e) = state.db.record_schedule_fired(
        &fresh.id,
        crate::platform::clock::unix_secs(),
        next,
        &session_id,
        &run.id,
    ) {
        // run 已经跑起来了，只是记账失败：如实报，但**不**把本次触发报成失败。
        tracing::warn!(schedule = %fresh.id, "记录定时任务触发结果失败: {e:#}");
    }
    tracing::info!(
        schedule = %fresh.id,
        session = %session_id,
        run = %run.id,
        "定时任务已触发"
    );
    Ok((session_id, run.id))
}

/// 跑一轮到点检查：逐条独立成败，最后汇总。
///
/// 返回读数只用于日志（`fired=0` 且没有跳过/失败时由调用方静默）。
pub fn run_due(state: &SharedState) -> RoundReport {
    let now = crate::platform::clock::unix_secs();
    let due = match state.db.due_scheduled_tasks(now, MAX_TRIGGER_PER_ROUND) {
        Ok(v) => v,
        // 读失败不得中止常驻循环（下一轮自会重试），但要留痕：这一轮一条都不会触发。
        Err(e) => {
            tracing::warn!("定时任务：读取到点任务失败（本轮不触发，下轮重试）: {e:#}");
            return RoundReport::default();
        }
    };
    let mut report = RoundReport::default();
    for task in due {
        // ① 先算下一次：无论本次成败都要往前推进，否则同一行会被每一轮重复捡起。
        let next = match next_run_at(&task.kind, &task.spec, now) {
            Ok(n) => n,
            Err(e) => {
                // 排期已不可用（手改过库 / 旧形态）：停用并留痕。继续按旧排期转圈
                // 只会每 20 秒失败一次，而界面上只会看到「跑过了」。
                let reason = format!("排期无法解析，已自动停用：{e}");
                tracing::error!(schedule = %task.id, "{reason}");
                if let Err(e) = state.db.disable_scheduled_task(&task.id, &reason) {
                    tracing::warn!(schedule = %task.id, "停用排期损坏的定时任务失败: {e:#}");
                }
                report.disabled += 1;
                continue;
            }
        };
        match trigger(state, &task, Some(next)) {
            Ok(_) => {
                // 记账（record_schedule_fired）已下沉到 trigger 临界区内完成。
                report.fired += 1;
            }
            Err(TriggerError::Busy(why)) => {
                if let Err(e) = state.db.record_schedule_skip(&task.id, now, next, &why) {
                    tracing::warn!(schedule = %task.id, "记录定时任务跳过结果失败: {e:#}");
                }
                report.skipped += 1;
            }
            Err(TriggerError::NotFound(why)) => {
                // 任务在「列到点」与「锁内重读」之间被删了：这一行已经不在——不必也不该
                // 记失败（`record_schedule_failure` 会因行已删而失败，多留一条误导的 warn）。
                tracing::info!(schedule = %task.id, "{why}，本轮略过");
            }
            Err(TriggerError::Failed(why)) => {
                tracing::error!(schedule = %task.id, "定时任务触发失败: {why}");
                if let Err(e) = state.db.record_schedule_failure(&task.id, next, &why) {
                    tracing::warn!(schedule = %task.id, "记录定时任务失败原因时出错: {e:#}");
                }
                report.failed += 1;
            }
        }
    }
    report
}

/// 新建一条定时任务（已校验的草稿 → 入库），返回落库后的行。
pub fn create(db: &Db, norm: &Normalized) -> anyhow::Result<ScheduledTask> {
    db.insert_scheduled_task(
        &NewScheduledTask {
            title: norm.title.clone(),
            cwd: norm.cwd.clone(),
            prompt: norm.prompt.clone(),
            kind: norm.kind.clone(),
            spec: norm.spec.clone(),
            enabled: norm.enabled,
            next_run_at: norm.next_run_at,
        },
        MAX_SCHEDULES,
    )
}

/// 由一次提交算出要写进库的补丁（`spec` / `kind` / `enabled` 变化会重算 `next_run_at`）。
pub fn patch_of(norm: &Normalized) -> ScheduledTaskPatch {
    ScheduledTaskPatch {
        title: Some(norm.title.clone()),
        cwd: Some(norm.cwd.clone()),
        prompt: Some(norm.prompt.clone()),
        kind: Some(norm.kind.clone()),
        spec: Some(norm.spec.clone()),
        enabled: Some(norm.enabled),
        next_run_at: Some(norm.next_run_at),
    }
}

#[cfg(test)]
mod tests;
