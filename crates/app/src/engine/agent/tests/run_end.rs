//! agent 测试分片：端到端：假 LLM 服务驱动真实 `run_chat`，验证「任务何时结束」。
//!
//! 原 `agent/tests.rs` 按关心点切出来的一片（2026-12）。**只搬位置，断言一行未改**；
//! 共享夹具住父模块（`tests.rs`），这里 `use super::*` 取到它们。
use super::*;

// ------------------------------------------------------------------
// 端到端：假 LLM 服务驱动真实 `run_chat`，验证「任务何时结束」
// ------------------------------------------------------------------
// 为什么需要这套装配：`finish_task` 改的是 `run_exec` 主循环的**终止条件**，
// 单元级断言（`last_finish_summary`）只证明「结果解析对了」，证明不了
// 「模型只吐正文时任务不会被伪装成 done」。而此前唯一跑通 `run_chat` 的用例
// 走的是未配置 LLM 的 mock 分支，根本不进循环。

/// 轮次预算提醒的注入点（Qoder `Yfo`）：原文在**发请求之前**用当前 `turnCount` 算提醒，
/// 所以第一轮（0）只发 `Zne`（`# Turn budget` 指引），第二轮（1）起发 `Kne` 读数；
/// `turnCount` 按 run 累计，绝不在每个请求里重发 `Zne`。
///
/// 为什么必须端到端：`Yfo` 的判据（`Jfo` / `getSnapshot`）在 `goal::prompt` 已有单测，
/// 但「计数加在哪个 run 上、注入落在哪条轮边界」只有真跑一次 `run_exec` 才看得见。脚本用
/// `finish_task` 收尾、目标 active 让 Stop 判定 deny：四次模型回答共用**一个** `turnCount`
/// 与一条 `messages` 历史，于是「第一轮只有指引、之后是读数」在请求体里逐条可查。
///
/// 反向对照：把 `run_loop` 里那段注入整块删掉 → 第一次请求就不带 `# Turn budget`；
/// 把 `turn_count` 换成「回答后 +1 再算」→ 第一次请求就带读数而不是指引。
#[tokio::test]
async fn 轮次预算提醒按run累计且第一轮只发指引() {
    let (state, base) = test_state("agent-turn-budget");
    // `session_with_run` 只在库里记 cwd，不建目录；工作区不存在时本轮强制只读（且会跳过
    // 一部分轮边界注入）。与其它端到端用例同口径：建一个真实目录当工作区。
    let dir = base.join("ws");
    std::fs::create_dir_all(&dir).unwrap();
    // 四轮：工具轮 → 三次收尾（每次 finish_task 触发一次 Stop 判定）。目标的 `max_turns = 3`
    // 让第三次收尾判定落在硬上限上，run 正常结束（不会被 deny 无限续跑）。
    //
    // 注意 turn budget 的档位**不**取自目标的 `max_turns`：原文那个 `maxTurns` 是 run 级
    // 「Max Turns Per Run」设置（§1.14 `Yfo` 的入参），Coder 恒为「未设置」，所以这里走
    // 缺省档位表 `[24,48,96,192,384]`。
    let stub = stub_llm(vec![
        sse_tool_call_id("call_1", "list_dir", serde_json::json!({})),
        sse_finish_task(None, "第一次收尾"),
        sse_finish_task(None, "第二次收尾"),
        sse_finish_task(None, "第三次收尾"),
    ])
    .await;
    point_at_stub(&state, &stub);
    // 档位表挂在模型配置上（Qoder：服务端按模型下发 `dynamic_turn_budget`）。
    let mut models = crate::config::settings::load_models(&state.db);
    models[0].turn_budget_limits =
        Some(crate::engine::goal::prompt::DEFAULT_TURN_BUDGET_LIMITS.to_vec());
    crate::config::settings::save_models(&state.db, &models, "stub").unwrap();
    let (sid, run_id) = session_with_run(&state, &dir, "原始任务");
    // 目标 3 轮：第三次收尾撞上限即暂停，run 就此结束。
    state
        .db
        .replace_session_goal(&sid, "把任务做完", None, 3, None)
        .unwrap();
    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    let reqs = stub.requests();
    assert_eq!(reqs.len(), 4, "工具轮 + 三次收尾，不应有额外请求");
    let text_of = |n: usize| {
        reqs[n]
            .get("messages")
            .and_then(|m| m.as_array())
            .map(|msgs| {
                msgs.iter()
                    .filter_map(|m| m.get("content").and_then(|c| c.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    };
    let first = text_of(0);
    assert!(
        first.contains("# Turn budget"),
        "turn==0 的那一轮（第一条请求）必须带 Zne 指引"
    );
    let second = text_of(1);
    assert!(
        second.contains("You have 23 turns left to complete the task."),
        "turn==1 的读数是缺省档位表首档 24 减去 1"
    );
    let third = text_of(2);
    assert!(
        third.contains("You have 22 turns left to complete the task."),
        "turn==2 的读数是 24-2；读数按 run 累计"
    );
    let fourth = text_of(3);
    assert!(
        fourth.contains("You have 21 turns left to complete the task."),
        "turn==3 的读数是 24-3"
    );
    // 指引只在第一轮出现一次：后续轮次靠 `messages` 历史带着，不重新贴一遍。
    assert_eq!(
        fourth.matches("# Turn budget").count(),
        1,
        "Zne 只在 turn==0 发一次"
    );
    // 轮次按「模型回答 + 工具」计：三次 `finish_task` 收尾 = 3 轮；工具轮本身不算。
    let goal = crate::engine::goal::manager::refresh(&state.db, &sid)
        .unwrap()
        .unwrap();
    assert_eq!(goal.turns_used, 3, "一次模型回答 + 工具 = 一轮");
    assert_eq!(
        goal.status,
        crate::platform::db::GOAL_STATUS_PAUSED,
        "第三次收尾撞上硬上限 → Stop hook 自动暂停"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端护栏：工作区存在时**不限制**——全部内置工具都下发，且真的能执行。
///
/// 与下一条（目录消失后必须拦住）成对：只测「不限制」会漏掉执行期闸门；
/// 只测「收紧」会漏掉「默认态其实是能用的」。两条一起才钉住「存在即全开、缺失即只读」这条语义。
///
/// 端到端护栏：工作区目录消失后，写类工具**既不下发，执行时也被拒绝、绝不落地执行**。
///
/// 单元测试（`tool_catalog` 的下发装配用例）证不了第二件事：执行分发
/// 只看工具名能否被分支匹配，压根不查询本轮下发了什么。少了执行期那道闸门，
/// 模型一句 `run_command` 照样能在本机执行命令。
///
/// 且**不需要重启**：下一轮就收紧下发并真的拒绝执行。
///
/// 反向也证：只读回退时 `edit_file` 同样不下发。这条是「能力门禁是否接进了主链路」
/// 的唯一证据，单元测试只能证到过滤函数本身。
///
/// 工作区存在时必须**不**受任何影响：写类工具照常下发（防止门禁误伤主路径）。
#[tokio::test]
async fn 工作区存在时照常下发写类工具() {
    let (state, dir) = test_state("plan-mode-default");
    // 本用例证的是**能力门禁**（工作区存在 ⇒ 全量下发），与任何工具开关无关。
    enable_all_tools(&dir);
    let stub = stub_llm(vec![sse_finish_task(None, "完成")]).await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "改个文件");

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    let names = tool_names_of(&stub.requests()[0]);
    for must in ["write_file", "edit_file", "run_command"] {
        assert!(
            names.iter().any(|n| n == must),
            "工作区存在时必须能用到 {must}（只读回退不得泄漏到正常路径）: {names:?}"
        );
    }
    assert!(
        !stub.contents_of(0, "user").contains("只读模式"),
        "工作区存在时不得向模型描述一个不存在的限制"
    );
    assert!(
        !stub.contents_of(0, "user").contains("工具白名单"),
        "能力未收紧时同样不得描述限制（一个字都不加）"
    );
    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 一轮只吐正文 ⇒ 不结束任务，追问一次；随后的 `finish_task` 才收尾。
///
/// 2026-11 删 summary 后：结论只存在于 `finish_task.blocks`（工具行），不再另落一条
/// assistant 气泡；对话流里的正文就是模型本轮写的那句开场白。
#[tokio::test]
async fn 只吐正文不结束_调用finish_task才收尾() {
    let (state, dir) = test_state("finish-e2e-ok");
    let stub = stub_llm(vec![
        sse_text("我先说一下思路"),
        sse_finish_task(None, "已完成：改了 a.rs 并通过测试"),
    ])
    .await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "改一个文件");

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    assert_eq!(
        stub.requests().len(),
        2,
        "第一轮只吐正文必须被追问、第二轮 finish 后立即停止"
    );
    assert!(
        stub.contents_of(1, "user").contains(FINISH_NUDGE_HINT),
        "第二次请求必须带上「未 finish」的追问"
    );
    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(after.status, "done", "finish_task 成功才应落 done");
    assert_eq!(
        outcome_event(&state, &run_id)["status"].as_str(),
        Some("done"),
        "终态摘要必须留证"
    );
    // 正文与结论分开落：正文是模型本轮写的那句，结论在 `finish_task.blocks` 里。
    // 旧实现把 summary 补成 assistant 行并声明成「结论回声」——两者都已删除。
    let msgs = state.db.list_messages(&after.session_id).unwrap();
    let plain: Vec<&str> = msgs
        .iter()
        .filter(|m| m.role == "assistant" && m.tool_calls.is_none())
        .filter_map(|m| m.content.as_deref())
        .collect();
    assert_eq!(
        plain.last().copied(),
        Some("我先说一下思路"),
        "正文原样保留：{plain:?}"
    );
    assert!(
        !plain.iter().any(|t| t.contains("已完成")),
        "结论只在 blocks 里，不得再另落一条摘要气泡：{plain:?}"
    );
    assert!(
        msgs.iter()
            .any(|m| m.role == "tool" && m.tool_name.as_deref() == Some("finish_task")),
        "finish_task 结果必须入库: {:?}",
        msgs.iter()
            .map(|m| (&m.role, &m.tool_name))
            .collect::<Vec<_>>()
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 被追问后仍只吐正文 ⇒ **按完成收尾**（不记 error）。
///
/// 为什么钉这条（2026-09-25 实测）：两条真实任务都给出过完整、正确的结论，
/// 但没调用 `finish_task`，旧行为把它们记成 `error`「模型连续两轮都没有调用 finish_task，
/// 请重试」。那不是失败：答案已经交付，「请重试」只会让人重跑一次已经成功的任务。
/// 追问本身要保留（能拉回真正只说了句开场白就停下的模型），拉不回来才按正文交付。
#[tokio::test]
async fn 追问后仍以正文收尾_按完成结束不记error() {
    let (state, dir) = test_state("finish-e2e-text-only-done");
    let stub = stub_llm(vec![sse_text("第一段说明"), sse_text("第二段说明")]).await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "再查一件事");

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    assert_eq!(
        stub.requests().len(),
        2,
        "追问只发一次，不得与模型互相空转: 请求数 {}",
        stub.requests().len()
    );
    let after = state.db.get_run(&run_id).unwrap().unwrap();
    assert_eq!(after.status, "done", "以正文交付的任务算完成，不是失败");
    assert_eq!(after.error, None, "done 不得残留失败原因");
    assert_eq!(
        outcome_event(&state, &run_id)["status"].as_str(),
        Some("done"),
        "终态摘要与 runs.status 必须一致"
    );
    // 终态交付的正文必须是**最后一轮**的结论（不是被追问前那句），并且真的落了库
    // —— 终态 run 的重型事件会被 `finish_run` 清掉，只剩 `messages` 与 outcome 摘要。
    let last_plain = state
        .db
        .list_messages(&after.session_id)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant" && m.tool_calls.is_none())
        .filter_map(|m| m.content.clone())
        .next_back()
        .unwrap_or_default();
    assert_eq!(last_plain, "第二段说明", "以正文收尾时最后一段就是交付物");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 正文里已经说过一遍的结论，不得因 summary 重复而补出第二条气泡。
#[tokio::test]
async fn 正文与摘要重复时不补第二条气泡() {
    let (state, dir) = test_state("finish-e2e-dup");
    let stub = stub_llm(vec![sse_finish_task(Some("结论是 42"), "结论是 42")]).await;
    point_at_stub(&state, &stub);
    let (_, run_id) = session_with_run(&state, &dir, "答一句话");

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    let run = state.db.get_run(&run_id).unwrap().unwrap();
    let dup = state
        .db
        .list_messages(&run.session_id)
        .unwrap()
        .iter()
        .filter(|m| m.content.as_deref() == Some("结论是 42"))
        .count();
    assert_eq!(dup, 1, "同一段结论只应出现一次: {dup}");

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **热切换**：任务运行中改会话模型，**下一个工具轮**起就用新模型——含 system 自述事实同步刷新。
///
/// 为什么必须端到端：`cfg` 与 `model_identity` 在 `run_exec` 里是**局部变量**，只有真跑一轮
/// 并且把「切模型」插进两个请求之间，才能证明轮边界真的重解析了；函数级单测只能证到解析函数本身。
///
/// 断言读的三样东西都取自**发给上游的请求体**（请求体 `model` / 每轮 system 的模型行 / 两轮 system
/// 除事实外逐字节相同），因此「界面显示新模型、任务还在用旧的」这类分叉在这一条里无处躲藏。
///
/// 反向对照：把轮边界那段重解析整块删掉（回到 run 入口解析一次），第一组断言即红。
#[tokio::test]
async fn 运行中切模型从下一个工具轮起生效() {
    let (state, dir) = test_state("model-hot-switch");
    // **必须钉住数据目录**：`build_system_text` 经 `rules::collect` → `paths::data_dir()`
    // 读的是**进程级** `CODER_DATA_DIR`。不钉的话，两轮 system 之间别的并行用例可能把
    // 那个变量临时指向它自己的目录（`pin_data_dir` 持锁期间），于是第一轮读到宿主规则、
    // 第二轮读到空目录，下面「除环境段外逐字节相同」那条断言随机变红。
    // 实测：同批用例里 `单系统覆盖…` 的持锁窗口变长后，这条稳定复现（2026-11-27）。
    let _pin = crate::test_support::pin_data_dir("model-hot-switch-data");
    // 闸门：把「第一轮请求在飞」做成确定性窗口，在其中改会话模型
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let stub = stub_llm_gated(
        vec![
            sse_tool_call_id("call_1", "list_dir", serde_json::json!({})),
            sse_finish_task(None, "换完模型继续干完了"),
        ],
        Some(gate.clone()),
        false,
    )
    .await;
    // 两个模型都指向同一个 stub（只靠请求体 `model` 与 system 自述区分）
    crate::config::settings::save_models(
        &state.db,
        &[
            crate::config::settings::ModelCfg {
                name: "旧模型".into(),
                base_url: format!("http://{}/v1", stub.addr),
                api_key: "root".into(),
                model: "old-id".into(),
                vision: false,
                ..crate::config::settings::ModelCfg::default()
            },
            crate::config::settings::ModelCfg {
                name: "新模型".into(),
                base_url: format!("http://{}/v1", stub.addr),
                api_key: "root".into(),
                model: "new-id".into(),
                vision: true,
                ..crate::config::settings::ModelCfg::default()
            },
        ],
        "旧模型",
    )
    .unwrap();
    let (sid, run_id) = session_with_run(&state, &dir, "先看一眼目录");

    let running = spawn_run(state.clone(), run_id.clone());

    // ── 窗口：第一轮请求已抵达上游、尚未返回 ────────────────────────
    for _ in 0..300 {
        if !stub.requests().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(stub.requests().len(), 1, "第一轮请求应已在飞");
    crate::config::session_models::set(&state.db, &sid, "新模型").unwrap();

    gate.add_permits(2);
    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("任务必须跑完")
        .expect("任务不应 panic");

    let reqs = stub.requests();
    assert_eq!(
        reqs.len(),
        2,
        "工具轮 + 收尾轮，不应有额外请求: {}",
        reqs.len()
    );
    // ① 第一轮用旧模型，自述也是旧的
    assert_eq!(reqs[0]["model"], "old-id");
    let sys0 = stub.contents_of(0, "system");
    assert!(
        sys0.contains("- 模型：旧模型（上游模型 ID：old-id；"),
        "{sys0}"
    );
    assert!(sys0.contains("- 图片输入：不支持"), "{sys0}");
    // ② 第二轮（切模型之后）用新模型，且自述同步换新
    assert_eq!(
        reqs[1]["model"], "new-id",
        "运行中切模型必须从下一个工具轮起生效"
    );
    let sys1 = stub.contents_of(1, "system");
    assert!(
        sys1.contains("- 模型：新模型（上游模型 ID：new-id；"),
        "{sys1}"
    );
    assert!(
        sys1.contains("- 图片输入：支持"),
        "自述的图片能力必须跟着新模型走（否则模型会按旧能力行事）: {sys1}"
    );
    // ③ 改的只是**环境段（属性 + 正文）**：system 的其余部分逐字节不动
    //    （前缀缓存只在真变了的那一轮失效）。
    //
    //    归一化用 `env_segment` 而不是 `env_text`：段里还有 model= / vision= 两个属性，
    //    它们也必须跟着换（旧实现只换正文，于是「属性说旧模型、正文说新模型」并存）。
    let tokens = crate::security::tokens::prompt_section();
    let seg_old = crate::prompt::render::env_segment(
        &dir.to_string_lossy(),
        &tokens,
        Some(&old_identity()),
        &crate::engine::agent::system_assembly::shell_facts(&state),
    );
    let seg_new = crate::prompt::render::env_segment(
        &dir.to_string_lossy(),
        &tokens,
        Some(&new_identity()),
        &crate::engine::agent::system_assembly::shell_facts(&state),
    );
    assert!(
        sys0.contains(&seg_old) && sys1.contains(&seg_new),
        "前提：两轮 system 里都能整段定位环境段（否则 replace 什么都没换）"
    );
    assert_eq!(
        sys0.replace(&seg_old, "<env>"),
        sys1.replace(&seg_new, "<env>"),
        "除环境段外，两轮 system 必须逐字节相同（不得顺带重写整份前缀）"
    );
    // 属性与正文一起换：只换正文会留下 `model="旧模型"` 与「图片输入：支持」并存的段。
    assert!(
        sys1.contains("model=\"新模型\"") && sys1.contains("vision=\"true\""),
        "热切换后属性必须同步成新事实: {sys1}"
    );
    assert!(!sys1.contains("旧模型"), "system 里不得再提旧模型: {sys1}");
    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
/// **稳态零重建**：模型没变时，连续多轮的 system 必须逐字节一致。
///
/// 这条守的是热切换的代价面：每轮都重写 system 会让上游前缀缓存每轮失效，症状是响应变慢与
/// token 账单上升，而两边都不报错。反向对照：把轮边界改成「每轮无条件重建 system」→ 本用例红。
#[tokio::test]
async fn 未改模型时多轮system逐字节一致() {
    // 钉住数据目录：`<rules>` 段的全局层来自 `<数据目录>/rules/`，不钉就会被并行用例
    // 抢掉进程级环境变量——那时前几轮拿到一份、后几轮拿到另一份，本用例报「system 不一致」
    // 而代码完全正确（2026-11 实测）。
    let _pin = crate::test_support::pin_data_dir("model-steady-system-data");
    let (state, dir) = test_state("model-steady-system");
    let stub = stub_llm(vec![
        sse_tool_call_id("call_1", "list_dir", serde_json::json!({})),
        sse_tool_call_id("call_2", "list_dir", serde_json::json!({})),
        sse_finish_task(None, "三轮都在干活"),
    ])
    .await;
    point_at_stub_vision(&state, &stub, true);
    let (_sid, run_id) = session_with_run(&state, &dir, "看两次目录");

    spawn_run(state.clone(), run_id).await.unwrap();

    let reqs = stub.requests();
    assert_eq!(reqs.len(), 3, "两轮工具 + 一轮收尾: {}", reqs.len());
    let sys0 = stub.contents_of(0, "system");
    for (i, req) in reqs.iter().enumerate().skip(1) {
        let sys = req["messages"][0]["content"].as_str().unwrap_or_default();
        assert_eq!(
            sys, sys0,
            "第 {i} 轮的 system 与首轮不一致——稳态下不得重建前缀"
        );
    }

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **只改执行参数（不改模型）也必须从下一个工具轮起生效**。
///
/// 守的失败模式：`cfg` 原先只在 `model_identity` 变化时才被整体替换 ⇒ 用户改的只是
/// 窗口 / 输出上限 / 端点时，本 run 内一直按**旧值**执行。界面读库拿到新值、循环拿旧值，
/// 同一条事实两个答案。真实症状（2026-12 实测）：把窗口从 1M 调到 400k，顶栏按库里的
/// 新窗口算出「454k / 400k = 113%」，却始终不触发自动压缩——阈值仍按旧窗口的 85 万算。
///
/// 探针用 `max_tokens`：它与 `context_window` 是同一次 `load_llm_config` 解析出的
/// **同一个 `cfg`** 的字段，只是它出现在请求体里、可以直接断言。窗口本身没有请求体字段，
/// 本用例不声称单独验证它（判据本身由 `context` 模块的单测覆盖）。
///
/// 反向对照：把 `cfg = next_cfg` 挪回 `if identity_changed` 内 → 第二条请求的
/// `max_tokens` 仍是 1111，本用例红。
#[tokio::test]
async fn 运行中只改输出上限也从下一个工具轮起生效() {
    let _pin = crate::test_support::pin_data_dir("model-exec-hot-data");
    let (state, dir) = test_state("model-exec-hot");
    // 闸门：把「第一轮请求在飞」做成确定性窗口，在其中改配置
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let stub = stub_llm_gated(
        vec![
            sse_tool_call_id("call_1", "list_dir", serde_json::json!({})),
            sse_finish_task(None, "改完上限继续干完了"),
        ],
        Some(gate.clone()),
        false,
    )
    .await;
    // 同一个模型，只换 `max_tokens`：`model_identity`（配置名 / 上游 id / 图片能力）逐字不变
    let models = |max_tokens: u64| {
        vec![crate::config::settings::ModelCfg {
            name: "同一个模型".into(),
            base_url: format!("http://{}/v1", stub.addr),
            api_key: "root".into(),
            model: "same-id".into(),
            context_window: 1_000_000,
            max_tokens,
            vision: false,
            ..crate::config::settings::ModelCfg::default()
        }]
    };
    crate::config::settings::save_models(&state.db, &models(1111), "同一个模型").unwrap();
    let (_sid, run_id) = session_with_run(&state, &dir, "先看一眼目录");

    let running = spawn_run(state.clone(), run_id.clone());

    // ── 窗口：第一轮请求已抵达上游、尚未返回 ────────────────────────
    for _ in 0..300 {
        if !stub.requests().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(stub.requests().len(), 1, "第一轮请求应已在飞");
    crate::config::settings::save_models(&state.db, &models(2222), "同一个模型").unwrap();

    gate.add_permits(2);
    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("任务必须跑完")
        .expect("任务不应 panic");

    let reqs = stub.requests();
    assert_eq!(
        reqs.len(),
        2,
        "工具轮 + 收尾轮，不应有额外请求: {}",
        reqs.len()
    );
    assert_eq!(
        reqs[0]["max_tokens"].as_u64(),
        Some(1111),
        "第一轮按改动前的配置"
    );
    assert_eq!(
        reqs[1]["max_tokens"].as_u64(),
        Some(2222),
        "运行中改执行参数必须从下一个工具轮起生效（旧实现要等到下一个任务）"
    );
    // 执行参数不在提示词里 ⇒ system 逐字节不动，上游前缀缓存不被无谓击穿
    assert_eq!(
        stub.contents_of(0, "system"),
        stub.contents_of(1, "system"),
        "只改执行参数时不得重写 system 前缀"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **热切的 `vision` 真的改变 `read_file` 的行为**：旧模型（不支持图片）读图被拒，
/// 切到支持图片的模型后**下一个工具轮**的同一调用就能读到图（能力面与提示词面同源，不允许只改一边）。
///
/// 顺带钉住一件容易搞错的事：**轮 = 一次请求 + 它触发的工具执行**，因此在飞的那一轮里发出的工具调用
/// 仍按该轮开始时的能力判定（第一次 read_file 被拒）；切换在**下一轮**生效。
#[tokio::test]
async fn 切到支持图片的模型后读图即被放行() {
    let (state, dir) = test_state("model-hot-switch-vision");
    // 真实 PNG 头（`read_file` 按魔数判定图片）
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52,
    ];
    std::fs::write(dir.join("shot.png"), PNG_1X1).unwrap();
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let stub = stub_llm_gated(
        vec![
            sse_tool_call_id(
                "call_1",
                "read_file",
                serde_json::json!({"path": "shot.png"}),
            ),
            sse_tool_call_id(
                "call_2",
                "read_file",
                serde_json::json!({"path": "shot.png"}),
            ),
            sse_finish_task(None, "读完了"),
        ],
        Some(gate.clone()),
        false,
    )
    .await;
    point_at_stub_vision(&state, &stub, false); // 起始：该模型不支持图片
    let (sid, run_id) = session_with_run(&state, &dir, "看一下这张图");

    let running = spawn_run(state.clone(), run_id.clone());
    for _ in 0..300 {
        if !stub.requests().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(stub.requests().len(), 1, "第一轮请求应已在飞");
    // 同一配置名与上游 id，只把能力位翻成 true —— 切的是**能力**，不是名字
    point_at_stub_vision(&state, &stub, true);

    gate.add_permits(3);
    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("任务必须跑完")
        .expect("任务不应 panic");

    let reqs = stub.requests();
    assert_eq!(reqs.len(), 3, "三轮：被拒 → 放行 → 收尾: {}", reqs.len());
    // 第一轮（旧能力）发出的读图调用被拒；system 里也是「不支持」
    let sys0 = stub.contents_of(0, "system");
    assert!(sys0.contains("- 图片输入：不支持"), "{sys0}");
    let msgs = state.db.list_messages(&sid).unwrap();
    let read_results: Vec<String> = msgs
        .iter()
        .filter(|m| m.role == "tool" && m.tool_name.as_deref() == Some("read_file"))
        .map(|m| m.tool_result.clone().unwrap_or_default())
        .collect();
    assert_eq!(read_results.len(), 2, "应有两条读图结果");
    assert!(
        read_results[0].contains("不支持图片"),
        "在飞那一轮发出的调用仍按该轮开始时的能力判定: {}",
        read_results[0]
    );
    assert!(
        !read_results[1].contains("不支持图片"),
        "下一轮起应能读图: {}",
        read_results[1]
    );
    // 第二轮起 system 自述与能力位都换了，且第三轮请求里真的带上了图片
    let sys1 = stub.contents_of(1, "system");
    assert!(sys1.contains("- 图片输入：支持"), "{sys1}");
    assert!(
        count_image_parts(&reqs[2]) >= 1,
        "切到支持图片的模型后，读回的图片必须真的作为多模态输入投喂"
    );
    assert_eq!(
        state.db.tool_image_states(&sid).unwrap().len(),
        1,
        "只有放行的那次留下一行工具图片"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 连拍 5 张工具图片后：**库与请求体一起**收敛到保留上限。
///
/// 为什么必须端到端跑（DB 单测证不了这件事）：真正发给模型的上下文是内存里的
/// `messages`，不是库。只回收库而不同步内存，本 run 剩下的每一轮仍会带上全部历史
/// 截图 —— 实测单张全屏截图 base64 约 4.98 MB，那才是最贵的一笔。
#[tokio::test]
async fn 工具图片超限后库与请求体一起收敛() {
    let (state, dir) = test_state("image-prune-e2e");
    // 5 个 .png：`read_file` 按扩展名即判定为图片（内容不会被解码，无需真 PNG 结构）
    for i in 0..5 {
        std::fs::write(dir.join(format!("p{i}.png")), format!("PNG{i}-content")).unwrap();
    }
    let mut script = Vec::new();
    for i in 0..5 {
        script.push(sse_tool_call_id(
            &format!("call_img{i}"),
            "read_file",
            serde_json::json!({"path": format!("p{i}.png")}),
        ));
    }
    script.push(sse_finish_task(None, "五张都看过了"));
    let stub = stub_llm(script).await;
    point_at_stub_vision(&state, &stub, true);
    let (sid, run_id) = session_with_run(&state, &dir, "依次读这五张图");

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    // 库里：5 行工具图片，只有最新 3 行还带着 base64
    let states = state.db.tool_image_states(&sid).unwrap();
    assert_eq!(states.len(), 5, "每次 read_file 都应留下一行工具图片");
    assert_eq!(
        states.iter().filter(|(_, kept)| *kept).count(),
        crate::platform::db::TOOL_IMAGE_KEEP_LAST as usize,
        "保留上限必须恰好生效"
    );
    assert_eq!(states.iter().filter(|(_, kept)| !*kept).count(), 2);

    // 请求体：finish 那一轮（最后一次请求）只可能带着上限数量的图片
    let reqs = stub.requests();
    let last = reqs.last().expect("模型至少被请求过一次");
    assert_eq!(
        count_image_parts(last),
        crate::platform::db::TOOL_IMAGE_KEEP_LAST as usize,
        "发给模型的请求体里图片必须已收敛（否则每轮都重发全部历史截图）"
    );
    // 回收要留痕：被回收的那两行正文里说清了图片为什么没了
    let msgs = state.db.list_messages(&sid).unwrap();
    let noted = msgs
        .iter()
        .filter(|m| {
            m.kind.as_deref() == Some(crate::platform::db::TOOL_IMAGE_MESSAGE_KIND)
                && m.content.as_deref().unwrap_or_default().contains("已回收")
        })
        .count();
    assert_eq!(
        noted, 2,
        "被回收的两条要各留一句说明，人和模型都要看得懂: {noted}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏（2026-09-28 线上 400 事故）：一个并行批次里只有**前一个**调用返回图片时，
/// 图片 user 消息必须追加在整批 tool 结果之后，绝不能插进块中间。
///
/// 事故现场（DB 实测）：`assistant(3 调用) → tool → tool → user(图片) → tool`——图片行落库
/// 11ms 后的下一次请求即被上游 400 拒收「tool calls and tool results do not match」，
/// 其后 12 次重试（含跨渠道）全败。旧实现把图片消息就地追加在产出它的那条 tool 结果之后，
/// 于是第 k 个调用返回图片就切断了「assistant(tool_calls) → 连续 tool 结果」的配对。
///
/// 断言只看**发给模型的请求体**：那才是上游校验的对象（内存 messages 是否合规的唯一证据）。
#[tokio::test]
async fn 并行批次图片消息追加在全部tool结果之后() {
    let (state, dir) = test_state("image-batch-order");
    // 第一个调用读图（产图片），第二个读普通文本（不产图）——夹层才会出现在块中间
    std::fs::write(dir.join("shot.png"), "PNG-content").unwrap();
    std::fs::write(dir.join("note.txt"), "文本内容").unwrap();
    let script = vec![
        sse_tool_batch(&[
            (
                "call_a",
                "read_file",
                serde_json::json!({"path": "shot.png"}),
            ),
            (
                "call_b",
                "read_file",
                serde_json::json!({"path": "note.txt"}),
            ),
        ]),
        sse_finish_task(None, "两个都看过了"),
    ];
    let stub = stub_llm(script).await;
    point_at_stub_vision(&state, &stub, true);
    let (sid, run_id) = session_with_run(&state, &dir, "读图再读文本");

    spawn_run(state.clone(), run_id.clone()).await.unwrap();

    // 第二次请求 = 带着本批工具结果的那一轮：此时工具块必须连续，图片消息在其后
    let reqs = stub.requests();
    assert_eq!(reqs.len(), 2, "一轮工具 + 一轮 finish，不应有额外请求");
    let msgs = reqs[1]["messages"].as_array().expect("messages 数组");
    let start = msgs
        .iter()
        .position(|m| {
            m.get("tool_calls")
                .and_then(|c| c.as_array())
                .is_some_and(|cs| {
                    cs.iter()
                        .any(|c| c.get("id").and_then(|i| i.as_str()) == Some("call_a"))
                })
        })
        .expect("本轮 assistant(tool_calls) 必须在请求里");
    let roles: Vec<&str> = msgs[start + 1..]
        .iter()
        .map(|m| m.get("role").and_then(|r| r.as_str()).unwrap_or("?"))
        .collect();
    assert_eq!(
        &roles[..3],
        ["tool", "tool", "user"],
        "整批 tool 结果必须连续，图片消息只能跟在其后（夹在中间会被上游 400 拒收）: {roles:?}"
    );
    assert_eq!(
        count_image_parts(&reqs[1]),
        1,
        "图片仍须作为多模态输入发出去，不能被丢弃"
    );

    // 库里行序与内存一致：图片行排在本批全部 tool 结果之后（重建顺序依赖它）
    let rows = state.db.list_messages(&sid).unwrap();
    let row_id = |what: &str, pred: &dyn Fn(&crate::platform::db::Message) -> bool| {
        rows.iter()
            .find(|m| pred(m))
            .map(|m| m.id)
            .unwrap_or_else(|| panic!("库中找不到 {what}"))
    };
    let tool_a = row_id(
        "call_a 的 tool 行",
        &|m: &crate::platform::db::Message| m.tool_call_id.as_deref() == Some("call_a"),
    );
    let tool_b = row_id(
        "call_b 的 tool 行",
        &|m: &crate::platform::db::Message| m.tool_call_id.as_deref() == Some("call_b"),
    );
    let img = row_id("工具图片行", &|m: &crate::platform::db::Message| {
        m.kind.as_deref() == Some(crate::platform::db::TOOL_IMAGE_MESSAGE_KIND)
    });
    assert!(
        img > tool_a && img > tool_b,
        "图片行必须排在本批全部 tool 结果之后（tool_a={tool_a} tool_b={tool_b} img={img}）"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归护栏：与上下文长度**无关**的错误不得改动会话上下文，只如实报错。
///
/// 旧行为：`try_recover` 对任何终态错误都「强制压缩 → 失败则硬裁剪（**落库**，把历史行
/// 标记 superseded）→ 重试」。于是 API key 填错一次，就会在报错之前永久改掉这个会话的
/// 活动上下文，而重试拿到的还是同一个 401 —— 代价付了，收益为零。
#[tokio::test]
async fn 非溢出错误只报错不动上下文() {
    use crate::model::llm::LlmError;

    let (state, dir) = test_state("recover-auth-error");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let mut msg_ids = Vec::new();
    for (role, text) in [
        ("user", "第一轮问题"),
        ("assistant", "第一轮回答"),
        ("user", "第二轮问题"),
    ] {
        msg_ids.push(
            db.insert_message(
                &sid,
                NewMessage {
                    role,
                    content: Some(text),
                    ..NewMessage::default()
                },
            )
            .unwrap()
            .id,
        );
    }
    let run = db
        .create_run(&sid, "认证失败时不该压缩上下文", None)
        .unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    let cfg = mock_cfg(&sid, 1000);
    let mut messages = vec![
        mk_msg("system", "S"),
        mk_msg("user", "第一轮问题"),
        mk_msg("assistant", "第一轮回答"),
    ];
    let mut ids = vec![None, Some(msg_ids[0]), Some(msg_ids[1])];
    let mut budget = crate::engine::agent::compaction::RecoveryBudget::default();

    let ok = try_recover(
        &state,
        &cfg,
        &sid,
        &mut messages,
        &mut ids,
        &[],
        &sink,
        &mut budget,
        &LlmError::Auth("401: bad key".into()),
    )
    .await;

    assert!(!ok, "认证失败不该进入重试（重试还是同一个 401）");
    assert!(
        !budget.compact_used && !budget.retry_used,
        "没做任何恢复动作，也就不该消耗任何一份配额"
    );
    assert_eq!(messages.len(), 3, "内存里的上下文必须一字未动");
    assert_eq!(ids.len(), 3, "messages 与 msg_ids 必须仍等长");
    assert_eq!(
        db.message_stats().unwrap().superseded,
        0,
        "库里一条历史都不许被标记为已取代"
    );
    // 但必须让用户看到失败原因，而不是静默终止
    let events = db.list_run_events(&run.id, 0).unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.payload.contains("认证失败") && e.payload.contains("\"error\"")),
        "要向前端发出可读的 error 事件，实际事件：{:?}",
        events.iter().map(|e| &e.payload).collect::<Vec<_>>()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 溢出错误仍必须走强制压缩（分档不能把该救的也一起关掉）。
/// 这里 `base_url` 为空 → 压缩调用必失败 → 降级为硬裁剪并落库，正是「确实在动手」的证据。
#[tokio::test]
async fn 溢出错误仍会尝试压缩后重试() {
    use crate::model::llm::LlmError;

    let (state, dir) = test_state("recover-overflow");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let first = db
        .insert_message(
            &sid,
            NewMessage {
                role: "user",
                content: Some("第一轮问题"),
                ..NewMessage::default()
            },
        )
        .unwrap()
        .id;
    let run = db.create_run(&sid, "溢出时要压缩重试", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    let cfg = mock_cfg(&sid, 40);
    let long = "很长".repeat(60);
    let mut messages = vec![
        mk_msg("system", "S"),
        mk_msg("user", &long),
        mk_msg("user", &long),
    ];
    let mut ids = vec![None, Some(first), None];
    let mut budget = crate::engine::agent::compaction::RecoveryBudget::default();

    let ok = try_recover(
        &state,
        &cfg,
        &sid,
        &mut messages,
        &mut ids,
        &[],
        &sink,
        &mut budget,
        &LlmError::Overflow("maximum context length".into()),
    )
    .await;

    assert!(ok, "溢出必须进入「压缩后重试」");
    assert!(budget.compact_used, "压缩那份配额被用掉");
    assert!(
        !budget.retry_used,
        "原样重试那份配额不得被溢出消耗（两档独立，见 RecoveryBudget）"
    );
    assert_eq!(
        messages.len(),
        ids.len(),
        "压缩/裁剪后 messages 与 msg_ids 必须仍等长"
    );
    // 本用例只钉「溢出这一档确实走了恢复分支」。压缩到底裁没裁动，由
    // `硬裁剪后消息与id对齐且检查点在序列中` 那个用例负责，不在此处重复断言。

    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归（本项目真实的功能退化）**：瞬时抖动不得吃掉「溢出压缩」那份配额。
///
/// 旧实现两档共用一份 `recovered_once`。后果实测可推：网关上抖一下（它确实会把上游
/// 报错包成 `HTTP 200 + 内嵌 api_error`，见 `llm` 模块的内嵌错误处理）先消耗掉那唯一
/// 一次机会；紧接着上下文真溢出时，`recovered_once` 已置位 → 直接以 error 终止任务，
/// **而它本可以压缩后继续**。反之（先溢出再抖动）同样退化。
///
/// 本用例按真实时序驱动三件事：① 先把「原样重试」那份用掉；② 再报溢出，必须仍被
/// 接受（不再直接终止）；③ 两份都用完后才终止。
///
/// 反向对照：把 `RecoveryBudget` 换回单个 bool（两档共用）→ 第 ② 步立即变红。
#[tokio::test]
async fn 瞬时抖动不消耗溢出压缩的配额() {
    use crate::model::llm::LlmError;

    let (state, dir) = test_state("recover-budget-independent");
    let db = state.db.clone();
    let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
    let first = db
        .insert_message(
            &sid,
            NewMessage {
                role: "user",
                content: Some("第一轮问题"),
                ..NewMessage::default()
            },
        )
        .unwrap()
        .id;
    let run = db.create_run(&sid, "配额独立", None).unwrap();
    let sink = state.runs.ensure_active(&run.id, &sid).expect("注册 entry");

    let cfg = mock_cfg(&sid, 40);
    let long = "很长".repeat(60);
    let mut messages = vec![
        mk_msg("system", "S"),
        mk_msg("user", &long),
        mk_msg("user", &long),
    ];
    let mut ids = vec![None, Some(first), None];
    let mut budget = crate::engine::agent::compaction::RecoveryBudget::default();

    // ① 瞬时抖动（Server 5xx）→ 原样重试一次

    // 本用例三处调用逐字只差最后那个错误值（9 个实参、11 行样板）。
    // 收敛成一个宏（不用闭包：闭包返回借用的 future 会撞生命周期，实测过）。
    // 用意不在省行数——三处各写一份时，`try_recover` 签名改动漏改一处**不会编译失败**
    // （`&[]` 与 `&mut budget` 这类引用参数能互相顶替，类型仍然对得上）。
    macro_rules! recover {
        ($e:expr) => {
            try_recover(
                &state,
                &cfg,
                &sid,
                &mut messages,
                &mut ids,
                &[],
                &sink,
                &mut budget,
                $e,
            )
            .await
        };
    }

    let ok = recover!(&LlmError::Server {
        retry_after: None,
        detail: "上游 502".into()
    });
    assert!(ok, "瞬时故障应被接受（原样重试一次）");
    assert!(budget.retry_used, "原样重试那份被用掉");
    assert!(
        !budget.compact_used,
        "抖动不得消耗压缩配额——旧实现两档共用一份，这一步就会置位"
    );

    // ② 紧接着真溢出：**必须仍被接受**（旧实现在这里直接终止任务）
    let ok = recover!(&LlmError::Overflow("maximum context length".into()));
    assert!(
        ok,
        "抖动过后遇到溢出仍必须能压缩重试（旧实现：配额已被抖动吃掉，任务当场死）"
    );
    assert!(budget.compact_used, "现在压缩那份才被用掉");
    assert_eq!(
        messages.len(),
        ids.len(),
        "压缩后 messages 与 msg_ids 必须仍等长"
    );

    // ③ 两档都用完后再遇溢出 → 才终止（防止无限循环）
    let ok = recover!(&LlmError::Overflow("maximum context length".into()));
    assert!(!ok, "压缩配额已用完，不得再恢复（否则会无限循环）");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 重试中必须让前端看得见：真 429 → 真 `spawn_run` → 事件流里出现 `retry`，任务最终成功。
///
/// 为什么必须走真链路：重试发生在 `chat_stream_with_retry` **内部**，而事件要靠
/// agent 传进去的回调发出去。只测回调本身等于测测试自己写的闭包；只有真 429 打进来、
/// 真 run 跑完，才能证明「用户会看到重试倒计时」这件事真的成立。
///
/// 反向对照：把 `stream_round` 的 `Some(&on_retry)` 改回 `None`（旧行为），
/// 本用例第一条断言即红。
///
/// **必须串行跑**（2026-12 实测：全量并行时这条偶发红，而单跑与 `--test-threads=1`
/// 全量均绿）：`crate::model::llm::noop_retry_wait()` 写的是**进程级** `OnceLock`，同目录的
/// `瞬时抖动不消耗溢出压缩的配额` / `溢出错误仍会尝试压缩后重试` 走默认退避器——
/// 并行时它们把这条用例的重试等待推回首档阶梯（3s），而下面的轮询窗口也是 3s，
/// `retry` 事件还没写就被判成不存在。生产环境只有一个退避器，所以这里锁住；
/// 放宽 polling 上限等于把「窗口被挤掉」这个真实信号一起弱化。
#[tokio::test]
async fn 重试期间向前端发出retry事件并最终成功() {
    // 互斥用 `tokio::sync::Mutex`（跨 await 持有）：`std::sync::Mutex` 的 guard 一旦跨
    // await 就会被 clippy 的 `await_holding_lock` 判红，而这条用例整段都在 await。
    static SERIAL: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    let _serial = SERIAL
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Clone)]
    struct Gate {
        hits: Arc<AtomicUsize>,
        /// 第二个请求先挂住，等测试读完事件再放行。
        ///
        /// 为何必须挂住：`finish_run` 在终态只留 summary（重型事件被裁剪），
        /// 而 `retry` 属于重型事件——直接 `await` 到任务结束再读，事件已经不在了。
        /// 这里把「重试已发出、任务未结束」做成确定性窗口。
        gate: Arc<tokio::sync::Semaphore>,
    }

    async fn handler(
        axum::extract::State(g): axum::extract::State<Gate>,
    ) -> axum::response::Response {
        let n = g.hits.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 {
            // 首次 429，并带一个比阶梯首档更大的建议时长
            let mut r = (axum::http::StatusCode::TOO_MANY_REQUESTS, "rate limited").into_response();
            r.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                axum::http::HeaderValue::from_static("7"),
            );
            return r;
        }
        let _ = g.gate.acquire().await;
        (
            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
            sse_text("重试之后成功"),
        )
            .into_response()
    }

    let (state, dir) = test_state("agent-retry-event");
    // 进程级 static：换成立即返回，不让这条用例真等 7s
    crate::model::llm::noop_retry_wait();
    let hits = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let app = axum::Router::new()
        .route("/v1/chat/completions", axum::routing::post(handler))
        .with_state(Gate {
            hits: hits.clone(),
            gate: gate.clone(),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    crate::config::settings::save_models(
        &state.db,
        &[crate::config::settings::ModelCfg {
            name: "stub".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: "root".into(),
            model: "stub-model".into(),
            context_window: 0,
            max_tokens: 0,
            vision: false,
            ..crate::config::settings::ModelCfg::default()
        }],
        "stub",
    )
    .unwrap();

    let (sid, run_id) = session_with_run(&state, &dir, "重试事件");
    // 不能 await 到结束：`retry` 属于重型事件，`finish_run` 终态只留 summary，
    // 先挂住第二个请求把这些事件读到手，再放行。
    let task = spawn_run(state.clone(), run_id.clone());

    let db = state.db.clone();
    let mut found = None;
    for _ in 0..300 {
        if let Ok(events) = db.list_run_events(&run_id, 0) {
            if let Some(e) = events
                .iter()
                .find(|e| e.payload.contains("\"type\":\"retry\""))
            {
                found = Some(e.clone());
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let payloads: Vec<String> = db
        .list_run_events(&run_id, 0)
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.payload)
        .collect();
    let retry = found.unwrap_or_else(|| panic!("事件流里必须有 retry 事件：{payloads:?}"));
    let v: serde_json::Value = serde_json::from_str(&retry.payload).unwrap();
    assert_eq!(v["scope"], "llm", "层次必须是 llm（一次调用内部的重试）");
    assert_eq!(v["attempt"], 1, "第一次就抖成功，只能是第 1 次重试");
    assert_eq!(
        v["max_attempts"],
        crate::model::llm::MAX_RETRIES,
        "上限必须与阶梯表同源"
    );
    assert_eq!(
        v["delay_ms"], 7000,
        "上游 Retry-After=7s 大于首档 3s，界面上的倒计时必须是 7s"
    );
    // 绝对到期时刻：前端只用它判断「还在等吗」。缺了它，前端只能按
    // 「现在 + delay_ms」推算——而重放历史事件时那就是一个凭空的未来。
    let next_at = v["next_at"]
        .as_str()
        .unwrap_or_else(|| panic!("retry 事件必须带绝对到期时刻 next_at：{v}"));
    // 直接用 chrono 解析（不做成本仓的公共辅助：只有这一处消费它）。
    let at = chrono::DateTime::parse_from_rfc3339(next_at)
        .unwrap_or_else(|_| panic!("next_at 必须是可解析的 RFC3339：{next_at}"));
    let secs = (chrono::Local::now() - at.with_timezone(&chrono::Local)).num_seconds();
    assert!(
        (-10..=0).contains(&secs),
        "next_at 应约等于 now+7s（实测 {secs}s，负数为未来）: {next_at}"
    );
    assert_eq!(v["kind"], "rate_limit", "前端按这个值选文案");
    assert!(
        v["message"].as_str().is_some_and(|m| m.contains("429")),
        "错误摘要要能说明是限流：{v}"
    );
    // 相位当场写成 retrying（侧栏与阶段条都靠它）
    assert_eq!(
        db.get_run(&run_id).unwrap().unwrap().phase.as_deref(),
        Some("retrying"),
        "重试等待期间相位必须是 retrying（否则界面停在上一阶段一动不动）"
    );

    // 放行第二个请求，等任务真的跑完
    gate.add_permits(1);
    task.await.unwrap();

    // 任务确实被救回来（不是「发了事件但还失败」）
    assert_eq!(
        db.get_run(&run_id).unwrap().unwrap().status,
        "done",
        "重试成功的那一轮必须是 done"
    );
    let said = db
        .list_messages(&sid)
        .unwrap()
        .iter()
        .filter(|m| m.role == "assistant")
        .map(|m| m.content.clone().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        said.contains("重试之后成功"),
        "第二次请求的正文必须真的落库：{said}"
    );
    // 相位最终不应停在 retrying（首包/正文会把相位推进到别的值）
    assert_ne!(
        db.get_run(&run_id).unwrap().unwrap().phase.as_deref(),
        Some("retrying"),
        "重试成功后相位必须复位，否则界面一直显示「等待重试」"
    );

    server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 工作区目录被删除后出发的任务**执行期**必须只读：写类工具不再下发。
///
/// 这条覆盖的是「创建之后目录才被删」与「本次改动之前落库、又被重启恢复的旧 run」——
/// 那两类任务的 `runs.mode` 里什么都没写，唯一还能拦住它们的地方就是执行期的同一个判据。
/// 用 mock 分支（未配置 LLM）跑**真实** `spawn_run → run_exec`：mock 回复列出的工具清单与
/// 真实下发同源（`build_tool_defs`），所以「清单里没有 write_file」就等于「没下发写工具」。
///
/// 工作区目录不存在时，提示词必须同时给出「只读」与**为什么**。
///
/// 只读回退的既有说明只讲「不许写」：模型会把它当成用户设的偏好，于是换个工具继续试，
/// 或猜「是不是权限不够」。缺了原因段，本轮的每一次工具失败都要靠模型自己去归因。
///
/// 端到端护栏：能力门禁在**执行期**也拦得住幻觉出的调用。
///
/// 为什么必须单独测这一处：MCP 的分发是按模型请求里的**原始全名**精确路由的
/// （`mcp.call_by_full_name`），而下发侧过滤只保证「模型视野里没有它」——模型仍可能
/// 凭记忆/猜测造出一个 `mcp__*` 名。此时若执行期不拦，调用会直接打到外部 server，下发闸门
/// 形同不存在。护栏判据是**工具结果文案**：被门禁拦下与「本机没有该 server」是两种不同的
/// 结果（后者会说路由失败/未知工具），只有前者才是我们要的证据。
///
/// 这是原「MCP 静态白名单」用例的接替者：那条轴（`.coder/tools.json` 的 `mcp.static`）
/// 已随项目级工具开关删除，但「执行期必须拦」这个保证不能跟着消失——现在它由
/// `crate::tools::pipeline::Pipeline` 承担。
///
/// 单系统没有模式：**system 由 `prompt::builtin::SYSTEM_TEMPLATE` 的六个标签装配**
/// （`base` / `role` / `rules` / `memory` / `capabilities` / `env`，base 在最前）。
///
/// 覆盖的验收点：六标签齐且有序；MCP 状态 / 工具插件 / 工作区记忆不再各自成段；
/// 段注入判据按需生效。
///
/// 系统提示词必须写明**本轮用的模型是谁、能不能读图**：模型对自己的能力只能靠这两行，
/// 猜错的两个方向都真实发生过（明明能读图却声称「我看不了」→ 绕命令行；读不了图却描述画面）。
///
/// 断言读的是**发给上游的请求体**（不是渲染函数的返回值）：这条链上任一环断开
/// （`load_llm_config` 没带出事实 / `render_template` 没透传 / 调用点传了 `None`）都会在这里红。
/// 反向对照：让 `env_text` 忽略传入的模型事实 → 本用例红。
#[tokio::test]
async fn 系统提示词写明模型身份与图片能力() {
    for (vision, needle, tag) in [(true, "支持", "vision-on"), (false, "不支持", "vision-off")]
    {
        let (state, dir) = test_state(&format!("model-identity-{tag}"));
        let stub = stub_llm(vec![sse_finish_task(None, "好")]).await;
        point_at_stub_vision(&state, &stub, vision);
        let (_sid, run_id) = session_with_run(&state, &dir, "看看这张图");
        spawn_run(state.clone(), run_id).await.unwrap();

        let system = stub.contents_of(0, "system");
        assert!(
            system.contains("- 模型：stub（上游模型 ID：stub-model；"),
            "system 必须写明配置名与上游模型 ID（{tag}）: {system}"
        );
        assert!(
            system.contains(&format!("- 图片输入：{needle}")),
            "system 必须写明图片能力（{tag}）: {system}"
        );
        assert!(
            system.contains("read_file"),
            "能力描述要落到真正受影响的工具上（{tag}）: {system}"
        );
        // 声明 == 实际：自述里的模型 id 就是这次请求用的那个（同一次解析得出，不允许分叉）
        assert_eq!(
            stub.requests()[0]["model"],
            "stub-model",
            "请求体里的模型必须与自述一致（{tag}）"
        );

        stub.server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 自定义角色（只写角色定义）时，环境 / 规则 / 记忆由模板按它们的位置注入。
///
/// 这条守的是**装配链**（`build_system_text` → `render_system` → `prompt::render::render`）：
/// `prompt/render.rs` 的单测只证渲染函数本身，证不到角色覆盖真的经它下发。
///
/// 端到端：`ask_user_question` 必须**真的阻塞**，并把用户的回答作为工具结果交给模型。
///
/// 覆盖本功能的全部价值所在（链路任一环断开都表现为「提问没人能答」或「答了模型看不到」）：
///   假 LLM 发出提问工具调用 → 事件流里出现带 `run_id` 的工具块（前端据此渲染卡片并提交）
///   → 回答投递唤醒挂起的工具调用 → 工具返回 → 答案进入**下一次**请求的 tool 消息。
///
/// 断言顺序刻意如此：先在「提问已挂起、尚未作答」的窗口里查事件日志（run 终态时重型事件
/// 会被回收，那时就查不到了），再投递回答，最后看模型是否真的收到了答案。
#[tokio::test]
async fn 提问工具阻塞等待回答并把回答交给模型() {
    let (state, dir) = test_state("ask-e2e");
    enable_all_tools(&dir);
    let stub = stub_llm(ask_script("已按用户选择的 Bearer 实现")).await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "帮我定一个鉴权方式");

    let running = spawn_run(state.clone(), run_id.clone());

    // ── 窗口一：提问已挂起、用户尚未作答 ────────────────────────────────
    // 工具进入等待的唯一可靠信号是注册表里出现挂起项（比 sleep 猜时间稳）。
    let reg = std::sync::Arc::clone(state.tools.ask_registry());
    for _ in 0..300 {
        if reg.stats().pending == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(reg.stats().pending, 1, "工具必须真的挂起等待用户作答");
    // 工具块必须带 `run_id`：前端在运行期只渲染 blocks，卡片全靠它去 POST 回答。
    let events: Vec<serde_json::Value> = state
        .db
        .list_run_events(&run_id, 0)
        .unwrap()
        .into_iter()
        .filter_map(|e| serde_json::from_str(&e.payload).ok())
        .collect();
    let tool_block = events
        .iter()
        .find(|e| {
            e["type"] == "block_start"
                && e["block_type"] == "tool"
                && e["data"]["call_id"] == "call_ask"
        })
        .expect("应有工具块事件（前端据此渲染提问卡）");
    assert_eq!(
        tool_block["data"]["run_id"], run_id,
        "工具块必须带 run_id，否则卡片无法提交: {tool_block}"
    );
    assert_eq!(
        tool_block["data"]["args"]["questions"][0]["header"], "鉴权",
        "问题必须原样下发到前端: {tool_block}"
    );
    assert_eq!(
        tool_block["data"]["tool"], "ask_user_question",
        "工具名必须随 typed 块下发（它是工具开始事件的唯一载体，legacy `tool_start` 已删）: {tool_block}"
    );
    // 挂起期间不得有第二次请求：这正是「阻塞」的含义（旧行为是模型自问自答往下做）
    assert_eq!(stub.requests().len(), 1, "工具挂起期间不得继续请求模型");

    // ── 窗口二：用户作答 ──────────────────────────────────────────────
    reg.submit(
        "call_ask",
        &run_id,
        &crate::engine::ask::Submission {
            answers: vec![crate::engine::ask::AnswerReq {
                question_index: 0,
                selected: vec!["Bearer".into()],
                custom: String::new(),
            }],
            ..Default::default()
        },
    )
    .expect("回答必须被投递给挂起的提问");

    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("作答后任务必须继续跑完")
        .expect("任务不应 panic");

    assert_eq!(
        state.db.get_run(&run_id).unwrap().unwrap().status,
        "done",
        "任务应以正常终态结束"
    );
    // 答案必须以**工具结果**落到消息里（刷新 / 重开会话后模型仍看得到）
    let msgs = state.db.list_messages(&sid).unwrap();
    let tool_msg = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some("call_ask"))
        .expect("应有 ask_user_question 的工具结果");
    let body = tool_msg.tool_result.clone().unwrap_or_default();
    // 工具结果本身是 JSON（`{ok, output, duration_ms}`），问答对在 `output` 里。
    let result: serde_json::Value = serde_json::from_str(&body).expect("工具结果应是 JSON");
    assert_eq!(result["ok"], serde_json::json!(true), "提问应成功: {body}");
    let out = result["output"].as_str().unwrap_or_default().to_string();
    assert!(
        out.contains("\"用哪种鉴权？\" = \"Bearer\""),
        "工具结果必须回填问答对: {out}"
    );
    // 且真的进了下一次 LLM 请求（模型据此决策，而不是只落到库里）
    assert!(
        stub.contents_of(1, "tool").contains("Bearer"),
        "答案必须进入下一轮请求: {}",
        stub.contents_of(1, "tool")
    );
    // 挂起项已释放（7x24 有界性的直接观测点）
    assert_eq!(reg.stats().pending, 0, "提问结束后不得残留挂起项");
    assert_eq!(reg.stats().answered_total, 1);
    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// **回归护栏（2026-11-27 真实事故）**：宿主重启时任务正停在提问上 → 必须**接着等**，
/// 不得把那次提问当成「任务中断」继续执行。
///
/// 现场还原：用户看到问题卡片还在屏幕上，后台已经在跑下一条命令（截图与日志：提问
/// 8 秒后看门狗重启，`recover_runs` 恢复该 run，`backfill_dangling_tool_results` 给那条
/// 提问补了「工具结果缺失」，模型于是当作「用户没回答」继续执行）。
///
/// 反向对照：删掉 `run_loop` 入口处的 `ask_resume::resume_pending_ask` 调用 → 本用例在
/// 「提问未作答时不得请求模型」处红（假上游会立刻被调用，`pending` 永远到不了 1）。
#[tokio::test]
async fn 重启后任务继续等提问而不是继续执行() {
    let (state, dir) = test_state("ask-resume-restart");
    enable_all_tools(&dir);
    // 假上游：**只要被调用**就 finish——这正是「继续执行」的可见证据。
    let stub = stub_llm(vec![sse_finish_task(None, "不问自答已完成")]).await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "帮我定一个鉴权方式");

    // 还原「进程在等待作答时被杀」的现场：历史里有一条 assistant 声明了提问却没有
    // 结果行，标记里记着截止时刻（与 `execute_tool_round` 写下的形态一致）。
    let ask_args = serde_json::json!({
        "questions": [{
            "question": "用哪种鉴权？",
            "header": "鉴权",
            "options": [
                {"label": "Cookie", "description": "浏览器自动携带"},
                {"label": "Bearer", "description": "需要显式带上头"}
            ]
        }]
    });
    let calls = serde_json::json!([{
        "id": "call_ask",
        "type": "function",
        "function": {"name": "ask_user_question", "arguments": ask_args.to_string()}
    }])
    .to_string();
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::assistant_calls(None, &calls),
        )
        .unwrap();
    state
        .db
        .set_blocked_ask(
            &run_id,
            &crate::platform::db::BlockedAsk {
                call_id: "call_ask".into(),
                deadline_unix: crate::platform::clock::unix_secs()
                    + crate::engine::ask::ANSWER_TIMEOUT_SECS,
            },
        )
        .unwrap();

    let running = spawn_run(state.clone(), run_id.clone());

    // ── 窗口一：重启后必须重新挂起等待，且**不得**请求模型 ─────────────
    let reg = std::sync::Arc::clone(state.tools.ask_registry());
    for _ in 0..300 {
        if reg.stats().pending == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(reg.stats().pending, 1, "重启后必须重新挂起等待作答");
    assert!(
        stub.requests().is_empty(),
        "提问未作答时不得请求模型（旧行为把提问当中断，模型随即继续执行）: 已请求 {} 次",
        stub.requests().len()
    );
    // 也不得把那条调用写成「结果缺失」占位：写了等于宣告这次提问已经结束。
    let before: Vec<crate::platform::db::Message> = state.db.list_messages(&sid).unwrap();
    assert!(
        !before
            .iter()
            .any(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some("call_ask")),
        "作答之前不得有该调用的工具结果行"
    );

    // ── 窗口二：作答 → 任务继续跑完，答案以工具结果落到消息里 ──────────
    reg.submit(
        "call_ask",
        &run_id,
        &crate::engine::ask::Submission {
            answers: vec![crate::engine::ask::AnswerReq {
                question_index: 0,
                selected: vec!["Bearer".into()],
                custom: String::new(),
            }],
            ..Default::default()
        },
    )
    .expect("回答必须被投递给续等的提问");

    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("作答后任务必须继续跑完")
        .expect("任务不应 panic");
    assert_eq!(
        state.db.get_run(&run_id).unwrap().unwrap().status,
        "done",
        "任务应以正常终态结束"
    );
    let after = state.db.list_messages(&sid).unwrap();
    let row = after
        .iter()
        .find(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some("call_ask"))
        .expect("应有提问的工具结果行");
    let body = row.tool_result.clone().unwrap_or_default();
    assert!(
        body.contains("Bearer"),
        "工具结果必须是**用户的回答**，而不是「结果缺失」占位: {body}"
    );
    assert!(
        !body.contains("工具结果缺失"),
        "重启续等的结果不得是中断占位: {body}"
    );
    // 提问有结论后标记必须清掉，否则下一次重启会再等一遍。
    assert!(
        state.db.blocked_ask(&run_id).unwrap().is_none(),
        "提问有结论后必须清掉挂起标记"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 宿主重启时**已过截止时刻**的提问：不再等，直接以「超时」结论落成工具结果，
/// 让模型拿到与正常超时逐字相同的说明（而不是一句「结果缺失」）。
///
/// 反向对照：`remaining_timeout` 若忽略标记里的截止时刻（一律给完整时限），本用例会在
/// 「超时后立刻继续」处红（会卡住等满 30 分钟直到测试超时）。
#[tokio::test]
async fn 重启时提问已过期则按超时结论继续() {
    let (state, dir) = test_state("ask-resume-expired");
    enable_all_tools(&dir);
    let stub = stub_llm(vec![sse_finish_task(None, "按自己的判断继续了")]).await;
    point_at_stub(&state, &stub);
    let (sid, run_id) = session_with_run(&state, &dir, "帮我定一个鉴权方式");

    let ask_args = serde_json::json!({
        "questions": [{
            "question": "用哪种鉴权？",
            "header": "鉴权",
            "options": [
                {"label": "Cookie", "description": "浏览器自动携带"},
                {"label": "Bearer", "description": "需要显式带上头"}
            ]
        }]
    });
    let calls = serde_json::json!([{
        "id": "call_ask",
        "type": "function",
        "function": {"name": "ask_user_question", "arguments": ask_args.to_string()}
    }])
    .to_string();
    state
        .db
        .insert_message(
            &sid,
            crate::platform::db::NewMessage::assistant_calls(None, &calls),
        )
        .unwrap();
    state
        .db
        .set_blocked_ask(
            &run_id,
            &crate::platform::db::BlockedAsk {
                call_id: "call_ask".into(),
                // 截止时刻在过去（重启前就已经等超时了）。
                deadline_unix: crate::platform::clock::unix_secs().saturating_sub(1),
            },
        )
        .unwrap();

    let running = spawn_run(state.clone(), run_id.clone());
    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("已过截止时刻的提问必须立刻按超时结论继续")
        .expect("任务不应 panic");

    assert_eq!(state.db.get_run(&run_id).unwrap().unwrap().status, "done");
    let msgs = state.db.list_messages(&sid).unwrap();
    let row = msgs
        .iter()
        .find(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some("call_ask"))
        .expect("应有提问的工具结果行");
    let body = row.tool_result.clone().unwrap_or_default();
    assert!(
        body.contains("超时"),
        "过期提问的结论必须是「等待用户回答超时」: {body}"
    );
    assert!(
        !body.contains("工具结果缺失"),
        "过期提问不得落成中断占位: {body}"
    );

    stub.server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 环境段的 shell 事实必须逐项取自进程实测的 `state.tools.shell_info()`。
///
/// 守的失败模式：`shell_facts` 若回退成写死的 `pwsh`，本机实际是 powershell / bash / cmd 时，
/// 提示词会教模型用错 shell 语法，而其它用例全绿。
///
/// 反向对照：把 `shell_facts` 的 `key` 改成常量 `"pwsh"` → 本机非 pwsh 时第一条断言红。
#[test]
fn 环境段的shell事实取自进程实测() {
    let (state, dir) = test_state("agent-shell-facts");
    let info = state.tools.shell_info();
    let facts = crate::engine::agent::system_assembly::shell_facts(&state);
    assert!(
        ["pwsh", "powershell", "bash", "cmd"].contains(&facts.key),
        "key 必须是四支实测取值之一: {}",
        facts.key
    );
    assert_eq!(
        facts.key,
        crate::tools::shell::shell_key(&info.program.to_string_lossy()),
        "key 必须由实测 program 经 shell_key 映射得来"
    );
    assert_eq!(facts.flag, info.flag, "flag 必须取实测 ShellInfo");
    assert_eq!(
        facts.is_powershell, info.is_powershell,
        "is_powershell 必须取实测 ShellInfo"
    );
    assert_eq!(
        facts.key == "pwsh" || facts.key == "powershell",
        facts.is_powershell,
        "PowerShell 系 key 必须与 is_powershell 一致: {} {}",
        facts.key,
        facts.is_powershell
    );
    let _ = std::fs::remove_dir_all(&dir);
}
