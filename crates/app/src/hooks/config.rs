//! hook 配置的**发现与解析**：一份 JSON 形状，六个落点。
//!
//! # 为什么是「一份形状」
//!
//! claude 与 codex 的 hook 配置形状几乎逐字相同（codex 的 hooks 引擎直接照 claude 写的）：
//!
//! ```json
//! { "hooks": { "PreToolUse": [ { "matcher": "Bash",
//!                               "hooks": [ { "type": "command", "command": "...", "timeout": 30 } ] } ] },
//!   "disableAllHooks": false }
//! ```
//!
//! 于是本仓只实现这一个解析器，然后用它读**所有**落点——用户已有的 `.claude/settings.json`
//! 与 `.codex/hooks.json` 原样生效，不必改一个字。
//!
//! # 落点（全部生效，不互相覆盖）
//!
//! ```text
//! <用户主目录>/.claude/settings.json        claude 用户层
//! <用户主目录>/.codex/hooks.json            codex 用户层
//! <数据目录>/hooks.json                     coder 用户层
//!   ↑ 以上是「这台机器」
//! <工作区>/.claude/settings.json            claude 项目层
//! <工作区>/.claude/settings.local.json      claude 项目本地层（不进版本库）
//! <工作区>/.codex/hooks.json                codex 项目层
//! <工作区>/.coder/hooks.json                coder 项目层
//! ```
//!
//! **合并语义与 claude 一致：各层钩子都跑，同一条命令在多份文件里重复出现只跑一次**
//! （[`crate::hooks::HookSet`] 装配时去重）。不做「更具体那层覆盖」——那会让项目里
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

/// 一个 hook handler。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handler {
    /// 命令行（经本仓 shell 执行，与 `run_command` 同一套：见 `hooks::exec`）。
    pub command: String,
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
    pub layer: &'static str,
    /// 事件名 → matcher 组。键是本仓认识的 5 个事件之一（大小写按 claude 原样）。
    pub groups: BTreeMap<String, Vec<Group>>,
    /// `disableAllHooks` 的**原始值**：`Some(true)` = 关掉全部 hook，`Some(false)` = 明确打开，
    /// `None` = 这份文件没提这件事。
    ///
    /// 三态必须保留：只有 `None` 与 `Some(false)` 可区分，「写了 false 推翻用户层的 true」
    /// 才可能实现（与本文件的 [`crate::hooks::HookSet`] 装配顺序配合）。
    pub disable_all: Option<bool>,
    /// 读取 / 解析失败的原因（整份文件被跳过的原因写这里，供 `GET /api/hooks` 与日志）。
    pub errors: Vec<String>,
    /// 配了但本仓不支持的项（handler 类型、事件名），一句一条。
    pub unsupported: Vec<String>,
}

impl Source {
    pub fn handler_count(&self) -> usize {
        self.groups
            .values()
            .flatten()
            .map(|g| g.handlers.len())
            .sum()
    }
}

/// 本仓支持的 5 个事件（顺序 = claude 的生命周期顺序，日志与接口都按它排）。
///
/// 其它 claude 事件（`SessionStart` / `PreCompact` / `Notification` …）**不在这里**：
/// 它们没有对应的宿主时机，配了也不会跑，解析时记进 [`Source::unsupported`]。
pub const SUPPORTED_EVENTS: &[&str] = &[
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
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
/// codex 的四个真实落点（官方文档）：`~/.codex/hooks.json`、项目内 `.codex/hooks.json`、
/// `$CODEX_HOME/hooks.json`，以及 Windows 的 `%ProgramData%\OpenAI\Codex\hooks.json`。
/// **不读** `.codex/config.toml` 里的内联 `[hooks]` 表与插件自带的 `hooks/hooks.json`
/// （TOML 解析与插件信任链是另一件事，硬做一半比不做更糟）。
pub fn candidates(cwd: &str) -> Vec<(PathBuf, &'static str)> {
    let mut out: Vec<(PathBuf, &'static str)> = Vec::new();
    if let Some(home) = user_home() {
        out.push((home.join(".claude").join("settings.json"), "user:claude"));
        out.push((home.join(".codex").join("hooks.json"), "user:codex"));
    }
    // `CODEX_HOME` 一旦设置，codex 的用户级文件就在它下面（官方文档写明了这一条）。
    if let Some(dir) = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        out.push((PathBuf::from(dir).join("hooks.json"), "user:codex-home"));
    }
    // Windows 上的系统级 hooks.json（管理员下发）：只在 Windows 下存在，不存在就是 None。
    if let Some(pd) = std::env::var_os("ProgramData").filter(|v| !v.is_empty()) {
        out.push((
            PathBuf::from(pd)
                .join("OpenAI")
                .join("Codex")
                .join("hooks.json"),
            "system:codex",
        ));
    }
    out.push((crate::paths::data_dir().join("hooks.json"), "user:coder"));
    let root = Path::new(cwd);
    out.push((root.join(".claude").join("settings.json"), "project:claude"));
    out.push((
        root.join(".claude").join("settings.local.json"),
        "project:claude-local",
    ));
    out.push((root.join(".codex").join("hooks.json"), "project:codex"));
    out.push((
        root.join(crate::paths::PROJECT_CONFIG_DIR)
            .join("hooks.json"),
        "project:coder",
    ));
    out
}

/// 用户主目录（与 `paths` 同口径：`USERPROFILE` 优先，其次 `HOME`）。
fn user_home() -> Option<PathBuf> {
    let v = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    (!v.trim().is_empty()).then(|| PathBuf::from(v))
}

/// 读并解析一个落点。文件不存在 → `None`（不是错误：绝大多数工作区没有 hook 配置）。
pub fn load_file(path: &Path, layer: &'static str) -> Option<Source> {
    if !path.is_file() {
        return None;
    }
    let mut src = Source {
        path: path.to_path_buf(),
        layer,
        groups: BTreeMap::new(),
        disable_all: None,
        errors: Vec::new(),
        unsupported: Vec::new(),
    };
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
    let text = crate::encoding::decode_file_bytes(&bytes).text;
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
        for (i, g) in groups.iter().enumerate() {
            let matcher = g
                .get("matcher")
                .and_then(|v| v.as_str())
                .map(|m| crate::text::truncate_chars(m.trim(), MAX_MATCHER_CHARS))
                .filter(|m| !m.is_empty());
            let Some(list) = g.get("hooks").and_then(|v| v.as_array()) else {
                src.errors
                    .push(format!("{event}[{i}] 缺少 `hooks` 数组，已跳过"));
                continue;
            };
            let mut handlers: Vec<Handler> = Vec::new();
            for (j, h) in list.iter().enumerate() {
                match parse_handler(event, h) {
                    Ok(handler) => {
                        // codex 专有的三个字段本仓不实现，但它们**会改变行为**（尤其
                        // `commandWindows` 是「在 Windows 上换一条命令跑」），
                        // 所以不能静静吃掉：进 `unsupported`，`/api/hooks` 与启动日志都会点名。
                        for field in ["commandWindows", "additionalContextLimit", "statusMessage"] {
                            if h.get(field).is_some() {
                                src.unsupported.push(format!(
                                    "{event}[{i}].hooks[{j}] 的 `{field}` 本仓不实现（已忽略，其余字段照常生效）"
                                ));
                            }
                        }
                        if parsed.iter().map(|p| p.handlers.len()).sum::<usize>() + handlers.len()
                            >= MAX_HANDLERS_PER_EVENT
                        {
                            src.errors.push(format!(
                                "事件 {event} 的 handler 超过上限 {MAX_HANDLERS_PER_EVENT}，其余已丢弃"
                            ));
                            break;
                        }
                        handlers.push(handler);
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
    Some(src)
}

/// 解析失败的两种形态：**不支持**（说清是哪类）与**写坏了**（说清哪条）。
#[derive(Debug)]
enum Unsupported {
    Kind(String),
    Bad(String),
}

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
}
