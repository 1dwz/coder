//! 派发闸门：深度、并发、任务正文与工具下发形状。
//!
//! 夹具与 import 由父模块 `subagent::tests` 提供（`use super::*;`）。

use super::*;

// ---------------------------------------------------------------- 上限与闸门

#[tokio::test]
async fn 子代理不能再派子代理() {
    let (state, parent, dir) = with_parent("sub-depth");
    let out = super::request(
        &state,
        &parent,
        super::MAX_DEPTH,
        &json!({"task": "干点活"}),
    );
    assert_eq!(out["ok"], false, "深度到顶必须拒绝: {out}");
    let msg = out["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains(&super::MAX_DEPTH.to_string()),
        "拒绝文案要点出上限值（模型据此改做法）: {msg}"
    );
    // 反证：同一份参数在深度 0 下**不会**因为深度被拒（可能因别的原因失败，
    // 但错误文案里不得再出现深度上限那句话）。
    let ok_depth = super::request(&state, &parent, 0, &json!({"task": "干点活"}));
    assert!(
        !ok_depth["error"]
            .as_str()
            .unwrap_or_default()
            .contains("深度上限"),
        "深度 0 不该被深度闸门拦下: {ok_depth}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 并发上限按正在跑的子代理数裁() {
    let (state, parent, dir) = with_parent("sub-concurrency");
    for i in 0..super::MAX_ACTIVE_TEAMMATES {
        seed_active_child(&state, &parent, &format!("子{i}"));
    }
    assert_eq!(
        state.db.count_active_children(&parent).unwrap(),
        super::MAX_ACTIVE_TEAMMATES,
        "夹具没造够活跃子代理，后面的断言就是空转"
    );
    let out = super::request(&state, &parent, 0, &json!({"task": "再来一个"}));
    assert_eq!(out["ok"], false, "已达上限必须拒绝: {out}");
    let msg = out["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains(&super::MAX_ACTIVE_TEAMMATES.to_string()),
        "文案要点出上限值: {msg}"
    );
    // 上限只数「正在跑」：把一个子代理收尾，闸门立刻放行（否则跑完的会永久占位）。
    let (_, run_id) = seed_active_child(&state, &parent, "要收尾的");
    state.db.finish_run_or_log(&run_id, "done", None);
    assert_eq!(
        state.db.count_active_children(&parent).unwrap(),
        super::MAX_ACTIVE_TEAMMATES,
        "收尾一个之后活跃数应回落到上限（夹具里一共 MAX+1 个）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn 任务正文必须自包含且有上限() {
    let (state, parent, dir) = with_parent("sub-task");
    // request 的 task 可选：空 task 只建一个空闲队友，不算错误。
    let idle = super::request(&state, &parent, 0, &json!({ "task": "   " }));
    assert_eq!(idle["ok"], true, "空 task 应只建空闲队友: {idle}");
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    // 真正派活时必须给正文。
    let empty = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "   " }),
    );
    assert_eq!(empty["ok"], false, "空任务必须拒绝: {empty}");
    let huge = super::request(
        &state,
        &parent,
        0,
        &json!({ "task": "x".repeat(super::MAX_TASK_BYTES + 1) }),
    );
    assert_eq!(huge["ok"], false, "超长任务必须拒绝: {huge}");
    let msg = huge["error"].as_str().unwrap_or_default();
    assert!(
        msg.contains(&super::MAX_TASK_BYTES.to_string()),
        "文案要点出字节上限: {msg}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 子代理会话**不挂提问通道**。
///
/// 结构判据（跑真实工具轮要起执行器，成本远大于这条不变量）：子代理的问题卡片落在
/// **它自己的**会话里，而那个会话不进侧栏——用户在主视图看不到，只会挂到超时。
/// 修法是执行期不给 `AskHandle`（`ask::execute` 的 `None` 分支当场如实拒绝）。
///
/// 反向对照（已实测）：把 `tool_round.rs` 里 `if subagent_depth == 0 { … }` 的包裹去掉
/// → 第一处 `expect` 就红（找不到深度闸门）。
#[test]
fn 子代理会话不挂提问通道() {
    let src = include_str!("../../agent/tool_round.rs");
    let guard = src
        .find("if subagent_depth == 0 {")
        .expect("找不到深度闸门：提问通道必须只给主会话");
    let ask = src
        .find(".with_ask(")
        .expect("找不到 with_ask 调用点——本判据需要跟着实现更新");
    assert!(
        guard < ask,
        "提问通道必须包在深度闸门里：子代理会话拿不到 AskHandle，否则它的问题会挂到超时"
    );
}

/// 子代理会话的 `<capabilities>` **不含**「可派发的角色」：它不能再派（深度上限 1）。
///
/// 列了会怎样：模型以为自己能再拆一层，于是把活推给下一个子代理，而那一步必然失败
/// （`depth >= MAX_DEPTH`）——白付一份 token 换一次错误。
///
/// 反向对照：把 `capabilities_text` 里的 `can_dispatch` 判据删掉 → 本用例红。
///
/// 主会话这一段还必须带组队判定记号、且不再自带旧阈值「跨多个文件」（触发条件与最小活
/// 清单只以基础规则为准）：把 `roles_section` 导语改回旧版 → 记号断言与「不含跨多个文件」
/// 断言同时红。
#[tokio::test]
async fn 子代理会话不列可派发的角色() {
    let (state, parent, dir) = with_parent("sub-role-cap");
    let out = super::request(&state, &parent, 0, &json!({"task": "干点活"}));
    assert_eq!(out["ok"], true, "派发应成功: {out}");
    let child = out["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    let cwd = state.db.get_session(&parent).unwrap().unwrap().cwd;
    // 主会话：这一段必须在（否则模型不知道有角色可派）。
    let parent_caps =
        crate::engine::agent::capabilities_text(&cwd, state.as_ref(), Some(&parent), "").await;
    assert!(
        parent_caps.contains("可派发的角色"),
        "主会话必须看到可派发的角色清单: {parent_caps}"
    );
    // 只有名单不够：模型会把「列出来的东西」当成可选菜单，默认仍是自己干。
    // 反向对照：把 `roles_section` 的引导语改回「参数填 id（左列，不是名称）：」→ 本断言红。
    assert!(
        parent_caps.contains("不是展示清单"),
        "角色清单必须带「判定该派就派」的指引，否则它只是一串 id: {parent_caps}"
    );
    // 导语必须接上基础规则的组队判定记号，且不得再自带旧阈值「跨多个文件」：
    // 阈值与最小活清单只有一个作者（base/subagents.md）。
    assert!(
        parent_caps.contains(crate::prompt::builtin::TEAM_GATE_MARKER),
        "可派发的角色导语必须含组队判定记号 `{}`（否则模型只看到 id、不知道动手前要先判定）: {parent_caps}",
        crate::prompt::builtin::TEAM_GATE_MARKER
    );
    assert!(
        !parent_caps.contains("跨多个文件"),
        "可派发的角色导语不得再自带旧阈值「跨多个文件」——判据只以基础规则为准: {parent_caps}"
    );
    let child_caps =
        crate::engine::agent::capabilities_text(&cwd, state.as_ref(), Some(child), "").await;
    assert!(
        !child_caps.contains("可派发的角色"),
        "子代理不能再派，不该为这份清单付费: {child_caps}"
    );
    let run_id = out["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(run_id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 无会话上下文（预览端点 `?cwd=` 形态）也要列出可派发角色：`None` 不是「不能派」，
/// 只是「还没有会话」——与 `tool_assembly` 同一取向（那里 `session == None` 时队友工具照常下发）。
///
/// 守的失败模式：旧实现只在 `Some(sid)` 时才列，`/api/prompt?cwd=…` 比真实运行少一段，
/// 「预览与运行同源」不成立，而两边都不报错。
///
/// 反向对照：把 `capabilities_text` 的 `unwrap_or(true)` 改回「只在 Some 时列」→ 本用例红。
#[tokio::test]
async fn 无会话上下文的预览也列可派发角色() {
    let _pin = crate::test_support::pin_data_dir("sub-role-caps-nosession");
    let (state, parent, dir) = with_parent("sub-role-caps-nosession");
    let cwd = state.db.get_session(&parent).unwrap().unwrap().cwd;
    let caps = crate::engine::agent::capabilities_text(&cwd, state.as_ref(), None, "").await;
    assert!(
        caps.contains("## 可派发的角色"),
        "没有会话上下文（预览）也必须看到可派发的角色清单: {caps}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `team_tools=false` 的角色契约不列「可派发的角色」段：与 `request_teammate` 的下发门同判据。
///
/// 守的失败模式：主会话绑了一个没开 team_tools 的角色，工具集里没有 `request_teammate`，
/// 上下文却仍然指着清单叫模型去派——一份空承诺。
///
/// 反向对照：把 `system_assembly` 里的 `&& policy.allows(REQUEST_TOOL)` 删掉 → 本用例红。
#[tokio::test]
async fn team_tools关闭时能力段不列可派发角色() {
    let _pin = crate::test_support::pin_data_dir("sub-role-caps-team-off");
    let (state, parent, dir) = with_parent("sub-role-caps-team-off");
    let cwd = state.db.get_session(&parent).unwrap().unwrap().cwd;
    crate::config::session_roles::set(
        &state.db,
        &parent,
        Some(crate::prompt::roles::GENERAL_PURPOSE_ID),
    )
    .unwrap();
    let caps =
        crate::engine::agent::capabilities_text(&cwd, state.as_ref(), Some(&parent), "").await;
    assert!(
        !caps.contains("可派发的角色"),
        "team_tools=false 的角色契约不得在上下文里列可派发角色: {caps}"
    );
    // 反证：绑回 team_tools=true 的 coder 后这段又出现——拒绝只针对开关，不是把清单关掉。
    crate::config::session_roles::set(&state.db, &parent, Some(crate::prompt::roles::DEFAULT_ID))
        .unwrap();
    let caps =
        crate::engine::agent::capabilities_text(&cwd, state.as_ref(), Some(&parent), "").await;
    assert!(
        caps.contains("## 可派发的角色"),
        "team_tools=true 的 coder 应重新看到清单: {caps}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 「可派发的角色」段**只列真能派的**：`coder` 是入口角色但不可派发，
/// 列进这一段的后果模型真的会去派它，换回一个拒绝。
///
/// 守的失败模式（已由实测渲染文本确认）：这段原本把 `roles::list()` 全部塞进去，
/// `coder` 与可派发角色并列。
///
/// 反向对照（已实测）：把 `system_assembly` 里的 `crate::prompt::roles::dispatchable()` 改回
/// `crate::prompt::roles::list()` → 第一条断言红（段里又出现 `- coder`）。
#[tokio::test]
async fn 可派发的角色段不含入口角色coder() {
    let _pin = crate::test_support::pin_data_dir("sub-role-caps");
    let (state, parent, dir) = with_parent("sub-role-caps");
    let cwd = state.db.get_session(&parent).unwrap().unwrap().cwd;
    let caps =
        crate::engine::agent::capabilities_text(&cwd, state.as_ref(), Some(&parent), "").await;
    let at = caps
        .find("## 可派发的角色")
        .unwrap_or_else(|| panic!("主会话必须看到可派发的角色段: {caps}"));
    let rest = &caps[at..];
    // 只量**这一段**：后面还有命令 / 技能段，它们提到某个 id 与投放判据无关。
    let seg = match rest.find("\n## ") {
        Some(i) => &rest[..i],
        None => rest,
    };
    let listed: Vec<&str> = seg
        .lines()
        .filter_map(|l| l.strip_prefix("- "))
        .map(|l| l.split('（').next().unwrap_or_default())
        .collect();
    assert!(
        !listed.contains(&"coder"),
        "不可派发的入口角色 coder 不得进这一段的清单（模型会照它派）: {seg}"
    );
    assert!(
        listed.contains(&"general-purpose"),
        "可派发的 general-purpose 必须仍在清单里（否则模型再也派不到它）: {seg}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 队友忙时续接必须拒绝并返回当前 run_id；空闲后同一队友可继续派活。
#[tokio::test]
async fn 忙队友拒绝派活且返回run_id() {
    let (state, parent, dir) = with_parent("team-busy");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let child = idle["teammate"]["session_id"]
        .as_str()
        .expect("缺 session_id");
    let run = state
        .runs
        .create_with_images(child, "占着", None)
        .expect("建活跃 run 失败");

    let busy = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "再来一件" }),
    );
    assert_eq!(busy["ok"], false, "忙时必须拒绝: {busy}");
    assert_eq!(busy["busy"], true, "要区分「忙」与「失败」: {busy}");
    assert_eq!(busy["run_id"], run.id, "要返回当前 run_id: {busy}");

    state.db.finish_run_or_log(&run.id, "done", None);
    let ok = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "再来一件" }),
    );
    assert_eq!(ok["ok"], true, "空闲后应可派活: {ok}");
    let new_run = ok["teammate"]["run_id"].as_str().expect("缺 run_id");
    state.runs.request_cancel(new_run);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **忙回执的 `teammate` 与顶层 `run_id` 指向同一个活跃任务**，且带真实 status。
///
/// 守的失败模式（实测）：顶层有 `run_id` 而 `teammate.run_id` 是 null —— 两个消费者
/// （前端右栏与模型）各读到一半，读到 null 的那一边会去等一个不存在的轮次。
///
/// 反向对照：把 `teammate_json(..., None, None)` 改回去（`status`/`run_id` 都给 None）
/// → 第二、三条断言红。
#[tokio::test]
async fn 忙回执的teammate字段指向同一个活跃任务() {
    let (state, parent, dir) = with_parent("team-busy-shape");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let name = idle["teammate"]["name"].as_str().expect("缺 name");
    let child = idle["teammate"]["session_id"].as_str().expect("缺 id");
    let run = state
        .runs
        .create_with_images(child, "占着", None)
        .expect("建活跃 run 失败");

    let busy = super::assign(
        &state,
        &parent,
        0,
        &json!({ "teammate": name, "task": "再来一件" }),
    );
    assert_eq!(busy["ok"], false, "忙时必须拒绝: {busy}");
    assert_eq!(busy["run_id"], run.id, "顶层 run_id 是当前活跃任务: {busy}");
    assert_eq!(
        busy["teammate"]["run_id"], run.id,
        "teammate.run_id 必须与顶层同一个任务（不许 null）: {busy}"
    );
    assert_eq!(
        busy["teammate"]["status"], "pending",
        "要给出该活跃 run 的真实 status: {busy}"
    );
    assert_eq!(busy["teammate"]["name"], name, "{busy}");
    assert_eq!(busy["teammate"]["role"], "general-purpose", "{busy}");
    state.runs.request_cancel(&run.id);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 忙回执

/// **`SessionBusy` 竞态兜底的回执与「先判忙」那条同形**（`fill_busy_teammate`）。
///
/// 守的失败模式：`start_task` 在建 run 时撞上另一个入口抢先插行，这条路径曾经只回
/// `{busy, run_id}`、没有 `teammate` —— 与先判忙那条形状不一致，前端右栏读不到任务，
/// 也就是「顶层有 run_id、teammate 却是 null」的旧缺陷在竞态入口复发。
/// 它无法从 `assign` 的公开行为稳定触发（要挤在 check 与 insert 之间），所以直接打这个
/// 兜底函数。
///
/// 反向对照：把 `teammate_json(..., Some(&run_id))` 的最后一个实参改回 `None` →
/// 第二条断言红；把 `status.as_deref()` 改成 `None` → 第三条也红。
#[test]
fn 竞态兜底回执与先判忙同形() {
    let (state, parent, dir) = with_parent("team-busy-fill");
    let idle = super::request(&state, &parent, 0, &json!({ "role": "general-purpose" }));
    let child = state
        .db
        .get_session(idle["teammate"]["session_id"].as_str().expect("缺 id"))
        .expect("读队友失败")
        .expect("队友应存在");
    let run = state
        .runs
        .create_with_images(&child.id, "占着", None)
        .expect("建活跃 run 失败");
    // 只给 `start_task` 在竞态路径上会返回的那三个键。
    let mut err = json!({ "ok": false, "busy": true, "run_id": run.id });
    super::fill_busy_teammate(&state, &child, "general-purpose", &mut err);
    assert_eq!(err["ok"], false, "兜底不得把「忙」改写成成功: {err}");
    assert_eq!(
        err["teammate"]["run_id"], run.id,
        "teammate.run_id 必须与顶层同一个任务（不许 null）: {err}"
    );
    assert_eq!(
        err["teammate"]["status"], "pending",
        "要给出该活跃 run 的真实 status: {err}"
    );
    assert_eq!(err["teammate"]["session_id"], child.id, "{err}");
    assert_eq!(err["teammate"]["role"], "general-purpose", "{err}");
    state.runs.request_cancel(&run.id);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 下发侧：提问工具

/// **队友会话不下发 `ask_user_question`**（下发侧），执行期拒绝是第二道。
///
/// 守的失败模式：队友的问题卡片落在它自己的会话里，而那个会话不进侧栏——用户在主视图
/// 看不到，只能挂到超时。下发一个注定被拒的工具还会诱使模型白调一轮。
///
/// 反向对照：把 `drop_ask_def_for_subagent` 的 `retain` 删掉（变成空函数）→
/// 第二条断言红；把 `is_subagent` 判据去掉 → 第一条（主会话仍保留它）红。
#[test]
fn 队友会话不下发提问工具() {
    let mut defs = vec![
        crate::contracts::ToolDef {
            name: crate::engine::ask::TOOL_NAME.into(),
            description: String::new(),
            parameters: json!({}),
        },
        crate::contracts::ToolDef {
            name: "read_file".into(),
            description: String::new(),
            parameters: json!({}),
        },
    ];
    // 主会话：原样保留（不能因为「可能是队友」而把主会话的提问能力也摘掉）。
    let mut main = defs.clone();
    crate::tools::assembly::drop_ask_def_for_subagent(&mut main, false);
    assert!(
        main.iter().any(|d| d.name == crate::engine::ask::TOOL_NAME),
        "主会话必须保留 ask_user_question"
    );
    // 队友会话：摘掉它，其余不动。
    crate::tools::assembly::drop_ask_def_for_subagent(&mut defs, true);
    assert!(
        !defs.iter().any(|d| d.name == crate::engine::ask::TOOL_NAME),
        "队友会话不得下发 ask_user_question: {:?}",
        defs.iter().map(|d| d.name.clone()).collect::<Vec<_>>()
    );
    assert!(
        defs.iter().any(|d| d.name == "read_file"),
        "只摘提问工具，别顺手删别的"
    );
}

// ---------------------------------------------------------------- 下发侧：提问工具

/// 六个队友工具都在定义里，且 transcript 的 description 能自证「只读」。
///
/// 反向对照：把 `TRANSCRIPT_TOOL` 的定义删掉 → 第一条断言红（但工具名仍在 `resolve_builtin_tool`
/// 里，执行期照样能用——这正是「下发了却报未知工具」的反面形态，所以必须两条都守）。
#[test]
fn 六个队友工具都在定义里() {
    let names: Vec<String> = super::tool_defs().into_iter().map(|d| d.name).collect();
    for want in [
        super::REQUEST_TOOL,
        super::ASSIGN_TOOL,
        super::WAIT_TOOL,
        super::LIST_TOOL,
        super::DISMISS_TOOL,
        super::TRANSCRIPT_TOOL,
    ] {
        assert!(
            names.iter().any(|n| n == want),
            "缺工具定义 `{want}`（实际：{names:?}）"
        );
    }
    let transcript = super::tool_defs()
        .into_iter()
        .find(|d| d.name == super::TRANSCRIPT_TOOL)
        .expect("缺 transcript 定义");
    assert!(
        transcript.description.contains("只读"),
        "description 必须说明它是只读视图（否则模型会以为读一次就交付掉了）: {}",
        transcript.description
    );
}

/// `request_teammate` 的 description 是调用点最近的一段提示：调用前必须要求写组队判定，
/// 且上限读数与 `MAX_TEAMMATES` / `MAX_ACTIVE_TEAMMATES` 常量一致。
///
/// 守的失败模式：描述回到「想到『我自己也能做』时再问一句」的自我评估引导——判定被代理成
/// 一个永远为真的内心问题，模型看一眼就觉得不必派；或者上限数字被写死在文案里，常量改了
/// 文案仍报旧数，模型按旧上限做规划。
///
/// 改坏哪一处会红：
/// - 恢复旧描述的「我自己也能做」句 → 负断言红；
/// - 删掉 description 里的记号或 `marker = TEAM_GATE_MARKER` 实参 → 记号断言红；
/// - 改 `MAX_TEAMMATES` / `MAX_ACTIVE_TEAMMATES` / `MAX_ACTIVE_RUNS_PER_SESSION_GROUP`
///   的数值而不改描述里的数字 → 读数断言红。
#[test]
fn 请求队友工具描述要求先写组队判定() {
    let defs = super::tool_defs();
    let req = defs
        .iter()
        .find(|d| d.name == super::REQUEST_TOOL)
        .expect("工具定义缺 request_teammate");
    let d = &req.description;
    assert!(
        d.contains(crate::prompt::builtin::TEAM_GATE_MARKER),
        "request_teammate 描述缺组队判定记号：调用点不要求先写判定:\n{d}"
    );
    assert!(
        d.contains("不派"),
        "request_teammate 描述必须写明「判定为 `不派` 时不要调用本工具」:\n{d}"
    );
    assert!(
        !d.contains("我自己也能做"),
        "request_teammate 描述回到自我评估引导（「我自己也能做」）:\n{d}"
    );
    // 按完整十进制 token 比对（`format!` 从常量算），不做子串匹配：否则 `8` 会被
    // `16` 之类的数字误满足，改常量不改文案还能假绿。
    let numbers: Vec<String> = d
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    for (label, n) in [
        ("MAX_TEAMMATES", super::MAX_TEAMMATES),
        ("MAX_ACTIVE_TEAMMATES", super::MAX_ACTIVE_TEAMMATES),
        (
            "MAX_ACTIVE_RUNS_PER_SESSION_GROUP",
            crate::platform::db::Db::MAX_ACTIVE_RUNS_PER_SESSION_GROUP,
        ),
    ] {
        let decimal = format!("{n}");
        assert!(
            numbers.iter().any(|tok| tok == &decimal),
            "request_teammate 描述缺 {label} 的当前读数 {decimal}（数字集合：{numbers:?}）:\n{d}"
        );
    }
}

/// 队友工具描述必须要求续接前先判断同源：新任务与旧队友任务无关时新建队友，
/// 不 assign_task 到旧队友会话。
///
/// 守的失败模式（2026-12-28 实测事故）：父会话（orchestrator）把「外部调研」这个与
/// `prompt-auditor` 的审计任务完全无关的新任务，直接 `assign_task` 续接进了旧队友
/// 子会话。事故当时三个描述只写「申请后可以反复用 assign_task 派活」「避免重复建队」
/// 「给一个已申请的队友派活，或给它续接新指令」——没有一句要求先判断任务同源。
///
/// 改坏哪一处会红：
/// - 把 request_teammate / assign_task / list_teammates 任一描述改回旧句 → 反面断言点名；
/// - 删掉 assign_task 描述里的「同源」或「request_teammate」→ 正面断言点名；
/// - 删掉 request_teammate 描述的「不要 assign_task 到旧队友会话」或 list_teammates 描述的
///   「不要把新任务 assign_task 给不相关的旧队友」→ 正面断言点名。
#[test]
fn 队友工具描述要求续接前先判断同源() {
    let defs = super::tool_defs();
    let desc = |name: &str| {
        defs.iter()
            .find(|d| d.name == name)
            .unwrap_or_else(|| panic!("工具定义缺 {name}"))
            .description
            .clone()
    };
    let req = desc(super::REQUEST_TOOL);
    let assign = desc(super::ASSIGN_TOOL);
    let list = desc(super::LIST_TOOL);

    // 正面：三条路径都要写出「新任务无关时用 request_teammate 新建队友」。
    for (label, d) in [
        (super::REQUEST_TOOL, &req),
        (super::ASSIGN_TOOL, &assign),
        (super::LIST_TOOL, &list),
    ] {
        assert!(
            d.contains("无关") && d.contains("request_teammate"),
            "{label} 描述缺「新任务无关时用 request_teammate 新建队友」的判据:\n{d}"
        );
    }
    assert!(
        assign.contains("同源"),
        "assign_task 描述必须先要求判断新任务与该队友做过的任务是否同源:\n{assign}"
    );
    for (label, d) in [(super::REQUEST_TOOL, &req), (super::LIST_TOOL, &list)] {
        assert!(
            d.contains("assign_task") && d.contains("旧队友"),
            "{label} 描述缺「不要 assign_task 到旧队友会话」的禁令:\n{d}"
        );
    }

    // 反面：事故当时的旧引导词不得回潮（它们都不要求先判断任务同源）。
    for bad in [
        "避免重复建队",
        "申请后可以反复用 assign_task 派活",
        "换一个队友",
    ] {
        for (label, d) in [
            (super::REQUEST_TOOL, &req),
            (super::ASSIGN_TOOL, &assign),
            (super::LIST_TOOL, &list),
        ] {
            assert!(
                !d.contains(bad),
                "{label} 描述回潮了无同源前提的续接引导 `{bad}`:\n{d}"
            );
        }
    }
}

/// `dismiss_teammate` 的描述是删除时最近的一段提示：必须写明**什么时候该删**
/// （结论已拿到且不再有同一件事的后续 → 回收名册；名册满先 list_teammates 找空闲已了结的）、
/// **什么时候不该删**（还没拿到结论 / 还要续接同一件事），以及删前最后一份结论在回执里。
///
/// 守的失败模式：描述回到旧句「确定不再需要时用」——「不再需要」是个没有判据的自我评估，
/// 模型要么囤着空闲队友把名册占满，要么在结果还没拿到时删掉（历史不可恢复，删完就再也读不到）。
///
/// 改坏哪一处会红：
/// - 删掉「结论已拿到」或「不再有同一件事的后续」→ 正面断言点名；
/// - 恢复旧句「确定不再需要时用」→ 负断言点名；
/// - 删掉「还没拿到结论」或「force=true」或「last_result」→ 正面断言点名。
#[test]
fn 删除队友工具描述写明时机与前提() {
    let defs = super::tool_defs();
    let d = defs
        .iter()
        .find(|d| d.name == super::DISMISS_TOOL)
        .expect("工具定义缺 dismiss_teammate")
        .description
        .clone();
    for needle in [
        "结论已拿到",
        "不再有同一件事的后续",
        "名册满",
        "list_teammates",
        "还没拿到结论",
        "不可恢复",
        "last_result",
        "force=true",
    ] {
        assert!(
            d.contains(needle),
            "dismiss_teammate 描述缺 `{needle}`——删除时机与前提必须写在调用点最近的地方:\n{d}"
        );
    }
    assert!(
        !d.contains("确定不再需要时用"),
        "dismiss_teammate 描述回到没有判据的旧措辞「确定不再需要时用」:\n{d}"
    );
}
