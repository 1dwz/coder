//! 一轮工具的完整闭环（`execute_tool_round`）：逐条广播 BlockStart → 顺序执行 → 完成即落库回填；
//! 每条的计时只属于它自己（不跟同批最慢那条共用起点与停表时刻）。
//!
//! 三段之间单向引用（主循环 → 工具轮 / 流式），因此只有被调方 `pub(super)`；
//! 对 `mod.rs` 的依赖走 `use super::*`。

use super::*;
use crate::engine::runs::RunSink;
use crate::model::llm::ChatMessage;
use crate::platform::state::SharedState;

/// 执行一轮工具调用（阶段一广播 → 阶段二顺序执行 → 阶段三落盘回填）。
///
/// 从 `run_exec` 抽出：这是「一轮工具」的完整闭环（约 280 行），与 LLM 轮次循环
/// 是**两层不同的逻辑**——前者关心模型说了什么、要不要继续，后者关心工具怎么跑、
/// 结果怎么落库。混在一起时 `run_exec` 的轮次主线被工具细节湮没。
///
/// 返回 `false` = 广播失败（DB 故障），调用方应以 error 收尾。
// 参数是「一轮工具所需的全部上下文」；抽成结构体只会把同一批借用再包一层，调用点更冗长。
#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_tool_round(
    state: &SharedState,
    session_id: &str,
    cwd: &str,
    sink: &RunSink,
    calls: &[crate::model::llm::ToolCall],
    vision: bool,
    hooks: &crate::integrations::hooks::HookSet,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> bool {
    // 归属信息：后台任务（`background_run`）据此记住自己属于哪个会话，
    // 结束时才能把结果送回正确的会话、删会话时才能判断哪些进程是它的。
    // 与 `with_cancel` 同属带外上下文——两者都从 sink / 调用参数就地取，不额外查库。
    // 子代理层级：本会话是不是子代理会话（`sessions.parent_session_id` 非空）。
    // 每工具轮查一次（与下面的 `skill_scope` 同一数量级），不是每个工具调用一次。
    // 判据住 `subagent::is_subagent_session`：下发侧（`tools::assembly`）与这里同源。
    // 两个用途共用这一个值：`ToolContext`（`request_teammate` 的深度闸门）与提问通道
    // （子代理拿不到 `AskHandle`，见下面构造 `call_ctx` 处）。
    let subagent_depth = u8::from(crate::engine::subagent::is_subagent_session(
        &state.db, session_id,
    ));
    let tool_ctx = crate::tools::ToolContext::new(cwd, vision)
        .with_cancel(sink.cancel_receiver())
        .with_owner(session_id, sink.run_id())
        .with_subagent_depth(subagent_depth);
    // 技能作用域：与下发侧、`<capabilities>` 段**同一个判据**（`skills::resolve_scope`）。
    // 执行期必须再算一次而不是信任下发侧：`use_skill` 的名字由模型给出，
    // 而作用域可能在任务中途被用户改（设置页 `skills_dir`）。这里算出的集合既是「能读到的技能」
    // 也是拒绝文案里列出的「可用知识库」——两处同源，才不会出现「提示里列了它、调用却说没有」。
    let skill_scope = crate::prompt::skills::resolve_scope(&state.db, cwd, Some(session_id));
    // 每个工具块自己的「出现时刻」在它**真正开始执行**时取（见循环里的 `emit_tool_start`）：
    // 不再让同批工具共享批次起点 —— 共享时前端给多张运行中卡片显示同一个计时，
    // 快工具会跟着最慢那条一起跳到它的耗时（操作者截图里两张卡都是 13.4s）。
    let mut prepared_args: Vec<serde_json::Value> = Vec::with_capacity(calls.len());
    // 参数 JSON 解析失败的原因（与 `prepared_args` 同下标）。
    //
    // **不得静默换成 `{}`**（2026-12 审查 P3）：旧实现 `unwrap_or(json!({}))`，于是工具只会回
    // 「缺少 path 参数」——模型据此以为自己漏了字段，**原样重发**，永远不知道是 JSON 本身坏了
    // （流式生成被截断在参数中途是最常见形态）。这也是「错误不得被压成另一种错」。
    let mut parse_errors: Vec<Option<String>> = Vec::with_capacity(calls.len());
    for call in calls {
        let (args, parse_error) = match serde_json::from_str::<serde_json::Value>(
            &call.function.arguments,
        ) {
            Ok(v) => (v, None),
            Err(e) => {
                let head: String = call.function.arguments.chars().take(200).collect();
                (
                        serde_json::json!({}),
                        Some(format!(
                            "工具参数不是合法 JSON（{e}）。收到的原始参数前 200 字符：`{head}`。\
                             请重新给出完整、闭合的 JSON 参数；参数很长时先精简或拆成多次调用。\
                             常见原因：正文里的英文双引号没转义（JSON 字符串里必须写成 \\\"，或改用中文引号「」）；\
                             也可能是参数被输出上限截断。"
                        )),
                    )
            }
        };
        parse_errors.push(parse_error);
        prepared_args.push(args);
    }

    // 工具开始只发 typed 一条（`data` 已含 `call_id`）。用闭包而不是复制一份发射代码：
    // 正常执行与三条「未执行」分支（参数坏 / 门禁拒 / hook 拒）都必须有自己的 block_start，
    // 否则后面的 block_done 对不上块 id。
    let emit_tool_start = |i: usize, started_at_ms: u64| -> bool {
        let call = &calls[i];
        let canonical = canonical_tool_name(&call.function.name);
        let args = prepared_args[i].clone();
        sink.emit(&ChatEvent::BlockStart {
            block_id: tool_block_id(sink.run_id(), &call.id),
            block_type: "tool".into(),
            parent_id: None,
            status: "running".into(),
            // `run_id` 必须随块下发：工具块是**运行期唯一的渲染来源**（`App.jsx` 在
            // `busy && blocks.length > 0` 时只渲染 blocks），而交互式工具卡片要拿它
            // 去 `POST /api/runs/:id/answer`。缺了它，卡片就只能显示「无法提交」。
            data: serde_json::json!({
                "call_id": call.id,
                "run_id": sink.run_id(),
                "tool": call.function.name,
                // 块出现时刻（Unix 毫秒）：前端对进行中的卡片按它实时计时。
                // 必须是服务端时间（重放/F5 后仍能还原起点），客户端不得拿「自己第一次
                // 看到这个块的时刻」冒充——那会让刷新后的计时从头开始。
                "started_at_ms": started_at_ms,
                // 归一化后的工具名（**展示器键**）：模型会把 `read_file` 写成 `Read-File`，
                // 执行期靠 `resolve_builtin_tool` / `normalize_fs_tool_name` 认出来，
                // 展示期必须拿到**同一个结果**——客户端再自己归一化一遍就是第二份判据
                // （两份会在新增工具/改容错规则时静默分叉）。历史路径的同名字段见
                // `agent::message_view::RenderIntent::view`。
                "view": canonical,
                "args": args,
                // 展示词汇（card 渲染意图）：卡片类型由工具语义决定，是宿主事实，
                // 收敛到后端才不会让每个客户端各写一遍。见 `tools::presentation`。
                "presentation": crate::tools::presentation::presentation_of(
                    &canonical,
                    &args,
                    true,
                ),
            }),
        })
    };

    // 单条调用的门禁裁定（工作区只读回退）。
    //
    // 判据唯一实现在 [`crate::tools::pipeline::Pipeline`]：装配期 `apply_pipeline` 与这里
    // 共用同一份逻辑。旧版把两处各写一份（这里一个闭包、装配期两个函数），
    // 曾导致执行期漏掉拦截——「闸门拦了却真的能跑」。
    //
    // 两个名字都问一次：
    // - `canonical`（归一化后的规范名）：内置工具的变形名由它覆盖；
    // - 原始名：MCP 的分发按原始全名精确路由。
    let pipeline = crate::tools::pipeline::Pipeline::new(cwd);
    // 角色能力组：与下发侧 `build_tool_defs` 同一份判据（`roles::ToolPolicy`）。
    // 下发侧剔除解决「模型看不见」，这里再拒一次解决「模型凭历史记忆幻觉出同名调用」——
    // 只做前者会留下一条绕过角色契约的旁路。
    let role_policy = crate::config::session_roles::effective_role(&state.db, Some(session_id))
        .map(|r| crate::prompt::roles::ToolPolicy::for_role(&r))
        .unwrap_or_else(crate::prompt::roles::ToolPolicy::unrestricted);
    let verdict = |tool_name: &str, args: &serde_json::Value| -> Option<String> {
        let canonical = canonical_tool_name(tool_name);
        pipeline
            .check(&canonical, tool_name)
            .reason
            .or_else(|| role_policy.check_call(&canonical, args))
    };
    // 阶段二：普通工具顺序执行。
    //
    // results/elapsed 按原始下标回填，最终按 calls 顺序统一入库，保证 DB 顺序确定。
    let mut results: Vec<Option<serde_json::Value>> = vec![None; calls.len()];
    let mut elapsed: Vec<u64> = vec![0; calls.len()];
    // 提问时限（本轮所有工具调用共用）：按设置项 `ask_timeout_secs` 解析，
    // 唯一实现在 `ask::setting_ask_timeout`。
    //
    // **在循环外算一次**：设置读取是一次 DB 查询，而工具轮内可能有多条调用；放在循环里
    // 会让每条调用都查一遍库（本文件开头的注释说的就是「每工具轮读一次」）。
    let ask_timeout = crate::engine::ask::setting_ask_timeout(&state.db);
    // 本轮是否登记过挂起提问（登记了就要在结果落库之后清标记，见循环末尾）。
    let mut ask_waited = false;
    // 本批工具结果产出的图片（工具名 + 图片），**整批结束后**由 `flush_tool_images` 统一追加。
    let mut pending_images: Vec<(String, Vec<ImagePart>)> = Vec::new();
    // 每完成一条工具就立即落库 + 广播 BlockDone（传单元素切片）：`elapsed_ms` 就是该工具
    // 自己的耗时，不等到整批结束再统一广播（否则快工具会跟着最慢那条一起停表）。
    macro_rules! persist_i {
        ($i:expr) => {{
            if !persist_tool_results(
                state,
                session_id,
                sink,
                &calls[$i..=$i],
                &results[$i..=$i],
                &elapsed[$i..=$i],
                messages,
                msg_ids,
                &mut pending_images,
            ) {
                return false; // DB 故障：以 error 收尾
            }
        }};
    }
    for (i, call) in calls.iter().enumerate() {
        // 协作式取消：同一轮可能有多条工具调用，每执行前检查一次。
        // 否则模型一轮发 N 条长命令时，Stop 要等到全部跑完（可达数分钟）才生效。
        if sink.cancelled() {
            tracing::info!(run = %sink.run_id(), "任务被取消，跳过剩余工具调用（第 {i}/{} 条）", calls.len());
            // 剩余工具留空结果占位，保持 calls ↔ results 配对；同样要有自己的 block_start
            // 与完成事件（不能对不存在的块发 block_done）。
            for j in i..calls.len() {
                if results[j].is_none() {
                    if !emit_tool_start(j, crate::platform::clock::unix_millis()) {
                        return false;
                    }
                    results[j] = Some(serde_json::json!({
                        "ok": false,
                        "error": "任务已取消，该工具未执行",
                    }));
                    persist_i!(j);
                }
            }
            break;
        }
        let tool_name = call.function.name.clone();
        // 参数 JSON 坏了：直接回结果，不交给 hook、也不执行（理由见上面 `parse_errors`）。
        if let Some(reason) = &parse_errors[i] {
            tracing::warn!(
                run = %sink.run_id(),
                tool = %tool_name,
                "工具参数 JSON 解析失败，未执行"
            );
            if !emit_tool_start(i, crate::platform::clock::unix_millis()) {
                return false;
            }
            results[i] = Some(serde_json::json!({ "ok": false, "error": reason }));
            persist_i!(i);
            continue;
        }
        let mut args = prepared_args[i].clone();
        // 规范名只算一次：下面的「是不是提问工具」「是不是写类文件工具」都判它。
        // 各算一次会在容错规则变化时出现「一处认出来、另一处没认出来」。
        let canonical_name = canonical_tool_name(&tool_name);
        // 执行事实的「跑的是什么」必须在**工具执行之前**取出：`args` 随后被移动进工具。
        let exec_command = crate::engine::verification::command_of(&args).map(str::to_string);
        // **第二道保险**（判据与下发侧同一函数）：工作区目录不存在时，写类与执行类一律拒绝。
        // 受限工具本就不在下发的 `tools` 数组里，但模型仍可能幻觉出同名调用（或它的变形名，
        // 如 `write-file`）。这里必须显式拒绝——否则会落到下面的正常分发路径去改本机文件 /
        // 执行命令，那正是这道门禁要挡掉的东西。
        if let Some(reason) = verdict(&tool_name, &prepared_args[i]) {
            tracing::info!(
                run = %sink.run_id(),
                tool = %tool_name,
                "工作区目录不存在（只读回退），拒绝执行写类工具"
            );
            if !emit_tool_start(i, crate::platform::clock::unix_millis()) {
                return false;
            }
            results[i] = Some(serde_json::json!({ "ok": false, "error": reason }));
            persist_i!(i);
            continue;
        }
        // **PreToolUse hook**（claude / codex 兼容）：模型已经决定要调什么，此刻就是
        // 「动手之前」——它是唯一能拦住一次调用的时机。
        //
        // 三个出口逐一接线（缺一条就等于少一半语义）：
        // - 拒绝 → 该调用不执行，把理由作为工具结果回给模型（模型据此改道）；
        // - `updatedInput` → **实际执行用的是 hook 改过的参数**，而块里展示的仍是模型的原始请求
        //   （用户要能看见「模型想做什么」，也要能看见「hook 改成了什么」，两者都要留痕）；
        // - `additionalContext` → 拼进本次工具结果，模型下一轮就能看到。
        let mut hook_notes: Vec<String> = Vec::new();
        if !hooks.is_empty() {
            // `edit_file` 的批量形态（`files[]`）**逐文件**过 `PreToolUse`（2026-12 对抗审查 P1）。
            //
            // 为何必须拆：`claude_input` 只把**顶层** `path` 译成 `file_path`，而 `files[]`
            // 里的路径原样没动。于是「只允许改工作区里的文件」这类守卫会验顶层那个文件、
            // 验过并放行，而实际写的是另一个路径——`ran=1`、`errors` 空，与「守卫真的
            // 通过了」完全同形，事后也看不出来。
            //
            // 语义：一个文件一次 hook 调用（Claude 的契约就是一次一个 `file_path`）；
            // 批量编辑是「要么全成、要么全不成」，所以任一个 deny 即整批拒绝。

            let batch = if canonical_name == "edit_file" {
                crate::integrations::hooks::matcher::edit_batch_targets(&args)
            } else {
                Vec::new()
            };
            // **必须在这里定住**：单文件 `files[]` 批量与「非批量」的 targets 长度都是 1，
            // 用 `targets.len()` 判会把单文件批量误当成单调用（`updatedInput` 会整批覆盖参数）。
            let is_batch = !batch.is_empty();
            // `None` = 用原 `args`（非批量形态）。
            let targets: Vec<Option<serde_json::Value>> = if is_batch {
                batch.into_iter().map(Some).collect()
            } else {
                vec![None]
            };
            let mut blocked: Option<String> = None;
            for target in &targets {
                let hook_args = target.as_ref().unwrap_or(&args);
                let decision = hooks
                    .pre_tool_use(
                        session_id,
                        sink.run_id(),
                        crate::integrations::hooks::ToolCall {
                            canonical: &canonical_name,
                            raw_name: &tool_name,
                            call_id: &call.id,
                            args: hook_args,
                        },
                    )
                    .await;
                if let Some(text) = decision.context_text() {
                    hook_notes.push(text);
                }
                for msg in &decision.system_messages {
                    // 日志同样只留虚拟标识：hook 脚本可能把文件正文（含真实 token）打进提示里。
                    tracing::info!(
                        run = %sink.run_id(),
                        "hook 提示: {}",
                        crate::security::tokens::real_to_virtual(msg)
                    );
                }
                if decision.blocked {
                    blocked = Some(decision.reason);
                    break;
                }
                if let Some(updated) = decision.updated_input {
                    if !is_batch {
                        tracing::info!(
                            run = %sink.run_id(),
                            tool = %tool_name,
                            "PreToolUse hook 改写了参数（执行用新参数，卡片仍显示模型的原始请求）"
                        );
                        args = updated;
                        // 角色文件限制 / 工作区只读回退是在 hook 之前按原参数判的：改写后的
                        // 参数必须再过一次同一道裁定，否则 hook 能把路径换成正则之外的值。
                        if let Some(reason) = verdict(&tool_name, &args) {
                            blocked = Some(format!("hook 改写后的参数未通过校验：{reason}"));
                            break;
                        }
                    } else {
                        // 批量形态下 hook 改写的是**单个文件**的参数，而此时 `args` 里是整批：
                        // 合并回去会让一部分文件用改写值、另一部分用原值，而那种混合状态
                        // 没有任何人会去校对。所以忽略并留痕，不把它当成成功。
                        tracing::warn!(
                            run = %sink.run_id(),
                            tool = %tool_name,
                            "批量 edit_file 下 hook 改写了参数，已忽略（无法合并回整批；如需改写请逐文件调用）"
                        );
                    }
                }
            }
            if let Some(reason) = blocked {
                tracing::info!(
                    run = %sink.run_id(),
                    tool = %tool_name,
                    "PreToolUse hook 拒绝执行: {reason}"
                );
                if !emit_tool_start(i, crate::platform::clock::unix_millis()) {
                    return false;
                }
                results[i] = Some(serde_json::json!({
                    "ok": false,
                    "error": format!("hook 拒绝执行 {canonical_name}：{reason}"),
                }));
                persist_i!(i);
                continue;
            }
        }
        // 内置工具名容错匹配（模型常仿照命名幻觉出 use-skill 等），
        // use_skill 为内置工具（读取技能文档），其余走内置工具集分发
        // 该调用**真正开始执行**才广播 block_start：`started_at_ms` 是这一次调用的起点，
        // 不与其他调用共享（共享起点会让快工具跟着最慢那条一起计时）。
        if !emit_tool_start(i, crate::platform::clock::unix_millis()) {
            return false;
        }
        let started = std::time::Instant::now();
        // 工具执行必须与取消信号竞速。**这是「停止按钮无效」的核心修复**：
        // 循环顶部（上面那条 `sink.cancelled()`）只在进入工具**之前**检查，
        // 一旦进入工具的 `.await` 就没有第二次机会——长时工具（background_wait 上限
        // 24 小时、run_command 上限 5 分钟）会让 run 一直卡在工具里，
        // 用户点停止后信号已发出却无人接收。
        //
        // 取消即 drop 工具 future：
        // - `run_command` 设了 `kill_on_drop(true)`，其子进程会随之被杀（无泄漏）；
        // - `background_wait` 自身已感知取消并返回说明，不会走到这里被 drop；
        // - 其余工具（读文件/编辑/MCP/插件）drop 只放弃等待，无副作用残留。
        // 本调用的执行上下文（在工具轮共享的 `tool_ctx` 基础上补一层「这是哪一次调用」）。
        //
        // 为什么必须逐调用构造：`ask_user_question` 要把用户的回答投给**正在等待的那一次
        // 工具调用**，而 `call_id` 是每次调用独有的（同一个 ctx 无法表达）。其余字段
        // 原样继承，工具看到的行为与之前完全一致。
        //
        let mut call_ctx = tool_ctx.clone();
        // 子代理会话**不给提问通道**（判据：深度 ≥ 1 即子代理会话）：它的问题卡片落在
        // **它自己的**会话里，而那个会话不进侧栏——用户在主视图里根本看不到，只会挂到超时
        // 才由超时文案收场。让它当场如实拒绝（`ask::execute` 的 `None` 分支），模型就会把
        // 「需要用户拍板」这件事带回父会话（`request_teammate` 的描述里也这么要求）。
        if subagent_depth == 0 {
            call_ctx = call_ctx.with_ask(crate::engine::ask::AskHandle {
                registry: std::sync::Arc::clone(state.tools.ask_registry()),
                run_id: sink.run_id().to_string(),
                call_id: call.id.clone(),
            });
        }
        // 提问时限用本轮开头算好的那个（`ask_timeout`）：`ask::execute` 只读 `ctx` 里的值。
        let call_ctx = call_ctx.with_ask_timeout(ask_timeout);
        // 提问前落一枚「正停在提问上」的持久标记（含截止时刻）。
        //
        // 为什么必须在**进入等待之前**写：进程在等待期间被杀（本项目自迭代构建时看门狗
        // 重启正是这种情形）时，历史里只剩一条「声明了调用却没有结果」的 assistant 行，
        // 重启恢复会给它补「结果缺失」占位，模型于是当作「用户没回答」继续执行——用户
        // 看到的是「问题卡片还在屏幕上，后台已经在跑下一条命令」（2026-11-27 实测）。
        // 标记只补「截止时刻」这一项查不出来的事实：是不是停在提问上，由历史判（见
        // `db::Db::dangling_tool_calls`），所以写失败也只是按完整时限重新计时，仍会续等。
        if canonical_name == crate::engine::ask::TOOL_NAME {
            match state.db.set_blocked_ask(
                sink.run_id(),
                &crate::platform::db::BlockedAsk {
                    call_id: call.id.clone(),
                    // Unix 秒：与本仓其它复用标记同口径（重启后仍可比）。
                    deadline_unix: crate::platform::clock::unix_secs() + ask_timeout,
                },
            ) {
                Ok(()) => ask_waited = true,
                Err(e) => tracing::warn!(
                    run = %sink.run_id(),
                    "挂起提问标记写入失败（重启后按完整时限续等）: {e:#}"
                ),
            }
        }
        // 写类文件工具的**改动统计**（交付里 `files` 块的唯一来源，见 `crate::engine::file_edits`）：
        // 执行前拍一份文件快照，执行后由 `record` 重读并算行级差异。
        //
        // 为什么放在这里（而不是工具内部）：`write_file` / `edit_file` 是两个不同的实现，
        // 而「怎么算改动」必须只有一份判据；这一层同时拿到 cwd、args、session 与 run，
        // 也是唯一能一次覆盖两者的位置。快照只在受统计的工具上拍，其余工具零开销。
        let file_snapshot = crate::engine::file_edits::is_tracked(&canonical_name)
            .then(|| crate::engine::file_edits::snapshot(std::path::Path::new(cwd), &args));
        // PostToolUse 要把「模型/ hook 最终交给工具的那份参数」原样带给用户脚本；而 `args`
        // 马上会被移进执行体，因此在移动之前留一份。没有 hook 时不留（零开销）。
        let hook_args = (!hooks.is_empty()).then(|| args.clone());
        // `background_wait` 自己监听取消信号并走 settle 收尾（认领/交付终态）：外层若用
        // `biased` 的 `cancelled_changed()` 抢先 drop 它，会绕过 settle 让刚结束任务的终态
        // 从工具结果与会话注入两个出口一起消失。故对 background_wait 让出外层取消竞速。
        let background_wait_owns_cancel = canonical_name == "background_wait";
        let result = tokio::select! {
            biased;
            _ = async {
                if background_wait_owns_cancel {
                    std::future::pending::<bool>().await
                } else {
                    sink.cancelled_changed().await
                }
            } => {
                tracing::info!(
                    run = %sink.run_id(),
                    tool = %tool_name,
                    "任务被取消，中断正在执行的工具调用（第 {i}/{} 条）",
                    calls.len()
                );
                Err("任务已取消，该工具执行被中断".to_string())
            }
            r = async {
                match resolve_builtin_tool(&tool_name) {
                    Some("use_skill") => Ok(serde_json::to_value(
                        crate::prompt::skills::execute_use_skill(&skill_scope, &args),
                    )
                    .unwrap_or_default()),
                    // 命令：作用域按**本轮实际运行形态**现算（与下发侧、上下文段同一判据
                    // `commands::available`）——任务中途用户可能改了项目级命令定义。
                    Some(name) if name == crate::prompt::commands::TOOL_NAME => Ok(serde_json::to_value(
                        crate::prompt::commands::execute(cwd, &args),
                    )
                    .unwrap_or_default()),
                    Some("mcp_reconnect") => Ok(run_mcp_reconnect(state, cwd, &args).await),
                    // 队友：申请 / 派活 / 名册 / 删除是**同步**的（建会话 + 建 run + spawn_run
                    // 立刻返回），等待是本模块唯一会长时间挂起的内置工具（有界，见
                    // `subagent::WAIT_DEFAULT_SECS`），由外层 `select!` 保证取消可取。
                    Some(name) if name == crate::engine::subagent::REQUEST_TOOL => Ok(
                        crate::engine::subagent::request(state, session_id, call_ctx.subagent_depth, &args),
                    ),
                    Some(name) if name == crate::engine::subagent::ASSIGN_TOOL => Ok(
                        crate::engine::subagent::assign(state, session_id, call_ctx.subagent_depth, &args),
                    ),
                    Some(name) if name == crate::engine::subagent::WAIT_TOOL => {
                        Ok(crate::engine::subagent::wait(state, session_id, &args).await)
                    }
                    Some(name) if name == crate::engine::subagent::LIST_TOOL => Ok(
                        match crate::engine::subagent::list_for_tool(
                            state,
                            session_id,
                            crate::engine::subagent::tool_flag(&args, "include_summary"),
                        ) {
                            Ok(v) => v,
                            Err(e) => serde_json::json!({ "ok": false, "error": format!("读取队友名册失败: {e}") }),
                        },
                    ),
                    // 过程读数：**只读**（不认领交付、不写库），所以放在同步分支里也不占
                    // 交付次数。它答的是「它到底做了什么」，与 `wait` 的「它交付了什么」互补。
                    Some(name) if name == crate::engine::subagent::TRANSCRIPT_TOOL => Ok(
                        crate::engine::subagent::transcript(state, session_id, &args),
                    ),
                    Some(name) if name == crate::engine::subagent::DISMISS_TOOL => Ok(
                        crate::engine::subagent::dismiss(state, session_id, call_ctx.subagent_depth, &args),
                    ),
                    // 代码定位（`locate_code`）：后端是一个一次性子会话里的最小定位循环，
                    // 返回「提纯坐标包」。会等（最长 `locate::TIMEOUT_SECS`），由外层 `select!`
                    // 保证父取消时它被 drop → `Cleanup` 的 `Drop` 会把子 run 取消、子会话删掉。
                    Some(name) if name == crate::engine::locate::TOOL_NAME => Ok(
                        crate::engine::locate::run(
                            state,
                            session_id,
                            call_ctx.subagent_depth,
                            cwd,
                            call_ctx.cancel.clone(),
                            &args,
                        )
                        .await,
                    ),
                    Some(name) if name == crate::engine::todo::TOOL_NAME => {
                        // 校验 + **落一份到 `session_todos`**（右栏「待办」块的数据源），
                        // 外加 TodoCreated / TodoCompleted hook 的 Validation / PostWrite 两阶段
                        // 与活跃待办提醒刷新（见 `todo::execute_with_hooks`）。
                        // 为什么不在读侧去捞 messages：压缩会把较早的工具行藏起来，
                        // 且 messages 没有 run_id，判不出「这份清单属于哪次任务」。
                        Ok(crate::engine::todo::execute_with_hooks(
                            state, session_id, sink.run_id(), &args, hooks,
                        )
                        .await)
                    }
                    Some(name) if name == crate::engine::finish::TOOL_NAME => {
                        // **交付闸门先跑**：本次任务改过文件、却没有任何一次成功的执行类
                        // 工具调用时，直接拒绝——不解析参数、不装配改动块。
                        //
                        // 为什么在 `finish::execute` 之前：门禁的判据是「跑没跑过」，
                        // 与结论文本无关；先拒可以省掉一次解析，也让模型看到的错误只有
                        // 一条（「先跑验证」），而不是先被告知「block 的 v 字段为空」。
                        let requested = crate::engine::finish::requested_status(&args);
                        match crate::engine::verification::gate(
                            &state.db,
                            session_id,
                            sink.run_id(),
                            &requested,
                        ) {
                            Err(msg) => Ok(serde_json::json!({ "ok": false, "error": msg })),
                            Ok(()) => {
                                let result = finish_ok(state, session_id, sink, &args);
                                Ok(result)
                            }
                        }
                    }
                    // 目标工具：`get_goal` / `update_goal` / `propose_goal`（`goal::tools::tool_names()`）。
                    //
                    // 执行体需要 `SharedState`（读库）与 turn_key（= `run_id`：判定本轮是否持
                    // 有 permit）。用 `execute_with_service` 显式传本状态的 `GoalService`——
                    // 进程级注册（`execute`）在多状态并行测试里会串台，语义与契约签名一致。
                    // 目标工具**不进** `MUTATING_TOOLS`：它们不改工作区，工作区只读时仍可提议。
                    Some(name) if crate::engine::goal::tools::tool_names().contains(&name) => {
                        let service = crate::engine::goal::service(state);
                        if name == crate::engine::goal::tools::PROPOSE_GOAL {
                            // qwen `requiresUserInteraction`：提案必须用户批准（任何 allow 规则 /
                            // YOLO 都跳过不了）。coder 没有审批模式 → 用既有提问通道弹一个
                            // 「批准 / 拒绝」两选项的确认卡（objective 全文放 preview）。
                            // 批准后 `execute_with_approval` 只**记 pending**（不 dispatch）：
                            // 由这一轮正常收尾时 `apply_pending_goal_proposal` 生效。
                            match crate::engine::goal::tools::propose_goal_prompt_for_approval(
                                &service,
                                state,
                                session_id,
                                Some(sink.run_id()),
                                &args,
                            ) {
                                // 参数错 / blocker（已有 active Goal、disabled…）：直接回执，不弹框。
                                Err(blocked) => Ok(blocked),
                                Ok(prompt) => {
                                    let approved = match call_ctx.ask.as_ref() {
                                        Some(handle) => {
                                            let ask_args =
                                                crate::engine::goal::tools::proposal_ask_args(&prompt);
                                            let reply = crate::engine::ask::execute(
                                                Some(handle),
                                                &ask_args,
                                                std::time::Duration::from_secs(call_ctx.ask_timeout_secs),
                                            )
                                            .await;
                                            // 提问作答文本形如 `- "<question>" = "批准"`（见
                                            // `ask::render_answer`）；取消 / 超时 / 拒绝都不含「批准」。
                                            reply.ok
                                                && reply.output.as_deref().is_some_and(|text| {
                                                    text.contains("\"批准\"")
                                                })
                                        }
                                        None => false,
                                    };
                                    let approve = |_prompt: &crate::engine::goal::tools::ProposalPrompt| approved;
                                    Ok(crate::engine::goal::tools::execute_with_approval(
                                        &service,
                                        state,
                                        session_id,
                                        Some(sink.run_id()),
                                        name,
                                        &args,
                                        Some(&approve),
                                    ))
                                }
                            }
                        } else {
                            Ok(crate::engine::goal::tools::execute_with_service(
                                &service,
                                state,
                                session_id,
                                Some(sink.run_id()),
                                name,
                                &args,
                            ))
                        }
                    }
                    _ => {
                        // 外部工具按命名空间前缀归属：插件全名 `ex__<plugin>__<tool>`、
                        // MCP 全名 `mcp__<server>__<tool>`，二者互不重叠（否则同名插件与
                        // MCP server 会撞出重复工具名，上游以 400 拒收）。
                        // 先按插件已声明的完整名匹配（ex__），未命中再看 MCP（mcp__）；
                        // 都不匹配时归一化内置 fs/shell 工具名（模型常幻觉出 read-file /
                        // Read_File 等变体，直接透传会得到无信息的「未知工具」）。
                        if state.plugins.owns_tool(&tool_name).await {
                            match state
                                .plugins
                                .call_by_full_name(&tool_name, &args, session_id, cwd)
                                .await
                            {
                                Some(v) => Ok(v),
                                None => Ok(serde_json::json!({
                                    "ok": false,
                                    "error": "插件工具已声明但当前调用路由失败",
                                    "plugin_tool": tool_name,
                                })),
                            }
                        } else {
                            match state.mcp.call_by_full_name(cwd, &tool_name, &args).await {
                                Some(v) => Ok(strip_images_if_no_vision(v, vision)),
                                None => {
                                    let resolved = normalize_fs_tool_name(&tool_name);
                                    Ok(state.tools.execute(&resolved, args, &call_ctx).await)
                                }
                            }
                        }
                    }
                }
            } => r,
        };
        elapsed[i] = started.elapsed().as_millis() as u64;
        // 改动统计在这里补记「之后」并落库。**不看工具成败**：判据是文件内容是否真的变了
        // （`record` 自己比对前后差异）——失败调用、`dryRun`、未命中的编辑都不会产生记录，
        // 而「工具报错但已经写了一部分」这种形态反而会被如实算进去。
        if let Some(snap) = &file_snapshot {
            crate::engine::file_edits::record(&state.db, session_id, sink.run_id(), snap);
        }
        let outcome =
            result.unwrap_or_else(|e| serde_json::json!({"ok": false, "error": e.to_string()}));
        // **执行事实**：成功的 `run_command` / `background_run` 落库，作为 `finish_task`
        // 验证门禁的唯一判据来源（见 `crate::engine::verification`）。
        //
        // 为什么在这里：与改动统计同一个位置——只有这一层同时拿到归一化工具名、原始参数、
        // 真实结果与 run id。放进工具内部会让每个执行类工具各记一份（第二份判据）。
        crate::engine::verification::record(
            &state.db,
            session_id,
            sink.run_id(),
            &canonical_name,
            exec_command.as_deref(),
            &outcome,
        );
        // **PostToolUse / PostToolUseFailure hook**：工具已经发生，这里只能反馈、不能撤销
        // （与 claude 语义一致）。反馈有两条路，都拼进工具结果——模型看到的就是结论本身：
        // - `decision: block` / 退出码 2 → 把它的理由当作「指出问题」；
        // - `additionalContext` → 当作补充事实。
        let outcome = if hooks.is_empty() {
            outcome
        } else {
            let decision = hooks
                .post_tool_use(
                    session_id,
                    sink.run_id(),
                    crate::integrations::hooks::ToolCall {
                        canonical: &canonical_name,
                        raw_name: &tool_name,
                        call_id: &call.id,
                        args: hook_args.as_ref().unwrap_or(&serde_json::Value::Null),
                    },
                    &outcome,
                )
                .await;
            if let Some(text) = decision.context_text() {
                hook_notes.push(text);
            }
            for msg in &decision.system_messages {
                // 同上：日志里也不得出现真实 token（hook 的提示可以是任意文本）。
                tracing::info!(
                    run = %sink.run_id(),
                    "hook 提示: {}",
                    crate::security::tokens::real_to_virtual(msg)
                );
            }
            if decision.blocked {
                tracing::info!(
                    run = %sink.run_id(),
                    tool = %tool_name,
                    "hook 对本条工具结果有反馈: {}",
                    crate::security::tokens::real_to_virtual(&decision.reason)
                );
                hook_notes.push(format!("hook 反馈：{}", decision.reason));
            }
            if hook_notes.is_empty() {
                outcome
            } else {
                annotate_tool_result(outcome, &hook_notes.join("\n"))
            }
        };
        // **兜底遮蔽**：这一份要交给模型、落库、渲染成工具卡。内置工具已经在自己那道漏斗里
        // 遮蔽过（`BuiltinTools::execute`），但 MCP / 插件 / 队友 / 命令 / 收尾这些**不经过**
        // 它的工具只能靠这里——它们同样可能把文件正文原样吐出来。同一份判据（`crate::security::tokens`）
        // 调两次是幂等的，成本只是一次读盘。
        let mut outcome = outcome;
        crate::security::tokens::scrub_json(&mut outcome);
        results[i] = Some(outcome);
        persist_i!(i);
    }
    // 整批 tool 结果已落库、入座：图片消息只能在此之后统一追加（否则切断
    // `assistant(tool_calls) → 连续 tool 结果` 的配对，上游直接 400）。
    flush_tool_images(
        state,
        session_id,
        sink.run_id(),
        pending_images,
        messages,
        msg_ids,
    );
    // 提问已有结论（答了 / 超时 / 放弃 / 参数校验失败）：标记必须清掉。
    // 顺序不可颠倒——**结果落库之后**才清，反过来会留下「有结论但没落库」的空档，
    // 那时重启恢复会按标记再等一次，用户得重复作答。落库失败时不清（本轮以 error 收尾，
    // `finish_run` 会在终态事务里删掉它）。
    if ask_waited {
        if let Err(e) = state.db.clear_blocked_ask(sink.run_id()) {
            tracing::warn!(
                run = %sink.run_id(),
                "清理挂起提问标记失败（终态与周期维护会兜底）: {e:#}"
            );
        }
    }
    true
}

/// 把 hook 的反馈拼进工具结果（**不改变成败**）。
///
/// 成败只由工具自己决定：hook 的反馈是「附加事实」，把它写成 `ok: false` 会让
/// 「命令跑成功了、但 hook 有话要说」被记成失败，进而击穿 `finish_task` 的验证门禁
/// （那一步要求「有成功的执行类调用」）。
///
/// 落点按结果形状选，三个分支都保留原文：
/// - 字符串结果 → 追加到末尾；
/// - `ok: false` → 追加到 `error`（模型与用户都读这个字段）；
/// - 其余对象 → 追加到 `output`；两者都没有就放一个 `hook_feedback` 键。
fn annotate_tool_result(result: serde_json::Value, note: &str) -> serde_json::Value {
    match result {
        serde_json::Value::String(s) => serde_json::Value::String(format!("{s}\n\n{note}")),
        serde_json::Value::Object(mut m) => {
            let failed = m.get("ok").and_then(|v| v.as_bool()) == Some(false);
            let key = if failed {
                "error"
            } else if m.contains_key("output") || m.contains_key("content") {
                if m.contains_key("content") {
                    "content"
                } else {
                    "output"
                }
            } else {
                "hook_feedback"
            };
            let prev = m
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let joined = if prev.is_empty() {
                note.to_string()
            } else {
                format!("{prev}\n\n{note}")
            };
            m.insert(key.to_string(), serde_json::Value::String(joined));
            serde_json::Value::Object(m)
        }
        other => other,
    }
}

/// `finish_task` **成功路径**的收尾：解析 → 装配权威「改动」块 → 结束通知。
///
/// 为什么单独成函数：验证门禁（[`crate::engine::verification::gate`]）必须在**解析之前**拦一次，
/// 而这三件事只有「交付真的被接受」时才该发生。挤在 `match` 分支里，那次 `match` 会变成
/// 两层缩进加一百行旁支，改门禁的人极易漏掉后面的装配与通知。
fn finish_ok(
    state: &crate::platform::state::SharedState,
    session_id: &str,
    sink: &crate::engine::runs::RunSink,
    args: &serde_json::Value,
) -> serde_json::Value {
    let mut result = crate::engine::finish::execute(args);
    // **交付里的「改动」块由宿主生成**：模型看不到真实行数，它写的数字是估算
    // （实测常差一个量级）。这里用本 run 写类工具的真实记账替换掉它
    // （判据见 `file_edits` 模块文档）。
    //
    // 放在 `execute` 之后、返回之前：结果里的 `blocks` 既是模型下一轮看到的形态，
    // 也是落库、渲染成结论卡的那一份——一处装配，三处同源。
    crate::engine::file_edits::attach_files_block(
        &state.db,
        session_id,
        sink.run_id(),
        &mut result,
    );
    result
}
