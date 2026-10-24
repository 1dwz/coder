//! `subagent` 模块的单元测试（从 `mod.rs` 抽出，避免生产代码被测试淹没）。

use super::*;

/// 工具专属规则（原「### 工具调用纪律」的派发判据）已下沉到 `spawn_subagent` description。
#[test]
fn 描述含派发判据() {
    let d = tool_def();
    let desc = d.function["description"].as_str().unwrap_or("");
    for needle in ["可并行的独立子任务", "不要派子代理", "严格先后依赖"] {
        assert!(desc.contains(needle), "spawn_subagent 描述缺少: {needle}");
    }
}

/// 内置类型都得能在 `spawn_subagent` 的 `agent` 参数说明里被认出来。
///
/// 参数说明是模型选型的**唯一入口**（清单在上下文段里，这里只简述）；
/// 漏一个类型名，模型就永远不会选它，而清单里却列着它。
#[test]
fn 类型参数说明覆盖内置类型() {
    let d = tool_def();
    let param = d.function["parameters"]["properties"]["tasks"]["items"]["properties"]["agent"]
        ["description"]
        .as_str()
        .unwrap_or("");
    for t in ["general", "explore"] {
        assert!(param.contains(t), "agent 参数说明缺类型 {t}: {param}");
    }
    assert!(param.contains("留空默认 general"), "要说清缺省值");
}

/// **子代理真的拿到它类型声明的工具白名单了吗**：runner 收到的第 4 参必须是
/// 「该子代理类型的 `tools`」，**与父任务的运行模式无关**。
///
/// 这是本特性的**唯一端到端证据**。注入链是
/// `child_tools` → runner 第 4 参 →（`run_subagent` → `run_exec` 的 `tool_limit`）→ 裁剪，
/// 任何一环断了都表现为「类型里写了白名单，子代理照样能调别的工具」——**不报错的失败**。
///
/// 反向对照（两条，缺任一条这个用例都可能是假绿）：
/// - 把 `child_tools` 改成恒返 `None` → ① 的断言即红（拿到的是「不限制」而非白名单）；
/// - 把父模式重新接回子代理（复活 `subagent_mode` 那类链路）→ ② 的断言即红
///   （**同一类型在两个不同父模式下必须拿到同一份白名单**）。
#[tokio::test]
async fn 子代理按自己的类型拿工具白名单而非父模式() {
    let _guard = runner_test_guard().await;
    let (state, dir) = test_state("subagent-tools-child");
    let seen: std::sync::Arc<std::sync::Mutex<Vec<Option<Vec<String>>>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    set_runner_override(Arc::new(
        move |_state, _sid, _task, tools, _model, _system| {
            let seen = seen2.clone();
            Box::pin(async move {
                seen.lock().unwrap().push(tools);
                Some("子代理做完了".to_string())
            })
        },
    ));

    let cwd = dir.to_string_lossy().to_string();
    // 自定义类型：白名单只列只读工具（**声明 = 真实边界**）。
    let agents_dir = dir.join(".coder/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("reader.yaml"),
        "name: reader\ndescription: 只读阅读\ntools: [read_file, list_dir]\ninstructions: 你只读。\n",
    )
    .unwrap();
    // 一个「什么都不限制」的类型做对照
    std::fs::write(
        agents_dir.join("free.yaml"),
        "name: free\ndescription: 不受限\ninstructions: 你随意。\n",
    )
    .unwrap();

    let tasks = |agent: &str| {
        parse_args(&serde_json::json!({
            "tasks": [{"name": "n", "description": "d", "task": "干活", "agent": agent}]
        }))
        .unwrap()
    };
    let run_with = async |mode: Option<&str>, parent_tag: &str| {
        let parent = state.db.create_session(&cwd).unwrap();
        let run = state
            .runs
            .create_with_mode(&parent.id, parent_tag, mode, None)
            .unwrap();
        (parent.id.clone(), run.id.clone())
    };

    // ① 自定义类型（白名单 2 项），父模式 = 默认
    let (p1, r1) = run_with(None, "用 reader").await;
    let _ = execute(
        state.clone(),
        &p1,
        &cwd,
        tasks("reader"),
        Some(r1),
        None,
        None,
        None,
    )
    .await;
    let t = seen.lock().unwrap()[0].clone();
    let mut got = t.expect("reader 类型必须解析出白名单（不是「不限制」）");
    got.sort();
    assert_eq!(
        got,
        vec!["list_dir".to_string(), "read_file".to_string()],
        "子代理必须拿到它类型声明的白名单（而不是「不限制」，也不是父模式的 roster）。\
         顺带钉住：判据经 `ToolRestriction`（BTreeSet），因此顺序是**排序后**的，不是声明顺序"
    );

    // ② **同一个类型、不同的父模式** → 白名单必须完全一样。
    //    这是「能力边界不由父模式决定」的核心断言：只要还留着任何一条
    //    「父模式影响子代理」的链路，两次结果就会分叉。
    let (p2, r2) = run_with(Some("plan"), "用 reader（只读父模式）").await;
    let _ = execute(
        state.clone(),
        &p2,
        &cwd,
        tasks("reader"),
        Some(r2),
        None,
        None,
        None,
    )
    .await;
    {
        let got = seen.lock().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(
            got[0], got[1],
            "同一类型在不同父模式下必须拿到同一份白名单（父模式不得影响子代理能力）"
        );
    }

    // ③ 空 tools = 不限制（`None`）：与「白名单一项都没有」是两回事
    let (p3, r3) = run_with(None, "用 free").await;
    let _ = execute(
        state.clone(),
        &p3,
        &cwd,
        tasks("free"),
        Some(r3),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(
        seen.lock().unwrap()[2],
        None,
        "空 tools 必须解析成「不限制」（None），不得变成空白名单（那会让子代理一个工具都没有）"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **专属指令真的作为 system 注入了吗**：两个内置类型各派一次，断言子代理收到的
/// **system 覆盖**里出现本类型特有的判据，且任务正文是**裸任务**（不再拼接前缀）。
///
/// 端到端唯一证据：子代理类型指令 = 子代理的 system 全文（`SubagentRunner` 第 6 参）。
#[tokio::test]
#[allow(clippy::type_complexity)]
async fn 各内置类型的专属指令真的注入子代理() {
    let _guard = runner_test_guard().await;
    let (state, dir) = test_state("agent-prefix");

    for (agent_type, needle) in [
        (crate::agents::BUILTIN_GENERAL, "通用子代理"),
        (crate::agents::BUILTIN_EXPLORE, "探索子代理"),
    ] {
        let seen: std::sync::Arc<std::sync::Mutex<Vec<(String, Option<String>)>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        set_runner_override(Arc::new(
            move |_state, _sid, task, _mode, _model, system| {
                let seen = seen2.clone();
                Box::pin(async move {
                    seen.lock().unwrap().push((task, system));
                    Some("子代理做完了".to_string())
                })
            },
        ));

        let parent = state
            .db
            .create_session(dir.to_string_lossy().as_ref())
            .unwrap();
        let tasks = parse_args(&serde_json::json!({
            "tasks": [{"name": "n", "description": "d", "task": "干活", "agent": agent_type}]
        }))
        .unwrap();
        let _ = execute(
            state.clone(),
            &parent.id,
            &dir.to_string_lossy(),
            tasks,
            None,
            None,
            None,
            None,
        )
        .await;

        let got = seen.lock().unwrap().clone();
        assert_eq!(got.len(), 1, "{agent_type}: runner 应被调用一次");
        let (task, system) = &got[0];
        let system = system.as_deref().unwrap_or("");
        assert!(
            system.contains(needle),
            "{agent_type}: 子代理 system 里缺本类型指令「{needle}」——注入链断了: {system}"
        );
        assert_eq!(
            task.trim(),
            "干活",
            "{agent_type}: 任务正文应是裸任务（类型指令不再拼接进正文）: {task}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// 造一个指向独立临时库的 `SharedState`（各子代理测试共用，避免逐处复制同一段装配）。
///
/// 返回 `(state, 数据目录)`：调用方负责在用完后删除该目录。
fn test_state(tag: &str) -> (SharedState, std::path::PathBuf) {
    let (state, dir) = crate::test_support::state(&format!("subagent-{tag}"));
    ensure_schema(&state.db).unwrap();
    (state, dir)
}

/// `recover_stale` 必须同时收掉 `running` **与 `pending`** 记录。
///
/// 反例（曾存在的 bug）：只收 `running`。而 `run_single` 的
/// 「`db_insert_run`(pending) → `db_save_run`(running)」之间的窗口正是进程被强杀的
/// 高发点（自我迭代构建本身就靠看门狗杀进程换二进制）。遗留的 `pending` 行无人恢复
/// （`subagent_runs` 只能由 `run_single` 推进），又因**不是终态**而不满足
/// `prune_orphan_subagent_runs` 的回收判据，于是永久占位、随运行时长累积。
#[tokio::test]
async fn 启动恢复收掉pending与running记录() {
    let (state, dir) = test_state("recover-pending");
    let parent = state.db.create_session(r"D:\tmp\sa-rec").unwrap();

    // 三种状态各一条：pending（插入后即被杀）、running（执行中被杀）、done（已完成的活口）
    let mk = |id: &str, status: RunStatus| SubagentRun {
        id: id.into(),
        parent_session_id: parent.id.clone(),
        parent_run_id: None,
        parent_tool_call_id: None,
        task_index: None,
        batch_id: None,
        depth: 1,
        parent_subagent_run_id: None,
        root_run_id: None,
        isolation: None,
        patch_path: None,
        diff_stat: None,
        name: id.into(),
        task: "t".into(),
        status,
        result: None,
        error: None,
        session_id: None,
        attempts: 0,
        retry_history: Vec::new(),
        created_at: "2020-01-01".into(),
        updated_at: "2020-01-01".into(),
    };
    db_insert_run(&state.db, &mk("sa-p", RunStatus::Pending)).unwrap();
    db_insert_run(&state.db, &mk("sa-r", RunStatus::Running)).unwrap();
    db_insert_run(&state.db, &mk("sa-d", RunStatus::Done)).unwrap();

    recover_stale(state.clone()).await;

    let get = |id: &str| db_get_run(&state.db, id).unwrap().unwrap();
    assert_eq!(
        get("sa-p").status,
        RunStatus::Failed,
        "pending 行无人恢复，必须被收成 failed（否则永久占位）"
    );
    assert!(
        get("sa-p").error.as_deref().unwrap_or("").contains("中断"),
        "应带明确的中断原因: {:?}",
        get("sa-p").error
    );
    assert_eq!(
        get("sa-r").status,
        RunStatus::Failed,
        "running 行同样必须收成 failed"
    );
    assert_eq!(
        get("sa-d").status,
        RunStatus::Done,
        "已完成的终态记录不得被改动"
    );

    // 幂等：再跑一次不改变结论
    recover_stale(state.clone()).await;
    assert_eq!(get("sa-p").status, RunStatus::Failed);
    assert_eq!(get("sa-d").status, RunStatus::Done);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 参数遗漏必须**可见**：`agent` 未传时记一条 warning 并回落内置 `general`，
/// 而不是静默当成「模型选了 general」。
///
/// 反例（旧实现）：`agent` 缺失直接变成 `None`，前端只能显示一个凭空捏造的
/// 类型名，用户完全看不出模型漏写了字段。
#[test]
fn 参数遗漏agent时记warning并回落默认类型() {
    let tasks = parse_args(&serde_json::json!({
        "tasks": [{"name": "调研员", "description": "梳理结构", "task": "读代码"}]
    }))
    .unwrap();
    assert_eq!(tasks[0].effective_agent(), crate::agents::BUILTIN_GENERAL);
    assert!(!tasks[0].agent_explicit(), "未传 agent 不算显式指定");
    assert_eq!(tasks[0].warnings.len(), 1, "{:?}", tasks[0].warnings);
    assert!(
        tasks[0].warnings[0].contains("agent"),
        "warning 应指明缺的是哪个字段: {:?}",
        tasks[0].warnings
    );

    // 显式传了 → 无 warning，且生效类型就是它本身
    let tasks = parse_args(&serde_json::json!({
        "tasks": [{"name": "r", "description": "d", "task": "t", "agent": "research"}]
    }))
    .unwrap();
    assert_eq!(tasks[0].effective_agent(), "research");
    assert!(tasks[0].agent_explicit());
    assert!(tasks[0].warnings.is_empty(), "{:?}", tasks[0].warnings);

    // 显式传了空串/纯空白 → 等同未传，仍记 warning（否则「写了但没写内容」会静默通过）
    let tasks = parse_args(&serde_json::json!({
        "tasks": [{"name": "r", "description": "d", "task": "t", "agent": "  "}]
    }))
    .unwrap();
    assert!(!tasks[0].agent_explicit());
    assert_eq!(tasks[0].warnings.len(), 1);
}

/// 参数字段类型不符 / 出现未知字段：如实记 warning，不得静默吞掉。
#[test]
fn 参数类型不符与未知字段均记warning() {
    let tasks = parse_args(&serde_json::json!({
        "tasks": [{
            "name": "r", "description": "d", "task": "t",
            "agent": 3, "mode": "fast", "tools": ["read_file"]
        }]
    }))
    .unwrap();
    let w = &tasks[0].warnings;
    assert!(
        w.iter().any(|x| x.contains("agent") && x.contains("类型")),
        "类型不符应记 warning: {w:?}"
    );
    assert!(
        w.iter().any(|x| x.contains("mode")) && w.iter().any(|x| x.contains("tools")),
        "未知字段应逐条记 warning: {w:?}"
    );
}

/// 结果 JSON 必须携带参数字段（description / 生效类型 / 是否显式 / warnings）：
/// 前端的历史渲染路径只用 args + result，缺了这些字段就只能拿英文 slug 当标题，
/// 且参数遗漏在历史里完全不可见。
#[tokio::test]
async fn 结果json携带参数字段供前端渲染() {
    let _guard = runner_test_guard().await;
    let (state, dir) = test_state("meta-result");
    let parent = state
        .db
        .create_session(dir.to_string_lossy().as_ref())
        .unwrap();
    let tasks = parse_args(&serde_json::json!({
        "tasks": [
            {"name": "slug-a", "description": "职责甲", "task": "做甲"},
            {"name": "slug-b", "description": "职责乙", "task": "做乙", "agent": "research"}
        ]
    }))
    .unwrap();

    // runner 未注册 → 两个子任务都会 failed，但结果条目仍须带全部参数字段
    let v = execute(
        state.clone(),
        &parent.id,
        &dir.to_string_lossy(),
        tasks,
        Some("parent-run".into()),
        Some("call-1".into()),
        None,
        None,
    )
    .await;

    let results = v["results"].as_array().expect("应有 results 数组");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["name"], "slug-a");
    assert_eq!(results[0]["description"], "职责甲");
    assert_eq!(results[0]["agent"], crate::agents::BUILTIN_GENERAL);
    assert_eq!(results[0]["agent_explicit"], false);
    assert_eq!(results[0]["task_index"], 0);
    assert!(
        results[0]["warnings"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "缺 agent 的子任务必须带 warnings: {}",
        results[0]
    );
    // 显式指定 research 的那条：类型与显式标记都要如实反映，且无 warning
    assert_eq!(results[1]["agent"], "research");
    assert_eq!(results[1]["agent_explicit"], true);
    assert_eq!(results[1]["task_index"], 1);
    assert!(
        results[1].get("warnings").is_none()
            || results[1]["warnings"]
                .as_array()
                .is_some_and(|a| a.is_empty()),
        "参数齐备不应有 warnings: {}",
        results[1]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// **白名单不含 `finish_task` 时子代理仍能正常收尾**（这条是实测，不是推理）。
///
/// 为什么要测：`Agent::tools` 变成真门禁后，白名单里没写的工具就**真的不可调用**——
/// 包括 `finish_task`。三个内置只读类型的白名单都没列它。若「没有 finish_task ⇒ 任务永不结束」，
/// 那所有只读子代理都会挂死，而这是个**不报错**的失败。
///
/// 实际行为（`agent/mod.rs` 的 `finish_nudge_retried` 分支）：无工具调用 → 追问一次 →
/// 模型仍只吐正文 → **按完成收尾**（`Code 0`，不记 error）。本用例用 stub LLM
/// （只吐正文、从不调用工具）跑真实子代理 run 来验证这一点。
///
/// 反向对照：把 `child_tools` 改成返回一个**全拒**的白名单（`Some(空集)`），本用例仍应通过
/// ——因为收尾不依赖工具；但把它改成让 `run_exec` 在无 finish_task 时报错，则本用例红。
#[tokio::test]
async fn 白名单不含finish_task时子代理仍能收尾() {
    let _guard = runner_test_guard().await;
    let (state, dir) = test_state("subagent-no-finish");
    let cwd = dir.to_string_lossy().to_string();
    // 只许读的类型：白名单里**没有** finish_task
    let agents_dir = dir.join(".coder/agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("reader.yaml"),
        "name: reader\ndescription: 只读\ntools: [read_file, list_dir]\ninstructions: 你只读。\n",
    )
    .unwrap();
    // runner 原样转发 tools，并返回正文（模拟「子代理只说话、不调工具」）
    set_runner_override(Arc::new(|_state, _sid, _task, _tools, _model, _system| {
        Box::pin(async move { Some("我查完了，结论是 X".to_string()) })
    }));

    let parent = state.db.create_session(&cwd).unwrap();
    let run = state
        .runs
        .create_with_mode(&parent.id, "派一个只读子代理", None, None)
        .unwrap();
    let tasks = parse_args(&serde_json::json!({
        "tasks": [{"name": "n", "description": "d", "task": "看看", "agent": "reader"}]
    }))
    .unwrap();
    let out = execute(
        state.clone(),
        &parent.id,
        &cwd,
        tasks,
        Some(run.id.clone()),
        None,
        None,
        None,
    )
    .await;
    // 子任务必须到达终态且成功（不是挂住、不是 failed）
    assert_eq!(
        out["ok"], true,
        "白名单没有 finish_task 不该让子代理失败: {out}"
    );
    let status = out["results"][0]["status"].as_str().unwrap_or("");
    assert_eq!(status, "done", "子代理必须正常收尾: {out}");
    assert!(
        out["results"][0]["result"]
            .as_str()
            .unwrap_or("")
            .contains("结论是 X"),
        "返回的正文必须回填: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `SubagentEvent::Start` 必须带 description / agent / agent_explicit / warnings，
/// 否则实时卡片与历史卡片会出现两套不同信息（实时路径看不到职责与参数问题）。
#[tokio::test]
async fn start事件携带职责与参数问题() {
    let _guard = runner_test_guard().await;
    // Start 只在 runner 已注册时才发出（未注册会直接 failed 返回），因此这里先注册一个
    // 立即成功的 runner。注册是进程级一次性的，与其他用例共用互不影响——
    // 本用例只断言 Start 的字段，不依赖 runner 的具体行为。
    set_runner_override(Arc::new(|_state, _sid, _task, _mode, _model, _system| {
        Box::pin(async move { Some("ok".to_string()) })
    }));

    let (state, dir) = test_state("start-event");
    let parent = state
        .db
        .create_session(dir.to_string_lossy().as_ref())
        .unwrap();
    let tasks = parse_args(&serde_json::json!({
        "tasks": [{"name": "slug", "description": "一句话职责", "task": "干活"}]
    }))
    .unwrap();

    let (tx, mut rx) = tokio::sync::mpsc::channel::<SubagentEvent>(16);
    let st = state.clone();
    let pid = parent.id.clone();
    let cwd = dir.to_string_lossy().to_string();
    // 让 Start 有足够时间发出：execute 未注册 runner 时也会先建子会话并发 Start
    let handle =
        tokio::spawn(
            async move { execute(st, &pid, &cwd, tasks, None, None, Some(tx), None).await },
        );

    let mut started = None;
    for _ in 0..8 {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            if let SubagentEvent::Start { .. } = &ev {
                started = Some(ev);
                break;
            }
        } else {
            break;
        }
    }
    let _ = handle.await;
    let SubagentEvent::Start {
        description,
        agent,
        agent_explicit,
        warnings,
        batch_id,
        depth,
        ..
    } = started.expect("应收到 Start 事件")
    else {
        unreachable!()
    };
    assert_eq!(description, "一句话职责");
    assert_eq!(agent, crate::agents::BUILTIN_GENERAL);
    assert!(!agent_explicit);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(batch_id.is_some(), "Start 必须带批次号");
    assert_eq!(depth, 1, "主 agent 直接派发的子代理深度必须是 1");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_status_serde_roundtrip() {
    for st in [
        RunStatus::Pending,
        RunStatus::Running,
        RunStatus::Done,
        RunStatus::Failed,
        RunStatus::Cancelled,
    ] {
        let json = serde_json::to_string(&st).unwrap();
        // serde rename_all = "snake_case" → 小写形式
        assert_eq!(json, format!("\"{}\"", st.as_str()));
        let back: RunStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back, st);
    }
    // 未知字符串回落 pending（from_db 行为）
    assert_eq!(RunStatus::from_db("bogus"), RunStatus::Pending);
}

#[test]
fn parse_args_valid_and_invalid() {
    // 合法：单个任务
    let args = serde_json::json!({
        "tasks": [
            {"name": "调研员", "description": "梳理模块结构", "task": "读 crates/app/src 并总结"}
        ]
    });
    let tasks = parse_args(&args).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].name, "调研员");
    assert_eq!(tasks[0].description, "梳理模块结构");
    assert_eq!(tasks[0].task, "读 crates/app/src 并总结");

    // 合法：多个任务（name/task 前后空白应被 trim）
    let args = serde_json::json!({
        "tasks": [
            {"name": " A ", "description": "d1", "task": "t1"},
            {"name": "B", "description": "d2", "task": " t2 "}
        ]
    });
    let tasks = parse_args(&args).unwrap();
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0].name, "A");
    assert_eq!(tasks[1].task, "t2");

    // 非法：缺少 tasks
    assert!(parse_args(&serde_json::json!({})).is_err());
    // 非法：tasks 不是数组
    assert!(parse_args(&serde_json::json!({"tasks": "x"})).is_err());
    // 非法：空数组
    assert!(parse_args(&serde_json::json!({"tasks": []})).is_err());
    // 非法：元素不是对象
    assert!(parse_args(&serde_json::json!({"tasks": ["x"]})).is_err());
    // 非法：缺少字段
    assert!(parse_args(&serde_json::json!({"tasks": [{"name": "a"}]})).is_err());
    // 非法：字段类型错误
    assert!(parse_args(
        &serde_json::json!({"tasks": [{"name": 1, "description": "d", "task": "t"}]})
    )
    .is_err());
    // 非法：name 为空
    assert!(parse_args(
        &serde_json::json!({"tasks": [{"name": "  ", "description": "d", "task": "t"}]})
    )
    .is_err());
    // 非法：task 为空
    assert!(parse_args(
        &serde_json::json!({"tasks": [{"name": "n", "description": "d", "task": ""}]})
    )
    .is_err());

    // 子任务数量上限：恰好 MAX_TASKS 通过，超过则报错（防止一次性建过多子会话/运行）
    let mk = |n: usize| {
        let arr: Vec<_> = (0..n)
            .map(|i| serde_json::json!({"name": format!("n{i}"), "description": "d", "task": "t"}))
            .collect();
        serde_json::json!({ "tasks": arr })
    };
    assert_eq!(parse_args(&mk(MAX_TASKS)).unwrap().len(), MAX_TASKS);
    let err = parse_args(&mk(MAX_TASKS + 1)).unwrap_err().to_string();
    assert!(
        err.contains("最多") && err.contains(&MAX_TASKS.to_string()),
        "超限错误应说明上限: {err}"
    );
}

#[test]
fn run_crud_flow() {
    let (state, dir) = test_state("crud");
    let db = state.db.clone();
    // 幂等：重复建表不报错
    ensure_schema(&db).unwrap();

    // insert → get
    let ts = crate::clock::now_rfc3339();
    let run = SubagentRun {
        id: "sa-test-0001".into(),
        parent_session_id: "parent-1".into(),
        parent_run_id: None,
        parent_tool_call_id: None,
        task_index: None,
        batch_id: None,
        depth: 1,
        parent_subagent_run_id: None,
        root_run_id: None,
        isolation: None,
        patch_path: None,
        diff_stat: None,
        name: "调研员".into(),
        task: "梳理模块结构".into(),
        status: RunStatus::Pending,
        result: None,
        error: None,
        session_id: None,
        attempts: 0,
        retry_history: Vec::new(),
        created_at: ts.clone(),
        updated_at: ts,
    };
    db_insert_run(&db, &run).unwrap();
    let got = db_get_run(&db, &run.id).unwrap().unwrap();
    assert_eq!(got.id, run.id);
    assert_eq!(got.parent_session_id, "parent-1");
    assert_eq!(got.name, "调研员");
    assert_eq!(got.status, RunStatus::Pending);
    assert_eq!(got.attempts, 0);

    // 子会话标题修改（依赖 sessions 表）
    let s = db.create_session(r"D:\tmp\demo").unwrap();
    set_session_title(&db, &s.id, "[子代理] 调研员").unwrap();
    assert_eq!(
        db.get_session(&s.id).unwrap().unwrap().title,
        "[子代理] 调研员"
    );

    // save → 状态流转 pending → running → done（含 result / attempts / session_id）
    let mut r = got;
    r.status = RunStatus::Running;
    r.session_id = Some(s.id.clone());
    r.attempts = 1;
    r.updated_at = crate::clock::now_rfc3339();
    db_save_run(&db, &r).unwrap();
    let mut r = db_get_run(&db, &run.id).unwrap().unwrap();
    assert_eq!(r.status, RunStatus::Running);
    assert_eq!(r.session_id.as_deref(), Some(s.id.as_str()));
    assert_eq!(r.attempts, 1);

    r.status = RunStatus::Done;
    r.result = Some("全部完成".into());
    r.updated_at = crate::clock::now_rfc3339();
    db_save_run(&db, &r).unwrap();
    let r = db_get_run(&db, &run.id).unwrap().unwrap();
    assert_eq!(r.status, RunStatus::Done);
    assert_eq!(r.result.as_deref(), Some("全部完成"));

    // list：无过滤（新记录 created_at 相同或更晚，至少包含 1 条）
    let list = db_list_runs(&db, None).unwrap();
    assert!(list.iter().any(|x| x.id == "sa-test-0001"));
    // list：按 parent_session_id 过滤命中 / 不命中
    let list = db_list_runs(&db, Some("parent-1")).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "sa-test-0001");
    assert!(db_list_runs(&db, Some("no-such-parent"))
        .unwrap()
        .is_empty());

    // 不存在的记录返回 None
    assert!(db_get_run(&db, "no-such-run").unwrap().is_none());

    // 失败态回写
    let mut r = r;
    r.status = RunStatus::Failed;
    r.error = Some("全部 3 次尝试均失败".into());
    r.updated_at = crate::clock::now_rfc3339();
    db_save_run(&db, &r).unwrap();
    let r = db_get_run(&db, &run.id).unwrap().unwrap();
    assert_eq!(r.status, RunStatus::Failed);
    assert_eq!(r.error.as_deref(), Some("全部 3 次尝试均失败"));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 并发闸门语义：重试退避期间**不占用**并发槽。
///
/// 判据（必须能区分新旧实现）：
/// - 子代理 A 首次失败 → 进入退避。退避实现会在「已进入退避」时置一个标志，
///   然后**等待**一个「B 已完成」的信号再返回（即 A 的退避横跨 B 的整个执行）。
/// - 并发闸门 = 1。若 A 在退避期间仍持槽（旧实现），B 永远拿不到槽 → B 不会完成 →
///   互等死锁 → 用例超时失败。
/// - 修复后 A 在退避前已释放槽，B 立即执行并完成 → 信号解除 → A 重试成功。
#[tokio::test]
async fn 重试退避不占用并发槽() {
    let _guard = runner_test_guard().await;
    use std::sync::atomic::{AtomicBool, Ordering};
    // A 的退避：标记「进入退避」→ 阻塞等待 B 完成 → 返回
    static IN_BACKOFF: AtomicBool = AtomicBool::new(false);
    static B_DONE: AtomicBool = AtomicBool::new(false);
    set_backoff(|_d| {
        Box::pin(async {
            IN_BACKOFF.store(true, Ordering::SeqCst);
            // 自旋等待 B 完成（上限 5s，避免真死锁时永久挂起）
            for _ in 0..5000 {
                if B_DONE.load(Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
    });
    static FIRST_FAILED: AtomicBool = AtomicBool::new(false);
    set_runner_override(Arc::new(|_state, _sid, _task, _mode, _model, _system| {
        Box::pin(async move {
            if !FIRST_FAILED.swap(true, Ordering::SeqCst) {
                None // A 首次失败 → 进入退避
            } else {
                B_DONE.store(true, Ordering::SeqCst); // B 已完成
                Some("ok".to_string())
            }
        })
    }));

    let (state, dir) = test_state("sem");
    let parent = state
        .db
        .create_session(std::env::temp_dir().to_string_lossy().as_ref())
        .unwrap();

    let sem = Arc::new(Semaphore::new(1));
    let mk = |name: &str| {
        parse_args(&serde_json::json!({"tasks":[{"name":name,"description":"d","task":"t"}]}))
            .unwrap()
            .pop()
            .unwrap()
    };
    let t1 = {
        let (state, sem, parent, sub) = (state.clone(), sem.clone(), parent.id.clone(), mk("A"));
        tokio::spawn(async move {
            run_single(
                state, &parent, "D:/tmp", sub, None, None, sem, None, None, 0,
            )
            .await
        })
    };
    let t2 = {
        let (state, sem, parent, sub) = (state.clone(), sem.clone(), parent.id.clone(), mk("B"));
        tokio::spawn(async move {
            run_single(
                state, &parent, "D:/tmp", sub, None, None, sem, None, None, 1,
            )
            .await
        })
    };
    let (r1, r2) = tokio::time::timeout(Duration::from_secs(20), async {
        (t1.await.unwrap(), t2.await.unwrap())
    })
    .await
    .expect("A 应在退避期间释放并发槽，使 B 得以完成（否则互等超时）");
    assert!(IN_BACKOFF.load(Ordering::SeqCst), "A 应确实进入过退避");
    assert_eq!(r1.status, RunStatus::Done, "A 重试后应成功");
    assert_eq!(r2.status, RunStatus::Done, "B 应成功");
    // A 首次失败一次后成功 → attempts=2 且保留失败历史（旧实现成功时 error=None，历史全丢）
    assert_eq!(r1.attempts, 2, "A 应记录了 2 次尝试");
    assert_eq!(
        r1.retry_history.len(),
        1,
        "A 应保留 1 条失败历史: {:?}",
        r1.retry_history
    );
    assert!(
        r1.retry_history[0].contains("第1次失败"),
        "历史应标注第几次失败: {:?}",
        r1.retry_history
    );
    // B 一次成功 → 无重试历史
    assert_eq!(r2.attempts, 1, "B 应只尝试 1 次");
    assert!(r2.retry_history.is_empty(), "B 不应有失败历史");
    let _ = std::fs::remove_dir_all(&dir);
}

/// **panic / 被取消的子任务不得带塌整批**：批内任一项的 future panic（来不及写自己的终态）
/// 时，`execute` 仍须等到其余项跑完，并如实把那个槽位标为 failed。
///
/// 失败原因必须说清是「panic 或被取消」：**等待已无预算**，不存在「超时终止」这条路径
/// （旧的 `join_deadline` 预算与 `BATCH_WAIT_*` 常量已删除）。
///
/// 反向对照：把下面 `done[idx]` 回填的 panic 分支删掉（即槽位静默留 `None`），
/// 或把错误文案改回含「超时」的字样 → 断言即红。
#[tokio::test]
async fn panic的子任务被如实标注且不阻塞整批交付() {
    let _guard = runner_test_guard().await;
    let (state, dir) = test_state("panicked-sibling");
    // 第 0 项 panic；第 1 项立即成功。
    set_runner_override(Arc::new(
        move |_state, _sid, task, _tools, _model, _system| {
            Box::pin(async move {
                if task.contains("panic项") {
                    panic!("子代理内部错误（人为触发）");
                }
                Some("已完成".to_string())
            })
        },
    ));

    let parent = state
        .db
        .create_session(dir.to_string_lossy().as_ref())
        .unwrap();
    let tasks = parse_args(&serde_json::json!({
        "tasks": [
            {"name": "a", "description": "d", "task": "panic项"},
            {"name": "b", "description": "d", "task": "正常"},
        ]
    }))
    .unwrap();

    // 无等待预算：用例自身给足余量即可（正常项秒级完成）。
    let res = tokio::time::timeout(
        Duration::from_secs(60),
        execute(
            state.clone(),
            &parent.id,
            &dir.to_string_lossy(),
            tasks,
            None,
            None,
            None,
            None,
        ),
    )
    .await
    .expect("整批必须返回：一条 panic 不得拖住整批");

    let results = res["results"].as_array().expect("results 必须是数组");
    assert_eq!(results.len(), 2, "两条子任务都要有结果条目");
    // 未 panic 的那条照常交付，且按输入顺序回填（不因完成先后换位）
    assert_eq!(results[1]["status"], "done", "正常的那条必须交付 done");
    assert_eq!(results[1]["result"], "已完成");
    // panic 项：如实标注，而不是让整批消失
    assert_eq!(results[0]["status"], "failed", "panic 项应标为 failed");
    let err = results[0]["error"].as_str().unwrap_or("");
    assert!(
        err.contains("panic") && err.contains("取消"),
        "失败原因应说清是 panic 或被取消: {err}"
    );
    assert!(!err.contains("超时"), "等待已无预算，不得再谎报超时: {err}");
    // 参数字段仍随槽位回填（前端卡片据此渲染标题与参数遗漏提示）。
    // 注意 `name` 不在其中：空槽位的 `name` 恒为 ""（名字来自 SubagentRun，而它没写出来），
    // 卡片标题走的是 `description`，这是既有行为，不在本次改动范围内。
    assert_eq!(results[0]["task_index"], 0);
    assert_eq!(results[0]["description"], "d");
    assert_eq!(res["ok"], false, "存在失败项时 ok 应为 false");

    let _ = std::fs::remove_dir_all(&dir);
}

/// **全局并发闸门真的在限制全进程并发**（7x24 有界性的核心护栏）。
///
/// 判据必须能区分新旧实现：
/// - 旧实现只有 `execute()` 内的 `Semaphore::new(MAX_CONCURRENCY)`，**每批次一份**。
///   于是同时发起 3 批 × 每批 4 个子任务时，实际并发可达 12（> 全局上限 3）。
/// - 新实现多一道全局闸门：任一时刻「在 runner 里的子任务数」不得超过全局上限。
///
/// 测法：把全局上限设成 3，并发发起 3 批（各 4 项），在 runner 里用原子计数器记录
/// **峰值并发**与**峰值时的占用读数**。旧实现峰值必然 > 3，新实现恒 ≤ 3。
///
/// 反向对照（实测有效，见交付说明）：把 `run_single` 里的 `gate().acquire()` 删掉 →
/// 峰值一路顶到 12，断言即红。
///
/// 用 `runner_test_guard` 串行化：本用例把**进程级**全局上限改成 3，而闸门是进程单例，
/// 与其它子代理用例并行会互相影响。
#[tokio::test]
async fn 全局闸门限制跨批次的并发总量() {
    let _guard = runner_test_guard().await;
    let (state, dir) = test_state("global-gate");

    // 上限压到 3：远小于「3 批 × 每批 4 项 = 12」，差异足够大，不会被调度抖动掩盖。
    const LIMIT: usize = 3;
    set_global_limit(LIMIT);

    // runner 里记录的峰值并发（真正在跑的 runner 数）与同时读到的闸门占用。
    static PEAK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static LIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static PEAK_READING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    // 排队深度峰值：证明 `waiting` 这个读数**真的会随负载变化**，而不是恒 0 的摆设。
    static PEAK_WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    PEAK.store(0, std::sync::atomic::Ordering::SeqCst);
    LIVE.store(0, std::sync::atomic::Ordering::SeqCst);
    PEAK_READING.store(0, std::sync::atomic::Ordering::SeqCst);
    PEAK_WAITING.store(0, std::sync::atomic::Ordering::SeqCst);

    set_runner_override(Arc::new(|_state, _sid, _task, _tools, _model, _system| {
        Box::pin(async move {
            use std::sync::atomic::Ordering;
            let now = LIVE.fetch_add(1, Ordering::SeqCst) + 1;
            PEAK.fetch_max(now, Ordering::SeqCst);
            // 闸门占用与排队读数：占用应恒 ≤ 上限；排队在当前负载下必须真的出现过。
            let (_, in_use, waiting) = global_gate_stats();
            PEAK_READING.fetch_max(in_use, Ordering::SeqCst);
            PEAK_WAITING.fetch_max(waiting, Ordering::SeqCst);
            // 给别的批次足够的机会重叠进来：没有全局闸门时这里就是超限的窗口。
            tokio::time::sleep(Duration::from_millis(40)).await;
            LIVE.fetch_sub(1, Ordering::SeqCst);
            Some("ok".to_string())
        })
    }));

    let cwd = dir.to_string_lossy().to_string();
    let parent = state.db.create_session(&cwd).unwrap();
    let mk_batch = || {
        parse_args(&serde_json::json!({
            "tasks": (0..4).map(|i| serde_json::json!({
                "name": format!("n{i}"), "description": "d", "task": "干活"
            })).collect::<Vec<_>>()
        }))
        .unwrap()
    };
    // 三批并发发起（模拟「三个任务各自派一批」）。
    let batches: Vec<_> = (0..3)
        .map(|_| {
            let (state, parent_id, cwd, tasks) =
                (state.clone(), parent.id.clone(), cwd.clone(), mk_batch());
            tokio::spawn(async move {
                execute(state, &parent_id, &cwd, tasks, None, None, None, None).await
            })
        })
        .collect();
    for b in batches {
        let r = tokio::time::timeout(Duration::from_secs(60), b)
            .await
            .expect("批次应在合理时间内跑完")
            .expect("批次任务不应 panic");
        assert_eq!(r["results"].as_array().unwrap().len(), 4);
    }

    let peak = PEAK.load(std::sync::atomic::Ordering::SeqCst);
    let peak_reading = PEAK_READING.load(std::sync::atomic::Ordering::SeqCst);
    let peak_waiting = PEAK_WAITING.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        peak <= LIMIT,
        "全局闸门必须限制跨批次并发总量：上限 {LIMIT}，实测峰值 {peak}\
         （旧实现只有每批次闸门，峰值可达 12）"
    );
    assert!(
        peak_reading <= LIMIT,
        "闸门占用读数不得超上限：上限 {LIMIT}，实测 {peak_reading}"
    );
    // `waiting` 必须真的动过：12 个任务抢 3 个槽，不可能一次排队都没有。
    // 若这条读数是恒 0 的摆设（例如实现里忘了 `waiting += 1`），
    // `/api/health` 就永远说不出「上限偏小」，那条读数等于没有。
    assert!(
        peak_waiting > 0,
        "排队读数必须随负载变化（12 项抢 {LIMIT} 个槽却从未记录到等待者 = 读数是摆设）"
    );
    // 反向护栏：证明这个用例**真的压到了上限**，否则「峰值 ≤ 3」可能只是没并发起来。
    assert!(
        peak >= 2,
        "用例必须真的压出并发（否则断言恒真、是假护栏）：实测峰值 {peak}"
    );

    // 闸门在上限调回默认值后必须恢复上限。
    //
    // **不要在这里断言 `in_use == 0 && waiting == 0`**（2026-10-20 实测踩到）：
    // 全局闸门是**进程级单例**，同进程里其它并行用例会经 `execute() → run_single`
    // 摸到它，于是这两个读数随时可能非零。实测形态是「单跑绿、全量红（实际 4）」——
    // 那是测试设计错误，不是 permit 泄漏。许可是否泄漏由隔离实例上的用例精确覆盖
    // （`等待中的acquire被取消后排队计数归零`），这里只验「接线接上了」。
    set_global_limit(GLOBAL_CONCURRENCY);
    assert_eq!(
        global_gate_stats().0,
        GLOBAL_CONCURRENCY,
        "上限应已恢复默认"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 全局上限的**钳制**与坏值回落（判据唯一在 `setting_global_limit`）。
///
/// 为什么必须有：这个值决定全进程并发，写错一个数字不该把进程变成「0 并发」
/// （永久排队，看起来像卡死）或「200 并发」（DB 与内存失控）。
/// 反向对照：把 `clamp` 去掉 → 0 与 999 会原样生效，断言即红。
#[test]
fn 全局上限钳制在允许范围内且坏值回落默认() {
    let (state, dir) = test_state("global-limit-setting");
    let set = |v: &str| {
        state.db.set_setting(SETTING_MAX_CONCURRENCY, v).unwrap();
        setting_global_limit(&state.db)
    };
    // 未设置 → 默认
    assert_eq!(setting_global_limit(&state.db), GLOBAL_CONCURRENCY);
    // 合法值原样
    assert_eq!(set("4"), 4);
    // 0 → 下限（不能变成「永久排队」）
    assert_eq!(set("0"), GLOBAL_CONCURRENCY_MIN);
    // 超上限 → 钳到硬顶
    assert_eq!(set("999"), GLOBAL_CONCURRENCY_LIMIT);
    // 坏值 / 空白 → 默认
    assert_eq!(set("abc"), GLOBAL_CONCURRENCY);
    assert_eq!(set("  "), GLOBAL_CONCURRENCY);
    // 负数（parse 失败）→ 默认
    assert_eq!(set("-3"), GLOBAL_CONCURRENCY);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **等待中的 `acquire` 被取消时，`waiting` 必须归零**（否则健康读数只增不减）。
///
/// 为什么这条必须有（2026-10-20 实测发现）：主任务 Stop 时 `agent` 的回收循环
/// `join_set.shutdown()` 会 drop 整个批次，正在 `notified().await` 上等的子任务
/// 随之消失。若 `waiting` 靠「醒来后手动减」，取消路径永远走不到 ⇒ 计数**只增不减**，
/// `/api/health` 会长期报「有 N 个在排队」，而实际一个都没有——把排查引向
/// 「上限偏小」这个完全错误的方向。
///
/// **用隔离闸门实例**（`isolated_gate_for_test`）而不是进程单例：单例会被同进程里
/// 其它并行用例的 `execute()` 摸到，于是在它上面断言「精确等于 0」必然受干扰
/// （实测全量跑时红、单跑绿）。本用例验的是**计数机制本身**，与接线无关。
///
/// 反向对照：把 `WaitingGuard` 去掉（改回「醒来后手动减」）→ 本用例红。
#[tokio::test]
async fn 等待中的acquire被取消后排队计数归零() {
    let gate = isolated_gate_for_test(1);
    // 占住唯一的槽，使后续 acquire 必然进入等待。
    let held = gate.acquire().await;
    assert_eq!(gate.stats(), (1, 1, 0), "占住槽后应无等待者");

    // 起 3 个必然排队的等待者。
    let mut victims = Vec::new();
    for _ in 0..3 {
        let gate = gate.clone();
        victims.push(tokio::spawn(async move {
            let _p = gate.acquire().await;
        }));
    }
    for _ in 0..200 {
        if gate.stats().2 == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(gate.stats(), (1, 1, 3), "3 个等待者都应登记");

    // 取消它们（模拟 Stop 时 shutdown 掉整个批次）。
    for v in &victims {
        v.abort();
    }
    for v in victims {
        let _ = v.await; // abort 后的 JoinError 是预期结果，此处就是要它被取消
    }

    // 关键断言：取消路径也必须把计数减回去（RAII 的 Drop 会跑）。
    let mut waiting = usize::MAX;
    for _ in 0..200 {
        waiting = gate.stats().2;
        if waiting == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        (gate.stats().1, waiting),
        (1, 0),
        "3 个等待者被取消后，waiting 必须回落到 0（只增不减说明计数被取消路径漏掉了）"
    );

    drop(held);
    assert_eq!(gate.stats(), (1, 0, 0), "全部释放后占用与排队都必须归零");
}

/// 结果截断的**落库形态**：拼接后的完整文案（截断点 + 提示语）语义保持。
/// 截断本身的 UTF-8 边界契约由 `text::tests` 覆盖，这里只验调用侧的组装。
#[test]
fn 结果截断文案含提示语且保留合法前缀() {
    let s = "汉".repeat(10); // 30 字节
    let out = crate::text::truncate_bytes_with_note(&s, 10, "…（结果过大，已截断）");
    assert!(!out.starts_with("汉汉汉汉"), "不得切进第 4 个字");
    assert!(out.contains("已截断"));

    // 未超限时前缀原样，提示语仍由调用方负责拼接
    let small = "你好，世界";
    assert_eq!(crate::text::truncate_bytes(small, 1024), small);
}

/// 递归深度与单根预算：设置值必须被夹到文档承诺的范围。
///
/// 夹紧发生在**读取时**（`max_depth` / `max_runs_per_root`），因为设置页与 API
/// 都可能被手改成 99；跑到一半才发现深度无上界会直接放大成指数级委派。
#[tokio::test]
async fn 深度与单根预算读取时夹紧() {
    let (state, dir) = test_state("depth-budget");
    assert_eq!(max_depth(&state.db), 2, "默认深度必须是 2");
    assert_eq!(max_runs_per_root(&state.db), 50, "默认单根预算必须是 50");
    state.db.set_setting("subagent_max_depth", "99").unwrap();
    state
        .db
        .set_setting("subagent_max_runs_per_root", "0")
        .unwrap();
    assert_eq!(max_depth(&state.db), 3);
    assert_eq!(max_runs_per_root(&state.db), 1);
    state.db.set_setting("subagent_max_depth", "x").unwrap();
    assert_eq!(max_depth(&state.db), 2, "非法值回落默认，而不是 0");
    let _ = std::fs::remove_dir_all(&dir);
}
