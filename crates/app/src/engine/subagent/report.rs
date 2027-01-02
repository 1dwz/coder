//! 队友的**服务端读数**与交付文案：名册、结论卡渲染、回注文本。
//!
//! 从 `subagent.rs` 按关心点切出（2026-12，单文件超过 1200 行）。**只搬位置，语义未改**；
//! `super::*` 取到 `subagent` 的常量与类型，`list` 仍从 `crate::engine::subagent::list` 导出。

use super::*;

/// 名册摘要（HTTP 端点 `summary` 字段）的字符上限；也是交付文本触发「全文落盘」
/// 的体积阈值（> 此值就在末尾附落盘路径，正文本身不截断）。
///
/// 2026-12 从 `subagent.rs` 搬到这里：它只服务本模块的两处投影，名字与阈值仍是
/// 唯一一份（`defs.rs` 文案引用它）。
pub(super) const SUMMARY_MAX_CHARS: usize = 4000;

// ---------------------------------------------------------------- 服务端读数

/// 某会话派出的队友清单（`GET /api/sessions/:id/subagents` 的载荷）。
///
/// **全部由服务端算**：状态取 `runs.status`，标题取 `sessions.title`，结论取本轮
/// 结论卡（没有则退回最后一条 assistant 正文）。前端只做投影（`.coder/rules/服务器权威.md`）——让浏览器自己拼状态
/// 就会出现「界面说在跑、库里已经结束」的分叉，而两边都不报错。
pub fn list(state: &SharedState, parent_session: &str) -> anyhow::Result<Value> {
    let children = state.db.subagent_children(parent_session)?;
    let mut rows = Vec::with_capacity(children.len());
    let mut active = 0i64;
    for (s, brief) in children {
        let status = brief.as_ref().map(|b| b.status.clone());
        if matches!(status.as_deref(), Some("pending") | Some("running")) {
            active += 1;
        }
        // 结论只给**已终态**的那些：还在跑时那条「最后一条 assistant 正文」是过程稿，
        // 把它当结论展示会让用户读到一个半成品。
        // 结论只认**这一轮**（`brief` 的 run id）：续接过的队友上一轮的结论不得当成本轮的。
        let summary = match status.as_deref() {
            Some("done") | Some("error") | Some("cancelled") | Some("interrupted") => {
                match brief.as_ref().map(|b| b.id.as_str()) {
                    // 无 run（异常形态）：宁可不展示，也不拿别轮的结论冒充。
                    None => None,
                    Some(run_id) => {
                        // 结论卡优先（队友常只调 `finish_task` 交付、不写正文），没有才退回正文。
                        let card = match child_conclusion(state, &s.id, run_id) {
                            Ok(v) => v,
                            Err(e) => {
                                tracing::warn!(
                                    child = %s.id,
                                    "名册读取队友结论卡失败，回退正文: {e:#}"
                                );
                                None
                            }
                        };
                        match card {
                            // 结论卡分支只截头一次（此前两分支共用一次 clip，把正文的
                            // 尾部省略头一起截掉：双截断 bug）。
                            Some(t) => Some(clip_chars(&t, SUMMARY_MAX_CHARS)),
                            // 正文分支只截尾一次（结论在最后）。读失败不当成「没结论」
                            // （`.coder/memory/代码质量基线.md`）：这里只影响展示，降级为
                            // `None` 并留一条 warn。
                            None => match state.db.subagent_summary(&s.id, run_id) {
                                Ok(t) => t.map(|t| tail_chars(&t, SUMMARY_MAX_CHARS)),
                                Err(e) => {
                                    tracing::warn!(
                                        child = %s.id,
                                        "名册读取队友结论失败，该行将不展示摘要: {e:#}"
                                    );
                                    None
                                }
                            },
                        }
                    }
                }
            }
            _ => None,
        };
        // 失败原因（前端在 status=error 的行上展示它为什么挂了）：事实住 `runs.error`，
        // 按**这一轮**的 run id 查（`brief` 里没有 error 列，别扩 `RunBrief`——它还给
        // 侧栏用）。无 run 或读库失败 → null：读失败留 warn，不因一行读数炸掉整份名册。
        let error: Option<String> = match brief.as_ref().map(|b| b.id.as_str()) {
            None => None,
            Some(run_id) => match state.db.get_run(run_id) {
                Ok(r) => r.and_then(|r| r.error).filter(|e| !e.trim().is_empty()),
                Err(e) => {
                    tracing::warn!(
                        child = %s.id,
                        run = run_id,
                        "名册读取队友失败原因失败，该行 error 将为 null: {e:#}"
                    );
                    None
                }
            },
        };
        rows.push(json!({
            "session_id": s.id,
            "name": s.title,
            "role": crate::config::session_roles::effective(&state.db, &s.id),
            "created_at": s.created_at,
            "updated_at": s.updated_at,
            "run_id": brief.as_ref().map(|b| b.id.clone()),
            "status": status,
            "phase": brief.as_ref().and_then(|b| b.phase.clone()),
            "summary": summary,
            "error": error,
        }));
    }
    Ok(json!({
        "teammates": rows,
        "active": active,
        "limits": {
            "max_active": MAX_ACTIVE_TEAMMATES,
            "max_teammates": MAX_TEAMMATES,
            "max_depth": MAX_DEPTH,
        },
    }))
}

// ---------------------------------------------------------------- 工具侧名册

/// 工具结果里每条 `summary` 的字符上限（`include_summary=false` 时的缺省形态）。
///
/// 名册是**盘点**用的，不是读结论用的：一句话够模型判断「这条要不要细看」，
/// 4000 字符 × 16 个队友会把一次盘点变成一次上下文事故（那是 HTTP 端点与
/// `include_summary=true` 才该付的代价）。
pub const LIST_SUMMARY_MAX_CHARS: usize = 120;

/// [`list`] 的**工具侧**形态：载荷与 HTTP 端点逐字节相同，只把 `summary` 折叠成一行短句。
///
/// 为什么要两个函数而不是给 `list` 加参数：`GET /api/sessions/:id/subagents` 的载荷是
/// 前端右栏的契约（`docs/DESIGN-*` 与前端一起读它），给它加一个「默认裁剪」的分支，
/// 哪天默认值一改就会静默改变线上响应。这里是在**已经算好的结果**上做一处投影，
/// `list` 本身一个字节都没动。
///
/// `full_summary = true` 时与 [`list`] 完全等价（模型明确要看全文时才付这份体积）。
pub fn list_for_tool(
    state: &SharedState,
    parent_session: &str,
    full_summary: bool,
) -> anyhow::Result<Value> {
    let mut v = list(state, parent_session)?;
    if full_summary {
        return Ok(v);
    }
    if let Some(rows) = v.get_mut("teammates").and_then(Value::as_array_mut) {
        for row in rows.iter_mut() {
            let folded = match row.get("summary").and_then(Value::as_str) {
                Some(t) => clip_chars(&fold_one_line(t), LIST_SUMMARY_MAX_CHARS),
                None => continue,
            };
            row["summary"] = Value::String(folded);
        }
    }
    Ok(v)
}

/// 折叠成一行：换行 / 制表 / 连续空白压成一个空格。
///
/// 名册摘要与过程读数的每一行都走这一份：两处各写一遍时，一边忘了处理 `\r\n`
/// 就会在界面上显示成两行，而没有任何断言会红。
pub(super) fn fold_one_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(c);
    }
    out
}

// ---------------------------------------------------------------- 文案

/// 渲染队友交付文案（回注消息与 `wait_teammate` 的工具结果**共用这一份**）。
///
/// 两处必须同形：同一条结论在「直接读到」与「回注消息里」两种形态下措辞不同，
/// 模型会以为是两件事（历史上后台任务就是这么被读成两份结果的）。
///
/// `conclusion`（结论卡的正文）优先于 `summary`（最后一轮 assistant 正文）：
/// 队友常常只调 `finish_task` 交付、不写正文，此时结论卡才是它真正的交付物
/// （2026-12 真实任务实测：只搬正文时父代理拿到空结论，只好自己再核对一遍产物）。
///
/// **结论不截断**：默认就给全文（2026-12 复盘 P0-2：长结论实测 32,070 字曾被静默砍到 4,000）。
/// 正文 > [`SUMMARY_MAX_CHARS`] 时把整份渲染文本落盘并附路径（失败如实说），
/// 于是 `wait_teammate` 默认交付、终态回注、`dismiss` 的 `last_result` 三个出口自动同得。
pub(super) fn render_result_text(
    child: &Session,
    run_id: &str,
    status: &str,
    summary: Option<&str>,
    conclusion: Option<&str>,
    error: Option<&str>,
) -> String {
    let mut s = String::new();
    s.push_str(&format!("[队友结束] {}\n", child.title));
    s.push_str(&format!("状态: {status}\n"));
    s.push_str(&format!("会话: {}（任务 {}）\n", child.id, run_id));
    if let Some(e) = error.filter(|e| !e.trim().is_empty()) {
        s.push_str(&format!("原因: {}\n", e.trim()));
    }
    let body = conclusion
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .or_else(|| summary.map(str::trim).filter(|t| !t.is_empty()));
    match body {
        Some(t) => {
            s.push_str("结论:\n");
            s.push_str(t);
            s.push('\n');
            // 超阈值不截断：全文照给，另落盘一份并给路径（模型可用 read_file 分段读）。
            // 落盘失败不得静默：如实说「以上即全部」，模型才知道没有别的入口。
            if t.chars().count() > SUMMARY_MAX_CHARS {
                match crate::tools::spill::write_full(&s, "teammate_conclusion") {
                    Some(path) => s.push_str(&format!(
                        "（完整原文已落盘：{path}；用 read_file 分段读，或 search_code 定位）\n"
                    )),
                    None => s.push_str("（落盘失败，以上即全部内容）\n"),
                }
            }
        }
        None => s.push_str(
            "结论: （这个队友既没写正文、也没留下结论卡。它确实跑过——\
             打开它的会话就能看到完整过程与工具流水。）\n",
        ),
    }
    s
}

/// 取队友**这一轮**的结论卡并渲染成纯文本。
///
/// 读失败或没有卡片都返回 `Ok(None)`（调用方退回 assistant 正文）；**读库失败返回 `Err`**，
/// 让回注入口（`on_child_finished`）据此拒绝认领、交维护轮重试。
/// `run_id` 必填：卡只在那一轮窗口内找，续接过的队友不得拿上一轮的卡冒充本轮。
pub(super) fn child_conclusion(
    state: &SharedState,
    child_session: &str,
    run_id: &str,
) -> anyhow::Result<Option<String>> {
    match state
        .db
        .last_tool_result(child_session, run_id, crate::engine::finish::TOOL_NAME)
    {
        Ok(Some(raw)) => Ok(render_finish_blocks(&raw)),
        Ok(None) => Ok(None),
        Err(e) => Err(e),
    }
}

/// 把队友的**结论卡**（`finish_task` 的 `blocks`）渲染成纯文本。
///
/// 这是「父代理能读到的那一份交付物」：块类型白名单与前端渲染器一致
/// （`text|list|checks|files|kv|table|code|md|note`），**未知类型跳过而不报错**——
/// 结论卡里多一种块不该让整份结论消失。`files` 只给「哪个文件改了多少行」，
/// 路径与行数是父代理判断「要不要自己再核一遍」的唯一依据。
///
/// 解析失败返回 `None`（调用方退回到 assistant 正文），**不返回半截文本**：
/// 半截 JSON 拼进结论里比没有结论更糟。
fn render_finish_blocks(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let blocks = v.get("blocks")?.as_array()?;
    let mut out = String::new();
    for b in blocks {
        let Some(t) = b.get("t").and_then(Value::as_str) else {
            continue;
        };
        let title = b
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match t {
            "text" | "md" => {
                if let Some(v) = b.get("v").and_then(Value::as_str) {
                    push_section(&mut out, title, v);
                }
            }
            "code" => {
                if let Some(v) = b.get("v").and_then(Value::as_str) {
                    push_section(&mut out, title, v);
                }
            }
            "note" => {
                if let Some(v) = b.get("v").and_then(Value::as_str) {
                    push_section(&mut out, title.or(Some("注")), v);
                }
            }
            "list" => {
                let items = b.get("items").and_then(Value::as_array);
                let mut text = String::new();
                for it in items.into_iter().flatten() {
                    if let Some(s) = it.as_str() {
                        text.push_str(&format!("- {s}\n"));
                    }
                }
                if !text.is_empty() {
                    push_section(&mut out, title, text.trim_end());
                }
            }
            "checks" => {
                let mut text = String::new();
                for it in b
                    .get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let label = it.get("label").and_then(Value::as_str).unwrap_or("");
                    let value = it.get("value").and_then(Value::as_str).unwrap_or("");
                    let ok = it.get("ok").and_then(Value::as_bool);
                    let flag = match ok {
                        Some(false) => "（未通过）",
                        _ => "",
                    };
                    text.push_str(&format!("- {label}: {value}{flag}\n"));
                }
                if !text.is_empty() {
                    push_section(&mut out, title.or(Some("验证")), text.trim_end());
                }
            }
            "kv" => {
                let mut text = String::new();
                for it in b
                    .get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let k = it.get("k").and_then(Value::as_str).unwrap_or("");
                    let val = it.get("v").and_then(Value::as_str).unwrap_or("");
                    text.push_str(&format!("- {k}: {val}\n"));
                }
                if !text.is_empty() {
                    push_section(&mut out, title, text.trim_end());
                }
            }
            "files" => {
                let mut text = String::new();
                for it in b
                    .get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let path = it.get("path").and_then(Value::as_str).unwrap_or("");
                    let add = it.get("add").and_then(Value::as_i64).unwrap_or(0);
                    let del = it.get("del").and_then(Value::as_i64).unwrap_or(0);
                    text.push_str(&format!("- {path} (+{add} −{del})\n"));
                }
                if !text.is_empty() {
                    push_section(&mut out, title.or(Some("改动")), text.trim_end());
                }
            }
            "table" => {
                let head = b
                    .get("head")
                    .and_then(Value::as_array)
                    .map(|h| {
                        h.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" | ")
                    })
                    .unwrap_or_default();
                let mut text = String::new();
                if !head.is_empty() {
                    text.push_str(&format!("{head}\n"));
                }
                for row in b
                    .get("rows")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let cells: Vec<&str> = row
                        .as_array()
                        .map(|r| r.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    if !cells.is_empty() {
                        text.push_str(&format!("{}\n", cells.join(" | ")));
                    }
                }
                if !text.is_empty() {
                    push_section(&mut out, title, text.trim_end());
                }
            }
            // 未知块类型：跳过（不在模型可见的交付里制造「未识别的块」噪声）
            _ => {}
        }
    }
    if out.trim().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 追加一节：有标题时先写标题行。
fn push_section(out: &mut String, title: Option<&str>, body: &str) {
    if let Some(t) = title {
        out.push_str(&format!("{t}\n"));
    }
    out.push_str(body);
    out.push('\n');
}

/// 取末尾最多 `max` 个字符（结论在最后；UTF-8 边界安全）。
fn tail_chars(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let skip = n - max;
    let mut out: String = s.chars().skip(skip).collect();
    out.insert_str(0, "…（前段已省略）\n");
    out
}

/// 截断到 `max` 个字符并补省略标记（UTF-8 边界安全）。
///
/// `pub(super)`：`subagent/transcript.rs` 的每一行也走这一份口径——同一份「怎么截」
/// 在交付文案与过程读数里出现两种写法，用户读到的两处截断就会长得不一样。
pub(super) fn clip_chars(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}
