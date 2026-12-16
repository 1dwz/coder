//! hook 层的**只读**观测端点。
//!
//! - `GET /api/hooks?cwd=…`：当前工作区实际装配到了哪些 hook（事件 / matcher / 命令 /
//!   来源文件 / 层），以及**哪些配了但没生效**（坏文件、不支持的事件与类型、被
//!   `disableAllHooks` 关掉的整层）。
//!
//! 为什么必须有这个端点：hook 的失败形态几乎全是**静默**的——配置写在 `.claude/settings.json`
//! 里但工作区换了、matcher 拼错、脚本路径不存在、事件名本仓不支持。没有一处能直接读出
//! 「现在到底装了什么」的话，用户只能靠猜，而这正是「守卫有时生效有时不生效」的来源。
//!
//! 与真实运行**同源**：直接调 [`crate::integrations::hooks::HookSet::load`]，不另写一份装配。

use axum::extract::{Query as AxumQuery, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::platform::state::SharedState;

#[derive(Deserialize)]
pub(super) struct HooksQuery {
    #[serde(default)]
    pub(super) cwd: String,
    #[serde(default)]
    pub(super) session_id: String,
}

/// `GET /api/hooks`：装配结果（只读，不触发任何 hook 执行）。
pub(super) async fn list_hooks(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<HooksQuery>,
) -> Response {
    let as_rules = super::RulesQuery {
        cwd: q.cwd.clone(),
        session_id: q.session_id.clone(),
    };
    let cwd = match super::respond::resolve_query_cwd(&state, &as_rules) {
        Ok(cwd) => cwd,
        // 工作区解析不出来时**照样报 hook 层的真实状态**：hook 的落点里只有项目层需要 cwd，
        // 用户层三层与 cwd 无关。这里如实降级成「按进程工作目录解析」并把这个事实写进响应，
        // 而不是 400——诊断端点在地址给错时仍然有用。
        Err(resp) => {
            let fallback = std::env::current_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let set = crate::integrations::hooks::HookSet::load(&fallback);
            let mut body = set.describe();
            if let Some(obj) = body.as_object_mut() {
                obj.insert(
                    "warning".into(),
                    serde_json::Value::String(format!(
                        "工作区未能解析（{}），以下读数是按进程工作目录 {fallback} 计算的",
                        resp.status()
                    )),
                );
            }
            return Json(body).into_response();
        }
    };
    Json(crate::integrations::hooks::HookSet::load(&cwd).describe()).into_response()
}
