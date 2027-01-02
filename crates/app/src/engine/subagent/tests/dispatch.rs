//! 派发与续接：真的建出子会话与 run、角色钉住、删除连带。
//!
//! 夹具与 import 由父模块 `subagent::tests` 提供（`use super::*;`）。

use super::*;

#[tokio::test]
async fn 派发会真的建出子会话与任务并走spawn_run() {
    let (state, parent, dir) = with_parent("sub-dispatch");
    let out = super::request(&state, &parent, 0, &json!({"task": "核对一下构建脚本"}));
    assert_eq!(out["ok"], true, "派发应成功: {out}");
    let child = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    let run_id = out["teammate"]["run_id"].as_str().expect("缺 run_id");
    // 子会话必须回指派发者（否则右栏与回注都找不到它）。
    let s = state.db.get_session(child).unwrap().expect("子会话应存在");
    assert_eq!(s.parent_session_id.as_deref(), Some(parent.as_str()));
    // 任务必须真的落在库里（不是只在返回值里）。
    let run = state.db.get_run(run_id).unwrap().expect("子任务应存在");
    assert_eq!(run.session_id, child);
    assert!(
        matches!(run.status.as_str(), "pending" | "running" | "done"),
        "任务状态应是 pending/running/done 之一: {}",
        run.status
    );
    // 收尾：本次派发真的启动了执行器（mock 分支），不等它跑完就取消，
    // 免得它在测试结束时还在写库。
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 派发必须走登记回调而不是裸spawn() {
    // 结构判据（不是行为测试）：跑一次真实派发要起执行器与 LLM，秒级到分钟级；
    // 而「有没有裸 spawn」一旦被改回来不会有任何编译错误——只有真出事时才发现。
    // 见 `.coder/memory/验证方法与工作区卫生.md`「不是所有改动都值得写行为测试」。
    //
    // 反向对照：把 `dispatch` 里那行 `state.runs.spawn_run(&run.id)` 换成
    // `tokio::spawn(async {})` → 本用例红。
    // 判据扫**两份文件**：`start_task` 与其他派活实现住在 `subagent/dispatch.rs`，
    // 只扫 `subagent.rs` 会让本判据随文件切分静默失联（实现搬走了、断言却还在旧文件里找）。
    let src = concat!(
        include_str!("../../subagent.rs"),
        "\n",
        include_str!("../../subagent/dispatch.rs")
    );
    assert!(
        !src.contains("tokio::spawn("),
        "子代理派发不得裸 spawn：panic 后 finalize 不会执行，子会话的 \
         idx_runs_one_active 会永久拦住它后续的每一次派发"
    );
    assert!(
        src.contains("state.runs.spawn_run(&run.id)"),
        "派发必须经 `RunManager::spawn_run`（登记的实现就是 agent::spawn_run，带 panic 兜底）"
    );
}

/// 删父会话必须连带删掉它的子代理会话。
///
/// 为什么（7x24 的资源有界）：子代理会话不进侧栏，用户**没有单独的删除入口**；
/// 父会话删掉后它们会变成「既看不见也删不掉」的孤儿——库只涨不缩，且没有任何界面
/// 读数会提示。反向对照：把 `delete_session` 里那个 children 循环删掉 → 本用例红。
#[test]
fn 删父会话一并删掉子代理会话() {
    let (state, parent, dir) = with_parent("sub-del-cascade");
    let (child, _run) = seed_active_child(&state, &parent, "跟着父会话走");
    state.db.delete_session(&parent).expect("删父会话失败");
    assert!(state.db.get_session(&parent).unwrap().is_none());
    assert!(
        state.db.get_session(&child).unwrap().is_none(),
        "子代理会话不得变成孤儿（它不在侧栏，用户删不掉它）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 派发者会话不存在时不回注也不建会话() {
    let (state, parent, dir) = with_parent("sub-parent-gone");
    let (child, run_id) = seed_active_child(&state, &parent, "孤儿");
    state.db.finish_run_or_log(&run_id, "done", None);
    state.db.delete_session(&parent).unwrap();
    super::on_child_finished(&state, &child, &run_id, "done", None);
    assert!(
        state.db.get_session(&parent).unwrap().is_none(),
        "回注不得把被删的父会话重建出来"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 派发可以指定角色：子会话的 `effective` 必须是它。
///
/// 守的失败模式：`role` 参数写进了工具定义、却没人读——计划里写了、描述里写了，
/// 实际影响为零，而调用方以为派给了指定角色。
///
/// 反向对照：把 `dispatch` 里那段 `session_roles::set` 删掉 → 本用例红
/// （`effective` 会回落到全局默认 `coder`）。
#[tokio::test]
async fn 派发可指定角色且真的钉在子会话上() {
    let _pin = crate::test_support::pin_data_dir("sub-role-custom");
    let (state, parent, dir) = with_parent("sub-role");
    let root = crate::prompt::roles::root();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("probe.md"),
        "---\nname: 探针执行者\ndispatchable: true\n---\n只做探针任务。\n",
    )
    .unwrap();
    let out = super::request(
        &state,
        &parent,
        0,
        &json!({"task": "干点活", "role": "probe"}),
    );
    assert_eq!(out["ok"], true, "派发应成功: {out}");
    let child = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    assert_eq!(
        crate::config::session_roles::effective(&state.db, child),
        "probe",
        "`effective` 是「子代理实际用谁」的唯一判据"
    );
    let run_id = out["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 派发指定角色

/// 未知角色必须 `ok:false` 并**列出可选项**，不许静默回落到默认。
///
/// 回落是这里最坏的形态：「我派给了 X，实际是 general-purpose」，两边都看不出异常。
/// 反向对照：把 `dispatch` 里的 `exists` 校验删掉（直接采用传入 id）→ 本用例红。
#[tokio::test]
async fn 派发未知角色报错并列出可选() {
    let (state, parent, dir) = with_parent("sub-role-bad");
    let out = super::request(
        &state,
        &parent,
        0,
        &json!({"task": "干点活", "role": "nope"}),
    );
    assert_eq!(out["ok"], false, "未知角色必须拒绝: {out}");
    let msg = out["error"].as_str().unwrap_or_default();
    assert!(msg.contains("nope"), "错误要点名用户给的那个 id: {msg}");
    assert!(
        msg.contains("general-purpose") && msg.contains("coder"),
        "错误里必须列出可选 id（模型据此改正，否则只能盲猜）: {msg}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 不可派发的角色（入口角色 `coder`）必须被拒，并列出**可派发**的 id + 替代动作。
///
/// 守的失败模式：`coder` 是入口角色，但 `dispatchable` 缺省 false（不作为子代理派发）；
/// 静默回落成 `general-purpose` 同样是错：「我派给了 X」与「实际在跑的是 Y」永远对不上号。
///
/// 反向对照（已实测）：把 `request` 里的 `Some(r) if !r.dispatchable =>` 分支删掉
/// （退回只看 `find` 是否有结果）→ `ok` 变 true 并真的建出队友会话，第一条断言红。
#[tokio::test]
async fn 不可派发的角色被拒并列出可派发清单() {
    let (state, parent, dir) = with_parent("sub-role-nodispatch");
    let out = super::request(
        &state,
        &parent,
        0,
        &json!({"task": "干点活", "role": "coder"}),
    );
    assert_eq!(out["ok"], false, "不可派发角色必须拒绝: {out}");
    assert!(
        state.db.count_children(&parent).unwrap() == 0,
        "拒绝必须发生在建会话之前（否则名册里会留下一个没人用的空队友）"
    );
    let msg = out["error"].as_str().unwrap_or_default();
    assert!(msg.contains("coder"), "错误要点名用户给的那个 id: {msg}");
    assert!(
        msg.contains("不能作为队友派发"),
        "要说清是「不能这样用」而不是「不存在」: {msg}"
    );
    assert!(
        msg.contains("general-purpose"),
        "错误里必须列出可派发的 general-purpose（模型据此改正，否则只能盲猜）: {msg}"
    );
    // 可派发清单那一段里不得再出现 coder 自己（错误开头当然要点它的名）。
    let list_part = msg.split("可派发的角色：").nth(1).unwrap_or_default();
    assert!(
        !list_part.is_empty() && !list_part.contains("coder"),
        "可派发清单里不得再出现 coder 自己: {msg}"
    );
    // 反证：同一夹具下派可派发角色仍然成功——拒绝只针对投放判据，不是把派发整体关掉。
    let ok = super::request(
        &state,
        &parent,
        0,
        &json!({"task": "干点活", "role": "general-purpose"}),
    );
    assert_eq!(ok["ok"], true, "可派发角色不该被拦: {ok}");
    let run_id = ok["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 未声明 `dispatchable: true` 的普通用户角色被拒时，归因应是「未声明 dispatchable」，
/// 而不是 coder 那套「依赖只有主会话才有的东西」。
///
/// 守的失败模式：dispatchable 缺省反转后，普通用户角色与 coder 走同一分支，
/// 旧文案把它们误归因成「需要主会话能力」，还指错修法。
#[tokio::test]
async fn 未声明dispatchable的用户角色被拒时归因准确() {
    let _pin = crate::test_support::pin_data_dir("sub-role-user-nodispatch");
    let (state, parent, dir) = with_parent("sub-role-user-nodispatch");
    let rroot = crate::prompt::roles::root();
    std::fs::create_dir_all(&rroot).unwrap();
    std::fs::write(rroot.join("writer.md"), "---\nname: 写手\n---\n写正文。\n").unwrap();
    let out = super::request(
        &state,
        &parent,
        0,
        &json!({"task": "干点活", "role": "writer"}),
    );
    assert_eq!(out["ok"], false, "未声明 dispatchable 必须拒绝: {out}");
    let msg = out["error"].as_str().unwrap_or_default();
    assert!(msg.contains("writer"), "错误要点名角色: {msg}");
    assert!(
        msg.contains("不能作为队友派发"),
        "要说清是「不能这样用」而不是「不存在」: {msg}"
    );
    assert!(
        msg.contains("未声明") && msg.contains("dispatchable: true") && msg.contains("缺省 false"),
        "普通用户角色应归因到未声明 dispatchable（缺省不可派发）: {msg}"
    );
    assert!(
        !msg.contains("依赖只有主会话才有的东西"),
        "不得把普通用户角色误归因成依赖主会话能力: {msg}"
    );
    assert!(
        msg.contains("general-purpose"),
        "错误里仍要列出可派发清单: {msg}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 不指定角色 = 缺省子代理（`general-purpose`），**并钉住**（不是「跟随全局默认」）。
///
/// 反向对照（实测）：把 `bind` 改成 `None`（不写绑定）→ 本用例红。
/// 用例特意先把**全局默认**改成 `coder`：不钉住时子代理会跟着变成 coder，
/// 差异因此可见——这也是本用例存在的理由（固定值断言本身在两种实现下都可能绿）。
#[tokio::test]
async fn 派发不指定角色就是缺省子代理并钉住() {
    let (state, parent, dir) = with_parent("sub-role-default");
    crate::prompt::roles::select(&state.db, crate::prompt::roles::DEFAULT_ID)
        .expect("设为入口默认角色失败");
    let out = super::request(&state, &parent, 0, &json!({"task": "干点活"}));
    assert_eq!(out["ok"], true, "派发应成功: {out}");
    let child = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    assert_eq!(
        out["teammate"]["role"],
        crate::prompt::roles::GENERAL_PURPOSE_ID,
        "缺省 role 是 general-purpose"
    );
    assert_eq!(
        crate::config::session_roles::effective(&state.db, child),
        crate::prompt::roles::GENERAL_PURPOSE_ID,
        "缺省角色必须是 general-purpose，且不能被全局默认（coder）带走"
    );
    let run_id = out["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 续接在**同一个子会话**里建新 run：历史保留，新指令只追加，不新建队友。
#[tokio::test]
async fn 续接在同一子会话里承接历史() {
    let (state, parent, dir) = with_parent("team-continue");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let child = idle["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");

    // 模拟第一轮：任务、结论都落库，run 终态。
    let run1 = state
        .runs
        .create_with_images(child, "第一轮任务", None)
        .expect("建第一轮失败");
    state
        .db
        .insert_message(
            child,
            crate::platform::db::NewMessage {
                role: "user",
                content: Some("第一轮任务"),
                ..Default::default()
            },
        )
        .unwrap();
    state
        .db
        .insert_message(
            child,
            crate::platform::db::NewMessage {
                role: "assistant",
                content: Some("第一轮结论：A 已修好"),
                ..Default::default()
            },
        )
        .unwrap();
    state.db.finish_run_or_log(&run1.id, "done", None);

    let out = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "把 A 再加一个回归测试" }),
    );
    assert_eq!(out["ok"], true, "续接应成功: {out}");
    let child2 = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    assert_eq!(child2, child, "续接必须落在同一个子会话，而不是新建一个");
    let run2 = state
        .db
        .get_run(out["teammate"]["run_id"].as_str().expect("缺 run_id"))
        .unwrap()
        .expect("第二轮 run 应存在");
    assert_eq!(run2.user_content, "把 A 再加一个回归测试");
    assert_ne!(run2.id, run1.id, "续接必须是新 run");

    let history = state.db.load_history(child).unwrap();
    let text: Vec<&str> = history
        .iter()
        .filter_map(|m| m.content.as_deref())
        .collect();
    assert!(text.contains(&"第一轮任务"), "历史缺第一轮任务: {text:?}");
    assert!(
        text.contains(&"第一轮结论：A 已修好"),
        "续接必须承接第一轮结论: {text:?}"
    );
    assert_eq!(
        crate::config::session_roles::effective(&state.db, child),
        "general-purpose",
        "续接不能改变角色绑定"
    );
    state.runs.request_cancel(&run2.id);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 运行中插话

/// 队友在跑时 `insert=true` 把话并进**当前那一轮**：不新建 run，内容落进待注入队列。
///
/// 守的失败模式：把「插话」做成「再建一轮」——回执看起来一样，而队友丢掉正在做的上下文、
/// 用户以为只补了一句话。reverse control：把 `insert_to_running` 里那次 `request_input`
/// 换成 `start_task` → 「最新一轮仍是原 run」与「待注入队列里没有这段话」两条断言同时红。
#[tokio::test]
async fn 运行中插话并进当前那一轮而不是新建一轮() {
    let (state, parent, dir) = with_parent("sub-insert-run");
    let (child, run_id) = seed_active_child(&state, &parent, "插一句话的队友");
    // `seed_active_child` 只建库行，没有内存 entry；而 `request_input` 只认活跃 entry
    // （无 entry → `Ok(None)` 且不入库），所以显式注册，模拟「主循环已经在跑」。
    let sink = state
        .runs
        .ensure_active(&run_id, &child)
        .expect("注册 entry");
    let out = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": child, "task": "只改前端，后端别动", "insert": true }),
    );
    assert_eq!(out["ok"], true, "插话应成功: {out}");
    assert_eq!(out["inserted"], true, "回执必须带 inserted=true: {out}");
    assert_eq!(out["run_id"], run_id, "插入的目标必须是正在跑的那一轮");
    // 没有新建 run：最新一轮仍是原来那条。
    let latest = state
        .db
        .latest_run(&child)
        .expect("读最近一轮失败")
        .expect("应至少有原来那一轮");
    assert_eq!(latest.id, run_id, "插话不得新建 run（否则队友丢上下文）");
    // 内容真的进了待注入队列（而不是只写在返回值里）。
    let pending: Vec<String> = sink.take_inputs().into_iter().map(|p| p.content).collect();
    assert!(
        pending.iter().any(|c| c == "只改前端，后端别动"),
        "待注入队列里应有这段话: {pending:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 队友空闲时 `insert=true` 必须被拒，并给出可执行的出路（去掉 insert 直接派活）。
///
/// 守的失败模式：把「没在跑」当成功回一句「已插入」——内容根本没写进任何队列，
/// 而模型以为队友看到了（`.coder/rules/服务器权威.md`：错误不得压成成功）。
/// reverse control：把 `insert_to_running` 的无活跃 entry 分支改成 `start_task` →
/// `ok` 变 true 且真的建出新一轮，前两条断言红。
#[tokio::test]
async fn 空闲时插话被拒并指路到普通派活() {
    let (state, parent, dir) = with_parent("sub-insert-idle");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let child = idle["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    let out = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "补充一句", "insert": true }),
    );
    assert_eq!(out["ok"], false, "空闲时插话必须被拒: {out}");
    assert_eq!(out["inserted"], false, "不得谎报已插入: {out}");
    let msg = out["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains("去掉 insert"),
        "拒结必须给出可执行的替代动作（模型据此改正）: {msg}"
    );
    assert!(
        state.db.latest_run(child).unwrap().is_none(),
        "拒绝不得建出 run"
    );
    // 反证：同一夹具去掉 insert 就能派活——拒绝只针对「没有可插入的轮次」，
    // 不是把派活整体关掉。
    let ok = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "补充一句" }),
    );
    assert_eq!(ok["ok"], true, "普通派活不该被拦: {ok}");
    let run_id = ok["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 账户竞态：内存 entry 还在、库里这一轮已经收尾 → 插入必须如实报失败。
///
/// 守的失败模式：`request_input` 回 `Ok(None)` 时代码把它当成成功（`let _ = ...`），
/// 回执说「已插入」而文字没有落库。reverse control：把 `Ok(None)` 分支改成和
/// `Ok(Some(_))` 同一回执 → 本用例 `inserted == false` 断言红。
#[tokio::test]
async fn 插话遇上一轮刚好结束时如实报失败() {
    let (state, parent, dir) = with_parent("sub-insert-race");
    let (child, run_id) = seed_active_child(&state, &parent, "刚好收尾的队友");
    let _sink = state
        .runs
        .ensure_active(&run_id, &child)
        .expect("注册 entry");
    // 库里先终态，内存 entry 还在（真实竞态窗口的同一形态）。
    state.db.finish_run_or_log(&run_id, "done", None);
    let out = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": child, "task": "补充一句话", "insert": true }),
    );
    assert_eq!(out["ok"], false, "插不进去时必须报失败: {out}");
    assert_eq!(out["inserted"], false, "不得谎报已插入: {out}");
    let msg = out["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains("没有被写入"),
        "要明说「这段话没有被写入」，而不是「已插入」: {msg}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 角色声明的 model

fn model(name: &str, base: &str) -> crate::config::settings::ModelCfg {
    crate::config::settings::ModelCfg {
        name: name.into(),
        base_url: base.into(),
        model: format!("{name}-id"),
        ..Default::default()
    }
}

fn write_role_file(id: &str, body: &str) {
    let root = crate::prompt::roles::root();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(format!("{id}.md")), body).unwrap();
}

/// 角色声明的 `model` 合法 → 真的写进子会话的 `session_models`，解析出来的模型就是它。
///
/// 守的失败模式：frontmatter 加了键却没人读（提示词里写了、行为为零），
/// 或只校验不落库（子会话实际仍跑全局默认模型）。
///
/// 反向对照：把 `request` 里的 `session_models::set` 那段删掉 → 第一条断言红。
#[tokio::test]
async fn 派发按角色model绑定子会话模型() {
    let _pin = crate::test_support::pin_data_dir("sub-role-model");
    let (state, parent, dir) = with_parent("sub-role-model");
    crate::config::settings::save_models(
        &state.db,
        &[model("A", "http://a"), model("B", "http://b")],
        "A",
    )
    .unwrap();
    write_role_file(
        "picked",
        "---\nname: 选模型的角色\ndispatchable: true\nmodel: B\n---\n只做探针任务。\n",
    );
    let out = super::request(
        &state,
        &parent,
        0,
        &json!({"task": "干点活", "role": "picked"}),
    );
    assert_eq!(out["ok"], true, "派发应成功: {out}");
    let child = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    assert_eq!(
        crate::config::session_models::get(&state.db, child).as_deref(),
        Some("B"),
        "角色声明的 model 必须写进子会话的会话级模型指定"
    );
    assert_eq!(
        crate::config::settings::active_model_for_session(&state.db, Some(child))
            .map(|m| m.name)
            .as_deref(),
        Some("B"),
        "子会话实际解析到的必须是 B（不是全局默认 A）"
    );
    let run_id = out["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 角色 `model` 非法（不在列表里）或已停用（Base URL 为空）→ 当场 `ok:false`，
/// 文案列出可用模型名，且**没有建出任何子会话**。
///
/// 守的失败模式：先建会话再校验/收回（失败时名册里多一个无人认领的空队友），
/// 或错误文案不列可用模型（模型只能盲猜）。
///
/// 反向对照：把 `request` 里的 `role_model` 校验那整段删掉 → 第一、二条 `ok` 断言红
/// （派发直接成功并绑上了非法名字）。
#[tokio::test]
async fn 角色model非法或停用时拒绝且不留子会话() {
    let _pin = crate::test_support::pin_data_dir("sub-role-model-bad");
    let (state, parent, dir) = with_parent("sub-role-model-bad");
    crate::config::settings::save_models(&state.db, &[model("A", "http://a"), model("C", "")], "A")
        .unwrap();
    write_role_file(
        "bad",
        "---\nname: 未知模型\ndispatchable: true\nmodel: nope\n---\n正文。\n",
    );
    write_role_file(
        "off",
        "---\nname: 停用模型\ndispatchable: true\nmodel: C\n---\n正文。\n",
    );
    for (role_id, needle) in [("bad", "不在模型列表中"), ("off", "已被停用")] {
        let out = super::request(
            &state,
            &parent,
            0,
            &json!({"task": "干点活", "role": role_id}),
        );
        assert_eq!(out["ok"], false, "非法/停用的角色 model 必须拒绝: {out}");
        let msg = out["error"].as_str().unwrap_or_default();
        assert!(msg.contains(needle), "要点明为什么不行: {msg}");
        assert!(
            msg.contains("可用模型") && msg.contains('A'),
            "错误里必须列出可用模型名（模型据此改正）: {msg}"
        );
        let listed = msg.split("可用模型：").nth(1).unwrap_or_default();
        assert!(!listed.contains('C'), "停用模型不得出现在可用清单里: {msg}");
    }
    assert_eq!(
        state.db.count_children(&parent).unwrap(),
        0,
        "拒绝必须发生在建会话之前（不得留下空队友）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 角色未声明 `model` → 不给子会话写 `session_models`（沿用父会话回落 / 全局默认）。
///
/// 守的失败模式：给未声明 model 的队友硬写一个默认模型名——盖死父会话回落。
///
/// 反向对照：把 `request` 里 `if let Some(m) = role_model` 改成无条件写一个名字 → 本用例红。
#[tokio::test]
async fn 角色未声明model不写会话级模型() {
    let (state, parent, dir) = with_parent("sub-role-nomodel");
    crate::config::settings::save_models(
        &state.db,
        &[model("A", "http://a"), model("B", "http://b")],
        "A",
    )
    .unwrap();
    let out = super::request(&state, &parent, 0, &json!({"task": "干点活"}));
    assert_eq!(out["ok"], true, "派发应成功: {out}");
    let child = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    assert_eq!(
        crate::config::session_models::get(&state.db, child),
        None,
        "未声明 model 不得写会话级模型（否则父会话回落永远看不到）"
    );
    assert_eq!(
        crate::config::settings::active_model_for_session(&state.db, Some(child))
            .map(|m| m.name)
            .as_deref(),
        Some("A"),
        "未声明也没父会话模型 → 走全局默认 A"
    );
    let run_id = out["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 删除忙回执与 `assign` 忙回执同形：顶层 `run_id` 之外还要带 `teammate` 对象
/// （名字 / 角色 / 会话 id / 状态 / run_id），两处不能各解一套形状。
///
/// 反向对照：把 `dismiss` 的忙回执去掉 `teammate` 字段 → 第三条断言红。
#[test]
fn 删除忙回执带teammate对象() {
    let (state, parent, dir) = with_parent("sub-dismiss-busy");
    let (child, run_id) = seed_active_child(&state, &parent, "忙碌的队友");
    let out = super::dismiss(&state, &parent, 0, &json!({"teammate": child}));
    assert_eq!(out["ok"], false, "队友在跑且未传 force 时必须拒绝: {out}");
    assert_eq!(out["busy"], true, "必须标 busy: {out}");
    assert_eq!(out["run_id"], run_id, "顶层 run_id 是活跃那一轮的");
    assert_eq!(out["teammate"]["session_id"], child);
    assert_eq!(out["teammate"]["run_id"], run_id);
    assert_eq!(out["teammate"]["status"], "pending");
    assert!(
        out["error"].as_str().unwrap_or_default().contains("正在跑"),
        "错误文案要说清是「正在跑」: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
