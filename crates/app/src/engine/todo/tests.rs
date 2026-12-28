use super::*;

/// 工具专属规则住在 description 里（随请求 `tools` 字段原生下发），
/// 不得再写进通用提示词——否则同一句要求有两份，改一处必漏一处。
#[test]
fn 描述含待办清单规则() {
    let d = tool_def();
    assert_eq!(d.name, "todo_write");
    for needle in ["整份替换", "in_progress", "不要建"] {
        assert!(d.description.contains(needle), "描述缺少: {needle}");
    }
}

/// 「多步任务必须用清单」是硬要求，不能只写「先建清单再动手」这种嘱咐。
///
/// 反向对照：把 description 里的「必须」改成「建议」，本用例即红。
#[test]
fn 描述要求多步任务必须建清单() {
    let d = tool_def().description;
    for needle in ["必须", "三步及以上", "开工前", "finish_task"] {
        assert!(
            d.contains(needle),
            "todo_write 说明必须含「{needle}」——多步任务不建清单就是没执行本要求\n{d}"
        );
    }
    assert!(
        !d.contains("建议"),
        "不得退化成建议口吻（模型会把它当可选）: {d}"
    );
}

/// 参数 schema 必须把**执行期的每条硬约束**都说出来，否则模型只能靠试错。
///
/// 真实故障形态（2026-11 实测）：schema 里 `status` 是自由字符串、`todos` 是空对象数组，
/// 模型于是写出 `doing` 这样的值和两个 `in_progress`——两者都会被整份拒绝，
/// 而描述里那几条规定散在正文里，模型调用时读的是**参数说明**。
///
/// 本用例守三件事：
/// 1. `status` 的 `enum` 与 `STATUSES` **同源**（写死一份清单就必然漂移）；
/// 2. 单项对象写了 `content` / `status` 必填（schema 漏写时模型可以整项省略）；
/// 3. 条数与字节上限以常量数值出现在参数说明里（不写死 50 / 200）。
///
/// 反向对照：把 `enum_str(STATUSES)` 改回 `string()` → 第 1 条红；
/// 把 `items_hint` 里的 `{MAX_TODOS}` 换成字面量 `50` 并改常量 → 第 3 条红。
#[test]
fn 参数schema与执行期约束同源() {
    let d = tool_def();
    let todos = &d.parameters["properties"]["todos"];
    assert_eq!(todos["type"], "array");
    let item = &todos["items"];
    assert_eq!(item["type"], "object", "todos 的每一项必须是对象");

    let props = &item["properties"];
    let status = &props["status"];
    let mut from_schema: Vec<String> = status["enum"]
        .as_array()
        .expect("status 必须有 enum（模型靠它知道合法值）")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    from_schema.sort();
    let mut expected: Vec<String> = STATUSES.iter().map(|s| s.to_string()).collect();
    expected.sort();
    assert_eq!(from_schema, expected, "status 的 enum 必须与 STATUSES 同源");

    let required: Vec<&str> = item["required"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    for k in ["content", "status"] {
        assert!(required.contains(&k), "todos 的单项必须把 {k} 标为必填");
    }
    assert!(
        !required.contains(&"id"),
        "id 是可选的（缺省按序号生成），标成必填会让模型编造 id"
    );

    // 上限必须来自常量（改常量而说明不跟随时，这里会红）
    let describe = |key: &str| {
        props[key]["description"]
            .as_str()
            .unwrap_or_else(|| panic!("{key} 必须有参数说明"))
            .to_string()
    };
    assert!(
        describe("content").contains(&MAX_CONTENT_BYTES.to_string()),
        "content 的参数说明必须写出真实字节上限 {MAX_CONTENT_BYTES}"
    );
    assert!(
        todos["description"]
            .as_str()
            .unwrap_or("")
            .contains(&MAX_TODOS.to_string()),
        "todos 的参数说明必须写出真实条数上限 {MAX_TODOS}"
    );
}

#[test]
fn 覆盖式回显整份清单() {
    let r = execute(&json!({"todos":[
        {"id":"a","content":"读代码","status":"completed"},
        {"content":"改代码","status":"in_progress"},
        {"content":"跑测试","status":"pending"},
    ]}));
    assert_eq!(r["ok"], true);
    assert_eq!(r["completed"], 1);
    assert_eq!(r["total"], 3);
    // 缺省 id = 1 基序号（第三条，故为 "3"）
    assert_eq!(r["todos"][2]["id"], "3");
}

#[test]
fn 同时只能有一个进行中() {
    let r = execute(&json!({"todos":[
        {"content":"a","status":"in_progress"},
        {"content":"b","status":"in_progress"},
    ]}));
    assert_eq!(r["ok"], false);
    assert!(r["error"].as_str().unwrap().contains("in_progress"));
}

#[test]
fn 空清单与非法状态被拒() {
    assert_eq!(execute(&json!({"todos":[]}))["ok"], false);
    assert_eq!(
        execute(&json!({"todos":[{"content":"a","status":"doing"}]}))["ok"],
        false
    );
    assert_eq!(
        execute(&json!({"todos":[{"content":"  ","status":"pending"}]}))["ok"],
        false
    );
    assert_eq!(execute(&json!({}))["ok"], false);
}

/// **回归（2026-10-28 实测）**：`status` 非法时必须**列出四个合法值**，
/// 且与 `content` 的错误分开报。
///
/// 旧文案：「第 1 项无效：需要非空 content（≤200 字节）与合法的 status」——
/// 一句话把两个字段包进去，调用方既不知道是哪个字段的问题，也看不到合法值域，
/// 只能回去翻工具 description。
///
/// 反向对照：把两段错误重新合成一句（或删掉 `STATUSES.join`），本用例即红。
#[test]
fn 非法状态报出全部合法值() {
    let r = execute(&json!({"todos":[{"id":"t1","content":"a","status":"bogus"}]}));
    assert_eq!(r["ok"], false);
    let e = r["error"].as_str().unwrap_or("");
    assert!(e.contains("status"), "应指名是 status 的问题: {e}");
    for s in STATUSES {
        assert!(e.contains(s), "应列出合法值 {s}: {e}");
    }
    assert!(
        !e.contains("content 无效"),
        "content 本身合法，不得把两个字段混成一句: {e}"
    );
}

/// `content` 非法时也不得扯上 status（与上一条对称）。
#[test]
fn 非法内容不扯状态() {
    let r = execute(&json!({"todos":[{"content":"  ","status":"pending"}]}));
    assert_eq!(r["ok"], false);
    let e = r["error"].as_str().unwrap_or("");
    assert!(e.contains("content"), "应指名是 content 的问题: {e}");
    assert!(!e.contains("status"), "status 合法时不该出现在错误里: {e}");
}

/// `cancelled` 是 Cursor 语义里独立于 `completed` 的终态：直接放弃的步骤不必伪装成完成。
#[test]
fn 取消项与完成项分开计数() {
    let r = execute(&json!({"todos":[
        {"content":"a","status":"completed"},
        {"content":"b","status":"cancelled"},
        {"content":"c","status":"pending"},
    ]}));
    assert_eq!(r["completed"], 1);
    assert_eq!(r["cancelled"], 1);
}

/// 合法清单必须**落进 `session_todos`**（右栏「待办」块的数据源）。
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
fn 合法清单落库且工具回执不变() {
    crate::test_support::with_temp_data_dir("todo-persist", |dir| {
        let db = crate::test_support::open_db(dir);
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

        let args = json!({"todos":[
            {"content":"读代码","status":"completed"},
            {"content":"改代码","status":"in_progress"},
        ]});
        let r = execute_and_persist(&db, &sid, "run-1", &args);

        // ① 回执与 `execute` **逐字节相同**（落库不得改变工具语义）
        assert_eq!(r, execute(&args), "落库路径改动了工具回执");

        // ② 清单真的落库了，且 run_id / payload 都在
        let row = db.session_todos(&sid).unwrap().expect("合法清单必须落库");
        assert_eq!(row.run_id, "run-1");
        let stored: serde_json::Value = serde_json::from_str(&row.payload).unwrap();
        assert_eq!(stored["total"], 2);
        assert_eq!(stored["completed"], 1);
        assert_eq!(stored["todos"][1]["content"], "改代码");
    });
}

/// 被拒的调用**不落库**：一次 `status` 写错的调用没有改变任何清单状态，
/// 把它写进去会让右栏显示一份模型自己都没接受的清单。
///
/// 反向对照：把 `execute_and_persist` 里的 `ok == Some(true)` 判据去掉 → 本用例红。
#[test]
fn 被拒的清单不落库() {
    crate::test_support::with_temp_data_dir("todo-persist-reject", |dir| {
        let db = crate::test_support::open_db(dir);
        let sid = db.create_session(&dir.to_string_lossy()).unwrap().id;

        // 先落一份合法清单
        execute_and_persist(
            &db,
            &sid,
            "run-1",
            &json!({"todos":[{"content":"好","status":"pending"}]}),
        );
        assert!(db.session_todos(&sid).unwrap().is_some());

        // 再来一次非法调用（status 写错）：不得覆盖已有清单
        let bad = execute_and_persist(
            &db,
            &sid,
            "run-2",
            &json!({"todos":[{"content":"坏","status":"doing"}]}),
        );
        assert_eq!(bad["ok"], false);
        let row = db.session_todos(&sid).unwrap().expect("旧清单必须还在");
        assert_eq!(row.run_id, "run-1", "被拒的调用不得换掉清单的来源 run");
        let stored: serde_json::Value = serde_json::from_str(&row.payload).unwrap();
        assert_eq!(stored["todos"][0]["content"], "好", "旧清单内容被污染了");
    });
}

/// 判据：`blockedBy` 合法时原样回显（只给有依赖的项写），也允许前向引用（依赖后面定义的 id）。
/// 改坏哪一处会红：删掉 `out[i]["blockedBy"] = ...` 那行 → 回显断言红。
#[test]
fn blockedBy_合法时回显且允许前向引用() {
    let r = execute(&json!({"todos":[
        {"id":"a","content":"读代码","status":"pending","blockedBy":["b"]},
        {"id":"b","content":"改代码","status":"completed"},
        {"content":"跑测试","status":"pending"},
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

/// 判据：blockedBy 引用不存在的 id / 自己 / 非数组 / 成环 → 整份拒绝，错误文案点名原因。
/// 改坏哪一处会红：删掉存在性校验 → 「不存在的 id」断言红；删掉 `find_blocked_cycle` 调用
/// → 环断言红。
#[test]
fn blockedBy_校验引用与环() {
    let missing = execute(&json!({"todos":[
        {"id":"a","content":"a","status":"pending","blockedBy":["ghost"]},
    ]}));
    assert_eq!(missing["ok"], false);
    assert!(
        missing["error"].as_str().unwrap().contains("不存在的 id"),
        "{missing}"
    );

    let own = execute(&json!({"todos":[
        {"id":"a","content":"a","status":"pending","blockedBy":["a"]},
    ]}));
    assert_eq!(own["ok"], false);
    assert!(own["error"].as_str().unwrap().contains("自己"), "{own}");

    let non_arr = execute(&json!({"todos":[
        {"id":"a","content":"a","status":"pending","blockedBy":"b"},
    ]}));
    assert_eq!(non_arr["ok"], false);
    assert!(
        non_arr["error"]
            .as_str()
            .unwrap()
            .contains("必须是 id 的数组"),
        "{non_arr}"
    );

    let cycled = execute(&json!({"todos":[
        {"id":"a","content":"a","status":"pending","blockedBy":["b"]},
        {"id":"b","content":"b","status":"pending","blockedBy":["a"]},
    ]}));
    assert_eq!(cycled["ok"], false);
    let err = cycled["error"].as_str().unwrap();
    assert!(
        err.contains("循环依赖") && err.contains('a') && err.contains('b'),
        "环的报错要点名环上的 id: {cycled}"
    );
}
