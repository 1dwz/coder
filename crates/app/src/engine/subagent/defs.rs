//! 队友六个工具的定义（由 `tools::assembly::append_subagent_defs` 条件性追加）。
//!
//! 2026-12 从 `subagent.rs` 切出：后端单文件上限是 1200 行（按评审；原 `fileSize.test.mjs` 已删），
//! 而工具定义是一整块「只描述、不执行」的声明，与执行逻辑没有共享的可变状态——切开之后
//! 两个文件都能一句话说清职责。**只搬位置，语义一行未改**：判据是切分前后
//! `cargo test -p app --lib subagent::tests` 的 `test result: ok. N passed` 里 N 逐字相等。

use super::*;

/// 六个队友工具的定义（由 `tools::assembly::append_subagent_defs` 条件性追加）。
pub fn tool_defs() -> Vec<crate::contracts::ToolDef> {
    use crate::tools::schema::{boolean, params_object, string};
    let max_task_bytes = MAX_TASK_BYTES;
    vec![
        crate::contracts::ToolDef {
            name: REQUEST_TOOL.into(),
            description: format!(
                "先写判定再派：调用本工具前，你的本轮可见回复里必须已经写出基础规则的组队判定行\
                 （`{marker}派 — 角色：一句分工` / `{marker}不派 — 类别：一句理由`）；\
                 没有判定行就调用等于跳过判定；\
                 判定为 `不派` 时不要调用本工具。\
                 申请一个**常驻队友**（一个独立的子会话 + 固定角色），返回自动生成的短名字，\
                 例如 `coder-0001`。**一个队友只承接同一件事**：同一件事的返工、补充或后续轮次才用 assign_task 续接；**新任务与它做过的任务无关时，重新 request_teammate 新建队友，不要 assign_task 到旧队友会话**。它跑完不会消失。\
                 可选 `task` 同时派第一件活；省略就只建队友，等 assign_task。\
                 队友看不到本次对话，但能看到**它自己**的历次任务与结论。\
                 每个父会话最多 {MAX_TEAMMATES} 个队友、同时最多 {MAX_ACTIVE_TEAMMATES} 个在跑。\
                 父会话自身也占一条：同一会话组（父 + 全部队友）同时最多 {GROUP_CAP} 个任务在跑\
                 （先于上面的队友上限判定）；必要时先 wait_teammate 收掉一个。\
                 回执里的 `teammate.can_spawn` 恒为 false：**这个队友**不能再带队\
                 （队友会话里不提供队友工具，深度上限 1），\
                 要继续拆的活请写进它自己的汇报里交回给你。",
                marker = crate::prompt::builtin::TEAM_GATE_MARKER,
                MAX_TEAMMATES = MAX_TEAMMATES,
                MAX_ACTIVE_TEAMMATES = MAX_ACTIVE_TEAMMATES,
                GROUP_CAP = crate::platform::db::Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP
            ),
            parameters: params_object(&[
                (
                    "role",
                    string().desc("可选。队友角色，缺省 = `coder`（通用执行者）。需要先定方案用 architect，只读审查用 reviewer，外部取证用 researcher，排查/调试用 debug。可选 id 见 system 的「可派发的角色」段；未知 id 返回错误并列出可选项。"),
                    false,
                ),
                (
                    "task",
                    string().desc(&format!(
                        "可选。第一件任务正文（≤{max_task_bytes} 字节）：目标、范围、约束、完成判据、\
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
                "只用于**同一件事**的续接：先判断新任务与该队友做过的任务是否同源\
                 （同一目标 / 同一交付物 / 同一上下文）；**无关的新任务不要用本工具**——\
                 改用 request_teammate 新建队友，不要续接到旧队友会话。\
                 给一个已申请的队友派活，或给它**续接**新指令。\
                 新指令会成为该子会话里的一条 user 消息：队友按它自己的历史（上一轮产物、\
                 结论、工具结果）继续，不会看到父会话。\
                 队友正在跑时默认被拒绝（`busy`），回执里的 `teammate.run_id` 与顶层 `run_id`\
                 是同一个任务，`teammate.status` 是它此刻的真实状态——按那个 id 去 wait_teammate，\
                 或者等它这一轮结束后再派；要把一句话送进**正在跑的那一轮**，改用 `insert=true`。\
                 `insert=true` 只是**插话**：不新建一轮，把 task 并进它当前那一轮，在它的下一个\
                 轮次边界生效（不打断正在进行的模型调用）——用于它跑偏了要补一句约束、或补一个\
                 它现在就需要确定的值。这时 task 是补充信息/纠偏而不是新任务；它没在跑时会被拒绝\
                 （没有可插入的轮次，去掉 insert 直接派活）。同时最多 {MAX_ACTIVE_TEAMMATES} 个队友在跑。",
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
                        "任务正文（≤{max_task_bytes} 字节）。只用于同一件事的续接：\
                         可以承接该队友上一轮的产物；新任务与它之前的任务无关时不要续接，\
                         改用 request_teammate 新建队友。不要假设它看过父会话。\
                         `insert=true` 时它是插给当前那一轮的补充信息。"
                    )),
                    true,
                ),
                (
                    "insert",
                    boolean().desc(
                        "可选。true = 插话而不是派活：把 task 并进队友**正在跑的那一轮**，\
                         在它的下一个轮次边界生效，不新建一轮。它没在跑时会拒绝。"
                    ),
                    false,
                ),
            ]),
        },
        crate::contracts::ToolDef {
            name: WAIT_TOOL.into(),
            description: format!(
                "**只在后续步骤确实依赖它的输出时才调用**——不依赖就别空等，先去做别的：\
                 没人在等时，队友跑完会自动回注一条「队友交付」消息（父会话空闲时自动开新轮）。\
                 等一个（或任意一个）队友的**最新一轮**跑完，拿回它的结论。\
                 结论正文**一定在工具结果里**（`output`），`has_result` 告诉你这一轮有没有可交付的内容\
                 （它既没写正文、也没留结论卡时为 false——那就用 get_teammate_transcript 看它卡在哪一步）。\
                 `teammate` 可选：省略（或写 `any` / `*`，且没有叫这个名字的队友）= 等**任意一个**队友——\
                 **等待期间**谁先到终态就立即返回谁，不用等全部完成（调用前早已结束的队友不重复返回：\
                 结论已由回注消息承载，要重读就点名 wait_teammate(名字)）；\
                 给名字 / 子会话 id / run_id = 只等那一个（真有队友叫 any 时按名字等它）。\
                 默认只等 {WAIT_DEFAULT_SECS} 秒（最多 {WAIT_MAX_SECS}）：超时**不是失败**，\
                 它返回「还在跑」的进展读数（`running:true`）并把控制权交回你——\
                 空等一次就等够，不要用默认值反复轮询；超时后可以继续做别的，稍后再等一次，\
                 或者先结束本轮（它跑完会自动回注一条「队友交付」消息）。\
                 同一份结论只会被**交付**一次；已经交付过再等，仍然把那段正文再给你一份\
                 （`already_delivered:true`，读一遍不占交付次数）——重复一份正文的代价，\
                 远小于为了「要不要重读」再猜一轮。\
                 结论正文过长时只给前 {SUMMARY_MAX_CHARS} 字（截断处会写清共多少字）：\
                 要**全文**再调一次并传 `full=true`（同一份内容，不占交付次数）。",
                WAIT_DEFAULT_SECS = WAIT_DEFAULT_SECS,
                WAIT_MAX_SECS = WAIT_MAX_SECS,
                SUMMARY_MAX_CHARS = SUMMARY_MAX_CHARS
            ),
            parameters: params_object(&[
                (
                    "teammate",
                    string().desc(
                        "可选。队友名字（`coder-0001`）、子会话 id，或某一轮的 run_id（想等旧的一轮时用）。\
                         省略、空串，或写 `any` / `*`（且没有同名队友时）= 等任意一个队友：\
                         等待期间谁先到终态就立即返回谁（调用前早已结束的不重复返回）。",
                    ),
                    false,
                ),
                (
                    "timeout_secs",
                    string().desc(&format!(
                        "可选。本次最多等多少秒（缺省 {WAIT_DEFAULT_SECS}，上限 {WAIT_MAX_SECS}）。"
                    )),
                    false,
                ),
                (
                    "full",
                    boolean().desc(&format!(
                        "可选。true = 结论不截断，给全文（缺省 false 只给前 {SUMMARY_MAX_CHARS} 字，\
                         截断处会写明共多少字与全文怎么取）。要结论的全部内容时传它。"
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
                 要读全文就再调一次并传 include_summary=true，或者直接等那一轮的结论。\
                 申请前先 list_teammates 盘点：只在找**同一件事**可续接的队友时才复用它；\
                 新任务与名册里任何队友的任务都无关时，照常 request_teammate 新建队友，\
                 不要把新任务 assign_task 给不相关的旧队友。"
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
                          读不到它了。队友正在跑时默认拒绝，`force=true` 会先停止再删除。"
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
