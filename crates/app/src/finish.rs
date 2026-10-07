//! 内置工具 `finish_task`：模型显式声明「本轮任务可以结束」。
//!
//! 旧行为：一轮既无工具调用又有正文，循环就把这段正文当最终回答并 `done`。
//! 模型常在开场白、中途总结或「下一步打算」处停下来，任务因此无故结束。
//!
//! 现行为：只有调用本工具才允许正常收尾。未调用时循环把正文留在上下文并
//! 追问一次，要求它继续干活或显式 finish。
//!
//! 本模块只定义 schema 与参数解析；真正的「结束循环」发生在 `agent::run_exec`，
//! 因为那是唯一知道任务生命周期的地方。这里返回的 JSON 只作为 tool 结果回填。

use serde_json::{json, Value};

pub const TOOL_NAME: &str = "finish_task";

/// 单条摘要上限（字符）。过长会挤占终态事件与后续会话的上下文。
const MAX_SUMMARY_CHARS: usize = 4000;

pub fn tool_def() -> common::ToolDef {
    use crate::tools::schema::{params_object, string};
    common::ToolDef {
        name: TOOL_NAME.into(),
        description: "结束当前任务。只有调用本工具后会话才会正常收尾；\
                      只输出正文、不调用本工具时任务会继续。\
                      已交付完整结果、简单问答或确实无法继续时才调用；\
                      还有未完成的查证/编码/测试/关联改动时禁止调用。\
                      summary 写给用户看，正文已写完时可留空（不要把同一段话再说一遍）。"
            .into(),
        parameters: params_object(&[(
            "summary",
            string().desc("给用户看的最终结论或交付说明（可空：已在正文里写完时不必重复）"),
            false,
        )]),
    }
}

pub fn tool_def_def() -> common::ToolDef {
    tool_def()
}

/// 解析并校验参数。成功时返回截断后的摘要（可空）。
pub fn execute(args: &Value) -> Value {
    match parse_summary(args) {
        Ok(summary) => json!({"ok": true, "finished": true, "summary": summary}),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// 抽出摘要：缺省 / null / 非字符串都视为空串；超长截断。
pub fn parse_summary(args: &Value) -> Result<String, String> {
    let raw = match args.get("summary") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err("summary 必须是字符串".into()),
    };
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_SUMMARY_CHARS {
        return Ok(trimmed.to_string());
    }
    let cut: String = trimmed.chars().take(MAX_SUMMARY_CHARS).collect();
    Ok(cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 缺省摘要视为空() {
        assert_eq!(parse_summary(&json!({})).unwrap(), "");
        assert_eq!(parse_summary(&json!({"summary": null})).unwrap(), "");
        assert_eq!(parse_summary(&json!({"summary": "  hi  "})).unwrap(), "hi");
    }

    #[test]
    fn 非字符串摘要报错() {
        assert!(parse_summary(&json!({"summary": 1})).is_err());
        assert_eq!(execute(&json!({"summary": 1}))["ok"], false);
    }

    #[test]
    fn 超长摘要截断() {
        let huge = "中".repeat(MAX_SUMMARY_CHARS + 10);
        let out = parse_summary(&json!({"summary": huge})).unwrap();
        assert_eq!(out.chars().count(), MAX_SUMMARY_CHARS);
        assert!(!out.contains('\u{FFFD}'));
    }

    /// 工具专属规则（原「### 结束任务」）已下沉到本工具 description。
    #[test]
    fn 工具定义含结束语义() {
        let d = tool_def();
        assert_eq!(d.name, "finish_task");
        for needle in [
            "结束当前任务",
            "才会正常收尾",
            "任务会继续",
            "禁止调用",
            "写给用户看",
            "可留空",
        ] {
            assert!(
                d.description.contains(needle),
                "finish_task 描述缺少: {needle}"
            );
        }
    }
}
