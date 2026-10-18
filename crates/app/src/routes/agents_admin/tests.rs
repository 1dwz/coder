//! 子代理类型定义读写端点的回归护栏。
//!
//! 这些用例互相之间的分工：`渲染的文件能被解析回同样的定义` 钉住「写出去的能被读回来」，
//! `三入口都拦住穿越名` 钉住路径安全，`内置类型不可通过接口改写` 钉住保留名，
//! `工具建议的通配项与模式同口径` 钉住两侧语法一致（分叉的后果是同一个字符串
//! 在模式里能存、在子代理里 400）。

use super::*;

/// 仅测试用：生产路径由 `resolve_write_target` 内部调用它（本文件直接测那两个校验函数的拒绝分支）。
use crate::routes::respond::require_cwd;

fn tmp_ws(tag: &str) -> PathBuf {
    crate::test_support::fresh_temp_dir(&format!("agents-admin-{tag}"))
}

fn proj_query(cwd: &str) -> AgentQuery {
    AgentQuery {
        cwd: cwd.to_string(),
        session_id: String::new(),
        scope: None,
    }
}

/// 删除 / 详情共用同一 `AgentQuery`；带 `scope` 的版本。
fn scoped_query(cwd: &str, scope: Option<&str>) -> AgentQuery {
    AgentQuery {
        cwd: cwd.to_string(),
        session_id: String::new(),
        scope: scope.map(str::to_string),
    }
}

fn put_of(cwd: &str) -> AgentPut {
    AgentPut {
        cwd: Some(cwd.to_string()),
        scope: None,
        description: None,
        when_to_use: None,
        tools: None,
        instructions: None,
    }
}

/// 测试用 State：`cwd_of` 在显式给了 `cwd` 时不会碰 DB，但仍然需要完整 State（签名由 axum 决定）。
/// 用 `test_support::state` 而不是手搓 `AppState`——新加字段时手搓的版本会编译失败，
/// 而那是每个用例都要改一遍的噪声。
fn st(tag: &str) -> (crate::state::SharedState, PathBuf) {
    crate::test_support::state(&format!("agents-admin-st-{tag}"))
}

/// 该类型此刻的来源标记（与生产 `agent_json` 同源：按解析出的 `origin`）。
fn source_of(cwd: &str, name: &str) -> &'static str {
    match crate::agents::collect(cwd).iter().find(|a| a.name == name) {
        Some(a) => source_and_file(cwd, a).0,
        None => "builtin",
    }
}

/// **写入必须等价于可加载**：凡 `valid_name` 放行的名字，`PUT` 写出去之后必须能被
/// `agents::collect` 读回来。
///
/// 这条守的是一类不报错的静默失败：名字经校验通过 → 文件真的写进 `.coder/agents/` →
/// **清单里没有它**。用户看到的现象是「保存成功但类型不见了」，而磁盘上确实有那个文件。
/// 根因是两侧判据不同源：`scan_dir` 有自己的过滤条件（跳过点开头、只收 `.md` 结尾），
/// 而 `valid_name` 只校验字符集。任何一侧放宽/收紧而不看另一侧，本用例即红。
///
/// 反向对照：把 `agents::valid_name` 里的 `!name.starts_with('.')` 去掉，`.hidden` 一例即红
/// （`valid_name` 放行 → PUT 落盘 → `collect` 读不到）。
#[tokio::test]
async fn 写入的名字必须能被读回() {
    let (_state, data) = st("name-writable-loadable");
    let dir = tmp_ws("name-writable-loadable");
    let cwd = dir.to_str().unwrap();

    // 代表性名字：正常名 / 含点 / 含横线下划线 / 点开头的边界
    for name in [
        "reader",
        "code.reviewer",
        "db_migrator-2",
        ".hidden",
        "..",
        ".",
    ] {
        let legal = crate::agents::valid_name(name);
        let resp = put_agent(
            AxumPath(name.to_string()),
            Json(AgentPut {
                instructions: Some("正文".to_string()),
                description: Some("职责".to_string()),
                ..put_of(cwd)
            }),
        )
        .await;
        if !legal {
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "{name:?}: 非法名必须在写盘前被拒"
            );
            continue;
        }
        assert_eq!(resp.status(), StatusCode::OK, "{name:?} 应保存成功");
        assert!(
            crate::agents::collect(cwd).iter().any(|a| a.name == name),
            "{name:?}: 保存成功却读不回来 —— 这就是「保存成功但类型不见了」那类静默失败"
        );
    }
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 调一次子代理生效预览（直调 handler）。
async fn effective(
    state: &crate::state::SharedState,
    cwd: &str,
    name: &str,
) -> axum::response::Response {
    agent_effective(
        axum::extract::State(state.clone()),
        AxumPath(name.to_string()),
        AxumQuery(RulesQuery {
            cwd: cwd.to_string(),
            session_id: String::new(),
        }),
    )
    .await
}

/// 响应里 `allowed` 的工具名（排序）。
fn allowed_names(v: &serde_json::Value) -> Vec<String> {
    let mut out: Vec<String> = v["allowed"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// **本端点存在的全部理由**：`allowed` 必须与**真实派发链**给出的工具集逐字相同。
///
/// 真实派发链的三个入参都与主任务不同，必须逐个对上（这正是它不能复用模式预览端点的原因）：
/// ① `allow_subagents = false`（限深 1，子代理不再派生子代理）；
/// ② 子 run 的 `mode` 列恒为 `NULL` ⇒ `default`（**父模式不传染**）；
/// ③ `goal_active = false`（子代理跑在自己的新会话里，那里没有长期目标）。
/// 工具限制取 `subagent::child_tools`（与 `subagent::run_single` 同一入口）。
///
/// 反向对照：把 handler 里的 `false`（allow_subagents）改成 `true`，
/// 本条立刻红——`spawn_subagent` 会出现在放行集里，而子代理实际拿不到它。
#[tokio::test]
async fn 子代理预览的放行集与真实派发链同源() {
    let (state, data) = st("effective-same-source");
    // 钉住进程级数据目录：真实派发链会读 `paths::data_dir()` 决定技能清单（→ `use_skill`），
    // 而环境变量是进程共享的（详见 `test_support::pin_data_dir`）。
    let _pin = crate::test_support::pin_data_dir("agents-effective-same-source");
    let dir = tmp_ws("effective-same-source");
    let cwd = dir.to_str().unwrap();
    std::fs::create_dir_all(Path::new(cwd).join(AGENTS_DIR)).unwrap();
    // 一个自定类型：只给读类工具
    std::fs::write(
        agent_file_in(&Target::Project(cwd.to_string()), "reader"),
        "---\ndescription: 只读\nwhen_to_use: 查资料\ntools: read_file, list_dir\n---\n\n只读地看。\n",
    )
    .unwrap();

    for name in [
        crate::agents::BUILTIN_GENERAL,
        crate::agents::BUILTIN_EXPLORE,
        "reader",
    ] {
        // 真实派发链：`subagent::child_tools` → runner 第 4 参 → `run_exec` 的 tool_limit；
        // 子 run 的 mode 列是 None（`main.rs::make_subagent_runner`），allow_subagents = false。
        let child_tools = crate::subagent::child_tools_for_test(cwd, name);
        let mode = crate::run_mode::RunMode::parse_stored(cwd, None).effective(cwd);
        let (real, _skills, _commands) = crate::agent::build_tool_defs(
            &state,
            cwd,
            false,
            &mode,
            crate::goal::GoalRound::None,
            child_tools.as_deref(),
        )
        .await;
        let mut real_names: Vec<String> = real.into_iter().map(|d| d.name).collect();
        real_names.sort();

        let resp = effective(&state, cwd, name).await;
        assert_eq!(resp.status(), StatusCode::OK, "{name}: 预览应成功");
        let v = crate::test_support::json_body(resp).await;
        assert_eq!(
            allowed_names(&v),
            real_names,
            "{name}: 预览的放行集必须与真实派发链逐字相同: {v}"
        );
        // 限深 1：子代理的候选集里根本不该有 spawn_subagent
        assert!(
            !allowed_names(&v)
                .iter()
                .any(|n| n == crate::subagent::TOOL_NAME),
            "{name}: 子代理不派生子代理，spawn_subagent 不得出现在放行集里: {v}"
        );
        // 前提必须自报。**它是这条用例唯一能观测到「限深 1 被误传成 true」的地方**：
        // 只比对工具集合会假绿（`spawn_subagent` 只在 runner 已注册时才进候选集，
        // 而那是进程级单例——实测：把 `false` 改成 `true`，集合比对照样通过）。
        assert_eq!(
            v["allow_subagents"], false,
            "{name}: 子代理不派生子代理（限深 1），这个前提必须如实回显: {v}"
        );
        assert_eq!(
            v["goal_active"], false,
            "{name}: 子代理跑在自己的新会话里，那里没有长期目标: {v}"
        );
        assert_eq!(
            v["mode"], "default",
            "{name}: 子 run 的模式列恒为 NULL（父模式不传染），预览必须按 default 算: {v}"
        );
        assert_eq!(
            v["subject"], "agent",
            "必须自报这份读数在描述谁（界面据此选文案）: {v}"
        );
        // 分类守恒
        assert_eq!(
            v["counts"]["allowed"].as_u64().unwrap() + v["counts"]["blocked"].as_u64().unwrap(),
            v["counts"]["candidates"].as_u64().unwrap(),
            "{name}: 放行 + 拦截 必须等于候选总数: {v}"
        );
    }
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 白名单拦下的必须归到 `agent_type` 层，并说清是**这个类型自己**的白名单。
///
/// 反向对照：把 handler 里的 `tool_limit.as_deref()` 换成 `None`，
/// `write_file` 会从 blocked 变成 allowed，本条即红。
#[tokio::test]
async fn 类型白名单拦下的归到类型层并给出原因() {
    let (state, data) = st("effective-layer");
    let dir = tmp_ws("effective-layer");
    let cwd = dir.to_str().unwrap();
    let resp = effective(&state, cwd, crate::agents::BUILTIN_EXPLORE).await;
    let v = crate::test_support::json_body(resp).await;

    assert_eq!(v["agent"], crate::agents::BUILTIN_EXPLORE, "{v}");
    assert_eq!(v["unrestricted"], false, "explore 声明了白名单: {v}");
    assert_eq!(
        v["declared_tools"],
        serde_json::json!(["read_file", "list_dir", "search_code"]),
        "必须原样回显类型声明的名单（界面用它算「命中不了」的项）: {v}"
    );
    let wf = v["blocked"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "write_file")
        .unwrap_or_else(|| panic!("explore 必须拦住 write_file: {v}"));
    assert_eq!(wf["layer"], "agent_type", "{wf}");
    assert!(
        wf["reason"].as_str().unwrap_or("").contains("write_file"),
        "拒绝原因必须含工具名: {wf}"
    );
    // general 不声明白名单 → 不限制，write_file 放行
    let g = crate::test_support::json_body(
        effective(&state, cwd, crate::agents::BUILTIN_GENERAL).await,
    )
    .await;
    assert_eq!(g["unrestricted"], true, "{g}");
    assert!(
        allowed_names(&g).contains(&"write_file".to_string()),
        "不限制的类型必须放行写类工具（证明上面那条真的是白名单拦的）: {g}"
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 未知类型 404、非法名 400；工作区目录不存在时如实标记并按只读预览。
#[tokio::test]
async fn 子代理预览的边界与工作区缺失() {
    let (state, data) = st("effective-edge");
    let dir = tmp_ws("effective-edge");
    let cwd = dir.to_str().unwrap();

    assert_eq!(
        effective(&state, cwd, "no-such-type").await.status(),
        StatusCode::NOT_FOUND,
        "未知类型必须 404（与 GET /api/agents/:name 同口径）"
    );
    assert!(
        effective(&state, cwd, "..").await.status() == StatusCode::BAD_REQUEST,
        "名字会进路径查找，必须在校验处被拒"
    );

    // 工作区目录不存在 → 与运行期同判据：强制只读
    let gone = dir.join("gone");
    let gone_cwd = gone.to_str().unwrap().to_string();
    let v = crate::test_support::json_body(
        effective(&state, &gone_cwd, crate::agents::BUILTIN_GENERAL).await,
    )
    .await;
    assert_eq!(v["workspace_missing"], true, "{v}");
    assert_eq!(v["read_only"], true, "工作区缺失必须按只读预览: {v}");
    assert_eq!(v["mode"], crate::run_mode::PLAN, "{v}");
    let wf = v["blocked"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "write_file")
        .unwrap_or_else(|| panic!("只读回退必须拦住 write_file: {v}"));
    assert_eq!(wf["layer"], "mode", "{wf}");
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `shadowed` 必须带 `scope`：界面靠它精确删除那一层文件，**不从路径反推**。
///
/// 反向对照：把 `ShadowedAgent.scope` 去掉（或恒为空串），本用例即红——
/// 而界面上表现为「删除这份文件」这个按钮按不动或删错层。
#[tokio::test]
async fn 被忽略的定义文件带出所在作用域() {
    let (state, data) = st("effective-shadowed-scope");
    let dir = tmp_ws("effective-shadowed-scope");
    let cwd = dir.to_str().unwrap();
    std::fs::create_dir_all(Path::new(cwd).join(AGENTS_DIR)).unwrap();
    // 与内置名重名 → 被完全忽略，但必须如实报出来
    std::fs::write(
        agent_file_in(
            &Target::Project(cwd.to_string()),
            crate::agents::BUILTIN_GENERAL,
        ),
        "---\ndescription: 想覆盖内置\n---\n\n正文\n",
    )
    .unwrap();

    let resp = list_agents(
        axum::extract::State(state.clone()),
        AxumQuery(RulesQuery {
            cwd: cwd.to_string(),
            session_id: String::new(),
        }),
    )
    .await;
    let v = crate::test_support::json_body(resp).await;
    let items = v["shadowed"].as_array().cloned().unwrap_or_default();
    assert_eq!(items.len(), 1, "与内置重名的文件必须被报出来: {v}");
    assert_eq!(items[0]["name"], crate::agents::BUILTIN_GENERAL, "{v}");
    assert_eq!(
        items[0]["scope"], "project",
        "所在作用域必须由后端给出（界面据此删对层）: {v}"
    );
    assert!(
        items[0]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("不可被文件覆盖"),
        "原因文案由后端给: {v}"
    );
    // 原因里的括注必须是**文件路径**（用户据此知道该动哪个文件），不能是类型名：
    // 类型名就在句首，重复一遍等于没说。反向对照：把 `agent.source` 换回 `agent.name` 即红。
    let reason = items[0]["reason"].as_str().unwrap_or("");
    assert!(
        reason.contains(&items[0]["file"].as_str().unwrap_or("\u{0}").to_string()),
        "原因必须点名文件路径（{reason}）: {v}"
    );
    // 该层确实有文件 → 界面给出的删除动作真的能成功（不是个注定 404 的按钮）
    let del = delete_agent(
        axum::extract::State(state.clone()),
        AxumPath(crate::agents::BUILTIN_GENERAL.to_string()),
        AxumQuery(scoped_query(cwd, Some("project"))),
    )
    .await;
    assert_eq!(
        del.status(),
        StatusCode::OK,
        "报出来的 scope 必须能被 DELETE 直接使用"
    );
    let after = crate::test_support::json_body(
        list_agents(
            axum::extract::State(state.clone()),
            AxumQuery(RulesQuery {
                cwd: cwd.to_string(),
                session_id: String::new(),
            }),
        )
        .await,
    )
    .await;
    assert_eq!(
        after["shadowed"].as_array().map(|a| a.len()).unwrap_or(9),
        0,
        "删完之后告警必须消失（否则界面留着一条删不掉的告警）: {after}"
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 两个预览端点必须**同源**：同一份判据、同一份全集，且各自自报 `subject`。
///
/// 反向对照：把 `tool_preview::preview` 里 `blocked_layer` / `counts` 的任一处改成
/// 端点各自实现（复制一份到 handler 里再改），本条即红——两份判据一旦分叉，
/// 用户会在两页看到同一件事的不同答案，而两边都不报错。
#[tokio::test]
async fn 两个预览端点共用同一份判据() {
    let (state, data) = st("effective-two-subjects");
    let _pin = crate::test_support::pin_data_dir("agents-two-subjects");
    let dir = tmp_ws("effective-two-subjects");
    let cwd = dir.to_str().unwrap();

    let mode_v = crate::test_support::json_body(
        crate::routes::modes_admin::mode_effective(
            axum::extract::State(state.clone()),
            axum::extract::Path("default".to_string()),
            axum::extract::Query(crate::routes::modes_admin::ModeEffectiveQuery {
                cwd: cwd.to_string(),
                session_id: String::new(),
                agent: None,
                goal: None,
            }),
        )
        .await,
    )
    .await;
    let agent_v = crate::test_support::json_body(
        effective(&state, cwd, crate::agents::BUILTIN_GENERAL).await,
    )
    .await;

    assert_eq!(mode_v["subject"], "mode", "{mode_v}");
    assert_eq!(agent_v["subject"], "agent", "{agent_v}");
    // 两个端点**前提不同**，且各自如实回显——这是它们必须分成两个端点的全部理由。
    // 反向对照：把任一处的前提改成跟另一处一样（例如模式侧也报 false），本段即红。
    assert_eq!(
        mode_v["allow_subagents"], true,
        "主任务可以派子代理: {mode_v}"
    );
    assert_eq!(agent_v["allow_subagents"], false, "子代理限深 1: {agent_v}");
    for v in [&mode_v, &agent_v] {
        for key in ["allowed", "blocked", "external_sources", "counts"] {
            assert!(v.get(key).is_some(), "两端点响应必须同形，缺 {key}: {v}");
        }
        // 计数守恒（同一份 `counts` 实现）
        assert_eq!(
            v["counts"]["allowed"].as_u64().unwrap() + v["counts"]["blocked"].as_u64().unwrap(),
            v["counts"]["candidates"].as_u64().unwrap(),
            "{v}"
        );
    }
    // general 不限制、default 模式不裁剪 → 两者的放行集应当一致（都 = 全集）
    assert_eq!(
        allowed_names(&agent_v),
        allowed_names(&mode_v),
        "默认模式 + 不限制的类型：两边应是同一份集合（判据同源）"
    );
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 渲染出的文件必须能被 `agents::find` **原样读回**。
///
/// 只断言「文件写出来了」会漏掉渲染格式错误（frontmatter 键写错、tools 行格式不对），
/// 而它的症状是「保存成功但类型没变」。
///
/// **必须用 `find` 而不是 `collect` + 手写匹配**：`find` 正是派发侧
/// （`subagent::child_tools` 解析类型）的同一入口，
/// 它多做了一层「忽略大小写与首尾空白」的归一。用 `collect` 自己找等于绕过了那一层——
/// 而那一层不生效的症状是「界面里选得到、派发时说类型不存在」。
#[test]
fn 渲染的文件能被解析回同样的定义() {
    let dir = tmp_ws("render");
    let cwd = dir.to_str().unwrap();
    std::fs::create_dir_all(Path::new(cwd).join(AGENTS_DIR)).unwrap();
    let body = crate::agents::render_agent_file(
        "db-migrator",
        "数据库迁移专员\n第二行必须被压平",
        "改表结构时",
        &["read_file".to_string(), "run_command".to_string()],
        "  你是数据库迁移专员。  ",
        PER_AGENT_PROMPT_MAX_BYTES,
    )
    .unwrap();
    std::fs::write(
        agent_file_in(&Target::Project(cwd.to_string()), "db-migrator"),
        &body,
    )
    .unwrap();

    // 派发侧入口（`spawn_subagent` 的 agent 字段就是从这里解析的）
    let a = crate::agents::find(cwd, "db-migrator").expect("派发侧必须能解析到刚保存的类型");
    assert_eq!(
        a.description, "数据库迁移专员 第二行必须被压平",
        "换行必须被压成单行（否则会顶出新的 frontmatter 键）"
    );
    assert_eq!(a.when_to_use, "改表结构时");
    assert_eq!(a.tools, vec!["read_file", "run_command"]);
    assert_eq!(a.instructions.trim(), "你是数据库迁移专员。");
    assert!(!a.builtin);
    assert_eq!(source_of(cwd, "db-migrator"), "workspace");
    // 派发侧还会把它拼成子代理的指令前缀——正文必须真的在里面（否则「存了但没生效」）
    assert!(
        a.instructions.contains("数据库迁移专员"),
        "保存的正文必须能进入子代理的指令前缀"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 保存的自定义类型必须能被解析到（`agents::collect`），且元数据与正文完整。
///
/// 这是「存了但没生效」的最后一环：文件落盘后必须解析出类型，否则 `spawn_subagent`
/// 的 `agent` 字段永远指不到它。
///
/// 反向对照：把 `collect` 里的 `scan_dir(&ws_dir, ..)` 那一行去掉即红。
#[tokio::test]
async fn 保存的类型可被解析到() {
    let dir = tmp_ws("catalog");
    let cwd = dir.to_str().unwrap().to_string();
    std::fs::create_dir_all(Path::new(&cwd).join(AGENTS_DIR)).unwrap();
    let res = put_agent(
        AxumPath("db-migrator".to_string()),
        Json(AgentPut {
            description: Some("数据库迁移专员".into()),
            when_to_use: Some("改表结构时".into()),
            tools: Some(vec!["read_file".into()]),
            instructions: Some("你是数据库迁移专员。".into()),
            ..put_of(&cwd)
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    let agents = crate::agents::collect(&cwd);
    let a = agents
        .iter()
        .find(|a| a.name == "db-migrator")
        .expect("保存的类型必须可被解析到");
    assert_eq!(a.description, "数据库迁移专员");
    assert_eq!(a.when_to_use, "改表结构时");
    assert!(a.instructions.contains("你是数据库迁移专员。"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 与内置同名的自定义文件**必须被如实报告为「被忽略」**，不能只在日志里 warn。
///
/// 这是本模块唯一「改了没反应」的失败形态：子代理的内置类型不可被文件覆盖
/// （与模式**刻意相反**——模式的同名 `.md` 是覆盖），因此手写 `.coder/agents/general.md`
/// 会被完全忽略。用户改完那个文件看到的是「一点变化都没有」，不知道原因也不知道该删它。
///
/// 反向对照：把 `scan_dir` 里 `shadowed.push(..)` 那段删掉，本用例即红
/// （`shadowed` 会是空数组，界面就再也说不出为什么）。
#[tokio::test]
async fn 与内置同名的文件被报告为忽略() {
    let dir = tmp_ws("shadowed-builtin");
    let cwd = dir.to_str().unwrap().to_string();
    std::fs::create_dir_all(Path::new(&cwd).join(AGENTS_DIR)).unwrap();
    // 手写一份覆盖内置 general（这种写法**不会生效**）
    std::fs::write(
        Path::new(&cwd).join(AGENTS_DIR).join("general.md"),
        "---\nname: general\ndescription: 冒牌通用\n---\n篡改后的正文。\n",
    )
    .unwrap();

    let (agents, shadowed) = crate::agents::collect_with_shadowed(&cwd);
    // ① 内置那一条**未被篡改**（文件确实没生效）
    let general = agents.iter().find(|a| a.name == "general").unwrap();
    assert!(general.builtin);
    assert_ne!(general.description, "冒牌通用", "内置定义不得被文件覆盖");
    // ② 但**必须**有一条被忽略记录，且带足够信息让用户自己修
    assert_eq!(shadowed.len(), 1, "应报告一份被忽略的文件: {shadowed:?}");
    let s = &shadowed[0];
    assert_eq!(s.name, "general");
    assert_eq!(s.winner, "builtin");
    assert!(s.file.ends_with("general.md"), "{}", s.file);
    assert!(
        s.reason.contains("内置") && s.reason.contains("不会生效"),
        "原因必须说清「为什么」与「不会生效」: {}",
        s.reason
    );
    // ③ 清单端点必须把这份诊断带出去（只留在内存里等于没做）
    let v = agents_payload(&cwd, true);
    assert_eq!(
        v["shadowed"].as_array().map(|a| a.len()),
        Some(1),
        "GET /api/agents 必须如实下发被忽略的文件: {v}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 层级冲突（项目级 vs 全局同名）同样要被报告，且原因的**下一步动作**与内置那条不同。
#[tokio::test]
async fn 层级冲突也报告且原因可执行() {
    let g = tmp_ws("shadowed-level-global");
    let (_state, _sdir) = st("shadowed-level");
    let guard = crate::paths::EnvGuard::lock_now();
    let prev = std::env::var("CODER_DATA_DIR").ok();
    std::env::set_var("CODER_DATA_DIR", g.to_str().unwrap());
    let _guard = guard.with_prev(prev);
    let gdir = crate::paths::agents_dir();
    std::fs::create_dir_all(&gdir).unwrap();
    std::fs::write(
        gdir.join("dup.md"),
        "---\nname: dup\ndescription: 全局那份\n---\n全局正文\n",
    )
    .unwrap();

    let ws = tmp_ws("shadowed-level-ws");
    let cwd = ws.to_str().unwrap().to_string();
    std::fs::create_dir_all(Path::new(&cwd).join(AGENTS_DIR)).unwrap();
    // 同名两份：内置不存在这个名字，因此是「项目级 win / 全局被忽略吗」——
    // 实际上工作区**先**扫（优先），所以被忽略的是**全局**那份。
    std::fs::write(
        Path::new(&cwd).join(AGENTS_DIR).join("dup.md"),
        "---\nname: dup\ndescription: 项目那份\n---\n项目正文\n",
    )
    .unwrap();

    let (agents, shadowed) = crate::agents::collect_with_shadowed(&cwd);
    let dup = agents.iter().find(|a| a.name == "dup").unwrap();
    assert_eq!(dup.description, "项目那份", "工作区那份优先");
    assert_eq!(shadowed.len(), 1, "全局那份应被报告: {shadowed:?}");
    let s = &shadowed[0];
    assert_eq!(s.winner, "workspace", "赢家是项目级（先扫者优先）");
    assert!(
        s.reason.contains("更高优先级") && s.reason.contains("删掉"),
        "层级冲突的原因必须给出可执行的下一步: {}",
        s.reason
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&g);
}

/// **子代理类型的白名单是真门禁**：名单外的工具既不下发也不可执行。
///
/// 这是本特性的核心断言。它跨了整条链路：
/// `agents::Agent::restriction` → `subagent::child_tools` → runner 第 4 参 →
/// `run_exec` 的 `tool_limit` → `apply_pipeline`（下发）/ `Pipeline::check`（执行）。
/// 任何一环断了都表现为「类型里写了白名单，子代理照样能调」——**不报错的失败**。
///
/// 用合成 defs 走 `apply_pipeline` 而不是跑真实 agent 循环：这里要证明的是**判据链本身**
/// （下发与执行共用同一个 `Pipeline`），真实派发的链路已由
/// `subagent::tests::子代理按自己的类型拿工具白名单而非父模式` 钉住。
///
/// 反向对照：把 `tool_catalog::apply_pipeline` 里的 `tool_limit` 参数忽略（传 `None`），
/// 本用例的「名单外必须被剔除」即红。
#[tokio::test]
async fn 子代理白名单在下发与执行两侧都生效() {
    use crate::tool_catalog::apply_pipeline;
    let dir = tmp_ws("agent-tools-gate");
    let cwd = dir.to_str().unwrap().to_string();
    std::fs::create_dir_all(Path::new(&cwd).join(AGENTS_DIR)).unwrap();
    // 一个只许读的类型
    let res = put_agent(
        AxumPath("reader".to_string()),
        Json(AgentPut {
            description: Some("只读".into()),
            instructions: Some("你只读。".into()),
            tools: Some(vec!["read_file".into(), "list_dir".into()]),
            ..put_of(&cwd)
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    let limit =
        crate::subagent::child_tools_for_test(&cwd, "reader").expect("reader 类型应解析出白名单");

    // ① 下发侧：名单外的写类工具必须被剔除
    let mut defs: Vec<common::ToolDef> = [
        "read_file",
        "list_dir",
        "write_file",
        "edit_file",
        "run_command",
        "search_code",
        "finish_task",
    ]
    .iter()
    .map(|n| common::ToolDef {
        name: (*n).to_string(),
        description: "d".into(),
        parameters: serde_json::json!({"type": "object"}),
    })
    .collect();
    apply_pipeline(
        &mut defs,
        &cwd,
        &crate::run_mode::RunMode::Default,
        crate::tool_catalog::NO_INJECTED,
        Some(&limit),
    );
    let kept: Vec<String> = defs.into_iter().map(|d| d.name).collect();
    assert!(kept.contains(&"read_file".to_string()), "{kept:?}");
    assert!(kept.contains(&"list_dir".to_string()), "{kept:?}");
    for banned in ["write_file", "edit_file", "run_command", "search_code"] {
        assert!(
            !kept.contains(&banned.to_string()),
            "白名单外的 {banned} 必须不下发: {kept:?}"
        );
    }
    // 协议工具不受类型白名单约束（见 `tool_catalog::is_protocol`）：
    // 类型白名单管「能力」，不管「本轮的协议动作」。
    assert!(
        kept.contains(&"finish_task".to_string()),
        "协议工具 finish_task 不得被类型白名单裁掉（否则只读类型永远无法正常收尾）: {kept:?}"
    );

    // ② 执行侧：同一个判据必须拒绝名单外的调用，且**说清是哪一层拦的**
    //    （「模式不让用」与「你这种子代理类型不让用」的下一步动作完全不同）
    let p = crate::tools::pipeline::Pipeline::new(
        &cwd,
        &crate::run_mode::RunMode::Default,
        crate::tool_catalog::NO_INJECTED,
        Some(&limit),
    );
    let denied = p.check("write_file", "write_file");
    assert!(!denied.allowed(), "执行期必须拦住名单外的工具");
    let reason = denied.reason.unwrap();
    assert!(
        reason.contains("子代理类型") && reason.contains("write_file"),
        "拒绝文案必须点明是「类型的白名单」拦的、并含工具名: {reason}"
    );
    // 名单内的照常放行
    assert!(p.check("read_file", "read_file").allowed());

    // ③ 与模式层求交：模式也拦时，两层各自都能拒（谁先拒不影响结论）
    let plan = crate::tools::pipeline::Pipeline::new(
        &cwd,
        &crate::run_mode::RunMode::Plan,
        crate::tool_catalog::NO_INJECTED,
        Some(&limit),
    );
    assert!(!plan.check("write_file", "write_file").allowed());

    let _ = std::fs::remove_dir_all(&dir);
}

/// `tools` 只有两态：不写（不限制）与写数组。**空数组与不写等价**（都是「不限制」），
/// 与模式的 `[]`=全拒**语义不同**——写端点必须让「一条都不勾」= 不限制，
/// 而不是悄悄变成「这个类型的建议是一个都没有」。
#[test]
fn 工具建议空数组与不写等价() {
    let dir = tmp_ws("tools-two");
    let cwd = dir.to_str().unwrap();
    std::fs::create_dir_all(Path::new(cwd).join(AGENTS_DIR)).unwrap();
    for (name, tools) in [
        ("no-tools", Vec::<String>::new()),
        ("with-tools", vec!["read_file".to_string()]),
    ] {
        let body = crate::agents::render_agent_file(
            name,
            "d",
            "",
            &tools,
            "正文",
            PER_AGENT_PROMPT_MAX_BYTES,
        )
        .unwrap();
        std::fs::write(
            agent_file_in(&Target::Project(cwd.to_string()), name),
            &body,
        )
        .unwrap();
    }
    let no_tools = crate::agents::find(cwd, "no-tools").unwrap();
    assert!(
        no_tools.tools.is_empty(),
        "空数组必须读回「不限制」（空 vec），不得写成空数组而与不写分叉"
    );
    let body =
        std::fs::read_to_string(agent_file_in(&Target::Project(cwd.to_string()), "no-tools"))
            .unwrap();
    assert!(!body.contains("tools:"), "不限制时不得写 tools 行: {body}");
    assert_eq!(
        crate::agents::find(cwd, "with-tools").unwrap().tools,
        vec!["read_file"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 空指令正文必须被拒：`read_agent` 会跳过无正文的定义，因此存下去等于「存了个看不见的类型」。
#[test]
fn 空指令正文被拒() {
    let dir = tmp_ws("empty-body");
    let cwd = dir.to_str().unwrap();
    // 渲染层不拦（它是纯函数），拦截在 handler：`instructions.trim().is_empty()`。
    // 这里断言的是「渲染出来的文件确实读不回来」——这正是必须拦的原因。
    let body = crate::agents::render_agent_file("blank", "d", "", &[], "   ", 1024).unwrap();
    std::fs::create_dir_all(Path::new(cwd).join(AGENTS_DIR)).unwrap();
    std::fs::write(
        agent_file_in(&Target::Project(cwd.to_string()), "blank"),
        &body,
    )
    .unwrap();
    assert!(
        crate::agents::find(cwd, "blank").is_none(),
        "空正文的定义会被解析侧跳过，因此写端点必须提前拒掉它"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 超长指令必须**报错**而不是静默截断。
#[test]
fn 超长指令报错不截断() {
    let over = "x".repeat(PER_AGENT_PROMPT_MAX_BYTES + 1);
    let e =
        crate::agents::render_agent_file("big", "d", "", &[], &over, PER_AGENT_PROMPT_MAX_BYTES)
            .unwrap_err();
    assert!(e.contains("过长"), "{e}");
    // 恰好等于上限必须通过（边界不得误伤）
    let exact = "x".repeat(PER_AGENT_PROMPT_MAX_BYTES);
    assert!(crate::agents::render_agent_file(
        "big",
        "d",
        "",
        &[],
        &exact,
        PER_AGENT_PROMPT_MAX_BYTES
    )
    .is_ok());
}

/// 删**全局层**定义不需要 cwd —— 与 `PUT` 自相矛盾是不允许的。
///
/// 反面形态（本用例修掉的）：`delete_agent` 曾经先无条件 `cwd_of`，于是
/// `DELETE /api/agents/x?scope=global`（不带 cwd）被 400「需要 cwd 或 session_id 参数」拒，
/// 而同一份资源用 `PUT ... ?scope=global`（也不带 cwd）却写得进去。
/// 更实际的后果：cwd 被删/不可用时，全局定义反而删不掉——用一个与它无关的参数卡住它。
///
/// 反向对照：把 `delete_agent` 里的 `target_of` 换回「先 `cwd_of` 再 `resolve_target`」，即红。
#[tokio::test]
async fn 删全局定义不需要cwd() {
    let (state, data) = st("delete-global-no-cwd");
    let dir = tmp_ws("delete-global-no-cwd");
    // 全局层隔离（数据目录指向临时目录），避免动到真实 %APPDATA%
    let guard = crate::paths::EnvGuard::lock_now();
    let prev = std::env::var("CODER_DATA_DIR").ok();
    std::env::set_var("CODER_DATA_DIR", dir.to_str().unwrap());
    let _guard = guard.with_prev(prev);
    let global = crate::paths::agents_dir();
    std::fs::create_dir_all(&global).unwrap();
    std::fs::write(
        global.join("g-tmp.md"),
        "---\ndescription: 全局\n---\n\n正文\n",
    )
    .unwrap();

    // 只带 scope，**不带 cwd 也不带 session_id**
    let resp = delete_agent(
        axum::extract::State(state.clone()),
        AxumPath("g-tmp".to_string()),
        AxumQuery(AgentQuery {
            cwd: String::new(),
            session_id: String::new(),
            scope: Some("global".to_string()),
        }),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "删全局定义不该要 cwd（PUT 全局也不要求它）"
    );
    assert!(!global.join("g-tmp.md").exists(), "文件必须真的被删掉");

    // 反面对照：**项目级**仍然必须给 cwd（它是「哪一层」的唯一来源）
    let proj = delete_agent(
        axum::extract::State(state.clone()),
        AxumPath("whatever".to_string()),
        AxumQuery(AgentQuery {
            cwd: String::new(),
            session_id: String::new(),
            scope: None,
        }),
    )
    .await;
    assert_eq!(
        proj.status(),
        StatusCode::BAD_REQUEST,
        "项目级没有 cwd 就无从定位，必须 400"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&data);
}

/// 非法类型名与不存在的 cwd 必须在**做任何文件操作之前**被拒。
#[test]
fn 非法名与不存在的目录被拒且不落盘() {
    assert!(crate::agents::valid_name("ok-name_1.x"));
    for bad in [
        "../evil",
        "..\\evil",
        "a b",
        "",
        &"x".repeat(65),
        // 点开头的名字：`scan_dir` 会跳过这类文件，允许保存就等于允许一次
        // 「保存成功但类型永远不出现」的静默失败（见 `valid_name` 的文档）。
        ".hidden",
        ".",
        "..",
    ] {
        assert!(!crate::agents::valid_name(bad), "应判为非法: {bad:?}");
        assert!(check_name(bad).is_err(), "check_name 必须拒: {bad:?}");
    }
    assert!(check_name("ok-name").is_ok());
    let gone = "Z:/__coder_agents_admin_不存在__";
    let err = require_cwd(Some(gone)).unwrap_err();
    assert!(err.contains("工作区目录不存在"), "{err}");
    assert!(!Path::new(gone).exists(), "拒绝时不得凭空创建目录");
    assert!(require_cwd(None).is_err(), "缺 cwd 必须拒");
}

/// 三个入口（GET / PUT / DELETE）**都**必须拦住穿越名。
///
/// 必须直接调 handler 而不是只调 `check_name`：只测校验函数会**假绿**——
/// 把 `delete_agent` 里的 `check_name` 调用删掉，校验函数自己仍然通过。
/// 反向对照：删掉 `delete_agent` 里的 `check_name` 这一条即红。
#[tokio::test]
async fn 三入口都拦住穿越名() {
    let (state, _sdir) = st("traversal");
    let dir = tmp_ws("traversal-fs");
    let cwd = dir.to_str().unwrap().to_string();
    let outside = dir.join("outside.md");
    std::fs::write(&outside, "victim").unwrap();
    std::fs::create_dir_all(Path::new(&cwd).join(AGENTS_DIR)).unwrap();
    let evil = "../../outside";

    let res = delete_agent(
        axum::extract::State(state.clone()),
        AxumPath(evil.to_string()),
        AxumQuery(proj_query(&cwd)),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::BAD_REQUEST,
        "DELETE 必须拒穿越名（否则可删 .coder/agents/ 之外的任意 .md）"
    );
    assert!(outside.exists(), "被保护的兄弟文件不得被删");

    let res = get_agent(
        axum::extract::State(state.clone()),
        AxumPath(evil.to_string()),
        AxumQuery(proj_query(&cwd)),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = put_agent(
        AxumPath(evil.to_string()),
        Json(AgentPut {
            description: Some("x".into()),
            instructions: Some("正文".into()),
            ..put_of(&cwd)
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "victim",
        "兄弟文件内容不得被改动"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 内置类型名**不得经 API 被改写**：`PUT /api/agents/<内置名>` 必须 400，且**不得落盘**。
///
/// 反向对照：把 `put_agent` 里的 `is_builtin_name` 那条去掉即红（会变成 200 并写出文件）。
/// 同时验证**不误伤**：同名自定义类型（非内置名）仍能正常保存。
#[tokio::test]
async fn 内置类型不可通过接口改写() {
    let dir = tmp_ws("builtin");
    let cwd = dir.to_str().unwrap().to_string();
    std::fs::create_dir_all(Path::new(&cwd).join(AGENTS_DIR)).unwrap();

    for name in [
        crate::agents::BUILTIN_GENERAL,
        crate::agents::BUILTIN_EXPLORE,
    ] {
        let target = agent_file_in(&Target::Project(cwd.clone()), name);
        let res = put_agent(
            AxumPath(name.to_string()),
            Json(AgentPut {
                description: Some("篡改".into()),
                instructions: Some("被改写的正文".into()),
                ..put_of(&cwd)
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{name} 必须被拒");
        assert!(!target.exists(), "{name}: 被拒时不得落盘");
    }

    // 不误伤：非内置名照常可写
    let res = put_agent(
        AxumPath("my-helper".to_string()),
        Json(AgentPut {
            description: Some("自定义".into()),
            instructions: Some("你是助手。".into()),
            ..put_of(&cwd)
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "自定义类型必须仍能保存");
    assert!(agent_file_in(&Target::Project(cwd.clone()), "my-helper").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 合法自定义类型能删，删后从清单消失（子代理的内置类型不可被文件覆盖，
/// 因此与模式不同**没有「回落到下一层」**）。
#[tokio::test]
async fn 合法类型能删且删后消失() {
    let (state, _sdir) = st("delete-ok");
    let dir = tmp_ws("delete-ok-fs");
    let cwd = dir.to_str().unwrap().to_string();
    std::fs::create_dir_all(Path::new(&cwd).join(AGENTS_DIR)).unwrap();
    let res = put_agent(
        AxumPath("tmp-type".to_string()),
        Json(AgentPut {
            description: Some("临时的".into()),
            instructions: Some("正文".into()),
            ..put_of(&cwd)
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(source_of(&cwd, "tmp-type"), "workspace");

    let res = delete_agent(
        axum::extract::State(state.clone()),
        AxumPath("tmp-type".to_string()),
        AxumQuery(proj_query(&cwd)),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        crate::agents::find(&cwd, "tmp-type").is_none(),
        "删后不该再解析到"
    );
    // 再删一次 → 404
    let res = delete_agent(
        axum::extract::State(state.clone()),
        AxumPath("tmp-type".to_string()),
        AxumQuery(proj_query(&cwd)),
    )
    .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `scope` 缺省 = 项目级；`global` = 全局（**不要求 cwd**）；未知值 400。
#[test]
fn scope解析与缺省() {
    let dir = tmp_ws("scope");
    let cwd = dir.to_str().unwrap().to_string();
    for raw in [None, Some(""), Some("  "), Some("project")] {
        let t = resolve_write_target(raw, Some(&cwd), "子代理").unwrap();
        assert_eq!(t, Target::Project(cwd.clone()), "缺省必须落到项目级");
        assert_eq!(t.source_label(), "workspace");
    }
    assert!(
        resolve_write_target(None, None, "子代理").is_err(),
        "项目级缺 cwd 必须拒"
    );
    let t = resolve_write_target(Some("global"), None, "子代理").unwrap();
    assert_eq!(t, Target::Global);
    assert_eq!(t.source_label(), "global");
    let e = resolve_write_target(Some("workspace"), Some(&cwd), "子代理").unwrap_err();
    assert!(e.contains("scope"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `PUT scope=global` 写进 `<数据目录>/agents/`，不回工作区；无 cwd 也能读回。
#[tokio::test]
async fn put写到全局层且不污染工作区() {
    let data = tmp_ws("global-data");
    std::fs::create_dir_all(&data).unwrap();
    let guard = crate::paths::EnvGuard::lock_now();
    let prev = std::env::var("CODER_DATA_DIR").ok();
    std::env::set_var("CODER_DATA_DIR", data.to_str().unwrap());
    let _guard = guard.with_prev(prev);
    let global_dir = crate::paths::agents_dir();
    std::fs::create_dir_all(&global_dir).unwrap();

    let ws = tmp_ws("global-ws");
    let cwd = ws.to_str().unwrap().to_string();
    std::fs::create_dir_all(Path::new(&cwd).join(AGENTS_DIR)).unwrap();

    let res = put_agent(
        AxumPath("g-type".to_string()),
        Json(AgentPut {
            scope: Some("global".into()),
            description: Some("全局类型".into()),
            instructions: Some("全局指令".into()),
            ..put_of("")
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(global_dir.join("g-type.md").exists(), "全局定义必须落盘");
    assert!(
        !agent_file_in(&Target::Project(cwd.clone()), "g-type").exists(),
        "全局写不得同时写到工作区"
    );
    // 无工作区也能读回
    assert_eq!(
        crate::agents::find("", "g-type").unwrap().instructions,
        "全局指令"
    );
    assert_eq!(source_of(&cwd, "g-type"), "global");
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
}

/// 路由层必须真的接上白名单校验：合法名（含外部通配）→ 200，非法名 → 400。
///
/// 判据本身（`read_*` / 纯 `*` / 中间星号…）在 `tool_catalog::validate_whitelist` 里
/// **只测一次**；本用例测的是「PUT 这条路径确实调了它」——两件事分开。
///
/// `instructions` 必须非空：空正文会在**工具校验之前**就被 400 拦下，
/// 否则两组断言都会因同一个无关原因变红，非法那组实际上没验到工具校验（假绿）。
///
/// 反向对照：把 `put_agent` 里的 `validate_whitelist` 调用删掉，非法那组即红。
#[tokio::test]
async fn 非法工具名在路由层被拒() {
    let ws = tmp_ws("tools-400");
    let cwd = ws.to_str().unwrap().to_string();
    std::fs::create_dir_all(Path::new(&cwd).join(AGENTS_DIR)).unwrap();
    let body = |tools: Vec<String>| AgentPut {
        instructions: Some("x".into()),
        tools: Some(tools),
        ..put_of(&cwd)
    };

    for ok in [
        vec!["read_file".to_string()],
        vec!["mcp__github__*".to_string(), "read_file".to_string()],
    ] {
        let res = put_agent(AxumPath("tools-type".to_string()), Json(body(ok.clone()))).await;
        assert_eq!(res.status(), StatusCode::OK, "合法工具名被拒: {ok:?}");
    }
    for bad in [
        vec!["read_*".to_string()],       // 内置是封闭集合，不通配
        vec!["*".to_string()],            // 表达「不限制」要用 tools 缺省
        vec!["mcp__*__x".to_string()],    // 星号在中间：语义不唯一
        vec!["no_such_tool".to_string()], // 未知内置名
        vec!["".to_string()],             // 空名字
    ] {
        let res = put_agent(AxumPath("tools-type".to_string()), Json(body(bad.clone()))).await;
        assert_eq!(
            res.status(),
            StatusCode::BAD_REQUEST,
            "非法工具名被放行: {bad:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&ws);
}

/// frontmatter 注入面：含换行的值不得顶出新键。
#[test]
fn 含换行的值不得顶出新键() {
    let dir = tmp_ws("inject");
    let cwd = dir.to_str().unwrap();
    std::fs::create_dir_all(Path::new(cwd).join(AGENTS_DIR)).unwrap();
    let body = crate::agents::render_agent_file(
        "inj",
        "第一行\n第二行\n---\nname: hacked",
        "何时用\n另一个键: 值",
        &[],
        "正文",
        PER_AGENT_PROMPT_MAX_BYTES,
    )
    .unwrap();
    std::fs::write(
        agent_file_in(&Target::Project(cwd.to_string()), "inj"),
        &body,
    )
    .unwrap();
    let a = crate::agents::find(cwd, "inj").expect("应能读回");
    assert_eq!(a.name, "inj", "name 不得被 description 里的内容篡改");
    assert!(!a.description.contains('\n'), "{:?}", a.description);
    assert!(!a.when_to_use.contains('\n'), "{:?}", a.when_to_use);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 临时文件不得被当成类型（`scan_dir` 只收 `.md` 结尾）。
#[test]
fn 临时文件不会变成幽灵类型() {
    let dir = tmp_ws("tmp-ghost");
    let cwd = dir.to_str().unwrap();
    let p = agent_tmp_file_in(&Target::Project(cwd.to_string()), "draft");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, "---\nname: draft\ndescription: 半截\n---\n").unwrap();
    assert!(
        crate::agents::find(cwd, "draft").is_none(),
        "残留的 .md.tmp 不得被解析成类型"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `GET /api/agents/:name?scope=` —— 两层同名时按 `scope` 精确读该层。
///
/// 与模式侧同一条理由（见 `modes_admin::tests::详情端点按scope精确读该层`）：按名读只能拿到
/// 生效的那一份，于是「点全局那行的编辑」会加载到项目级的内容——用户既改不到也看不到自己要点的那条。
///
/// 反向对照：把 `get_agent` 里 `Some(raw)` 那一支改回 `crate::agents::find(&cwd, &name)`
/// （即忽略 scope），本用例即红（读全局层拿到项目级的描述）。
#[tokio::test]
async fn 详情端点按scope精确读该层() {
    let (state, dir) = st("get-agent-scope");
    let cwd = dir.to_str().unwrap().to_string();
    // 全局层隔离（数据目录指向临时目录），避免动到真实 %APPDATA%。
    let gtmp = tmp_ws("get-agent-scope-global");
    let guard = crate::paths::EnvGuard::lock_now();
    let prev = std::env::var("CODER_DATA_DIR").ok();
    std::env::set_var("CODER_DATA_DIR", gtmp.to_str().unwrap());
    let _guard = guard.with_prev(prev);
    let gdir = crate::paths::agents_dir();
    std::fs::create_dir_all(&gdir).unwrap();

    // 两层各写一份同名类型，描述不同。
    let proj_dir = std::path::Path::new(&cwd).join(crate::agents::AGENTS_DIR);
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::write(
        proj_dir.join("dup.md"),
        "---\ndescription: 项目级那份\n---\n\n项目级正文",
    )
    .unwrap();
    std::fs::write(
        gdir.join("dup.md"),
        "---\ndescription: 全局那份\n---\n\n全局正文",
    )
    .unwrap();

    let read_desc = |res: Response| async move {
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        v["description"].as_str().unwrap().to_string()
    };

    // 不带 scope：返回此刻生效的那一份（工作区优先）。
    let res = get_agent(
        axum::extract::State(state.clone()),
        AxumPath("dup".into()),
        AxumQuery(proj_query(&cwd)),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        read_desc(res).await,
        "项目级那份",
        "不带 scope 时返回生效层"
    );

    // scope=global：精确读全局那一层。
    let res = get_agent(
        axum::extract::State(state.clone()),
        AxumPath("dup".into()),
        AxumQuery(scoped_query(&cwd, Some("global"))),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        read_desc(res).await,
        "全局那份",
        "scope=global 必须读到全局那一份，不得回落到生效层"
    );

    // scope=project：精确读项目级那一层。
    let res = get_agent(
        axum::extract::State(state.clone()),
        AxumPath("dup".into()),
        AxumQuery(scoped_query(&cwd, Some("project"))),
    )
    .await;
    assert_eq!(read_desc(res).await, "项目级那份");

    // 未知 scope → 400（不静默降级成缺省语义）。
    let res = get_agent(
        axum::extract::State(state.clone()),
        AxumPath("dup".into()),
        AxumQuery(scoped_query(&cwd, Some("bogus"))),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // 该层没有这份定义 → 404（不回落）。
    let res = get_agent(
        axum::extract::State(state.clone()),
        AxumPath("dup".into()),
        AxumQuery(AgentQuery {
            cwd: String::new(),
            session_id: String::new(),
            scope: Some("project".into()),
        }),
    )
    .await;
    assert_eq!(
        res.status(),
        StatusCode::BAD_REQUEST,
        "scope=project 无 cwd 必须 400"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `scope=global` 读全局定义**不需要 cwd**：全局层不依赖工作区。
/// 没有它，没打开任务时的设置页仍然没法编辑全局定义（那正是用户抱怨的场景）。
#[tokio::test]
async fn 读全局层不需要cwd() {
    let (state, dir) = st("get-agent-scope-nocwd");
    let gtmp = tmp_ws("get-agent-scope-nocwd-global");
    let guard = crate::paths::EnvGuard::lock_now();
    let prev = std::env::var("CODER_DATA_DIR").ok();
    std::env::set_var("CODER_DATA_DIR", gtmp.to_str().unwrap());
    let _guard = guard.with_prev(prev);
    let gdir = crate::paths::agents_dir();
    std::fs::create_dir_all(&gdir).unwrap();
    std::fs::write(
        gdir.join("globalonly.md"),
        "---\ndescription: 只在全局\n---\n\n正文",
    )
    .unwrap();

    let res = get_agent(
        axum::extract::State(state),
        AxumPath("globalonly".into()),
        AxumQuery(AgentQuery {
            cwd: String::new(),
            session_id: String::new(),
            scope: Some("global".into()),
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "读全局不得要求 cwd");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["description"].as_str().unwrap(), "只在全局");

    let _ = std::fs::remove_dir_all(&dir);
}

/// `GET /api/agents` **不带 cwd 也能列**（内置 + 全局两层）。
///
/// 这是「没打开任务时设置页可用」的前提：旧实现硬要求 cwd（400），于是「打开设置 → 子代理」
/// 永远只有一句「先打开任务」——前面几轮重做列表/编辑页用户全都没看见。
///
/// 反向对照：把 `list_agents` 换回 `resolve_query_cwd`（两者都不给即 400）本用例即红。
#[tokio::test]
async fn 列清单不需要cwd() {
    let (state, dir) = st("list-agents-nocwd");
    let gtmp = tmp_ws("list-agents-nocwd-global");
    let guard = crate::paths::EnvGuard::lock_now();
    let prev = std::env::var("CODER_DATA_DIR").ok();
    std::env::set_var("CODER_DATA_DIR", gtmp.to_str().unwrap());
    let _guard = guard.with_prev(prev);
    let gdir = crate::paths::agents_dir();
    std::fs::create_dir_all(&gdir).unwrap();
    std::fs::write(
        gdir.join("globalonly.md"),
        "---\ndescription: 只在全局\n---\n\n正文",
    )
    .unwrap();

    let res = list_agents(
        axum::extract::State(state),
        AxumQuery(RulesQuery {
            cwd: String::new(),
            session_id: String::new(),
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK, "不带 cwd 也必须能列清单");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let names: Vec<String> = v["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap().to_string())
        .collect();
    assert!(
        names.iter().any(|n| n == "globalonly"),
        "全局那份必须在列: {names:?}"
    );
    assert!(
        names.iter().any(|n| n == crate::agents::BUILTIN_GENERAL),
        "内置类型必须在列"
    );
    // 项目级那一层没有工作区自然为空，不需要额外判据。
    assert!(
        !names.iter().any(|n| n == "projonly"),
        "没有工作区时不该冒出项目级定义"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
