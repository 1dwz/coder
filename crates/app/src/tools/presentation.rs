//! 工具展示词汇（对齐 deepseek-harness 的 `card` 渲染意图）：把「这次调用想怎么被呈现」
//! 表达为一组**提供方无关**的标签，供前端选择卡片形态。
//!
//! 为什么要收敛在后端：卡片类型由「工具语义 + 参数」决定（`run_command` 永远是终端卡片，
//! `write_file`/`edit_file` 永远是 diff 卡片），这是宿主事实而不是界面偏好。放在后端意味着
//! 新增一个内置工具时只改一处；散在前端则每个客户端各写一遍，必然分叉。
//!
//! **不做**的事：不生成 diff 内容、不做语法高亮、不改版式。这里只给「用哪种卡片」的信号，
//! 具体呈现仍由前端决定（前端按 `card` 分发形态，见 `frontend/src/toolCards.jsx`）。

use serde_json::{json, Value};

/// 一次工具调用的展示卡片类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    /// 通用卡片（默认；标题 + 原始参数）。
    Generic,
    /// 终端卡片（命令 + 输出 + 退出码）。
    Terminal,
    /// 变更卡片（文件创建/修改，前端按参数与结果渲染 diff）。
    Diff,
    /// 搜索卡片（发现型结果：匹配 / 路径清单）。
    Search,
    /// 读取卡片（文件/目录读取，带行号的代码视图）。
    Read,
}

impl Card {
    /// 卡片的字面标签（下发给前端的 `card` 字段）。
    pub fn label(self) -> &'static str {
        match self {
            Card::Generic => "generic",
            Card::Terminal => "terminal",
            Card::Diff => "diff",
            Card::Search => "search",
            Card::Read => "read",
        }
    }
}

/// 由工具名判定卡片类型（**唯一判据**，装配与前端的共同来源）。
///
/// 只按**内置规范名**匹配：外部工具（`mcp__*` / `ex__*`）一律归 `Generic`——
/// 宿主无从判断一个远端工具是干什么的，替它猜一种卡片只会在界面上显示错东西。
pub fn card_of(tool: &str) -> Card {
    match tool {
        "run_command" | "run_background" | "wait_task" | "get_task_output" | "kill_task" => {
            Card::Terminal
        }
        "write_file" | "edit_file" => Card::Diff,
        "search_code" => Card::Search,
        "read_file" | "list_dir" => Card::Read,
        _ => Card::Generic,
    }
}

/// 生成随工具块下发的展示元数据（`data.presentation`）。
///
/// 输入是调用参数与结果快照（均为已完成序列化的 JSON）；**纯函数**，不读文件、不发 IO，
/// 因此同一份会话日志重放时能得到同样的卡片（重放一致性是它必须是纯函数的原因）。
pub fn presentation_of(tool: &str, args: &Value, ok: bool) -> Value {
    let card = card_of(tool);
    let mut v = json!({ "card": card.label(), "tool": tool, "ok": ok });
    // 各卡片最需要的那一两个字段：给出后前端不必再猜参数名。
    match card {
        Card::Terminal => {
            if let Some(cmd) = args.get("command").and_then(Value::as_str) {
                v["command"] = json!(cmd);
            }
        }
        Card::Diff => {
            if let Some(p) = args.get("path").and_then(Value::as_str) {
                v["path"] = json!(p);
            }
        }
        Card::Search | Card::Read => {
            for k in ["path", "pattern", "query"] {
                if let Some(s) = args.get(k).and_then(Value::as_str) {
                    v[k] = json!(s);
                }
            }
        }
        Card::Generic => {}
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 内置分类与预期一致() {
        assert_eq!(card_of("run_command"), Card::Terminal);
        assert_eq!(card_of("kill_task"), Card::Terminal);
        assert_eq!(card_of("write_file"), Card::Diff);
        assert_eq!(card_of("edit_file"), Card::Diff);
        assert_eq!(card_of("search_code"), Card::Search);
        assert_eq!(card_of("read_file"), Card::Read);
        assert_eq!(card_of("list_dir"), Card::Read);
        assert_eq!(card_of("ask_user_question"), Card::Generic);
        // 外部工具一律通用：宿主判不了远端工具语义，不替它猜
        assert_eq!(card_of("mcp__github__search_code"), Card::Generic);
        assert_eq!(card_of("ex__plugin__do_it"), Card::Generic);
    }

    #[test]
    fn 终端卡片带出命令文本() {
        let v = presentation_of("run_command", &json!({"command": "cargo test"}), false);
        assert_eq!(v["card"], json!("terminal"));
        assert_eq!(v["command"], json!("cargo test"));
        assert_eq!(v["ok"], json!(false));
    }

    #[test]
    fn 变更与读取卡片带出路径() {
        let d = presentation_of("write_file", &json!({"path": "src/a.rs"}), true);
        assert_eq!(d["card"], json!("diff"));
        assert_eq!(d["path"], json!("src/a.rs"));
        let r = presentation_of("read_file", &json!({"path": "src/b.rs"}), true);
        assert_eq!(r["card"], json!("read")); //
        assert_eq!(r["path"], json!("src/b.rs"));
    }

    /// 纯函数：同一输入必然同一输出（会话日志重放要能复现同样的卡片）。
    #[test]
    fn 纯函数可重放() {
        let a = presentation_of("search_code", &json!({"pattern": "fn main"}), true);
        let b = presentation_of("search_code", &json!({"pattern": "fn main"}), true);
        assert_eq!(a, b);
    }

    /// 缺参不得 panic：模型可能给空参数对象（展示层绝不能因此炸掉整轮）。
    #[test]
    fn 缺参不panic() {
        for t in [
            "run_command",
            "write_file",
            "read_file",
            "search_code",
            "nope",
        ] {
            let _ = presentation_of(t, &json!({}), true);
        }
    }
}
