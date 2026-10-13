//! spec-kit 快照端点：查当前生效层与逐文件来源（只读）+ 从上游刷新模板。
//!
//! 与 [`super::mcp_plugins`] / [`super::modes_admin`] 同属**配置管理面**：改的是宿主随附资料的
//! 本机层（`<数据目录>/spec-kit/`），与对话/任务主链路无关。
//!
//! | 端点 | 方法 | 作用 |
//! |---|---|---|
//! | `/api/spec-kit` | GET | 本机层目录、内置 pin、逐文件来源（`embedded` / `local` / `upstream` / `modified`）与字节数 |
//! | `/api/spec-kit/update` | POST | 从上游拉取五份模板写入本机层；**逐项独立成败**，失败项保留旧内容 |
//!
//! 「读了哪一份」是本组端点的核心读数：本机层优先、缺则内嵌（`crate::spec_kit` 的层叠语义），
//! 因此同一份文件在不同机器上可能来自不同层——不给出这个读数就没法排查「为什么这里读到的是旧模板」。

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;

use crate::spec_kit;
use crate::state::SharedState;

/// 当前快照状态（本机层 + 内嵌 pin + 逐文件来源）。
fn status_payload() -> serde_json::Value {
    let files = spec_kit::status();
    let count = |origin: spec_kit::Origin| files.iter().filter(|f| f.origin == origin).count();
    let builtin = spec_kit::builtin_pin().map(|p| {
        serde_json::json!({
            "repo": p.repo,
            "ref": p.reference,
            "commit": p.commit,
            "version": p.upstream_version,
            "license": p.license,
            "files": spec_kit::embedded_rels().len(),
        })
    });
    serde_json::json!({
        "dir": spec_kit::layer_dir().to_string_lossy().replace('\\', "/"),
        "builtin": builtin,
        "auto": spec_kit::auto_status(),
        "local": {
            "upstream": spec_kit::upstream_pin(),
            "origins": {
                "local": count(spec_kit::Origin::Local),
                "upstream": count(spec_kit::Origin::Upstream),
                "modified": count(spec_kit::Origin::Modified),
                "embedded": count(spec_kit::Origin::Embedded),
            },
        },
        "files": files,
        "upstream_templates": spec_kit::UPSTREAM_TEMPLATES,
    })
}

/// `GET /api/spec-kit`：不影响任何状态，纯读数。
pub(super) async fn get_spec_kit(State(_state): State<SharedState>) -> Response {
    Json(status_payload()).into_response()
}

/// `POST /api/spec-kit/update`：把上游五份模板拉到本机层。
///
/// 状态码的取舍：**全部失败 = 502**（一个字节都没更新，调用方必须知道），**部分失败 = 200**
/// 并在 `report.failed` 里逐项列出（成功的那几份已经生效，用错误码盖掉这个事实会误导）。
/// 两种情形都在响应体里带上最新状态，调用方不必再发一次 GET。
pub(super) async fn update_spec_kit(State(state): State<SharedState>) -> Response {
    let report = spec_kit::update_from_upstream(&state.http, spec_kit::RAW_BASE).await;
    let ok = !report.written.is_empty();
    let body = Json(serde_json::json!({
        "ok": ok,
        "report": report,
        "spec_kit": status_payload(),
    }));
    if ok {
        body.into_response()
    } else {
        (StatusCode::BAD_GATEWAY, body).into_response()
    }
}
