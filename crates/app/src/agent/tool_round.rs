//! 一轮工具的完整闭环（`execute_tool_round`）：广播 BlockStart → 顺序执行 → 落库回填
//!
//! 三段之间单向引用（主循环 → 工具轮 / 流式），因此只有被调方 `pub(super)`；
//! 对 `mod.rs` 的依赖走 `use super::*`。

use super::*;
use crate::llm::ChatMessage;
use crate::runs::RunSink;
use crate::state::SharedState;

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
    calls: &[crate::llm::ToolCall],
    vision: bool,
    messages: &mut Vec<ChatMessage>,
    msg_ids: &mut Vec<Option<i64>>,
) -> bool {
    // 归属信息：后台任务（`run_background`）据此记住自己属于哪个会话，
    // 结束时才能把结果送回正确的会话、删会话时才能判断哪些进程是它的。
    // 与 `with_cancel` 同属带外上下文——两者都从 sink / 调用参数就地取，不额外查库。
    let tool_ctx = crate::tools::ToolContext::new(cwd, vision)
        .with_cancel(sink.cancel_receiver())
        .with_owner(session_id, sink.run_id());
    // 技能作用域：与下发侧、上下文段**同一个判据**（`skills::resolve_scope`）。
    // 执行期必须再算一次而不是信任下发侧：`use_skill` 的名字由模型给出，
    // 而作用域可能在任务中途被用户改（设置页 `skills_dir`）。这里算出的集合既是「能读到的技能」
    // 也是拒绝文案里列出的「可用技能」——两处同源，才不会出现「提示里列了它、调用却说没有」。
    let skill_scope = crate::skills::resolve_scope(&state.db, cwd, Some(session_id));
    let mut prepared_args: Vec<serde_json::Value> = Vec::with_capacity(calls.len());
    for call in calls {
        let args: serde_json::Value =
            serde_json::from_str(&call.function.arguments).unwrap_or(serde_json::json!({}));
        // 规范名只算一次：`view`（展示器键）与 `presentation`（卡片形态）都从它出发。
        // 各算一次就会在容错规则变化时出现「展示器键是新的、卡片还是旧的」。
        let canonical = canonical_tool_name(&call.function.name);
        // 工具开始**只发 typed 一条**（早先还同时发一条 `tool_start`，前端靠
        // `claimKeyOf` 按 `call_id` 认领才不出两张卡；`data` 已含 `call_id`，见下）。
        if !sink.emit(&ChatEvent::BlockStart {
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
        }) {
            return false; // DB 故障：以 error 收尾（非连接断开，任务不再被客户端影响）
        }
        prepared_args.push(args);
    }

    // 单条调用的门禁裁定（工作区只读回退）。
    //
    // 判据唯一实现在 [`crate::pipeline::Pipeline`]：装配期 `apply_pipeline` 与这里
    // 共用同一份逻辑。旧版把两处各写一份（这里一个闭包、装配期两个函数），
    // 曾导致执行期漏掉拦截——「闸门拦了却真的能跑」。
    //
    // 两个名字都问一次：
    // - `canonical`（归一化后的规范名）：内置工具的变形名由它覆盖；
    // - 原始名：MCP 的分发按原始全名精确路由。
    let pipeline = crate::pipeline::Pipeline::new(cwd);
    let verdict = |tool_name: &str| -> Option<String> {
        let canonical = canonical_tool_name(tool_name);
        pipeline.check(&canonical, tool_name).reason
    };
    // 角色工具白名单（第二道判断，与装配期同源）。
    //
    // 为什么执行期必须再判一次：装配期 `tool_assembly::apply_role_tools` 只是**从下发集合
    // 里裁掉**，对模型而言「看不见」。可名字是可以在别处读到的——本仓规则、技能正文、
    // 历史对话里就写着 `write_file`，模型完全可能照着历史里的名字直接调一个自己没被下发的
    // 工具。那一刻如果执行期不问白名单，裁掉的就只是「提示」，`planner` 说的「只读」
    // 会立刻变成一句空话。
    //
    // 这一条与 `Pipeline` 的关系是**并列**而不是嵌套：两者怀疑的是不同的事（一个怀疑
    // "这个工作区能不能写"，一个怀疑 "这个角色该不该有这个能力"），谁先拦都只影响日志里的
    // 拒绝条数，不影响结论。两条都接在同一个 `verdict` 出口上，所以拒绝形态、结果回投、
    // 前端卡片完全一致。
    //
    // 唯一判据是 `identity::tool_whitelist`（`None` = 不裁剪），这里**不复制任何名单**。
    let role_tools = crate::identity::tool_whitelist(&state.db, cwd, Some(session_id));
    let role_verdict = |tool_name: &str| -> Option<String> {
        let allow = role_tools.as_ref()?;
        let canonical = canonical_tool_name(tool_name);
        // 两类工具不受白名单约束（与 `apply_role_tools` 的例外逐条同源）：
        // 收尾工具裁掉会让该角色永远交不了货；团队工具由**身份**（队长 / 成员）
        // 决定，不由角色声明决定。
        if canonical == crate::finish::TOOL_NAME || crate::team::tool::is_team_tool(&canonical) {
            return None;
        }
        if allow.iter().any(|a| a == &canonical) {
            return None;
        }
        // 拒绝文案必须**列出可用工具**：模型只有看到替代项才会改做法。只被告知「不行」
        // 会诱使它换个措辞重试同一个调用，白烧一轮。
        Some(format!(
            "工具 `{canonical}` 不在本角色的能力边界内（该角色可调用：{}）。\
             这是角色白名单，不是工具坏了 —— 换个做法，或把需要它的部分交回编排者。",
            allow.join("、")
        ))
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
    let ask_timeout = crate::ask::setting_ask_timeout(&state.db);
    // 本轮是否登记过挂起提问（登记了就要在结果落库之后清标记，见循环末尾）。
    let mut ask_waited = false;
    for (i, call) in calls.iter().enumerate() {
        // 协作式取消：同一轮可能有多条工具调用，每执行前检查一次。
        // 否则模型一轮发 N 条长命令时，Stop 要等到全部跑完（可达数分钟）才生效。
        if sink.cancelled() {
            tracing::info!(run = %sink.run_id(), "任务被取消，跳过剩余工具调用（第 {i}/{} 条）", calls.len());
            // 剩余工具留空结果占位，保持 calls ↔ results 配对，由下方统一回填
            for slot in results.iter_mut().skip(i) {
                if slot.is_none() {
                    *slot = Some(serde_json::json!({
                        "ok": false,
                        "error": "任务已取消，该工具未执行",
                    }));
                }
            }
            break;
        }
        let tool_name = call.function.name.clone();
        let args = prepared_args[i].clone();
        // 规范名只算一次：下面的「是不是提问工具」「是不是写类文件工具」都判它。
        // 各算一次会在容错规则变化时出现「一处认出来、另一处没认出来」。
        let canonical_name = canonical_tool_name(&tool_name);
        // 执行事实的「跑的是什么」必须在**工具执行之前**取出：`args` 随后被移动进工具。
        let exec_command = crate::verification::command_of(&args).map(str::to_string);
        // **成员进度上报**：把「我现在在干什么」写成一句话，落 `team_tasks.progress`。
        //
        // 为什么必须在这里做：委派是一个**阻塞等待**（`team_delegate_task` 等这一批全部结束），
        // 队长自己的 run 在这段时间里没有任何事件可发。名册条与任务面板据此显示
        // 「这位成员在干什么、多久没动静」——那是模型上下文之外的读数，不占 token。
        //
        // 只报工具名不报参数：参数里可能有整段文件内容或命令行，逐条外发会把这一列撑成日志。
        report_member_progress(state, sink, &tool_name);
        // **第二道保险**（判据与下发侧同一函数）：工作区目录不存在时，写类与执行类一律拒绝。
        // 受限工具本就不在下发的 `tools` 数组里，但模型仍可能幻觉出同名调用（或它的变形名，
        // 如 `write-file`）。这里必须显式拒绝——否则会落到下面的正常分发路径去改本机文件 /
        // 执行命令，那正是这道门禁要挡掉的东西。
        if let Some(reason) = verdict(&tool_name) {
            tracing::info!(
                run = %sink.run_id(),
                tool = %tool_name,
                "工作区目录不存在（只读回退），拒绝执行写类工具"
            );
            results[i] = Some(serde_json::json!({ "ok": false, "error": reason }));
            continue;
        }
        // **第二道判断：角色能力边界**（与 `verdict` 并列，不是嵌套）。
        //
        // 为什么不能只靠下发集合裁剪：裁掉对模型而言只是「看不到这个工具名」，而名字
        // 到处都在——本仓规则里写着 `write_file`、技能正文里写着 `run_command`、历史对话
        // 里还留着它自己调过的记录。模型照着历史调一个自己没被下发的工具是完全可能的，
        // 那一刻若执行期不问白名单，`planner` 的「只读」就只是提示词里的一句承诺。
        //
        // 判据与装配期同源（`identity::tool_whitelist`），例外也同源（`finish_task` +
        // 全部 `team_*`，见 `tool_assembly::apply_role_tools` 的文档）。
        if let Some(reason) = role_verdict(&tool_name) {
            tracing::info!(
                run = %sink.run_id(),
                tool = %tool_name,
                "工具不在本角色的白名单内，拒绝执行"
            );
            results[i] = Some(serde_json::json!({ "ok": false, "error": reason }));
            continue;
        }
        // 内置工具名容错匹配（模型常仿照命名幻觉出 use-skill 等），
        // use_skill 为内置工具（读取技能文档），其余走内置工具集分发
        let started = std::time::Instant::now();
        // 工具执行必须与取消信号竞速。**这是「停止按钮无效」的核心修复**：
        // 循环顶部（上面那条 `sink.cancelled()`）只在进入工具**之前**检查，
        // 一旦进入工具的 `.await` 就没有第二次机会——长时工具（wait_task 上限
        // 24 小时、run_command 上限 5 分钟）会让 run 一直卡在工具里，
        // 用户点停止后信号已发出却无人接收。
        //
        // 取消即 drop 工具 future：
        // - `run_command` 设了 `kill_on_drop(true)`，其子进程会随之被杀（无泄漏）；
        // - `wait_task` 自身已感知取消并返回说明，不会走到这里被 drop；
        // - 其余工具（读文件/编辑/MCP/插件）drop 只放弃等待，无副作用残留。
        // 本调用的执行上下文（在工具轮共享的 `tool_ctx` 基础上补一层「这是哪一次调用」）。
        //
        // 为什么必须逐调用构造：`ask_user_question` 要把用户的回答投给**正在等待的那一次
        // 工具调用**，而 `call_id` 是每次调用独有的（同一个 ctx 无法表达）。其余字段
        // 原样继承，工具看到的行为与之前完全一致。
        //
        let call_ctx = tool_ctx
            .clone()
            .with_ask(crate::ask::AskHandle {
                registry: std::sync::Arc::clone(state.tools.ask_registry()),
                run_id: sink.run_id().to_string(),
                call_id: call.id.clone(),
            })
            // 提问时限用本轮开头算好的那个（`ask_timeout`）：`ask::execute` 只读 `ctx` 里的值。
            .with_ask_timeout(ask_timeout);
        // 提问前落一枚「正停在提问上」的持久标记（含截止时刻）。
        //
        // 为什么必须在**进入等待之前**写：进程在等待期间被杀（本项目自迭代构建时看门狗
        // 重启正是这种情形）时，历史里只剩一条「声明了调用却没有结果」的 assistant 行，
        // 重启恢复会给它补「结果缺失」占位，模型于是当作「用户没回答」继续执行——用户
        // 看到的是「问题卡片还在屏幕上，后台已经在跑下一条命令」（2026-11-27 实测）。
        // 标记只补「截止时刻」这一项查不出来的事实：是不是停在提问上，由历史判（见
        // `db::Db::dangling_tool_calls`），所以写失败也只是按完整时限重新计时，仍会续等。
        if canonical_name == crate::ask::TOOL_NAME {
            match state.db.set_blocked_ask(
                sink.run_id(),
                &crate::db::BlockedAsk {
                    call_id: call.id.clone(),
                    // Unix 秒：与本仓其它复用标记同口径（重启后仍可比）。
                    deadline_unix: crate::clock::unix_secs() + ask_timeout,
                },
            ) {
                Ok(()) => ask_waited = true,
                Err(e) => tracing::warn!(
                    run = %sink.run_id(),
                    "挂起提问标记写入失败（重启后按完整时限续等）: {e:#}"
                ),
            }
        }
        // 写类文件工具的**改动统计**（交付里 `files` 块的唯一来源，见 `crate::file_edits`）：
        // 执行前拍一份文件快照，执行后由 `record` 重读并算行级差异。
        //
        // 为什么放在这里（而不是工具内部）：`write_file` / `edit_file` 是两个不同的实现，
        // 而「怎么算改动」必须只有一份判据；这一层同时拿到 cwd、args、session 与 run，
        // 也是唯一能一次覆盖两者的位置。快照只在受统计的工具上拍，其余工具零开销。
        let file_snapshot = crate::file_edits::is_tracked(&canonical_name)
            .then(|| crate::file_edits::snapshot(std::path::Path::new(cwd), &args));
        let result = tokio::select! {
            biased;
            _ = sink.cancelled_changed() => {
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
                        crate::skills::execute_use_skill(&skill_scope, &args),
                    )
                    .unwrap_or_default()),
                    // 命令：作用域按**本轮实际运行形态**现算（与下发侧、上下文段同一判据
                    // `commands::available`）——任务中途用户可能改了项目级命令定义。
                    Some(name) if name == crate::commands::TOOL_NAME => Ok(serde_json::to_value(
                        crate::commands::execute(cwd, &args),
                    )
                    .unwrap_or_default()),
                    Some("mcp_reconnect") => Ok(run_mcp_reconnect(state, cwd, &args).await),
                    Some(name) if name == crate::todo::TOOL_NAME => {
                        // 校验 + **落一份到 `session_todos`**（右栏「待办」块的数据源）。
                        // 为什么不在读侧去捞 messages：压缩会把较早的工具行藏起来，
                        // 且 messages 没有 run_id，判不出「这份清单属于哪次任务」。
                        Ok(crate::todo::execute_and_persist(
                            &state.db,
                            session_id,
                            sink.run_id(),
                            &args,
                        ))
                    }
                    Some(name) if name == crate::finish::TOOL_NAME => {
                        // **交付闸门先跑**：本次任务改过文件、却没有任何一次成功的执行类
                        // 工具调用时，直接拒绝——不解析参数、不装配改动块。
                        //
                        // 为什么在 `finish::execute` 之前：门禁的判据是「跑没跑过」，
                        // 与结论文本无关；先拒可以省掉一次解析，也让模型看到的错误只有
                        // 一条（「先跑验证」），而不是先被告知「block 的 v 字段为空」。
                        let requested = args
                            .get("status")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default();
                        match crate::verification::gate(
                            &state.db,
                            session_id,
                            sink.run_id(),
                            requested,
                        ) {
                            Err(msg) => Ok(serde_json::json!({ "ok": false, "error": msg })),
                            Ok(()) => {
                                let result = finish_ok(state, session_id, sink, &args);
                                Ok(result)
                            }
                        }
                    }
                    // 团队工具：队长的委派（**派一批并阻塞等这批结束**）/ 查询 / 取消 / 名册，
                    // 成员的 team_report。身份由**会话归属**判（`parent_session_id`），不由模型自报。
                    // 不进 `MUTATING_TOOLS`：它们改的是任务表与成员 run，不是工作区。
                    Some(name) if crate::team::tool::is_team_tool(name) => {
                        if name == crate::team::tool::DELEGATE {
                            Ok(crate::team::tool::delegate_async(
                                state,
                                session_id,
                                &args,
                                Some(sink.cancel_receiver()),
                            )
                            .await)
                        } else {
                            Ok(serde_json::Value::String(
                                crate::team::tool::execute(state, session_id, name, &args),
                            ))
                        }
                    }
                    // 目标工具：`get_goal` / `create_goal` / `update_goal`。
                    //
                    // 执行体需要 `SharedState`（读库、取设置上限）与 `sink`（把状态变化推给
                    // 前端）。目标工具**不进** `MUTATING_TOOLS`：
                    // 它们不改工作区，工作区只读时仍应允许模型报告/完成目标。
                    Some(name) if crate::goal::tool::tool_names().contains(&name) => Ok(serde_json::Value::String(
                        crate::goal::tool::execute(state, session_id, sink, name, &args),
                    )),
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
            crate::file_edits::record(&state.db, session_id, sink.run_id(), snap);
        }
        let outcome =
            result.unwrap_or_else(|e| serde_json::json!({"ok": false, "error": e.to_string()}));
        // **执行事实**：成功的 `run_command` / `run_background` 落库，作为 `finish_task`
        // 验证门禁的唯一判据来源（见 `crate::verification`）。
        //
        // 为什么在这里：与改动统计同一个位置——只有这一层同时拿到归一化工具名、原始参数、
        // 真实结果与 run id。放进工具内部会让每个执行类工具各记一份（第二份判据）。
        crate::verification::record(
            &state.db,
            session_id,
            sink.run_id(),
            &canonical_name,
            exec_command.as_deref(),
            &outcome,
        );
        results[i] = Some(outcome);
    }
    if !persist_tool_results(
        state, session_id, sink, calls, &results, &elapsed, messages, msg_ids,
    ) {
        return false; // DB 故障：以 error 收尾
    }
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

/// `finish_task` **成功路径**的收尾：解析 → 装配权威「改动」块 → 结束通知。
///
/// 为什么单独成函数：验证门禁（[`crate::verification::gate`]）必须在**解析之前**拦一次，
/// 而这三件事只有「交付真的被接受」时才该发生。挤在 `match` 分支里，那次 `match` 会变成
/// 两层缩进加一百行旁支，改门禁的人极易漏掉后面的装配与通知。
fn finish_ok(
    state: &crate::state::SharedState,
    session_id: &str,
    sink: &crate::runs::RunSink,
    args: &serde_json::Value,
) -> serde_json::Value {
    let mut result = crate::finish::execute(args);
    // **交付里的「改动」块由宿主生成**：模型看不到真实行数，它写的数字是估算
    // （实测常差一个量级）。这里用写类工具的真实记账替换掉它，编排模式下连同每位成员的
    // 全部改动（判据见 `file_edits` 模块文档）。
    //
    // 放在 `execute` 之后、返回之前：结果里的 `blocks` 既是模型下一轮看到的形态，
    // 也是落库、渲染成结论卡的那一份——一处装配，三处同源。
    crate::file_edits::attach_files_block(&state.db, session_id, sink.run_id(), &mut result);
    // 任务真的结束了（`finish_task` 成功）：弹一条 **Windows 原生通知**。
    //
    // 为什么在这里而不是前端：网页的 `Notification` API 在 WebView2 里不可靠，
    // 且点击回调 `window.focus()` 拿不到另一个应用的窗口；而人切走的那一刻
    // 页面很可能已被节流/挂起——发通知这件事不该依赖网页活着。
    //
    // 为什么**不**在这里判断「人在不在前台」：服务端不知道（客户端可能在任意一个浏览器里）。
    // 那个判断归前端：它在可见且有焦点时不调本接口。
    // 目标仍会续跑时**不弹**：中间轮的 finish_task 只是「这一轮结束」，不是任务完成。
    // 判据与续跑判定同源（`goal::stop::will_continue`）。
    if result["ok"] == serde_json::Value::Bool(true)
        && !crate::goal::stop::will_continue(&state.db, session_id)
    {
        let title = state
            .db
            .get_session(session_id)
            .ok()
            .flatten()
            .map(|s| s.title)
            .unwrap_or_default();
        crate::toast::notify_run_end(
            &state.db,
            result["status"].as_str().unwrap_or("done"),
            Some(&title),
        );
    }
    result
}

/// 成员执行时的进度上报：把「我正在执行 X」写成一句话落 `team_tasks.progress`。
///
/// # 为什么只落库、不再注入对话流
///
/// 旧实现还把这句话作为一条公开消息推进队长的 run（`kind = team_progress`）。那样做的
/// 后果是**对话流被进度刷屏**：一轮实现动辄十几个工具，实测一次委派在界面上留下七八张
/// `[团队进度]` 卡片，而里面没有一条是结论。现在委派是一段完整的等待（`team_delegate_task`
/// 阻塞到这批结束），「在干什么」由委派卡片自己的三层展开回答：它读的是服务端投影的
/// 工具流水，比一句话准，也不会在对话流里留垃圾。
///
/// 这一列仍然有价值：名册条（`GET /api/sessions/:id/agents`）与任务面板据此显示
/// 「多久没动静」，那是在**模型上下文之外**的读数，不占 token。
///
/// # 三条边界
///
/// - **只有成员子会话上报**：队长自己的工具轮不该把自己的工具名当成「成员进度」。
/// - **只报工具名**：参数里可能是整段文件内容或命令行，逐条外发会把这一列撑成日志。
/// - **每 3 秒最多一条**：一轮任务几十个工具轮，不限频就是在给自己刷屏。
fn report_member_progress(state: &crate::state::AppState, sink: &crate::runs::RunSink, tool: &str) {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static LAST: Mutex<Option<(String, Instant)>> = Mutex::new(None);

    let member_session = sink.session_id();
    let Ok(Some(member)) = state.db.get_session(&member_session) else {
        return;
    };
    // 不是成员子会话（`parent_session_id` 为空）就完全不上报：队长自己的工具轮
    // 不该把自己的工具名当成「成员进度」。
    if member.parent_session_id.is_none() {
        return;
    }
    // 只对「正在执行的任务」上报：任务已被回报/取消时，任务行不在活跃态，
    // 继续写进度会让界面显示「已完成但还在跑 cargo test」。
    let Ok(Some(task)) = state.db.team_task_of_run(sink.run_id()) else {
        return;
    };
    let text = format!("`{}` · 正在执行 {}", member.title, tool);
    {
        let mut guard = match LAST.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        if let Some((last_run, at)) = guard.as_ref() {
            if last_run == sink.run_id() && at.elapsed() < Duration::from_secs(3) {
                return;
            }
        }
        *guard = Some((sink.run_id().to_string(), Instant::now()));
    }
    if let Err(e) = state.db.set_team_task_progress(&task.id, &text) {
        tracing::warn!(task = %task.id, "写入成员进度失败: {e:#}");
    }
}
