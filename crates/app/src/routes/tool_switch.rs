//! 工具开关端点：**单个项目**的可选收窄。
//!
//! # 一个端点，一个职责
//!
//! - `GET/PUT /api/tools/policy`：该项目的开关视图与写入。读写都落在
//!   `<工作区根>/.coder/tools.json`，`cwd` 必带——策略只有项目级一层，
//!   不带 cwd 就没有「该改哪份文件」的答案。早期实现按进程 cwd 解析，
//!   结果「项目级配置」实际是全机一份（2026-09 已修过一次，不得回退）。
//!
//! 曾经还有一个 `GET /api/tools/workspaces`「全局聚合视图 + 工作区选择器」：它把已知工作区
//! 汇成一张表，让用户在设置页挑选要编辑哪个项目。**2026-10-04 已删除**，因为选择器让
//! 「改哪个项目」变成一个可以忘记的状态——用户以为在改当前项目，实际写进了别人的
//! `.coder/tools.json`；而开关回答的问题本来就是「我**现在这个**项目能不能跑命令」。
//! 现在目标工作区由前端按当前会话的 cwd 给出，全局层不再参与任何决策。
//!
//! 全局（数据目录）下**没有** tools.json：若允许一份全局配置去覆盖/合并项目配置，
//! 「改了 A 项目、B 项目跟着变」这类串联将无法排查（判据见 `crate::tool_policy` 模块文档）。

use std::collections::HashMap;

use axum::extract::{Query as AxumQuery, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::state::SharedState;
use crate::tool_policy;

use super::bad_request;

/// 校验并归一 `cwd`：空 / 目录不存在 → 返回错误文案（由调用方转成 400）。
///
/// 只返回文案不返回 `Response`：构造响应是 handler 的事，且 `Result<_, Response>` 的
/// Err 分支太大（clippy `result_large_err`），校验函数会被每个 handler 复制一份响应体。
///
/// 返回去空白后的原始路径：路径大小写/分隔符的归一只在比较时使用
/// （`paths::normalize_workspace_path`），落库与展示保持用户给的那一份。
fn require_cwd(raw: Option<String>) -> Result<String, String> {
    let cwd = raw.unwrap_or_default().trim().to_string();
    if cwd.is_empty() {
        return Err("cwd 不能为空：工具开关是项目级的，必须指明要读/写哪个工作区".to_string());
    }
    // 判定与「该会话已按只读处理」同源（`workspaces::dir_exists`）：这里必须拒绝而不是
    // 回落最小默认，因为开关要**写入**该目录下的 `.coder/tools.json`，
    // 而对不存在的目录写只会在磁盘上凭空造出一个 `.coder/` 骨架。
    if !crate::workspaces::dir_exists(&cwd) {
        return Err(format!(
            "工作区目录不存在: {cwd}。该会话已按只读处理（不能写文件、执行命令），\
             工具开关也无法读写——它要写入的是该目录下的 .coder/tools.json"
        ));
    }
    Ok(cwd)
}

/// 工具名 → 可读说明与参数摘要，供设置页渲染（描述来自工具定义本身，不另写一份）。
fn descriptions(state: &SharedState) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = state
        .tools
        .all_defs()
        .into_iter()
        .map(|d| (d.name, d.description))
        .collect();
    for d in [
        crate::skills::tool_def_def(),
        crate::subagent::tool_def_def(),
        crate::agent::mcp_reconnect_tool_def_def(),
    ] {
        map.insert(d.name, d.description);
    }
    map
}

#[derive(Deserialize)]
pub(super) struct PolicyQuery {
    pub(super) cwd: Option<String>,
}

/// `GET /api/tools/policy?cwd=<工作区根>` —— 该项目的开关视图（内置 + MCP）。
pub(super) async fn get_tool_policy(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<PolicyQuery>,
) -> Response {
    let cwd = match require_cwd(q.cwd) {
        Ok(cwd) => cwd,
        Err(msg) => return bad_request(msg),
    };
    let policy = tool_policy::resolve(&cwd);
    let desc = descriptions(&state);
    let enabled: Vec<String> = policy.enabled();
    let catalog: Vec<serde_json::Value> = tool_policy::gated_names()
        .into_iter()
        .map(|name| {
            serde_json::json!({
                "name": name,
                "group": tool_policy::group_of(&name),
                "description": desc.get(&name).cloned().unwrap_or_default(),
                "enabled": enabled.contains(&name),
            })
        })
        .collect();
    // MCP 工具清单只能列出**当前已连接** server 的工具。已保存但此刻不可用的名字必须
    // 原样带出来（`mcp_unavailable`），否则用户在这种状态下按「保存」就会把它们抹掉——
    // 而「某个 server 只是暂时没连上」是常态（lazy 生命周期、进程未启动、临时禁用）。
    let mcp_enabled = policy.mcp().enabled();
    let mcp_available: Vec<serde_json::Value> = state
        .mcp
        .tool_defs()
        .await
        .into_iter()
        .map(|t| {
            serde_json::json!({
                "name": t.name,
                "server": crate::mcp::server_of_full_name(&t.name).unwrap_or_default(),
                "description": t.description,
                "enabled": mcp_enabled.contains(&t.name),
            })
        })
        .collect();
    let available_names: Vec<&str> = mcp_available
        .iter()
        .filter_map(|v| v["name"].as_str())
        .collect();
    let mcp_unavailable: Vec<&String> = mcp_enabled
        .iter()
        .filter(|n| !available_names.contains(&n.as_str()))
        .collect();
    Json(serde_json::json!({
        "cwd": cwd,
        "config_path": tool_policy::config_path(&cwd).to_string_lossy(),
        // 生效来源：project = 该项目已有配置文件；default = 尚无文件（= 不裁剪）
        "source": if policy.config_path().is_some() { "project" } else { "default" },
        "has_config": policy.config_path().is_some(),
        "enabled": enabled,
        "protocol_always_on": tool_policy::protocol_names(),
        // 本清单是否收窄了工具（未收窄时提示词里一个字都不加，且模型能看到全部内置工具）
        "restricted": policy.is_restrictive(),
        "catalog": catalog,
        // ---- MCP 轴 ----
        // 静态白名单开关：true = 只有 `mcp_enabled` 里的工具可用；false = 已连接的全都可用。
        "mcp_static": policy.mcp().is_static(),
        "mcp_default_static": tool_policy::DEFAULT_MCP_STATIC,
        "mcp_enabled": mcp_enabled,
        // 当前**已连接** server 暴露的 MCP 工具（含描述与所属 server）
        "mcp_available": mcp_available,
        // 已保存但当前不可用（server 未连接 / 已被移除）的名字：保存时**必须原样带回**
        "mcp_unavailable": mcp_unavailable,
        // 读配置时发现的问题（空数组 = 一切正常）。
        //
        // **必须下发**：开关的失效方式大多是静默的——一个字段写错就可能让整份清单
        // 或其中一条轴回落默认，而用户只会看到「我改了却没生效」。
        // 把问题带到界面上，他才知道是写法不对而不是功能坏了。
        "problems": policy.problems(),
        "external_note": "插件工具（ex__ 前缀）不受本清单约束：它们的开关在数据目录 \
                          plugins.json。MCP 工具连不连接由 mcp.json 决定，但能不能用还受上面那一轴约束 \
                          （默认不收窄；勾上静态白名单后只放行清单里的）。",
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(super) struct PolicyPut {
    cwd: String,
    /// 内置清单：本项目启用的内置工具全集。空数组 = 只留协议工具（聊天/规划，无实操能力）。
    tools: Vec<String>,
    /// MCP 静态白名单开关。缺省 = 默认（不裁剪，即已连接的 MCP 工具全部可用），
    /// 与 [`tool_policy::DEFAULT_MCP_STATIC`] 同一口径。
    #[serde(default = "default_mcp_static_flag")]
    mcp_static: bool,
    /// 静态模式下放行的 MCP 工具全名。
    #[serde(default)]
    mcp_tools: Vec<String>,
}

fn default_mcp_static_flag() -> bool {
    tool_policy::DEFAULT_MCP_STATIC
}

/// `PUT /api/tools/policy` —— 写该项目的 `.coder/tools.json`（整份覆盖，不做增量合并）。
///
/// 校验失败（未知内置工具名 / 插件工具名 / 非 `mcp__` 前缀的 MCP 名）直接 400，不落半截文件：
/// 清单语义下写了没用的名字等于把它从集合里去掉，静默接受会让用户以为「我已经开启了它」。
pub(super) async fn put_tool_policy(
    State(_state): State<SharedState>,
    Json(req): Json<PolicyPut>,
) -> Response {
    let cwd = match require_cwd(Some(req.cwd)) {
        Ok(cwd) => cwd,
        Err(msg) => return bad_request(msg),
    };
    let mcp = tool_policy::McpSelection::new(req.mcp_static, req.mcp_tools);
    match tool_policy::save(&cwd, &req.tools, &mcp) {
        Ok(path) => {
            let policy = tool_policy::resolve(&cwd);
            tracing::info!(
                cwd = %cwd,
                path = %path.display(),
                enabled = ?policy.enabled(),
                mcp_static = policy.mcp().is_static(),
                mcp_enabled = ?policy.mcp().enabled(),
                "项目工具开关已更新（正在运行的任务从下一轮工具调用起立即生效）"
            );
            Json(serde_json::json!({
                "ok": true,
                "cwd": cwd,
                "config_path": path.to_string_lossy(),
                "enabled": policy.enabled(),
                "mcp_static": policy.mcp().is_static(),
                "mcp_enabled": policy.mcp().enabled(),
            }))
            .into_response()
        }
        Err(e) => bad_request(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;

    /// 读的是**该 cwd** 的配置，不是进程所在项目的配置（旧实现就在这里翻过车）。
    ///
    /// 缺文件时的读数 = 不裁剪（全部受管辖工具都算“已启用”），不是“一个都没有”。
    #[tokio::test]
    async fn 读取按传入cwd解析且缺文件为不裁剪() {
        let (state, dir) = crate::test_support::state("policy-get");
        let project = dir.join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let cwd = project.to_str().unwrap().to_string();

        let res = get_tool_policy(
            State(state.clone()),
            AxumQuery(PolicyQuery {
                cwd: Some(cwd.clone()),
            }),
        )
        .await;
        let body = crate::test_support::json_body(res).await;
        assert_eq!(body["source"], "default");
        assert_eq!(body["has_config"], false);
        assert_eq!(body["cwd"], cwd);
        assert_eq!(
            body["enabled"].as_array().unwrap().len(),
            tool_policy::gated_names().len(),
            "缺文件 = 不裁剪，面板应显示全部受管辖工具都已启用: {body}"
        );
        assert_eq!(body["restricted"], false, "缺文件不是收窄态");
        // 面板必须能告诉用户「当前不限制」而不是「启用数 0」
        assert!(
            body["catalog"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["enabled"] == serde_json::json!(true)),
            "每一项都应标为已启用: {body}"
        );
        // 目录名 .coder + 文件名 tools.json 要在响应里可见，用户才知道去手改哪儿
        assert!(body["config_path"].as_str().unwrap().contains(&format!(
            ".coder{os_sep}tools.json",
            os_sep = std::path::MAIN_SEPARATOR
        )));

        // 写一份进去 → 同一 cwd 立刻读到项目来源
        let res = put_tool_policy(
            State(state.clone()),
            Json(PolicyPut {
                cwd: cwd.clone(),
                tools: vec!["read_file".into(), "run_command".into()],
                // 这些用例只关心内置轴：MCP 轴显式写成「收窄到空清单」
                //（不写死默认值），避免默认值变化时用例含义漂移到 MCP 上。
                mcp_static: true,
                mcp_tools: Vec::new(),
            }),
        )
        .await;
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        let res = get_tool_policy(State(state), AxumQuery(PolicyQuery { cwd: Some(cwd) })).await;
        let body = crate::test_support::json_body(res).await;
        assert_eq!(body["source"], "project");
        assert_eq!(
            body["enabled"],
            serde_json::json!(["read_file", "run_command"])
        );
        assert_eq!(body["has_config"], true);
        assert_eq!(body["restricted"], true, "写了清单就是收窄态");
        // 目录不存在的路径不得被凭空造出配置
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 不带 cwd 必须 400：默认回落进程 cwd 会把「项目级配置」悄悄变成全局级。
    #[tokio::test]
    async fn 缺cwd或目录不存在时报400() {
        let (state, dir) = crate::test_support::state("policy-badreq");
        let res = get_tool_policy(State(state.clone()), AxumQuery(PolicyQuery { cwd: None })).await;
        assert_eq!(res.status(), axum::http::StatusCode::BAD_REQUEST);
        let res = get_tool_policy(
            State(state),
            AxumQuery(PolicyQuery {
                cwd: Some(dir.join("不存在的目录").to_string_lossy().into_owned()),
            }),
        )
        .await;
        assert_eq!(res.status(), axum::http::StatusCode::BAD_REQUEST);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn 写入拒绝未知工具名且不落文件() {
        let (state, dir) = crate::test_support::state("policy-reject");
        let project = dir.join("proj2");
        std::fs::create_dir_all(&project).unwrap();
        let cwd = project.to_str().unwrap().to_string();
        let res = put_tool_policy(
            State(state),
            Json(PolicyPut {
                cwd: cwd.clone(),
                tools: vec!["no_such_tool".into()],
                // 这些用例只关心内置轴：MCP 轴显式写成「收窄到空清单」
                //（不写死默认值），避免默认值变化时用例含义漂移到 MCP 上。
                mcp_static: true,
                mcp_tools: Vec::new(),
            }),
        )
        .await;
        assert_eq!(res.status(), axum::http::StatusCode::BAD_REQUEST);
        assert!(!tool_policy::config_path(&cwd).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 工作区目录被删除后，工具开关**既读不了也写不了**，且必须给出可操作的说明。
    ///
    /// 为什么必须拒绝而不是回落最小默认：开关要写入该目录下的 `.coder/tools.json`，
    /// 对不存在的目录写只会在磁盘上凭空造出一个 `.coder/` 骨架（而该会话已被判为只读，
    /// 用户什么都没同意就被建了目录）。文案要点出「该会话已按只读处理」——
    /// 只说「目录不存在」会让人以为再选一个项目就好了。
    #[tokio::test]
    async fn 工作区目录被删除后开关不可读写() {
        let (state, dir) = crate::test_support::state("policy-gone");
        let project = dir.join("gone");
        std::fs::create_dir_all(&project).unwrap();
        let cwd = project.to_str().unwrap().to_string();
        // 先确认目录在时是好的
        let res = get_tool_policy(
            State(state.clone()),
            AxumQuery(PolicyQuery {
                cwd: Some(cwd.clone()),
            }),
        )
        .await;
        assert_eq!(res.status(), axum::http::StatusCode::OK);

        std::fs::remove_dir_all(&project).unwrap();
        let res = get_tool_policy(
            State(state.clone()),
            AxumQuery(PolicyQuery {
                cwd: Some(cwd.clone()),
            }),
        )
        .await;
        assert_eq!(res.status(), axum::http::StatusCode::BAD_REQUEST);
        let body = crate::test_support::json_body(res).await;
        let msg = body["error"].as_str().unwrap();
        assert!(msg.contains("工作区目录不存在"), "文案: {msg}");
        assert!(msg.contains("只读"), "要说清该会话已按只读处理: {msg}");

        let res = put_tool_policy(
            State(state),
            Json(PolicyPut {
                cwd: cwd.clone(),
                tools: vec!["read_file".into()],
                // 这些用例只关心内置轴：MCP 轴显式写成「收窄到空清单」
                //（不写死默认值），避免默认值变化时用例含义漂移到 MCP 上。
                mcp_static: true,
                mcp_tools: Vec::new(),
            }),
        )
        .await;
        assert_eq!(res.status(), axum::http::StatusCode::BAD_REQUEST);
        assert!(
            !std::path::Path::new(&cwd).exists(),
            "拒绝写入时不得把删掉的目录（或其 .coder/）重建出来"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 写错的配置必须**可见**：视图要带出问题列表，否则用户只会看到「改了没生效」。
    ///
    /// 复现来源：某工作区把 MCP 段写成数组 `"mcp": []`，旧实现整份反序列化失败、
    /// 连写对的 `tools` 也一起不生效，而视图上毫无提示。
    #[tokio::test]
    async fn 视图带出配置问题() {
        let (state, dir) = crate::test_support::state("policy-problems");
        let project = dir.join("proj3");
        std::fs::create_dir_all(project.join(".coder")).unwrap();
        let cwd = project.to_str().unwrap().to_string();

        // 正常配置：不得有假警告
        tool_policy::save(
            &cwd,
            &["read_file".into()],
            &tool_policy::McpSelection::new(true, Vec::new()),
        )
        .unwrap();
        let body = crate::test_support::json_body(
            get_tool_policy(
                State(state.clone()),
                AxumQuery(PolicyQuery {
                    cwd: Some(cwd.clone()),
                }),
            )
            .await,
        )
        .await;
        assert_eq!(
            body["problems"],
            serde_json::json!([]),
            "自写的配置不该有问题"
        );

        // 写坏 mcp 段（数组）+ 一个未知顶层键
        std::fs::write(
            tool_policy::config_path(&cwd),
            r#"{"tools":["read_file","run_command"],"builtin":["read_file"],"mcp":[]}"#,
        )
        .unwrap();
        let body = crate::test_support::json_body(
            get_tool_policy(
                State(state),
                AxumQuery(PolicyQuery {
                    cwd: Some(cwd.clone()),
                }),
            )
            .await,
        )
        .await;
        // tools 轴照常生效
        assert_eq!(
            body["enabled"],
            serde_json::json!(["read_file", "run_command"]),
            "一处写错不得让整份清单失效: {body}"
        );
        // 问题列表要同时点出 mcp 段与未知键，且要有一句人话
        let problems = body["problems"].as_array().unwrap();
        let fields: Vec<&str> = problems
            .iter()
            .map(|p| p["field"].as_str().unwrap())
            .collect();
        assert!(fields.contains(&"mcp"), "要点出 mcp 段: {problems:?}");
        assert!(fields.contains(&"builtin"), "要点出未知键: {problems:?}");
        for p in problems {
            let detail = p["detail"].as_str().unwrap();
            assert!(!detail.is_empty(), "每条问题都要能给用户看的说明: {p}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 设置页要能显示每个工具的中文名与说明，且清单覆盖全部受管辖工具（漏一个就会在
    /// 面板上「看不见但已被默认关掉」——那是最难报告的 bug）。
    #[tokio::test]
    async fn 视图带全部受管辖工具的目录() {
        let (state, dir) = crate::test_support::state("policy-catalog");
        let res = get_tool_policy(
            State(state),
            AxumQuery(PolicyQuery {
                cwd: Some(dir.to_string_lossy().into_owned()),
            }),
        )
        .await;
        let body = crate::test_support::json_body(res).await;
        let names: Vec<&str> = body["catalog"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        for name in tool_policy::gated_names() {
            assert!(names.contains(&name.as_str()), "目录缺少 {name}");
        }
        assert_eq!(names.len(), tool_policy::gated_names().len());
        assert_eq!(body["protocol_always_on"].as_array().unwrap().len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }
}
