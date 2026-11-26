//! 团队端点：`<数据目录>/Models/<团队>/team.json` 的列表 / 切换 / 编辑 / 删除，以及会话维度的名册与任务。
//!
//! 四个端点：
//! - `GET    /api/teams`                    → `{ root, selected, teams[] }`（可选 `?session_id=`，带 `locked`）
//! - `POST   /api/teams/select`             → `{ selected }`（`id` 为空 = 回到单 agent）
//! - `PUT    /api/teams/:id`                → 保存团队定义（校验不过 400）
//! - `DELETE /api/teams/:id`                → 删除团队定义（不动角色目录）
//! - `GET    /api/sessions/:id/team`        → 该会话的名册、各成员忙碌状态与任务列表
//!
//! # 为什么不是「写进 settings」
//!
//! 与 `routes/models.rs` 同一理由：`PUT /api/settings` 是整份读写形态，用它切团队会要求前端
//! 拿全量设置改一个键再整份写回——多标签页并发时互相覆盖。给它一个**单键写**入口。
//!
//! # 团队是会话级的、一旦开始就锁
//!
//! 与角色预设同一判据（库里有 user 消息即锁）、同一理由（system 是请求的第一个 token，
//! 历史里那些轮次是在**另一个编排**下产生的）。锁定的会话 `select` 返 **409**。

use super::*;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::team::def;

#[derive(Debug, Default, Deserialize)]
pub(in crate::routes) struct TeamsQuery {
    #[serde(default)]
    pub(in crate::routes) session_id: Option<String>,
}

/// `GET /api/teams`。
///
/// `selected` 为 `null` = 单 agent。下发的是**校验过存在性的那个**（与 `models::selected` 同理）。
pub(in crate::routes) async fn list_teams(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<TeamsQuery>,
) -> Response {
    let selected = match q
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(sid) => {
            let locked = match crate::session_presets::is_locked(&state.db, sid) {
                Ok(l) => l,
                Err(e) => return server_err(e),
            };
            let mut body = teams_json(
                &state.db,
                crate::team::runtime::effective_team(&state.db, sid),
            );
            if let serde_json::Value::Object(map) = &mut body {
                map.insert("locked".into(), serde_json::json!(locked));
            }
            return Json(body).into_response();
        }
        None => crate::team::runtime::stored_default(&state.db),
    };
    Json(teams_json(&state.db, selected)).into_response()
}

fn teams_json(_db: &crate::db::Db, selected: Option<String>) -> serde_json::Value {
    let teams: Vec<serde_json::Value> = def::list()
        .into_iter()
        .map(|(id, t)| def::to_json(&id, &t))
        .collect();
    // 存着但已不可用的 selected 不下发：界面必须显示「现在实际在用哪个」。
    let selected = selected.filter(|s| teams.iter().any(|t| t["id"] == serde_json::json!(s)));
    serde_json::json!({
        "root": crate::models::root().to_string_lossy(),
        "selected": selected,
        "teams": teams,
    })
}

#[derive(Deserialize)]
pub(in crate::routes) struct SelectTeamReq {
    /// 团队 id；空串 = 回到单 agent。
    #[serde(default)]
    pub(in crate::routes) id: String,
    /// 当前会话；给了就只对它有约束（锁定则 409）。不给 = 改全局默认（只影响新会话）。
    #[serde(default)]
    pub(in crate::routes) session_id: Option<String>,
}

/// `POST /api/teams/select`：不存在 400、已开始 409、库故障 500。
pub(in crate::routes) async fn select_team(
    State(state): State<SharedState>,
    Json(req): Json<SelectTeamReq>,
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
                let bound = crate::team::runtime::effective_team(&state.db, sid)
                    .unwrap_or_else(|| "单 agent".into());
                return error_response(
                    StatusCode::CONFLICT,
                    format!("本会话已开始（团队：{bound}），不能切换团队；换团队请新建会话"),
                );
            }
            Err(e) => return server_err(e),
        }
    }
    match crate::team::runtime::select_team(&state, sid, &req.id) {
        Ok(selected) => {
            tracing::info!(selected = ?selected, session = ?sid, "已切换团队");
            Json(serde_json::json!({ "selected": selected })).into_response()
        }
        Err(e) => bad_request(format!("{e:#}")),
    }
}

#[derive(Deserialize)]
pub(in crate::routes) struct SaveTeamReq {
    #[serde(default)]
    pub(in crate::routes) lead: String,
    #[serde(default)]
    pub(in crate::routes) description: String,
    #[serde(default)]
    pub(in crate::routes) members: Vec<def::Member>,
}

/// `PUT /api/teams/:id`：保存团队定义。语义校验不过 → 400（文案说清是哪一条）。
pub(in crate::routes) async fn save_team(
    State(_state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<SaveTeamReq>,
) -> Response {
    let team = def::Team {
        lead: req.lead.trim().to_string(),
        description: req.description,
        members: req.members,
    };
    // 新建时成员引用的角色必须真实存在（否则队长会把任务派给一个不存在的人）。
    // 编辑时只校验结构：用户可能正要新建角色再回来编辑团队。
    let exists = def::team_dir(&id).join(def::TEAM_FILE).is_file();
    if !exists {
        for m in &team.members {
            if !crate::models::preset_dir(&m.id)
                .join(crate::models::SYSTEM_FILE)
                .is_file()
            {
                return bad_request(format!("成员 `{}` 的角色目录不存在（缺 system.md）", m.id));
            }
        }
    }
    match def::save(&id, &team) {
        Ok(()) => Json(def::to_json(&id, &team)).into_response(),
        Err(e) => bad_request(format!("{e:#}")),
    }
}

/// `DELETE /api/teams/:id`：只删 `team.json`，角色目录是别人的资产不动。
/// 绑定了它的会话**不**改写：下次装配时 `effective_team` 会如实告警并退化为单 agent。
pub(in crate::routes) async fn delete_team(
    State(_state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match def::remove(&id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found(format!("团队 {id} 不存在")),
        Err(e) => server_err(e),
    }
}

/// `GET /api/sessions/:id/team`：该会话的名册（含忙碌状态）与任务列表。
///
/// 非团队会话返回 `{ team: null }`（不是 404：这是合法状态）。
pub(in crate::routes) async fn session_team(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let session = match state.db.get_session(&id) {
        Ok(Some(s)) => s,
        Ok(None) => return session_not_found(),
        Err(e) => return server_err(e),
    };
    // 队长会话：自己；成员子会话：回指父会话（成员看名册时看到的是同一支团队）。
    let leader_id = session
        .parent_session_id
        .clone()
        .unwrap_or_else(|| id.clone());
    let Some(team_id) = session.team_id.clone() else {
        return Json(serde_json::json!({ "team": null, "tasks": [], "members": [] }))
            .into_response();
    };
    let Some(team) = def::load(&team_id) else {
        return Json(serde_json::json!({
            "team": null,
            "missing": team_id,
            "tasks": [],
            "members": [],
            "error": format!("团队 `{team_id}` 已不存在（缺或坏了 {}）", def::TEAM_FILE),
        }))
        .into_response();
    };
    let tasks = match state.db.list_team_tasks(&leader_id) {
        Ok(t) => t,
        Err(e) => return server_err(e),
    };
    let members: Vec<serde_json::Value> = state
        .db
        .list_member_sessions(&leader_id)
        .unwrap_or_default()
        .into_iter()
        .map(|s| {
            let task = state.db.active_team_task_for_member(&s.id).ok().flatten();
            serde_json::json!({
                "id": s.title,
                "session_id": s.id,
                "status": task.as_ref().map(|t| t.status.as_str()).unwrap_or("idle"),
                "task_id": task.as_ref().map(|t| t.id.clone()),
            })
        })
        .collect();
    Json(serde_json::json!({
        "team": def::to_json(&team_id, &team),
        "is_lead": session.parent_session_id.is_none(),
        "members": members,
        "tasks": tasks.iter().map(|t| serde_json::json!({
            "id": t.id, "member": t.member_id, "status": t.status, "task": t.task,
            "result": t.result, "error": t.error, "created_at": t.created_at, "updated_at": t.updated_at,
        })).collect::<Vec<_>>(),
    }))
    .into_response()
}
