//! 工具结果的裁剪口径，与「模型幻觉出的工具名」的容错归一。
//!
//! 从 `agent/mod.rs` 抽出：两件事都围绕**工具名/工具结果**这一层，
//! 与 agent 的轮次编排无关。
//!
//! 关键不变量：
//! - 超预算的结果**不丢**：头 2000 行 / 50KB 进上下文，完整原文落盘、路径交给模型
//!   （见 `tools::limit::fit_result` 与 `tools::spill`）。
//! - **`finish_task` 的结果不进这个上限**（见 [`is_finish_tool`]）：
//!   结论卡是交付物本身，而切一半的 JSON 不是「少看几行」而是**整张卡消失**。
//! - 自截断的读取类工具（[`truncates_itself`]）**在入口放行**：它们的输出已按语义
//!   截断且自带续读参数，再按「行数 + 字节」切一刀只会留下半截行/半截 JSON。
//!   （内置工具的结果已在 `tools::mod::results_to_json` 统一裁过一遍，这里放行
//!   是为了让 `cap_tool_result_text` 只负责**外部工具**与内部分支的结果。）
//! - `normalize_fs_tool_name` 只能把**确实像**的内置工具名映射过去，
//!   不得把任意名字强行套到某个内置工具上。

/// 走**入口放行**（不在 agent 层再切一刀）的内置工具。
///
/// 判据的**唯一实现**在 [`crate::tools::limit::self_truncating`]（`tools::mod` 也要用，
/// 而 `tools` 不能反向依赖 `agent`）；这里只多做一步名字容错——模型会把 `read_file`
/// 写成 `Read-File` / `read-file` / `read_file_tool`。
pub(crate) fn truncates_itself(name: &str) -> bool {
    let n = normalize_fs_tool_name(name);
    crate::tools::limit::self_truncating(&n)
}
/// 对一条工具结果施加**统一上限**：超预算部分不丢掉，落盘后把路径交给模型。
///
/// 这是全仓唯一的一处，返回的 `Option<String>` 是新增的落盘路径，
/// 由调用方写回 `ExecuteResponse::stored`。
///
/// # 三档（顺序本身就是优先级）
///
/// 1. **结论卡不截断**（[`is_finish_tool`]）：切一半的 JSON 会让卡片**静默消失**，
///    用户以为模型没交付结论。它的体积由模型的 `max_tokens` 与上下文压缩兜底。
/// 2. **自截断的读取类工具放行**（[`truncates_itself`]）：见那里的理由。
/// 3. 其余（MCP / 插件 / 命令 / 待办 / 目标 …）一律走
///    [`crate::tools::limit::fit_result`]：头 2000 行 / 50KB + 落盘路径。
///
/// 旧实现在这里按 **512 KiB** 切掉尾部并附一句「让该工具把结果写入文件」——
/// 512 KiB ≈ 12 万 token（对任何现代窗口都已越线），且被切掉的那半截**再也拿不回来**。
pub(crate) fn cap_tool_result_text(text: String, tool: &str) -> (String, Option<String>) {
    if is_finish_tool(tool) || truncates_itself(tool) {
        return (text, None);
    }
    // 体积口径 `Wire::Read`：这里的 text 就是模型读到的工具消息正文。
    // 不能按 JSON 转义计——转义是 HTTP 传输形态，模型读到的是解码后的串。
    let f = crate::tools::limit::fit_result(
        &text,
        tool,
        Some("start_line"),
        crate::tools::limit::Wire::Read,
    );
    (f.text, f.stored)
}

/// 本批结果**已经带着**落盘路径的两种情形。
///
/// 它们是 `cap_tool_result_text` 的两个「不在这里裁」的分支，而**不裁不等于没有路径**：
///
/// - [`truncates_itself`] 的四个工具由 `tools::mod::results_to_json` 先裁过一遍，那里已经把
///   `stored` 写进结果 JSON 顶层。旧实现在这里无条件返回 `None`，调用方随即**不写回字段**，
///   于是「唯一会带 `stored` 的分支」恰好在下一步被它抹掉——摘要文案与工具 `description`
///   都在说「路径在 `stored` 里」，而模型拿到的 JSON 里没有这个键。
/// - 结论卡不裁，但工具本身可能给了路径（`run_command` 的完整 stdout），照旧要透传。
///
/// 判据：**JSON 顶层的 `stored` 指向的必须是本仓自己落的盘**。
///
/// # 为什么不能无条件认（2026-11-24 从生产库实测到的缺陷）
///
/// 旧判据是「顶层有 `stored` 就照抄」。而**外部 MCP server 可以自己返回一个 `stored`
/// 字段**——它不受本仓的回收管理，也不保证那份文件真的是完整副本。生产库里就有实例：
/// `mcp__web__web_fetch` 返回了 `stored`，于是 `cap_tool_result_text` 被整个跳过，
/// 一条 **840 KB 的 `output` 原样进了上下文**（另有一条 500 KB）。统一预算是 50 KiB，
/// 这个洞让任何外部 server 都能一句话顶穿上下文。
///
/// 只认本仓两个落盘目录里的文件名：
///   · `out-*.txt` —— `run_command` 的超长 stdout（`tools::exec`）
///   · `tool-*.txt` —— 统一裁剪落的完整副本（`tools::spill`）
///
/// 这两类的回收判据在 `tempfiles` 里有对应实现，口径同源。外部路径一律不认，
/// 让它们照常走 `fit_result` 裁剪——裁的时候本仓会自己落一份并给出自己的 `stored`。
pub(crate) fn inherited_stored(result: &serde_json::Value) -> Option<String> {
    let path = result.get("stored").and_then(|v| v.as_str())?;
    let name = std::path::Path::new(path).file_name()?.to_str()?;
    let ours = crate::platform::tempfiles::is_spill_file(name)
        || crate::platform::tempfiles::is_tool_output_file(name);
    ours.then(|| path.to_string())
}
/// 是否收尾工具（结论卡）：它的结果**不得截断**。
///
/// 单独成函数而不是在调用点写字符串：工具名是契约（`finish::TOOL_NAME`），
/// 写死字符串会在改名时静默失配——而失配的表现是「结论卡偶尔消失」，没人会想到是这里。
pub(crate) fn is_finish_tool(tool: &str) -> bool {
    let n = tool.trim();
    n == crate::engine::finish::TOOL_NAME
}

/// 把模型写出的工具名归一成小写下划线形态：`createGoal` / `Create-Goal` → `create_goal`。
fn snake_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_lower_or_digit = false;
    for ch in name.trim().chars() {
        if matches!(ch, '-' | ' ' | '.') {
            out.push('_');
            prev_lower_or_digit = false;
            continue;
        }
        if ch.is_uppercase() {
            if prev_lower_or_digit {
                out.push('_');
            }
            for l in ch.to_lowercase() {
                out.push(l);
            }
            prev_lower_or_digit = false;
            continue;
        }
        out.push(ch.to_ascii_lowercase());
        prev_lower_or_digit = ch.is_alphanumeric();
    }
    out.split('_')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// 内置工具名容错匹配：把 LLM 实际调用的工具名映射为内置工具规范名。
/// 容错规则：忽略大小写；驼峰/连字符归一为下划线；剥离 `-tool`/`_tool` 后缀。
/// 返回 None 表示走内置工具集（fs/shell）分发。
pub(crate) fn resolve_builtin_tool(name: &str) -> Option<&'static str> {
    let n = snake_name(name);
    let stem = n.strip_suffix("_tool").unwrap_or(&n).to_string();
    match stem.as_str() {
        "use_skill" => Some("use_skill"),
        "use_command" => Some(crate::prompt::commands::TOOL_NAME),
        "mcp_reconnect" => Some("mcp_reconnect"),
        "todo_write" => Some(crate::engine::todo::TOOL_NAME),
        "todo" => Some(crate::engine::todo::TOOL_NAME),
        "finish_task" => Some(crate::engine::finish::TOOL_NAME),
        // 目标工具：三个都进容错表。漏一行 → 落到「未知工具」（同上一条的成因）。
        // 目标工具还会被模型写成 `Propose-Goal` / `proposeGoal`，归一化后必须命中。
        "propose_goal" => Some(crate::engine::goal::tools::PROPOSE_GOAL),
        "update_goal" => Some(crate::engine::goal::tools::UPDATE_GOAL),
        "get_goal" => Some(crate::engine::goal::tools::GET_GOAL),
        // 队友工具：条件性追加（队友会话里不下发），但模型仍可能写变形名，
        // 这里必须认得出——不认就等于「下发了却报未知工具」。
        "request_teammate" => Some(crate::engine::subagent::REQUEST_TOOL),
        "assign_task" => Some(crate::engine::subagent::ASSIGN_TOOL),
        "wait_teammate" => Some(crate::engine::subagent::WAIT_TOOL),
        "list_teammates" => Some(crate::engine::subagent::LIST_TOOL),
        "dismiss_teammate" => Some(crate::engine::subagent::DISMISS_TOOL),
        "get_teammate_transcript" => Some(crate::engine::subagent::TRANSCRIPT_TOOL),
        "get_transcript" => Some(crate::engine::subagent::TRANSCRIPT_TOOL),
        "teammate_transcript" => Some(crate::engine::subagent::TRANSCRIPT_TOOL),
        // 代码定位：条件性追加（只主会话下发），但模型仍可能写变形名
        "locate_code" => Some(crate::engine::locate::TOOL_NAME),

        _ => None,
    }
}

/// 内置 fs/shell 工具名归一化：把模型幻觉出的变体（`read-file`、`Read_File`、
/// `readFile`、`read_file_tool`）映射回规范名 `read_file`；已是规范名则原样返回。
///
/// 与 [`resolve_builtin_tool`] 的分工：后者只识别「特殊内置工具」
/// （use_skill / mcp_reconnect / todo_write / finish_task 等），本函数覆盖工具集（fs/shell）名称。
/// 未识别的名字原样透传，由 `BuiltinTools::execute` 报「未知工具」（保持原有可见性）。
///
/// # 这份名单必须与 `BuiltinTools::builtin_defs()` 的名字集一致
///
/// 2026-11-24 实测：`search_code` 在 `tools/mod.rs` 的 `execute` 里有分发，却**不在**
/// 本名单里——模型把 `search_code` 写成 `search-code` / `searchCode` 时不会被归一化，
/// 直接落到「未知工具」。而 `search_code` 恰恰是**被其它工具描述点名推荐**的那个
/// （`read_file` 的描述写着「不知道内容在哪先用 search_code」），模型写成变体的概率不低。
/// 护栏 `fs工具名单必须覆盖全部内置工具`（从 `builtin_defs()` 反推，不手写第二份清单）。
pub(crate) fn normalize_fs_tool_name(name: &str) -> String {
    const KNOWN: &[&str] = &[
        "read_file",
        "write_file",
        "edit_file",
        "list_dir",
        "search_code",
        // AHK 静态诊断：工具名里含下划线，模型会写成 `ahk-diagnostics` / `ahkDiagnostics`
        "ahk_diagnostics",
        "run_command",
        "background_run",
        "background_wait",
        "background_output",
        "background_kill",
        "ask_user_question",
        // Tavily 网络能力（8 个，与 `tools::tavily::TOOL_NAMES` 同集）
        "tavily_search",
        "tavily_extract",
        "tavily_crawl",
        "tavily_map",
        "tavily_research",
        "tavily_usage",
        "tavily_feedback",
        "tavily_keys_status",
    ];
    let raw = name.trim();
    let n = raw.to_lowercase();
    // `read-file` / `read.file` / `read file` → `read_file`
    let snake = n.replace(['-', '.', ' '], "_");
    // 剥离 `_tool` 后缀：`read_file_tool` → `read_file`
    let stem = snake.strip_suffix("_tool").unwrap_or(&snake);
    if KNOWN.contains(&stem) {
        return stem.to_string();
    }
    // 驼峰兜底：仅当原名字含大写字母（如 `readFile`、`listDir`）时才按「去下划线全等」匹配，
    // 避免把无关的小写名字误映射到内置工具。
    if raw.chars().any(char::is_uppercase) {
        let collapsed = snake.replace('_', "");
        if let Some(found) = KNOWN.iter().find(|k| k.replace('_', "") == collapsed) {
            return (*found).to_string();
        }
    }
    raw.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **条件性追加的每一个内置工具都必须能被 `resolve_builtin_tool` 认出来**。
    ///
    /// 为什么需要这条：条件性追加的工具一旦漏登记，模型照常调用却落到
    /// `BuiltinTools::execute` 报「未知工具」。三道门禁全绿也拦不住这件事：
    /// 装配测试只看 defs 里有名字、单元测试直接调目标函数绕过了这张表、
    /// clippy 更不会说话。只有真任务会报——而它报得跟「工具不存在」一模一样。
    ///
    /// 判据取「`tools::assembly` 实际会追加的那些定义」作为**唯一事实源**，
    /// 而不是手写一份名字清单（手写清单自己会漂）。
    #[test]
    fn 条件性追加的内置工具都能被容错表认出来() {
        let mut defs = Vec::new();
        // 两个清单都非空，以便把所有条件项都逼出来
        crate::tools::assembly::append_conditional_defs(
            &mut defs,
            &["any-skill".to_string()],
            &["any-command".to_string()],
        );
        // 这里补一个**外部**工具（`mcp__x__y`）模拟真实会话——不能用 `read_file`
        // 之类的 fs 工具：它们按设计不在这张容错表里（由 `normalize_fs_tool_name` 负责），
        // 混进来会让本用例断言到别的东西上。
        defs.push(crate::contracts::ToolDef {
            name: "mcp__probe__noop".into(),
            description: String::new(),
            parameters: serde_json::json!({}),
        });
        // 只检查**内置**工具：外部工具走 MCP / 插件的命名空间路由，本就不该进这张表。
        for d in defs.iter().filter(|d| !d.name.contains("__")) {
            let resolved = resolve_builtin_tool(&d.name);
            assert_eq!(
                resolved,
                Some(d.name.as_str()),
                "工具 `{}` 被下发了，但 `resolve_builtin_tool` 认不出来 —— \
                 它的专用分发分支永远进不去，真任务会报「未知工具」。\
                 请在 resolve_builtin_tool 的 match 里补一行",
                d.name
            );
        }
    }

    #[test]
    fn 容错规则仍然生效() {
        assert_eq!(
            resolve_builtin_tool("finish-task"),
            Some(crate::engine::finish::TOOL_NAME)
        );
        assert_eq!(
            resolve_builtin_tool("Todo-Write"),
            Some(crate::engine::todo::TOOL_NAME)
        );
        // fs/shell 工具不在这张表里（由 `normalize_fs_tool_name` 负责）
        assert_eq!(resolve_builtin_tool("read_file"), None);
        // 驼峰变体（模型常写）：归一化后必须命中，否则落到「未知工具」
        assert_eq!(resolve_builtin_tool("proposeGoal"), Some("propose_goal"));
        assert_eq!(resolve_builtin_tool("updateGoal"), Some("update_goal"));
        assert_eq!(resolve_builtin_tool("getGoal"), Some("get_goal"));
        assert_eq!(
            resolve_builtin_tool("finishTask"),
            Some(crate::engine::finish::TOOL_NAME)
        );
        assert_eq!(resolve_builtin_tool("useSkill"), Some("use_skill"));
        assert_eq!(resolve_builtin_tool("Propose-Goal"), Some("propose_goal"));
    }

    /// `normalize_fs_tool_name` 的 `KNOWN` 名单必须覆盖**全部**内置工具。
    ///
    /// 为什么需要（2026-11-24 实测缺陷）：`search_code` 在 `tools/mod.rs` 的 `execute`
    /// 里有分发，却不在 `KNOWN` 里——模型把名字写成 `search-code` / `searchCode` 时
    /// 不被归一化，直接落到「未知工具」。而它是**被别的工具描述点名推荐**的那个
    /// （`read_file` 描述写着「不知道内容在哪先用 search_code」），模型写变体的概率不低。
    ///
    /// 判据的取向与 `条件性追加的内置工具都能被容错表认出来` 一致：**取实际定义做事实源**，
    /// 不手写第二份清单（手写清单自己会漂，而漂移的后果是「模型照常调用却报未知工具」）。
    ///
    /// 反向对照：从 `KNOWN` 里删掉 `"search_code"` → 本用例红并点名 `search_code`
    /// （2026-11-24 实测。第一版判据写成「规范名原样返回」恒真——不在名单里也是原样
    /// 返回，实测到假绿后改成测**变体名能否归一化回去**）。
    #[test]
    fn fs工具名单必须覆盖全部内置工具() {
        let names = crate::tools::BuiltinTools::builtin_tool_names();
        assert!(
            names.len() >= 9,
            "内置工具只有 {} 个，装配可能变了",
            names.len()
        );

        // 判据只能走**变体**：对已是规范名的输入，无论它在不在名单里都原样返回
        // （未命中时走 `raw.to_string()`），所以「规范名 == 规范化结果」恒真。
        // 换一个模型真会写的变体形态（连字符 / 驼峰），它**只能**靠名单命中被映射回去。
        let missing: Vec<String> = names
            .iter()
            .filter(|n| {
                let hyphen = n.replace('_', "-");
                let camel = {
                    let mut parts = n.split('_');
                    let mut s = parts.next().unwrap_or("").to_string();
                    for p in parts {
                        let mut cs = p.chars();
                        if let Some(f) = cs.next() {
                            s.push(f.to_ascii_uppercase());
                            s.push_str(cs.as_str());
                        }
                    }
                    s
                };
                normalize_fs_tool_name(&hyphen) != **n || normalize_fs_tool_name(&camel) != **n
            })
            .cloned()
            .collect();

        assert!(
            missing.is_empty(),
            "这些内置工具不在 `normalize_fs_tool_name` 的 KNOWN 名单里——模型把名字写成\
             连字符或驼峰形态时不会被归一化，直接落到「未知工具」（同一个工具调用被当成不存在）：\
             {missing:?}"
        );
    }

    /// **外部 MCP server 自报的 `stored` 不得被认**——否则它能绕过上下文预算。
    ///
    /// 为什么（2026-11-24 从生产库实测）：`mcp__web__web_fetch` 返回了 `stored` 字段，
    /// 旧判据「顶层有 `stored` 就照抄」于是让 `cap_tool_result_text` 整个跳过，
    /// 一条 **840 KB 的 `output` 原样进了上下文**（另有一条 500 KB）。统一预算是 50 KiB。
    ///
    /// 判据：只认本仓两个落盘目录的文件名（`out-*.txt` / `tool-*.txt`），
    /// 其余路径一律不认，让它们照常被 `fit_result` 裁。
    ///
    /// 反向对照：把 `inherited_stored` 改回无条件返回 `stored` → 本用例红。
    #[test]
    fn 外部自报的stored不被认() {
        // 本仓自己的两类：认
        for p in [
            r"C:\Users\x\AppData\Local\Temp\coder-shell-tool\out-1234-0001.txt",
            r"C:\Users\x\AppData\Local\Temp\coder-tool-output\tool-99-0000-mcp__web__web_fetch.txt",
        ] {
            let v = serde_json::json!({ "ok": true, "stored": p });
            assert_eq!(
                inherited_stored(&v).as_deref(),
                Some(p),
                "本仓自己落的盘必须认：{p}"
            );
        }
        // 外部 server 编的：不认
        for p in [
            r"C:\Users\x\Downloads\whatever.txt",
            "/tmp/external-cache.json",
            "https://example.com/result.txt",
            // 伪装成 tool- 但不在本仓目录里——判据只看文件名，这类是**已知边界**：
            // 本仓无法区分「同名文件」与「真的自己落的」。名字判据的收益远大于这个风险
            // （外部 server 不会刻意取 `tool-<ms>-<seq>-<tool>.txt` 这种形状）。
        ] {
            let v = serde_json::json!({ "ok": true, "stored": p });
            assert_eq!(
                inherited_stored(&v),
                None,
                "外部路径不得被认成「已有完整副本」：{p}"
            );
        }
        // 没有 stored：None
        assert_eq!(inherited_stored(&serde_json::json!({ "ok": true })), None);
        // stored 不是字符串：None（不 panic）
        assert_eq!(inherited_stored(&serde_json::json!({ "stored": 42 })), None);
    }
}
