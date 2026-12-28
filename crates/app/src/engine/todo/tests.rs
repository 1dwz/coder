use super::*;
use serde_json::json;

fn t(id: &str, status: &str) -> TodoItem {
    TodoItem {
        id: id.into(),
        content: format!("任务 {id}"),
        status: status.into(),
        blocked_by: None,
    }
}

fn t_deps(id: &str, status: &str, deps: &[&str]) -> TodoItem {
    TodoItem {
        blocked_by: Some(deps.iter().map(|d| d.to_string()).collect()),
        ..t(id, status)
    }
}

fn j(id: &str, status: &str) -> Value {
    json!({ "id": id, "content": format!("任务 {id}"), "status": status })
}

fn j_deps(id: &str, status: &str, deps: &[&str]) -> Value {
    json!({ "id": id, "content": format!("任务 {id}"), "status": status, "blockedBy": deps })
}

fn prev(plan_id: Option<&str>, todos: Vec<TodoItem>) -> TodoPlanState {
    TodoPlanState {
        plan_id: plan_id.map(str::to_string),
        todos,
    }
}

fn is_uuid_like(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => (b as char).is_ascii_hexdigit(),
        })
        && s.as_bytes()[14] == b'4'
}

/// 工具专属规则住在 description 里（随请求 `tools` 字段原生下发），
/// 不得再写进通用提示词——否则同一句要求有两份，改一处必漏一处。
#[test]
fn 描述含待办清单规则() {
    let d = tool_def();
    assert_eq!(d.name, "todo_write");
    for needle in ["何时使用", "blockedBy", "in_progress", "completed", "不要"] {
        assert!(d.description.contains(needle), "描述缺少: {needle}");
    }
    assert!(
        !d.description.contains("cancelled"),
        "三态语义下描述不得再出现 cancelled\n{}",
        d.description
    );
}

/// 参数 schema 必须把**执行期的每条硬约束**都说出来，否则模型只能靠试错。
///
/// 守的是与 qwen `todoWrite.ts` schema（36-77）的对齐：
/// 1. `status` 的 `enum` 与 `STATUSES` 同源（三态，无 `cancelled`）；
/// 2. 单项必填 `id` / `content` / `status`，`blockedBy` 可选；
/// 3. 单项 `additionalProperties:false`（拒绝未知键）；
/// 4. `content` minLength=1、`id` maxLength=500、`blockedBy` items maxLength=500 且 uniqueItems；
/// 5. 不再有旧 `MAX_TODOS` 条数上限（qwen 无）。
///
/// 反向对照：把 `enum_str(STATUSES)` 改回 `string()` → 第 1 条红；
/// 删掉 `item["additionalProperties"] = json!(false)` → 第 3 条红；
/// 删掉 `item["properties"]["id"]["maxLength"]` → 第 4 条红。
#[test]
fn 参数schema与执行期约束同源() {
    let d = tool_def();
    let todos = &d.parameters["properties"]["todos"];
    assert_eq!(todos["type"], "array");
    assert!(
        todos.get("maxItems").is_none(),
        "qwen 没有条数上限，schema 不得再写 maxItems"
    );
    let item = &todos["items"];
    assert_eq!(item["type"], "object", "todos 的每一项必须是对象");

    let props = &item["properties"];
    let mut from_schema: Vec<String> = props["status"]["enum"]
        .as_array()
        .expect("status 必须有 enum（模型靠它知道合法值）")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    from_schema.sort();
    let mut expected: Vec<String> = STATUSES.iter().map(|s| s.to_string()).collect();
    expected.sort();
    assert_eq!(from_schema, expected, "status 的 enum 必须与 STATUSES 同源");
    assert_eq!(expected, vec!["completed", "in_progress", "pending"]);

    let required: Vec<&str> = item["required"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    for k in ["id", "content", "status"] {
        assert!(required.contains(&k), "todos 的单项必须把 {k} 标为必填");
    }
    assert!(
        !required.contains(&"blockedBy"),
        "blockedBy 是可选字段，标成必填会让模型每次编造依赖"
    );
    assert_eq!(
        item["additionalProperties"],
        json!(false),
        "单项必须 additionalProperties:false（拒绝未知键）"
    );
    assert_eq!(props["content"]["minLength"], json!(1));
    assert_eq!(props["id"]["maxLength"], json!(MAX_ID_CHARS));
    assert_eq!(props["blockedBy"]["uniqueItems"], json!(true));
    assert_eq!(
        props["blockedBy"]["items"]["maxLength"],
        json!(MAX_ID_CHARS)
    );
}

/// 三态 + 覆盖式回显：合法清单原样回显，回执带 qwen 语义字段与模型可见文案。
///
/// 改坏哪一处会红：删掉回执里的 `output` / `changes` → 字段断言红；
/// 把 content 截断或 trim → 回显断言红。
#[test]
fn 三态覆盖式回显整份清单() {
    let r = execute(&json!({"todos":[
        {"id":"a","content":"读代码","status":"completed"},
        {"id":"b","content":"改代码","status":"in_progress"},
        {"id":"c","content":"跑测试","status":"pending"},
    ]}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["total"], 3);
    assert_eq!(r["completed"], 1);
    assert_eq!(r["unchanged"], false);
    assert_eq!(
        r["todos"][0],
        json!({"id":"a","content":"读代码","status":"completed"})
    );
    assert_eq!(r["todos"][1]["content"], "改代码");
    assert_eq!(r["todos"][2]["status"], "pending");
    let plan_id = r["planId"].as_str().expect("新建计划必须有 planId");
    assert!(is_uuid_like(plan_id), "planId 应为 UUID：{plan_id}");
    let out = r["output"].as_str().unwrap_or("");
    assert!(
        out.contains("Todos have been modified successfully"),
        "{out}"
    );
    assert!(
        out.contains("Here are the latest contents of your todo list"),
        "{out}"
    );
    assert!(out.contains("跑测试"), "{out}");
    // 首次写空旧清单：三项都是 created
    assert_eq!(r["changes"]["created"].as_array().unwrap().len(), 3);
    assert!(r["changes"]["completed"].as_array().unwrap().is_empty());
}

/// 空数组 = 清空清单（不再像旧实现那样被拒）；回执带旧 planId 与 qwen cleared 文案。
#[test]
fn 空清单清空旧计划并保留回执planId() {
    let previous = prev(
        Some("plan-old"),
        vec![t("a", "in_progress"), t("b", "pending")],
    );
    let r = execute_with_plan(&json!({"todos":[]}), &previous);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["todos"], json!([]));
    assert_eq!(r["total"], 0);
    assert_eq!(r["unchanged"], false);
    assert_eq!(
        r["planId"], "plan-old",
        "qwen resultPlanId = activePlanId ?? previousPlan.planId"
    );
    let out = r["output"].as_str().unwrap_or("");
    assert!(out.contains("Todo list has been cleared"), "{out}");
    assert!(out.contains("DO NOT mention this explicitly"), "{out}");
    assert!(r["changes"]["created"].as_array().unwrap().is_empty());
    assert!(r["changes"]["completed"].as_array().unwrap().is_empty());
}

/// 旧清单为空、新清单也为空 → 深度相等 → no-op（qwen `already up to date`）。
#[test]
fn 空清单与空旧清单仍判noop() {
    let r = execute(&json!({"todos":[]}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["unchanged"], true);
    assert_eq!(r["todos"], json!([]));
    assert!(r.get("planId").is_none(), "从未有过计划时不带 planId");
    let out = r["output"].as_str().unwrap_or("");
    assert!(out.contains("Todo list is already up to date"), "{out}");
    assert!(out.contains("Continue with your existing tasks"), "{out}");
}

#[test]
fn 非法状态被拒且列出三态() {
    let r = execute(&json!({"todos":[{"id":"t1","content":"a","status":"bogus"}]}));
    assert_eq!(r["ok"], false);
    let e = r["error"].as_str().unwrap_or("");
    assert!(e.contains("status"), "应指名是 status 的问题: {e}");
    for s in STATUSES {
        assert!(e.contains(s), "应列出合法值 {s}: {e}");
    }
    assert!(!e.contains("cancelled"), "cancelled 已不是合法状态: {e}");
    assert!(
        !e.contains("content 无效"),
        "content 本身合法，不得混成一句: {e}"
    );
}

/// `cancelled` 随 qwen 三态语义删除：必须被当作非法状态拒绝，而不是静默接受。
#[test]
fn cancelled状态不再合法() {
    let r = execute(&json!({"todos":[{"id":"a","content":"a","status":"cancelled"}]}));
    assert_eq!(r["ok"], false, "{r}");
    let e = r["error"].as_str().unwrap_or("");
    assert!(e.contains("status"), "{e}");
    assert!(
        !e.contains("cancelled /"),
        "合法值列表不得再含 cancelled: {e}"
    );
}

#[test]
fn 非法内容不扯状态() {
    let r = execute(&json!({"todos":[{"id":"t1","content":"  ","status":"pending"}]}));
    assert_eq!(r["ok"], false);
    let e = r["error"].as_str().unwrap_or("");
    assert!(e.contains("content"), "应指名是 content 的问题: {e}");
    assert!(!e.contains("status"), "status 合法时不该出现在错误里: {e}");
}

#[test]
fn 非法参数被拒() {
    for args in [json!({}), json!({"todos":"x"}), json!({"todos":[1]})] {
        let r = execute(&args);
        assert_eq!(r["ok"], false, "{args} → {r}");
        assert!(r["error"].is_string());
    }
}

/// qwen `validateTodos`：id 必填、trim 非空、≤500 字符（边界 500 合法 / 501 拒绝）。
/// 反向对照：把 `<= MAX_ID_CHARS` 改成 `< MAX_ID_CHARS` → 500 边界断言红。
#[test]
fn id必填且去空白非空且不超500字符() {
    let missing = execute(&json!({"todos":[{"content":"a","status":"pending"}]}));
    assert_eq!(missing["ok"], false);
    assert!(
        missing["error"].as_str().unwrap().contains("id"),
        "{missing}"
    );

    let blank = execute(&json!({"todos":[{"id":"   ","content":"a","status":"pending"}]}));
    assert_eq!(blank["ok"], false);
    assert!(blank["error"].as_str().unwrap().contains("id"), "{blank}");

    let id500 = "a".repeat(500);
    let ok = execute(&json!({"todos":[{"id":id500,"content":"a","status":"pending"}]}));
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(ok["todos"][0]["id"], id500);

    let id501 = "a".repeat(501);
    let too_long = execute(&json!({"todos":[{"id":id501,"content":"a","status":"pending"}]}));
    assert_eq!(too_long["ok"], false);
    assert!(
        too_long["error"].as_str().unwrap().contains("id"),
        "{too_long}"
    );

    // blockedBy 引用项同样 ≤500 字符
    let long_ref = "b".repeat(501);
    let bad_ref = execute(&json!({"todos":[
        {"id":"a","content":"a","status":"pending","blockedBy":[long_ref]},
    ]}));
    assert_eq!(bad_ref["ok"], false);
    assert!(
        bad_ref["error"].as_str().unwrap().contains("blockedBy"),
        "{bad_ref}"
    );
}

/// schema 声明了 `additionalProperties:false`，执行期必须同样拒绝未知键（不只是文案）。
#[test]
fn 未知字段被拒() {
    let r = execute(&json!({"todos":[
        {"id":"a","content":"a","status":"pending","priority":"high"},
    ]}));
    assert_eq!(r["ok"], false, "{r}");
    let e = r["error"].as_str().unwrap_or("");
    assert!(e.contains("未知字段") && e.contains("priority"), "{e}");
}

#[test]
fn id数组内唯一被拒() {
    let r = execute(&json!({"todos":[
        {"id":"a","content":"a","status":"pending"},
        {"id":"a","content":"b","status":"pending"},
    ]}));
    assert_eq!(r["ok"], false);
    let e = r["error"].as_str().unwrap();
    assert!(e.contains("id") && e.contains("唯一"), "{e}");
}

/// qwen `validateTodos` **不**强制至多一个 `in_progress`（那是给模型的规范，不是拒绝条件）。
/// 反向对照：加回旧实现的「active > 1 即拒绝」→ 本用例红。
#[test]
fn 多个进行中不再整份拒绝() {
    let r = execute(&json!({"todos":[
        {"id":"a","content":"a","status":"in_progress"},
        {"id":"b","content":"b","status":"in_progress"},
    ]}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["todos"][0]["status"], "in_progress");
    assert_eq!(r["todos"][1]["status"], "in_progress");
}

/// 判据：`blockedBy` 合法时原样回显（只给有依赖的项写），也允许前向引用（依赖后面定义的 id）。
/// 改坏哪一处会红：删掉 `v["blockedBy"] = ...` → 回显断言红。
#[test]
fn blockedBy_合法时回显且允许前向引用() {
    let r = execute(&json!({"todos":[
        {"id":"a","content":"读代码","status":"pending","blockedBy":["b"]},
        {"id":"b","content":"改代码","status":"completed"},
        {"id":"c","content":"跑测试","status":"pending"},
    ]}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(
        r["todos"][0]["blockedBy"],
        json!(["b"]),
        "前向引用（依赖后面定义的 id）也合法"
    );
    assert!(
        r["todos"][1].get("blockedBy").is_none(),
        "没有依赖的项不写 blockedBy"
    );
    assert!(r["todos"][2].get("blockedBy").is_none());
}

/// 判据：blockedBy 引用不存在的 id / 自己 / 非数组 / 重复引用 / 成环 → 整份拒绝，
/// 错误文案点名字段与原因。环用 Kahn 拓扑排序检出。
/// 改坏哪一处会红：删掉存在性校验 → 「不存在的 id」断言红；删掉 Kahn 检环 → 环断言红。
#[test]
fn blockedBy_校验重复自引未知与环() {
    let missing = execute(&json!({"todos":[j_deps("a", "pending", &["ghost"])]}));
    assert_eq!(missing["ok"], false);
    assert!(
        missing["error"].as_str().unwrap().contains("不存在的 id"),
        "{missing}"
    );

    let own = execute(&json!({"todos":[j_deps("a", "pending", &["a"])]}));
    assert_eq!(own["ok"], false);
    assert!(own["error"].as_str().unwrap().contains("自己"), "{own}");

    let non_arr = execute(&json!({"todos":[
        {"id":"a","content":"a","status":"pending","blockedBy":"b"},
    ]}));
    assert_eq!(non_arr["ok"], false);
    assert!(
        non_arr["error"].as_str().unwrap().contains("blockedBy"),
        "{non_arr}"
    );

    let dup = execute(&json!({"todos":[
        j_deps("a", "pending", &["b", "b"]),
        j("b", "pending"),
    ]}));
    assert_eq!(dup["ok"], false);
    assert!(dup["error"].as_str().unwrap().contains("重复"), "{dup}");

    let empty_dep = execute(&json!({"todos":[j_deps("a", "pending", &["  "])]}));
    assert_eq!(empty_dep["ok"], false);
    assert!(
        empty_dep["error"].as_str().unwrap().contains("blockedBy"),
        "{empty_dep}"
    );

    let cycled = execute(&json!({"todos":[
        j_deps("a", "pending", &["b"]),
        j_deps("b", "pending", &["a"]),
    ]}));
    assert_eq!(cycled["ok"], false);
    let err = cycled["error"].as_str().unwrap();
    assert!(
        err.contains("循环依赖") && err.contains('a') && err.contains('b'),
        "环的报错要点名环上的 id: {cycled}"
    );
}

/// qwen `preserveTodoDependencies`：旧清单有未完成项时，新项省略 blockedBy 且同 id 旧项
/// 有依赖 → 继承，但**只保留新列表仍存在的 id**（删依赖目标不能让整次调用因悬空引用失败）。
///
/// 反向对照：删掉 filter 里的 `todos.iter().any(...)` 过滤 → 本用例报「不存在的 id」变红。
#[test]
fn preserve_继承省略的依赖并过滤已删id() {
    let previous = prev(
        Some("plan-1"),
        vec![
            t_deps("a", "pending", &["b", "c"]),
            t("b", "pending"),
            t("c", "pending"),
        ],
    );
    let r = execute_with_plan(
        &json!({"todos":[
            {"id":"a","content":"任务 a","status":"pending"},
            {"id":"b","content":"任务 b","status":"pending"},
        ]}),
        &previous,
    );
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(
        r["todos"][0]["blockedBy"],
        json!(["b"]),
        "保留仍存在的 b、滤掉被删的 c"
    );
    assert!(r["todos"][1].get("blockedBy").is_none());
    assert_eq!(r["planId"], "plan-1", "旧计划未完成且沿用 → planId 不变");
}

/// 显式 `[]` 清除依赖（`[]` 不是「省略」，不触发继承）。
#[test]
fn preserve_显式空数组清除依赖() {
    let previous = prev(
        Some("plan-1"),
        vec![t_deps("a", "pending", &["b"]), t("b", "pending")],
    );
    let r = execute_with_plan(
        &json!({"todos":[
            {"id":"a","content":"任务 a","status":"pending","blockedBy":[]},
            {"id":"b","content":"任务 b","status":"pending"},
        ]}),
        &previous,
    );
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(
        r["todos"][0]["blockedBy"],
        json!([]),
        "显式 [] 保留为空数组"
    );
    assert_eq!(r["unchanged"], false, "依赖被清除属于变更");
}

/// 旧清单全部 completed（无未完成项）时不触发依赖继承。
#[test]
fn preserve_旧计划全部完成时不继承() {
    let previous = prev(
        Some("plan-1"),
        vec![t_deps("a", "completed", &["b"]), t("b", "completed")],
    );
    let r = execute_with_plan(
        &json!({"todos":[
            {"id":"a","content":"任务 a","status":"pending"},
            {"id":"b","content":"任务 b","status":"completed"},
        ]}),
        &previous,
    );
    assert_eq!(r["ok"], true, "{r}");
    assert!(
        r["todos"][0].get("blockedBy").is_none(),
        "旧计划已全完成，不该继承依赖"
    );
}

/// 依赖保留引入环 → 回退调用方原始入参（而不是让整次调用因模型没发过的边失败）。
///
/// 构造：旧 b.blockedBy=["a"]、c.blockedBy=["b"]；新 b 显式 blockedBy=["c"]、c 省略
/// blockedBy（会继承 ["b"]）→ 候选里 b↔c 成环 → 回退原始入参（c 无依赖）→ 通过。
/// 反向对照：删掉 `preserve_todo_dependencies` 里的 Ring 回退分支（直接返回 candidate）
/// → 本用例变红（返回 ok:false 循环依赖）。
#[test]
fn preserve_继承后成环回退原始入参() {
    let previous = prev(
        Some("plan-1"),
        vec![
            t_deps("b", "pending", &["a"]),
            t("a", "pending"),
            t_deps("c", "pending", &["b"]),
        ],
    );
    let r = execute_with_plan(
        &json!({"todos":[
            {"id":"b","content":"任务 b","status":"pending","blockedBy":["c"]},
            {"id":"a","content":"任务 a","status":"pending"},
            {"id":"c","content":"任务 c","status":"pending"},
        ]}),
        &previous,
    );
    assert_eq!(r["ok"], true, "回退原始入参后不应成环失败: {r}");
    assert_eq!(r["todos"][0]["blockedBy"], json!(["c"]), "调用方显式边保留");
    assert!(
        r["todos"][2].get("blockedBy").is_none(),
        "继承来的成环边必须被回退掉: {r}"
    );
}

/// no-op：旧/新深度相等 → 不写库、不改 run_id、不改 planId，回 qwen already up to date 文案。
///
/// 反向对照：把 `execute_and_persist` 的 `ok && !unchanged` 改回只判 `ok` → run_id 断言红。
#[test]
fn no_op_深度相等返回already_up_to_date且不写库() {
    crate::test_support::with_temp_data_dir("todo-noop", |dir| {
        let db = crate::test_support::open_db(dir);
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;
        let args = json!({"todos":[j("a", "completed"), j("b", "in_progress")]});
        let first = execute_and_persist(&db, &sid, "run-1", &args);
        assert_eq!(first["ok"], true, "{first}");
        let plan_id = first["planId"].as_str().unwrap().to_string();

        let second = execute_and_persist(&db, &sid, "run-2", &args);
        assert_eq!(second["ok"], true, "{second}");
        assert_eq!(second["unchanged"], true, "{second}");
        assert_eq!(second["planId"], plan_id, "no-op 不改 planId");
        assert!(second["changes"]["created"].as_array().unwrap().is_empty());
        assert!(second["changes"]["completed"]
            .as_array()
            .unwrap()
            .is_empty());
        let out = second["output"].as_str().unwrap_or("");
        assert!(out.contains("Todo list is already up to date"), "{out}");
        assert!(out.contains("Continue with your existing tasks"), "{out}");

        let row = db.session_todos(&sid).unwrap().expect("首份清单已在库");
        assert_eq!(row.run_id, "run-1", "no-op 不得写库换掉来源 run");
    });
}

/// 依赖保留后与旧清单值相等，同样判 no-op（比较的是保留后的最终清单）。
#[test]
fn no_op_依赖保留后与旧清单相等也算noop() {
    let previous = prev(
        Some("plan-1"),
        vec![t_deps("a", "pending", &["b"]), t("b", "pending")],
    );
    let r = execute_with_plan(
        &json!({"todos":[
            {"id":"a","content":"任务 a","status":"pending"},
            {"id":"b","content":"任务 b","status":"pending"},
        ]}),
        &previous,
    );
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["unchanged"], true, "{r}");
    assert_eq!(r["planId"], "plan-1");
    assert_eq!(
        r["todos"][0]["blockedBy"],
        json!(["b"]),
        "继承后的值随回执回显"
    );
}

/// planId 规则（qwen startsNewPlan）：
/// - 旧空 + 新非空 → 新 UUID；
/// - 旧有未完成项且有变化 → 沿用旧 planId；
/// - 旧全 completed 且有变化 → 新 UUID；
/// - 旧有未完成项但旧清单没带 planId（如旧版 payload）→ 补新 UUID。
#[test]
fn planId_新建沿用以旧全完成为界() {
    // 旧空 → 新建
    let fresh = execute(&json!({"todos":[j("a", "pending")]}));
    let fresh_id = fresh["planId"]
        .as_str()
        .expect("新建应有 planId")
        .to_string();
    assert!(is_uuid_like(&fresh_id), "{fresh_id}");

    // 旧有未完成项 + 有变化 → 沿用
    let active = prev(Some("plan-1"), vec![t("a", "pending")]);
    let r = execute_with_plan(&json!({"todos":[j("a", "completed")]}), &active);
    assert_eq!(r["planId"], "plan-1", "{r}");

    // 旧全 completed + 有变化 → 新 UUID
    let done = prev(Some("plan-1"), vec![t("a", "completed")]);
    let r = execute_with_plan(
        &json!({"todos":[j("a", "completed"), j("b", "pending")]}),
        &done,
    );
    let new_id = r["planId"].as_str().expect("新计划应有 planId");
    assert_ne!(new_id, "plan-1", "旧计划全完成后再改应开新计划");
    assert!(is_uuid_like(new_id), "{new_id}");

    // 旧清单没带 planId（旧版 payload 迁移而来）→ 补新 UUID
    let legacy = prev(None, vec![t("a", "pending")]);
    let r = execute_with_plan(&json!({"todos":[j("a", "completed")]}), &legacy);
    let id = r["planId"].as_str().expect("缺 planId 时应补生成");
    assert!(is_uuid_like(id), "{id}");
}

/// 清空后再开新计划：回执里带旧 planId，但落库的空清单不再视为「仍有计划」，
/// 下一次非空清单必须换新 planId（qwen 清空后文件不写 planId）。
#[test]
fn 清空后再建新计划会换新planId() {
    crate::test_support::with_temp_data_dir("todo-plan-clear", |dir| {
        let db = crate::test_support::open_db(dir);
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

        let created =
            execute_and_persist(&db, &sid, "run-1", &json!({"todos":[j("a", "pending")]}));
        let plan1 = created["planId"].as_str().unwrap().to_string();

        let cleared = execute_and_persist(&db, &sid, "run-2", &json!({"todos":[]}));
        assert_eq!(cleared["ok"], true, "{cleared}");
        assert_eq!(cleared["planId"], plan1, "清空回执带旧 planId");

        let next = execute_and_persist(&db, &sid, "run-3", &json!({"todos":[j("b", "pending")]}));
        let plan2 = next["planId"].as_str().expect("新计划应有 planId");
        assert_ne!(plan2, plan1, "清空后重建必须换新 planId");
    });
}

/// changes：created = id 不在旧列表的新项；completed = 旧非 completed → 新 completed。
#[test]
fn changes_记录created与completed完整对象() {
    let previous = prev(
        Some("plan-1"),
        vec![
            t("a", "pending"),
            t("b", "completed"),
            t("c", "in_progress"),
        ],
    );
    let r = execute_with_plan(
        &json!({"todos":[
            j("a", "completed"),
            j("b", "completed"),
            j("c", "in_progress"),
            j("d", "pending"),
        ]}),
        &previous,
    );
    assert_eq!(r["ok"], true, "{r}");
    let created = r["changes"]["created"].as_array().unwrap();
    assert_eq!(created.len(), 1, "{r}");
    assert_eq!(created[0]["id"], "d");
    assert_eq!(created[0]["content"], "任务 d");
    let completed = r["changes"]["completed"].as_array().unwrap();
    assert_eq!(completed.len(), 1, "{r}");
    assert_eq!(completed[0]["id"], "a");
    assert_eq!(completed[0]["status"], "completed");
    assert_eq!(r["planId"], "plan-1");
}

/// 合法清单必须**落进 `session_todos`**，且落库 payload 就是回执本身（含 planId/todos/changes）。
///
/// 这条守的是「工具执行点有没有接线」：`agent::tool_round` 里那一行若被改回
/// `execute(&args)`，工具本身照旧返回 `ok:true`、模型照旧推进——**没有任何报错**，
/// 只是右栏永远显示「还没建清单」。这类缺陷只有靠这条用例才看得见。
///
/// 反向对照：把 `execute_and_persist` 内的 `save_session_todos` 删掉 → 本用例红。
///
/// 夹具用 `with_temp_data_dir` 而不是 `test_support::db`：后者的目录名只带
/// **进程 id**，而 `todo` 模块的用例是全量跑时**并行**执行的——同 tag 的目录会
/// 互相 `remove_dir_all`（实测：单独跑绿、全量跑红，失败在断言下游）。
/// 那个函数自己会在 tag 后再拼线程 id，正是为这件事准备的。
#[test]
fn 合法清单落库且回执字段完整() {
    crate::test_support::with_temp_data_dir("todo-persist", |dir| {
        let db = crate::test_support::open_db(dir);
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

        let args = json!({"todos":[j("a", "completed"), j("b", "in_progress")]});
        let r = execute_and_persist(&db, &sid, "run-1", &args);
        assert_eq!(r["ok"], true, "{r}");

        let row = db.session_todos(&sid).unwrap().expect("合法清单必须落库");
        assert_eq!(row.run_id, "run-1");
        let stored: serde_json::Value = serde_json::from_str(&row.payload).unwrap();
        assert_eq!(stored["total"], 2);
        assert_eq!(stored["completed"], 1);
        assert_eq!(stored["todos"][1]["content"], "任务 b");
        assert_eq!(stored["changes"]["created"].as_array().unwrap().len(), 2);
        assert_eq!(stored["planId"], r["planId"]);
        assert!(stored["output"]
            .as_str()
            .unwrap()
            .contains("modified successfully"));
    });
}

/// 被拒的调用**不落库**：一次 `status` 写错的调用没有改变任何清单状态，
/// 把它写进去会让右栏显示一份模型自己都没接受的清单。
///
/// 反向对照：把 `execute_and_persist` 里的 `ok` 判据去掉 → 本用例红。
#[test]
fn 被拒的清单不落库() {
    crate::test_support::with_temp_data_dir("todo-persist-reject", |dir| {
        let db = crate::test_support::open_db(dir);
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

        execute_and_persist(&db, &sid, "run-1", &json!({"todos":[j("好", "pending")]}));
        assert!(db.session_todos(&sid).unwrap().is_some());

        let bad = execute_and_persist(
            &db,
            &sid,
            "run-2",
            &json!({"todos":[{"id":"坏","content":"坏","status":"doing"}]}),
        );
        assert_eq!(bad["ok"], false);
        let row = db.session_todos(&sid).unwrap().expect("旧清单必须还在");
        assert_eq!(row.run_id, "run-1", "被拒的调用不得换掉清单的来源 run");
        let stored: serde_json::Value = serde_json::from_str(&row.payload).unwrap();
        assert_eq!(
            stored["todos"][0]["content"], "任务 好",
            "旧清单内容被污染了"
        );
    });
}

/// 会话不存在（落库 `WHERE EXISTS(sessions)` 跳过）不得影响工具回执：
/// 「落库失败/写不进去」只是 warn，工具语义仍是模型已经提交的清单。
#[test]
fn 会话不存在时落库被跳过但不影响回执() {
    crate::test_support::with_temp_data_dir("todo-persist-no-session", |dir| {
        let db = crate::test_support::open_db(dir);
        let r = execute_and_persist(
            &db,
            "no-such-session",
            "run-1",
            &json!({"todos":[j("a", "pending")]}),
        );
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["todos"][0]["id"], "a");
        assert!(db.session_todos("no-such-session").unwrap().is_none());
    });
}

// ───────────────────────── 活跃待办提醒（active-todo-context） ─────────────────────────

fn todo_content(id: &str, content: &str, status: &str) -> TodoItem {
    TodoItem {
        id: id.into(),
        content: content.into(),
        status: status.into(),
        blocked_by: None,
    }
}

/// 提醒只列未完成项；内容里的 `<system-reminder>` 变体必须按 qwen
/// `escapeSystemReminderTags` 语义转义（闭标签改写、开标签 XML 转义、普通标签不动）。
///
/// 反向对照：去掉 `escape_system_reminder_tags` 调用 → `</system-reminder>` 断言红；
/// 把闭标签改写删掉、只留 XML 转义 → `<\/system-reminder>` 断言红。
#[test]
fn 活跃提醒只列未完成项并转义system_reminder标签() {
    assert!(active_todo_reminder_text(&[]).is_none(), "空清单没有提醒");
    assert!(
        active_todo_reminder_text(&[t("a", "completed")]).is_none(),
        "全部完成没有提醒"
    );

    let r = active_todo_reminder_text(&[
        t("a", "completed"),
        todo_content(
            "b",
            "改 </system-reminder> 与 <system-reminder> 与 <system-reminder x=\"1\"> 与 <b>ok</b>",
            "in_progress",
        ),
    ])
    .expect("有未完成项必须有提醒");
    assert!(
        r.starts_with(
            "<system-reminder>\nThe current task still has unfinished todo items:\n- [in_progress] "
        ),
        "{r}"
    );
    assert!(
        r.ends_with(
            "Do not treat a successful intermediate tool call as task completion.\n</system-reminder>"
        ),
        "{r}"
    );
    assert!(!r.contains("任务 a"), "completed 项不得出现在提醒里: {r}");
    assert!(r.contains("<\\/system-reminder>"), "闭标签必须改写: {r}");
    assert!(r.contains("&lt;system-reminder&gt;"), "开标签必须转义: {r}");
    assert!(
        r.contains("&lt;system-reminder x=&quot;1&quot;&gt;"),
        "带属性开标签必须整段 XML 转义: {r}"
    );
    assert!(
        r.contains("<b>ok</b>"),
        "不是 system-reminder 的标签不该被动: {r}"
    );

    // 零宽字符伪装的标签名同样要被认出并转义（qwen isSystemReminderTagIgnorable）。
    let hidden = active_todo_reminder_text(&[todo_content(
        "z",
        "x <system-reminder\u{200b}> y",
        "pending",
    )])
    .unwrap();
    assert!(
        hidden.contains("&lt;system-reminder\u{200b}&gt;"),
        "隐藏字符伪装的标签必须转义: {hidden}"
    );
    assert!(!hidden.contains("<system-reminder\u{200b}>"), "{hidden}");
    // 带空白的闭合变体也算闭合标签。
    let spaced = escape_system_reminder_tags("a <  / system-reminder > b");
    assert!(spaced.contains("<\\/system-reminder>"), "{spaced}");
}

/// 提醒正文按**码点**截断到 `MAX_ACTIVE_TODO_CONTEXT_CHARS`（800），超出追加
/// `\n[truncated]`；不超长时不加标记。
///
/// 反向对照：把 `take(MAX_ACTIVE_TODO_CONTEXT_CHARS)` 换成按字节截断 →
/// 800 码点断言红（中文字符会提前截掉且可能切坏字符）。
#[test]
fn 活跃提醒按码点截断到800并加truncated标记() {
    let long = "码".repeat(900);
    let r = active_todo_reminder_text(&[todo_content("a", &long, "pending")]).unwrap();
    let head = "unfinished todo items:\n";
    let start = r.find(head).expect("缺提醒头") + head.len();
    let end = r.find("\nKeep the todo list current").expect("缺提醒尾");
    let ctx = &r[start..end];
    assert!(ctx.ends_with("\n[truncated]"), "超长必须带截断标记: {r}");
    let body = ctx.strip_suffix("\n[truncated]").unwrap();
    assert_eq!(
        MAX_ACTIVE_TODO_CONTEXT_CHARS, 800,
        "常量必须与 qwen 的 MAX_ACTIVE_TODO_CONTEXT_CHARS 一致"
    );
    assert_eq!(body.chars().count(), 800, "提醒正文必须恰好截到 800 码点");

    let short = active_todo_reminder_text(&[todo_content("s", "短", "pending")]).unwrap();
    assert!(
        !short.contains("[truncated]"),
        "未超长不得带截断标记: {short}"
    );
    assert!(short.contains("- [pending] 短"), "{short}");
}

/// 提醒状态机：每 3 个工具轮注入一次、`force` 立即可取、注入/刷新都把计数清零；
/// 清单清空或全部完成即清除。
///
/// 反向对照：把 `elapsed < ACTIVE_TODO_REMINDER_REFRESH_TURNS` 改成 `<=` →
/// 「前两轮不注入」断言红；去掉 `force` 分支 → 强制断言红。
#[test]
fn 活跃提醒状态_三轮节流_强制_刷新与清除() {
    let store = ActiveTodoStore::default();
    assert!(store.take("s", false).is_none(), "没有提醒不注入也不计数");

    store.refresh("s", "run-w", &[t("a", "pending"), t("b", "completed")]);
    let st = store.get("s").expect("refresh 后应有提醒");
    assert_eq!(st.turns, 0);
    assert_eq!(st.run_id, "run-w");
    assert!(
        st.reminder.contains("- [pending] 任务 a"),
        "{}",
        st.reminder
    );
    assert!(!st.reminder.contains("任务 b"), "{}", st.reminder);

    // 第 1、2 轮不注入（计数累加），第 3 轮注入并清零。
    assert!(store.take("s", false).is_none());
    assert_eq!(store.get("s").unwrap().turns, 1);
    assert!(store.take("s", false).is_none());
    assert_eq!(store.get("s").unwrap().turns, 2);
    let r = store.take("s", false).expect("第 3 轮必须注入");
    assert!(r.contains("unfinished todo items"), "{r}");
    assert_eq!(store.get("s").unwrap().turns, 0, "注入后计数归零");

    // 新一轮计数到 1，然后强制：立即返回并清零。
    assert!(store.take("s", false).is_none());
    let forced = store.take("s", true).expect("强制必须立即注入");
    assert!(forced.contains("unfinished todo items"), "{forced}");
    assert_eq!(store.get("s").unwrap().turns, 0);

    // 刷新（todo_write / no-op）重算计数与写入者。
    assert!(store.take("s", false).is_none());
    store.refresh("s", "run-noop", &[t("a", "pending")]);
    assert_eq!(store.get("s").unwrap().turns, 0, "刷新必须清零计数");
    assert_eq!(store.get("s").unwrap().run_id, "run-noop");

    // 全部完成 → 清除（强制也取不到）。
    store.refresh("s", "run-done", &[t("a", "completed")]);
    assert!(store.get("s").is_none(), "全部完成必须清除提醒");
    assert!(store.take("s", true).is_none(), "清除后强制也取不到");

    // 清空清单 → 清除。
    store.refresh("s", "run-x", &[t("a", "pending")]);
    store.refresh("s", "run-y", &[]);
    assert!(store.get("s").is_none(), "清空清单必须清除提醒");

    // 显式 clear（会话删除 / 回退）。
    store.refresh("s", "run-z", &[t("a", "pending")]);
    store.clear("s");
    assert!(store.get("s").is_none());
}

fn write_hook_file(
    dir: &std::path::Path,
    name: &str,
    body: &str,
) -> crate::integrations::hooks::HookSet {
    let cfg = dir.join(name);
    std::fs::write(&cfg, body).unwrap();
    crate::integrations::hooks::HookSet::load_from(
        dir.to_str().unwrap(),
        vec![(cfg, "project:coder")],
    )
}

/// 生产入口 `execute_with_hooks`：写入后刷新提醒、no-op 不写库但刷新（计数清零、
/// 所属 run 更新且**不触发 hooks**）、全部完成 / 清空清单即清除提醒。
///
/// 反向对照：把 `execute_with_hooks` 的 no-op 分支 refresh 删掉 → 计数清零断言红；
/// 把 `refresh_active_todo_reminder` 的「无未完成项 → remove」删掉 → 清除断言红。
#[tokio::test]
async fn 写入刷新提醒且noop重算清零全部完成即清除() {
    let (state, dir) = crate::test_support::state("todo-reminder-write");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let hooks = crate::integrations::hooks::HookSet::load_from(".", Vec::new());
    let args = json!({"todos":[j("a","pending"), j("b","in_progress")]});

    let r = execute_with_hooks(&state, &sid, "run-1", &args, &hooks).await;
    assert_eq!(r["ok"], true, "{r}");
    {
        let st = active_todo_store(&state)
            .get(&sid)
            .expect("写入后必须有活跃提醒");
        assert_eq!(st.run_id, "run-1");
        assert_eq!(st.turns, 0);
        assert!(
            st.reminder.contains("- [pending] 任务 a"),
            "{}",
            st.reminder
        );
        assert!(
            st.reminder.contains("- [in_progress] 任务 b"),
            "{}",
            st.reminder
        );
    }

    // 消耗两轮计数后 no-op：仍 refresh（计数归零、run_id 更新），但不写库。
    assert!(take_active_todo_reminder(&state, &sid, false).is_none());
    assert!(take_active_todo_reminder(&state, &sid, false).is_none());
    assert_eq!(active_todo_store(&state).get(&sid).unwrap().turns, 2);
    let row_before = state.db.session_todos(&sid).unwrap().unwrap();
    let noop = execute_with_hooks(&state, &sid, "run-2", &args, &hooks).await;
    assert_eq!(noop["unchanged"], true, "{noop}");
    assert_eq!(
        state.db.session_todos(&sid).unwrap().unwrap(),
        row_before,
        "no-op 不写库（来源 run 不被换掉）"
    );
    let st = active_todo_store(&state).get(&sid).unwrap();
    assert_eq!(st.turns, 0, "no-op 也 refresh：计数清零");
    assert_eq!(st.run_id, "run-2", "no-op 也刷新所属 run");

    // 全部完成 → 清除提醒。
    let done = execute_with_hooks(
        &state,
        &sid,
        "run-3",
        &json!({"todos":[j("a","completed"), j("b","completed")]}),
        &hooks,
    )
    .await;
    assert_eq!(done["ok"], true, "{done}");
    assert!(
        active_todo_store(&state).get(&sid).is_none(),
        "全部完成必须清除提醒"
    );
    assert!(take_active_todo_reminder(&state, &sid, true).is_none());

    // 再建清单 → 有提醒；清空 [] → 清除。
    let restarted = execute_with_hooks(
        &state,
        &sid,
        "run-4",
        &json!({"todos":[j("c","pending")]}),
        &hooks,
    )
    .await;
    assert_eq!(restarted["ok"], true, "{restarted}");
    assert!(active_todo_store(&state).get(&sid).is_some());
    let cleared = execute_with_hooks(&state, &sid, "run-5", &json!({"todos":[]}), &hooks).await;
    assert_eq!(cleared["ok"], true, "{cleared}");
    assert!(
        active_todo_store(&state).get(&sid).is_none(),
        "清空清单必须清除提醒"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// no-op 不触发 TodoCreated / TodoCompleted hooks：阻断型 hook 也拦不住一次
/// 「清单本来就是这份」的写入（qwen `isDeepStrictEqual` 短路在任何 hook 之前）。
#[tokio::test]
async fn noop不触发todo_hooks() {
    let (state, dir) = crate::test_support::state("todo-hook-noop");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let empty = crate::integrations::hooks::HookSet::load_from(dir.to_str().unwrap(), Vec::new());
    let args = json!({"todos":[j("a","pending")]});
    let first = execute_with_hooks(&state, &sid, "run-1", &args, &empty).await;
    assert_eq!(first["ok"], true, "{first}");

    let blocking = write_hook_file(
        &dir,
        "hooks-block.json",
        r#"{"hooks":{"TodoCreated":[{"hooks":[{"type":"command","command":"exit 2","timeout":10}]}]}}"#,
    );
    let again = execute_with_hooks(&state, &sid, "run-2", &args, &blocking).await;
    assert_eq!(
        again["ok"], true,
        "no-op 不触发 hooks，阻断 hook 不得拦下 no-op: {again}"
    );
    assert_eq!(again["unchanged"], true, "{again}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Validation 阶段的 `TodoCreated` 阻断：不落库、不改提醒，回执带
/// `Todo creation blocked: <reason>` 与 `<system-reminder>`。
///
/// 反向对照：把 Validation 循环删掉（直接落库）→ `ok:false` / 旧清单断言红。
#[tokio::test]
async fn validation阻断todo_created时不落库不改提醒并回拒执() {
    let (state, dir) = crate::test_support::state("todo-hook-created-block");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let empty = crate::integrations::hooks::HookSet::load_from(dir.to_str().unwrap(), Vec::new());
    let _ = execute_with_hooks(
        &state,
        &sid,
        "run-0",
        &json!({"todos":[j("a","pending")]}),
        &empty,
    )
    .await;
    let before_row = state.db.session_todos(&sid).unwrap().unwrap();
    let before_reminder = active_todo_store(&state).get(&sid).unwrap();

    let hooks = write_hook_file(
        &dir,
        "hooks-created.json",
        r#"{"hooks":{"TodoCreated":[{"hooks":[{"type":"command","command":"exit 2","timeout":10}]}]}}"#,
    );
    let r = execute_with_hooks(
        &state,
        &sid,
        "run-1",
        &json!({"todos":[j("a","pending"), j("b","pending")]}),
        &hooks,
    )
    .await;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["blocked"], true, "{r}");
    let err = r["error"].as_str().unwrap_or("");
    assert!(err.contains("Todo creation blocked:"), "{err}");
    assert!(
        err.contains("Todo list was not modified because a TodoCreated hook blocked the operation"),
        "{err}"
    );
    assert!(
        err.contains("<system-reminder>") && err.ends_with("</system-reminder>"),
        "{err}"
    );
    assert_eq!(
        state.db.session_todos(&sid).unwrap().unwrap(),
        before_row,
        "Validation 阻断不得落库"
    );
    assert_eq!(
        active_todo_store(&state).get(&sid).unwrap(),
        before_reminder,
        "Validation 阻断不得改提醒"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Validation 阶段的 `TodoCompleted` 阻断：旧清单保持 `in_progress`，回执带
/// `Todo completion blocked: <reason>`。
///
/// 反向对照：把 completed 循环删掉 → `ok:false` 与旧清单断言红。
#[tokio::test]
async fn validation阻断todo_completed时保留旧清单并回拒执() {
    let (state, dir) = crate::test_support::state("todo-hook-completed-block");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let empty = crate::integrations::hooks::HookSet::load_from(dir.to_str().unwrap(), Vec::new());
    let created = execute_with_hooks(
        &state,
        &sid,
        "run-0",
        &json!({"todos":[j("a","in_progress")]}),
        &empty,
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let before_row = state.db.session_todos(&sid).unwrap().unwrap();
    let before_reminder = active_todo_store(&state).get(&sid).unwrap();

    let hooks = write_hook_file(
        &dir,
        "hooks-completed.json",
        r#"{"hooks":{"TodoCompleted":[{"hooks":[{"type":"command","command":"exit 2","timeout":10}]}]}}"#,
    );
    let r = execute_with_hooks(
        &state,
        &sid,
        "run-1",
        &json!({"todos":[j("a","completed")]}),
        &hooks,
    )
    .await;
    assert_eq!(r["ok"], false, "{r}");
    let err = r["error"].as_str().unwrap_or("");
    assert!(err.contains("Todo completion blocked:"), "{err}");
    assert!(
        err.contains(
            "Todo list was not modified because a TodoCompleted hook blocked the operation"
        ),
        "{err}"
    );
    assert_eq!(
        state.db.session_todos(&sid).unwrap().unwrap(),
        before_row,
        "Validation 阻断不得落库（旧清单仍是 in_progress）"
    );
    assert_eq!(
        active_todo_store(&state).get(&sid).unwrap(),
        before_reminder,
        "Validation 阻断不得改提醒"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// PostWrite 阶段 hook 失败：写入仍然成功落库 + 产出提醒，只在 `output` 末尾追加
/// 「已持久化但 post-write hook 失败」的 `<system-reminder>`，不使写入失败。
///
/// 反向对照：把 PostWrite 的 `errors` 判成 Validation 那种 block → `ok:true` 断言红。
#[tokio::test]
async fn postwrite失败只追加提醒不使写入失败() {
    let (state, dir) = crate::test_support::state("todo-hook-postwrite-fail");
    let sid = state.db.create_session(&dir.to_string_lossy()).unwrap().id;
    let hooks = write_hook_file(
        &dir,
        "hooks-postwrite.json",
        r#"{"hooks":{"TodoCreated":[{"hooks":[{"type":"command","command":"exit 1","timeout":10}]}]}}"#,
    );
    let r = execute_with_hooks(
        &state,
        &sid,
        "run-1",
        &json!({"todos":[j("a","pending")]}),
        &hooks,
    )
    .await;
    assert_eq!(r["ok"], true, "PostWrite 失败不得让写入失败: {r}");
    assert!(
        state.db.session_todos(&sid).unwrap().is_some(),
        "清单必须已落库"
    );
    assert!(
        active_todo_store(&state).get(&sid).is_some(),
        "写入成功要产出提醒"
    );
    let out = r["output"].as_str().unwrap_or("");
    assert!(
        out.contains("Todos were persisted successfully, but post-write hooks failed with error:"),
        "{out}"
    );
    assert!(
        out.contains(
            "Do not tell the user the write failed; only handle any follow-up hook issues if needed."
        ),
        "{out}"
    );
    assert!(out.contains("<system-reminder>"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}
