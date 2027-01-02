//! 队友分发与执行：先申请一个常驻队友，再反复派活；队友跑完不会消失，可以续接。
//! 结论可以主动等，也可以在它跑完时回注给父会话。
//!
//! # 形态（为什么是「独立会话 + 普通 run」）
//!
//! 队友不是第二套执行器：它是**一个普通会话里的一次普通 run**。
//! `sessions.parent_session_id` 回指派发者，run 走 [`crate::engine::agent::spawn_run`]，
//! 于是 panic 兜底、终态摘要（`run_events` 恒为 1 行 `outcome`）、`done` 的两个来源、
//! 取消语义全部与主任务**同一份实现**——没有「第二套生命周期」可漂移。
//!
//! 不能把队友塞进父会话：`idx_runs_one_active`（`runs` 的部分唯一索引）把
//! 「每会话至多一个活跃 run」写死在库里，同会话再开一个会被数据库直接拒绝。
//! 所以「必须有自己的会话」是约束，不是偏好。
//!
//! # 四个出口，结论只能交付一次
//!
//! | 出口 | 谁触发 | 判据 |
//! |---|---|---|
//! | `wait_teammate` 的工具结果 | 模型主动等 | 认领成功者交付 |
//! | 终态回注成 `messages.kind = subagent_result` | 队友跑完、没人等 | 认领成功者交付 |
//! | 维护轮自愈（[`heal_undelivered`]） | 终态了但两个出口都没跑过 | 认领成功者交付 |
//! | 右栏「队友」读数 | 用户在界面看 | **只读投影，不参与交付**（可随时重拉） |
//!
//! 认领裁定住在库里（[`Db::claim_subagent_delivery`]）而不是内存：本仓每次部署都会重启进程，
//! 内存标记一重启就清零，症状是同一份结论在历史里出现两遍。
//!
//! **第三行不是冗余**：写终态的路径有六条，而回注入口只挂在 `finalize_run` 那一处（panic 兜底、
//! 首轮 user 消息落库失败、重启恢复的 `cancelled`/`interrupted`、无活跃 entry 的取消、
//! `spawn_run` 回调未登记）。那些路径上队友的结论会**静默丢掉**——没有消息、没有日志。
//! 所以“终态 + 无认领”被当成一份待办清单交给维护轮，判据只此一处。
//!
//! # 上限（团队功能的代价必须可算）
//!
//! - **并发**：每个父会话同时最多 [`MAX_ACTIVE_TEAMMATES`] 个队友在跑；
//! - **名册**：每个父会话最多 [`MAX_TEAMMATES`] 个常驻队友（含空闲）；
//! - **深度**：队友不得再带队（[`MAX_DEPTH`] = 1），且下发侧不给它这六个工具；
//! - **任务正文**：[`MAX_TASK_BYTES`]（超长正文是「把整段对话转发给队友」的信号，
//!   而队友本来就看不到父会话的历史）；
//! - **等待**：默认 [`WAIT_DEFAULT_SECS`]、上限 [`WAIT_MAX_SECS`]；超时返回进展读数并交回控制权，
//!   **不是**错误。省略 `teammate` 时等**任意一个**队友——谁先到终态就立即返回谁。

/// `Instant` / `Duration` 实际只被 `subagent/wait` 的轮询用到，但它经 `use super::*`
/// 从本模块取——留在这一处，两个文件各 import 一遍就会出现「改了一处、另一处没跟上」。
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::platform::db::Session;
use crate::platform::state::SharedState;

mod report;
use report::{child_conclusion, render_result_text, LIST_SUMMARY_MAX_CHARS, SUMMARY_MAX_CHARS};
pub use report::{list, list_for_tool};
/// 队友名字：别名净化、自动号判据与自动编号（从本文件切出，见其模块文档）。
mod name;
/// 队友的**过程读数**（`get_teammate_transcript`）：只读，不参与交付认领。
mod transcript;
pub use transcript::transcript;
use transcript::{TRANSCRIPT_DEFAULT_LINES, TRANSCRIPT_MAX_LINES, TRANSCRIPT_MIN_LINES};
/// `wait_teammate` 的有界等待与交付（从本文件切出，见其模块文档）。
mod wait;
pub use wait::wait;

/// 申请队友工具名。
pub const REQUEST_TOOL: &str = "request_teammate";
/// 给队友派活 / 续接工具名。
pub const ASSIGN_TOOL: &str = "assign_task";
/// 等队友结论工具名。
pub const WAIT_TOOL: &str = "wait_teammate";
/// 队友名册工具名。
pub const LIST_TOOL: &str = "list_teammates";
/// 删除队友工具名。
pub const DISMISS_TOOL: &str = "dismiss_teammate";
/// 读队友某一轮**过程**的工具名（只读；与结论交付互不相干）。
pub const TRANSCRIPT_TOOL: &str = "get_teammate_transcript";

/// 每个父会话**同时在跑**（`pending`/`running`）的队友 run 上限。
///
/// 这是并发上限，不是名册上限：队友不跑时不占名额。取 8，因为 12 核机器上同时跑 8 个
/// 独立模型循环已经会明显挤压本地编译/交互；再多就该串行化或拆成多个父会话。
pub const MAX_ACTIVE_TEAMMATES: i64 = 8;

/// 每个父会话的**常驻队友总数**上限（含空闲）。
///
/// 只限并发不够：模型可以申请一堆空闲队友把会话、绑定与磁盘撑大。16 足够覆盖一次
/// 真实协作的并行面，且删除队友可以立即回收。
pub const MAX_TEAMMATES: i64 = 16;

/// 允许的最大深度：`1` = 主会话能申请/派活，队友不能再带队。
pub const MAX_DEPTH: u8 = 1;

/// 单次派活的任务正文上限（字节）。
///
/// 队友能看到**它自己的**历史，但看不到父会话；首次任务仍必须自包含。续接时可以承接
/// 它上一轮的工作，但超过这个长度通常意味着模型在「转发整段父对话」而不是描述一件活。
pub const MAX_TASK_BYTES: usize = 8000;

/// `wait_teammate` 的缺省等待上限（秒）。
///
/// 取 600s（2026-12 从 120 调大）：等太短会让模型反复调用同一个工具轮询，每次都是一整轮
/// 完整 LLM 请求；一次等够比多轮轮询便宜得多。超时仍**不是**失败（返回进展读数并交回控制权）。
pub const WAIT_DEFAULT_SECS: u64 = 600;

/// `wait_teammate` 允许请求的最大等待（秒）：超过即夹到它，不报错。
pub const WAIT_MAX_SECS: u64 = 1800;

/// 队友名字的最大字符数（`sessions.title` 只是面板里的一行）。
const NAME_MAX_CHARS: usize = 40;

/// 申请回执里 `teammate.can_spawn` 的取值：**这个队友**不能再带队（深度上限 1）。
///
/// 主语是刚建出来的那个队友，**不是申请者会话**：申请者此刻一定还能带队（队友会话根本
/// 不下发 `request_teammate`，还有 [`MAX_DEPTH`] 的 `depth_gate`），把它挂在顶层回执上
/// 会被读成「我这个会话不能再带队」——与事实相反。
///
/// 值恒为 `false`：字段存在的意义是把「别指望队友再拆一层」写成一条机器可读的字段，
/// 而不是让模型从工具描述里自己推。它与 [`NO_SPAWN_NOTE`] 是同一件事实的两种说法
/// （一个给机器读，一个给模型读）。
pub const CAN_SPAWN: bool = false;

/// 申请成功回执末尾的那句（见 [`CAN_SPAWN`]）。
const NO_SPAWN_NOTE: &str =
    "队友会话里不提供队友工具（深度上限 1）：要继续拆的活，让它写进自己的汇报里交回给你。";

/// 等待轮询的初始间隔（毫秒）。
const POLL_START_MS: u64 = 400;
/// 等待轮询的间隔上限（毫秒）：指数退避封顶，避免长等待变成高频查库。
const POLL_MAX_MS: u64 = 5_000;

/// 维护轮一次最多补交付几条队友结论。
pub const HEAL_BATCH: usize = 8;

mod defs;
pub use defs::tool_defs;

/// 一次派活怎么落地：校验 → 定名 → 建/找子会话 → 建 run 并启动 → 组装回执。
mod dispatch;
use dispatch::{
    active_cap, depth_gate, fill_busy_teammate, insert_to_running, latest_run_of,
    request_teammate_json, resolve_teammate, start_task, task_arg, teammate_json, teammate_name,
    ALIAS_MAX, ALIAS_MIN,
};

// ---------------------------------------------------------------- 判据

/// 本会话是不是队友会话（`parent_session_id` 非空）。读不出来按「不是」处理并告警。
///
/// 读失败按 `false`（= 允许派发）是刻意的：把一次 DB 抖动升级成「这个会话不能派队友」
/// 会让模型在一个正常会话里收到一个无法解释的拒绝；而真正的闸门（并发数、深度传递）
/// 各自还有一层判据。
pub fn is_subagent_session(db: &crate::platform::db::Db, session_id: &str) -> bool {
    match db.get_session(session_id) {
        Ok(Some(s)) => s.parent_session_id.is_some(),
        Ok(None) => false,
        Err(e) => {
            tracing::warn!(session = %session_id, "判断队友会话时读取会话失败（按否处理）: {e:#}");
            false
        }
    }
}

/// 派发闸门：本会话允许派队友。
pub fn can_dispatch(db: &crate::platform::db::Db, session_id: &str) -> bool {
    !is_subagent_session(db, session_id)
}

// ---------------------------------------------------------------- 派发

/// 收回「申请队友时刚建出、但尚未启动任何 run」的空子会话及其绑定。
///
/// 不收回的后果：它会计入 `MAX_TEAMMATES` 名册、占满后无法再申请，且模型拿不到
/// 该会话 id 无法自行 `dismiss_teammate` 清理。
fn drop_fresh_teammate(state: &SharedState, child_id: &str) {
    match state.db.delete_session(child_id) {
        Ok(()) => {
            if let Err(e) = crate::config::session_roles::remove(&state.db, child_id) {
                tracing::warn!(child = %child_id, "收回未启动队友会话后清理角色绑定失败: {e:#}");
            }
            if let Err(e) = crate::config::session_models::remove(&state.db, child_id) {
                tracing::warn!(child = %child_id, "收回未启动队友会话后清理模型绑定失败: {e:#}");
            }
            if let Err(e) = crate::config::session_thinking::remove(&state.db, child_id) {
                tracing::warn!(child = %child_id, "收回未启动队友会话后清理思考等级失败: {e:#}");
            }
            tracing::info!(child = %child_id, "队友申请未启动，已收回刚建出的空会话");
        }
        Err(e) => {
            tracing::warn!(child = %child_id, "收回未启动队友会话失败（侧栏可能多一条空会话）: {e:#}")
        }
    }
}

/// 申请一个常驻队友。返回给模型的工具结果。
///
/// `depth` 是本会话的层级（0 = 主会话）：由 [`crate::tools::ToolContext::subagent_depth`]
/// 带外传入，判据只在 [`MAX_DEPTH`] 一处。
pub fn request(state: &SharedState, parent_session: &str, depth: u8, args: &Value) -> Value {
    if let Some(err) = depth_gate(depth) {
        return err;
    }
    let role = match args
        .get("role")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => crate::prompt::roles::GENERAL_PURPOSE_ID.to_string(),
    };
    // 先规范成**规范 id**（去首尾空白）：绑定与回执里不带空白。
    let role_cfg = match crate::prompt::roles::find(&role) {
        None => {
            let ids: Vec<String> = crate::prompt::roles::list()
                .into_iter()
                .map(|r| r.id)
                .collect();
            return json!({
                "ok": false,
                "error": format!("角色 `{role}` 不存在。可选：{}", ids.join(" / ")),
            });
        }
        // **「存在」不等于「能当队友」**：入口角色 `coder` 与未声明 `dispatchable: true` 的
        // 用户角色都不可派发（frontmatter `dispatchable` 缺省 false）。拒绝必须列出**可派发**的
        // id 并给出替代动作：静默回落成 `general-purpose` 会让「我派给了 X」与「实际在跑的是 Y」
        // 永远对不上号。
        Some(r) if !r.dispatchable => {
            let ids: Vec<String> = crate::prompt::roles::dispatchable()
                .into_iter()
                .map(|r| r.id)
                .collect();
            // 两种归因不能合并：`coder` 是依赖主会话能力（队友会话没有队友工具与提问通道），
            // 普通用户角色只是未声明 `dispatchable: true`（缺省不可派发）——把它们
            // 说成「依赖只有主会话才有的东西」不实，也会把修法指错。
            let reason = if r.id == crate::prompt::roles::DEFAULT_ID {
                format!(
                    "角色 `{role}`（{}）不能作为队友派发：它的工作方式依赖只有主会话才有的东西——\
                     队友会话不下发队友工具，也没有向操作者提问的通道，派下去只会产出一份没人执行的计划。",
                    r.name
                )
            } else {
                format!(
                    "角色 `{role}`（{}）不能作为队友派发：它未声明 `dispatchable: true`（该键缺省 false，\
                     因此默认不可派发）。要让它可以被派发，请让操作者在它的角色文件 frontmatter 显式写 \
                     `dispatchable: true`。",
                    r.name
                )
            };
            return json!({
                "ok": false,
                "error": format!(
                    "{reason}可派发的角色：{}。\
                     要么你自己按它的工作方式把这件事做完，要么改派上面某个可派发角色。",
                    ids.join(" / ")
                ),
            });
        }
        Some(r) => r,
    };
    let role = role_cfg.id.clone();
    // 角色声明的 `model`：**建会话之前**校验（非法就不建，不先建再收回）。
    // 名字对模型列表精确匹配（大小写敏感）且须可用（Base URL 非空）；拒绝时列出
    // 可用模型名，否则模型只能盲猜。
    let role_model = role_cfg.model.clone();
    if let Some(m) = role_model.as_deref() {
        let models = crate::config::settings::load_models(&state.db);
        if !models.iter().any(|c| c.name == m && c.is_usable()) {
            let why = if models.iter().any(|c| c.name == m) {
                "已被停用（Base URL 为空）"
            } else {
                "不在模型列表中"
            };
            let usable: Vec<&str> = models
                .iter()
                .filter(|c| c.is_usable())
                .map(|c| c.name.as_str())
                .collect();
            let listed = if usable.is_empty() {
                "（当前没有可用模型）".to_string()
            } else {
                usable.join(" / ")
            };
            return json!({
                "ok": false,
                "error": format!(
                    "角色 `{role}` 指定的模型 `{m}` {why}，不能派发。可用模型：{listed}。\
                     这要在角色文件的 frontmatter 里改 `model:`（或删掉它）——\
                     不能由本次派发覆盖。",
                ),
            });
        }
    }
    let parent = match state.db.get_session(parent_session) {
        Ok(Some(s)) => s,
        Ok(None) => {
            return json!({ "ok": false, "error": "申请者会话不存在（可能已被删除）" });
        }
        Err(e) => {
            tracing::error!(session = %parent_session, "申请队友时读取申请者会话失败: {e:#}");
            return json!({ "ok": false, "error": format!("读取申请者会话失败: {e}") });
        }
    };
    match state.db.count_children(parent_session) {
        Ok(n) if n >= MAX_TEAMMATES => {
            return json!({
                "ok": false,
                "error": format!(
                    "队友名册已满（最多 {MAX_TEAMMATES} 个，当前 {n}）。先用 list_teammates 看看谁可以删除。"
                ),
            });
        }
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(session = %parent_session, "统计队友名册失败（按未满继续）: {e:#}")
        }
    }
    let task = match task_arg(args, false) {
        Ok(t) => t,
        Err(err) => return err,
    };
    if !task.is_empty() {
        if let Some(err) = active_cap(state, parent_session) {
            return err;
        }
    }
    let name = match teammate_name(state, parent_session, &role, args) {
        Ok(n) => n,
        Err(err) => return err,
    };
    // 与父代理在**同一个工作区**：允许模型指定别的目录等于给它一个越出授权的写入面。
    let child = match state
        .db
        .create_subagent_session(parent_session, &parent.cwd, &name)
    {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(session = %parent_session, "创建队友会话失败: {e:#}");
            return json!({ "ok": false, "error": format!("创建队友会话失败: {e}") });
        }
    };
    // 先钉住身份，再建任务：第一轮 system 就是按这个角色构建的。缺省子代理 `general-purpose`
    // 也显式绑定，不跟随之后改动的全局默认。
    if let Err(e) = crate::config::session_roles::set(&state.db, &child.id, Some(role.as_str())) {
        tracing::error!(child = %child.id, role = %role, "队友角色绑定失败: {e:#}");
        drop_fresh_teammate(state, &child.id);
        return json!({
            "ok": false,
            "error": format!("队友角色绑定失败（刚建的会话已收回，未启动）: {e}"),
        });
    }
    // 角色声明的 `model` 写进**这个子会话**的会话级模型指定（`session_models`）：
    // 把角色配置落成会话事实（入口角色选模型的链路不读 `role.model`）。
    // 写入失败与角色绑定失败同一处置：收回刚建的空会话，不留下半绑定。
    //
    // 最终有效优先级（见 `settings::resolve_model`）：子会话显式 `session_models`
    // （这里写的就是这一层）> 父会话读时回落 > 全局默认。
    if let Some(m) = role_model.as_deref() {
        if let Err(e) = crate::config::session_models::set(&state.db, &child.id, m) {
            tracing::error!(child = %child.id, model = %m, "队友模型绑定失败: {e:#}");
            drop_fresh_teammate(state, &child.id);
            return json!({
                "ok": false,
                "error": format!("队友模型绑定失败（刚建的会话已收回，未启动）: {e}"),
            });
        }
    }
    tracing::info!(parent = %parent_session, child = %child.id, role = %role, "已申请队友");
    if task.is_empty() {
        return json!({
            "ok": true,
            "output": format!(
                "已申请队友「{name}」（角色 {role}，会话 {}）。它现在空闲；用 assign_task(teammate=\"{name}\", task=…) 派活。{}",
                child.id,
                NO_SPAWN_NOTE
            ),
            "teammate": request_teammate_json(&child, &role, None, None),
        });
    }
    match start_task(state, &child.id, task) {
        Ok(run) => json!({
            "ok": true,
            "output": format!(
                "已申请队友「{name}」（角色 {role}，会话 {}）并派了第一件活（任务 {}）。\
                 派完接着做别的，不要立刻空等；不等它也会自动回注「队友交付」消息。\
                 要等就 wait_teammate（可不传 teammate 等任意一个，或传名字等指定队友，\
                 如 wait_teammate(teammate=\"{name}\")）。\
                 {}",
                child.id, run.id, NO_SPAWN_NOTE
            ),
            "teammate": request_teammate_json(&child, &role, Some(&run.status), Some(&run.id)),
            "run_id": run.id,
        }),
        Err(err) => {
            // 已有 run 落库（`run_id` 在场，例如 spawn 回调缺失）时保留会话：那条
            // pending run 会被重启恢复捡起；其余失败（并发满/建 run 失败）没有任务在跑，
            // 收回刚建的空会话，避免占满队友名册。
            if err.get("run_id").is_none() {
                drop_fresh_teammate(state, &child.id);
            }
            err
        }
    }
}

/// 给已有队友派活 / 续接。返回给模型的工具结果。
pub fn assign(state: &SharedState, parent_session: &str, depth: u8, args: &Value) -> Value {
    if let Some(err) = depth_gate(depth) {
        return err;
    }
    let target = args
        .get("teammate")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if target.is_empty() {
        return json!({ "ok": false, "error": "teammate 不能为空：给 request_teammate 返回的名字或子会话 id" });
    }
    let task = match task_arg(args, true) {
        Ok(t) => t,
        Err(err) => return err,
    };
    let child = match resolve_teammate(state, parent_session, target) {
        Ok(Some(c)) => c,
        Ok(None) => {
            return json!({
                "ok": false,
                "error": format!(
                    "没找到队友 {target}：它必须是由本会话申请的（别的会话的队友看不到）"
                ),
            })
        }
        Err(e) => {
            tracing::warn!(target, "解析队友失败: {e:#}");
            return json!({ "ok": false, "error": format!("读取队友失败: {e}") });
        }
    };
    // **插话分支必须先于忙判定**：忙判定回答的是「能不能派新活」，而插话要的恰恰是
    // 「它正在跑」这一个前提。写反了就是「队友在跑时既不能插话也不能派活」——功能存在
    // 但永远用不上，而且两边都不报错。
    if bool_arg(args, "insert") {
        let role = crate::config::session_roles::effective(&state.db, &child.id);
        return insert_to_running(state, &child, &role, task);
    }
    if let Ok(true) = state.db.session_has_active_run(&child.id) {
        // 活跃 run 的**真实** status 与 run_id 一起给：`pending` 与 `running` 对模型是两种
        // 处置（前者还没开始、后者别打断），而顶层有 run_id、`teammate.run_id` 却是 null
        // 会让前端与模型各读一半（`服务器权威.md`：同一事实只能有一个作者）。
        // 读库失败时 status 缺失要说成「状态未知（读库失败）」，不得与「没有任务」混淆。
        let latest = latest_run_of(state, &child);
        let (run_text, status_text) = latest.labels();
        let role = crate::config::session_roles::effective(&state.db, &child.id);
        let teammate = teammate_json(
            &child,
            &role,
            latest.status.as_deref(),
            latest.id.as_deref(),
        );
        return json!({
            "ok": false,
            "busy": true,
            "error": format!(
                "队友「{}」正在跑（run {run_text}，{status_text}）。先 wait_teammate 收结论，或者等它这一轮结束后再派；\
                 只是要给它补一句话就用 insert=true。",
                child.title
            ),
            "run_id": latest.id,
            "teammate": teammate,
        });
    }
    if let Some(err) = active_cap(state, parent_session) {
        return err;
    }
    let role = crate::config::session_roles::effective(&state.db, &child.id);
    match start_task(state, &child.id, task) {
        Ok(run) => json!({
            "ok": true,
            "output": format!(
                "已给队友「{}」派活（任务 {}）。它按自己的历史继续；\
                 派完接着做别的，不要立刻空等；不等它也会自动回注「队友交付」消息。\
                 要等就 wait_teammate（可不传 teammate 等任意一个，或传名字等指定队友）。",
                child.title, run.id
            ),
            "teammate": teammate_json(&child, &role, Some(&run.status), Some(&run.id)),
            "run_id": run.id,
        }),
        // 竞态兜底：上面的 check 与这里的 insert 之间可能有另一个入口抢先建 run
        // （`SessionBusy`）。那条路径同样要把 `teammate` 补齐，否则「忙」的回执在这里
        // 又退回「顶层有 run_id、teammate 为 null」的旧形态。
        Err(mut err) => {
            fill_busy_teammate(state, &child, &role, &mut err);
            err
        }
    }
}

/// 把 `teammate` 参数解析成 `(子会话, run_id)`。
///
/// 三种输入都认（名字 / 会话 id / run id）：名字是 `request_teammate` 返回的稳定句柄，
/// run id 用于等某一轮具体任务。三者都必须属于 `parent_session`——否则一个会话就能
/// 读到别人的队友结论。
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
    // 再按会话 id 认，取其最新一条 run；最后按名字（`sessions.title`）认。
    let child = match state.db.get_session(target)? {
        Some(s) if s.parent_session_id.as_deref() == Some(parent_session) => Some(s),
        Some(_) => return Ok(None),
        None => resolve_teammate(state, parent_session, target)?,
    };
    let Some(child) = child else {
        return Ok(None);
    };
    let Some(run) = state.db.latest_run(&child.id)? else {
        return Ok(None);
    };
    Ok(Some((child, run.id)))
}

// ---------------------------------------------------------------- 终态回注

/// 队友 run 收尾后的回注入口（由 `agent::finalize_run` 在**终态落库之后**调用）。
///
/// 返回 `true` = 本次**真的交付了**（认领成功且已投递）。
///
/// 三件事按顺序，缺一即错：
/// ① 只处理队友会话（普通会话的 run 结束与这里无关）；
/// ② 父会话必须仍存在——删会话是异步的，用户可能在队友跑的过程中删掉它。
///    此时**安静**记日志，不报错、不把父会话重建出来（与后台任务回注同一取向）；
/// ③ **先认领再投递**：裁剪权在库里（[`Db::claim_subagent_delivery`]），
///    `wait_teammate` 已经交付过的那一份不会再出现在历史里。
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
            tracing::warn!(child = %child_session, "回注队友结论前读取会话失败: {e:#}");
            return false;
        }
    };
    let Some(parent_id) = child.parent_session_id.clone() else {
        return false; // 普通会话：不是队友
    };
    match state.db.get_session(&parent_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            tracing::info!(
                child = %child_session,
                parent = %parent_id,
                "队友已结束，但它的派发会话已被删除，结论不再回注"
            );
            return false;
        }
        Err(e) => {
            tracing::warn!(parent = %parent_id, "回注队友结论前读取父会话失败: {e:#}");
            return false;
        }
    }
    // **先读结论再认领**：读库失败若发生在认领之后，结论会带着空文案投递且认领不撤销，
    // 维护轮自愈按「已有认领」排除该 run —— 真实结论永久丢失。读失败直接不认领返回，
    // 交维护轮重试。
    // 两个读数都只认 `run_id` 那一轮窗口（见 `Db::subagent_summary` / `Db::last_tool_result`）：
    // 续接的第 2 轮若无产出，不得把第 1 轮的结论当成本轮交付。
    let summary = match state.db.subagent_summary(&child.id, run_id) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                child = %child.id,
                "回注前读取队友结论正文失败（不认领，交维护轮重试）: {e:#}"
            );
            return false;
        }
    };
    let conclusion = match child_conclusion(state, &child.id, run_id) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                child = %child.id,
                "回注前读取队友结论卡失败（不认领，交维护轮重试）: {e:#}"
            );
            return false;
        }
    };
    match state.db.claim_subagent_delivery(run_id, "inject") {
        Ok(true) => {}
        Ok(false) => return false, // 已由 `wait_teammate` 交付
        Err(e) => {
            tracing::error!(run = %run_id, "认领队友回注失败（本次不回注）: {e:#}");
            return false;
        }
    }
    let text = render_result_text(
        &child,
        run_id,
        status,
        summary.as_deref(),
        conclusion.as_deref(),
        error,
    );
    let delivered = crate::engine::background_inject::inject(
        state,
        &parent_id,
        crate::platform::db::SUBAGENT_RESULT_MESSAGE_KIND,
        &text,
        &format!("队友 {run_id}"),
    );
    if !delivered {
        // 投递失败（落库失败 / 会话刚好被删 / DB 故障）：**必须撤销认领**——
        // 否则自愈轮把这条当成已交付，结论永久丢且读数报成功。
        // 撤不掉就只能如实记 error：这条结论此后不会再被自愈轮看到。
        if let Err(e) = state.db.release_subagent_delivery(run_id) {
            tracing::error!(
                run = %run_id,
                "队友结论投递失败，且撤销认领也失败（本结论已丢失）: {e:#}"
            );
        } else {
            tracing::warn!(run = %run_id, "队友结论投递失败，已撤销认领交由维护轮重试");
        }
    }
    delivered
}

/// 维护轮的自愈：把「已终态但从未交付」的队友结论补回派发者。
///
/// # 为什么需要它（真实缺口，2026-12 审计）
///
/// 回注入口 [`on_child_finished`] 只有一个调用点：`agent::finalize_run`。但写终态的路径
/// 不止一条，其余六条全部绕开它——panic 兜底、首轮 user 消息落库失败、重启恢复的
/// `cancelled` 与 `interrupted`、无活跃 entry 时的取消、`spawn_run` 回调未登记。那些路径上
/// 队友的结论**永远不会**回到派发者，也没有任何日志：用户看到的是「队友跑完了但父任务
/// 像没发生过」。
///
/// 修法选择：不去每条路径上各接一次（漏一处就再丢一次，而「漏了」在这件事上不可观测），
/// 而是把判据放进库里——「终态 + 没有交付认领」就是一份待办清单，由维护轮凭它补齐。
/// 于是将来再加一条终态路径也不会漏（`.coder/rules/服务器权威.md`）。
///
/// `keep_secs` 必须与交付标记的保留窗口同值（见 [`crate::platform::db::Db::undelivered_subagent_runs`]）：
/// 自愈窗口更宽时，标记回收后会把同一条结论再交付一遍。
///
/// 单轮条数由 [`HEAL_BATCH`] 封顶；读库失败只告警并返回 0（下一轮维护自然重试）。
pub fn heal_undelivered(state: &SharedState, keep_secs: u64) -> usize {
    let rows: Vec<crate::platform::db::UndeliveredChild> = match state
        .db
        .undelivered_subagent_runs(keep_secs as i64, HEAL_BATCH)
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("周期维护：读取未交付的队友结论失败（下轮重试）: {e:#}");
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
            // 没交付的三种成因都不该静默：父会话已删（拿真实理由）、已被 `wait_teammate`
            // 交付过、认领失败。前两种是正常形态，第三种已在 `on_child_finished` 里记 error。
            tracing::debug!(
                run = %row.run_id,
                child = %row.child_session,
                "自愈：这条队友结论本轮未交付（父会话已删 / 已由 wait_teammate 交付）"
            );
        }
    }
    if delivered > 0 {
        tracing::info!(count = delivered, "周期维护：补交付未回注的队友结论");
    }
    delivered
}

/// 删除一个队友及其全部历史。返回给模型的工具结果。
///
/// 正在跑的队友默认拒绝；`force=true` 时先杀它的后台任务、投取消信号，再删会话。
/// 删除是**不可恢复**的：会话、消息、run、角色 / 模型绑定一起清掉。
pub fn dismiss(state: &SharedState, parent_session: &str, depth: u8, args: &Value) -> Value {
    if let Some(err) = depth_gate(depth) {
        return err;
    }
    let target = args
        .get("teammate")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if target.is_empty() {
        return json!({ "ok": false, "error": "teammate 不能为空：给队友名字或子会话 id" });
    }
    let force = bool_arg(args, "force");
    let child = match resolve_teammate(state, parent_session, target) {
        Ok(Some(c)) => c,
        Ok(None) => {
            return json!({
                "ok": false,
                "error": format!(
                    "没找到队友 {target}：它必须是由本会话申请的（别的会话的队友看不到）"
                ),
            })
        }
        Err(e) => return json!({ "ok": false, "error": format!("读取队友失败: {e}") }),
    };
    let role = crate::config::session_roles::effective(&state.db, &child.id);
    let active = match state.db.session_has_active_run(&child.id) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(child = %child.id, "删除队友前判定是否正在运行失败，拒绝删除: {e:#}");
            return json!({
                "ok": false,
                "error": format!(
                    "无法确认队友「{}」是否正在运行（读库失败），未删除：{e}",
                    child.title
                ),
            });
        }
    };
    if active && !force {
        // 与 `assign` 的忙回执同形：顶层 `run_id` 之外还要给 `teammate` 对象
        // （status / run_id 与顶层一致），否则两处忙回执要消费者各解一套形状。
        let latest = latest_run_of(state, &child);
        let (run_text, status_text) = latest.labels();
        let teammate = teammate_json(
            &child,
            &role,
            latest.status.as_deref(),
            latest.id.as_deref(),
        );
        return json!({
            "ok": false,
            "busy": true,
            "error": format!(
                "队友「{}」正在跑（run {run_text}，{status_text}）。先 wait_teammate，\
                 或 force=true 先停止再删除。",
                child.title
            ),
            "run_id": latest.id,
            "teammate": teammate,
        });
    }
    if active {
        state.runs.cancel_session_runs(&child.id);
    }
    // 后台任务生命周期独立于 run：空闲队友也可能还挂着运行中的后台任务，
    // 删队友必须一并终止（否则会话删了进程还在跑，而且再没有停止入口）。
    let killed = state.tools.kill_background_tasks_of_session(&child.id);
    if killed > 0 {
        tracing::info!(child = %child.id, count = killed, "删除队友前终止其后台任务");
    }
    // **删之前**把最后一份读出来：`delete_session` 之后消息与 run 一起没了，
    // 而「这个队友到底交付了什么」正是用户下一步要拿它去改代码的东西。
    // 读失败不能阻断删除（用户明确要求删），但必须让他知道拿到的是空的。
    let last_run = match state.db.latest_run(&child.id) {
        Ok(r) => r,
        Err(e) => {
            // 读失败**不阻断删除**：用户明确要求删。代价是 `last_result` 缺 run 信息，
            // 所以 `last_status` 落成 `unknown`，日志里点明「最后一份可能不完整」。
            tracing::warn!(
                child = %child.id,
                "删除队友前读取最后一份任务失败，last_result 可能不完整: {e:#}"
            );
            None
        }
    };
    let last_status = last_run
        .as_ref()
        .map(|r| r.status.clone())
        .unwrap_or_else(|| "unknown".into());
    // 结论只认 `last_run` 那一轮窗口：`last_run` 为 None（从没派过活）时结论为 None，
    // 且续接过的队友不得拿上一轮的结论当最后一轮（见 `Db::subagent_summary`）。
    let last_run_id = last_run.as_ref().map(|r| r.id.as_str());
    let last_summary = match last_run_id {
        Some(rid) => state
            .db
            .subagent_summary(&child.id, rid)
            .unwrap_or_else(|e| {
                tracing::warn!(child = %child.id, "删除队友前读取结论失败: {e:#}");
                None
            }),
        None => None,
    };
    let last_conclusion = match last_run_id {
        Some(rid) => child_conclusion(state, &child.id, rid).unwrap_or_else(|e| {
            tracing::warn!(child = %child.id, "删除队友前读取结论卡失败，回退正文: {e:#}");
            None
        }),
        None => None,
    };
    let has_result = last_conclusion
        .as_deref()
        .map(str::trim)
        .is_some_and(|t| !t.is_empty())
        || last_summary
            .as_deref()
            .map(str::trim)
            .is_some_and(|t| !t.is_empty());
    let last_result = has_result.then(|| {
        render_result_text(
            &child,
            last_run_id.unwrap_or("（没有任务）"),
            &last_status,
            last_summary.as_deref(),
            last_conclusion.as_deref(),
            last_run.as_ref().and_then(|r| r.error.as_deref()),
        )
    });
    if let Err(e) = state.db.delete_session(&child.id) {
        tracing::error!(child = %child.id, "删除队友会话失败: {e:#}");
        return json!({
            "ok": false,
            "has_result": has_result,
            "error": format!("删除队友失败（历史未删除）: {e}"),
            "last_result": last_result,
        });
    }
    if let Err(e) = crate::config::session_models::remove(&state.db, &child.id) {
        tracing::warn!(child = %child.id, "队友已删除，但会话级模型残留剔除失败: {e:#}");
    }
    if let Err(e) = crate::config::session_thinking::remove(&state.db, &child.id) {
        tracing::warn!(child = %child.id, "队友已删除，但会话级思考等级残留剔除失败: {e:#}");
    }
    if let Err(e) = crate::config::session_roles::remove(&state.db, &child.id) {
        tracing::warn!(child = %child.id, "队友已删除，但会话级角色残留剔除失败: {e:#}");
    }
    tracing::info!(parent = %parent_session, child = %child.id, name = %child.title, "已删除队友");
    let output = match &last_result {
        Some(text) => format!(
            "已删除队友「{}」（会话 {}）。历史已清，这是删前最后一份结论：\n{text}",
            child.title, child.id
        ),
        None => format!(
            "已删除队友「{}」（会话 {}）。历史已清：它没有留下任何结论\
             （既没写正文，也没有结论卡），所以没有可带回的内容。",
            child.title, child.id
        ),
    };
    json!({
        "ok": true,
        "deleted": true,
        "has_result": has_result,
        "output": output,
        "last_result": last_result,
        "teammate": teammate_json(&child, &role, None, None),
    })
}

fn bool_arg(args: &Value, key: &str) -> bool {
    match args.get(key) {
        Some(v) => v.as_bool().unwrap_or_else(|| {
            v.as_str()
                .is_some_and(|s| matches!(s.trim(), "true" | "1" | "yes"))
        }),
        None => false,
    }
}

/// 布尔型工具参数的**对外**入口（`bool_arg` 的唯一实现）。
///
/// 为什么允许字符串：模型把 `boolean` 参数写成 `"true"` / `"1"` 是常态，
/// 而 `as_bool()` 对字符串一律返回 `None`——直接用它会让一个「要全文」的请求
/// 静默退化成「要摘要」，两边都不报错。
pub fn tool_flag(args: &Value, key: &str) -> bool {
    bool_arg(args, key)
}

// 只在测试里被 `super::is_auto_name` 取用（`tests/name.rs` 的分片经 `tests` 的 glob 转发）：
// 生产路径已归 `dispatch`，无条件引入就是 `unused_imports`。
//
// 放在文件末尾、与 `mod tests;` 并列：`leaf-scc.cjs` 按**第一个** `#[cfg(test)]` 截断
// 再数依赖边，放在前面会让本模块的对外引用从环检测里静默消失。
#[cfg(test)]
use name::is_auto_name;

#[cfg(test)]
mod tests;
