//! 工具结果的字节上限，与「模型幻觉出的工具名」的容错归一。
//!
//! 从 `agent/mod.rs` 抽出：两件事都围绕**工具名/工具结果**这一层，
//! 与 agent 的轮次编排无关。
//!
//! 关键不变量：
//! - `cap_tool_result_text` 的截断点必须回退到 UTF-8 字符边界（绝不切出替换字符），
//!   且调用方必须在取出 `images` **之后**调用（否则 base64 会被切断）。
//! - `normalize_fs_tool_name` 只能把**确实像**内置工具的名字映射过去，
//!   不得把任意名字强行套到某个内置工具上。
/// 单条工具结果进入消息流的**字节上限**。
///
/// 为何在 agent 层也要封一道：内置工具各自在内部截断（`read_file` 256KB、
/// `run_command` 50KB），但**外部工具（MCP / 插件）的结果不经这些上限**——它们由远端服务
/// 自由控制大小，可一次返回数十 MB。工具结果会做三件事：落库（`messages`）、写入事件日志、
/// 并进入后续**每一轮** LLM 请求。因此一个不设限的外部结果会把 DB 与上下文同时顶穿，
/// 且后续每轮都重复支付这份开销（与 7x24 长期运行标准及上下文预算直接冲突）。
///
/// 取 512KB：高于所有内置工具的上限（不会误伤既有行为），又能兜住外部工具的失控输出。
pub(crate) const MAX_TOOL_RESULT_BYTES: usize = 512 * 1024;

/// 超限时保留的头部字节数（尾部抛弃）。
///
/// 保留**头部**而非头尾兼取：工具结果多为结构化 JSON（`{"ok":...,"output":...}`），
/// 正文主体在 `output` 字段靠前处；头部已包含 `ok`/`error` 等判定所需的关键字段。
pub(crate) const TOOL_RESULT_HEAD_KEEP: usize = 384 * 1024;

/// 对单条工具结果文本施加统一上限，超限时截断并附说明。
///
/// 截断点回退到 UTF-8 字符边界，绝不切出替换字符。
/// 调用方必须在取出 `images` **之后**调用（图片数据不走本上限，否则 base64 会被切断）。
pub(super) fn cap_tool_result_text(mut text: String, tool: &str) -> String {
    if text.len() <= MAX_TOOL_RESULT_BYTES {
        return text;
    }
    // 字符边界回退由 `text::truncate_bytes` 唯一实现（旧实现纯 ASCII 测试下 `is_char_boundary` 恒真，
    // 回退循环从未进入；现由 `text.rs` 的单测统一钉住边界）。
    let end = crate::text::truncate_bytes(&text, TOOL_RESULT_HEAD_KEEP).len();
    let omitted = text.len() - end;
    text.truncate(end);
    text.push_str(&format!(
        "\n\n⚠ [工具 {tool} 的结果过大（超 {}KB 上限），已截断：\
         仅保留前 {}KB，省略后续 {} 字节。]\n\
         如需完整内容，请让该工具把结果写入文件后分段读取（read_file），\
         或缩小请求范围后重试。",
        MAX_TOOL_RESULT_BYTES / 1024,
        TOOL_RESULT_HEAD_KEEP / 1024,
        omitted
    ));
    text
}

/// 内置工具名容错匹配：把 LLM 实际调用的工具名映射为内置工具规范名。
/// 容错规则：忽略大小写；剥离 `-tool`/`_tool` 后缀；`-` 归一为 `_`。
/// 返回 None 表示走内置工具集（fs/shell）分发。
///
/// `pub(crate)` 而非 `pub(super)`：`subagent::recover` 也要用它判断
/// 「这个工具调用是不是 `spawn_subagent`」（否则那里得照抄一份容错匹配规则）。
pub(crate) fn resolve_builtin_tool(name: &str) -> Option<&'static str> {
    let n = name.trim().to_lowercase();
    let stem = n
        .strip_suffix("-tool")
        .or_else(|| n.strip_suffix("_tool"))
        .unwrap_or(&n)
        .replace('-', "_");
    match stem.as_str() {
        "use_skill" => Some("use_skill"),
        "use_command" => Some(crate::commands::TOOL_NAME),
        "spawn_subagent" => Some(crate::subagent::TOOL_NAME),
        "subagents_status" => Some(crate::subagent::STATUS_TOOL),
        "subagents_wait" => Some(crate::subagent::WAIT_TOOL),
        "subagents_cancel" => Some(crate::subagent::CANCEL_TOOL),
        "mcp_reconnect" => Some("mcp_reconnect"),
        "todo_write" => Some(crate::todo::TOOL_NAME),
        "todo" => Some(crate::todo::TOOL_NAME),
        "finish_task" => Some(crate::finish::TOOL_NAME),
        "finish_goal" => Some(crate::goal::TOOL_NAME),
        "get_goal_status" => Some(crate::goal::STATUS_TOOL_NAME),
        "submit_goal_draft" => Some(crate::goal::draft::TOOL_NAME),

        _ => None,
    }
}

/// 内置 fs/shell 工具名归一化：把模型幻觉出的变体（`read-file`、`Read_File`、
/// `readFile`、`read_file_tool`）映射回规范名 `read_file`；已是规范名则原样返回。
///
/// 与 [`resolve_builtin_tool`] 的分工：后者只识别「特殊内置工具」
/// （use_skill / spawn_subagent / mcp_reconnect / todo_write / finish_task），本函数覆盖工具集（fs/shell）名称。
/// 未识别的名字原样透传，由 `BuiltinTools::execute` 报「未知工具」（保持原有可见性）。
pub(super) fn normalize_fs_tool_name(name: &str) -> String {
    const KNOWN: &[&str] = &[
        "read_file",
        "write_file",
        "edit_file",
        "list_dir",
        "run_command",
        "run_background",
        "wait_task",
        "get_task_output",
        "kill_task",
        "ask_user_question",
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
