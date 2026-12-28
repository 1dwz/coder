//! hook 配置的**发现与解析**：一份 JSON 形状（沿用 claude hooks 语法），两个落点
//! （[`candidates`] 的固定顺序）。
//!
//! # 为什么是这个形状
//!
//! 只读本仓自己的两处配置（见下），但 JSON 形状、stdin/stdout 契约与工具名别名都沿用
//! claude hooks 的语法（[`crate::integrations::hooks::matcher`] 做双向翻译）——
//! 写 hook 的人不必为本仓另学一套。
//!
//! ```json
//! { "hooks": { "PreToolUse": [ { "matcher": "Bash",
//!                               "hooks": [ { "type": "command", "command": "...", "timeout": 30 } ] } ] },
//!   "disableAllHooks": false }
//! ```
//!
//! # 落点（只有本仓自己的两处；**不读** `.claude` / `.codex` 的配置，也不读插件里的 hook）
//!
//! ```text
//! <数据目录>/hooks.json              coder 用户层
//! <工作区>/.coder/hooks.json         coder 项目层
//! ```
//!
//! **两层钩子都跑，同一条命令在两份文件里重复出现只跑一次**
//! （[`crate::integrations::hooks::HookSet`] 装配时去重）。不做「更具体那层覆盖」——那会让项目里
//! 「加一条自己的 hook」意外关掉用户层的守卫，而两边都不报错。
//!
//! # 坏配置的处置
//!
//! 单个文件读不出（JSON 坏、编码坏、无读权限）→ 该文件**整体跳过**并记进
//! [`Source::errors`]，其它文件照常生效。绝不因为一个坏文件让整个 hook 层静默消失
//! （静默消失正是「守卫突然不生效」的形态）。
//!
//! 不认识的 handler 类型（`http` / `mcp_tool` / `prompt` / `agent`）也记进
//! [`Source::unsupported`] 并跳过——说清楚「配了但没跑」，而不是假装它有跑。
//!
//! # 文件形状
//!
//! 配置文件顶层有 `hooks` 包裹：`{ "hooks": { "PreToolUse": [...] } }`，由 [`load_file`] 读，
//! 事件表交给 [`parse_event_table`]。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// claude 的 `timeout` 上限（秒）：与文档一致（默认 600，UserPromptSubmit 默认 30）。
pub const MAX_TIMEOUT_SECS: u64 = 600;
/// 单个事件下的 handler 总数上限（防一条 JSON 把每轮工具调用都拖成几分钟）。
pub const MAX_HANDLERS_PER_EVENT: usize = 32;
/// `matcher` 字符上限。
pub const MAX_MATCHER_CHARS: usize = 512;
/// 单条 `command` 字符上限。
pub const MAX_COMMAND_CHARS: usize = 4096;
/// 单条 handler 的 `args` 个数上限（与 command 同量级的防滥用门槛）。
pub const MAX_ARGS: usize = 64;

/// 一个 hook handler。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handler {
    /// 命令行（经本仓 shell 执行，与 `run_command` 同一套：见 `hooks::exec`）。
    pub command: String,
    /// `args`：直接执行的参数数组（orca 等外部工具生成的配置形态：
    /// `{"command": "cmd.exe", "args": ["/d", "/c", "…"]}`）。
    ///
    /// **非空时不走 shell**：`command` 是程序路径、`args` 逐个作为独立 argv 传入，
    /// 不经过任何 shell 解析（没有转义/注入面，Windows 反斜杠路径也不会被 bash 吃掉）。
    /// 丢弃它等于只跑裸程序路径：本机实测 orca 配置因此每次工具调用都退出码 127，
    /// 而失败缺省不阻塞 = 守卫静默失效 + 日志刷满 WARN（2026-12 真实事故）。
    pub args: Vec<String>,
    /// 超时（毫秒）。`0` 不会被接受：claude 的 `timeout` 是秒，本仓统一换算成毫秒。
    pub timeout_ms: u64,
    /// `async: true` —— 只允许 `command` 型；不阻塞、不读输出（与 claude 语义一致）。
    pub detached: bool,
    /// `onFailure: "block"` —— 命令起不来 / 超时 / 退出码非 0、2 时**按拒绝处理**。
    ///
    /// 缺省（`false`）与 claude 一致：失败算「非阻塞错误」，动作照常进行。
    /// 守卫型 hook 必须显式打开它，否则脚本写错路径就成了一条永远放行的门。
    pub on_failure_block: bool,
}

impl Handler {
    /// 人读的命令全形（日志 / 拒绝文案用）：直接执行形态把 args 拼在后面，
    /// 否则失败文案只点裸程序路径，看不出「args 有没有被带上」。
    pub fn display_command(&self) -> String {
        if self.args.is_empty() {
            self.command.clone()
        } else {
            format!("{} {}", self.command, self.args.join(" "))
        }
    }
}

/// 一个 matcher 组：`matcher` 命中时跑其中的全部 handler。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub matcher: Option<String>,
    pub handlers: Vec<Handler>,
}

/// 一份配置文件的解析结果。
#[derive(Debug, Clone)]
pub struct Source {
    pub path: PathBuf,
    /// 层名（`user:coder` / `project:coder`）。
    pub layer: String,
    /// 事件名 → matcher 组。键是本仓认识的 7 个事件之一（大小写按 claude 原样）。
    pub groups: BTreeMap<String, Vec<Group>>,
    /// `disableAllHooks` 的**原始值**：`Some(true)` = 关掉全部 hook，`Some(false)` = 明确打开，
    /// `None` = 这份文件没提这件事。
    ///
    /// 三态必须保留：只有 `None` 与 `Some(false)` 可区分，「写了 false 推翻用户层的 true」
    /// 才可能实现（与本文件的 [`crate::integrations::hooks::HookSet`] 装配顺序配合）。
    pub disable_all: Option<bool>,
    /// 读取 / 解析失败的原因（整份文件被跳过的原因写这里，供 `GET /api/hooks` 与日志）。
    pub errors: Vec<String>,
    /// 配了但本仓不支持的项（handler 类型、事件名），一句一条。
    pub unsupported: Vec<String>,
}

impl Source {
    /// 一份空来源：`path` / `layer` 先定下来，解析过程往里填 [`Source::groups`] 与
    /// 诊断（`errors` / `unsupported`）。
    fn new(path: PathBuf, layer: &str) -> Self {
        Self {
            path,
            layer: layer.to_string(),
            groups: BTreeMap::new(),
            disable_all: None,
            errors: Vec::new(),
            unsupported: Vec::new(),
        }
    }

    pub fn handler_count(&self) -> usize {
        self.groups
            .values()
            .flatten()
            .map(|g| g.handlers.len())
            .sum()
    }
}

/// 本仓支持的 7 个事件（顺序 = 生命周期顺序，日志与接口都按它排）。
///
/// 前 5 个沿用 claude 的名字；`TodoCreated` / `TodoCompleted` 是 qwen-code 特有的
/// 待办生命周期事件（Validation 可阻断、PostWrite 只做副作用，见
/// [`crate::integrations::hooks::HookSet::todo_created`] / [`crate::integrations::hooks::HookSet::todo_completed`]）。
/// 其它 claude 事件（`SessionStart` / `PreCompact` / `Notification` …）**不在这里**：
/// 它们没有对应的宿主时机，配了也不会跑，解析时记进 [`Source::unsupported`]。
pub const SUPPORTED_EVENTS: &[&str] = &[
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "TodoCreated",
    "TodoCompleted",
];

/// 默认超时（毫秒）：与 claude 一致——`UserPromptSubmit` 30 秒，其余 600 秒。
pub fn default_timeout_ms(event: &str) -> u64 {
    if event == "UserPromptSubmit" {
        30_000
    } else {
        MAX_TIMEOUT_SECS * 1000
    }
}

/// 候选项：`(路径, 层名)`。顺序固定（用户层在前，项目层在后），日志与接口按它排。
///
/// 只有本仓自己的两处：`<数据目录>/hooks.json` 与 `<工作区>/.coder/hooks.json`。
/// **不读** `.claude/` / `.codex/` 的配置（claude / codex / 外部工具的那几份）也不读插件里的 hook。
pub fn candidates(cwd: &str) -> Vec<(PathBuf, &'static str)> {
    let root = Path::new(cwd);
    vec![
        (
            crate::platform::paths::data_dir().join("hooks.json"),
            "user:coder",
        ),
        (
            root.join(crate::platform::paths::PROJECT_CONFIG_DIR)
                .join("hooks.json"),
            "project:coder",
        ),
    ]
}

/// 读并解析一个落点。文件不存在 → `None`（不是错误：绝大多数工作区没有 hook 配置）。
pub fn load_file(path: &Path, layer: &str) -> Option<Source> {
    if !path.is_file() {
        return None;
    }
    let mut src = Source::new(path.to_path_buf(), layer);
    // 编码统一经 `encoding::decode_file_bytes`（UTF-8 BOM / UTF-16 都正确解码）：
    // 用户可能是用 PowerShell 5.1 的 `Out-File` 存成 UTF-16 的，那是**合法**的 JSON。
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            src.errors.push(format!("读取失败: {e}"));
            return Some(src);
        }
    };
    // `decode_file_bytes` 不返回 Result（它总成文本），所以这里不是错误处理，只是取字段。
    let text = crate::platform::encoding::decode_file_bytes(&bytes).text;
    let json: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            // 整份坏掉是最常见的配置事故（尾逗号、注释）。说清「这份没生效」，
            // 而不是让它静默消失。
            src.errors
                .push(format!("JSON 解析失败（该文件已跳过）: {e}"));
            return Some(src);
        }
    };
    src.disable_all = json.get("disableAllHooks").and_then(|v| v.as_bool());
    let Some(hooks) = json.get("hooks") else {
        // 有 `disableAllHooks` 但没有 `hooks` 的文件是合法的（用户只想关掉别的层的钩子？不，
        // claude 的 disableAllHooks 是全局开关，见 `HookSet`）。这里不算错误。
        return Some(src);
    };
    let Some(events) = hooks.as_object() else {
        src.errors.push("`hooks` 必须是对象".into());
        return Some(src);
    };
    parse_event_table(&mut src, events);
    Some(src)
}

/// 事件表 → [`Source::groups`]。
fn parse_event_table(src: &mut Source, events: &serde_json::Map<String, serde_json::Value>) {
    for (event, value) in events {
        if !SUPPORTED_EVENTS.contains(&event.as_str()) {
            src.unsupported
                .push(format!("事件 {event} 本仓没有对应时机，已跳过"));
            continue;
        }
        let Some(groups) = value.as_array() else {
            src.errors
                .push(format!("事件 {event} 的值必须是数组（该事件已跳过）"));
            continue;
        };
        let mut parsed: Vec<Group> = Vec::new();
        // 上限是**事件级**的：跨 matcher 组累计保留的 handler 数。
        // 旧实现每次内层迭代都重算已解析组的总数（O(n²)），且超限后每个后续组又各写一条
        // 同样的 error。现在用计数器：到上限就停，整事件只记一条。
        let mut kept: usize = 0;
        let mut capped = false;
        for (i, g) in groups.iter().enumerate() {
            let matcher = g
                .get("matcher")
                .and_then(|v| v.as_str())
                .map(|m| crate::platform::text::truncate_chars(m.trim(), MAX_MATCHER_CHARS))
                .filter(|m| !m.is_empty());
            let Some(list) = g.get("hooks").and_then(|v| v.as_array()) else {
                src.errors
                    .push(format!("{event}[{i}] 缺少 `hooks` 数组，已跳过"));
                continue;
            };
            let mut handlers: Vec<Handler> = Vec::new();
            for (j, h) in list.iter().enumerate() {
                if kept >= MAX_HANDLERS_PER_EVENT {
                    if !capped {
                        capped = true;
                        src.errors.push(format!(
                            "事件 {event} 的 handler 超过上限 {MAX_HANDLERS_PER_EVENT}，其余已丢弃"
                        ));
                    }
                    break;
                }
                match parse_handler(event, h) {
                    Ok(handler) => {
                        // 认识但**未实现**的字段：它们都会改变行为（`commandWindows` 是「Windows 上
                        // 换一条命令」、「 `if` 是「只在命令匹配时才跑」），静静吃掉比报错危险，
                        // 所以进 `unsupported`，`/api/hooks` 与启动日志都会点名。
                        // 两个来源：codex 的专有字段、claude 插件里新加的字段。
                        for field in UNSAFE_TO_IGNORE_FIELDS {
                            if h.get(field).is_some() {
                                src.unsupported.push(format!(
                                    "{event}[{i}].hooks[{j}] 的 `{field}` 本仓不实现（已忽略，其余字段照常生效）"
                                ));
                            }
                        }
                        handlers.push(handler);
                        kept += 1;
                    }
                    Err(Unsupported::Kind(kind)) => src.unsupported.push(format!(
                        "{event}[{i}].hooks[{j}] 类型 {kind} 尚不支持，已跳过"
                    )),
                    Err(Unsupported::Bad(msg)) => src
                        .errors
                        .push(format!("{event}[{i}].hooks[{j}] {msg}，已跳过")),
                }
            }
            if !handlers.is_empty() {
                parsed.push(Group { matcher, handlers });
            }
        }
        if !parsed.is_empty() {
            src.groups.insert(event.clone(), parsed);
        }
    }
}

/// 解析失败的两种形态：**不支持**（说清是哪类）与**写坏了**（说清哪条）。
#[derive(Debug)]
enum Unsupported {
    Kind(String),
    Bad(String),
}

/// 认识但**不实现**、且**不能静默吃掉**的 handler 字段（它们都会改变行为）。
///
/// 两个来源：codex 的专有字段（`commandWindows` / `additionalContextLimit` / `statusMessage`）
/// 与 claude 插件配置里新加的字段（`holdsTools` / `if` / `asyncRewake` / `rewakeMessage` /
/// `rewakeSummary`）。`if` 尤其重要：忽略它会让 hook 在**不该跑的时候也跑**（官方 security-guidance
/// 插件用它把 LLM 审查限定在 `git commit` / `git push` 那条命令上）。
pub const UNSAFE_TO_IGNORE_FIELDS: &[&str] = &[
    "commandWindows",
    "additionalContextLimit",
    "statusMessage",
    "holdsTools",
    "if",
    "asyncRewake",
    "rewakeMessage",
    "rewakeSummary",
];

fn parse_handler(event: &str, h: &serde_json::Value) -> Result<Handler, Unsupported> {
    let kind = h
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("command")
        .to_string();
    if kind != "command" {
        return Err(Unsupported::Kind(kind));
    }
    let Some(command) = h.get("command").and_then(|v| v.as_str()) else {
        return Err(Unsupported::Bad("command 型 handler 缺少 `command`".into()));
    };
    let command = command.trim();
    if command.is_empty() {
        return Err(Unsupported::Bad("`command` 为空".into()));
    }
    // 超长命令一律拒绝而不是截断：截断后的命令会被 shell 执行成**另一条命令**，
    // 那是比「不跑」危险得多的失败形态。
    if command.chars().count() > MAX_COMMAND_CHARS {
        return Err(Unsupported::Bad(format!(
            "`command` 超过 {MAX_COMMAND_CHARS} 字符，已跳过（不截断：截断会执行成另一条命令）"
        )));
    }
    // `args`：可选的字符串数组（直接执行形态）。形状坏了整条拒绝并点名——
    // 静默丢掉它等于只跑裸程序路径，守卫看起来装上了却永远失败（本机 orca 事故）。
    let mut args: Vec<String> = Vec::new();
    if let Some(raw) = h.get("args") {
        let Some(list) = raw.as_array() else {
            return Err(Unsupported::Bad("`args` 必须是字符串数组".into()));
        };
        if list.len() > MAX_ARGS {
            return Err(Unsupported::Bad(format!(
                "`args` 超过 {MAX_ARGS} 个，已跳过"
            )));
        }
        for (k, a) in list.iter().enumerate() {
            let Some(s) = a.as_str() else {
                return Err(Unsupported::Bad(format!("`args[{k}]` 必须是字符串")));
            };
            if s.chars().count() > MAX_COMMAND_CHARS {
                return Err(Unsupported::Bad(format!(
                    "`args[{k}]` 超过 {MAX_COMMAND_CHARS} 字符，已跳过"
                )));
            }
            args.push(s.to_string());
        }
    }
    // `timeout` 是**秒**（claude 口径）。缺省按事件取默认。
    let secs = h
        .get("timeout")
        .and_then(|v| v.as_u64())
        .map(|s| s.clamp(1, MAX_TIMEOUT_SECS));
    let timeout_ms = secs
        .map(|s| s * 1000)
        .unwrap_or_else(|| default_timeout_ms(event));
    let detached = h.get("async").and_then(|v| v.as_bool()).unwrap_or(false);
    let on_failure_block = h
        .get("onFailure")
        .and_then(|v| v.as_str())
        .map(|v| v.eq_ignore_ascii_case("block"))
        .unwrap_or(false);
    Ok(Handler {
        command: command.to_string(),
        args,
        timeout_ms,
        detached,
        on_failure_block,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析claude与codex同一形状() {
        let json = r#"{
          "disableAllHooks": false,
          "hooks": {
            "PreToolUse": [{ "matcher": "Bash",
              "hooks": [{ "type": "command", "command": "echo hi", "timeout": 5 }] }],
            "Stop": [{ "hooks": [{ "type": "command", "command": "run-tests" }] }],
            "SessionStart": [{ "hooks": [{ "type": "command", "command": "noop" }] }]
          }
        }"#;
        let dir = std::env::temp_dir().join(format!("coder-hooks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("settings.json");
        std::fs::write(&p, json).unwrap();
        let src = load_file(&p, "test").expect("文件存在必返回 Some");
        let _ = std::fs::remove_dir_all(&dir);

        let pre = &src.groups["PreToolUse"];
        assert_eq!(pre[0].matcher.as_deref(), Some("Bash"));
        assert_eq!(pre[0].handlers[0].command, "echo hi");
        assert_eq!(pre[0].handlers[0].timeout_ms, 5_000);
        assert!(!pre[0].handlers[0].detached);
        // 无 matcher = 命中全部；无 timeout = 事件默认值
        assert_eq!(src.groups["Stop"][0].matcher, None);
        assert_eq!(
            src.groups["Stop"][0].handlers[0].timeout_ms,
            MAX_TIMEOUT_SECS * 1000
        );
        // 不支持的事件必须被点名（而不是静默消失）
        assert!(
            src.unsupported.iter().any(|s| s.contains("SessionStart")),
            "不支持的 hook 事件要点名: {:?}",
            src.unsupported
        );
    }

    /// codex 专有字段（`commandWindows` 等）本仓不实现，但**必须在 `/api/hooks` 里点名**：
    /// `commandWindows` 的语义是「在 Windows 上换一条命令跑」，静静吃掉等于执行了另一条命令。
    ///
    /// 反向对照：把 `load_file` 里那段 `for field in [...]` 删掉 → 本用例红。
    #[test]
    fn codex专有字段被点名而不是静默忽略() {
        let dir = std::env::temp_dir().join(format!("coder-hooks-codex-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("hooks.json");
        std::fs::write(
            &p,
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[
                {"type":"command","command":"echo hi",
                 "commandWindows":"Write-Output hi","statusMessage":"检查中"}]}]}}"#,
        )
        .unwrap();
        let src = load_file(&p, "test").expect("文件存在必返回 Some");
        let _ = std::fs::remove_dir_all(&dir);
        // handler 本身照常装配（只忽略那两个字段，不是整条丢掉）
        assert_eq!(src.groups["PreToolUse"][0].handlers.len(), 1);
        assert!(
            src.unsupported.iter().any(|s| s.contains("commandWindows")),
            "commandWindows 必须被点名: {:?}",
            src.unsupported
        );
        assert!(src.unsupported.iter().any(|s| s.contains("statusMessage")));
    }

    #[test]
    fn 坏配置整份跳过但要点名原因() {
        let dir = std::env::temp_dir().join(format!("coder-hooks-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("hooks.json");
        std::fs::write(&p, "{ \"hooks\": { \"PreToolUse\": [ } ").unwrap();
        let src = load_file(&p, "test").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(src.handler_count(), 0);
        assert_eq!(src.errors.len(), 1);
        assert!(
            src.errors[0].contains("JSON"),
            "要说清是什么坏了: {:?}",
            src.errors
        );
    }

    #[test]
    fn 超长命令不截断而是拒绝() {
        // 截断会把命令变成另一条命令并照样执行 —— 比不跑危险得多。
        let long = "x".repeat(MAX_COMMAND_CHARS + 1);
        let h = serde_json::json!({ "type": "command", "command": long });
        match parse_handler("PreToolUse", &h) {
            Err(Unsupported::Bad(msg)) => assert!(msg.contains("已跳过"), "{msg}"),
            other => panic!("超长命令必须被拒绝: {other:?}"),
        }
    }

    #[test]
    fn 非command类型进unsupported而不是errors() {
        let h = serde_json::json!({ "type": "http", "url": "http://x" });
        match parse_handler("PreToolUse", &h) {
            Err(Unsupported::Kind(k)) => assert_eq!(k, "http"),
            _ => panic!("http 型应归「不支持」"),
        }
    }

    /// `args` 数组必须被解析并保留（orca 等外部工具生成的配置形态）。
    ///
    /// 守的失败模式（2026-12 本机真实事故）：解析器只读 `command`、静默丢掉 `args`，
    /// 执行时只跑裸程序路径 `C:\windows\System32\cmd.exe`——bash 把反斜杠吃掉后
    /// 退出码 127，失败缺省不阻塞 = 守卫静默失效，日志每次工具调用刷一条 WARN。
    ///
    /// 反向对照：把 `parse_handler` 里的 args 解析段删掉 → `h.args` 为空，本用例红。
    #[test]
    fn args数组被解析并保留() {
        let h = serde_json::json!({
            "type": "command",
            "command": "C:\\windows\\System32\\cmd.exe",
            "args": ["/d", "/v:off", "/c", "echo hi"],
            "timeout": 10
        });
        let parsed = parse_handler("PreToolUse", &h).expect("合法配置必须解析成功");
        assert_eq!(parsed.command, "C:\\windows\\System32\\cmd.exe");
        assert_eq!(parsed.args, vec!["/d", "/v:off", "/c", "echo hi"]);
        assert_eq!(parsed.timeout_ms, 10_000);
        // 缺 args 的旧形状不受影响（仍走 shell）。
        let plain = serde_json::json!({ "type": "command", "command": "echo hi" });
        assert!(parse_handler("PreToolUse", &plain).unwrap().args.is_empty());
    }

    /// `args` 形状坏了整条拒绝并点名，不静默丢字段。
    ///
    /// 反向对照：把对应校验改成「忽略坏 args」→ 本用例红。
    #[test]
    fn args形状坏了整条拒绝并点名() {
        for bad in [
            serde_json::json!({"command":"x","args":"not-an-array"}),
            serde_json::json!({"command":"x","args":[1,2]}),
            serde_json::json!({"command":"x","args":["ok",{"a":1}]}),
        ] {
            match parse_handler("PreToolUse", &bad) {
                Err(Unsupported::Bad(msg)) => assert!(msg.contains("args"), "{msg}"),
                other => panic!("坏 args 必须被拒绝: {other:?}"),
            }
        }
        let too_many = serde_json::json!({
            "command":"x",
            "args": (0..=MAX_ARGS).map(|i| format!("a{i}")).collect::<Vec<_>>()
        });
        assert!(matches!(
            parse_handler("PreToolUse", &too_many),
            Err(Unsupported::Bad(_))
        ));
    }

    /// 事件的 handler 上限是**事件级**的（跨 matcher 组累计），超出的整块丢弃并**只**记一条 error。
    ///
    /// 守的失败模式：旧实现每次迭代重算已解析组的总数（O(n²)），且超限后每个后续组各写一条
    /// 同样的 error——配置一坏就刷出一串重复诊断。反向对照：删掉 `kept >= MAX_HANDLERS_PER_EVENT`
    /// 那道闸 → handler 数超过上限、errors 为空，前两条断言红。
    #[test]
    fn 事件级handler上限只保留前N条且只报一条错() {
        let list = |prefix: &str, n: usize| -> Vec<serde_json::Value> {
            (0..n)
                .map(|k| serde_json::json!({"type":"command","command":format!("{prefix}-{k}")}))
                .collect()
        };
        let value = serde_json::json!({
            "PreToolUse": [
                {"matcher":"A","hooks": list("a", 20)},
                {"matcher":"B","hooks": list("b", 20)},
            ]
        });
        let mut src = Source::new(PathBuf::from("test.json"), "test");
        parse_event_table(&mut src, value.as_object().unwrap());

        assert_eq!(
            src.handler_count(),
            MAX_HANDLERS_PER_EVENT,
            "跨组累计只保留上限条数: {}",
            src.handler_count()
        );
        let cap_errors: Vec<&String> = src
            .errors
            .iter()
            .filter(|e| e.contains("超过上限"))
            .collect();
        assert_eq!(
            cap_errors.len(),
            1,
            "超限只记一条 error，不要每个后续组各写一条: {:?}",
            src.errors
        );
    }
}
