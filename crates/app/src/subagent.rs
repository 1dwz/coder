//! 队友分发与执行：先申请一个常驻队友，再反复派活；队友跑完不会消失，可以续接。
//! 结论可以主动等，也可以在它跑完时回注给父会话。
//!
//! # 形态（为什么是「独立会话 + 普通 run」）
//!
//! 队友不是第二套执行器：它是**一个普通会话里的一次普通 run**。
//! `sessions.parent_session_id` 回指派发者，run 走 [`crate::agent::spawn_run`]，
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
//! - **等待**：默认 [`WAIT_DEFAULT_SECS`]、上限 [`WAIT_MAX_SECS`]，与 `wait_task` 同一口径
//!   （超时返回进展读数并交回控制权，**不是**错误）。

/// `Instant` / `Duration` 实际只被 `subagent/wait` 的轮询用到，但它经 `use super::*`
/// 从本模块取——留在这一处，两个文件各 import 一遍就会出现「改了一处、另一处没跟上」。
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::db::Session;
use crate::state::SharedState;

mod report;
use report::{child_conclusion, render_result_text, LIST_SUMMARY_MAX_CHARS};
pub use report::{list, list_for_tool};
/// 队友名字：别名净化、自动号判据与自动编号（从本文件切出，见其模块文档）。
mod name;
use name::{is_auto_name, next_teammate_name, sanitize_alias};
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

/// `wait_teammate` 的缺省等待上限（秒）。与 `wait_task` 同一口径（120s）。
pub const WAIT_DEFAULT_SECS: u64 = 120;

/// `wait_teammate` 允许请求的最大等待（秒）：超过即夹到它，不报错。
pub const WAIT_MAX_SECS: u64 = 900;

/// 结论正文进入回注消息 / 工具结果时的字符上限（尾部优先：结论在最后）。
const SUMMARY_MAX_CHARS: usize = 4000;

/// 队友名字的最大字符数（`sessions.title` 只是面板里的一行）。
const NAME_MAX_CHARS: usize = 40;

/// 别名（`request_teammate(name=…)`）的最小字符数。
const ALIAS_MIN: usize = 2;
/// 别名的最大字符数。
const ALIAS_MAX: usize = 24;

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

// ---------------------------------------------------------------- 工具定义

/// 六个队友工具的定义（由 `tool_assembly::append_subagent_defs` 条件性追加）。
pub fn tool_defs() -> Vec<crate::contracts::ToolDef> {
    use crate::tool_schema::{boolean, params_object, string};
    let max_chars = MAX_TASK_BYTES;
    vec![
        crate::contracts::ToolDef {
            name: REQUEST_TOOL.into(),
            description: format!(
                "先判再派：想到「我自己也能做」时再问一句「派出去能不能并行」——跨多个文件、\
                 多个独立验证、需要独立复核或方案取舍时就派，别把整条流水线一个人串完。\
                 申请一个**常驻队友**（一个独立的子会话 + 固定角色），返回自动生成的短名字，\
                 例如 `coder-0001`。申请后可以反复用 assign_task 派活；它跑完不会消失。\
                 可选 `task` 同时派第一件活；省略就只建队友，等 assign_task。\
                 队友看不到本次对话，但能看到**它自己**的历次任务与结论。\
                 每个父会话最多 {MAX_TEAMMATES} 个队友、同时最多 {MAX_ACTIVE_TEAMMATES} 个在跑。\
                 回执里的 `teammate.can_spawn` 恒为 false：**这个队友**不能再带队\
                 （队友会话里不提供队友工具，深度上限 1），\
                 要继续拆的活请写进它自己的汇报里交回给你。",
                MAX_TEAMMATES = MAX_TEAMMATES,
                MAX_ACTIVE_TEAMMATES = MAX_ACTIVE_TEAMMATES
            ),
            parameters: params_object(&[
                (
                    "role",
                    string().desc("可选。队友角色，缺省 = `coder`（通用执行者）。需要先定方案用 architect，只读审查用 reviewer，外部取证用 researcher。可选 id 见 system 的「可派发的角色」段；未知 id 返回错误并列出可选项。"),
                    false,
                ),
                (
                    "task",
                    string().desc(&format!(
                        "可选。第一件任务正文（≤{max_chars} 字节）：目标、范围、约束、完成判据、\
                         要汇报什么。省略则只创建空闲队友。"
                    )),
                    false,
                ),
                (
                    "name",
                    string().desc(&format!(
                        "可选。给这个队友起一个你认得出来的名字（别名），代替自动号。\
                         只保留小写字母、数字、`_`、`-`，长度 {ALIAS_MIN}..={ALIAS_MAX}；\
                         形如 `<角色>-0001` 的自动号形状会被拒绝（自动号不复用就是靠它保证的）。"
                    )),
                    false,
                ),
            ]),
        },
        crate::contracts::ToolDef {
            name: ASSIGN_TOOL.into(),
            description: format!(
                "给一个已申请的队友派活，或给它**续接**新指令。\
                 新指令会成为该子会话里的一条 user 消息：队友按它自己的历史（上一轮产物、\
                 结论、工具结果）继续，不会看到父会话。\
                 队友正在跑时会被拒绝（`busy`），回执里的 `teammate.run_id` 与顶层 `run_id`\
                 是同一个任务，`teammate.status` 是它此刻的真实状态——按那个 id 去 wait_teammate，\
                 或者换一个队友。同时最多 {MAX_ACTIVE_TEAMMATES} 个队友在跑。",
                MAX_ACTIVE_TEAMMATES = MAX_ACTIVE_TEAMMATES
            ),
            parameters: params_object(&[
                (
                    "teammate",
                    string().desc("request_teammate 返回的名字（如 `coder-0001`）或子会话 id。"),
                    true,
                ),
                (
                    "task",
                    string().desc(&format!(
                        "任务正文（≤{max_chars} 字节）。续接时可以承接该队友上一轮的产物，\
                         但不要假设它看过父会话。"
                    )),
                    true,
                ),
            ]),
        },
        crate::contracts::ToolDef {
            name: WAIT_TOOL.into(),
            description: format!(
                "等一个队友的**最新一轮**跑完，拿回它的结论。结论正文**一定在工具结果里**\
                 （`output`），`has_result` 告诉你这一轮有没有可交付的内容（它既没写正文、\
                 也没留结论卡时为 false——那就用 get_teammate_transcript 看它卡在哪一步）。\
                 默认只等 {WAIT_DEFAULT_SECS} 秒（最多 {WAIT_MAX_SECS}）：超时**不是失败**，\
                 它返回「还在跑」的进展读数（`running:true`）并把控制权交回你——可以继续做别的，\
                 稍后再等一次，或者先结束本轮（它跑完会自动回注一条「队友交付」消息）。\
                 同一份结论只会被**交付**一次；已经交付过再等，仍然把那段正文再给你一份\
                 （`already_delivered:true`，读一遍不占交付次数）——重复一份正文的代价，\
                 远小于为了「要不要重读」再猜一轮。",
                WAIT_DEFAULT_SECS = WAIT_DEFAULT_SECS,
                WAIT_MAX_SECS = WAIT_MAX_SECS
            ),
            parameters: params_object(&[
                (
                    "teammate",
                    string().desc(
                        "队友名字（`coder-0001`）、子会话 id，或某一轮的 run_id（想等旧的一轮时用）。",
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
        crate::contracts::ToolDef {
            name: LIST_TOOL.into(),
            description: format!(
                "列出本会话申请过的队友：名字、角色、最新状态与 run id，以及并发 / 名册上限。\
                 上下文被压缩或进程重启后用它找回谁是谁。\
                 缺省每条结论摘要只有一行（≤{LIST_SUMMARY_MAX_CHARS} 字符）：名册是**盘点**用的，\
                 要读全文就再调一次并传 include_summary=true，或者直接等那一轮的结论。"
            ),
            parameters: params_object(&[(
                "include_summary",
                boolean().desc(&format!(
                    "可选。true = 摘要给全文（≤{SUMMARY_MAX_CHARS} 字符，体积大得多）；\
                     缺省 false = 折叠成一行、截到 {LIST_SUMMARY_MAX_CHARS} 字符。"
                )),
                false,
            )]),
        },
        crate::contracts::ToolDef {
            name: DISMISS_TOOL.into(),
            description: "删除一个队友及其全部历史（会话、消息、run、绑定）。**不可恢复**；\
                          只在确定不再需要时用。回执带**删前的最后一份结论**（`output` 与\
                          `last_result`，`has_result` 说明它到底有没有留下结论），因为删完就再也\
                          读不到它了。队友正在跑时默认拒绝，`force=true` 会先取消防问再删除。"
                .into(),
            parameters: params_object(&[
                (
                    "teammate",
                    string().desc("队友名字（`coder-0001`）或子会话 id。"),
                    true,
                ),
                (
                    "force",
                    boolean().desc("可选。队友正在跑时是否先停止再删除（缺省 false）。"),
                    false,
                ),
            ]),
        },
        crate::contracts::ToolDef {
            name: TRANSCRIPT_TOOL.into(),
            description: format!(
                "读一个队友**某一轮的过程**（它调了哪些工具、命令回显了什么、哪一步停下），\
                 用来核对结论里的关键数字是测出来的还是估出来的——**不用为每个数字让它重跑一遍**。\
                 这是只读视图：不改变交付状态，同一轮可以读任意多次，已经等过结论也照样能读。\
                 每行一条消息：`▶ 指令` / `→ 工具调用` / `💬 正文` / `← 工具结果`；\
                 只给最近的 {TRANSCRIPT_DEFAULT_LINES} 行（可用 max_lines 调，{TRANSCRIPT_MIN_LINES}..={TRANSCRIPT_MAX_LINES}），\
                 超长时从**前**砍（越靠后越接近它卡住的那一步）。"
            ),
            parameters: params_object(&[
                (
                    "teammate",
                    string().desc(
                        "队友名字（`coder-0001`）、子会话 id，或某一轮的 run_id。",
                    ),
                    true,
                ),
                (
                    "run_id",
                    string().desc(
                        "可选。只读哪一轮；缺省 = 该队友最新一轮。给一个别人家的 run_id 会报错，\
                         不会静默改读最新一轮。",
                    ),
                    false,
                ),
                (
                    "max_lines",
                    string().desc(&format!(
                        "可选。返回多少行（从尾部取），{TRANSCRIPT_MIN_LINES}..={TRANSCRIPT_MAX_LINES}，\
                         缺省 {TRANSCRIPT_DEFAULT_LINES}。字符串或数字都收。"
                    )),
                    false,
                ),
            ]),
        },
    ]
}

// ---------------------------------------------------------------- 判据

/// 本会话是不是队友会话（`parent_session_id` 非空）。读不出来按「不是」处理并告警。
///
/// 读失败按 `false`（= 允许派发）是刻意的：把一次 DB 抖动升级成「这个会话不能派队友」
/// 会让模型在一个正常会话里收到一个无法解释的拒绝；而真正的闸门（并发数、深度传递）
/// 各自还有一层判据。
pub fn is_subagent_session(db: &crate::db::Db, session_id: &str) -> bool {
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
pub fn can_dispatch(db: &crate::db::Db, session_id: &str) -> bool {
    !is_subagent_session(db, session_id)
}

// ---------------------------------------------------------------- 派发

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
        None => crate::roles::DEFAULT_ID.to_string(),
    };
    match crate::roles::find(&role) {
        None => {
            let ids: Vec<String> = crate::roles::list().into_iter().map(|r| r.id).collect();
            return json!({
                "ok": false,
                "error": format!("角色 `{role}` 不存在。可选：{}", ids.join(" / ")),
            });
        }
        // **「存在」不等于「能当队友」**：`orchestrator` 与靠多轮提问工作的用户角色都是入口角色，
        // 但队友会话既不下发队友工具（深度上限 1）、也没有向操作者提问的通道。派下去只会
        // 产出一份没人执行的计划，而两边都看不出异常（父会话以为有人在做）。
        //
        // 拒绝必须列出**可派发**的 id 并给出替代动作：静默回落成 `coder` 会让
        // 「我派给了 X」与「实际在跑的是 Y」永远对不上号。
        Some(r) if !r.dispatchable => {
            let ids: Vec<String> = crate::roles::dispatchable()
                .into_iter()
                .map(|r| r.id)
                .collect();
            return json!({
                "ok": false,
                "error": format!(
                    "角色 `{role}`（{}）不能作为队友派发：它的工作方式依赖只有主会话才有的东西——\
                     队友会话不下发队友工具，也没有向操作者提问的通道，派下去只会产出一份没人执行的计划。\
                     可派发的角色：{}。\
                     要么你自己按它的工作方式把这件事做完，要么改派上面某个可派发角色。",
                    r.name,
                    ids.join(" / ")
                ),
            });
        }
        Some(_) => {}
    }
    let Some(parent) = (match state.db.get_session(parent_session) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(session = %parent_session, "申请队友前读取父会话失败: {e:#}");
            None
        }
    }) else {
        return json!({ "ok": false, "error": "申请者会话不存在（可能已被删除）" });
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
    // 先钉住身份，再建任务：第一轮 system 就是按这个角色构建的。
    let bind = if role == crate::roles::DEFAULT_ID {
        None
    } else {
        Some(role.as_str())
    };
    if let Err(e) = crate::session_roles::set(&state.db, &child.id, bind) {
        tracing::error!(child = %child.id, role = %role, "队友角色绑定失败: {e:#}");
        return json!({
            "ok": false,
            "error": format!("队友角色绑定失败（已建会话 {}，未启动）: {e}", child.id),
            "teammate": teammate_json(&child, &role, None, None),
        });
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
                 要拿结论就调 wait_teammate(teammate=\"{name}\")，不等它会自动回注「队友交付」消息。\
                 {}",
                child.id, run.id, NO_SPAWN_NOTE
            ),
            "teammate": request_teammate_json(&child, &role, Some(&run.status), Some(&run.id)),
            "run_id": run.id,
        }),
        Err(err) => err,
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
    if let Ok(true) = state.db.session_has_active_run(&child.id) {
        // 活跃 run 的**真实** status 与 run_id 一起给：`pending` 与 `running` 对模型是两种
        // 处置（前者还没开始、后者别打断），而顶层有 run_id、`teammate.run_id` 却是 null
        // 会让前端与模型各读一半（`服务器权威.md`：同一事实只能有一个作者）。
        // 读失败与「没有任务」不是同一种情况：塌成 `None` 会让回执给出 `run_id: null`，
        // 正好是本次要修的那个缺陷在另一个入口复发。这里显式分开：`Err` 记 warn 后降级，
        // 回执里宁可缺 `run_id` / `status`，也不许把「读不到」说成「没在跑」。
        let active = match state.db.latest_run(&child.id) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(
                    child = %child.id,
                    "判定队友忙时读不到最近一次任务，回执将缺 run_id/status: {e:#}"
                );
                None
            }
        };
        let run_id = active.as_ref().map(|r| r.id.clone());
        let status = active.as_ref().map(|r| r.status.clone());
        let role = crate::session_roles::effective(&state.db, &child.id);
        return json!({
            "ok": false,
            "busy": true,
            "error": format!(
                "队友「{}」正在跑（run {}，{}）。先 wait_teammate 收结论，或者换一个队友。",
                child.title,
                run_id.as_deref().unwrap_or("?"),
                status.as_deref().unwrap_or("状态未知")
            ),
            "run_id": run_id,
            "teammate": teammate_json(&child, &role, status.as_deref(), run_id.as_deref()),
        });
    }
    if let Some(err) = active_cap(state, parent_session) {
        return err;
    }
    let role = crate::session_roles::effective(&state.db, &child.id);
    match start_task(state, &child.id, task) {
        Ok(run) => json!({
            "ok": true,
            "output": format!(
                "已给队友「{}」派活（任务 {}）。它按自己的历史继续；要结论就 wait_teammate，\
                 不等它会自动回注「队友交付」消息。",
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

/// 把 `start_task` 的 `SessionBusy` 回执补成与「先判忙」那条同样的形状。
///
/// 只在这一种回执上生效（`busy == true` 且带 `run_id`）：其它错误（会话被删、建 run 失败）
/// 里那个 id 未必是活跃 run，硬塞一个 `teammate` 会把「失败了」说成「它在跑」。
fn fill_busy_teammate(state: &SharedState, child: &Session, role: &str, err: &mut Value) {
    if err.get("busy").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let Some(run_id) = err
        .get("run_id")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return;
    };
    // DB 读不得把 `Err` 与 `Ok(None)` 塌成同一种结果（`frontend/gates/dbWriteDiscipline.test.mjs`）：
    // 读不到就如实缺 `status`，但日志里必须留下痕迹。
    let status = match state.db.get_run(&run_id) {
        Ok(r) => r.map(|r| r.status),
        Err(e) => {
            tracing::warn!(run = %run_id, "读 run 失败，忙回执里 status 只能缺省: {e:#}");
            None
        }
    };
    err["teammate"] = teammate_json(child, role, status.as_deref(), Some(&run_id));
}

/// 取任务正文；`required` 为真时缺失/空串直接报错。
fn task_arg(args: &Value, required: bool) -> Result<&str, Value> {
    let task = args
        .get("task")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if required && task.is_empty() {
        return Err(json!({ "ok": false, "error": "task 不能为空" }));
    }
    if task.len() > MAX_TASK_BYTES {
        return Err(json!({
            "ok": false,
            "error": format!(
                "task 超过 {MAX_TASK_BYTES} 字节（当前 {}）：请只写目标、范围、约束与完成判据，\
                 不要把整段对话贴进去",
                task.len()
            ),
        }));
    }
    Ok(task)
}

fn depth_gate(depth: u8) -> Option<Value> {
    (depth >= MAX_DEPTH).then(|| {
        json!({
            "ok": false,
            "error": format!(
                "队友不能再申请或指挥队友（深度上限 {MAX_DEPTH}）。请自己把这件事做完，\
                 或者把要拆的活写进汇报里让派发者去拆。"
            ),
        })
    })
}

fn active_cap(state: &SharedState, parent_session: &str) -> Option<Value> {
    // 先判**分组**合计（父会话自己那条 + 全部子会话）：这是真正的并发上界。
    //
    // 为什么要比下一层先判：`MAX_ACTIVE_TEAMMATES` 只看子会话，父会话自己那条不在其中，
    // 于是「父会话在跑 + 8 个队友在跑」= 9 条循环，而当时它的文案却说「最多 8 个队友」——
    // 用户看到的是「我只有 8 个怎么就被拒了」。分组判据把父会话自己也算进来，
    // 两者现在说同一件事（`Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP`）。
    match state.db.count_active_runs_in_group(parent_session) {
        Ok(n) if n >= crate::db::Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP => {
            return Some(json!({
                "ok": false,
                "error": format!(
                    "本会话（含子会话）同时最多 {} 个任务在跑（当前 {} 个）。先 wait_teammate 收掉一个，\
                     或者自己把这件事做完。",
                    crate::db::Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP,
                    n
                ),
            }))
        }
        Ok(_) => {}
        Err(e) => {
            // 与从前同一口径：读不到就按未超限继续（另一层判据仍在）。
            tracing::warn!(session = %parent_session, "统计分组活跃任务失败，按未超限继续: {e:#}");
        }
    }
    match state.db.count_active_children(parent_session) {
        Ok(n) if n >= MAX_ACTIVE_TEAMMATES => Some(json!({
            "ok": false,
            "error": format!(
                "同时最多 {MAX_ACTIVE_TEAMMATES} 个队友在跑（当前 {n}）。先 wait_teammate 收掉一个，\
                 或者自己把这件事做完。"
            ),
        })),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(session = %parent_session, "统计活跃队友失败，按未超限继续: {e:#}");
            None
        }
    }
}

/// 决定这个队友叫什么：给了别名就用别名，否则按角色发自动号。
///
/// 别名的三条理由（缺一条就会造出「名字指向别的东西」）：
/// - **净化后再校验**：只留 `[a-z0-9_-]`。别名是给模型和用户对暗号用的句柄，
///   带空格 / 中文 / 表情的名字在 `assign_task(teammate=…)` 里会被引号与分词吃掉。
/// - **长度 2..=24**：1 个字符无法区分任何东西；超过 24 会让 `list_teammates` 的一行错位。
/// - **拒绝自动号形状**（`<role>-0001`）：自动号不复用是「旧上下文里的 `coder-0001`
///   不会突然指向新队友」的唯一保证；允许手填这个形状就等于把这个保证交回给模型。
///
/// 重名不覆盖、不自动加后缀：报错并点名冲突的那个名字——「我以为派给 review-2、
/// 实际是 review」这种分叉不会有任何报错，只会在结论里体现出来。
fn teammate_name(
    state: &SharedState,
    parent_session: &str,
    role: &str,
    args: &Value,
) -> Result<String, Value> {
    let raw = args
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if raw.is_empty() {
        return next_teammate_name(state, parent_session, role)
            .map_err(|e| json!({ "ok": false, "error": format!("分配队友编号失败: {e}") }));
    }
    let alias = sanitize_alias(raw);
    if alias.chars().count() < ALIAS_MIN || alias.chars().count() > ALIAS_MAX {
        return Err(json!({
            "ok": false,
            "error": format!(
                "名字 {raw:?} 清洗后是 {alias:?}，长度必须在 {ALIAS_MIN}..={ALIAS_MAX} 之间\
                 （只保留小写字母、数字、`_`、`-`）"
            ),
        }));
    }
    if is_auto_name(&alias) {
        return Err(json!({
            "ok": false,
            "error": format!(
                "名字 {alias} 看起来像自动号（`<角色>-0001`），这个形状被保留给自动编号：\
                 自动号删除后不复用，正是为了让旧上下文里的名字不会指向新队友。\
                 换一个别名，例如 `{alias}-a`。"
            ),
        }));
    }
    let existing = match state.db.subagent_children(parent_session) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(session = %parent_session, "校验队友别名时读名册失败: {e:#}");
            return Err(json!({ "ok": false, "error": format!("读取队友名册失败: {e}") }));
        }
    };
    if let Some((dup, _)) = existing.iter().find(|(s, _)| s.title == alias) {
        return Err(json!({
            "ok": false,
            "error": format!(
                "名字 {alias} 已被队友 {}（会话 {}）占用：换一个，或者先用 dismiss_teammate 删掉它。",
                dup.title, dup.id
            ),
        }));
    }
    Ok(alias)
}

/// 在父子会话范围内解析队友：名字（`sessions.title`）或子会话 id。
fn resolve_teammate(
    state: &SharedState,
    parent_session: &str,
    target: &str,
) -> anyhow::Result<Option<Session>> {
    if let Some(s) = state.db.get_session(target)? {
        return Ok((s.parent_session_id.as_deref() == Some(parent_session)).then_some(s));
    }
    let mut matches: Vec<Session> = state
        .db
        .subagent_children(parent_session)?
        .into_iter()
        .filter(|(s, _)| s.title == target)
        .map(|(s, _)| s)
        .collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.pop()),
        _ => anyhow::bail!("名字 `{target}` 对应多个队友（不应发生）"),
    }
}

/// 建 run 并启动；失败时返回可读的工具结果。
fn start_task(
    state: &SharedState,
    child_session: &str,
    task: &str,
) -> Result<crate::db::Run, Value> {
    let run = match state.runs.create_with_images(child_session, task, None) {
        Ok(r) => r,
        Err(e) => {
            if let Some(busy) = e.downcast_ref::<crate::db::SessionBusy>() {
                return Err(json!({
                    "ok": false,
                    "busy": true,
                    "error": format!("队友正在跑（run {}），先 wait_teammate", busy.active_run_id),
                    "run_id": busy.active_run_id,
                }));
            }
            if e.downcast_ref::<crate::db::SessionGone>().is_some() {
                return Err(json!({ "ok": false, "error": "队友会话已被删除" }));
            }
            // 分组并发上限（父会话 + 子会话合计）：是本次派活的对象不合适，
            // 不是宿主故障。文案要给可执行出路，而不是「创建队友任务失败」这种无信息告警。
            if let Some(full) = e.downcast_ref::<crate::db::ConcurrencyFull>() {
                return Err(json!({
                    "ok": false,
                    "error": format!(
                        "本会话（含子会话）同时最多 {} 个任务在跑（当前 {} 个）。先 wait_teammate 收掉一个，\
                         或自己把这件事做完，再派新的。",
                        full.limit, full.active
                    ),
                }));
            }
            tracing::error!(child = %child_session, "创建队友任务失败: {e:#}");
            return Err(json!({ "ok": false, "error": format!("创建队友任务失败: {e}") }));
        }
    };
    // 必须经 RunManager 的 spawn（带 panic 兜底）；裸 spawn 会让 panic 永久卡住该会话。
    if !state.runs.spawn_run(&run.id) {
        tracing::error!(run = %run.id, "run 启动回调未登记（装配不完整），队友未启动");
        return Err(json!({
            "ok": false,
            "error": "队友任务已入库但未能启动（宿主装配不完整，宿主日志有记录）：\
                      它会停在 pending，重启后的恢复调度会捡起它",
            "run_id": run.id,
        }));
    }
    Ok(run)
}

fn teammate_json(child: &Session, role: &str, status: Option<&str>, run_id: Option<&str>) -> Value {
    json!({
        "name": child.title,
        "session_id": child.id,
        "role": role,
        "status": status,
        "run_id": run_id,
    })
}

/// 申请回执里的 `teammate`：公共形状 + `can_spawn`（见 [`CAN_SPAWN`]）。
///
/// **只有申请回执带它**：这个字段讲的是「这个队友能不能再带队」，而等结论 / 名册 /
/// 删除那些回执回答的是别的问题。把它撒到六个工具的同名对象上，就等于多出五处要
/// 同步的形状，而没有任何一个消费者会读它们。
fn request_teammate_json(
    child: &Session,
    role: &str,
    status: Option<&str>,
    run_id: Option<&str>,
) -> Value {
    let mut t = teammate_json(child, role, status, run_id);
    t["can_spawn"] = json!(CAN_SPAWN);
    t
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
    match state.db.claim_subagent_delivery(run_id, "inject") {
        Ok(true) => {}
        Ok(false) => return false, // 已由 `wait_teammate` 交付
        Err(e) => {
            tracing::error!(run = %run_id, "认领队友回注失败（本次不回注）: {e:#}");
            return false;
        }
    }
    let summary = state.db.subagent_summary(&child.id).unwrap_or_else(|e| {
        tracing::warn!(child = %child.id, "读取队友结论失败: {e:#}");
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
    let role = crate::session_roles::effective(&state.db, &child.id);
    let active = state.db.session_has_active_run(&child.id).unwrap_or(false);
    if active && !force {
        let run_id = match state.db.latest_run(&child.id) {
            Ok(r) => r.map(|r| r.id),
            Err(e) => {
                tracing::warn!(
                    child = %child.id,
                    "判定队友是否在跑时读不到最近一次任务，回执将缺 run_id: {e:#}"
                );
                None
            }
        };
        return json!({
            "ok": false,
            "busy": true,
            "error": format!(
                "队友「{}」正在跑（run {}）。先 wait_teammate，或 force=true 先停止再删除。",
                child.title,
                run_id.as_deref().unwrap_or("?")
            ),
            "run_id": run_id,
        });
    }
    if active {
        let killed = state.tools.kill_background_tasks_of_session(&child.id);
        if killed > 0 {
            tracing::info!(child = %child.id, count = killed, "删除队友前终止其后台任务");
        }
        state.runs.cancel_session_runs(&child.id);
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
    let last_summary = state.db.subagent_summary(&child.id).unwrap_or_else(|e| {
        tracing::warn!(child = %child.id, "删除队友前读取结论失败: {e:#}");
        None
    });
    let last_conclusion = child_conclusion(state, &child.id);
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
            last_run
                .as_ref()
                .map(|r| r.id.as_str())
                .unwrap_or("（没有任务）"),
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
    if let Err(e) = crate::session_models::remove(&state.db, &child.id) {
        tracing::warn!(child = %child.id, "队友已删除，但会话级模型残留剔除失败: {e:#}");
    }
    if let Err(e) = crate::session_roles::remove(&state.db, &child.id) {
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

#[cfg(test)]
mod tests;
