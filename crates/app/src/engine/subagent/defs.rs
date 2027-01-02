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
                "先写判定再派：调用前本轮可见回复里必须已写出组队判定行\
                 （`{marker}派 — 角色：一句分工` / `{marker}不派 — 类别：一句理由`）；\
                 没写即跳过判定；判定 `不派` 时不要调用本工具。\
                 **一个队友只承接同一件事**：新任务与它做过的无关时重新 request_teammate 新建，\
                 不要 assign_task 到旧队友。申请常驻队友（独立子会话+固定角色，跑完不消失），\
                 返回自动短名（如 `general-purpose-0001`）；可选 `task` 同时派首件活，省略只建队友等 assign_task。\
                 队友看不到本次对话，但看到自己历次任务与结论。\
                 上限：每父会话 {MAX_TEAMMATES} 个队友、同时 {MAX_ACTIVE_TEAMMATES} 个在跑；\
                 父会话也占一条，会话组（父+队友）最多 {GROUP_CAP} 个任务（先判此上限），\
                 必要时先 wait_teammate 收掉一个。\
                 回执 `teammate.can_spawn` 恒 false：该队友不能再带队（无队友工具，深度上限 1）；\
                 要继续拆的活写进它的汇报交回。",
                marker = crate::prompt::builtin::TEAM_GATE_MARKER,
                MAX_TEAMMATES = MAX_TEAMMATES,
                MAX_ACTIVE_TEAMMATES = MAX_ACTIVE_TEAMMATES,
                GROUP_CAP = crate::platform::db::Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP
            ),
            parameters: params_object(&[
                (
                    "role",
                    string().desc("可选。缺省 `general-purpose`；可选 id 见「可派发的角色」段；未知 id 报错并列可选项。"),
                    false,
                ),
                (
                    "task",
                    string().desc(&format!(
                        "可选。首件任务正文（≤{max_task_bytes} 字节）：目标、范围、约束、完成判据、要汇报什么；省略只建空闲队友。"
                    )),
                    false,
                ),
                (
                    "name",
                    string().desc(&format!(
                        "可选。自定义别名代替自动号：小写字母、数字、`_`、`-`，{ALIAS_MIN}..={ALIAS_MAX} 字符；`<角色>-0001` 形状被拒。"
                    )),
                    false,
                ),
            ]),
        },
        crate::contracts::ToolDef {
            name: ASSIGN_TOOL.into(),
            description: format!(
                "只用于**同一件事**续接：先判断新任务与该队友做过的任务是否同源（同目标/交付物/上下文）；\
                 无关的新任务改用 request_teammate 新建，不要续接旧队友会话。\
                 给已申请的队友派活或续接指令：成为子会话的一条 user 消息，\
                 队友按自己的历史（上一轮产物/结论/工具结果）继续，看不到父会话。\
                 队友在跑时默认拒绝（`busy`），回执 `teammate.run_id` 同顶层 `run_id`、\
                 `teammate.status` 是它此刻状态——按该 id wait_teammate，或等这轮结束再派；\
                 要送进正在跑的那轮改用 `insert=true`。\
                 `insert=true` 只是插话：不新建一轮，task 并进当前轮，下一个轮次边界生效\
                 （不打断进行中的模型调用）；task 是补充/纠偏而非新任务；它没在跑时拒绝。\
                 同时最多 {MAX_ACTIVE_TEAMMATES} 个队友在跑。",
                MAX_ACTIVE_TEAMMATES = MAX_ACTIVE_TEAMMATES
            ),
            parameters: params_object(&[
                (
                    "teammate",
                    string().desc("request_teammate 返回的名字（如 `general-purpose-0001`）或子会话 id。"),
                    true,
                ),
                (
                    "task",
                    string().desc(&format!(
                        "任务正文（≤{max_task_bytes} 字节）。只用于同一件事的续接，可承接该队友上一轮产物；\
                         无关时不要续接，改用 request_teammate 新建队友。不要假设它看过父会话。\
                         `insert=true` 时是给当前轮的补充信息。"
                    )),
                    true,
                ),
                (
                    "insert",
                    boolean().desc(
                        "可选。true = 插话而非派活：task 并进队友正在跑的那一轮，下一个轮次边界生效，不新建；没在跑时拒绝。"
                    ),
                    false,
                ),
            ]),
        },
        crate::contracts::ToolDef {
            name: WAIT_TOOL.into(),
            description: format!(
                "**只在后续步骤确实依赖它的输出时才调用**——不依赖就别空等，先做别的：\
                 没人在等时，队友跑完会自动回注「队友交付」（父会话空闲时自动开新轮）。\
                 等一个（或任意一个）队友最新一轮跑完：结论一定在 `output`（已交付过的那一份只给一行摘要），\
                 `has_result=false` 表示没正文也没结论卡（用 get_teammate_transcript 看卡在哪）。\
                 `teammate` 可选：省略（或 `any`/`*` 且无同名队友）= 等**任意一个**，\
                 谁先到终态立即返回谁，不等全部；调用前已结束的不重复返回\
                 （结论已由回注承载，重读要点名 wait_teammate(名字)）；\
                 给名字/子会话 id/run_id = 只等它（确有队友叫 any 时按名字等）。\
                 默认只等 {WAIT_DEFAULT_SECS} 秒（最多 {WAIT_MAX_SECS}）：超时不是失败，\
                 返回进展（`running:true`）并交回控制权——空等一次就等够，别用默认值反复轮询；\
                 超时后可先做别的或结束本轮。\
                 用户运行中插入的新消息会立即结束这次等待（返回 interrupted:true 的进展读数，不是失败）：\
                 先处理那条消息，需要时再 wait。\
                 同一份结论只交付一次；首次交付给全文（结论超过 {SUMMARY_MAX_CHARS} 字时另落盘，\
                 末尾附文件路径，用 read_file 分段读）；\
                 再等（`already_delivered:true`，不占次数）默认只回一行\
                 摘要与取全文方式（正文已在回注消息 / 更早一次 wait 的结果里，不再重复）；\
                 要重读全文再调一次并传 `full=true`（不占交付次数）。",
                WAIT_DEFAULT_SECS = WAIT_DEFAULT_SECS,
                WAIT_MAX_SECS = WAIT_MAX_SECS,
                SUMMARY_MAX_CHARS = SUMMARY_MAX_CHARS
            ),
            parameters: params_object(&[
                (
                    "teammate",
                    string().desc(
                        "可选。名字（`general-purpose-0001`）/子会话 id/某轮 run_id。\
                         省略、空串、`any`、`*`（且无同名队友）= 等任意一个：谁先到终态立即返回\
                         （已结束的不重复返回）。",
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
                    boolean().desc(
                        "可选。只影响「已交付过的那一份」的重读：true = 再给一次全文；\
                         缺省 false 只回一行摘要与取全文方式（首次交付总是给全文，不受它影响）。"
                    ),
                    false,
                ),
            ]),
        },
        crate::contracts::ToolDef {
            name: LIST_TOOL.into(),
            description: format!(
                "列出本会话申请过的队友：名字、角色、最新状态、run id 与上限；\
                 上下文压缩或重启后用它找回谁是谁。\
                 结论摘要默认只有一行（≤{LIST_SUMMARY_MAX_CHARS} 字符）：要全文再调一次并传 include_summary=true，\
                 或直接等那一轮结论。\
                 申请前先 list_teammates 盘点：只复用同一件事可续接的队友；\
                 新任务与名册里任何队友的任务都无关时照常 request_teammate 新建，\
                 不要把新任务 assign_task 给不相关的旧队友。"
            ),
            parameters: params_object(&[(
                "include_summary",
                boolean().desc(&format!(
                    "可选。true = 摘要全文（≤{SUMMARY_MAX_CHARS} 字符）；缺省 false = 一行、截到 {LIST_SUMMARY_MAX_CHARS}。"
                )),
                false,
            )]),
        },
        crate::contracts::ToolDef {
            name: DISMISS_TOOL.into(),
            description: "删除一个队友及其全部历史（会话、消息、run、绑定），**不可恢复**；\
                          结论已拿到且不再有同一件事的后续时删掉它回收名册名额\
                          （名册满先 list_teammates 找空闲且已了结的）。\
                          回执带删前最后一份结论（`output`、`last_result`、\
                          `has_result`），删完就再也读不到它。队友在跑时默认拒绝，\
                          `force=true` 先停止再删除；还没拿到结论或还要续接同一件事时不要删。"
                .into(),
            parameters: params_object(&[
                (
                    "teammate",
                    string().desc("队友名字（`general-purpose-0001`）或子会话 id。"),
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
                "读一个队友**某一轮的过程**（调了哪些工具、命令回显、哪一步停下），\
                 核对关键数字是测出的还是估的——不用为每个数字重跑。\
                 只读视图：不改交付状态，同一轮可任意多次读，已等过结论也能读。\
                 每行一条消息：`▶ 指令` / `→ 工具调用` / `💬 正文` / `← 工具结果`；\
                 默认最近 {TRANSCRIPT_DEFAULT_LINES} 行（max_lines 可调 {TRANSCRIPT_MIN_LINES}..={TRANSCRIPT_MAX_LINES}），\
                 超长从**前**砍（越后越接近卡住的那一步）。"
            ),
            parameters: params_object(&[
                (
                    "teammate",
                    string().desc(
                        "队友名字（`general-purpose-0001`）、子会话 id，或某一轮的 run_id。",
                    ),
                    true,
                ),
                (
                    "run_id",
                    string().desc(
                        "可选。只读哪一轮；缺省 = 最新一轮。别人家的 run_id 报错，不静默改读最新。",
                    ),
                    false,
                ),
                (
                    "max_lines",
                    string().desc(&format!(
                        "可选。返回多少行（从尾部取），{TRANSCRIPT_MIN_LINES}..={TRANSCRIPT_MAX_LINES}，\
                         缺省 {TRANSCRIPT_DEFAULT_LINES}；字符串或数字都收。"
                    )),
                    false,
                ),
            ]),
        },
    ]
}
