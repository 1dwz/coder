//! MCP / 插件管理端点的处理器（列表、重载、重连、启停、增删）。
//!
//! 从 `routes.rs` 抽出：这组端点是**配置管理面**——查/改 `mcp.json` 与 `plugins.json` 的
//! 状态，与对话/任务主链路无关。它们共同依赖 [`super::server_err`] 作为错误出口。

use axum::extract::{Path as AxumPath, Query as AxumQuery, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::state::SharedState;

use super::respond::resolve_query_cwd_opt;
use super::{bad_request, error_response, server_err};

use axum::http::StatusCode;

/// 把 MCP 端点的 `cwd` / `session_id` 查询参数解成工作目录（缺省 = 空串，只认全局层）。
///
/// MCP 的项目级配置是**按会话 cwd** 解析的，而 HTTP 是无状态的：端点必须由调用方
/// （前端根据当前会话）把根带进来。缺省空串不是宽容，而是把「没有工作区」 与
/// 「所有工作区」区分开——前者只能操作全局层，后者会把 A 工程的配置显示成 B 工程的。
///
/// 返回 `Box<Response>` 而不是 `Response`：后者较大，直接放进 `Err` 会触发 clippy 的
/// `result_large_err`（与 `respond::resolve_query_cwd` 同一处置）。
fn scope_cwd(state: &SharedState, q: &super::files::RulesQuery) -> Result<String, Box<Response>> {
    resolve_query_cwd_opt(state, q)
}

/// 「这个名字不存在」的**唯一**出口（MCP server 与插件两个面板同族）。
///
/// 它与「服务端自己坏了」是两回事：前者用户刷新/改名字即可（前端 `describeError` 对 404
/// 会把后端文案原样显示），后者只能看日志。旧实现把这一档也送进 `server_err`：于是在界面上
/// 「断开一个已被删掉的 server」显示为「服务端内部错误（错误编号 err-…）」，
/// 日志里还会多一条 error 级**假故障**——同一个文件里的 `plugin_remove` 早就是 404 了，
/// 同族端点两种口径。
fn not_found_named(message: String) -> Response {
    error_response(StatusCode::NOT_FOUND, message)
}

/// MCP server 列表与连接状态（前端 MCP 面板 / 调试用）。
/// 同时返回全局与**当前工作区**的项目级配置路径。
///
/// `project_config_path` 为 `null` = 调用方没给工作区（此时只列全局条目）。
pub(super) async fn list_mcp_servers(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<super::files::RulesQuery>,
) -> Response {
    let cwd = match scope_cwd(&state, &q) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let (global, project) = state.mcp.config_paths(&cwd);
    // 先登记该工作区的根（可能是第一次）：设置页常在没有活跃任务时打开，
    // 而根只在「有会话真用过它」时才进注册表——不在这里登记，项目条目就一条也列不出来，
    // 用户看到的是「我明明配了，界面上什么都没有」。
    let _ = state.mcp.ensure_root(&cwd).await;
    Json(serde_json::json!({
        "config_path": global,
        "project_config_path": project,
        "cwd": cwd,
        "servers": state.mcp.status(&cwd).await,
    }))
    .into_response()
}

/// 手动重载 MCP 配置（重读全局与该工作区的项目文件并对账，不等指纹变化）。
///
/// 适用于前端「刷新配置」按钮，或自动监测尚未轮到的紧急场景。
/// 返回本次变更摘要（新增/变更/移除的 server 名）与最新 server 列表。
pub(super) async fn mcp_reload(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<super::files::RulesQuery>,
) -> Response {
    let cwd = match scope_cwd(&state, &q) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let outcome = state.mcp.reload(&cwd).await;
    Json(serde_json::json!({
        "ok": true,
        "added": outcome.added,
        "changed": outcome.changed,
        "removed": outcome.removed,
        "servers": state.mcp.status(&cwd).await,
    }))
    .into_response()
}

/// 重连指定 MCP server（断开后立即重新连接，设置页「重连」按钮）。
pub(super) async fn mcp_reconnect(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<super::files::RulesQuery>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let cwd = match scope_cwd(&state, &q) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    // 如实分三档：名字不存在 → 404；连不上 → 200 带 `ok:false` 与真原因；连上 → 200 带工具清单。
    // 旧实现无条件回 `ok:true`，于是「重连一个已被删掉的 server」在界面上表现为
    // 「点了没反应、状态字不变」——用户无从判断该改配置还是该等（错误被压成成功）。
    let outcome = state.mcp.reconnect_status(&cwd, &name).await;
    if outcome["error"]
        .as_str()
        .is_some_and(|e| e.starts_with("未找到"))
    {
        return not_found_named(format!("未找到 MCP server `{name}`"));
    }
    Json(outcome).into_response()
}

/// 断开指定 MCP server（工具从 agent 循环移除，直到重连/重启）。
pub(super) async fn mcp_stop(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<super::files::RulesQuery>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let cwd = match scope_cwd(&state, &q) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    if !state.mcp.disconnect(&cwd, &name).await {
        return not_found_named(format!("未找到 MCP server `{name}`"));
    }
    Json(serde_json::json!({ "ok": true, "name": name })).into_response()
}

#[derive(Deserialize)]
pub(super) struct McpEnabledReq {
    pub(super) enabled: bool,
}

/// 启用/禁用 MCP server（写回 mcp.json；禁用即断开，启用立即连接）。
///
/// 写回目标是**条目自己那份文件**（全局或该工作区的项目文件），见
/// `McpManager::set_enabled`。
pub(super) async fn mcp_set_enabled(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<super::files::RulesQuery>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<McpEnabledReq>,
) -> Response {
    let cwd = match scope_cwd(&state, &q) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    match state.mcp.set_enabled(&cwd, &name, req.enabled).await {
        Ok(()) => Json(serde_json::json!({ "ok": true, "name": name, "enabled": req.enabled }))
            .into_response(),
        // `set_enabled` 的 Err 有两种：名字不存在（客户端可修正 → 404）与写回文件失败
        // （服务端故障 → 500 + 日志）。按文案分流是因为它的返回类型就是 `Result<(), String>`。
        Err(e) if e.starts_with("未找到") => not_found_named(e),
        Err(e) => server_err(anyhow::anyhow!(e)),
    }
}

/// 插件列表与连接状态（前端插件面板 / 调试用）。**不返回 vars 值**（只给键名，防 token 泄漏）。
pub(super) async fn list_plugins(State(state): State<SharedState>) -> Response {
    Json(serde_json::json!({
        "config_path": state.plugins.config_path(),
        "servers": state.plugins.status().await,
    }))
    .into_response()
}

/// 重载 `plugins.json`（无条件重读并对账；无需重启进程）。
///
/// 用途：AI 写完/改完 `plugins.json` 后立即生效，不必等 5 秒的周期轮询，
/// 与 `POST /api/mcp/reload` 同口径。返回新增/变更/删除的插件名，便于自检。
pub(super) async fn plugin_reload(State(state): State<SharedState>) -> Response {
    let outcome = state.plugins.reload().await;
    Json(serde_json::json!({
        "ok": true,
        "added": outcome.added,
        "changed": outcome.changed,
        "removed": outcome.removed,
        "servers": state.plugins.status().await,
    }))
    .into_response()
}

/// 重连指定插件（断开后立即重新连接）。
///
/// 签名与 [`plugin_stop`] 同口径：名字不存在回 404——旧实现在这里无条件回 `ok:true`，
/// 于是「重连一个已被删掉的插件」是一次静默空转（界面刷新后状态字不变）。
pub(super) async fn plugin_reconnect(
    State(state): State<SharedState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !state.plugins.reconnect(&name).await {
        return not_found_named(format!("未找到插件 `{name}`"));
    }
    Json(serde_json::json!({ "ok": true, "name": name })).into_response()
}

/// 断开指定插件（工具从 agent 循环移除，直到重连/重启）。
pub(super) async fn plugin_stop(
    State(state): State<SharedState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    if !state.plugins.disconnect(&name).await {
        return not_found_named(format!("未找到插件 `{name}`"));
    }
    Json(serde_json::json!({ "ok": true, "name": name })).into_response()
}

#[derive(Deserialize)]
pub(super) struct PluginEnabledReq {
    pub(super) enabled: bool,
}

/// 新增/编辑插件配置（写回 `plugins.json`）。
///
/// body：`{ name, url, vars?, enabled?, original_name? }`。
/// `original_name` 存在则为编辑既有插件（允许改名）；否则为新增。
/// 校验失败返回 400，写回失败返回 500。成功后返回最新插件状态列表。
pub(super) async fn plugin_upsert(
    State(state): State<SharedState>,
    Json(req): Json<PluginUpsertReq>,
) -> Response {
    let config = crate::plugins::PluginConfig {
        name: req.name,
        url: req.url,
        vars: req.vars,
        enabled: req.enabled,
    };
    match state
        .plugins
        .upsert_with_remove_vars(config, req.original_name.as_deref(), &req.remove_vars)
        .await
    {
        Ok(()) => Json(serde_json::json!({
            "ok": true,
            "servers": state.plugins.status().await,
        }))
        .into_response(),
        // 名字不存在（用户可修正 → 404）与写回失败（磁盘满 / 文件被占 → 500）分开报。
        // 全压成 400 的后果：用户在「写不进去」时被告诉「你填的东西不对」，会反复改 url /
        // 名字重试；而 500 通道才会记一条 error 日志，压成 400 时服务端零日志
        // （2026-12 审查 P2）。与同文件 `plugin_set_enabled` 同一分流形状。
        Err(e) if e.starts_with("未找到") => not_found_named(e),
        Err(e) if e.starts_with("写回") => server_err(anyhow::anyhow!(e)),
        Err(e) => bad_request(e),
    }
}

#[derive(Deserialize)]
pub(super) struct PluginUpsertReq {
    name: String,
    url: String,
    /// 变量键值（如上认证 token）；缺省不写 set。
    #[serde(default)]
    vars: std::collections::HashMap<String, String>,
    /// 是否启用（缺省 true）
    #[serde(default = "plugin_default_enabled")]
    enabled: bool,
    /// 编辑既有插件时传旧名（允许改名）；新增时不传。
    /// `alias = "originalName"` 兼容旧前端发的 camelCase（serde 默认忽略未知字段，
    /// 只认 snake_case 时编辑保存会被误判为新增同名插件 → 400「插件名已存在」）。
    #[serde(default, alias = "originalName")]
    pub(super) original_name: Option<String>,
    /// 编辑时从已有配置中明确删除的变量键（值留空不会删除）。
    /// `alias = "removeVars"` 对称兼容 camelCase 调用方。
    #[serde(default, alias = "removeVars")]
    pub(super) remove_vars: Vec<String>,
}

pub(super) fn plugin_default_enabled() -> bool {
    true
}

/// 删除插件（内存 + 写回 `plugins.json`）；未找到返回 404。
pub(super) async fn plugin_remove(
    State(state): State<SharedState>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    match state.plugins.remove(&name).await {
        Ok(true) => Json(serde_json::json!({
            "ok": true,
            "servers": state.plugins.status().await,
        }))
        .into_response(),
        Ok(false) => error_response(StatusCode::NOT_FOUND, format!("未找到插件 `{name}`")),
        Err(e) => server_err(anyhow::anyhow!(e)),
    }
}

/// 启用/禁用插件（禁用即断开，启用立即连接）。**写回 `plugins.json`**（持久化 enabled）。
pub(super) async fn plugin_set_enabled(
    State(state): State<SharedState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<PluginEnabledReq>,
) -> Response {
    match state.plugins.set_enabled(&name, req.enabled).await {
        Ok(()) => Json(serde_json::json!({ "ok": true, "name": name, "enabled": req.enabled }))
            .into_response(),
        // 同 `mcp_set_enabled`：名字不存在（用户可修正）与写回失败（服务端故障）分开报。
        Err(e) if e.starts_with("未找到") => not_found_named(e),
        Err(e) => server_err(anyhow::anyhow!(e)),
    }
}
