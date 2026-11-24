//! 轮次循环的**配套判据**：续写提示常量、只思考无正文的判定、结论摘要抽取与落库、
//! 以及工作区上下文段的注入标记。
//!
//! 从 `agent/mod.rs` 切出（2026-11-15）。切分只改位置与可见性，**语义一行未改**：
//! 这些条目原先夹在 `run_chat` / `run_exec` 之间，使主模块长期停在 1500 行以上；
//! 它们与轮次编排正交——轮次循环只是「调用它们」，不关心内部判据。
//!
//! 可见性一律 `pub(super)`：只有 `agent` 自己的子模块（`run_loop` / `stream_round` /
//! `tool_round`）需要它们，模块外不得直接依赖这些实现细节。

use super::*;

// ---------------------------------------------------------------------------

/// 空轮（无工具调用且无正文）时回填给模型的续写提示。
///
/// 不指责模型"出错"（多数情况是上游流异常收尾，模型自己也只看到断流），
/// 只明确要求它给出实质性动作：要么调用工具，要么写出正文结论。
pub(super) const EMPTY_ROUND_HINT: &str = "（系统提示：你上一轮既没有调用任何工具，也没有输出任何正文内容，任务尚未完成。请继续：需要查证/执行就调用相应工具；若已完成，调用 finish_task 结束。）";

/// 模型只吐正文、未调用 finish_task 就停下来时的追问。
///
/// 旧行为把「无工具调用 + 有正文」当最终回答，模型常在开场白或中途总结处结束。
/// 现在追问一次把它拉回来继续干活；**整轮只追问一次**，第二次仍以正文收尾就按完成结束。
///
/// 文案不得写「只输出正文不会结束会话」——那已不成立（实测：模型会逐字复述同一段正文，
/// 于是任务被记成 error，而答案其实已经交付完）。按实际行为说：再做就调用工具，
/// 交付完了就 finish_task，否则这段正文就是最终结果。
pub(super) const FINISH_NUDGE_HINT: &str = "（系统提示：你上一轮只输出了正文、没有调用任何工具。还有未完成的查证/编码/测试就继续调用相应工具；\
确实已经交付完整结果时，调用 finish_task 给出结论摘要。若下一轮仍然只输出正文，任务将以那段正文作为最终结果结束。）";

/// 输出截断（finish_reason=length）时回填给模型的续写提示。
pub(super) const TRUNCATION_HINT: &str = "（系统提示：你上一条输出因达到 max_tokens 输出上限被截断，未能完成。请从截断处继续完成任务；如需调用工具请精简参数内容，避免再次截断。完成后调用 finish_task。）";

/// 输出未完成（截断 / 断流）时自动追问模型续写的次数上限。
///
/// 取 2：一次通常能拉回来；上游持续没送完时追问也得停下（否则会在一轮里无声地
/// 反复打转，既烧 token 又让人看不见进度）。
///
/// **只管「环境没送完」那两类**（`finish_reason=length` 与流中断）；「模型只想不写」
/// 单独用 [`MAX_REASONING_CONTINUES`]。
pub(super) const MAX_CONTINUES: u32 = 2;

/// 「模型只输出了思考、没有正文」的追问上限。**与 [`MAX_CONTINUES`] 分开计数**：
/// 前者是环境没送完，它是模型一个字正文都没写（行为问题）。实测：同一 run 两次
/// `reasoning_only` 曾把共用配额打到 2/2，此后一次真截断只能失败退出。
/// 取 3：偶发「想完了忘了写」拉回成功率高，但连追 3 次仍不写就该以 error 收尾。
pub(super) const MAX_REASONING_CONTINUES: u32 = 3;

/// 单轮**流中断后接着写**的次数上限。
///
/// 与 [`MAX_CONTINUES`] 分开：它管的是传输层断流（一个任务里可能被掐断多次），
/// 而上面那个管的是「模型自己没说完」。两者各自计数、互不占用，但都有界。
pub(super) const MAX_STREAM_CONTINUES: u32 = 3;

/// 一个任务最多跑多少个 **LLM 轮次**（不含压缩 / 续写这些子调用）。
///
/// # 为什么必须有（2026-11-24，对照 goose / OpenHands 之后发现的洞）
///
/// 本仓原先**既无轮次上限、也无单任务总时限**：`RetryLimits::FULL` 不设 `total`，
/// `RETRY_DELAYS_SECS` 只限一次调用的重试次数。于是「模型在同一个错误上反复试」可以
/// 一直跑到用户手动停——每一轮都消耗上游 token，而没有任何读数说明它在转圈。
/// goose 有 `GOOSE_MAX_TURNS`（默认 1000），OpenHands 有 `max_iterations`（500）。
///
/// 取 **120**：本仓实测的复杂任务（重构 + 多文件编辑 + 反复验证）通常在 20-40 轮内收敛；
/// 120 是 3-6 倍余量，够覆盖长任务，又能在真正的死循环里及时止损。
/// **不取 1000 那种量级**——单用户自托管场景下没人会盯着一个跑了几百轮的对话，
/// 越早把「它转圈了」变成一条用户看得见的记录越好。
///
/// 超限走 `error` 终态而不是 `done`：任务没完成，把它标成成功会让用户以为交付了。
pub(super) const MAX_ROUNDS: u32 = 120;

/// 上游没给出结束信号就断流时回填给模型的续写提示。
///
/// 与 [`TRUNCATION_HINT`] 分开的理由是**原因不同、模型该做的事也不同**：截断是本地
/// `max_tokens` 设小了（精简参数或调大配置就行），断流是链路上被掐断（与模型自己的
/// 输出长度无关，重试同样长度的内容往往就过去了）。混成一句会让模型误以为是自己太长。
pub(super) const STREAM_BREAK_HINT: &str = "（系统提示：上一条输出在传输中被中断（上游未给出结束信号），内容可能停在半句。请从断点处接着往下写，不要重复已经写过的部分；如需调用工具，请重新完整地发出调用。完成后调用 finish_task。）";

/// 模型只输了思考、没有正文时回填的追问。
///
/// 真实形态（用户报的「输出只有思考内容」）：推理模型把全部预算花在思考上、或上游在
/// 思考阶段就收尾，于是前端只看到一个思考块、正文一个字都没有。
/// 旧实现把它当「空轮」——追问的文案是「你没有输出任何内容」，与模型看到的事实不符
/// （它明明写了很长的思考），于是模型往往再想一遍还是不写正文。这里明确告诉它：
/// 思考已经收到了，现在要的是正文。
pub(super) const REASONING_ONLY_HINT: &str = "（系统提示：你已经输出了思考内容，但没有任何正文。请**直接给出正文**：给出结论、或调用相应工具推进任务，不要再输出一次思考。确实已经交付完整结果时，调用 finish_task 给出结论摘要。）";

/// 「本轮只有思考、没有正文」在 `finish_reason` 里的哨兵值。
///
/// 由 `stream_round` 在流正常结束但正文为空、思考非空时写入：它**不是**上游的
/// finish_reason（SSE 里没有这个取值），而是本层与轮次循环之间的内部信号。
/// 借用同一个字段而不是新加一个返回位，是为了不改「谁负责收尾」的那条主线。
pub(super) const REASONING_ONLY_REASON: &str = "reasoning_only";

/// 「上游没说完就断开，但已收到部分输出」在 `finish_reason` 里的哨兵值。
///
/// 同上，也不是上游取值：断流本身是个 `LlmError`，但**已收到内容**时不能走
/// 「重发本轮流」——那会让已转发给前端的半截正文再出现一遍。`stream_round`
/// 因此把「已收到的部分」当成本轮结果返回，用这个值告知调用方「这是半截，得续写」。
pub(super) const INCOMPLETE_REASON: &str = "incomplete";

/// 从 `finish_reason` 推断「本轮只输了思考、没有正文」。
///
/// 判据三条，缺一条都会产生误报或漏报：
///
/// 1. **有思考**且**无正文**；
/// 2. `finish_reason` 不是 `length`（那是「字数撞上限」，处置是提示模型精简重发，
///    与「只想不写」不同）；
/// 3. **本轮没有工具调用**（`has_tool_calls == false`）。
///
/// 第 3 条是 2026-11-23 补的，它修的是一条**说假话的日志**而不是行为缺陷：
/// 推理模型几乎每一轮都是「写一段思考 + 发一个工具调用 + 不写散文」，`has_text`
/// 只看 `content`，于是这类正常轮次全被记成「只输出了思考内容」。实测 8940 次
/// 流式调用里 8905 次是 `finish_reason="tool_calls"`，1383 条 WARN 里真正走到
/// 追问的只有 1 次——哨兵在带工具调用的分支上根本没人消费，功能一直是对的，
/// 是日志把信号淹了。
///
/// 调用点只在流**正常结束**的路径上（断流由 `Incomplete` 单独处理），因此不必再判一遍。
pub(crate) fn reasoning_only_finish(
    reason: Option<&str>,
    reasoning_seen: bool,
    has_content: bool,
    has_tool_calls: bool,
) -> bool {
    reasoning_seen && !has_content && !has_tool_calls && reason != Some("length")
}

/// 从本轮 tool 结果里**反向**取第一个 finish_task 的成功结果。
///
/// 扫描规则（本函数是唯一一份）：
///
/// - 只认 `role == "tool"` 的消息（其余角色：`assistant` 即**本轮边界**，遇则停；
///   其它角色继续往前找）；
/// - 正文不是合法 JSON 对象的跳过（`persist_tool_results` 会 pretty-print，
///   解析必须吃得下带换行的 JSON）；
/// - 命中后返回**第一个**（即最新的那个）——同轮多个同种结果时取最后一个，
///   正是 `iter().rev()` 的结果。
fn last_tool_result(messages: &[ChatMessage]) -> Option<serde_json::Value> {
    for m in messages.iter().rev() {
        if m.role != "tool" {
            if m.role == "assistant" {
                break;
            }
            continue;
        }
        let Some(raw) = m.content.as_deref() else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        if v.get("finished").and_then(|x| x.as_bool()) == Some(true)
            && v.get("ok").and_then(|x| x.as_bool()) == Some(true)
        {
            return Some(v);
        }
    }
    None
}

/// 从本轮已回填的 tool 结果里抽出 finish_task 的 summary（可空）。
///
/// 调用点在 `execute_tool_round` 之后，messages 末尾已是本轮全部 tool 结果。
/// 同轮多个 finish_task（模型幻觉）取最后一个成功结果。
pub(crate) fn last_finish_summary(messages: &[ChatMessage]) -> Option<String> {
    let v = last_tool_result(messages)?;
    Some(
        v.get("summary")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string(),
    )
}

/// 终态结论落库：模型只把结论写进 `finish_task.summary`、本轮没吐任何正文时补一条 assistant 消息。
///
/// 为什么必须补：`finish_run` 在终态时删掉该 run 的全部重型事件，只留一条 `outcome` 摘要
/// （见 `db::outcome_payload`），前端刷新/重放对终态 run 一律改从 `messages` 表加载。
/// 于是若结论只存在于 `Done` 事件与折叠的工具卡里，**F5 之后用户在对话流里看不到答案正文**。
///
/// 正文与 summary 相同（模型自己说过一遍）时不补，避免同一段话出现两条气泡。
///
/// 返回新行 id（写了一行才 `Some`）：调用方要拿它发 `BlockPersisted`，
/// 把被这条结论行吸收掉的 live 块（`carry` 里那几段）报成「已落库」。
pub(crate) fn persist_finish_summary(
    state: &SharedState,
    session_id: &str,
    text: &str,
    body: &str,
) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == body.trim() {
        return None;
    }
    match state
        .db
        .insert_message(session_id, NewMessage::assistant(text))
    {
        Ok(m) => Some(m.id),
        Err(e) => {
            // 不阻断收尾：Done 事件已带正文，本轮视图正常，只是刷新后这条结论只剩工具卡。
            tracing::warn!(session = %session_id, "终态结论落库失败（刷新后只剩工具卡）: {e:#}");
            None
        }
    }
}

// `resolve_builtin_tool` 以 `pub(crate)` 转出（测试与其它模块要判断工具名归一，
// 不该各自照抄一份容错匹配规则）。
// 其余三个只在 agent 内部使用，保持私有导入。

// 工具调用序列自愈（归位 / 孤儿修补 / 占位构造）已抽到 `agent/tool_calls.rs`——
// 那四条只操作 `Vec<ChatMessage>`，不碰 AppState / DB / LLM 客户端。
// 这里只转出，保证调用点与既有回归用例一字不改。

/// `mcp_reconnect` 工具的实现：连接 / 重连 MCP server，返回结构化结果（含工具清单）。
///
/// `server="*"` 只重连**当前已连接**的：它的本意是「刷新已加载的工具」。若把未连接的也
/// 一并连上，一次调用就会把全部外部工具灌进上下文——实测 5 个 server 394 个工具 ≈ 21 万
/// token，正是本工具要帮模型避免的事。加载某个 server 请传它的名字。
pub(crate) async fn run_mcp_reconnect(
    state: &AppState,
    cwd: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    let Some(server) = args.get("server").and_then(|v| v.as_str()).map(str::trim) else {
        return serde_json::json!({ "ok": false, "error": "缺少 server 参数（server 名称，或 \"*\" 表示重连当前已连接的全部）" });
    };
    if server.is_empty() {
        return serde_json::json!({ "ok": false, "error": "server 不能为空" });
    }
    if server == "*" {
        let connected: Vec<String> = state
            .mcp
            .status(cwd)
            .await
            .iter()
            .filter(|s| s.get("status").and_then(|v| v.as_str()) == Some("connected"))
            .filter_map(|s| s.get("name").and_then(|v| v.as_str()).map(str::to_string))
            .collect();
        if connected.is_empty() {
            return serde_json::json!({
                "ok": false,
                "error": "当前没有已连接的 MCP server（\"*\" 只重连已连接的；要加载某个 server，直接传它的名称）",
            });
        }
        let mut results = Vec::new();
        for n in &connected {
            results.push(state.mcp.reconnect_status(cwd, n).await);
        }
        let all_ok = results
            .iter()
            .all(|r| r.get("ok").and_then(|v| v.as_bool()).unwrap_or(false));
        return serde_json::json!({ "ok": all_ok, "results": results });
    }
    // 名字打错时列出真实可选名字：首轮清单只列「未连接」的，模型连上后可能忘掉完整集合，
    // 而路由到「未找到」却不给候选，只会让它换一个名字再猜一次。
    let configured = state.mcp.configured_names(cwd).await;
    if !configured.iter().any(|n| n == server) {
        return if configured.is_empty() {
            serde_json::json!({ "ok": false, "error": format!("未找到 MCP server `{server}`：本机未配置任何 MCP server") })
        } else {
            serde_json::json!({
                "ok": false,
                "error": format!("未找到 MCP server `{server}`。已配置的 server：{}", configured.join("、")),
            })
        };
    }
    let mut r = state.mcp.reconnect_status(cwd, server).await;
    // 成功时明确告知生效时机：模型常误以为「要等用户再发一条消息」而停止工作。
    if r.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        if let Some(obj) = r.as_object_mut() {
            obj.insert(
                "note".into(),
                serde_json::json!("已连接。它的工具从你的下一轮起进入可用工具列表，可直接调用。"),
            );
        }
    }
    r
}
/// `/命令名` 的人入口：技能之外还解析命令（见 `augment`）。
/// `pub(crate)`：测试要从其他模块验「人机双入口读出同一份正文」。
/// 读取某会话的 LLM 配置：会话级模型优先，否则默认模型。
///
/// 模型选择因此是会话级属性：两个会话可同时使用不同模型；会话未显式指定（或指定的模型已失效）
/// 时行为与旧版全局选择逐一一致。
///
/// 返回值第二项是该模型的**自述事实**（配置名 / 上游模型 id / 是否支持图片输入）——
/// 与请求配置同一次解析得出，因此系统提示词里的模型与实际请求用的那个不可能分叉。
pub(crate) async fn load_llm_config(
    state: &AppState,
    session_id: &str,
) -> Option<(LlmConfig, crate::settings::ModelIdentity)> {
    let cfg = crate::settings::active_model_for_session(&state.db, Some(session_id))?;
    // 思考计划要在把字段移进 `LlmConfig` **之前**算：`thinking_plan` 借用整个 cfg，
    // 而下面的结构体字面量会逐个 move 这些 String 字段。
    //
    // 归一责任全在 `crate::thinking`（等级按模型能力收敛 + 格式探测 + 预算按答案空间收敛），
    // 调用点不需要知道任何映射规则。
    let thinking = cfg.thinking_plan();
    // 自述事实必须在把字段 move 进 `LlmConfig` **之前**投影（`identity()` 借用整个 cfg）。
    let identity = cfg.identity();
    Some((
        LlmConfig {
            base_url: cfg.base_url,
            api_key: cfg.api_key,
            model: cfg.model,
            context_window: cfg.context_window,
            max_tokens: cfg.max_tokens,
            vision: cfg.vision,
            thinking,
            // 会话 id 由调用方（run_exec）按当前会话填充；此处是「与具体请求无关」的模型配置。
            session_id: String::new(),
        },
        identity,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **带工具调用的轮次不算「只输出思考」**（判据本身的最小单测）。
    ///
    /// 为什么必须直接测这个函数而不是端到端跑一次：`run_loop` 里「有 tool_calls」
    /// 的分支排在哨兵检查之前，**哨兵设不设都不改变行为**——端到端用例只能验
    /// 「工具照常执行」，验不出「那行 WARN / 哨兵到底有没有被设上」。而本轮的缺陷
    /// 恰恰只在那两个副作用上（日志说谎 + 多算一次续写配额）。
    ///
    /// 反向对照：去掉 `!has_tool_calls` → 第一条断言红。
    #[test]
    fn 带工具调用不算只输出思考() {
        // 思考 + 工具调用 + 无正文：这是推理模型**每一轮**的正常形态，不得判成只想不写
        assert!(
            !reasoning_only_finish(Some("tool_calls"), true, false, true),
            "带工具调用的轮次只该是「想一下、调工具」，不该触发正文追问"
        );
        // 思考 + 无工具调用 + 无正文：这才是真正要追问的形态
        assert!(
            reasoning_only_finish(Some("stop"), true, false, false),
            "什么都不做只写思考的轮次必须追问"
        );
        // 有正文时永远不算（无论有没有工具调用）
        assert!(!reasoning_only_finish(Some("tool_calls"), true, true, true));
        assert!(!reasoning_only_finish(Some("stop"), true, true, false));
        // 没有思考时不算
        assert!(!reasoning_only_finish(Some("stop"), false, false, false));
        // 撞 max_tokens 不算（那一档有自己的处置）
        assert!(!reasoning_only_finish(Some("length"), true, false, false));
    }
}
