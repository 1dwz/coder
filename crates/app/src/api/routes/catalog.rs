//! skills / commands / 工具清单
//!

use super::*;

pub(in crate::api::routes) async fn list_skills(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<RulesQuery>,
) -> Response {
    // `cwd`/`session_id` 两个来源都可缺省（与 `/api/rules` 同一口径）：
    // 没有工作区时仍有意义——全局那一层照样能列。`session_id` 给了但会话不存在仍是 404。
    let cwd = match super::respond::resolve_query_cwd_opt(&state, &q) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    let sid = q.session_id.trim();
    let scope =
        crate::prompt::skills::resolve_scope(&state.db, &cwd, (!sid.is_empty()).then_some(sid));
    let global = crate::prompt::skills::resolve_dir(&state.db);
    // 本轮参与扫描的三层（顺序即优先级）：前端展示「哪个目录生效」时用它，
    // 而不是自己拼路径（拼错不会报错，只是显示一个不存在的目录）。
    // 先在宏外建好：`json!` 里嵌闭包 + `::<Vec<_>>` 会让宏的 token 解析失败。
    let dirs: Vec<serde_json::Value> = scope
        .dirs
        .iter()
        .map(|(d, l)| {
            serde_json::json!({
                "path": d.to_string_lossy(),
                "layer": l.label(),
                "exists": d.is_dir(),
            })
        })
        .collect();
    Json(serde_json::json!({
        "dir": global.to_string_lossy(),
        "dirs": dirs,
        // 清单与模型侧 `use_skill` **同一份**（同一个 `list_in_dirs`）：否成就变成
        // 「界面里列着、模型却加载不了」或反之，且两边都不报错。
        "skills": crate::prompt::skills::list_in_dirs(&scope),
    }))
    .into_response()
}

/// 可用命令清单（供输入区 `/` 补全与排查用）。
///
/// **不按模式过滤**：本端点回答「这台机器上有哪些命令定义」（人侧补全需要全量，
/// 与 `/api/skills` 同一取向）；「本轮哪些命令真的可用」由模型侧的首轮上下文段给出，
/// 它已经过了 `external` 闸门（见 `commands::available`）。两端各按自己的用途给数据，
/// 而不是让一个端点同时回答两个问题。
///
/// 每项带 `when`（触发条件）——它同时是「模型为何能主动路由」的依据，界面上也可展示。
pub(in crate::api::routes) async fn list_commands(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<RulesQuery>,
) -> Response {
    // 与 `/api/skills`、`/api/rules` 共用双源契约：`cwd` 优先，否则 `session_id` 反查；
    // 传了不存在的会话必须 404，而不是静默按空 cwd 只列全局命令。
    let cwd = match super::respond::resolve_query_cwd_opt(&state, &q) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    let cwd = cwd.trim().to_string();
    Json(serde_json::json!({
        "global_dir": crate::prompt::commands::global_dir().to_string_lossy().replace('\\', "/"),
        "project_dir": crate::prompt::commands::project_dir(&cwd)
            .map(|p| p.to_string_lossy().replace('\\', "/")),
        "commands": crate::prompt::commands::collect(&cwd),
    }))
    .into_response()
}

/// 全部工具清单（`GET /api/tools`）：内置 + MCP + 插件，供「工具查看」弹窗按来源分组展示。
///
/// 内置工具经 [`crate::tools::BuiltinTools::status`] 给出；条件性内置工具
/// （use_skill / todo_write 等）不在 `status()` 里，单独补上——否则弹窗会出现
/// 「能调用但列表里找不到」的空白。
///
/// 内置条目带 `group`（`tool_catalog::group_of`）：界面据此分组渲染。
///
/// **不再逐条标注 `enabled` / `gated`，也不再有 `policy_source`**：那是项目级工具开关
/// （`.coder/tools.json`）的产物，该机制已整份删除。现在没有任何按工具的全局开关；
/// 唯一门禁是工作区不存在时的只读回退（见 `crate::tools::pipeline::Pipeline`）。留着一个永远恒真的
/// “可用”标记比删掉更糟：它会让人以为还有一个全局开关在起作用。
pub(in crate::api::routes) async fn list_tools(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<files::RulesQuery>,
) -> Response {
    // MCP 工具按**会话 cwd** 解析（项目级 mcp.json 是每个工作区一份）：清单也必须同口径，
    // 否则工具弹窗会把别的工程的项目级工具列成「你能用的」。没给 cwd ⇒ 只列全局层。
    let cwd = match super::respond::resolve_query_cwd_opt(&state, &q) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    // 同 `/api/mcp/servers`：先登记该工作区的根，否则工具弹窗只看到全局层。
    let _ = state.mcp.ensure_root(&cwd).await;
    let (mcp, plugin_tools) = tokio::join!(state.mcp.tool_defs(&cwd), state.plugins.tool_defs());
    let mut builtin = state.tools.status();
    // 条件性内置工具与目标工具也补进清单：它们由 `tool_catalog::append_conditional_defs`
    // 追加，而 `state.tools.status()` 只含内置注册表里的那些，不补会出现「能被调用、
    // 清单里却找不到」的空白。
    //
    // **清单必须覆盖全部条件性内置工具**：少一项就意味着「它能被调用，但界面上看不到」。
    // 目标工具同样**不按功能开关过滤**（清单回答「有哪些能力」，与「本轮给不给它」是两件事）。
    let extras = [
        crate::prompt::skills::tool_def_def(),
        crate::prompt::commands::tool_def_def(),
        crate::tools::mcp_reconnect::mcp_reconnect_tool_def_def(),
        crate::engine::todo::tool_def_def(),
        crate::engine::finish::tool_def_def(),
    ]
    .into_iter()
    .chain(crate::engine::goal::tools::tool_defs(true))
    // 子代理工具同样**不按会话归属过滤**：清单回答「有哪些能力」（同上一条注释）。
    .chain(crate::engine::subagent::tool_defs())
    // 代码定位：同样恒列（清单回答「有哪些能力」，与「这一轮给不给它」是两件事）。
    .chain(crate::engine::locate::tool_defs());
    for d in extras {
        // 内置注册表里已有的不重复追加（动态注册可能已占用同名）。
        let known = builtin
            .iter()
            .any(|v| v.get("name").and_then(|n| n.as_str()) == Some(d.name.as_str()));
        if !known {
            builtin.push(serde_json::json!({ "name": d.name, "description": d.description }));
        }
    }
    // 逐条补上：动态注册标记（前端/黑盒据此区分「内置」与「运行期注册」）与分组。
    for v in builtin.iter_mut() {
        let Some(name) = v.get("name").and_then(|n| n.as_str()).map(str::to_string) else {
            continue;
        };
        let dynamic = state.tools.is_dynamic_tool(&name);
        if let Some(obj) = v.as_object_mut() {
            if dynamic {
                obj.insert("dynamic".into(), serde_json::json!(true));
            }
            // 动态注册工具归「扩展能力」（`group_of` 的兜底分支）；`BuiltinTools::status`
            // 已自带 `group` 的条目以它自己那份为准，避免两处取值打架。
            if !obj.contains_key("group") {
                obj.insert(
                    "group".into(),
                    serde_json::json!(crate::tools::catalog::group_of(&name)),
                );
            }
        }
    }
    let mcp: Vec<serde_json::Value> = mcp
        .into_iter()
        .map(|t| serde_json::json!({ "name": t.name, "description": t.description, "mcp": true }))
        .collect();
    let plugin_tools: Vec<serde_json::Value> = plugin_tools
        .into_iter()
        .map(
            |t| serde_json::json!({ "name": t.name, "description": t.description, "plugin": true }),
        )
        .collect();
    Json(serde_json::json!({
        "builtin": true,
        "tools": builtin,
        "mcp_tools": mcp,
        "plugin_tools": plugin_tools,
        // 动态注册工具名：与内置清单里的 `dynamic:true` 标记配合，便于黑盒/前端区分来源。
        "dynamic_tools": state.tools.dynamic_tool_names(),
    }))
    .into_response()
}
