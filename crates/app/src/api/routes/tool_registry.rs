//! 动态工具注册端点：`POST /api/tools` / `DELETE /api/tools?name=<name>`。
//!
//! 定位：注册表（[`crate::tools::registry`]）的**管理面**，让「运行期增删工具」可被
//! 黑盒观测（`.tmp/accept_tool_mode.ps1` 的注册表验收面）。它只增删 `source=Dynamic`
//! 的条目：内置 / MCP / 插件工具各有自己的装配与连接生命周期，管理端点不得改写它们。
//!
//! 边界：动态工具**没有执行体**——`BuiltinTools::dispatch` 对它返回一个明确的 stub 结果
//! （见该处注释）。本端点不是「把任意代码注入成工具」的通道，`parameters` 只是给模型的
//! 参数 schema。
//!
//! 鉴权：与其余 `/api/*` 同口径——本机（`127.0.0.1`）默认可达；开启 `lan_enabled`
//! 后由全局访问口令门禁统一拦截（不在此处另做一套）。

use axum::extract::{Query as AxumQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::platform::state::SharedState;

use super::respond::{bad_request, error_response};

#[derive(Deserialize)]
pub(super) struct AddToolReq {
    name: String,
    #[serde(default)]
    description: String,
    /// 可选：参数 JSON Schema。省略时给一个空对象根（无参数工具）。
    #[serde(default)]
    parameters: Option<serde_json::Value>,
}

/// `POST /api/tools` —— 注册一个动态工具。
pub(super) async fn add_tool(
    State(state): State<SharedState>,
    Json(req): Json<AddToolReq>,
) -> Response {
    let name = req.name.trim().to_string();
    let parameters = req
        .parameters
        .unwrap_or_else(|| crate::tools::schema::params_object(&[])); // 只收对象根：下发给上游的 `parameters` 必须是 object，否则整个请求会被 400 拒收。
    if parameters.get("type").and_then(|t| t.as_str()) != Some("object") {
        return bad_request("parameters 必须是 type=object 的 JSON Schema");
    }
    let def = crate::contracts::ToolDef {
        name: name.clone(),
        description: req.description,
        parameters,
    };
    match state.tools.register_dynamic_tool(def) {
        Ok(()) => Json(serde_json::json!({ "ok": true, "name": name })).into_response(),
        Err(e) => bad_request(e),
    }
}

#[derive(Deserialize)]
pub(super) struct ToolNameQuery {
    name: Option<String>,
}

/// `DELETE /api/tools?name=<name>` —— 注销一个动态工具。
pub(super) async fn remove_tool(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<ToolNameQuery>,
) -> Response {
    let name = q.name.unwrap_or_default().trim().to_string();
    if name.is_empty() {
        return bad_request("name 不能为空");
    }
    if state.tools.unregister_dynamic_tool(&name) {
        return Json(serde_json::json!({ "ok": true, "name": name })).into_response();
    }
    error_response(
        StatusCode::NOT_FOUND,
        format!("动态工具不存在: {name}（内置 / MCP / 插件工具不能经此端点删除）"),
    )
}
