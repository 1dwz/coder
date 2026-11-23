//! 角色预设（`<数据目录>/Models/<名字>/`）的列表与切换。
//!
//! 两个端点：
//! - `GET  /api/models`          → `{ root, selected, presets[] }`（可选 `?session_id=`）
//! - `POST /api/models/select`   → `{ selected }`（`id` 为空 = 回退内置默认）
//!
//! # 角色是**会话级**的，且一旦开始就不许换
//!
//! 一个会话从头到尾只能是同一个角色：换角色要换会话。理由不是洁癖——system 是请求的
//! 第一个 token，而对话历史里那些轮次是在**另一个身份**下产生的。中途换掉，
//! 新角色会继承一段「不是我说的」的对话，且没有任何东西告诉它这件事发生过。
//!
//! 判据是**库里有没有 user 消息**，不是内存标志（重启、F5 之后必须一致）：
//! - 会话还没有任何 user 消息 → 未锁定，可以切；
//! - 已有 user 消息 → 锁定，`POST` 返回 **409**，文案指向「新建会话」。
//!
//! 全局那个 `model_preset` 键因此降格为「**新会话的默认值**」：首条消息落库时由
//! [`crate::session_presets::bind_on_first_message`] 快照进会话级绑定，之后各会话独立。
//!
//! # 为什么切换是一个 POST 而不是「写进 settings」
//!
//! `/api/settings` 是整份读写（`PUT /api/settings`）的形态：用它切预设就要求前端拿到
//! 全量设置、改一个键、再整份写回——多标签页并发时会互相覆盖（与
//! `session_models` 当年踩过的那个坑同源）。这里给它一个**单键写**的入口，
//! 并把「预设不存在」变成 400 而不是一次静默的无效写入。

use super::*;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;

#[derive(Debug, Default, Deserialize)]
pub(in crate::routes) struct ModelsQuery {
    /// 可选：按会话维度回答。给了就用该会话的**绑定值**（未绑定 = 该会话的当前值，
    /// 由前端显示「跟随默认」），不给则回落到全局（= 新会话的默认值）。
    #[serde(default)]
    pub(in crate::routes) session_id: Option<String>,
}

/// `GET /api/models`：预设根目录、当前选中项、全部可用预设。
///
/// `selected` 为 `null` = 内置默认。**下发的是 `selected`（校验过存在性的那个）**，
/// 不是设置里存的原始值：目录被删掉后两者不同，而界面必须显示「现在实际在用哪个」。
///
/// 带 `?session_id=` 时额外下发 `locked`：该会话**已经开始**（有 user 消息）就不再允许
/// 切换。`locked` 只在有会话时报，免得「设置页没有会话」这一档要凭空编一个值。
pub(in crate::routes) async fn list_models(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<ModelsQuery>,
) -> Response {
    let mut body = crate::models::list_as_json(&state.db);
    if let Some(sid) = q
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match crate::session_presets::is_locked(&state.db, sid) {
            Ok(locked) => {
                if let serde_json::Value::Object(map) = &mut body {
                    map.insert("locked".into(), serde_json::json!(locked));
                }
            }
            // 读失败**不编造** `locked`：编一个 `false` 会让界面把锁住的会话显示成
            // 「可以切」，用户点了才吃到 409——与 `session_models` 那条「读失败不得
            // 回落空表」同一理由。
            Err(e) => tracing::warn!(session = %sid, "读取会话角色锁定状态失败: {e:#}"),
        }
    }
    Json(body).into_response()
}

#[derive(Deserialize)]
pub(in crate::routes) struct SelectModelReq {
    /// 预设 id（= `Models/` 下的目录名）。空串 = 回到内置默认。
    #[serde(default)]
    pub(in crate::routes) id: String,
    /// 当前会话；给了就**只对它有约束**（锁定则 409）。不给 = 改全局默认（只影响新会话）。
    #[serde(default)]
    pub(in crate::routes) session_id: Option<String>,
}

/// `POST /api/models/select`：切换角色预设。
///
/// 三种拒绝，状态码分工明确：
/// - 预设不存在 → **400**（不静默降级到默认：界面会据此显示「已切到 X」而实际跑另一份）；
/// - 该会话已开始 → **409**（不是 400：请求本身合法，只是当前状态不允许）；
/// - 库故障 → **500**（不得塌成上述两者，否则「库挂了」会显示成「你操作错了」）。
pub(in crate::routes) async fn select_model(
    State(state): State<SharedState>,
    Json(req): Json<SelectModelReq>,
) -> Response {
    let sid = req
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(sid) = sid {
        match state.db.get_session(sid) {
            Ok(Some(_)) => {}
            Ok(None) => return session_not_found(),
            Err(e) => return server_err(e),
        }
        match crate::session_presets::is_locked(&state.db, sid) {
            Ok(false) => {}
            Ok(true) => {
                let bound = crate::session_presets::get(&state.db, sid)
                    .unwrap_or_else(|| "跟随默认".to_string());
                return error_response(
                    StatusCode::CONFLICT,
                    format!("本会话已开始（角色：{bound}），不能切换角色；换个角色请新建会话"),
                );
            }
            Err(e) => return server_err(e),
        }
    }
    match crate::models::select(&state.db, &req.id) {
        Ok(selected) => {
            // 未锁定的会话：全局值一改就立刻同步到它自己的绑定，这样「我切了」与
            // 「下一个任务真的换了」是同一件事。锁定检查刚通过，故此处不会覆盖已开始的会话。
            if let Some(sid) = sid {
                if let Err(e) = crate::session_presets::set(&state.db, sid, selected.as_deref()) {
                    return server_err(e);
                }
            }
            tracing::info!(selected = ?selected, session = ?sid, "已切换角色预设");
            Json(serde_json::json!({ "selected": selected })).into_response()
        }
        Err(e) => bad_request(e.to_string()),
    }
}

/// 一个预设的正文（`GET /api/models/:id/body`）：给设置页做「看看它写了什么」。
///
/// 为什么不复用 `/api/file`：那个端点按**会话 cwd** 解析相对路径，而预设住在数据目录下，
/// 两者不是同一个根——混用会让 `Models/...` 这种路径落到工作区里去找。
pub(in crate::routes) async fn model_body(
    State(_state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let path = crate::models::preset_dir(&id).join(crate::models::SYSTEM_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let text = crate::encoding::decode_file_bytes(&bytes).text;
            // 返回**模型真正会收到的那份**（元标记已被 `strip_meta` 摘掉），
            // 不是磁盘原文：设置页是「看它到底会给模型下发什么」，顺手看到
            // `<!-- tier: lean -->` 只会让人误以为那行也会被下发。
            // （想看原文的人本来就有文件路径：响应里的 `path`。）
            let shown = crate::models::strip_meta(&text).body;
            Json(serde_json::json!({
                "id": id,
                "path": path.to_string_lossy(),
                "body": shown,
            }))
            .into_response()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            not_found(format!("预设 {id} 没有 {} ", crate::models::SYSTEM_FILE))
        }
        Err(e) => server_err(e.into()),
    }
}
