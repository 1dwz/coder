//! 子代理分发与执行（**实验性**）：把一件自包含的任务派给一个独立会话里的子代理，
//! 拿到它的结论，或者让它自己跑完再回注。
//!
//! # 形态（为什么是「独立会话 + 普通 run」）
//!
//! 子代理不是第二套执行器：它是**一个普通会话里的一次普通 run**。
//! `sessions.parent_session_id` 回指派发者，run 走 [`crate::agent::spawn_run`]，
//! 于是 panic 兜底、终态摘要（`run_events` 恒为 1 行 `outcome`）、`done` 的两个来源、
//! 取消语义全部与主任务**同一份实现**——没有「第二套生命周期」可漂移。
//!
//! 不能把子代理塞进父会话：`idx_runs_one_active`（`runs` 的部分唯一索引）把
//! 「每会话至多一个活跃 run」写死在库里，同会话再开一个会被数据库直接拒绝。
//! 所以「必须有自己的会话」是约束，不是偏好。
//!
//! # 四个出口，结论只能交付一次
//!
//! | 出口 | 谁触发 | 判据 |
//! |---|---|---|
//! | `wait_subagent` 的工具结果 | 模型主动等 | 认领成功者交付 |
//! | 终态回注成 `messages.kind = subagent_result` | 子代理跑完、没人等 | 认领成功者交付 |
//! | 维护轮自愈（[`heal_undelivered`]） | 终态了但两个出口都没跑过 | 认领成功者交付 |
//! | 右栏「子代理」读数 | 用户在界面看 | **只读投影，不参与交付**（可随时重拉） |
//!
//! 认领裁定住在库里（[`Db::claim_subagent_delivery`]）而不是内存：本仓每次部署都会重启进程，
//! 内存标记一重启就清零，症状是同一份结论在历史里出现两遍。
//!
//! **第三行不是冗余**：写终态的路径有六条，而回注入口只挂在 `finalize_run` 那一处（panic 兜底、
//! 首轮 user 消息落库失败、重启恢复的 `cancelled`/`interrupted`、无活跃 entry 的取消、
//! `spawn_run` 回调未登记）。那些路径上子代理的结论会**静默丢掉**——没有消息、没有日志。
//! 所以“终态 + 无认领”被当成一份待办清单交给维护轮，判据只此一处。
//!
//! # 上限（实验性功能的代价必须可算）
//!
//! - **并发**：每个父会话同时最多 [`MAX_CHILDREN`] 个子代理在跑；
//! - **深度**：子代理不得再派（[`MAX_DEPTH`] = 1），且下发侧不给它这两个工具；
//! - **任务正文**：[`MAX_TASK_BYTES`]（超长正文是「把整段对话转发给子代理」的信号，
//!   而子代理本来就看不到父会话的历史）；
//! - **等待**：默认 [`WAIT_DEFAULT_SECS`]、上限 [`WAIT_MAX_SECS`]，与 `wait_task` 同一口径
//!   （超时返回进展读数并交回控制权，**不是**错误）。

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::db::Session;
use crate::state::SharedState;

/// 派发工具名。
pub const DISPATCH_TOOL: &str = "dispatch_subagent";
/// 等待工具名。
pub const WAIT_TOOL: &str = "wait_subagent";

/// 每个父会话**同时在跑**（`pending`/`running`）的子代理上限。
///
/// 取 4：一个父任务真会并行的是「几个互不依赖的调查」，再多就说明该串行化或拆成多个会话；
/// 而每个子代理都是一个独立的 run + LLM 调用配额，无上限等于让一次任务炸开成 N 个上游请求。
pub const MAX_CHILDREN: i64 = 4;

/// 允许的最大深度：`1` = 主会话能派，子代理不能再派。
pub const MAX_DEPTH: u8 = 1;

/// 单次派发的任务正文上限（字节）。
///
/// 子代理**看不到父会话的历史**，任务正文必须自包含；而超过这个长度通常意味着模型在
/// 「转发整段对话」而不是「描述一件可交付的活」——转发不但贵，还会把父会话的结论
/// 先告诉子代理，让它的结论变成回声。
pub const MAX_TASK_BYTES: usize = 8000;

/// `wait_subagent` 的缺省等待上限（秒）。与 `wait_task` 同一口径（120s）。
pub const WAIT_DEFAULT_SECS: u64 = 120;

/// `wait_subagent` 允许请求的最大等待（秒）：超过即夹到它，不报错。
pub const WAIT_MAX_SECS: u64 = 900;

/// 结论正文进入回注消息 / 工具结果时的字符上限（尾部优先：结论在最后）。
const SUMMARY_MAX_CHARS: usize = 4000;

/// 子代理会话标题的字符上限（标题只是侧栏/面板里的一行）。
const TITLE_MAX_CHARS: usize = 40;

/// 等待轮询的初始间隔（毫秒）。
const POLL_START_MS: u64 = 400;
/// 等待轮询的间隔上限（毫秒）：指数退避封顶，避免长等待变成高频查库。
const POLL_MAX_MS: u64 = 5_000;

/// 维护轮一次最多补交付几条子代理结论。
///
/// 有界不是为了省事：一轮维护的最坏耗时必须远小于心跳窗口（`boot` 的
/// `MAINTENANCE_INTERVAL_SECS × 3`），而每次补交付都会回注一条消息、必要时开一轮新任务。
/// 取 8：正常形态下这个队列本来就是空的，只有重启/panic 残留时才会一次冒出几条。
pub const HEAL_BATCH: usize = 8;

// ---------------------------------------------------------------- 工具定义

/// 两个子代理工具的定义（由 `tool_assembly::append_subagent_defs` 条件性追加）。
pub fn tool_defs() -> Vec<crate::contracts::ToolDef> {
    use crate::tool_schema::{params_object, string};
    let max_chars = MAX_TASK_BYTES;
    vec![
        crate::contracts::ToolDef {
            name: DISPATCH_TOOL.into(),
            description: format!(
                "把一个**自包含**的任务派给子代理，它在一个独立会话里自己跑（有完整的工具与\
                 上下文），本调用立刻返回它的会话 id 与 run id。\
                 子代理**看不到本次对话**：task 必须写清目标、范围、验收标准，以及做完要汇报什么。\
                 结果有两条路回来：本任务里调 wait_subagent 直接拿，或者它跑完时自动回注一条\
                 「子代理交付」消息（两条只会发生一条）。\
                 适合：互不依赖、可以并行的调查/实现/核对；不适合：需要本次对话上下文才能做的判断、\
                 一步就能做完的事、以及需要用户拍板的事（子代理没有提问通道）。\
                 可选 `role` 决定子代理的身份（缺省 = 通用执行者）：需要「先定方案」就派 architect，\
                 需要第二双眼睛就派 reviewer，需要外部取证就派 researcher。\
                 每个会话同时最多 {MAX_CHILDREN} 个在跑；子代理不能再派子代理。",
                MAX_CHILDREN = MAX_CHILDREN
            ),
            parameters: params_object(&[
                (
                    "task",
                    string().desc(&format!(
                        "自包含的任务正文（≤{max_chars} 字节）：目标、范围、约束、完成判据、\
                         要汇报什么。不要贴整段对话。"
                    )),
                    true,
                ),
                (
                    "title",
                    string().desc(&format!(
                        "可选。给这次派发起一个短名字（≤{TITLE_MAX_CHARS} 字），\
                         它成为子代理会话的标题，也出现在右栏「子代理」里。省略时取 task 开头。"
                    )),
                    false,
                ),
                (
                    "role",
                    // 这里**不列具体 id**：工具定义的 JSON 每轮都进请求前缀，写成「当前可派发
                    // 的 id 列表」会让它随角色目录变动而变，击穿上游前缀缓存。清单在
                    // `<capabilities>` 的「可派发的角色」段里（那一段只在能派发的会话里出现）。
                    string().desc(
                        "可选。子代理的身份，缺省 = 通用执行者（worker）。\
                         需要「先定方案再动手」用 architect；需要只读审查、拿一份「会在哪里坏」\
                         用 reviewer；需要外部检索与取证用 researcher；需要它再拆一层用 orchestrator。\
                         可选 id 见 system 的「可派发的角色」段；未知 id 会返回错误并列出可选项。",
                    ),
                    false,
                ),
            ]),
        },
        crate::contracts::ToolDef {
            name: WAIT_TOOL.into(),
            description: format!(
                "等一个已派发的子代理跑完，拿回它的结论。\
                 默认只等 {WAIT_DEFAULT_SECS} 秒（最多 {WAIT_MAX_SECS}）：超时**不是失败**，\
                 它返回「还在跑」的进展读数并把控制权交回你——可以继续做别的，稍后再等一次，\
                 或者先结束本轮（它跑完会自动回注一条「子代理交付」消息）。\
                 同一个子代理的结论只会交付一次：已经交付过再等，会如实告诉你它交过了。",
                WAIT_DEFAULT_SECS = WAIT_DEFAULT_SECS,
                WAIT_MAX_SECS = WAIT_MAX_SECS
            ),
            parameters: params_object(&[
                (
                    "subagent",
                    string().desc(
                        "dispatch_subagent 返回的 subagent_session_id 或 run_id（两者都认）。",
                    ),
                    true,
                ),
                (
                    "timeout_secs",
                    string().desc(&format!(
                        "可选。本次最多等多少秒（缺省 {WAIT_DEFAULT_SECS}，上限 {WAIT_MAX_SECS}）。"
                    )),
                    false,
                ),
            ]),
        },
    ]
}

// ---------------------------------------------------------------- 判据

/// 本会话是不是子代理会话（`parent_session_id` 非空）。读不出来按「不是」处理并告警。
///
/// 读失败按 `false`（= 允许派发）是刻意的：把一次 DB 抖动升级成「这个会话不能派子代理」
/// 会让模型在一个正常会话里收到一个无法解释的拒绝；而真正的闸门（并发数、深度传递）
/// 各自还有一层判据。
pub fn is_subagent_session(db: &crate::db::Db, session_id: &str) -> bool {
    match db.get_session(session_id) {
        Ok(Some(s)) => s.parent_session_id.is_some(),
        Ok(None) => false,
        Err(e) => {
            tracing::warn!(session = %session_id, "判断子代理会话时读取会话失败（按否处理）: {e:#}");
            false
        }
    }
}

/// 派发闸门：本会话允许派子代理。
pub fn can_dispatch(db: &crate::db::Db, session_id: &str) -> bool {
    !is_subagent_session(db, session_id)
}

// ---------------------------------------------------------------- 派发

/// 派发一次子代理任务。返回给模型的工具结果。
///
/// `depth` 是本会话的层级（0 = 主会话）：由 [`crate::tools::ToolContext::subagent_depth`]
/// 带外传入，判据只在 [`MAX_DEPTH`] 一处。
pub fn dispatch(state: &SharedState, parent_session: &str, depth: u8, args: &Value) -> Value {
    if depth >= MAX_DEPTH {
        return json!({
            "ok": false,
            "error": format!(
                "子代理不能再派子代理（深度上限 {MAX_DEPTH}）。请自己把这件事做完，\
                 或者把要拆的活写进汇报里让派发者去拆。"
            ),
        });
    }
    let task = args
        .get("task")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if task.is_empty() {
        return json!({ "ok": false, "error": "task 不能为空：子代理看不到本次对话，任务必须写全" });
    }
    if task.len() > MAX_TASK_BYTES {
        return json!({
            "ok": false,
            "error": format!(
                "task 超过 {MAX_TASK_BYTES} 字节（当前 {}）：请只写目标、范围、约束与完成判据，\
                 不要把整段对话贴进去",
                task.len()
            ),
        });
    }
    let Some(parent) = (match state.db.get_session(parent_session) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(session = %parent_session, "派发子代理前读取父会话失败: {e:#}");
            None
        }
    }) else {
        return json!({ "ok": false, "error": "派发者会话不存在（可能已被删除）" });
    };
    // 并发闸门：数的是**正在跑**的子代理，不是历史条数（跑完的与会话同寿，不该挡住新的）。
    match state.db.count_active_children(parent_session) {
        Ok(n) if n >= MAX_CHILDREN => {
            return json!({
                "ok": false,
                "error": format!(
                    "同时最多 {MAX_CHILDREN} 个子代理在跑（当前 {n}）。先 wait_subagent 收掉一个，\
                     或者自己把这件事做完。"
                ),
            });
        }
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(session = %parent_session, "统计活跃子代理失败，按未超限继续: {e:#}");
        }
    }
    // 角色：未指定 = 内置默认（`worker`）。
    //
    // 为什么不「继承父会话角色」（2026-12 拍板项）：入口角色只有通用执行者与编排者，
    // 继承会让「编排者派出的子代理也自以为在编排」——它会再拆任务、再派子代理，
    // 而 `MAX_DEPTH` 只能拦住第二轮。专业角色必须显式指定。
    let role = match args
        .get("role")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => crate::roles::DEFAULT_ID.to_string(),
        Some(id) => {
            if !crate::roles::exists(id) {
                // **不静默回落**：回落会让「我选了 X」在子代理那侧变成另一个身份，
                // 而调用方以为派给了审查员。错误里列出可选 id（模型拿不到清单就无法改正）。
                let ids: Vec<String> = crate::roles::list().into_iter().map(|r| r.id).collect();
                return json!({
                    "ok": false,
                    "error": format!(
                        "角色 `{id}` 不存在。可选：{}",
                        ids.join(" / ")
                    ),
                });
            }
            id.to_string()
        }
    };
    let titled = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let title = if titled.is_empty() {
        title_from_task(task)
    } else {
        clip_chars(titled, TITLE_MAX_CHARS)
    };
    // 子代理与父代理在**同一个工作区**：允许模型指定别的目录等于给它一个越出授权的写入面。
    let child = match state
        .db
        .create_subagent_session(parent_session, &parent.cwd, &title)
    {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(session = %parent_session, "创建子代理会话失败: {e:#}");
            return json!({ "ok": false, "error": format!("创建子代理会话失败: {e}") });
        }
    };
    // **先钉住身份，再建任务**：子代理的第一轮 system 就是按这个角色构建的；
    // 顺序反了会在绑定失败时留下一个 pending run（重启后被恢复调度捡起时会以
    // 全局默认身份跑）。
    //
    // 写绑定的副作用归调用方（不塞进 `Db::create_subagent_session`）：`db` 是基础层，
    // 让持久层去调 `session_roles`（领域层）会把拓扑反过来（`archEdges` 的 `db` 禁止项）。
    //
    // `worker` 存**空串**（`None`）：空串 = 「明确使用内置默认、不跟随后来的全局变化」，
    // 与「没有绑定行（跟随全局）」是两种状态（见 `session_roles` 模块文档）。
    let bind = if role == crate::roles::DEFAULT_ID {
        None
    } else {
        Some(role.as_str())
    };
    if let Err(e) = crate::session_roles::set(&state.db, &child.id, bind) {
        // 绑不上就**不建任务**：那样子代理会以全局默认身份跑，而调用方以为派给了指定角色。
        // 会话已在库里（对用户可见、可删），如实报错。
        tracing::error!(child = %child.id, role = %role, "子代理角色绑定失败: {e:#}");
        return json!({
            "ok": false,
            "error": format!("子代理角色绑定失败（已建会话 {}，未启动）: {e}", child.id),
        });
    }
    let run = match state.runs.create_with_images(&child.id, task, None) {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(session = %parent_session, child = %child.id, "创建子代理任务失败: {e:#}");
            // 会话已建出来但任务没起来：如实报错并把会话留着（用户能在右栏看到它、删掉它），
            // 不悄悄删——删了就没有任何痕迹说明「派发失败过」。
            return json!({ "ok": false, "error": format!("创建子代理任务失败: {e}") });
        }
    };
    // 启动前再补一行日志：角色绑定是「我选了 X，实际是谁」的唯一凭据。
    tracing::debug!(child = %child.id, role = %role, "子代理已绑定角色");
    tracing::info!(
        parent = %parent_session,
        child = %child.id,
        run = %run.id,
        "已派发子代理"
    );
    // **必须走 `RunManager::spawn_run`**（它登记的实现就是 `agent::spawn_run`，带 panic 兜底）：
    // 裸 `tokio::spawn` 下子代理 panic 后 `finalize_run` 不会执行，该子会话的
    // `idx_runs_one_active` 会永久拦住它后续的每一次派发。
    //
    // 为什么经 `RunManager` 而不直接调 `crate::agent::spawn_run`：`agent` 已经依赖本模块
    // （工具轮分发 / 工具装配 / 终态回注三处），反向直接调用会让 `agent ⇄ subagent` 成环
    // （`archAcyclic.test.mjs` 的红线）。依赖倒置是那个门禁给出的第二条修法。
    if !state.runs.spawn_run(&run.id) {
        // 装配不完整（启动回调没登记）：任务已入库但没人跑。**如实说**，不要回报「已派发」——
        // 用户会以为它在跑，而恢复调度要等下一次进程重启才会捡起它。
        tracing::error!(run = %run.id, "run 启动回调未登记（装配不完整），子代理未启动");
        return json!({
            "ok": false,
            "error": "子代理任务已入库但未能启动（宿主装配不完整，宿主日志有记录）：\
                      它会停在 pending，重启后的恢复调度会捡起它",
            "subagent": {
                "session_id": child.id,
                "run_id": run.id,
                "title": title,
                "status": run.status,
            },
        });
    }
    json!({
        "ok": true,
        "output": format!(
            "已派发子代理「{title}」（会话 {}，任务 {}）。它现在独立在跑：\
             要拿结论就调 wait_subagent(subagent=\"{}\")，不等它就先把本轮做完——\
             跑完会回注一条「子代理交付」消息。",
            child.id, run.id, child.id
        ),
        "subagent": {
            "session_id": child.id,
            "run_id": run.id,
            "title": title,
            "status": run.status,
        },
    })
}

/// 从任务正文取一个短标题（首行、去空白、截断）。
fn title_from_task(task: &str) -> String {
    let first = task
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("子代理任务");
    let t = first.trim().trim_start_matches(['#', '-', '*', ' ']).trim();
    let base = if t.is_empty() { "子代理任务" } else { t };
    format!("子代理 · {}", clip_chars(base, TITLE_MAX_CHARS))
}

// ---------------------------------------------------------------- 等待

/// 有界等待一个子代理的结论。
///
/// **超时不是失败**：它返回 `running: true` 与进展读数，控制权交回模型——与 `wait_task`
/// 同一语义（见 `.coder/memory/后台任务计时契约.md`）。把它写成 `ok:false` 会诱导模型
/// 反复重试同一个等待，而真实的处置是「先做别的」。
pub async fn wait(state: &SharedState, parent_session: &str, args: &Value) -> Value {
    let target = args
        .get("subagent")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if target.is_empty() {
        return json!({
            "ok": false,
            "error": "subagent 不能为空：给 dispatch_subagent 返回的 subagent_session_id 或 run_id",
        });
    }
    let (child, run_id) = match resolve_target(state, parent_session, target) {
        Ok(Some(x)) => x,
        Ok(None) => {
            return json!({
                "ok": false,
                "error": format!(
                    "没找到子代理 {target}：它必须是由本会话派出的（别的会话的子代理看不到）"
                ),
            })
        }
        Err(e) => {
            tracing::warn!(target, "解析子代理目标失败: {e:#}");
            return json!({ "ok": false, "error": format!("读取子代理失败: {e}") });
        }
    };
    let timeout = requested_timeout(args);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let mut interval = POLL_START_MS;
    loop {
        let run = match state.db.get_run(&run_id) {
            Ok(Some(r)) => r,
            Ok(None) => {
                return json!({
                    "ok": false,
                    "error": format!("子代理的任务 {run_id} 已不存在（会话可能被删了）"),
                })
            }
            Err(e) => {
                tracing::warn!(run = %run_id, "等待子代理时读取任务失败: {e:#}");
                return json!({ "ok": false, "error": format!("读取子代理任务失败: {e}") });
            }
        };
        if is_terminal(&run.status) {
            return deliver(state, parent_session, &child, &run);
        }
        if Instant::now() >= deadline {
            return json!({
                "ok": true,
                "running": true,
                "waited_secs": timeout,
                "output": format!(
                    "子代理「{}」还在跑（已等 {timeout} 秒，当前状态 {}）。\
                     这不是失败：可以继续做别的，稍后再调 wait_subagent；\
                     或者先把本轮做完，它跑完会回注一条「子代理交付」消息。",
                    child.title, run.status
                ),
                "subagent": {
                    "session_id": child.id,
                    "run_id": run_id,
                    "title": child.title,
                    "status": run.status,
                },
            });
        }
        tokio::time::sleep(Duration::from_millis(interval)).await;
        interval = (interval * 2).min(POLL_MAX_MS);
    }
}

/// 把 `subagent` 参数解析成 `(子会话, run_id)`。
///
/// 两种输入都认（会话 id / run id）：模型手上可能只有其中一个，而让它在两个键之间
/// 猜「这里该填哪个」是白丢一轮。两者都必须属于 `parent_session`——否则一个会话就能
/// 读到别人的子代理结论。
fn resolve_target(
    state: &SharedState,
    parent_session: &str,
    target: &str,
) -> anyhow::Result<Option<(Session, String)>> {
    // 先按 run id 认：`runs.id` 全局唯一，命中即确定。
    if let Some(run) = state.db.get_run(target)? {
        let Some(child) = state.db.get_session(&run.session_id)? else {
            return Ok(None);
        };
        if child.parent_session_id.as_deref() != Some(parent_session) {
            return Ok(None);
        }
        return Ok(Some((child, run.id)));
    }
    // 再按会话 id 认，取其最新一条 run。
    let Some(child) = state.db.get_session(target)? else {
        return Ok(None);
    };
    if child.parent_session_id.as_deref() != Some(parent_session) {
        return Ok(None);
    }
    let Some(run) = state.db.latest_run(&child.id)? else {
        return Ok(None);
    };
    Ok(Some((child, run.id)))
}

/// 等到的终态：认领并交付；已被别的出口交付过就如实说出来。
fn deliver(
    state: &SharedState,
    parent_session: &str,
    child: &Session,
    run: &crate::db::Run,
) -> Value {
    let run_id = run.id.as_str();
    let status = run.status.as_str();
    match state.db.claim_subagent_delivery(run_id, "tool") {
        Ok(true) => {}
        Ok(false) => {
            return json!({
                "ok": true,
                "already_delivered": true,
                "output": format!(
                    "子代理「{}」的结论已经交付过了（跑完时回注过一条「子代理交付」消息，\
                     内容在那里）。它的会话 {} 仍可打开看完整过程。",
                    child.title, child.id
                ),
                "subagent": { "session_id": child.id, "run_id": run_id, "status": status },
            })
        }
        Err(e) => {
            tracing::error!(run = %run_id, "认领子代理交付失败: {e:#}");
            return json!({ "ok": false, "error": format!("认领子代理结论失败: {e}") });
        }
    }
    let summary = state.db.subagent_summary(&child.id).unwrap_or_else(|e| {
        tracing::warn!(child = %child.id, "读取子代理结论失败: {e:#}");
        None
    });
    let conclusion = child_conclusion(state, &child.id);
    let text = render_result_text(
        child,
        run_id,
        status,
        summary.as_deref(),
        conclusion.as_deref(),
        run.error.as_deref(),
    );
    tracing::info!(
        parent = %parent_session,
        child = %child.id,
        run = %run_id,
        status,
        "子代理结论已由 wait_subagent 交付"
    );
    json!({
        "ok": status == "done",
        "output": text,
        "subagent": {
            "session_id": child.id,
            "run_id": run_id,
            "title": child.title,
            "status": status,
        },
    })
}

/// 读取 `timeout_secs`：非数字/0 走缺省，超过上限即夹到上限（不报错——夹上限是保护，
/// 而「多要了几秒」不值得占用一轮工具调用去纠正）。
fn requested_timeout(args: &Value) -> u64 {
    let raw = args.get("timeout_secs").and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
    });
    match raw {
        Some(n) if n > 0 => n.min(WAIT_MAX_SECS),
        _ => WAIT_DEFAULT_SECS,
    }
}

/// 终态取值与 `runs.status` 同一集合（见 `.coder/memory/agent-任务生命周期.md`）。
fn is_terminal(status: &str) -> bool {
    matches!(status, "done" | "error" | "cancelled" | "interrupted")
}

// ---------------------------------------------------------------- 终态回注

/// 子代理 run 收尾后的回注入口（由 `agent::finalize_run` 在**终态落库之后**调用）。
///
/// 返回 `true` = 本次**真的交付了**（认领成功且已投递）。
///
/// 三件事按顺序，缺一即错：
/// ① 只处理子代理会话（普通会话的 run 结束与这里无关）；
/// ② 父会话必须仍存在——删会话是异步的，用户可能在子代理跑的过程中删掉它。
///    此时**安静**记日志，不报错、不把父会话重建出来（与后台任务回注同一取向）；
/// ③ **先认领再投递**：裁剪权在库里（[`Db::claim_subagent_delivery`]），
///    `wait_subagent` 已经交付过的那一份不会再出现在历史里。
///
/// 返回值的用途：维护轮的自愈（[`heal_undelivered`]）要如实报出「本轮补了几条」，
/// 而不是「扫到了几条」——后者在父会话已删时会把 0 交付报成正数。
pub fn on_child_finished(
    state: &SharedState,
    child_session: &str,
    run_id: &str,
    status: &str,
    error: Option<&str>,
) -> bool {
    let child = match state.db.get_session(child_session) {
        Ok(Some(s)) => s,
        Ok(None) => return false,
        Err(e) => {
            tracing::warn!(child = %child_session, "回注子代理结论前读取会话失败: {e:#}");
            return false;
        }
    };
    let Some(parent_id) = child.parent_session_id.clone() else {
        return false; // 普通会话：不是子代理
    };
    match state.db.get_session(&parent_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            tracing::info!(
                child = %child_session,
                parent = %parent_id,
                "子代理已结束，但它的派发会话已被删除，结论不再回注"
            );
            return false;
        }
        Err(e) => {
            tracing::warn!(parent = %parent_id, "回注子代理结论前读取父会话失败: {e:#}");
            return false;
        }
    }
    match state.db.claim_subagent_delivery(run_id, "inject") {
        Ok(true) => {}
        Ok(false) => return false, // 已由 `wait_subagent` 交付
        Err(e) => {
            tracing::error!(run = %run_id, "认领子代理回注失败（本次不回注）: {e:#}");
            return false;
        }
    }
    let summary = state.db.subagent_summary(&child.id).unwrap_or_else(|e| {
        tracing::warn!(child = %child.id, "读取子代理结论失败: {e:#}");
        None
    });
    let conclusion = child_conclusion(state, &child.id);
    let text = render_result_text(
        &child,
        run_id,
        status,
        summary.as_deref(),
        conclusion.as_deref(),
        error,
    );
    let delivered = crate::background_inject::inject(
        state,
        &parent_id,
        crate::db::SUBAGENT_RESULT_MESSAGE_KIND,
        &text,
        &format!("子代理 {run_id}"),
    );
    if !delivered {
        // 投递失败（落库失败 / 会话刚好被删 / DB 故障）：**必须撤销认领**——
        // 否则自愈轮把这条当成已交付，结论永久丢且读数报成功。
        // 撤不掉就只能如实记 error：这条结论此后不会再被自愈轮看到。
        if let Err(e) = state.db.release_subagent_delivery(run_id) {
            tracing::error!(
                run = %run_id,
                "子代理结论投递失败，且撤销认领也失败（本结论已丢失）: {e:#}"
            );
        } else {
            tracing::warn!(run = %run_id, "子代理结论投递失败，已撤销认领交由维护轮重试");
        }
    }
    delivered
}

/// 维护轮的自愈：把「已终态但从未交付」的子代理结论补回派发者。
///
/// # 为什么需要它（真实缺口，2026-12 审计）
///
/// 回注入口 [`on_child_finished`] 只有一个调用点：`agent::finalize_run`。但写终态的路径
/// 不止一条，其余六条全部绕开它——panic 兜底、首轮 user 消息落库失败、重启恢复的
/// `cancelled` 与 `interrupted`、无活跃 entry 时的取消、`spawn_run` 回调未登记。那些路径上
/// 子代理的结论**永远不会**回到派发者，也没有任何日志：用户看到的是「子代理跑完了但父任务
/// 像没发生过」。
///
/// 修法选择：不去每条路径上各接一次（漏一处就再丢一次，而「漏了」在这件事上不可观测），
/// 而是把判据放进库里——「终态 + 没有交付认领」就是一份待办清单，由维护轮凭它补齐。
/// 于是将来再加一条终态路径也不会漏（`.coder/rules/服务器权威.md`）。
///
/// `keep_secs` 必须与交付标记的保留窗口同值（见 [`crate::db::Db::undelivered_subagent_runs`]）：
/// 自愈窗口更宽时，标记回收后会把同一条结论再交付一遍。
///
/// 单轮条数由 [`HEAL_BATCH`] 封顶；读库失败只告警并返回 0（下一轮维护自然重试）。
pub fn heal_undelivered(state: &SharedState, keep_secs: u64) -> usize {
    let rows: Vec<crate::db::UndeliveredChild> = match state
        .db
        .undelivered_subagent_runs(keep_secs as i64, HEAL_BATCH)
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("周期维护：读取未交付的子代理结论失败（下轮重试）: {e:#}");
            return 0;
        }
    };
    let mut delivered = 0usize;
    for row in rows {
        if on_child_finished(
            state,
            &row.child_session,
            &row.run_id,
            &row.status,
            row.error.as_deref(),
        ) {
            delivered += 1;
        } else {
            // 没交付的三种成因都不该静默：父会话已删（拿真实理由）、已被 `wait_subagent`
            // 交付过、认领失败。前两种是正常形态，第三种已在 `on_child_finished` 里记 error。
            tracing::debug!(
                run = %row.run_id,
                child = %row.child_session,
                "自愈：这条子代理结论本轮未交付（父会话已删 / 已由 wait_subagent 交付）"
            );
        }
    }
    if delivered > 0 {
        tracing::info!(count = delivered, "周期维护：补交付未回注的子代理结论");
    }
    delivered
}

// ---------------------------------------------------------------- 服务端读数

/// 某会话派出的子代理清单（`GET /api/sessions/:id/subagents` 的载荷）。
///
/// **全部由服务端算**：状态取 `runs.status`，标题取 `sessions.title`，结论取最后一条
/// assistant 正文。前端只做投影（`.coder/rules/服务器权威.md`）——让浏览器自己拼状态
/// 就会出现「界面说在跑、库里已经结束」的分叉，而两边都不报错。
pub fn list(state: &SharedState, parent_session: &str) -> anyhow::Result<Value> {
    let children = state.db.subagent_children(parent_session)?;
    let mut rows = Vec::with_capacity(children.len());
    let mut active = 0i64;
    for (s, brief) in children {
        let status = brief.as_ref().map(|b| b.status.clone());
        if matches!(status.as_deref(), Some("pending") | Some("running")) {
            active += 1;
        }
        // 结论只给**已终态**的那些：还在跑时那条「最后一条 assistant 正文」是过程稿，
        // 把它当结论展示会让用户读到一个半成品。
        let summary = match status.as_deref() {
            Some("done") | Some("error") | Some("cancelled") | Some("interrupted") => {
                // 结论卡优先（子代理常只调 `finish_task` 交付、不写正文），没有才退回正文。
                child_conclusion(state, &s.id)
                    .or_else(|| {
                        state
                            .db
                            .subagent_summary(&s.id)
                            .ok()
                            .flatten()
                            .map(|t| tail_chars(&t, SUMMARY_MAX_CHARS))
                    })
                    .map(|t| clip_chars(&t, SUMMARY_MAX_CHARS))
            }
            _ => None,
        };
        rows.push(json!({
            "session_id": s.id,
            "title": s.title,
            "created_at": s.created_at,
            "updated_at": s.updated_at,
            "run_id": brief.as_ref().map(|b| b.id.clone()),
            "status": status,
            "phase": brief.as_ref().and_then(|b| b.phase.clone()),
            "summary": summary,
        }));
    }
    Ok(json!({
        "subagents": rows,
        "active": active,
        "limits": { "max_concurrent": MAX_CHILDREN, "max_depth": MAX_DEPTH },
    }))
}

// ---------------------------------------------------------------- 文案

/// 渲染子代理交付文案（回注消息与 `wait_subagent` 的工具结果**共用这一份**）。
///
/// 两处必须同形：同一条结论在「直接读到」与「回注消息里」两种形态下措辞不同，
/// 模型会以为是两件事（历史上后台任务就是这么被读成两份结果的）。
///
/// `conclusion`（结论卡的正文）优先于 `summary`（最后一轮 assistant 正文）：
/// 子代理常常只调 `finish_task` 交付、不写正文，此时结论卡才是它真正的交付物
/// （2026-12 真实任务实测：只搬正文时父代理拿到空结论，只好自己再核对一遍产物）。
fn render_result_text(
    child: &Session,
    run_id: &str,
    status: &str,
    summary: Option<&str>,
    conclusion: Option<&str>,
    error: Option<&str>,
) -> String {
    let mut s = String::new();
    s.push_str(&format!("[子代理结束] {}\n", child.title));
    s.push_str(&format!("状态: {status}\n"));
    s.push_str(&format!("会话: {}（任务 {}）\n", child.id, run_id));
    if let Some(e) = error.filter(|e| !e.trim().is_empty()) {
        s.push_str(&format!("原因: {}\n", e.trim()));
    }
    let body = conclusion
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| clip_chars(t, SUMMARY_MAX_CHARS))
        .or_else(|| {
            summary
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| tail_chars(t, SUMMARY_MAX_CHARS))
        });
    match body {
        Some(t) => {
            s.push_str("结论:\n");
            s.push_str(&t);
            s.push('\n');
        }
        None => s.push_str(
            "结论: （这个子代理既没写正文、也没留下结论卡。它确实跑过——\
             打开它的会话就能看到完整过程与工具流水。）\n",
        ),
    }
    s
}

/// 取子代理的结论卡并渲染成纯文本。
///
/// 读失败或没有卡片都返回 `None`（调用方退回 assistant 正文）：交付文案里出现
/// 「读库失败」这种宿主噪音，对父代理没有任何可操作性。
fn child_conclusion(state: &SharedState, child_session: &str) -> Option<String> {
    match state
        .db
        .last_tool_result(child_session, crate::finish::TOOL_NAME)
    {
        Ok(Some(raw)) => render_finish_blocks(&raw),
        Ok(None) => None,
        Err(e) => {
            tracing::warn!(child = %child_session, "读取子代理结论卡失败: {e:#}");
            None
        }
    }
}

/// 把子代理的**结论卡**（`finish_task` 的 `blocks`）渲染成纯文本。
///
/// 这是「父代理能读到的那一份交付物」：块类型白名单与前端渲染器一致
/// （`text|list|checks|files|kv|table|code|md|note`），**未知类型跳过而不报错**——
/// 结论卡里多一种块不该让整份结论消失。`files` 只给「哪个文件改了多少行」，
/// 路径与行数是父代理判断「要不要自己再核一遍」的唯一依据。
///
/// 解析失败返回 `None`（调用方退回到 assistant 正文），**不返回半截文本**：
/// 半截 JSON 拼进结论里比没有结论更糟。
fn render_finish_blocks(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let blocks = v.get("blocks")?.as_array()?;
    let mut out = String::new();
    for b in blocks {
        let Some(t) = b.get("t").and_then(Value::as_str) else {
            continue;
        };
        let title = b
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match t {
            "text" | "md" => {
                if let Some(v) = b.get("v").and_then(Value::as_str) {
                    push_section(&mut out, title, v);
                }
            }
            "code" => {
                if let Some(v) = b.get("v").and_then(Value::as_str) {
                    push_section(&mut out, title, v);
                }
            }
            "note" => {
                if let Some(v) = b.get("v").and_then(Value::as_str) {
                    push_section(&mut out, title.or(Some("注")), v);
                }
            }
            "list" => {
                let items = b.get("items").and_then(Value::as_array);
                let mut text = String::new();
                for it in items.into_iter().flatten() {
                    if let Some(s) = it.as_str() {
                        text.push_str(&format!("- {s}\n"));
                    }
                }
                if !text.is_empty() {
                    push_section(&mut out, title, text.trim_end());
                }
            }
            "checks" => {
                let mut text = String::new();
                for it in b
                    .get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let label = it.get("label").and_then(Value::as_str).unwrap_or("");
                    let value = it.get("value").and_then(Value::as_str).unwrap_or("");
                    let ok = it.get("ok").and_then(Value::as_bool);
                    let flag = match ok {
                        Some(false) => "（未通过）",
                        _ => "",
                    };
                    text.push_str(&format!("- {label}: {value}{flag}\n"));
                }
                if !text.is_empty() {
                    push_section(&mut out, title.or(Some("验证")), text.trim_end());
                }
            }
            "kv" => {
                let mut text = String::new();
                for it in b
                    .get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let k = it.get("k").and_then(Value::as_str).unwrap_or("");
                    let val = it.get("v").and_then(Value::as_str).unwrap_or("");
                    text.push_str(&format!("- {k}: {val}\n"));
                }
                if !text.is_empty() {
                    push_section(&mut out, title, text.trim_end());
                }
            }
            "files" => {
                let mut text = String::new();
                for it in b
                    .get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let path = it.get("path").and_then(Value::as_str).unwrap_or("");
                    let add = it.get("add").and_then(Value::as_i64).unwrap_or(0);
                    let del = it.get("del").and_then(Value::as_i64).unwrap_or(0);
                    text.push_str(&format!("- {path} (+{add} −{del})\n"));
                }
                if !text.is_empty() {
                    push_section(&mut out, title.or(Some("改动")), text.trim_end());
                }
            }
            "table" => {
                let head = b
                    .get("head")
                    .and_then(Value::as_array)
                    .map(|h| {
                        h.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" | ")
                    })
                    .unwrap_or_default();
                let mut text = String::new();
                if !head.is_empty() {
                    text.push_str(&format!("{head}\n"));
                }
                for row in b
                    .get("rows")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let cells: Vec<&str> = row
                        .as_array()
                        .map(|r| r.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    if !cells.is_empty() {
                        text.push_str(&format!("{}\n", cells.join(" | ")));
                    }
                }
                if !text.is_empty() {
                    push_section(&mut out, title, text.trim_end());
                }
            }
            // 未知块类型：跳过（不在模型可见的交付里制造「未识别的块」噪声）
            _ => {}
        }
    }
    if out.trim().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 追加一节：有标题时先写标题行。
fn push_section(out: &mut String, title: Option<&str>, body: &str) {
    if let Some(t) = title {
        out.push_str(&format!("{t}\n"));
    }
    out.push_str(body);
    out.push('\n');
}

/// 取末尾最多 `max` 个字符（结论在最后；UTF-8 边界安全）。
fn tail_chars(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let skip = n - max;
    let mut out: String = s.chars().skip(skip).collect();
    out.insert_str(0, "…（前段已省略）\n");
    out
}

/// 截断到 `max` 个字符并补省略标记（UTF-8 边界安全）。
fn clip_chars(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests;
