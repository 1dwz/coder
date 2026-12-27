//! 路由表：73 条 .route( 声明（唯一装配点，按路径顺序）
//!

use super::*;
/// 主路由（State = SharedState）：由 `http_app` 统一挂中间件与 state。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/", get(assets))
        .route("/*path", get(assets))
        .route("/api/health", get(health))
        // 局域网鉴权入口：`/api/auth` 是 gate 中间件唯一放行的 /api 路径（见 `crate::security::auth`）
        .route("/api/auth", post(crate::security::auth::login))
        .route("/api/auth/rotate", post(crate::security::auth::rotate))
        .route("/api/session", post(create_session))
        .route("/api/sessions", get(list_sessions))
        // 角色：一角色一份 Markdown（`<数据目录>/Agents/*.md`），只替换 system 的 role 段。
        // 与旧的成员子会话编排无关：角色是独立身份功能，队友分发走独立会话。
        .route("/api/agents", get(agents::list_agents))
        .route("/api/agents/select", post(agents::select_agent))
        .route("/api/agents/import", post(agents::import_agents))
        .route("/api/agents/:id/body", get(agents::agent_body))
        .route("/api/agents/:id/export", get(agents::export_agent))
        .route("/api/agents/:id", delete(agents::delete_agent))
        // 单会话读：**只有 DELETE**。`GET /api/sessions/:id` 已删除——它曾是给
        // 「当前会话是否还在列表里」做的探针，而列表 DTO 与它同形，前端从列表就能
        // 回答同一个问题（`routeCoverage` 会把「后端有、前端零调用点」判红）。
        .route("/api/sessions/:id", delete(delete_session))
        .route("/api/sessions/:id/model", post(set_session_model))
        // 会话级思考等级覆盖（输入区模型弹窗的「思考强度」）：空串 = 清除、回退模型级/全局。
        .route("/api/sessions/:id/thinking", post(set_session_thinking))
        .route("/api/sessions/:id/rename", post(rename_session))
        // 重新生成会话标题：一次辅助 LLM 调用（`settings::Purpose::Title` 那条链），
        // 不建 run、不写消息。与 `/rename` 分开是因为两者语义相反——`/rename` 写用户
        // 打的字，这条**覆盖**已有标题。
        .route("/api/sessions/:id/title", post(regenerate_title))
        // 指令优化（输入区按钮）：一次调用改写草稿并回填，不建 run、不写消息。
        // 放在 sessions 段是因为它按**会话**取上下文（AGENTS.md / 规则 / 记忆 / 最近对话）。
        .route("/api/sessions/:id/polish", post(polish::polish_instruction))
        .route("/api/pins", get(list_pins))
        .route("/api/pins/toggle", post(toggle_pin))
        .route("/api/workspaces/names", get(list_workspace_names))
        .route("/api/workspaces/rename", post(rename_workspace))
        .route("/api/sessions/:id/messages", get(list_messages))
        .route("/api/sessions/:id/tokens", get(session_tokens))
        // 手动压缩上下文（与自动压缩同一条摘要与落库链路）；预览与执行共用一个路径，
        // 分开两种方法而不是靠 query 开关：两者副作用不同（一个只读、一个改库）。
        .route(
            "/api/sessions/:id/compact",
            get(compact_preview).post(compact_now),
        )
        .route(
            "/api/sessions/:id/active-run",
            get(runs::session_active_run),
        )
        // 右栏的两个会话级读数（工作区 git 状态 / 当前待办清单）。
        // 放在 sessions 段：两者都按**会话**定位（会话带 cwd 与 session_id），
        // 而它们回答的都是「这个会话周围现在是什么样」。
        .route("/api/sessions/:id/git", get(runs::session_git))
        .route("/api/sessions/:id/todos", get(runs::session_todos))
        // 子代理读数：派出的子代理与它们的真实状态（右栏「子代理」块的数据源）。
        // 服务端算，客户端只投影——状态、结论、活跃数都由库里的行得出。
        .route("/api/sessions/:id/subagents", get(runs::session_subagents))
        // 会话目标（`/goal`）：GET 读、POST 执行一条命令（Set 成功时 202 + run）、
        // DELETE 清除。目标条与 composer 的 `/goal` 都走这三条。
        .route(
            "/api/sessions/:id/goal",
            get(goal::get_goal)
                .post(goal::goal_command)
                .delete(goal::clear_goal),
        )
        .route("/api/chat", post(chat))
        .route("/api/runs/:id/events", get(runs::run_events))
        .route("/api/runs/:id/status", get(runs::run_status))
        .route("/api/runs/:id/cancel", post(runs::cancel_run))
        .route("/api/runs/:id/retry", post(runs::retry_run))
        .route("/api/runs/:id/input", post(runs::input_to_run))
        // 编辑并重发：从某条用户消息起截断历史（随后用普通 /api/chat 提交改写后的正文）。
        .route("/api/sessions/:id/rewind", post(runs::rewind_session))
        // 回答 ask_user_question（唤醒阻塞中的工具调用）；只能投给**该 run** 挂起的提问
        .route("/api/runs/:id/answer", post(runs::answer_run))
        .route("/api/runs", get(runs::list_runs))
        .route(
            "/api/sessions/:id/queue",
            get(runs::list_queue).post(runs::queue_run),
        )
        .route(
            "/api/sessions/:id/queue/:qid",
            delete(runs::remove_queue).patch(runs::update_queue),
        )
        .route("/api/tasks", get(tasks::list_tasks))
        .route("/api/tasks/:id/cancel", post(tasks::cancel_task))
        // 定时任务：一条「路径 + 指令 + 排期」，到点建一条普通会话 + 一轮普通任务。
        // 五个端点都接前端（设置弹窗「定时」分区）；`/run` 是「立即跑一次」，
        // 不推进排期——到点那次照常会来。
        .route(
            "/api/schedules",
            get(schedules::list_schedules).post(schedules::create_schedule),
        )
        // 只算不存：「这条排期接下来什么时候跑」。放在 `:id` 之前声明（静态段优先）。
        .route("/api/schedules/preview", post(schedules::preview_schedule))
        .route(
            "/api/schedules/:id",
            delete(schedules::delete_schedule).patch(schedules::update_schedule),
        )
        .route("/api/schedules/:id/run", post(schedules::run_schedule_now))
        .route("/api/settings", get(get_settings).put(put_settings))
        // 本地网关模型发现：读 `{base}/models`，只把「有数据」的条目**只补不覆盖**地
        // 并进模型列表，并打上来源标记（`local_gateway`）。key 走服务端（不进前端），
        // 字段映射只有一份实现。
        .route("/api/models/discover-local", post(discover_local_models))
        .route(
            "/api/tools",
            get(catalog::list_tools)
                .post(tool_registry::add_tool)
                .delete(tool_registry::remove_tool),
        )
        // 单系统提示词预览（只读）：主 agent 的 system 全文 + 首轮上下文。
        // 与真实运行同源（`agent::build_system_prompt`）。
        .route("/api/prompt", get(prompt::main_prompt))
        // hook 层观测（只读）：装配结果 + 配了没生效的项（坏文件 / 不支持的事件与类型）。
        // 走 `/api/hooks` 而不是塞进 `/api/settings`：它的判据是**工作区**（项目层落点），
        // 而设置是进程级事实。
        .route("/api/hooks", get(hooks::list_hooks))
        .route("/api/mcp/servers", get(mcp_plugins::list_mcp_servers))
        .route("/api/mcp/reload", post(mcp_plugins::mcp_reload))
        .route(
            "/api/mcp/servers/:name/reconnect",
            post(mcp_plugins::mcp_reconnect),
        )
        .route("/api/mcp/servers/:name/stop", post(mcp_plugins::mcp_stop))
        .route(
            "/api/mcp/servers/:name/enabled",
            post(mcp_plugins::mcp_set_enabled),
        )
        .route(
            "/api/plugins/servers",
            get(mcp_plugins::list_plugins).post(mcp_plugins::plugin_upsert),
        )
        .route("/api/plugins/reload", post(mcp_plugins::plugin_reload))
        .route(
            "/api/plugins/servers/:name",
            delete(mcp_plugins::plugin_remove),
        )
        .route(
            "/api/plugins/servers/:name/reconnect",
            post(mcp_plugins::plugin_reconnect),
        )
        .route(
            "/api/plugins/servers/:name/stop",
            post(mcp_plugins::plugin_stop),
        )
        .route(
            "/api/plugins/servers/:name/enabled",
            post(mcp_plugins::plugin_set_enabled),
        )
        .route("/api/skills", get(catalog::list_skills))
        // 命令（人机双入口的流程指引）：内置 + 全局 + 项目级三层层叠。
        // 人侧给输入区的 `/` 补全，模型侧给 `use_command` 的清单——同一份数据，不另写一份。
        .route("/api/commands", get(catalog::list_commands))
        // 结论卡里 `path:line` 点开的那一眼；放在 /api/files 之前（路径顺序）。
        .route("/api/file", get(preview_file))
        .route("/api/files", get(list_files))
        .route("/api/rules", get(list_rules))
        .route("/api/pick-workspace", post(pick_workspace))
        .route("/api/new-workspace", post(new_workspace))
        // 单目录浏览：**保留但不接前端**——`routeCoverage.test.mjs` 的 EXEMPT 里有一条
        // 写明了理由（当前 UI 只用系统对话框选择工作区）。删它会同时删掉白名单那一条；
        // 接它则等于给一个「文档说能用、界面里找不到」的端点补入口，两件事都不该顺手做。
        .route("/api/dirs", get(list_dirs))
        .route("/api/paste", post(save_paste))
}
