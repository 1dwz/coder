//! 文件触发的知识库条目注入：模型读到 / 改过某类文件时，宿主替它补一条**真实的 `use_skill` 调用对**。
//!
//! # 为什么是「补一条工具调用」而不是把正文塞进 system
//!
//! `use_skill` 是这套系统的**唯一**「取知识库条目正文」入口。把同一份正文再塞一个 system 变量，
//! 就有了两条入口：一条常驻、一条按需，两边迟早对不上（比如条目文件被改了，system 里那份
//! 是这一轮开头读的，工具结果那份是刚读的）。补一条工具对则只有一个语义：
//! **加载条目 = 一次 use_skill 调用**，触发者是谁（模型自己 / 宿主替它）不影响结果形状。
//!
//! 副产品是**透明**：它落库、进历史、前端渲染成普通工具卡——用户看得见「读到 .ahk → 自动
//! 加载了 AHK 知识库条目」，而不是后台悄悄多出几千 token。
//!
//! # 判重：按「整条调用对是否还在会话里」
//!
//! 用户的要求是「后续读取编辑同一类文件，只要这条工具还在会话里就跳过」。判据因此是
//! [`already_loaded`]：`messages` 里既要有声明这次调用的 `assistant(tool_calls)`，也要有
//! 对应 `tool_call_id` 的结果——**两条都在**才算「整条在场」。
//!
//! 为什么不用「有没有出现过」：压缩与硬裁剪会成对吞掉旧消息。只看「调用声明还在」会在
//! 结果被裁掉时误判「已加载」，而这恰恰是最坏的一种——模型手里没有正文，宿主却认定它有。
//!
//! # 上限
//!
//! [`crate::prompt::skills::MAX_INJECTED_SKILLS`]：先按判重过滤、再截断（顺序不可颠倒，见该常量的说明）。

use super::tool_round::execute_tool_round;
use super::*;
use crate::engine::runs::RunSink;
use crate::model::llm::{ChatMessage, ToolCall, ToolCallFunction};
use crate::platform::state::SharedState;

/// 注入用的工具名。与模型自己调用时**完全同一个名字**：前端按它查卡片展示词汇、
/// 执行期按它路由到 [`crate::prompt::skills::execute_use_skill`]。
const TOOL: &str = "use_skill";

/// 注入调用 id 的自增序号（同一毫秒内多次注入也不会撞 id）。
///
/// `tool_call_id` 是**配对键**：同一个 id 出现两条 assistant 声明会让上游把第二条的
/// 工具结果认成重复/错配。id 只要求会话内唯一，不必可读；带上毫秒与序号是为了排查时
/// 一眼看出这是宿主补的。
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn synthetic_call_id() -> String {
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("host-use-skill-{ms}-{n}")
}

/// 从一次 `use_skill` 调用的参数里取出知识库条目名（模型可能给出任何形状，解析不出即视为不匹配）。
fn called_skill(args: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(args).ok()?;
    Some(v.get("name")?.as_str()?.to_string())
}

/// 会话（`messages`）里是否已有**完整的一条**加载该条目的调用对。
///
/// 「完整」= 声明这次调用的 assistant 消息 **与** 带同一 `tool_call_id` 的 tool 结果都在。
/// 只命中一半（compaction 吞掉了其中一条）时返回 false，让调用方补一条新的——
/// 否则模型手里没有正文，宿主却认定它已经读过。
pub(crate) fn already_loaded(messages: &[ChatMessage], skill: &str) -> bool {
    let declared: Vec<&str> = messages
        .iter()
        .filter(|m| m.role == "assistant")
        .flat_map(|m| m.tool_calls.iter().flatten())
        .filter(|c| c.function.name == TOOL)
        .filter(|c| called_skill(&c.function.arguments).as_deref() == Some(skill))
        .map(|c| c.id.as_str())
        .collect();
    declared.iter().any(|id| {
        messages
            .iter()
            .any(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some(id))
    })
}

/// 本轮该补的条目：命中 `globs`、且会话里还没有完整的加载调用对（按名字排序，截断到上限）。
///
/// 抽成独立函数是为了**能单测判据**：真正执行注入要 `AppState` + `RunSink` + DB，
/// 而「该不该补」是纯逻辑。
pub(crate) fn pending(
    scope: &crate::prompt::skills::Scope,
    touched: &[String],
    messages: &[ChatMessage],
) -> Vec<crate::prompt::skills::Skill> {
    let mut want: Vec<crate::prompt::skills::Skill> =
        crate::prompt::skills::triggered(scope, touched)
            .into_iter()
            .filter(|s| !already_loaded(messages, &s.name))
            .collect();
    if want.len() > crate::prompt::skills::MAX_INJECTED_SKILLS {
        tracing::warn!(
            hit = want.len(),
            cap = crate::prompt::skills::MAX_INJECTED_SKILLS,
            "命中 globs 的知识库条目超过上限，仅补前 {} 条 use_skill（其余仍可用 use_skill 取）",
            crate::prompt::skills::MAX_INJECTED_SKILLS
        );
        want.truncate(crate::prompt::skills::MAX_INJECTED_SKILLS);
    }
    want
}

/// 补齐本条 `touched` 里命中 `globs` 却还没加载的条目。
///
/// 每一条都走**与模型自己调用完全相同的链路**（`execute_tool_round`）：广播 BlockStart →
/// 路由到 `skills::execute_use_skill` → `persist_tool_results` 落库并回填 `messages`。
/// 因此工具结果文本、`duration_ms`、前端卡片、DB 形状全都与真实调用一致，没有任何
/// 「注入专用」的分支。
///
/// 返回 `false` = DB 故障（调用方应以 error 收尾，与工具轮同一处置）。
// 参数是「一次注入所需的全部上下文」；抽成结构体只会把同一批借用再包一层，调用点更冗长。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn inject_triggered_skills(
    state: &SharedState,
    session_id: &str,
    cwd: &str,
    sink: &RunSink,
    vision: bool,
    scope: &crate::prompt::skills::Scope,
    touched: &[String],
    // 本 run 的 hook 快照（与模型自己发的那批调用同一份：`HookSet` 每 run 读一次盘，
    // 不在这里重读——重读会让「同一批 hook」变成「另一批」）。
    hooks: &crate::integrations::hooks::HookSet,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> bool {
    // 角色能力组：读不到 `use_skill` 的模式（例如只有 command / 队友能力的编排者）
    // 不该被宿主替它补一条注定被执行期拒绝的调用。判据与工具下发共用 `ToolPolicy`。
    let policy = crate::config::session_roles::effective_role(&state.db, Some(session_id))
        .map(|r| crate::prompt::roles::ToolPolicy::for_role(&r))
        .unwrap_or_else(crate::prompt::roles::ToolPolicy::unrestricted);
    if !policy.allows(TOOL) {
        return true;
    }
    let want = pending(scope, touched, messages);
    if want.is_empty() {
        return true;
    }
    for skill in want {
        let arguments = serde_json::json!({ "name": skill.name }).to_string();
        let call = ToolCall {
            id: synthetic_call_id(),
            r#type: "function".into(),
            function: ToolCallFunction {
                name: TOOL.into(),
                arguments,
            },
        };
        // 先落 `assistant(tool_calls)`：工具结果随后由 `persist_tool_results` 写入，
        // 顺序与真实轮次一致（`load_history` 按 id 排序，反过来的话重建出来就是孤儿）。
        let calls_json = match serde_json::to_string(std::slice::from_ref(&call)) {
            Ok(j) => j,
            Err(e) => {
                // 内部数据序列化失败 = 不变量被破坏，与 `run_loop` 同一处置：
                // 既记日志也发 Error 事件，否则终态 `runs.error` 为 NULL（用户看到无原因中断）。
                tracing::error!("注入 use_skill 的 tool_calls 序列化失败: {e}");
                let _ = sink.emit(&crate::contracts::event::ChatEvent::error(format!(
                    "注入 use_skill 的 tool_calls 序列化失败: {e}"
                )));
                return false;
            }
        };
        let goal_ctx = crate::engine::goal::run_goal_context(state, session_id, sink.run_id());
        let row = state.db.insert_message(
            session_id,
            NewMessage::assistant_calls(None, &calls_json)
                .with_goal(goal_ctx.as_ref().map(|ctx| ctx.as_goal_context())),
        );
        if let Err(e) = &row {
            tracing::error!(
                skill = %skill.name,
                "注入的 assistant(tool_calls) 入库失败（DB 故障？）: {e}"
            );
        }
        messages.push(ChatMessage {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(vec![call.clone()]),
            tool_call_id: None,
            images: Vec::new(),
            // 宿主补的这一轮**没有思考**：`llm::http::message_to_json` 对「带 tool_calls
            // 却没带 reasoning_content」的轮次会补一个空格占位（DeepSeek 思考模式的硬要求，
            // 键缺失即 400），所以这里留 None 是对的，不要编一段假思考。
            reasoning: None,
        });
        msg_ids.push(row.as_ref().ok().map(|m| m.id));
        tracing::info!(
            run = %sink.run_id(),
            skill = %skill.name,
            trigger = %skill.globs.join(", "),
            "文件命中知识库条目 globs，已补一条 use_skill 调用"
        );
        if !execute_tool_round(
            state,
            session_id,
            cwd,
            sink,
            std::slice::from_ref(&call),
            vision,
            // 宿主补的这一对调用与模型自己发的走**同一条**执行路径，因此也过同一批 hook：
            // 否则「文件一被读就触发的技能」能绕过 PreToolUse 守卫。
            hooks,
            messages,
            msg_ids,
        )
        .await
        {
            return false;
        }
    }
    true
}
