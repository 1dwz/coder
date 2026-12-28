//! 待办清单工具（`todo_write`）：模型维护「本任务还剩哪几步」的**覆盖式**清单。
//!
//! 只写库不写盘：清单是模型自己的进度记账，不改变工作区任何状态，
//! 因此与其他协议工具一样恒可用（见 `tool_catalog::protocol_names`）。

use serde_json::{json, Value};

pub const TOOL_NAME: &str = "todo_write";

/// 清单最大条数（与 `MAX_PLAN_ITEMS` 同一上限：超过它不是待办而是长篇正文）。
pub const MAX_TODOS: usize = 50;
/// 单条内容的最大字节数：待办是一句话，不是段落。
pub const MAX_CONTENT_BYTES: usize = 200;

/// 合法状态（顺序即生命周期：pending → in_progress → completed / cancelled）。
pub const STATUSES: &[&str] = &["pending", "in_progress", "completed", "cancelled"];

pub fn tool_def() -> crate::contracts::ToolDef {
    use crate::tools::schema::{array, enum_str, object, params_object, string};
    // 条数与字节上限写进参数说明时**必须引用常量**，不写死数字：
    // 另一个「50」「200」在一处改了、另一处没改，模型就会按旧上限规划而被打回。
    let items_hint = format!("完整的待办清单（1~{MAX_TODOS} 项），整份替换上一份。");
    let content_hint = format!(
        "这一项要做的事，一句话（去空白后非空、≤{MAX_CONTENT_BYTES} 字节）。不要写整段说明。"
    );
    crate::contracts::ToolDef {
        name: TOOL_NAME.into(),
        description:
            "维护本任务的待办清单（覆盖式）。\
             多步任务必须用它记账：**三步及以上的任务开工前先建清单再动手**，每完成一项立刻更新，\
             不要在脑子里记进度，也不要只对用户口头描述计划。\
             todos 是一份**完整**清单：每次调用都用它整份替换上一份，不要只发改动项\
             （少发的项会被当成删掉）。\
             状态只有 pending / in_progress / completed / cancelled 四个值；\
             **整份清单最多一个 in_progress**——推进下一步时，在同一次调用里把上一步改成 completed、\
             下一步改成 in_progress，不要一次标两个 in_progress（会被整份拒绝，本次改动全部不生效）。\
             一步就能办完的事不要建；调用 finish_task 之前先清掉清单里未完成的项（做完的标 completed，\
             确实不做的标 cancelled 并在正文里说明原因）。"
                .into(),
        parameters: params_object(&[(
            "todos",
            array(
                object(&[
                    (
                        "id",
                        string().desc(
                            "可选。这一项的稳定标识，供你自己在后续调用里引用；省略时按 1 基序号自动生成。",
                        ),
                        false,
                    ),
                    (
                        "content",
                        string().desc(&content_hint),
                        true,
                    ),
                    (
                        "status",
                        enum_str(STATUSES).desc(
                            "这一项的状态：pending（未开始）/ in_progress（进行中，整份清单最多一个）/ \
                             completed（已完成）/ cancelled（放弃，不做了）。",
                        ),
                        true,
                    ),
                    (
                        "blockedBy",
                        array(string()).desc(
                            "可选。本项**依赖**的待办 id 列表（它们没做完本项就做不动）。\
                             只能引用本清单里存在的 id，不能包含自己，也不能形成环。",
                        ),
                        false,
                    ),
                ])
                .desc(
                    "清单的一项。每次调用都要给出**全部**项，不是只给改动的那几项。",
                ),
            )
            .desc(&items_hint),
            true,
        )]),
    }
}

pub fn tool_def_def() -> crate::contracts::ToolDef {
    tool_def()
}

/// 校验并回显整份清单。任何一条不合法即整体拒绝（不做部分接受）：
/// 部分接受会让模型以为改动的项都生效了，实际少了几条而不报错。
pub fn execute(args: &Value) -> Value {
    let Some(todos) = args.get("todos").and_then(Value::as_array) else {
        return json!({"ok":false,"error":"todos 必须是数组"});
    };
    if todos.is_empty() || todos.len() > MAX_TODOS {
        return json!({"ok":false,"error":format!("待办条数必须在 1 到 {MAX_TODOS} 之间")});
    }
    let mut out = Vec::with_capacity(todos.len());
    let mut active = 0;
    for (i, item) in todos.iter().enumerate() {
        let content = item
            .get("content")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let status = item.get("status").and_then(Value::as_str).unwrap_or("");
        // 两种错分开报：一句话把两个字段包进去（旧文案）会让调用方不知道改哪一个，
        // 而 status 不合法时它还得回去翻 description 才能查到四个合法值（实测 2026-10-28）。
        if content.is_empty() || content.len() > MAX_CONTENT_BYTES {
            return json!({"ok":false,"error":format!(
                "第 {} 项 content 无效：需要非空且 ≤{MAX_CONTENT_BYTES} 字节（收到 {} 字节）",
                i + 1,
                content.len()
            )});
        }
        if !STATUSES.contains(&status) {
            return json!({"ok":false,"error":format!(
                "第 {} 项 status 无效（{:?}）：合法值是 {}（同一时刻只能有一个 in_progress）",
                i + 1,
                status,
                STATUSES.join(" / ")
            )});
        }
        if status == "in_progress" {
            active += 1;
        }
        // id 缺省用 1 基序号：它是给模型自己引用的稳定标识，不是我们需要的数据。
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| (i + 1).to_string());
        out.push(json!({"id":id,"content":content,"status":status}));
    }
    if active > 1 {
        return json!({"ok":false,"error":"同一时刻只能有一个 in_progress 项"});
    }
    // `blockedBy`（借鉴 qwen-code 的 todo 依赖）：两遍校验——先有全部 id，再逐项检查
    // 引用存在 / 不含自己 / 不成环。**整份拒绝**而不是丢弃坏引用：丢掉会让模型以为依赖记下了。
    let ids: Vec<String> = out
        .iter()
        .map(|v| v["id"].as_str().unwrap_or_default().to_string())
        .collect();
    for (i, item) in todos.iter().enumerate() {
        let Some(b) = item.get("blockedBy") else {
            continue;
        };
        if b.is_null() {
            continue;
        }
        let Some(arr) = b.as_array() else {
            return json!({"ok":false,"error":format!(
                "第 {} 项 blockedBy 必须是 id 的数组（收到 {}）",
                i + 1,
                b
            )});
        };
        let mut blocked: Vec<String> = Vec::new();
        for v in arr {
            let Some(id) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                return json!({"ok":false,"error":format!(
                    "第 {} 项 blockedBy 里有空值或非字符串（要写依赖项的 id）",
                    i + 1
                )});
            };
            if id == ids[i] {
                return json!({"ok":false,"error":format!(
                    "第 {} 项的 blockedBy 不能包含它自己（id={id}）",
                    i + 1
                )});
            }
            if !ids.iter().any(|x| x == id) {
                return json!({"ok":false,"error":format!(
                    "第 {} 项 blockedBy 引用了不存在的 id: {id}（本清单的 id: {}）",
                    i + 1,
                    ids.join(", ")
                )});
            }
            if !blocked.iter().any(|x| x == id) {
                blocked.push(id.to_string());
            }
        }
        if !blocked.is_empty() {
            out[i]["blockedBy"] = json!(blocked);
        }
    }
    if let Some(cycle) = find_blocked_cycle(&ids, &out) {
        return json!({"ok":false,"error":format!(
            "blockedBy 形成了循环依赖：{cycle}（一个待办不能直接或间接依赖自己）"
        )});
    }
    let count = |s: &str| out.iter().filter(|v| v["status"] == s).count();
    let (completed, cancelled) = (count("completed"), count("cancelled"));
    json!({
        "ok": true,
        "todos": out,
        "completed": completed,
        "cancelled": cancelled,
        "total": todos.len(),
    })
}

/// `blockedBy` 环检测：返回展示用的环路径（`a → b → a`），无环返回 `None`。
///
/// `ids` 与 `out` 同长、按位置对齐；依赖边取 `out[i].blockedBy` 里的 id（调用前已校验存在）。
/// 三色 DFS（0 未访 / 1 在当前栈 / 2 已完成）：碰到栈上的节点就是环。
fn find_blocked_cycle(ids: &[String], out: &[Value]) -> Option<String> {
    let n = ids.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, v) in out.iter().enumerate() {
        let Some(arr) = v.get("blockedBy").and_then(Value::as_array) else {
            continue;
        };
        for dep in arr {
            let Some(dep_id) = dep.as_str() else {
                continue;
            };
            if let Some(j) = ids.iter().position(|x| x == dep_id) {
                adj[i].push(j);
            }
        }
    }
    fn dfs(
        u: usize,
        adj: &[Vec<usize>],
        state: &mut [u8],
        stack: &mut Vec<usize>,
    ) -> Option<Vec<usize>> {
        state[u] = 1;
        stack.push(u);
        for &v in &adj[u] {
            if state[v] == 1 {
                let start = stack.iter().position(|&x| x == v).unwrap_or(0);
                let mut cyc = stack[start..].to_vec();
                cyc.push(v);
                return Some(cyc);
            }
            if state[v] == 0 {
                if let Some(c) = dfs(v, adj, state, stack) {
                    return Some(c);
                }
            }
        }
        stack.pop();
        state[u] = 2;
        None
    }
    let mut state = vec![0u8; n];
    let mut stack: Vec<usize> = Vec::new();
    for u in 0..n {
        if state[u] == 0 {
            if let Some(cyc) = dfs(u, &adj, &mut state, &mut stack) {
                let names: Vec<&str> = cyc.iter().map(|&i| ids[i].as_str()).collect();
                return Some(names.join(" → "));
            }
        }
    }
    None
}

/// 执行并把**合法**清单落进 `session_todos`（右栏「待办」块的数据源）。
///
/// 只有 `ok:true` 的清单才落库：一次被拒的调用（条数超限 / status 写错）**没有**
/// 改变任何清单状态，把它写进去会让右栏显示一份模型自己都没接受的清单。
///
/// 落库失败**不影响**工具回执：清单是「给人看的进度」，工具本身已经按 `ok:true` 生效了。
/// 但必须留 warn——否则「右栏一直不更新」与「落库坏了」不可区分。
pub fn execute_and_persist(
    db: &crate::platform::db::Db,
    session_id: &str,
    run_id: &str,
    args: &Value,
) -> Value {
    let out = execute(args);
    if out.get("ok").and_then(Value::as_bool) == Some(true) {
        let payload = serde_json::to_string(&out).unwrap_or_default();
        if let Err(e) = db.save_session_todos(session_id, run_id, &payload) {
            tracing::warn!(
                session = %session_id,
                run = %run_id,
                "待办清单落库失败（右栏读数不会更新）: {e:#}"
            );
        }
    }
    out
}

#[cfg(test)]
mod tests;
