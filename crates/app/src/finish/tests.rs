//! `finish_task` v3 契约的用例。
//!
//! 取向与仓内其它门禁一致：每条都钉**一个能静默失效的行为**，并尽量带反向对照
//! （同一判据在「该红」的输入上确实红）。v1 的 HTML 规范化用例与 v2 的 `sections`
//! 用例都随对应实现一起删除——它们测的函数已经不存在了。

use super::*;

fn ok_summary(text: &str) -> Value {
    json!({
        "summary": text,
        "report": {"status": "done"}
    })
}

#[test]
fn headline必填且不限字数() {
    // 缺失 / null / 非字符串一律报错（不是静默当空串——空 headline 的卡片只剩壳）。
    assert!(parse_finish(&json!({"status": "done", "report": {}})).is_err());
    assert!(parse_finish(&json!({"summary": null, "report": {"status": "done"}})).is_err());
    assert!(parse_finish(&json!({"summary": 42, "report": {"status": "done"}})).is_err());
    assert!(parse_finish(&json!({"summary": "   ", "report": {"status": "done"}})).is_err());

    // **超长不截断**：整句原样落地（连结尾那个字一起——按字节切会切出乱码或丢尾字）。
    let long = format!("{}尾", "中".repeat(1000));
    let p = parse_finish(&ok_summary(&long)).expect("长 headline 不该报错");
    assert_eq!(p.summary, long, "summary 不得被截断");

    // 首尾空白仍去掉：那不是内容，只是排版噪音。
    let p = parse_finish(&ok_summary("  一句话结论  ")).expect("应通过");
    assert_eq!(p.summary, "一句话结论");
}

#[test]
fn 纯文本里的比较符号不算HTML() {
    // `a < b` / `Vec<T>` / `x</y` 不是标签：不能因为「比大小的结论」被拒。
    for text in ["a < b 已成立", "Vec<T> 已加", "分支 feature/x 已合并"] {
        let p = parse_finish(&ok_summary(text)).unwrap_or_else(|e| panic!("{text:?} 应通过: {e}"));
        assert_eq!(p.summary, text);
    }
}

#[test]
fn summary里的HTML标签被拒绝而不是转义() {
    // 关键差别：转义会把 `<b>x</b>` 显示成字面量标签，用户看到一堆尖括号而模型以为写对了。
    // 直接拒绝，让模型立刻拿到「纯文本」的指令重试。
    for bad in [
        "<div class=\"fcon-section\">x</div>",
        "结论：<b>已修完</b>",
        "</p>",
        "见 <a href=\"x\">链接</a>",
    ] {
        let e = parse_finish(&ok_summary(bad)).expect_err("含标签必须拒绝");
        assert!(
            e.contains("纯文本"),
            "报错要说清是「必须纯文本」而不是别的：{e}"
        );
    }
}

// ---------------------------------------------------------------------------
// report 骨架
// ---------------------------------------------------------------------------

#[test]
fn report必填且status必须是枚举值() {
    assert!(
        parse_finish(&json!({"summary": "x"})).is_err(),
        "report 缺失必须报错"
    );
    assert!(parse_finish(&json!({"summary": "x", "report": "done"})).is_err());
    assert!(parse_finish(&json!({"summary": "x", "report": {"status": "finished"}})).is_err());
    assert!(parse_finish(&json!({"summary": "x", "report": {}})).is_err());
    for s in STATUSES {
        let p = parse_finish(&json!({"summary": "x", "report": {"status": s}})).unwrap();
        assert_eq!(p.status, s);
    }
}

#[test]
fn 只有blocks一种形状_旧字段被明确拒绝() {
    // 关键：`sections` / 顶层 `md` 是**已删除**的字段，必须报错并给出改写指引。
    // 静默忽略会让模型以为写对了，用户看到一张只有 summary 一行的空卡。
    let e = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"sections": [{"k": "did", "items": ["一"]}]}
    }))
    .expect_err("sections 必须被拒绝");
    assert!(
        e.contains("blocks") && e.contains("sections"),
        "报错要同时点名新旧字段，模型才知道怎么改：{e}"
    );

    let e = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"md": "# 完整报告"}
    }))
    .expect_err("顶层 md 必须被拒绝");
    assert!(
        e.contains("blocks") && e.contains("md"),
        "报错要给出 md 块的改写指引：{e}"
    );

    // 反向对照：同样的内容写成 blocks 就必须通过（证明拒绝的是形状而不是内容）。
    let ok = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": [
            {"t": "list", "title": "做了什么", "items": ["一"]},
            {"t": "md", "title": "完整报告", "v": "# 完整报告"}
        ]}
    }))
    .expect("blocks 形状应通过");
    assert_eq!(ok.report.blocks.len(), 2);
}

// ---------------------------------------------------------------------------
// 九种块
// ---------------------------------------------------------------------------

#[test]
fn 九种块各自的字段被保留() {
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": [
            {"t": "text", "v": "一段正文"},
            {"t": "list", "title": "条目", "items": ["a", "b"]},
            {"t": "checks", "title": "验证", "items": [{"label": "cargo test", "value": "958 passed", "ok": true}]},
            {"t": "files", "title": "改动", "items": [{"path": "src/a.rs", "add": 12, "del": 3}]},
            {"t": "kv", "title": "读数", "items": [{"k": "内存", "v": "312 MB"}]},
            {"t": "table", "title": "对比", "head": ["项", "基线"], "rows": [["内存", "1.2 GB"]]},
            {"t": "code", "title": "输出", "lang": "text", "v": "$ cargo test"},
            {"t": "md", "title": "报告", "v": "# 标题"},
            {"t": "note", "tone": "warn", "v": "一条提示"}
        ]}
    }))
    .unwrap();
    let b = &p.report.blocks;
    assert_eq!(b.len(), 9, "九块都要留下：{:?}", b);
    assert_eq!(b[0]["v"], "一段正文");
    assert_eq!(b[1]["items"][1], "b");
    assert_eq!(b[2]["items"][0]["ok"], true);
    assert_eq!(b[2]["items"][0]["value"], "958 passed");
    assert_eq!(b[3]["items"][0]["add"], 12);
    assert_eq!(b[4]["items"][0]["k"], "内存");
    assert_eq!(b[5]["head"][1], "基线");
    assert_eq!(b[5]["rows"][0][0], "内存");
    assert_eq!(b[6]["lang"], "text");
    // `md` 只留 `v`（+可选 `title`）：`open` 已随折叠一起删除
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
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": [
            {"t": "note", "v": "先看这条"},
            {"t": "list", "items": ["再读这个"]},
            {"t": "text", "v": "最后一句"}
        ]}
    }))
    .unwrap();
    let ts: Vec<&str> = p
        .report
        .blocks
        .iter()
        .map(|b| b["t"].as_str().unwrap())
        .collect();
    assert_eq!(ts, ["note", "list", "text"]);
}

#[test]
fn 未知块类型放行并由前端降级() {
    // 报错会让模型为了「猜枚举」反复重试，而重试一次就是一轮 LLM 请求。
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": [
            {"t": "chart", "title": "自定义", "v": "纵向对比", "items": ["一"]}
        ]}
    }))
    .expect("未知 t 不该报错");
    assert_eq!(p.report.blocks[0]["t"], "chart");
    assert_eq!(p.report.blocks[0]["v"], "纵向对比");
    assert_eq!(p.report.blocks[0]["title"], "自定义");
}

#[test]
fn 空块被丢弃而不留空标题() {
    // 模型常会为某个分类写空数组；留一个只有标题的块比不留更难看。
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": [
            {"t": "list", "title": "空的", "items": []},
            {"t": "text", "v": "   "},
            {"t": "list", "title": "有内容", "items": ["一条"]}
        ]}
    }))
    .unwrap();
    assert_eq!(
        p.report.blocks.len(),
        1,
        "只有一块有内容：{:?}",
        p.report.blocks
    );
    assert_eq!(p.report.blocks[0]["title"], "有内容");
}

#[test]
fn 条目的容错形态都被接受() {
    // 这几种都是实测里模型真写过的形状。报错会白费一轮请求，而意图是明确的。
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": [
            {"t": "list", "items": [{"v": "对象形态的条目"}, "字符串条目"]},
            {"t": "checks", "items": ["只有标签的检查项", {"label": "有值", "ok": false}]},
            {"t": "files", "items": ["src/a.rs", {"path": "src/b.rs"}]},
            {"t": "kv", "items": [["内存峰值", "312 MB"], {"k": "用例", "v": "958"}]}
        ]}
    }))
    .unwrap();
    assert_eq!(p.report.blocks[0]["items"][0], "对象形态的条目");
    assert_eq!(p.report.blocks[1]["items"][0]["label"], "只有标签的检查项");
    assert!(p.report.blocks[1]["items"][0].get("ok").is_none());
    assert_eq!(p.report.blocks[2]["items"][0]["path"], "src/a.rs");
    assert_eq!(p.report.blocks[3]["items"][0]["k"], "内存峰值");
    assert_eq!(p.report.blocks[3]["items"][0]["v"], "312 MB");
}

#[test]
fn 段落正文与条目都不限字数() {
    // 事故原文（2026-10-30）：一段 314 字的 `text` 被条目档的 200 字上限切断，
    // 后半句整段消失。现在一律不切——用**真实事故长度**与更长的输入各验一遍。
    let para = "正".repeat(314);
    let very_long = "长".repeat(10_000);
    let items: Vec<Value> = (0..40).map(|i| json!(format!("条目{i}"))).collect();
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": [
            {"t": "text", "v": para.clone()},
            {"t": "note", "tone": "warn", "v": very_long.clone()},
            {"t": "list", "items": items},
        ]}
    }))
    .unwrap();
    assert_eq!(p.report.blocks[0]["v"], json!(para), "text 正文原样保留");
    assert_eq!(
        p.report.blocks[1]["v"],
        json!(very_long),
        "note 正文原样保留"
    );
    assert_eq!(
        p.report.blocks[2]["items"].as_array().unwrap().len(),
        40,
        "条目数不设上限"
    );
}

#[test]
fn 块的字段不再被夹住() {
    // 反向对照：任一字段重新套上限（标题 80 / 条目 20 / md 4000 / 列 8 / 单元格 200），
    // 下面五条断言里必有一条变红。
    let long_title = "题".repeat(200);
    let long_md = "m".repeat(8000);
    let cols: Vec<String> = (0..12).map(|i| format!("列{i}")).collect();
    let cells: Vec<String> = (0..12)
        .map(|i| format!("格{i}-{}", "长".repeat(300)))
        .collect();
    let items: Vec<Value> = (0..40).map(|i| json!(format!("{i}"))).collect();
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": [
            {"t": "list", "title": long_title.clone(), "items": items},
            {"t": "md", "v": long_md.clone()},
            {"t": "table", "head": cols, "rows": [cells]}
        ]}
    }))
    .unwrap();
    let b = &p.report.blocks;
    assert_eq!(b[0]["title"], json!(long_title), "块标题原样保留");
    assert_eq!(
        b[0]["items"].as_array().unwrap().len(),
        40,
        "条目数不设上限"
    );
    assert_eq!(b[1]["v"], json!(long_md), "md 正文原样保留");
    assert_eq!(b[2]["head"].as_array().unwrap().len(), 12, "列数不设上限");
    assert_eq!(
        b[2]["rows"][0].as_array().unwrap().len(),
        12,
        "行按表头对齐（12 列全留）"
    );
    assert_eq!(
        b[2]["rows"][0][0],
        json!(format!("格0-{}", "长".repeat(300))),
        "单元格原样保留（旧的 200 字上限已取消）"
    );
}

#[test]
fn 表格的列数按head对齐() {
    // 多出来的格子渲染不出来，留着只会让「表格宽度」在前后端各算一遍。
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": [
            {"t": "table", "head": ["a", "b"], "rows": [["1", "2", "3", "4"]]}
        ]}
    }))
    .unwrap();
    assert_eq!(
        p.report.blocks[0]["rows"][0].as_array().unwrap().len(),
        2,
        "行必须与 head 等长"
    );
}

#[test]
fn 块数不设上限() {
    let blocks: Vec<Value> = (0..40)
        .map(|i| json!({"t": "text", "v": format!("第 {i} 块")}))
        .collect();
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": blocks}
    }))
    .unwrap();
    assert_eq!(p.report.blocks.len(), 40, "块数不得被裁");
}

#[test]
fn 整体体积不设上限_长附属块与尾块都保留() {
    // 反向对照：曾按「整份 report ≤6000 字」先丢 md/code、再从尾部丢块。
    let items: Vec<Value> = (0..20)
        .map(|i| json!(format!("条{i}-{}", "字".repeat(300))))
        .collect();
    let mut blocks: Vec<Value> = (0..5)
        .map(|_| json!({"t": "list", "items": items.clone()}))
        .collect();
    blocks.push(json!({"t": "md", "v": "m".repeat(4000)}));
    blocks.push(json!({"t": "code", "v": "c".repeat(4000)}));
    blocks.push(json!({"t": "text", "v": "最后一块"}));
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": blocks}
    }))
    .unwrap();
    let ts: Vec<&str> = p
        .report
        .blocks
        .iter()
        .map(|b| b["t"].as_str().unwrap())
        .collect();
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
        p.report.to_json().to_string().chars().count() > 6000,
        "本用例的输入已远超旧上限，仍应原样保留"
    );
}

// ---------------------------------------------------------------------------
// 结果形状 / 描述
// ---------------------------------------------------------------------------

#[test]
fn 结果带v3标记且不含HTML() {
    let v = execute(&json!({
        "summary": "结论卡改成块列表",
        "status": "done",
        "report": {"blocks": [
            {"t": "list", "title": "做了什么", "items": ["九种块"]}
        ]}
    }));
    assert_eq!(v["ok"], true);
    assert_eq!(v["finished"], true);
    assert_eq!(v["v"], CONTRACT_VERSION);
    assert_eq!(v["summary"], "结论卡改成块列表");
    assert!(
        v["report"].is_object(),
        "report 必须是对象（不是 HTML 字符串）"
    );
    assert_eq!(v["status"], "done");
    assert_eq!(v["report"]["blocks"][0]["t"], "list");
    assert!(
        v.get("truncated").is_none(),
        "结果里不再有 truncated 键：宿主已不截断结论（旧卡里那个键仍被前端读）"
    );

    // 失败路径：ok:false + 可读原因，且**没有** finished 标记（循环会继续）。
    let bad = execute(&json!({"summary": "<div>x</div>", "report": {"status": "done"}}));
    assert_eq!(bad["ok"], false);
    assert!(bad.get("finished").is_none());
    assert!(bad["error"].as_str().unwrap().contains("纯文本"));
}

#[test]
fn 描述声明块列表且不再教旧形状() {
    let d = tool_def();
    let desc = d.description;
    for needle in [
        "summary",
        "纯文本",
        "status",
        "report.blocks",
        "text",
        "list",
        "checks",
        "files",
        "kv",
        "table",
        "code",
        "md",
        "note",
    ] {
        assert!(desc.contains(needle), "描述缺少 {needle}");
    }
    for stale in ["fcon-", "var(--", "<body>", "CSS", "sections", "report.md"] {
        assert!(
            !desc.contains(stale),
            "描述里还留着旧契约片段 {stale:?}——模型会照着写"
        );
    }
    assert_eq!(
        d.parameters["required"],
        json!(["summary", "status", "report"]),
        "summary / status / report 三者都必须在外层"
    );
    assert_eq!(
        d.parameters["properties"]["status"]["enum"],
        json!(STATUSES),
        "status 是外层参数（与 summary 平级），不该再埋在 report 里"
    );
    assert!(
        d.parameters["properties"]["report"]["properties"]
            .get("status")
            .is_none(),
        "report 里只剩 blocks，不能还挂着 status"
    );
    // `t` 的枚举必须就是白名单本身：多写一个是「模型能写但前端不认识」的静默缺口。
    assert_eq!(
        d.parameters["properties"]["report"]["properties"]["blocks"]["items"]["properties"]["t"]
            ["enum"],
        json!(BLOCK_TYPES)
    );
    // 布尔/整数节点必须真的出现在 schema 里：否则前端只能靠运行期猜。
    let block_props =
        &d.parameters["properties"]["report"]["properties"]["blocks"]["items"]["properties"];
    // `open` **已删除**（2026-11）：`md` 块不再折叠，留着这个字段只会让模型
    // 认真填一个不影响渲染的参数，并误以为报告要靠 `open:true` 才被读到。
    assert!(
        block_props.get("open").is_none(),
        "schema 里又出现了 blocks[].open —— md 块不折叠，这个参数不该存在"
    );
    assert_eq!(
        d.parameters["properties"]["report"]["properties"]["blocks"]["items"]["properties"]["tone"]
            ["enum"],
        json!(NOTE_TONES)
    );
}

#[test]
fn 正常卡片不被截断() {
    // 反向对照：以前这里验「上限容得下一张正常卡片」，现在验正常卡片**原样**通过。
    let p = parse_finish(&json!({
        "summary": "完整的一张正常卡片",
        "status": "done",
        "report": {"blocks": [
            {"t": "text", "v": "一段说明，大约四十个字，覆盖这一块要说清的事。"},
            {"t": "list", "title": "做了什么", "items": [
                "一句话结论，大约三十个字，覆盖这一节的要点",
                "第二条"
            ]},
            {"t": "checks", "title": "验证", "items": [
                {"label": "cargo test", "value": "958 passed", "ok": true},
                {"label": "npm test", "value": "12 files", "ok": true}
            ]},
            {"t": "files", "title": "改动", "items": [{"path": "crates/app/src/finish.rs", "add": 120, "del": 40}]},
            {"t": "table", "title": "对比", "head": ["项", "基线", "实测"], "rows": [["内存", "1.2 GB", "312 MB"]]}
        ]}
    }))
    .unwrap();
    assert_eq!(p.report.blocks.len(), 5);
}

// ---------------------------------------------------------------------------
// 历史数据（只读兜底）
// ---------------------------------------------------------------------------

/// `status` 的**规范位置是外层**（与 `summary` 平级）。写进 `report` 里的旧习惯
/// 仍然要能救，但两处不一致必须报错——静默二选一会让用户看到一张标签错误的卡。
///
/// 真实缺陷（2026-10-29 查线上库）：`finish_*` 共 13 次调用、**3 次失败**，失败原因
/// 100% 是 `status` 的层级/缺省：1 次完全没写，2 次写在了另一层。语义是已经表达过的
/// 值，所以救；缺字段仍然报错（那不是放错层）。
#[test]
fn status写进report里也能救但缺了必须报错() {
    // 写进 report：提到外层，不整张卡拒掉。
    let p = parse_finish(&json!({
        "summary": "一句话结论",
        "report": { "status": "done", "blocks": [{"t": "text", "v": "正文"}] }
    }))
    .expect("report.status 应当被提到外层，而不是报错");
    assert_eq!(p.status, "done");
    assert_eq!(p.report.blocks.len(), 1, "提到外层后 blocks 必须原样保留");

    // 两处不一致：报错并指出冲突，不挑一个。
    let err = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": { "status": "blocked" }
    }))
    .expect_err("两处 status 不一致必须报错");
    assert!(err.contains("不一致"), "报错要说清冲突：{err}");

    // 两处一致：接受，且以同一值落地。
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "partial",
        "report": { "status": "partial" }
    }))
    .expect("两处一致应当接受");
    assert_eq!(p.status, "partial");

    // 完全没写 status 仍然必须报错：那不是「放错层」，是真的缺必填字段。
    let err = parse_finish(&json!({
        "summary": "x",
        "report": { "blocks": [{"t": "text", "v": "a"}] }
    }))
    .expect_err("两处都没有 status 时必须报错");
    assert!(err.contains("status"), "报错要指出缺的是 status：{err}");
}

/// 三种「必填项漏写」的错误文案都必须带上**可照抄的完整形状**。
///
/// 为什么这条要单独钉（2026-10-30 线上实测）：本会话 11 次 `finish_task` 调用
/// **5 次被拒（45%）**，全部是必填项漏写，而当时 schema 的 `required` 与字段说明
/// 都是齐的——模型缺的不是「哪个字段必填」，而是一份能照着摆层级的完整结构。
///
/// 反向对照：把三处错误文案改回只报字段名（不带 `SHAPE_HINT`）→ 本用例红。
#[test]
fn 漏写必填项时错误文案给出可照抄的完整形状() {
    // ① 缺 summary（线上真实形状：只传了 {"report": {...}}，3 次）
    let e1 = parse_finish(&json!({"status": "done",
        "report": {"blocks": []}}))
    .expect_err("缺 summary 必须报错");
    assert!(e1.contains("summary"), "{e1}");
    assert!(
        e1.contains(SHAPE_HINT),
        "缺 summary 的错误必须带完整形状（否则模型下次仍会漏）: {e1}"
    );

    // ② 缺 report（整份都没写）
    let e2 = parse_finish(&json!({"summary": "x"})).expect_err("缺 report 必须报错");
    assert!(
        e2.contains(SHAPE_HINT),
        "缺 report 的错误必须带完整形状: {e2}"
    );

    // ③ report 里缺 status（线上真实形状：{summary, report:{blocks}}，2 次）
    let e3 = parse_finish(&json!({
        "summary": "x",
        "report": {"blocks": [{"t": "text", "v": "a"}]}
    }))
    .expect_err("缺 report.status 必须报错");
    assert!(
        e3.contains(SHAPE_HINT),
        "缺 status 的错误必须带完整形状: {e3}"
    );

    // 形状本身必须是**合法 JSON**：文案里给一份写错的示例比不给更糟
    let v: serde_json::Value =
        serde_json::from_str(SHAPE_HINT).expect("SHAPE_HINT 必须是合法 JSON");
    assert_eq!(v["summary"], "一句话结论");
    assert_eq!(v["status"], "done");
    assert!(v["report"]["blocks"].is_array());
}

/// 工具描述必须点明必填项的**层级**，且与 `SHAPE_HINT` 同源。
///
/// 描述与错误文案共用同一份形状常量（`SHAPE_HINT` 的文档写了原因）；
/// 这条守「描述里真的提到了 summary / status 都在外层、report 只剩 blocks」。
#[test]
fn 工具描述点明必填项各自在哪一层() {
    let d = tool_def().description;
    assert!(d.contains("summary"), "{d}");
    assert!(
        d.contains("必填三项") && d.contains("都在**外层**"),
        "必须说清三个必填项都在外层（线上失败全是层级错位）: {d}"
    );
    assert!(
        d.contains("`status`：与 `summary` **平级**"),
        "必须说清 status 与 summary 平级，别再埋进 report: {d}"
    );
    assert!(
        d.contains("report.blocks"),
        "必须点明块列表在 report.blocks 里: {d}"
    );
    assert!(
        d.contains("照抄"),
        "描述里应给出一份可照抄的结构，而不只是文字说明: {d}"
    );
}

/// 内层与外层都有 `status` 且不一致时**报错**，不静默二选一。
///
/// 两个不同的状态值意味着模型自己也没想清楚这次是 done 还是 blocked；
/// 静默挑一个会让用户看到一张说错话的卡。
#[test]
fn 内外status冲突时报错而不是挑一个() {
    let err = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": { "status": "blocked" }
    }))
    .expect_err("两处 status 不一致时必须报错");
    assert!(err.contains("不一致"), "错误文本要说明冲突: {err}");

    // 两处一致（模型重复写了一遍）不报错：那不是矛盾。
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": { "status": "done" }
    }))
    .expect("两处一致时不该报错");
    assert_eq!(p.status, "done");
}

/// 顶层 `blocks` 必须**报错**，不是「成功但零块」。
///
/// 2026-11 之前的真实行为：`report` 只要求是对象、`blocks` 可缺省，于是
/// `{summary, status, blocks:[…], report:{}}` 整份“成功”，产出一张**零块**的卡——
/// 用户看到只有一行 summary，模型却以为交付了完整结论。与 `report.status` 同属
/// 「字段放错层」，但这边丢的是**正文本身**，所以只能报错让它重写。
///
/// 反向对照：把 `parse_finish` 里的 `reject_floating_blocks` 调用删掉 →
/// 第一条断言立即变红（重新变回「静默零块」）。
#[test]
fn 顶层blocks被明确拒绝() {
    // ① 只有顶层 blocks：报错，并指出正确位置与可照抄的形状。
    let err = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "blocks": [{"t": "text", "v": "a"}],
        "report": {}
    }))
    .expect_err("顶层 blocks 必须被拒，不能静默产出一张零块卡");
    assert!(err.contains("report.blocks"), "报错要指明它该在哪：{err}");
    assert!(
        err.contains(SHAPE_HINT),
        "报错必须带可照抄的完整形状：{err}"
    );

    // ② 两处都写且不一致：报错，不挑一份——挑错那份会丢掉一半内容。
    let err = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "blocks": [{"t": "text", "v": "顶层那份"}],
        "report": {"blocks": [{"t": "text", "v": "report 那份"}]}
    }))
    .expect_err("两处不一致必须报错");
    assert!(err.contains("不一致"), "{err}");

    // ③ 两处一致（模型重复写了一遍）：接受，不白费一轮请求。
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "blocks": [{"t": "text", "v": "a"}],
        "report": {"blocks": [{"t": "text", "v": "a"}]}
    }))
    .expect("两处完全一致时不该报错（内容没丢，语义唯一）");
    assert_eq!(p.report.blocks.len(), 1, "接受后块照常渲染");

    // ④ 反向对照：正确写法（只有 report.blocks）一直通过。
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "report": {"blocks": [{"t": "text", "v": "a"}]}
    }))
    .expect("正确写法必须通过");
    assert_eq!(p.report.blocks.len(), 1);

    // ⑤ `blocks: null` 等同没写（归一化时两者同义，报错只会白费一轮）。
    let p = parse_finish(&json!({
        "summary": "x",
        "status": "done",
        "blocks": null,
        "report": {"blocks": [{"t": "text", "v": "a"}]}
    }))
    .expect("blocks:null 不该报错");
    assert_eq!(p.report.blocks.len(), 1);
}
