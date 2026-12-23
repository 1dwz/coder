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
use axum::http::StatusCode;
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
        // **只限 400（没给来源）/ 404（会话不存在）**：5xx 是读库失败等服务端故障，
        // 把它塌成 200 + 进程 cwd 读数会让面板把「库坏了」显示成一份正常的 hook 装配。
        Err(resp)
            if matches!(
                resp.status(),
                StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND
            ) =>
        {
            let fallback = std::env::current_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let set = crate::integrations::hooks::HookSet::load(&fallback);
            let mut body = set.describe();
            // `describe()` 始终带 `warning`（正常为 null），这里把它覆写成真正的降级说明。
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
        Err(resp) => return *resp,
    };
    Json(crate::integrations::hooks::HookSet::load(&cwd).describe()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::get;
    use tower::ServiceExt as _;

    async fn get_hooks(state: SharedState, uri: &str) -> (StatusCode, serde_json::Value) {
        let app = axum::Router::new()
            .route("/api/hooks", get(list_hooks))
            .with_state(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        (status, crate::test_support::json_body(resp).await)
    }

    fn encode(s: &str) -> String {
        let mut out = String::new();
        for b in s.as_bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(*b as char)
                }
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }

    /// 没有工作区来源时不是 400：按进程工作目录降级，且响应里带 `warning` 字符串。
    /// 反向对照：去掉 `describe()` 的 `warning` 键 → 路由器覆写前它不在，契约会失联；
    /// 去掉降级分支里的覆写 → 本用例红。
    #[tokio::test]
    async fn 无法解析工作区时降级读数带warning() {
        let (state, dir) = crate::test_support::state("hooks-route-warning");
        let (status, v) = get_hooks(state, "/api/hooks?").await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(status, StatusCode::OK, "降级也必须 200 并给出真实读数: {v}");
        assert!(
            v["warning"].is_string(),
            "必须写明读数按进程工作目录计算: {v}"
        );
        assert!(v["events"].is_array(), "仍然要带真实装配读数: {v}");
    }

    /// 带 `session_id` 时按会话的 cwd 解析（面板带当前会话走这条），`warning` 为 null。
    #[tokio::test]
    async fn 会话id按会话工作区解析且warning为null() {
        let (state, dir) = crate::test_support::state("hooks-route-session");
        let ws = std::env::temp_dir().join(format!("coder-hooks-route-sws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let ws_str = ws.to_string_lossy().into_owned();
        let sid = state.db.create_session(&ws_str).unwrap().id;
        let (status, v) =
            get_hooks(state, &format!("/api/hooks?session_id={}", encode(&sid))).await;
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["cwd"], ws_str, "必须按会话 cwd 解析: {v}");
        assert!(
            v["warning"].is_null(),
            "正常解析时 warning 必须是 null: {v}"
        );
    }

    /// `session_id` 反查读库失败（500）不得降级成 200 + 进程 cwd 读数。
    ///
    /// 故障注入：毒化 `Db` 连接互斥锁（与 `engine::goal::tests::目标工具读库失败不伪装成无目标`
    /// 同一手法）。反向对照：把状态判断去掉、恢复成一概降级 → 状态变 200 且 body 变成带
    /// `warning` 的 hook 读数，第一条断言红。
    #[tokio::test]
    async fn 会话读库失败返回500不降级() {
        let (state, dir) = crate::test_support::state("hooks-route-db-fail");
        let ws = crate::test_support::fresh_temp_dir("hooks-route-db-fail-ws");
        let ws_str = ws.to_string_lossy().into_owned();
        let sid = state.db.create_session(&ws_str).unwrap().id;
        // 注入前先确认正常读取可用，否则下面的 500 证明不了是读库失败造成的。
        assert!(state.db.get_session(&sid).unwrap().is_some());

        let conn = state.db.conn.clone();
        let _ = std::thread::spawn(move || {
            let _g = conn.lock().unwrap();
            panic!("毒化数据库连接锁（测试注入，用于制造读库失败）");
        })
        .join();
        assert!(
            state.db.get_session(&sid).is_err(),
            "故障注入未生效：读库仍成功"
        );

        let (status, v) =
            get_hooks(state, &format!("/api/hooks?session_id={}", encode(&sid))).await;
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "读库失败必须原样返回 500，不得降级成 200 读数: {v}"
        );
        assert!(
            v.get("warning").is_none() && v["error"].is_string(),
            "500 响应应是错误体，不是带 warning 的 hook 读数: {v}"
        );
    }

    /// 给了 cwd 时正常解析：回显该 cwd，`warning` 为 null。
    #[tokio::test]
    async fn 给了cwd时warning为null() {
        let (state, dir) = crate::test_support::state("hooks-route-cwd");
        let ws = std::env::temp_dir().join(format!("coder-hooks-route-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let ws_str = ws.to_string_lossy().into_owned();
        let (status, v) = get_hooks(state, &format!("/api/hooks?cwd={}", encode(&ws_str))).await;
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["cwd"], ws_str, "必须按给定 cwd 解析: {v}");
        assert!(
            v.as_object().is_some_and(|o| o.contains_key("warning")),
            "{v}"
        );
        assert!(
            v["warning"].is_null(),
            "正常解析时 warning 必须是 null: {v}"
        );
    }
}
