//! 待办清单工具（`todo_write`）：模型维护「本任务还剩哪几步」的**覆盖式**清单。
//!
//! 语义对照 `QwenLM/qwen-code` 主实现 `packages/core/src/tools/todoWrite.ts`
//! （`validateTodos` / `preserveTodoDependencies` / `execute`）：
//! - 单项 `{id, content, status, blockedBy?}`：`id` 必填且数组内唯一、≤500 字符；
//!   `status` 只有 `pending` / `in_progress` / `completed` 三态；`blockedBy` 只能引用本清单
//!   的 id，不得重复 / 自引 / 引用未知 id / 成环（Kahn 拓扑排序）。
//! - 旧清单仍有未完成项时，新项**省略** `blockedBy` 会继承同 id 旧项的依赖（只保留新列表
//!   仍存在的 id）；显式 `[]` 表示清除；继承后若成环则回退调用方原始入参。
//! - 旧/新列表按值深度相等 → no-op：不写库、不改 planId，回「already up to date」。
//! - `planId`：新计划（旧空 / 旧全 completed 且有变化）生成 UUID，其余沿用旧值。
//! - 空数组 `[]` 表示清空清单。
//!
//! 只写库不写盘：清单是模型自己的进度记账，不改变工作区任何状态，
//! 因此与其他协议工具一样恒可用（见 `tool_catalog::protocol_names`）。

use crate::platform::state::SharedState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

pub const TOOL_NAME: &str = "todo_write";

/// 合法状态（与 qwen `todoWrite.ts` 的三态一致：`cancelled` 已删除）。
pub const STATUSES: &[&str] = &["pending", "in_progress", "completed"];

/// 待办 id 与 `blockedBy` 引用项的最大字符数（qwen `validateTodos`：≤500）。
pub const MAX_ID_CHARS: usize = 500;

/// `execute_with_plan` 把上一份计划状态交给 [`execute`] 用的内部键。
///
/// [`execute`] 的签名必须保持 `pub fn execute(args: &Value) -> Value`：前端契约门禁
/// `frontend/gates/contract.test.mjs` 锚定这个函数的函数体检查 `TodoItem` 的 json 键
/// （`id` / `content` / `status`），所以回执组装必须住在它里面。生产路径经
/// [`execute_with_hooks`] / [`execute_with_plan`] 注入，模型参数里的同名键会被无条件覆盖。
const PREVIOUS_PLAN_KEY: &str = "__previous_todo_plan";

const DESCRIPTION: &str = concat!(
    "当明确记录进度有助于澄清问题时，用本工具创建并维护一份用户可见的精简任务清单。\n\n",
    "## 何时使用\n",
    "- 复杂、含糊或多阶段的工作；有多个独立结果或重要依赖；需要检查点；或用户明确要求待办清单。\n",
    "- 不要用于简单或单步的工作、纯对话或信息类请求、以及可直接回答或完成的任务——除非用户明确要求清单。\n\n",
    "## 规划清单\n",
    "- 保持清单简短、面向结果：用少量有意义、按逻辑顺序排列、可验证的步骤；不要为每个错误、文件、命令或小改动单独建待办。\n",
    "- 仅在工作存在真实依赖时使用 blockedBy：只引用本清单里的待办 id，独立的工作不要写依赖。\n",
    "- 整份清单最多一个 in_progress。已有计划时保持状态最新：完成的工作标 completed，范围或方案变化时修订计划，",
    "删掉不再相关的项；不要把未完成或受阻的工作标成 completed。\n",
    "- 每次调用都给出完整清单（整份替换上一份；不要只发改动项，少发的项会被当成删掉）；传空数组 [] 表示清空清单。\n",
    "- 调用本工具后不要在正文里重复抄写整份清单。"
);

const NOOP_LLM_CONTENT: &str = "Todo list is already up to date. No changes were needed.\n\n<system-reminder>\nYour todo list was not modified because it is already current. Continue with your existing tasks.\n</system-reminder>";

/// 上一份清单状态（qwen 计划文件的 `{planId?, todos}` 形状）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoPlanState {
    #[serde(rename = "planId", default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    #[serde(default)]
    pub todos: Vec<TodoItem>,
}

/// 一条待办。`blockedBy` 缺席（`None`）与显式 `[]`（`Some(vec![])`）是两种不同的值：
/// 深度相等判 no-op 时要区分，依赖保留的「省略才继承、`[]` 清除」也靠它。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: String,
    #[serde(rename = "blockedBy", default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<Vec<String>>,
}

/// 变更集（qwen `detectTodoChanges`）：`created` = id 不在旧列表的新项；
/// `completed` = 旧状态非 completed 且新状态为 completed 的项。
#[derive(Debug, Clone, Default)]
struct TodoChanges {
    created: Vec<TodoItem>,
    completed: Vec<TodoItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TodoValidationError {
    Invalid(String),
    Cycle(String),
}

impl TodoValidationError {
    fn message(&self) -> &str {
        match self {
            Self::Invalid(m) | Self::Cycle(m) => m,
        }
    }
}

pub fn tool_def() -> crate::contracts::ToolDef {
    use crate::tools::schema::{array, enum_str, object, params_object, string};
    let mut parameters = params_object(&[(
        "todos",
        array(
            object(&[
                (
                    "id",
                    string().desc(&format!(
                        "必填。待办 id：去除空白后非空、不超过 {MAX_ID_CHARS} 字符；数组内唯一，供 blockedBy 引用。"
                    )),
                    true,
                ),
                (
                    "content",
                    string().desc("必填。这一项要做的事（去除空白后非空）。"),
                    true,
                ),
                (
                    "status",
                    enum_str(STATUSES).desc(
                        "必填。这一项的状态：pending（未开始）/ in_progress（进行中）/ completed（已完成）。\
                         同一时刻最多一个 in_progress。",
                    ),
                    true,
                ),
                (
                    "blockedBy",
                    array(string()).desc(
                        "可选。本项依赖的待办 id 列表（它们完成后本项才可开始）：\
                         只能引用本清单里的 id，不得重复、不能包含自己、不能成环。\
                         旧清单仍有未完成项时，省略 blockedBy 会沿用同 id 旧项的依赖；显式写 [] 表示清除。",
                    ),
                    false,
                ),
            ])
            .desc("清单的一项。每次调用都要给出全部项，不是只给改动的那几项。"),
        )
        .desc("更新后的完整待办清单（整份替换上一份；空数组 [] 表示清空清单）。"),
        true,
    )]);
    // qwen schema（todoWrite.ts:36-77）里 DSL 表达不了的约束，按同一份字段就地补齐：
    // 单项拒绝未知键（additionalProperties:false）、content minLength=1、
    // id 与 blockedBy 每项 maxLength=500、blockedBy uniqueItems。
    // 根节点仍按 `params_object` 的约定不写 additionalProperties。
    let item = &mut parameters["properties"]["todos"]["items"];
    item["additionalProperties"] = json!(false);
    item["properties"]["content"]["minLength"] = json!(1);
    item["properties"]["id"]["maxLength"] = json!(MAX_ID_CHARS);
    item["properties"]["blockedBy"]["uniqueItems"] = json!(true);
    item["properties"]["blockedBy"]["items"]["maxLength"] = json!(MAX_ID_CHARS);
    crate::contracts::ToolDef {
        name: TOOL_NAME.into(),
        description: DESCRIPTION.into(),
        parameters,
    }
}

pub fn tool_def_def() -> crate::contracts::ToolDef {
    tool_def()
}

/// 校验并回显整份清单。任何一条不合法即整体拒绝（不做部分接受）：
/// 部分接受会让模型以为改动的项都生效了，实际少了几条而不报错。
///
/// 无历史上下文的纯执行入口（等价于「旧清单为空」）。带旧状态的生产路径走
/// [`execute_and_persist`] / [`execute_with_plan`]。
pub fn execute(args: &Value) -> Value {
    // 上一份计划状态由 `execute_with_plan` 经内部键传入；直接调用 = 空计划。
    let previous: TodoPlanState = args
        .get(PREVIOUS_PLAN_KEY)
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();

    let incoming = match parse_todos(args) {
        Ok(t) => t,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    if let Err(e) = validate_todos(&incoming) {
        return json!({ "ok": false, "error": e.message() });
    }
    // qwen 先做依赖保留，再校验保留后的候选清单；保留引入环时回退调用方原始入参。
    let final_todos = preserve_todo_dependencies(&incoming, &previous.todos);
    if let Err(e) = validate_todos(&final_todos) {
        return json!({ "ok": false, "error": e.message() });
    }

    // 回执里的待办项：字段名与 `TodoItem` 契约同源（id / content / status / blockedBy）。
    let render_todos = |items: &[TodoItem]| -> Vec<Value> {
        items
            .iter()
            .map(|t| {
                let mut v = json!({
                    "id": &t.id,
                    "content": &t.content,
                    "status": &t.status,
                });
                if let Some(deps) = &t.blocked_by {
                    v["blockedBy"] = json!(deps);
                }
                v
            })
            .collect()
    };

    let unchanged = final_todos == previous.todos;
    let (plan_id, changes, output) = if unchanged {
        (
            previous.plan_id.clone(),
            TodoChanges::default(),
            NOOP_LLM_CONTENT.to_string(),
        )
    } else {
        let changes = detect_todo_changes(&previous.todos, &final_todos);
        // qwen startsNewPlan：旧清单为空，或旧清单全是 completed 且本次有变化 → 新计划。
        let active_plan_id = if final_todos.is_empty() {
            None
        } else {
            let starts_new_plan =
                previous.todos.is_empty() || previous.todos.iter().all(|t| t.status == "completed");
            if starts_new_plan || previous.plan_id.is_none() {
                Some(new_plan_id())
            } else {
                previous.plan_id.clone()
            }
        };
        // qwen resultPlanId = activePlanId ?? previousPlan.planId（清空时回执仍带旧 planId）。
        let result_plan_id = active_plan_id.or_else(|| previous.plan_id.clone());
        let output = build_llm_content(&final_todos);
        (result_plan_id, changes, output)
    };

    let completed_count = final_todos
        .iter()
        .filter(|t| t.status == "completed")
        .count();
    let mut out = json!({
        "ok": true,
        "todos": render_todos(&final_todos),
        "changes": {
            "created": render_todos(&changes.created),
            "completed": render_todos(&changes.completed),
        },
        "unchanged": unchanged,
        "total": final_todos.len(),
        "completed": completed_count,
        "output": output,
    });
    if let Some(pid) = plan_id {
        out["planId"] = json!(pid);
    }
    out
}

/// 带上一份计划状态的纯执行入口（不读写库）：依赖保留 / no-op / planId 沿用都在 [`execute`] 里。
pub fn execute_with_plan(args: &Value, previous: &TodoPlanState) -> Value {
    let mut augmented = match args {
        Value::Object(map) => map.clone(),
        // 非对象参数：交给 execute 报「todos 必须是数组」一类错误。
        _ => return execute(args),
    };
    augmented.insert(
        PREVIOUS_PLAN_KEY.into(),
        serde_json::to_value(previous).unwrap_or(Value::Null),
    );
    execute(&Value::Object(augmented))
}

/// 解析并校验单项结构（qwen `validateTodos` 的形状部分 + schema 的 `additionalProperties:false`）。
fn parse_todos(args: &Value) -> Result<Vec<TodoItem>, String> {
    let Some(value) = args.get("todos") else {
        return Err("参数 todos 必须是数组".into());
    };
    let Some(arr) = value.as_array() else {
        return Err("参数 todos 必须是数组".into());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (index, raw) in arr.iter().enumerate() {
        out.push(parse_todo(raw, index)?);
    }
    Ok(out)
}

fn parse_todo(raw: &Value, index: usize) -> Result<TodoItem, String> {
    let Some(obj) = raw.as_object() else {
        return Err(format!("第 {} 项必须是对象", index + 1));
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "id" | "content" | "status" | "blockedBy") {
            return Err(format!(
                "第 {} 项含有未知字段 \"{key}\"：只允许 id、content、status、blockedBy",
                index + 1
            ));
        }
    }
    let id = match obj.get("id").and_then(Value::as_str) {
        Some(id) if !id.trim().is_empty() && id.chars().count() <= MAX_ID_CHARS => id.to_string(),
        _ => {
            return Err(format!(
                "第 {} 项 id 无效：必须是非空字符串（去除空白后非空）且不超过 {MAX_ID_CHARS} 字符",
                index + 1
            ))
        }
    };
    let content = match obj.get("content").and_then(Value::as_str) {
        Some(c) if !c.trim().is_empty() => c.to_string(),
        _ => {
            return Err(format!(
                "第 {} 项 content 无效：必须是非空字符串（去除空白后非空）",
                index + 1
            ))
        }
    };
    let status = match obj.get("status") {
        Some(Value::String(s)) if STATUSES.contains(&s.as_str()) => s.clone(),
        other => {
            let shown = match other {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => "缺失".into(),
            };
            return Err(format!(
                "第 {} 项 status 无效（{:?}）：合法值是 {}",
                index + 1,
                shown,
                STATUSES.join(" / ")
            ));
        }
    };
    let blocked_by = match obj.get("blockedBy") {
        None => None,
        Some(v) => {
            let Some(arr) = v.as_array() else {
                return Err(format!(
                    "第 {} 项 blockedBy 必须是字符串数组（待办 id 列表）",
                    index + 1
                ));
            };
            let mut deps = Vec::with_capacity(arr.len());
            for dep in arr {
                match dep.as_str() {
                    Some(s) if !s.trim().is_empty() && s.chars().count() <= MAX_ID_CHARS => {
                        deps.push(s.to_string())
                    }
                    _ => {
                        return Err(format!(
                            "第 {} 项 blockedBy 里有无效值：每项都必须是去除空白后非空、不超过 {MAX_ID_CHARS} 字符的待办 id 字符串",
                            index + 1
                        ))
                    }
                }
            }
            Some(deps)
        }
    };
    Ok(TodoItem {
        id,
        content,
        status,
        blocked_by,
    })
}

/// 语义校验（qwen `validateTodos` 的组内部分）：id 唯一、blockedBy 不重复 / 不自引 /
/// 不引用未知 id、Kahn 拓扑排序检环。
fn validate_todos(todos: &[TodoItem]) -> Result<(), TodoValidationError> {
    let mut ids: HashSet<&str> = HashSet::with_capacity(todos.len());
    for t in todos {
        if !ids.insert(t.id.as_str()) {
            return Err(TodoValidationError::Invalid(format!(
                "待办 id 必须在数组内唯一（重复：\"{}\"）",
                t.id
            )));
        }
    }
    for t in todos {
        let deps = t.blocked_by.as_deref().unwrap_or(&[]);
        let mut seen: HashSet<&str> = HashSet::with_capacity(deps.len());
        for dep in deps {
            if !seen.insert(dep.as_str()) {
                return Err(TodoValidationError::Invalid(format!(
                    "待办 \"{}\" 的 blockedBy 不得重复引用 \"{dep}\"",
                    t.id
                )));
            }
        }
        if deps.iter().any(|d| d == &t.id) {
            return Err(TodoValidationError::Invalid(format!(
                "待办 \"{}\" 的 blockedBy 不能包含它自己",
                t.id
            )));
        }
        if let Some(missing) = deps.iter().find(|d| !ids.contains(d.as_str())) {
            return Err(TodoValidationError::Invalid(format!(
                "待办 \"{}\" 的 blockedBy 引用了不存在的 id \"{missing}\"",
                t.id
            )));
        }
    }

    // Kahn 拓扑排序：入度（blockedBy 条数）为零的先出队，全部出队即无环。
    let mut remaining: HashMap<&str, usize> = HashMap::with_capacity(todos.len());
    let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
    for t in todos {
        let deps = t.blocked_by.as_deref().unwrap_or(&[]);
        remaining.insert(t.id.as_str(), deps.len());
        for dep in deps {
            dependents
                .entry(dep.as_str())
                .or_default()
                .push(t.id.as_str());
        }
    }
    let mut queue: VecDeque<&str> = todos
        .iter()
        .filter(|t| remaining.get(t.id.as_str()).copied().unwrap_or(0) == 0)
        .map(|t| t.id.as_str())
        .collect();
    let mut processed = 0usize;
    while let Some(id) = queue.pop_front() {
        processed += 1;
        if let Some(children) = dependents.get(id) {
            for &child in children {
                if let Some(rem) = remaining.get_mut(child) {
                    *rem = rem.saturating_sub(1);
                    if *rem == 0 {
                        queue.push_back(child);
                    }
                }
            }
        }
    }
    if processed != todos.len() {
        let mut stuck: Vec<&str> = todos
            .iter()
            .filter(|t| remaining.get(t.id.as_str()).copied().unwrap_or(0) > 0)
            .map(|t| t.id.as_str())
            .collect();
        stuck.sort_unstable();
        return Err(TodoValidationError::Cycle(format!(
            "blockedBy 形成了循环依赖（待办依赖不得成环）：{}",
            stuck.join(", ")
        )));
    }
    Ok(())
}

/// qwen `preserveTodoDependencies`（todoWrite.ts:249-296）。
///
/// 旧清单仍存在未完成项（`hasActivePlan`）时，新项**省略** `blockedBy` 且同 id 旧项带有
/// `blockedBy` → 继承旧值，但只保留新列表里仍存在的 id（删掉依赖目标是合法的收缩编辑，
/// 带着悬空引用会让整次调用在校验期被拒）。显式 `[]` 不清除判定：`[]` 不是「省略」，仍然清除。
/// 保留的边可能和调用方显式边合成环（例如把依赖链反向）→ 回退调用方原始入参，
/// 不因为保留的、模型根本没发过的边让整次调用失败。
fn preserve_todo_dependencies(todos: &[TodoItem], old_todos: &[TodoItem]) -> Vec<TodoItem> {
    let has_active_plan = old_todos.iter().any(|t| t.status != "completed");
    let old_by_id: HashMap<&str, &TodoItem> =
        old_todos.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut preserved_any = false;
    let candidate: Vec<TodoItem> = todos
        .iter()
        .map(|todo| {
            if todo.blocked_by.is_some() || !has_active_plan {
                return todo.clone();
            }
            let Some(old) = old_by_id.get(todo.id.as_str()) else {
                return todo.clone();
            };
            let Some(old_deps) = old.blocked_by.as_ref() else {
                return todo.clone();
            };
            let kept: Vec<String> = old_deps
                .iter()
                .filter(|dep| {
                    todos
                        .iter()
                        .any(|incoming| incoming.id.as_str() == dep.as_str())
                })
                .cloned()
                .collect();
            preserved_any = true;
            TodoItem {
                blocked_by: Some(kept),
                ..todo.clone()
            }
        })
        .collect();
    if preserved_any
        && matches!(
            validate_todos(&candidate),
            Err(TodoValidationError::Cycle(_))
        )
    {
        return todos.to_vec();
    }
    candidate
}

fn detect_todo_changes(old_todos: &[TodoItem], new_todos: &[TodoItem]) -> TodoChanges {
    let old_by_id: HashMap<&str, &TodoItem> =
        old_todos.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut changes = TodoChanges::default();
    for todo in new_todos {
        match old_by_id.get(todo.id.as_str()) {
            None => changes.created.push(todo.clone()),
            Some(old) if old.status != "completed" && todo.status == "completed" => {
                changes.completed.push(todo.clone());
            }
            _ => {}
        }
    }
    changes
}

/// qwen `llmContent` 的模型可见文案：空列表 = 已清空；非空 = 已修改 + 最新清单提醒。
fn build_llm_content(final_todos: &[TodoItem]) -> String {
    if final_todos.is_empty() {
        return "Todo list has been cleared.\n\n<system-reminder>\nYour todo list is now empty. DO NOT mention this explicitly to the user. You have no pending tasks in your todo list.\n</system-reminder>".to_string();
    }
    let todos_json = serde_json::to_string(final_todos).unwrap_or_else(|_| "[]".to_string());
    format!(
        "Todos have been modified successfully. Ensure that you continue to use the todo list to track your progress. Please proceed with the current tasks if applicable\n\n<system-reminder>\nYour todo list has changed. DO NOT mention this explicitly to the user. Here are the latest contents of your todo list:\n\n{todos_json}. Continue on with the tasks at hand if applicable.\n</system-reminder>"
    )
}

/// 生成计划 id（UUID v4 形状，qwen `randomUUID()` 的等价物）。
///
/// 随机源取自系统 CSPRNG；取随机数失败极少见，不能为此把一次合法调用变成失败，
/// 退化为时间戳 + 进程内序号拼出的 16 字节（仍保证 UUID 形状与进程内唯一）。
fn new_plan_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let now = crate::platform::clock::unix_millis();
        b[..8].copy_from_slice(&now.to_be_bytes());
        b[8..].copy_from_slice(&seq.to_be_bytes());
    }
    // RFC 4122：版本 4 + variant 10xx。
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// 从 `session_todos.payload`（`execute` 的完整回执 JSON）还原上一份计划状态。
///
/// 空清单时忽略旧 `planId`：qwen 清空后写进计划文件的是 `activePlanId = undefined`
/// （文件不再带 planId），下一次非空清单必然开新计划；回执里的旧 planId 只用于展示。
fn load_plan(db: &crate::platform::db::Db, session_id: &str) -> Result<TodoPlanState, String> {
    let row = db.session_todos(session_id).map_err(|e| format!("{e:#}"))?;
    let Some(row) = row else {
        return Ok(TodoPlanState::default());
    };
    let value: Value = serde_json::from_str(&row.payload)
        .map_err(|e| format!("已保存的 payload 不是合法 JSON：{e}"))?;
    let todos_value = value.get("todos").cloned().unwrap_or_else(|| json!([]));
    let todos: Vec<TodoItem> = serde_json::from_value(todos_value)
        .map_err(|e| format!("已保存的 todos 字段无法解析：{e}"))?;
    let plan_id = if todos.is_empty() {
        None
    } else {
        value
            .get("planId")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    Ok(TodoPlanState { plan_id, todos })
}

/// 执行并把**合法且有变化**的清单落进 `session_todos`（右栏「待办」块的数据源）。
///
/// - 只有 `ok:true` 的清单才落库：一次被拒的调用**没有**改变任何清单状态。
/// - no-op（`unchanged:true`）不写库：清单没变，写入只会换掉来源 run、制造无意义的写。
/// - 读旧清单失败 → 整体返回 `ok:false`（不能当成「没有旧清单」：那会悄悄丢掉 planId
///   与依赖延续，等于把读故障伪装成事实）。
/// - 落库失败**不影响**工具回执：但必须留 warn，否则「右栏一直不更新」与「落库坏了」不可区分。
///
/// 生产路径走 [`execute_with_hooks`]（带 hooks 与活跃待办提醒）；本函数保留给
/// 无 `AppState` 的纯持久层用例（不带 hook / 提醒副作用）。
#[cfg(test)]
pub fn execute_and_persist(
    db: &crate::platform::db::Db,
    session_id: &str,
    run_id: &str,
    args: &Value,
) -> Value {
    let previous = match load_plan_or_receipt(db, session_id, run_id) {
        Ok(p) => p,
        Err(receipt) => return receipt,
    };
    let out = execute_with_plan(args, &previous);
    let ok = out.get("ok").and_then(Value::as_bool) == Some(true);
    let unchanged = out.get("unchanged").and_then(Value::as_bool) == Some(true);
    if ok && !unchanged {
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

/// 读旧清单；读失败时记 warn 并给出拒绝回执（`Err` 即最终返回值）。
///
/// 不能把读失败当成「没有旧清单」：那会悄悄丢掉 planId 与依赖延续，
/// 等于把读故障伪装成事实。
fn load_plan_or_receipt(
    db: &crate::platform::db::Db,
    session_id: &str,
    run_id: &str,
) -> Result<TodoPlanState, Value> {
    load_plan(db, session_id).map_err(|e| {
        tracing::warn!(
            session = %session_id,
            run = %run_id,
            "读取已保存的待办清单失败（本次调用不落库）: {e}"
        );
        json!({ "ok": false, "error": format!("读取已保存的待办清单失败：{e}") })
    })
}

// ───────────────────────── 活跃待办提醒（qwen active-todo-context）─────────────────────────

/// 活跃待办提醒里清单正文的总长上限（码点；qwen `MAX_ACTIVE_TODO_CONTEXT_CHARS`）。
pub const MAX_ACTIVE_TODO_CONTEXT_CHARS: usize = 800;

/// 活跃待办提醒的节流：每累计这么多个工具轮才再注入一次（qwen `ACTIVE_TODO_REMINDER_REFRESH_TURNS`）。
pub const ACTIVE_TODO_REMINDER_REFRESH_TURNS: u32 = 3;

/// 同时保留的会话条目上限（7x24 有界性）：到顶时淘汰最久未刷新的会话。
/// 会话删除 / 回退会显式清理；本上限是兜底（绕过 HTTP 路由的删会话仍会被淘汰）。
const MAX_ACTIVE_TODO_SESSIONS: usize = 1024;

/// `TodoCreated` / `TodoCompleted` hook 的两阶段（payload 字面量 `"Validation"` / `"PostWrite"`）。
pub const PHASE_VALIDATION: &str = "Validation";
pub const PHASE_POST_WRITE: &str = "PostWrite";

/// 一个会话的活跃待办提醒状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTodoReminder {
    /// 完整提醒文本（已含 `<system-reminder>` 包裹）。
    pub reminder: String,
    /// 距上次注入累计的工具轮计数（`0..ACTIVE_TODO_REMINDER_REFRESH_TURNS`）。
    pub turns: u32,
    /// 最近写入/刷新这份提醒的 run（所属 run / 最近写入者）。
    pub run_id: String,
    /// 容量淘汰用的单调序号（越小越旧）。
    seq: u64,
}

#[derive(Default)]
struct ActiveTodoStoreInner {
    sessions: HashMap<String, ActiveTodoReminder>,
    next_seq: u64,
}

/// 活跃待办提醒的进程内状态（每 `AppState` 一份，按 `session_id` 分桶）。
/// 不落库：只是「模型下一轮该记得还有未完成待办」的上下文提示，不是历史事实。
#[derive(Default)]
pub struct ActiveTodoStore {
    inner: Mutex<ActiveTodoStoreInner>,
}

impl ActiveTodoStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, ActiveTodoStoreInner> {
        // 锁中毒不 panic（7x24）：本存储每次只做单条 insert/remove，不会留下半截结构。
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 写入 / 刷新一个会话的提醒：有未完成项 → 存提醒并清零计数；无 → 清除整条。
    pub fn refresh(&self, session_id: &str, run_id: &str, todos: &[TodoItem]) {
        let mut inner = self.lock();
        let Some(reminder) = active_todo_reminder_text(todos) else {
            inner.sessions.remove(session_id);
            return;
        };
        // 有界兜底：到上限且是新会话时，淘汰最久未刷新的那一条（seq 最小）。
        if inner.sessions.len() >= MAX_ACTIVE_TODO_SESSIONS
            && !inner.sessions.contains_key(session_id)
        {
            if let Some(oldest) = inner
                .sessions
                .iter()
                .min_by_key(|(_, entry)| entry.seq)
                .map(|(key, _)| key.clone())
            {
                inner.sessions.remove(&oldest);
            }
        }
        let seq = inner.next_seq;
        inner.next_seq = inner.next_seq.saturating_add(1);
        inner.sessions.insert(
            session_id.to_string(),
            ActiveTodoReminder {
                reminder,
                turns: 0,
                run_id: run_id.to_string(),
                seq,
            },
        );
    }

    /// 取一次提醒（qwen `takeActiveTodoReminder`）：`force == false` 时累计计数，满
    /// [`ACTIVE_TODO_REMINDER_REFRESH_TURNS`] 个工具轮才返回；`force == true` 立即返回。
    /// 返回即把计数清零；没有提醒返回 `None` 且不计数。
    pub fn take(&self, session_id: &str, force: bool) -> Option<String> {
        let mut inner = self.lock();
        let entry = inner.sessions.get_mut(session_id)?;
        let elapsed = entry.turns.saturating_add(1);
        if !force && elapsed < ACTIVE_TODO_REMINDER_REFRESH_TURNS {
            entry.turns = elapsed;
            return None;
        }
        entry.turns = 0;
        Some(entry.reminder.clone())
    }

    /// 清掉一个会话的提醒与计数（会话删除 / 历史回退 / 清单清空或全部完成）。
    pub fn clear(&self, session_id: &str) {
        self.lock().sessions.remove(session_id);
    }

    /// 当前状态快照（测试与诊断读取）。
    #[cfg(test)]
    pub fn get(&self, session_id: &str) -> Option<ActiveTodoReminder> {
        self.lock().sessions.get(session_id).cloned()
    }
}

/// 取本状态的活跃待办存储（经 `AppState.active_todos` 的不透明槽惰性创建）。
/// 槽的真实类型只由本函数写入；downcast 失败记 error 并退回临时实例（与 goal 同处置）。
pub fn active_todo_store(state: &SharedState) -> Arc<ActiveTodoStore> {
    let slot = state.active_todos.store_slot();
    let payload = slot
        .get_or_init(|| Arc::new(ActiveTodoStore::default()))
        .clone();
    match payload.downcast::<ActiveTodoStore>() {
        Ok(store) => store,
        Err(_) => {
            tracing::error!("TodoSlot 中的载荷不是 ActiveTodoStore，本次使用临时存储实例");
            Arc::new(ActiveTodoStore::default())
        }
    }
}

/// `todo_write` 落库（或 no-op）后刷新活跃待办提醒。
pub fn refresh_active_todo_reminder(
    state: &SharedState,
    session_id: &str,
    run_id: &str,
    todos: &[TodoItem],
) {
    active_todo_store(state).refresh(session_id, run_id, todos);
}

/// 工具轮边界取一次活跃待办提醒（见 [`ActiveTodoStore::take`]）。
pub fn take_active_todo_reminder(
    state: &SharedState,
    session_id: &str,
    force: bool,
) -> Option<String> {
    active_todo_store(state).take(session_id, force)
}

/// 清掉会话的活跃待办提醒（会话删除 / 历史回退）。
pub fn clear_active_todo_state(state: &SharedState, session_id: &str) {
    active_todo_store(state).clear(session_id);
}

/// 由清单生成活跃待办提醒文本（qwen `refreshActiveTodoReminder`，todoWrite.ts:328-353）。
///
/// 只列未完成项（`status != completed`），每项 `- [status] content`，整体先经
/// [`escape_system_reminder_tags`]，再按码点截断到 [`MAX_ACTIVE_TODO_CONTEXT_CHARS`]
/// （超出追加 `\n[truncated]`）。没有未完成项返回 `None`（调用方据此清除提醒）。
pub fn active_todo_reminder_text(todos: &[TodoItem]) -> Option<String> {
    let unfinished: Vec<&TodoItem> = todos
        .iter()
        .filter(|todo| todo.status != "completed")
        .collect();
    if unfinished.is_empty() {
        return None;
    }
    let serialized = escape_system_reminder_tags(
        &unfinished
            .iter()
            .map(|todo| format!("- [{}] {}", todo.status, todo.content))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let total_chars = serialized.chars().count();
    let todo_context: String = serialized
        .chars()
        .take(MAX_ACTIVE_TODO_CONTEXT_CHARS)
        .collect();
    let truncated = if total_chars > MAX_ACTIVE_TODO_CONTEXT_CHARS {
        "\n[truncated]"
    } else {
        ""
    };
    Some(format!(
        "<system-reminder>\nThe current task still has unfinished todo items:\n{todo_context}{truncated}\nKeep the todo list current and continue the task. Do not treat a successful intermediate tool call as task completion.\n</system-reminder>"
    ))
}

/// `&` `<` `>` `"` `'` 全五个 XML 元字符转义（qwen `utils/xml.ts::escapeXml`）。
fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// qwen `isSystemReminderTagIgnorable` 的同一份码点清单（隐藏字符可用来伪装标签名）。
fn is_system_reminder_tag_ignorable(c: char) -> bool {
    let cp = c as u32;
    cp == 0x00ad
        || cp == 0x061c
        || cp == 0x3164
        || cp == 0xfeff
        || cp == 0xffa0
        || (0x0000..=0x001f).contains(&cp)
        || (0x007f..=0x009f).contains(&cp)
        || (0x115f..=0x1160).contains(&cp)
        || (0x17b4..=0x17b5).contains(&cp)
        || (0x180b..=0x180f).contains(&cp)
        || (0x200b..=0x200f).contains(&cp)
        || (0x202a..=0x202e).contains(&cp)
        || (0x2060..=0x206f).contains(&cp)
        || (0xfe00..=0xfe0f).contains(&cp)
        || (0xfff0..=0xfff8).contains(&cp)
        || (0x1bca0..=0x1bca3).contains(&cp)
        || (0x1d173..=0x1d17a).contains(&cp)
        || (0xe0000..=0xe0fff).contains(&cp)
}

#[derive(Debug, PartialEq, Eq)]
enum SystemReminderTagKind {
    Closing,
    Other,
}

/// 判定一个 `<...>` 候选标签是否（忽略大小写、空白与隐藏格式字符后）是
/// `<system-reminder>` 的开标签或闭标签（qwen `getSystemReminderTagKind` 的线性实现）。
fn system_reminder_tag_kind(tag: &str) -> Option<SystemReminderTagKind> {
    let mut normalized = String::with_capacity(tag.len());
    for c in tag.chars() {
        if !is_system_reminder_tag_ignorable(c) {
            for lc in c.to_lowercase() {
                normalized.push(lc);
            }
        }
    }
    let chars: Vec<char> = normalized.chars().collect();
    let len = chars.len();
    if len < 2 || chars[0] != '<' || chars[len - 1] != '>' {
        return None;
    }
    let is_ws = |i: usize| chars.get(i).is_some_and(|c| c.is_whitespace());
    let mut i = 1usize;
    while i < len && is_ws(i) {
        i += 1;
    }
    let closing = chars.get(i) == Some(&'/');
    if closing {
        i += 1;
    }
    while i < len && is_ws(i) {
        i += 1;
    }
    let tag_name = "system-reminder";
    if i > len {
        return None;
    }
    let rest: String = chars[i..].iter().collect();
    if !rest.starts_with(tag_name) {
        return None;
    }
    i += tag_name.chars().count();
    // 可选属性段：`\s+[^>]*`（候选标签本身不含 `>` 之外的结构，单次线性扫到末尾）。
    if i < len - 1 && is_ws(i) {
        while i < len && is_ws(i) {
            i += 1;
        }
        while i < len && chars[i] != '>' {
            i += 1;
        }
    }
    while i < len && is_ws(i) {
        i += 1;
    }
    if chars.get(i) == Some(&'/') {
        i += 1;
    }
    while i < len && is_ws(i) {
        i += 1;
    }
    if i != len - 1 || chars.get(i) != Some(&'>') {
        return None;
    }
    Some(if closing {
        SystemReminderTagKind::Closing
    } else {
        SystemReminderTagKind::Other
    })
}

/// 转义单个候选标签（qwen `escapeSystemReminderTag`）：闭标签改写成 `<\/system-reminder>`
/// （让信封无法被提前闭合），开标签整段按 XML 转义，其它标签原样保留。
fn escape_system_reminder_tag(tag: &str) -> String {
    match system_reminder_tag_kind(tag) {
        Some(SystemReminderTagKind::Closing) => "<\\/system-reminder>".to_string(),
        Some(SystemReminderTagKind::Other) => escape_xml(tag),
        None => tag.to_string(),
    }
}

/// 中转义正文里所有 `<...>` 候选标签中的 `<system-reminder>` 变体
/// （qwen `utils/xml.ts::escapeSystemReminderTags` 语义：只动能闭合/伪造信封的标签，
/// 保留 markdown 与代码块可读性）。
pub fn escape_system_reminder_tags(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '<' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != '<' && chars[j] != '>' {
                j += 1;
            }
            if j < chars.len() && chars[j] == '>' {
                let tag: String = chars[i..=j].iter().collect();
                out.push_str(&escape_system_reminder_tag(&tag));
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

// ───────────────────────── TodoCreated / TodoCompleted hooks（Validation / PostWrite）─────────────────────────

/// 带 hook 与活跃待办提醒的 `todo_write` 生产入口（qwen `TodoWriteToolInvocation.execute`）。
///
/// 与 [`execute_and_persist`] 的差别只有两处，且都只在有变化（非 no-op）时生效：
/// 1. **Validation 阶段**（落库前）：`changes.created` 跑 `TodoCreated`、`changes.completed`
///    跑 `TodoCompleted`（串行）。任一 `decision:"block"`（或退出码 2 / `onFailure:block`）
///    → **不落库**，返回 `Todo creation blocked: <reason>` / `Todo completion blocked: <reason>`
///    + `<system-reminder>` 的拒绝回执；
/// 2. **PostWrite 阶段**（落库后）：created → completed 串行执行；失败只 `warn` 并把
///    「写入已成功，但 post-write hook 失败」提醒追加进 `output`，**不使写入失败**。
///
/// no-op 不写库、不触发 hooks，但**仍刷新**活跃待办提醒（qwen 口径）；
/// 清单清空或全部完成 → 提醒自动清除（[`ActiveTodoStore::refresh`]）。
pub async fn execute_with_hooks(
    state: &SharedState,
    session_id: &str,
    run_id: &str,
    args: &Value,
    hooks: &crate::integrations::hooks::HookSet,
) -> Value {
    use crate::integrations::hooks::TodoHook;

    let db = &state.db;
    let previous = match load_plan_or_receipt(db, session_id, run_id) {
        Ok(p) => p,
        Err(receipt) => return receipt,
    };
    let out = execute_with_plan(args, &previous);
    if out.get("ok").and_then(Value::as_bool) != Some(true) {
        return out;
    }
    let todos: Vec<TodoItem> =
        serde_json::from_value(out.get("todos").cloned().unwrap_or_else(|| json!([])))
            .unwrap_or_default();
    let unchanged = out.get("unchanged").and_then(Value::as_bool) == Some(true);
    if unchanged {
        // qwen：no-op 不写库、不触发 hooks；仍 refreshActiveTodoReminder(finalTodos)。
        refresh_active_todo_reminder(state, session_id, run_id, &todos);
        return out;
    }

    let created: Vec<TodoItem> = serde_json::from_value(
        out.pointer("/changes/created")
            .cloned()
            .unwrap_or_else(|| json!([])),
    )
    .unwrap_or_default();
    let completed: Vec<TodoItem> = serde_json::from_value(
        out.pointer("/changes/completed")
            .cloned()
            .unwrap_or_else(|| json!([])),
    )
    .unwrap_or_default();
    let all_todos = serde_json::to_value(&todos).unwrap_or_else(|_| json!([]));
    let previous_status = |id: &str| -> String {
        previous
            .todos
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.status.clone())
            .unwrap_or_else(|| "pending".to_string())
    };

    // —— Validation 阶段（落库前）：任一 block 即回拒执、不改库、不改提醒 ——
    for todo in &created {
        let decision = hooks
            .todo_created(
                session_id,
                run_id,
                TodoHook {
                    todo_id: &todo.id,
                    todo_content: &todo.content,
                    todo_status: &todo.status,
                    previous_status: None,
                    all_todos: &all_todos,
                    phase: PHASE_VALIDATION,
                },
            )
            .await;
        log_hook_system_messages(run_id, &decision);
        if decision.blocked {
            let reason = blocked_reason(&decision.reason, "Hook blocked todo creation");
            return blocked_todo_result(
                &format!("Todo creation blocked: {reason}"),
                &format!(
                    "Todo list was not modified because a TodoCreated hook blocked the operation: {reason}"
                ),
            );
        }
    }
    for todo in &completed {
        let prev = previous_status(&todo.id);
        let decision = hooks
            .todo_completed(
                session_id,
                run_id,
                TodoHook {
                    todo_id: &todo.id,
                    todo_content: &todo.content,
                    todo_status: &todo.status,
                    previous_status: Some(&prev),
                    all_todos: &all_todos,
                    phase: PHASE_VALIDATION,
                },
            )
            .await;
        log_hook_system_messages(run_id, &decision);
        if decision.blocked {
            let reason = blocked_reason(&decision.reason, "Hook blocked todo completion");
            return blocked_todo_result(
                &format!("Todo completion blocked: {reason}"),
                &format!(
                    "Todo list was not modified because a TodoCompleted hook blocked the operation: {reason}"
                ),
            );
        }
    }

    // —— 落库（Validation 全部通过之后）——
    let payload = serde_json::to_string(&out).unwrap_or_default();
    let persisted = match db.save_session_todos(session_id, run_id, &payload) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(
                session = %session_id,
                run = %run_id,
                "待办清单落库失败（右栏读数不会更新）: {e:#}"
            );
            false
        }
    };
    if persisted {
        refresh_active_todo_reminder(state, session_id, run_id, &todos);
    }

    // —— PostWrite 阶段（落库后只做副作用；失败不使写入失败；串行按列表顺序）——
    let mut post_write_error: Option<String> = None;
    for todo in &created {
        let decision = hooks
            .todo_created(
                session_id,
                run_id,
                TodoHook {
                    todo_id: &todo.id,
                    todo_content: &todo.content,
                    todo_status: &todo.status,
                    previous_status: None,
                    all_todos: &all_todos,
                    phase: PHASE_POST_WRITE,
                },
            )
            .await;
        log_hook_system_messages(run_id, &decision);
        if !decision.errors.is_empty() {
            post_write_error = Some(decision.errors.join("; "));
            break;
        }
    }
    if post_write_error.is_none() {
        for todo in &completed {
            let prev = previous_status(&todo.id);
            let decision = hooks
                .todo_completed(
                    session_id,
                    run_id,
                    TodoHook {
                        todo_id: &todo.id,
                        todo_content: &todo.content,
                        todo_status: &todo.status,
                        previous_status: Some(&prev),
                        all_todos: &all_todos,
                        phase: PHASE_POST_WRITE,
                    },
                )
                .await;
            log_hook_system_messages(run_id, &decision);
            if !decision.errors.is_empty() {
                post_write_error = Some(decision.errors.join("; "));
                break;
            }
        }
    }
    let mut out = out;
    if let Some(err) = post_write_error {
        tracing::warn!(
            session = %session_id,
            run = %run_id,
            "待办已落库，但 PostWrite hook 失败（写入仍算成功）: {err}"
        );
        let reminder = format!(
            "\n\n<system-reminder>\nTodos were persisted successfully, but post-write hooks failed with error: {err}. Do not tell the user the write failed; only handle any follow-up hook issues if needed.\n</system-reminder>"
        );
        let base = out
            .get("output")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        out["output"] = Value::String(format!("{base}{reminder}"));
    }
    out
}

fn blocked_reason(reason: &str, fallback: &str) -> String {
    if reason.trim().is_empty() {
        fallback.to_string()
    } else {
        reason.to_string()
    }
}

/// Validation hook 阻断时的回执（qwen `createBlockedTodoResult` 的文字形状）。
fn blocked_todo_result(message: &str, system_message: &str) -> Value {
    json!({
        "ok": false,
        "blocked": true,
        "error": format!("{message}\n\n<system-reminder>\n{system_message}\n</system-reminder>"),
    })
}

fn log_hook_system_messages(run_id: &str, outcome: &crate::integrations::hooks::Outcome) {
    for msg in &outcome.system_messages {
        tracing::info!(
            run = %run_id,
            "hook 提示: {}",
            crate::security::tokens::real_to_virtual(msg)
        );
    }
}

#[cfg(test)]
mod tests;
