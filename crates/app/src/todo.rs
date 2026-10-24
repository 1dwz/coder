//! 待办清单工具（`todo_write`）：模型维护「本任务还剩哪几步」的**覆盖式**清单。
//!
//! 只写库不写盘：清单是模型自己的进度记账，不改变工作区任何状态，
//! 因此与其他协议工具一样不受子代理类型白名单约束（见 `tool_catalog::protocol_names`）。

use serde_json::{json, Value};

pub const TOOL_NAME: &str = "todo_write";

/// 清单最大条数（与 `MAX_PLAN_ITEMS` 同一上限：超过它不是待办而是长篇正文）。
pub const MAX_TODOS: usize = 50;
/// 单条内容的最大字节数：待办是一句话，不是段落。
pub const MAX_CONTENT_BYTES: usize = 200;

/// 合法状态（顺序即生命周期：pending → in_progress → completed / cancelled）。
pub const STATUSES: &[&str] = &["pending", "in_progress", "completed", "cancelled"];

pub fn tool_def() -> common::ToolDef {
    use crate::tools::schema::{array, object, params_object, string};
    common::ToolDef {
        name: TOOL_NAME.into(),
        description:
            "维护本任务的待办清单（覆盖式）。\
             多步任务必须用它记账：**三步及以上的任务开工前先建清单再动手**，每完成一项立刻更新，\
             不要在脑子里记进度，也不要只对用户口头描述计划。\
             todos 是一份完整清单：每次调用都用它整份替换上一份，不要只发改动项（否则已完成的项会被当成删掉）。\
             status 取 pending / in_progress / completed / cancelled，\
             同一时刻只保留一个 in_progress。\
             一步就能办完的事不要建；调用 finish_task 之前先清掉清单里未完成的项（做完的标 completed，\
             确实不做的标 cancelled 并在正文里说明原因）。"
                .into(),
        parameters: params_object(&[(
            "todos",
            array(object(&[
                ("id", string(), false),
                ("content", string(), true),
                ("status", string(), true),
            ])),
            true,
        )]),
    }
}

pub fn tool_def_def() -> common::ToolDef {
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
        if content.is_empty() || content.len() > MAX_CONTENT_BYTES || !STATUSES.contains(&status) {
            return json!({"ok":false,"error":format!("第 {} 项无效：需要非空 content（≤{MAX_CONTENT_BYTES} 字节）与合法的 status", i+1)});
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

#[cfg(test)]
mod tests {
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
}
