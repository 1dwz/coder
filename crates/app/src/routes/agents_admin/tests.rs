//! 子代理类型定义读写端点的回归护栏。
//!
//! 这些用例互相之间的分工：`渲染的文件能被解析回同样的定义` 钉住「写出去的能被读回来」，
//! `三入口都拦住穿越名` 钉住路径安全，`内置类型不可通过接口改写` 钉住保留名，
//! `工具建议的通配项与模式同口径` 钉住两侧语法一致（分叉的后果是同一个字符串
//! 在模式里能存、在子代理里 400）。

use super::*;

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

/// 未使用的 scope 变体（保留给将来「按层查询」用例；当前 DELETE 已覆盖）。
#[allow(dead_code)]
fn _scope_helper_used() {
    let _ = scoped_query("", Some("global"));
}

/// 该类型此刻的来源标记（与生产 `agent_json` 同源：按解析出的 `origin`）。
fn source_of(cwd: &str, name: &str) -> &'static str {
    match crate::agents::collect(cwd).iter().find(|a| a.name == name) {
        Some(a) => source_and_file(cwd, a).0,
        None => "builtin",
    }
}

/// 渲染出的文件必须能被 `agents::find` **原样读回**。
///
/// 只断言「文件写出来了」会漏掉渲染格式错误（frontmatter 键写错、tools 行格式不对），
/// 而它的症状是「保存成功但类型没变」。
///
/// **必须用 `find` 而不是 `collect` + 手写匹配**：`find` 正是派发侧
/// （`subagent::agent_instruction_prefix`）解析类型的唯一入口，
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

/// 保存的自定义类型必须进入**主 agent 的选型清单**（`render_catalog` 的产物）。
///
/// 这是「存了但没生效」的最后一环：文件落盘、`find` 也解析得到，但若它没进清单，
/// 主 agent 就**不知道有这个类型可选**，永远不会在 `agent` 字段里写它——
/// 用户建了个类型却从来没被用过，且没有任何报错。
///
/// 反向对照：把 `collect` 里的 `scan_dir(&ws_dir, ..)` 那一行去掉即红。
#[tokio::test]
async fn 保存的类型进入主代理的选型清单() {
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

    let cat = crate::agents::render_catalog(&crate::agents::collect(&cwd));
    // 三个字段都要在：只出现名字而缺描述/何时用，模型仍无从判断该不该选它
    assert!(cat.contains("db-migrator"), "清单缺类型名: {cat}");
    assert!(cat.contains("数据库迁移专员"), "清单缺职责");
    assert!(
        cat.contains("改表结构时"),
        "清单缺「何时用」（模型靠它选型）"
    );
    // 清单**不得泄漏指令正文**（那是子代理自己的系统指令，不是给主 agent 的）
    assert!(
        !cat.contains("你是数据库迁移专员。"),
        "子代理清单泄漏了指令正文"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 与内置同名的自定义文件**必须被如实报告为「被忽略」**，不能只在日志里 warn。
///
/// 这是本模块唯一「改了没反应」的失败形态：子代理的内置四类不可被文件覆盖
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
        Some(&limit),
    );
    let kept: Vec<String> = defs.into_iter().map(|d| d.name).collect();
    assert!(kept.contains(&"read_file".to_string()), "{kept:?}");
    assert!(kept.contains(&"list_dir".to_string()), "{kept:?}");
    for banned in [
        "write_file",
        "edit_file",
        "run_command",
        "search_code",
        "finish_task",
    ] {
        assert!(
            !kept.contains(&banned.to_string()),
            "白名单外的 {banned} 必须不下发: {kept:?}"
        );
    }

    // ② 执行侧：同一个判据必须拒绝名单外的调用，且**说清是哪一层拦的**
    //    （「模式不让用」与「你这种子代理类型不让用」的下一步动作完全不同）
    let p = crate::tools::pipeline::Pipeline::new(
        &cwd,
        &crate::run_mode::RunMode::Default,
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
    let plan =
        crate::tools::pipeline::Pipeline::new(&cwd, &crate::run_mode::RunMode::Plan, Some(&limit));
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
    assert!(crate::agents::render_agent_file("x", "d", "", &[], "   ", 1024).is_ok());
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

/// 非法类型名与不存在的 cwd 必须在**做任何文件操作之前**被拒。
#[test]
fn 非法名与不存在的目录被拒且不落盘() {
    assert!(crate::agents::valid_name("ok-name_1.x"));
    for bad in ["../evil", "..\\evil", "a b", "", &"x".repeat(65)] {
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

/// 内置四类**不得经 API 被改写**：`PUT /api/agents/<内置名>` 必须 400，且**不得落盘**。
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
        crate::agents::BUILTIN_RESEARCH,
        crate::agents::BUILTIN_PLAN,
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
        let t = resolve_target(raw, Some(&cwd)).unwrap();
        assert_eq!(t, Target::Project(cwd.clone()), "缺省必须落到项目级");
        assert_eq!(t.source_label(), "workspace");
    }
    assert!(resolve_target(None, None).is_err(), "项目级缺 cwd 必须拒");
    let t = resolve_target(Some("global"), None).unwrap();
    assert_eq!(t, Target::Global);
    assert_eq!(t.source_label(), "global");
    let e = resolve_target(Some("workspace"), Some(&cwd)).unwrap_err();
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

/// 工具建议的校验必须与模式侧**同口径**：`mcp__<server>__*` 通配两处都收，
/// `read_*` / 纯 `*` / 中间星号两处都拒。
///
/// 反向对照：把 `is_external_wildcard` 改成恒 `true`，「内置开通配必须拒」那组即红。
#[test]
fn 工具建议的通配项与模式同口径() {
    for ok in [
        "read_file",
        "search_code",
        "mcp__github__list_issues",
        "mcp__github__*",
        "ex__demo__*",
        "mcp__*",
        "ex__*",
    ] {
        assert!(
            validate_tools(&[ok.to_string()]).is_ok(),
            "应当接受的工具名被拒: {ok}"
        );
    }
    for bad in ["read_*", "*", "mcp__*__x", "unknown__*", "no_such_tool", ""] {
        assert!(
            validate_tools(&[bad.to_string()]).is_err(),
            "应当拒绝的工具名被放行: {bad}"
        );
    }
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
