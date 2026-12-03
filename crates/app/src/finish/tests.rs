//! `finish_task` v4 契约的用例（`{status, blocks}`：无 summary、无 report 包装）。
//!
//! 取向与仓内其它门禁一致：每条都钉**一个能静默失效的行为**，并尽量带反向对照
//! （同一判据在「该红」的输入上确实红）。v1 的 HTML 规范化用例、v2 的 `sections`
//! 用例、v3 的 summary 用例都随对应实现一起删除——它们测的函数已经不存在了。

use super::*;

fn ok(blocks: Value) -> Value {
    json!({ "status": "done", "blocks": blocks })
}

fn types(p: &ParsedFinish) -> Vec<&str> {
    p.report
        .blocks
        .iter()
        .map(|b| b["t"].as_str().unwrap())
        .collect()
}

// ---------------------------------------------------------------------------
// 形状抖动：双重编码的 blocks / items
// ---------------------------------------------------------------------------

/// `blocks` 被写成**转义过的 JSON 字符串**时，在本地解开而不是拒掉。
///
/// 真实现场（2026-12-04，库里 5 条「blocks 必须是数组」全是这一形态）：整份参数是合法 JSON，
/// 只有 `blocks` 那一格是 `"[{\"t\":\"text\",\"v\":\"…\"}]"`；同一段内容模型下一轮就写成
/// 正常数组。为一次双重编码拒掉一轮（真实上游请求）不划算。
///
/// 反向对照：把 `validate_blocks` 里的 `as_array_lenient` 换回裸 `v.as_array()`
/// → 本用例第一条断言红（报「必须是数组」）。
#[test]
fn 字符串化的blocks在本地解开而不是拒掉() {
    let inner = r#"[{"t":"text","v":"结论正文"},{"t":"list","items":["甲","乙"]}]"#;
    let p = parse_finish(&json!({ "status": "done", "blocks": inner }))
        .expect("字符串化的 blocks 应被解开，而不是让模型重跑一轮");
    assert_eq!(types(&p), vec!["text", "list"]);
    assert_eq!(p.report.blocks[0]["v"], "结论正文");
    assert_eq!(p.report.blocks[1]["items"], json!(["甲", "乙"]));

    // 两层转义（`"\"[…]\""`）也救：这是同一个抖动的多一层。
    let twice = serde_json::to_string(inner).unwrap();
    let p = parse_finish(&json!({ "status": "done", "blocks": twice })).expect("两层转义也应解开");
    assert_eq!(types(&p), vec!["text", "list"]);

    // 走**生产入口** `execute`（工具装配走的就是它）：模型拿到的是 ok:true，
    // 而不是一句形状报错再白跑一轮。
    let out = execute(&json!({ "status": "done", "blocks": inner }));
    assert_eq!(out["ok"], true, "生产入口必须真的接受它: {out}");
    assert_eq!(out["finished"], true);
    assert_eq!(out["blocks"][0]["v"], "结论正文");
}

/// `blocks` 写成一个**单个块对象**（忘了包数组）时，当作一块。
///
/// 反向对照：同上（裸 `v.as_array()` → 本用例红）。
#[test]
fn 单个块对象当数组的唯一条目() {
    let p = parse_finish(&json!({
        "status": "done",
        "blocks": {"t": "text", "v": "一句话结论"}
    }))
    .expect("单个块对象应被当作一块");
    assert_eq!(types(&p), vec!["text"]);
    assert_eq!(p.report.blocks[0]["v"], "一句话结论");
}

/// `items` 同样被写成字符串化数组时解开（同一抖动的下一层）。
#[test]
fn 字符串化的items在本地解开() {
    let p = parse_finish(&json!({
        "status": "done",
        "blocks": [{"t": "list", "items": "[\"甲\",\"乙\"]"}]
    }))
    .expect("字符串化的 items 应被解开");
    assert_eq!(p.report.blocks[0]["items"], json!(["甲", "乙"]));
}

/// **解不开的字符串仍报原错**：容忍只能到「形状抖动」为止。
///
/// 反向对照：把 `as_array_lenient` 写成「字符串一律当成一项」（如 `Some(vec![v.clone()])`）
/// → 本用例红（乱码被当内容而不是报错）。
#[test]
fn 解不开的blocks字符串仍然报错() {
    for bad in ["x", "[{这不是 JSON", "123", "null"] {
        let e = parse_finish(&json!({ "status": "done", "blocks": bad }))
            .expect_err(&format!("解不开的 blocks 必须报错: {bad}"));
        assert!(
            e.contains("必须是数组") || e.contains("至少") || e.contains("不能为空"),
            "报错要说清是形状问题: {bad} → {e}"
        );
    }
}

// ---------------------------------------------------------------------------
// 外层形状
// ---------------------------------------------------------------------------

#[test]
fn 没有summary_传了就被明确拒绝() {
    // 操作者 2026-11 要求删除 summary：它既不是正文，又会与结论卡抢位置。
    // 静默忽略最糟：模型以为写了开头，卡片上却没有。
    let e = parse_finish(&json!({
        "summary": "一句话结论",
        "status": "done",
        "blocks": [{"t": "text", "v": "正文"}]
    }))
    .expect_err("summary 必须被拒绝");
    assert!(
        e.contains("summary") && e.contains("blocks"),
        "报错要同时点名被删的字段与正确落点：{e}"
    );
}

#[test]
fn status必须在外层且是枚举值() {
    assert!(parse_finish(&json!({"blocks": [{"t": "text", "v": "x"}]})).is_err());
    assert!(
        parse_finish(&json!({"status": "finished", "blocks": [{"t": "text", "v": "x"}]})).is_err()
    );
    for s in STATUSES {
        let p = parse_finish(&json!({"status": s, "blocks": [{"t": "text", "v": "x"}]})).unwrap();
        assert_eq!(p.status, s);
    }
}

#[test]
fn blocks必填且不能为空数组() {
    let e = parse_finish(&json!({"status": "done"})).expect_err("缺 blocks 必须报错");
    assert!(e.contains("blocks"), "{e}");
    let e = parse_finish(&json!({"status": "done", "blocks": []})).expect_err("空数组必须报错");
    assert!(e.contains("至少要有一块"), "{e}");
    let e = parse_finish(&json!({"status": "done", "blocks": "x"})).expect_err("非数组必须报错");
    assert!(e.contains("必须是数组"), "{e}");
}

#[test]
fn status写进report里也能救_但两处冲突时报错() {
    // v3 的形状：`{summary?, status, report:{blocks}}`。`report` 包装已删除，但
    // 旧模型很可能继续这么写——`blocks` 是交付物本身，救它、别丢。
    let p = parse_finish(&json!({
        "status": "partial",
        "report": {"blocks": [{"t": "text", "v": "旧形状的正文"}]}
    }))
    .expect("旧 report 包装里的 blocks 应被救");
    assert_eq!(p.status, "partial");
    assert_eq!(p.report.blocks[0]["v"], "旧形状的正文");

    // `status` 只写在 report 里（2026-10-30 线上 2/11 的真实失败形态）：搬上去。
    let p = parse_finish(
        &json!({"report": {"status": "blocked", "blocks": [{"t": "text", "v": "x"}]}}),
    )
    .expect("report.status 应被提到外层");
    assert_eq!(p.status, "blocked");

    // 两处不一致：不静默挑一个。
    let e = parse_finish(&json!({
        "status": "done",
        "report": {"status": "partial", "blocks": [{"t": "text", "v": "x"}]}
    }))
    .expect_err("内外 status 冲突必须报错");
    assert!(e.contains("不一致"), "{e}");

    // `report.blocks: []`：空数组必须照常报「至少要有一块」。
    // 旧实现把「内层有没有 blocks」判成 `Option`，空数组与非数组都落进 `None` →
    // 被当成「缺 blocks」蒙混过去，模型拿到一张 `ok:true` 的**零块卡**。
    // 两种拒绝理由都算「没蒙混过去」：空数组可报「至少要有一块」，也可报外层型错；
    // 但**绝不能**落到「缺 blocks」——那说明内层那份内容根本没有被检查。
    let e = parse_finish(&json!({"status": "done", "report": {"blocks": []}}))
        .expect_err("旧包装里的空 blocks 也必须报错");
    assert!(e.contains("至少要有一块") || e.contains("不能为空"), "{e}");
    let e = parse_finish(&json!({"status": "done", "report": {"blocks": "x"}}))
        .expect_err("旧包装里的非数组 blocks 也必须报错");
    assert!(e.contains("必须是数组"), "{e}");
    // `report.blocks: null` 与没写同义（两者都报「缺 blocks」，不白费一轮重试）。
    let e = parse_finish(&json!({"status": "done", "report": {"blocks": null}}))
        .expect_err("null 等同没写");
    assert!(e.contains("缺 blocks"), "{e}");

    // `report` 与顶层 `blocks` 同时出现：层级歧义，不猜。
    let e = parse_finish(&json!({
        "status": "done",
        "blocks": [{"t": "text", "v": "a"}],
        "report": {"blocks": [{"t": "text", "v": "b"}]}
    }))
    .expect_err("两处 blocks 不该被静默二选一");
    assert!(e.contains("不能同时出现"), "{e}");
}

#[test]
fn 漏写必填项时错误文案给出可照抄的完整形状() {
    for bad in [
        json!({"blocks": [{"t": "text", "v": "x"}]}),
        json!({"status": "done"}),
        json!({"status": "done", "blocks": []}),
    ] {
        let e = parse_finish(&bad).expect_err("应报错");
        assert!(
            e.contains("\"status\"") && e.contains("\"blocks\""),
            "错误文案必须带完整外层形状，模型才能照着改：{e}"
        );
    }
    // SHAPE_HINT 本身必须是**可解析的合法调用**（否则模型照抄也会被拒）。
    let shape: Value = serde_json::from_str(SHAPE_HINT).unwrap();
    parse_finish(&shape).expect("SHAPE_HINT 自己必须能通过校验");
}

#[test]
fn 结果形状只有status与blocks() {
    let v = execute(&ok(json!([{"t": "md", "v": "结论正文"}])));
    assert_eq!(v["ok"], true);
    assert_eq!(v["finished"], true);
    assert_eq!(v["v"], CONTRACT_VERSION);
    assert_eq!(v["status"], "done");
    assert_eq!(v["blocks"][0]["v"], "结论正文");
    assert!(v.get("summary").is_none(), "结果里不再有 summary：{v}");
    assert!(v.get("report").is_none(), "结果里不再有 report 包装：{v}");
    assert!(v.get("truncated").is_none(), "宿主不截断结论：{v}");

    // 失败路径：ok:false + 可读原因，且**没有** finished 标记（循环会继续）。
    let bad =
        execute(&json!({"summary": "x", "status": "done", "blocks": [{"t": "text", "v": "x"}]}));
    assert_eq!(bad["ok"], false);
    assert!(bad.get("finished").is_none());
    assert!(bad["error"].as_str().unwrap().contains("summary"));
}

// ---------------------------------------------------------------------------
// DSL：九种块
// ---------------------------------------------------------------------------

#[test]
fn 九种块各自的字段被保留() {
    let p = parse_finish(&ok(json!([
        {"t": "text", "v": "一段正文"},
        {"t": "list", "title": "条目", "items": ["a", "b"]},
        {"t": "checks", "title": "验证", "items": [{"label": "cargo test", "value": "958 passed", "ok": true}]},
        {"t": "files", "title": "改动", "items": [{"path": "src/a.rs", "add": 12, "del": 3}]},
        {"t": "kv", "title": "读数", "items": [{"k": "内存", "v": "312 MB"}]},
        {"t": "table", "title": "对比", "head": ["项", "基线"], "rows": [["内存", "1.2 GB"]]},
        {"t": "code", "title": "输出", "lang": "text", "v": "$ cargo test"},
        {"t": "md", "title": "报告", "v": "# 标题"},
        {"t": "note", "tone": "warn", "v": "一条提示"}
    ])))
    .unwrap();
    let b = &p.report.blocks;
    assert_eq!(b.len(), 9, "九块都要留下：{b:?}");
    assert_eq!(b[0]["v"], "一段正文");
    assert_eq!(b[1]["items"][1], "b");
    assert_eq!(b[2]["items"][0]["ok"], true);
    assert_eq!(b[2]["items"][0]["value"], "958 passed");
    assert_eq!(b[3]["items"][0]["add"], 12);
    assert_eq!(b[4]["items"][0]["k"], "内存");
    assert_eq!(b[5]["head"][1], "基线");
    assert_eq!(b[5]["rows"][0][0], "内存");
    assert_eq!(b[6]["lang"], "text");
    // `md` 只留 `v`（+可选 `title`）：`open` 已随折叠一起删除。
    assert_eq!(b[7]["v"], "# 标题");
    assert_eq!(b[7]["title"], "报告");
    assert!(
        b[7].get("open").is_none(),
        "md 块不该再有 open 字段：折叠已删除，留着它会让人以为渲染还看它"
    );
    assert_eq!(b[8]["tone"], "warn");
}

#[test]
fn 块顺序原样保留_不做重排() {
    // 顺序就是「用户读到的顺序」——前端不排序、后端也不能。
    let p = parse_finish(&ok(json!([
        {"t": "note", "v": "先看这条"},
        {"t": "list", "items": ["再读这个"]},
        {"t": "text", "v": "最后一句"}
    ])))
    .unwrap();
    assert_eq!(types(&p), ["note", "list", "text"]);
}

#[test]
fn 第一块就是结论开头_不需要标题层() {
    // 删 summary 后，用户读到的第一句必须来自第一块本身；它不需要 title 才能显示。
    let p = parse_finish(&ok(json!([{"t": "md", "v": "## 结论\n做完了"}]))).unwrap();
    assert_eq!(p.report.blocks[0]["t"], "md");
    assert!(p.report.blocks[0].get("title").is_none());
    assert_eq!(p.report.blocks[0]["v"], "## 结论\n做完了");
}

#[test]
fn 未知块类型放行并由前端降级() {
    // 报错会让模型为了「猜枚举」反复重试，而重试一次就是一轮 LLM 请求。
    let p = parse_finish(&ok(json!([
        {"t": "chart", "title": "自定义", "v": "纵向对比", "items": ["一"]}
    ])))
    .expect("未知 t 不该报错");
    assert_eq!(p.report.blocks[0]["t"], "chart");
    assert_eq!(p.report.blocks[0]["v"], "纵向对比");
    assert_eq!(p.report.blocks[0]["items"][0], "一");
}

#[test]
fn 空块被保留而不被静默丢弃() {
    // 反向对照（2026-11 实测缺陷）：旧实现把「看起来为空」的块当无事可报丢掉，
    // 正常长度的正文块也被一并丢掉，九块只剩五块。
    let p = parse_finish(&ok(json!([
        {"t": "list", "title": "空分类", "items": []},
        {"t": "text", "title": "空正文"},
        {"t": "md", "v": "  有内容  "}
    ])))
    .unwrap();
    assert_eq!(
        p.report.blocks.len(),
        3,
        "空块也必须保留：{:?}",
        p.report.blocks
    );
    assert_eq!(p.report.blocks[0]["title"], "空分类");
    assert_eq!(p.report.blocks[1]["title"], "空正文");
    assert_eq!(p.report.blocks[2]["v"], "有内容", "只去首尾空白");
}

/// **整份都没内容**必须被拒——否则「空块保留」+「至少要有一块」互相抵消。
///
/// 反向对照：去掉 `parse_finish` 里的 `has_visible_content` 检查，本用例第一段即红
/// （它会拿到 `ok:true` 与一张一个像素都没有的卡）。
#[test]
fn 全部块都没内容时拒绝而不交空白卡() {
    let e = parse_finish(&ok(json!([{"t": "text"}]))).expect_err("整份无内容必须报错");
    assert!(
        e.contains("没有内容") && e.contains("blocks"),
        "报错要点明「块都没有内容」并指向 blocks：{e}"
    );
    // 只有标题也算「没内容」：标题在屏幕上是一行小字，不是交付物。
    assert!(parse_finish(&ok(json!([{"t": "list", "title": "做了什么"}]))).is_err());
    // 有一块的 `items` 非空就够——空块（分组标题）本身仍保留。
    let p = parse_finish(&ok(json!([
        {"t": "list", "title": "空分类", "items": []},
        {"t": "list", "items": ["一条"]}
    ])))
    .expect("有一块带内容就应通过");
    assert_eq!(
        p.report.blocks.len(),
        2,
        "空块仍保留：{:?}",
        p.report.blocks
    );
}

/// `report_contract()` 里每一行的示例块都必须**真的能过校验**。
///
/// 这是 S7 那条「两份形状描述会漂移」的机械判据：词汇表（`report_contract`）与
/// 最小形状（`SHAPE_HINT`）本来就是两份文字，只有把它们都喂给同一个解析器，
/// 漂移才会当场变红而不是等模型照抄被拒（每次拒就是一轮 LLM 请求）。
#[test]
fn 词汇表里每一行示例块都能通过校验() {
    let mut checked = 0;
    for line in report_contract().lines() {
        let Some(rest) = line.trim().strip_prefix("- ") else {
            continue;
        };
        let Some((name, body)) = rest.split_once(':') else {
            panic!("词汇表这一行不是「- 名字: {{…}}」：{line}");
        };
        let sample = body.trim_start();
        let block: Value = serde_json::from_str(sample)
            .unwrap_or_else(|e| panic!("`{name}` 那行不是合法 JSON: {e}\n{sample}"));
        assert_eq!(block["t"], name.trim(), "示例的 t 必须等于词汇表里的名字");
        parse_finish(&ok(json!([block])))
            .unwrap_or_else(|e| panic!("词汇表里 `{name}` 的示例块通不过校验: {e}"));
        checked += 1;
    }
    assert_eq!(
        checked,
        BLOCK_TYPES.len(),
        "词汇表必须逐行覆盖全部块类型（实际解析到 {checked} 行）"
    );
}

#[test]
fn 条目的容错形态都被接受() {
    let p = parse_finish(&ok(json!([
        {"t": "list", "items": ["a", {"v": "b"}, {"text": "c"}, 42]},
        {"t": "checks", "items": ["只有标签", {"label": "带读数", "value": 3}, {"value": "缺标签"}]},
        {"t": "files", "items": ["src/a.rs", {"path": "src/b.rs", "line": 7}, {"line": 9}]},
        {"t": "kv", "items": [{"k": "k", "v": 1}, {"k": "k2", "value": "v2"}, ["内存峰值", "312 MB"], {"v": "缺键"}]}
    ])))
    .unwrap();
    let b = &p.report.blocks;
    assert_eq!(
        b[0]["items"],
        json!(["a", "b", "c"]),
        "数字条目没有文本形态，跳过"
    );
    assert_eq!(b[1]["items"][0]["label"], "只有标签");
    assert_eq!(b[1]["items"][1]["value"], "3");
    assert_eq!(
        b[1]["items"].as_array().unwrap().len(),
        2,
        "缺标签的 check 项被跳过"
    );
    assert_eq!(b[2]["items"][0]["path"], "src/a.rs");
    assert_eq!(b[2]["items"][1]["line"], 7);
    assert_eq!(
        b[2]["items"].as_array().unwrap().len(),
        2,
        "缺 path 的 file 项被跳过"
    );
    assert_eq!(b[3]["items"][0]["v"], "1");
    assert_eq!(b[3]["items"][1]["v"], "v2");
    // 紧凑形态 `["k", "v"]` 是模型最常写的 kv 写法。
    //
    // 反向对照（2026-11 实测缺陷）：删 summary 那次改动里这个分支被误删，而
    // `normalize_items` 用 `filter_map` 逐项过滤——`None` 就是整条**静默消失**
    // （`ok:true`、卡片上少一行读数、无日志无报错）。去掉 `Value::Array` 分支本断言即红。
    assert_eq!(
        b[3]["items"].as_array().unwrap().len(),
        3,
        "两元素数组形态的 kv 条目不得被静默丢弃：{:?}",
        b[3]["items"]
    );
    assert_eq!(b[3]["items"][2]["k"], "内存峰值");
    assert_eq!(b[3]["items"][2]["v"], "312 MB");
}

#[test]
fn 表格的列数按head对齐() {
    // 多出来的格子渲染不出来，留着只会让「表格宽度」在前后端各算一遍。
    let p = parse_finish(&ok(json!([
        {"t": "table", "head": ["a", "b"], "rows": [["1", "2", "3", "4"], "单值行"]}
    ])))
    .unwrap();
    assert_eq!(
        p.report.blocks[0]["rows"][0].as_array().unwrap().len(),
        2,
        "行必须与 head 等长"
    );
    assert_eq!(
        p.report.blocks[0]["rows"][1],
        json!(["单值行"]),
        "单值行不得被丢"
    );
}

// ---------------------------------------------------------------------------
// 不截断
// ---------------------------------------------------------------------------

#[test]
fn 正文与条目都不限字数() {
    let long_text = format!("{}尾", "中".repeat(5000));
    let long_md = "m".repeat(8000);
    let long_item = "条".repeat(1000);
    let p = parse_finish(&ok(json!([
        {"t": "text", "v": long_text},
        {"t": "md", "v": long_md},
        {"t": "list", "items": [long_item]}
    ])))
    .unwrap();
    let b = &p.report.blocks;
    assert_eq!(b[0]["v"], json!(long_text), "正文不得被截断");
    assert_eq!(b[1]["v"], json!(long_md), "md 不得被截断");
    assert_eq!(b[2]["items"][0], json!(long_item), "条目不得被截断");
}

#[test]
fn 块的字段不再被夹住() {
    let long_title = "标".repeat(300);
    let long_cell = format!("格0-{}", "长".repeat(300));
    let items: Vec<Value> = (0..40).map(|i| json!(format!("条{i}"))).collect();
    let head: Vec<Value> = (0..12).map(|i| json!(format!("列{i}"))).collect();
    let row: Vec<Value> = (0..12)
        .map(|i| if i == 0 { json!(long_cell) } else { json!("x") })
        .collect();
    let p = parse_finish(&ok(json!([
        {"t": "list", "title": long_title, "items": items},
        {"t": "md", "v": "m".repeat(9000)},
        {"t": "table", "head": head, "rows": [row]}
    ])))
    .unwrap();
    let b = &p.report.blocks;
    assert_eq!(b[0]["title"], json!(long_title), "块标题原样保留");
    assert_eq!(
        b[0]["items"].as_array().unwrap().len(),
        40,
        "条目数不设上限"
    );
    assert_eq!(b[1]["v"].as_str().unwrap().len(), 9000, "md 正文原样保留");
    assert_eq!(b[2]["head"].as_array().unwrap().len(), 12, "列数不设上限");
    assert_eq!(
        b[2]["rows"][0].as_array().unwrap().len(),
        12,
        "行按表头对齐（12 列全留）"
    );
    assert_eq!(b[2]["rows"][0][0], json!(long_cell), "单元格原样保留");
}

#[test]
fn 块数不设上限() {
    let blocks: Vec<Value> = (0..40)
        .map(|i| json!({"t": "text", "v": format!("第 {i} 块")}))
        .collect();
    let p = parse_finish(&ok(json!(blocks))).unwrap();
    assert_eq!(p.report.blocks.len(), 40, "块数不得被裁");
}

#[test]
fn 整体体积不设上限_长附属块与尾块都保留() {
    // 反向对照：曾按「整份 ≤6000 字」先丢 md/code、再从尾部丢块。
    let items: Vec<Value> = (0..20)
        .map(|i| json!(format!("条{i}-{}", "字".repeat(300))))
        .collect();
    let mut blocks: Vec<Value> = (0..5)
        .map(|_| json!({"t": "list", "items": items.clone()}))
        .collect();
    blocks.push(json!({"t": "md", "v": "m".repeat(4000)}));
    blocks.push(json!({"t": "code", "v": "c".repeat(4000)}));
    blocks.push(json!({"t": "text", "v": "最后一块"}));
    let p = parse_finish(&ok(json!(blocks))).unwrap();
    let ts = types(&p);
    assert_eq!(ts.len(), 8, "八块全在：{ts:?}");
    assert!(
        ts.contains(&"md") && ts.contains(&"code"),
        "长附属块不得被丢：{ts:?}"
    );
    assert_eq!(
        p.report.blocks.last().unwrap()["v"],
        json!("最后一块"),
        "尾块不得被丢"
    );
    assert!(
        serde_json::json!({"blocks": p.report.blocks.clone()})
            .to_string()
            .chars()
            .count()
            > 6000,
        "本用例的输入已远超旧上限，仍应原样保留"
    );
}

// ---------------------------------------------------------------------------
// 描述（模型只读 description）
// ---------------------------------------------------------------------------

#[test]
fn 描述给的是DSL词汇表加可照抄的示例() {
    let desc = tool_def_def().description;
    // 词汇表：九种块 + 两个外层键都必须出现（模型只读 description 与 schema）。
    for needle in [
        "status", "blocks", "text", "list", "checks", "files", "kv", "table", "code", "md", "note",
    ] {
        assert!(desc.contains(needle), "描述缺少 {needle}");
    }
    assert!(desc.contains("必填"), "描述必须点明必填项：{desc}");
    assert!(
        desc.contains("第一块是开头"),
        "描述必须说明阅读顺序：{desc}"
    );

    // 正向：**不再出现 summary 这个词**。旧指令写着「没有 summary」，模型反而容易照抄它；
    // 现在只教「有什么」。错误文案里仍会提 summary——那是为了救旧调用，不发给模型。
    assert!(
        !desc.contains("summary"),
        "工具描述不得再出现 summary 字样（连否定句也会诱导模型写它）：{desc}"
    );

    // 示例必须能直接当调用：模型最常做的就是照抄示例。
    let examples = json_examples(&desc);
    assert!(
        examples.len() >= 2,
        "描述至少要给两个 ```json 示例，实际 {} 个",
        examples.len()
    );
    for ex in examples {
        let v: Value =
            serde_json::from_str(&ex).unwrap_or_else(|e| panic!("示例不是合法 JSON: {e}\n{ex}"));
        if let Err(e) = parse_finish(&v) {
            panic!("示例本身通不过校验（模型照抄会被拒）: {e}\n{ex}");
        }
    }
}

/// 抽 description 里所有 ```json 围栏的内容（顺序即出现顺序）。
fn json_examples(desc: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = desc;
    while let Some(start) = rest.find("```json") {
        let body = &rest[start + "```json".len()..];
        let Some(end) = body.find("```") else {
            break;
        };
        out.push(body[..end].trim().to_string());
        rest = &body[end + 3..];
    }
    out
}

#[test]
fn schema_的_properties_只有_status_与_blocks() {
    let params = tool_def_def().parameters.to_string();
    assert!(
        params.contains("\"status\"") || params.contains("status"),
        "{params}"
    );
    assert!(params.contains("blocks"), "{params}");
    assert!(
        !params.contains("summary"),
        "schema 里不该再有 summary：{params}"
    );
    assert!(
        !params.contains("report"),
        "schema 里不该再有 report 包装：{params}"
    );
    // 根上的形状与 `tool_schema.rs` 的约定一致：参数根**不写** `additionalProperties`
    // （OpenAI 协议里根是开放对象；写死会让带额外键的调用在部分网关被整体拒收），
    // `required` 精确等于两项必填——多写一个会让模型被迫编造，少写一个会退回试错。
    assert!(
        tool_def_def()
            .parameters
            .get("additionalProperties")
            .is_none(),
        "参数根不得写 additionalProperties（见 tool_schema.rs 头部的约定）"
    );
    assert_eq!(
        tool_def_def().parameters["required"],
        json!(["status", "blocks"]),
        "两项必填都要写进 schema，不能只写在描述里"
    );
}
/// **反向对照**：v3 的 `{status, report:{blocks}}` 传到新解析器时必须**保住 blocks**。
///
/// 这是本次删 `report` 包装时最容易丢的东西：模型照着旧形状写，blocks 是**交付物本身**。
/// 若 `parse_finish` 只认外层 `blocks`（不读 report 里的），模型每轮都会拿到「缺 blocks」
/// 而用户看到一张空卡——本条就为这个静默丢交付钉住。
#[test]
fn 旧report包装里的blocks不丢() {
    let p = parse_finish(&json!({
        "status": "done",
        "report": {"blocks": [{"t": "md", "v": "旧包装里的结论"}]}
    }))
    .expect("旧 report 包装里的 blocks 必须被救");
    assert_eq!(p.status, "done");
    assert_eq!(p.report.blocks[0]["v"], "旧包装里的结论");
}

// ---------------------------------------------------------------------------
// 交付里的 `files` 块：宿主装配（`apply_system_files_block`）
// ---------------------------------------------------------------------------

/// 宿主读数**原位**替换模型写的块：位置跟着模型的排版走，多个 files 块合成一个。
///
/// 反向对照：把 `apply_system_files_block` 改成「只追加、不摘除」→ 「只剩一个 files 块」
/// 与「位置不变」两条断言红；改成「空 items 也插入」→ 最后一条断言红。
#[test]
fn 宿主读数原位替换模型写的改动块() {
    let mut result = json!({
        "ok": true, "blocks": [
            {"t": "text", "v": "开头"},
            {"t": "files", "items": [{"path": "a.rs", "add": 1, "del": 1}]},
            {"t": "md", "v": "细节"},
            {"t": "files", "items": [{"path": "b.rs", "add": 2, "del": 2}]}
        ]
    });
    let placed = apply_system_files_block(
        &mut result,
        "改动",
        vec![json!({"path": "src/a.rs", "add": 8, "del": 2})],
    );
    assert!(placed);
    let blocks = result["blocks"].as_array().unwrap();
    assert_eq!(
        blocks
            .iter()
            .map(|b| b["t"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["text", "files", "md"],
        "多个 files 块合成一个，位置取第一个被摘掉的位置：{blocks:#?}"
    );
    assert_eq!(
        blocks[1]["items"],
        json!([{"path": "src/a.rs", "add": 8, "del": 2}])
    );
    assert_eq!(blocks[1]["title"], json!("改动"));
}

/// 模型没写 files 块 → 追加到末尾（交付仍然要显示改动）。
#[test]
fn 模型没写改动块时追加到末尾() {
    let mut result = json!({"ok": true, "blocks": [{"t": "text", "v": "只有正文"}]});
    assert!(apply_system_files_block(
        &mut result,
        "改动",
        vec![json!({"path": "a.rs", "add": 1, "del": 0})]
    ));
    let blocks = result["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[1]["t"], "files");
}

/// 本次任务没有改动（或读不出权威读数）：**只删不补**——估算不得当事实展示。
#[test]
fn 没有权威读数时只删不补() {
    let mut result = json!({
        "ok": true,
        "blocks": [{"t": "files", "items": [{"path": "ghost.rs", "add": 9}]}]
    });
    assert!(!apply_system_files_block(&mut result, "改动", Vec::new()));
    assert_eq!(
        result["blocks"].as_array().unwrap().len(),
        0,
        "模型写的估算块必须被摘掉"
    );
}

/// 失败的收尾（参数不合法）没有 blocks：不动结果，也不 panic。
#[test]
fn 失败的收尾不动结果() {
    let mut result = json!({"ok": false, "error": "缺 status"});
    assert!(!apply_system_files_block(
        &mut result,
        "改动",
        vec![json!({"path": "a.rs", "add": 1, "del": 0})]
    ));
    assert_eq!(result, json!({"ok": false, "error": "缺 status"}));
}
