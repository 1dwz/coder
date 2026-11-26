//! 路由表：72 条 .route( 声明（唯一装配点，按路径顺序）
//!

use super::*;
/// 主路由（State = SharedState）：由 `http_app` 统一挂中间件与 state。
pub fn router() -> Router<SharedState> {
    Router::new()
        .route("/", get(assets))
        .route("/*path", get(assets))
        .route("/api/health", get(health))
        // 局域网鉴权入口：`/api/auth` 是 gate 中间件唯一放行的 /api 路径（见 `crate::auth`）
        .route("/api/auth", post(crate::auth::login))
        .route("/api/auth/rotate", post(crate::auth::rotate))
        .route("/api/session", post(create_session))
        .route("/api/sessions", get(list_sessions))
        .route(
            "/api/sessions/:id",
            get(get_session_dto).delete(delete_session),
        )
        .route("/api/sessions/:id/model", post(set_session_model))
        .route("/api/sessions/:id/rename", post(rename_session))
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
        .route("/api/settings", get(get_settings).put(put_settings))
        // 原生通知（Windows Toast）：开关 / 发一条测试通知 / 把桌面壳带回前台。
        // 为何不靠网页的 Notification API 见 `crate::toast` 的模块文档。
        .route(
            "/api/notify/settings",
            get(get_notify_settings).post(put_notify_settings),
        )
        .route("/api/notify/test", post(send_test_notification))
        // 前端上报「没在看时结束了」：由服务端弹原生 Toast（详见 crate::toast）。
        .route("/api/notify/event", post(notify_event))
        .route("/api/notify/focus", post(focus_shell))
        // 模型目录（models.dev）：候选查询 + 手动刷新。缓存与刷新由
        // `boot.rs::spawn_maintenance` 维护，这两个端点只读/触发一次拉取。
        .route("/api/model-catalog", get(model_catalog_search))
        .route("/api/model-catalog/reload", post(model_catalog_reload))
        .route(
            "/api/tools",
            get(catalog::list_tools)
                .post(tool_registry::add_tool)
                .delete(tool_registry::remove_tool),
        )
        // 单系统提示词预览（只读）：主 agent 的 system 全文 + 首轮上下文。
        // 与真实运行同源（`agent::build_system_prompt`）。
        .route("/api/prompt", get(prompt::main_prompt))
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
        // 角色预设：`<数据目录>/Models/<id>/system.md` 的可切换整套人格（见 `crate::models`）。
        // 放在 /api/prompt 之前（路径顺序）：两者都是「当前的 system 是什么」，
        // 这条回答「有哪几个可选」、那条回答「具体发了些什么」。
        .route("/api/models", get(models::list_models))
        .route("/api/models/select", post(models::select_model))
        .route("/api/models/:id/body", get(models::model_body))
        // 团队（多角色）：列表 / 切换 / 编辑 / 删除，以及会话维度的名册与任务。
        .route("/api/teams", get(teams::list_teams))
        .route("/api/teams/select", post(teams::select_team))
        .route(
            "/api/teams/:id",
            axum::routing::put(teams::save_team).delete(teams::delete_team),
        )
        .route("/api/sessions/:id/team", get(teams::session_team))
        .route("/api/pick-workspace", post(pick_workspace))
        .route("/api/new-workspace", post(new_workspace))
        .route("/api/dirs", get(list_dirs))
        .route("/api/paste", post(save_paste))
}
