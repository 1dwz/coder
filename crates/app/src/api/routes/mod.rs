//! HTTP 路由：会话/消息/任务/设置/工具/技能 API、任务事件 SSE、内嵌前端静态资源。
//!
//! 任务模型：/api/chat 创建 Run（DB 持久化，pending）后立即返回 202，agent 后台执行；
//! 事件先写 runs::run_events（唯一事实源）再广播，前端经 GET /api/runs/:id/events 先重放后实时订阅。
//! 任务生命周期与 SSE 连接解耦：F5 刷新/切换会话/断网不影响任务，进程重启自动恢复执行。

use axum::extract::{Path as AxumPath, Query as AxumQuery, State};
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;

use crate::engine::agent;
use crate::platform::db::resolve_message_kind;
use crate::platform::state::SharedState;

/// MCP / 插件管理端点（从本文件抽出，见其模块文档）。
mod mcp_plugins;
/// 指令优化（输入区「优化指令」按钮）：一次调用改写草稿，不建 run、不落库。
mod polish;
/// 系统提示词预览（主 agent）。
mod prompt;
mod runs;
mod tasks;
mod tool_registry;

mod files;

// 子模块：本模块只留子模块声明、`Assets` 与路由装配。
// `table.rs` 是唯一装配点（条数写在它的头注释里；`frontend/gates/routes.test.mjs` 也以它为
// 唯一判据来源——这里不再抄一份数字：抄一份就会漂，实测这里曾写 68 而表里已是 70）。
// handler 段用 `pub(in crate::api::routes) use self::x::*`：兄弟模块之间只能经父模块的
// **已提级绑定**互相看到（私有绑定对后代可见、对兄弟不可见——P4 的结论）。
mod agents;
/// skills / commands / 工具清单端点（从本文件抽出）。
mod catalog;
mod chat;
/// 会话目标（`/goal`）：读、命令、清除。
mod goal;
mod health;
/// hook 层观测（`GET /api/hooks`）：实际装配到了哪些用户脚本，以及哪些配了没生效。
mod hooks;
/// 定时任务（`/api/schedules`）：列表 / 新建 / 改 / 删 / 立即运行。
mod schedules;
mod sessions;
mod settings;
mod table;
mod webassets;

pub(in crate::api::routes) use self::chat::*;
pub(in crate::api::routes) use self::health::*;
pub(in crate::api::routes) use self::sessions::*;
pub(in crate::api::routes) use self::settings::*;
pub use self::table::router;
pub(in crate::api::routes) use self::webassets::*;

// 对外（`crate::api::routes::X`）仍被引用的条目必须重新导出。
pub(crate) use self::chat::validate_input;

pub(crate) use files::cleanup_paste_dir;
pub(super) use files::RulesQuery;
#[cfg(test)]
use files::MAX_PASTE_BYTES;
#[cfg(test)]
use files::{is_drive_root, next_available_dir, workspace_suffix, PasteReq};
use files::{
    list_dirs, list_files, list_rules, new_workspace, pick_workspace, preview_file, save_paste,
};

// ---------- 统一的响应构造 ----------
//
// 这三类响应在 routes.rs 里被重复写了 20+ 次（每次 4 行）（`Json(serde_json::json!(...))`
// + `into_response()`），既占篇幅又容易写漏、写错状态码——例如「会话不存在」有 8 处，
// 其中一处曾误用 400（客户端无法用统一判据处理，见 `.coder/memory/代码质量基线.md`）。
// 收敛为命名函数后，状态码与文案各只有一处定义。

mod respond;
// 各路由模块共用同一响应出口：状态码口径必须唯一。**实现在 `crate::api::respond`**
// （`auth` 中间件也要用它；留在 routes 里会让 auth → routes 成环），这里只做转发，
// 使全部既有 `use super::{bad_request, ..}` 调用点保持一行不变。
pub(crate) use crate::api::respond::{
    bad_request, error_response, is_server_fault, server_err, session_not_found,
};

// ---------- 内嵌前端静态资源 ----------

#[derive(rust_embed::RustEmbed)]
#[folder = "../../frontend/dist"]
struct Assets;

#[cfg(test)]
mod tests;
