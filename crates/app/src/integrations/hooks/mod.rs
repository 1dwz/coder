//! 生命周期 hook：**在固定时机跑用户配置的命令型 hook，并按它的回答改变宿主行为**。
//!
//! # 这个子系统回答什么
//!
//! 「在模型动手之前 / 之后 / 收尾时，跑用户指定的脚本，并按它的回答改变宿主行为」——
//! 装配、落点与 JSON 形状见 [`crate::integrations::hooks::config`]，工具名与参数形状的翻译见
//! [`crate::integrations::hooks::matcher`]，子进程执行见 [`crate::integrations::hooks::exec`]。
//!
//! 本文件只做三件事：**装配**（[`HookSet::load`]）、**判据汇总**（把多条 handler 的回答
//! 折成一个结论）、**七个事件的入口**（[`HookSet::user_prompt_submit`] /
//! [`HookSet::pre_tool_use`] / [`HookSet::post_tool_use`]（`PostToolUse` 与
//! `PostToolUseFailure` 共用）/ [`HookSet::stop`] / [`HookSet::todo_created`] /
//! [`HookSet::todo_completed`]）。
//!
//! `TodoCreated` / `TodoCompleted` 是 qwen-code 特有的待办生命周期事件：两者都分
//! Validation（可 `decision: "block"` 阻断落库）与 PostWrite（落库后只做副作用）两阶段，
//! payload 字段见 [`TodoHook`]。
//!
//! # 兼容性口径（这是本子系统的全部价值所在）
//!
//! | 维度 | 对齐对象 |
//! |---|---|
//! | 配置文件与落点 | 只有本仓自己的两处：`<数据目录>/hooks.json` 与 `.coder/hooks.json`（**不读** `.claude` / `.codex` 的配置，也不读插件里的 hook） |
//! | 配置形状 | 沿用 claude hooks 语法：`hooks.<事件>[] = { matcher, hooks: [{ type, command, args?, timeout, async, onFailure }] }（`args` 非空时直接执行、不经 shell） |
//! | stdin | claude 的公共字段（`session_id` / `cwd` / `hook_event_name` / `tool_name` / `tool_input` / `tool_use_id` / `tool_response` / `prompt` / `stop_hook_active` / `last_assistant_message`），另加一个 `coder` 子对象带本仓真实名（由 [`HookSet::base_payload`] / [`HookSet::tool_payload`] 构造） |
//! | stdout | `decision: "block"` + `reason`、`hookSpecificOutput.permissionDecision` + `permissionDecisionReason` + `additionalContext` + `updatedInput`、`systemMessage`、`continue: false` |
//! | 退出码 | `0` 成功、`2` 阻塞、其它 = 非阻塞错误 |
//! | 工具名 | `Bash`/`Write`/`Edit`/`Read`/`Grep`/`TodoWrite`/`AskUserQuestion`/`Skill` 与本仓名字互认，参数形状双向翻译（[`crate::integrations::hooks::matcher`]） |
//!
//! # 判据（多条 hook 折成一条结论）
//!
//! - **拒绝优先**：任一条给出拒绝（`permissionDecision: "deny"` / `decision: "block"` /
//!   退出码 2 / `onFailure: "block"` 且失败），整体就是拒绝，理由是**第一条**拒绝的理由。
//! - **`ask` / `defer` 一律按拒绝处理**：本仓没有「权限询问通道」，静默放行会让守卫型 hook
//!   以为自己拦住了。文案里点名是哪个决定被降级，用户能看懂。
//! - **失败不阻塞**（缺省，与 claude 一致）：起不来 / 超时 / 其它退出码 → 记一条
//!   [`Outcome::errors`] 与 `warn` 日志，动作照常进行。要拦就写 `onFailure: "block"`。
//! - **`additionalContext` 全部保留**（按执行顺序拼接，总长有上限），
//!   `updatedInput` 取**最后一条**给出的那份（与「后跑的覆盖先跑的」一致）。
//! - **`async: true` 的 handler 只起进程、不读答案**：与 claude 语义一致（异步 hook 不能
//!   左右已经发生的事），它的输出被丢弃——这一点在 [`HookSet::describe`] 里如实标注。
//!
//! # 有界性（7x24 标准）
//!
//! 每条 handler 有超时（[`config::MAX_TIMEOUT_SECS`] 封顶），输出按
//! [`exec::MAX_OUTPUT_BYTES`] 截断，每个事件的 handler 数有上限
//! （[`config::MAX_HANDLERS_PER_EVENT`]），`Stop` 的连续续跑次数有上限
//! （[`MAX_STOP_CONTINUATIONS`]，与 claude 的 8 次一致）。配置**每个 run 读一次**
//! （[`HookSet::load`]），不常驻、不注册表、不随时间增长。
//!
//! # 已知缺口（写在这里而不是留给人踩）
//!
//! - **不支持的事件**：`SessionStart` / `SessionEnd` / `PreCompact` / `PostCompact` /
//!   `Notification` / `SubagentStart` / `SubagentStop` / `PermissionRequest` 等没有对应时机，
//!   配了会被 [`config::Source::unsupported`] 点名跳过。
//! - **不支持的类型**：`http` / `mcp_tool` / `prompt` / `agent` 一律跳过并点名。
//! - **`shell` 字段被忽略**：hook 命令固定走 POSIX shell（有 `bash` 时）或本仓探测到的
//!   shell，见 [`crate::integrations::hooks::exec`] 的模块文档。
//! - **`transcript_path` 是空串**：本仓的对话在 SQLite 里，没有 claude 的 JSONL 转写文件。
//!   依赖它读历史的 hook 拿不到内容（`Stop` 用 `last_assistant_message` 可以绕过这一条）。
//! - **`async` hook 的输出被丢弃**（见上）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;

pub mod config;
pub mod exec;
pub mod matcher;

pub use config::{Handler, Source};

/// `Stop` hook 允许连续续跑的次数上限（与 claude 的 8 次封顶一致）。
///
/// 没有它，一条「条件永不满足」的 Stop hook 会让一次任务永远不结束——而本仓**不设轮次上限**，
/// 那意味着无限循环，且用户看到的是「任务一直在跑」而不是「卡住了」。
pub const MAX_STOP_CONTINUATIONS: u32 = 8;

/// `additionalContext` 拼接后的总上限（**字节**；会进模型上下文）。
///
/// 按 UTF-8 字节计（`truncate_bytes_with_note`，不会切出半个字符）。
pub const MAX_CONTEXT_BYTES: usize = 10_000;

/// 一个事件的 hook 总耗时预算（毫秒）。
///
/// 单条 handler 有自己的 `timeout`，但 32 条各跑 600 秒同样能把一次工具调用拖成几小时。
/// 预算用尽时**其余 handler 不执行并留痕**——静默跳过会让「守卫有时生效有时不生效」
/// 变成不可解释的现象。
pub const EVENT_BUDGET_MS: u64 = 60_000;

/// 一条已装配好的 handler（连同它的来源，供接口与日志点名）。
#[derive(Debug, Clone)]
pub struct ResolvedHandler {
    pub handler: Handler,
    pub layer: String,
    pub path: PathBuf,
}

/// 一个已装配好的 matcher 组。
#[derive(Debug, Clone)]
pub struct ResolvedGroup {
    pub matcher: Option<String>,
    pub handlers: Vec<ResolvedHandler>,
}

/// 一个事件下的全部组，按「用户层 → 项目层」的装配顺序。
type EventGroups = BTreeMap<&'static str, Vec<ResolvedGroup>>;

/// 一次 hook 判定的汇总结果。
#[derive(Debug, Default, Clone)]
pub struct Outcome {
    /// 是否拒绝（阻塞）。
    pub blocked: bool,
    /// 拒绝理由（人读，进工具结果 / 模型上下文）。未阻塞时为空。
    pub reason: String,
    /// 追加上下文的片段（按执行顺序）。
    pub additional_context: Vec<String>,
    /// claude 形状的 `updatedInput`（仅 `PreToolUse` 有意义）。
    pub updated_input: Option<serde_json::Value>,
    /// `systemMessage`（给用户看的提示；各入口只写 `tracing::info` 日志，不经 ChatEvent 下发）。
    pub system_messages: Vec<String>,
    /// 非阻塞错误：起不来 / 超时 / 非 0、2 退出码 / JSON 坏。一条一句。
    pub errors: Vec<String>,
    /// 实际跑了多少条 handler（含异步）。
    pub ran: usize,
}

impl Outcome {
    /// 拼好的追加上下文（超上限即截断并说明）。
    pub fn context_text(&self) -> Option<String> {
        if self.additional_context.is_empty() {
            return None;
        }
        let joined = self.additional_context.join("\n");
        Some(crate::platform::text::truncate_bytes_with_note(
            &joined,
            MAX_CONTEXT_BYTES,
            "…（hook 追加上下文过长，已截断）",
        ))
    }

    /// 记下一条拒绝：**第一条拒绝的理由为准**，后续拒绝不得覆盖它（拒绝优先）。
    fn block(&mut self, reason: String) {
        if !self.blocked {
            self.blocked = true;
            self.reason = reason;
        }
    }
}

/// 事件名 → `SUPPORTED_EVENTS` 里的静态字面量。
///
/// `EventGroups` 的键用 `&'static str`，键与 `SUPPORTED_EVENTS` 同源（不会拼错）。
/// 装配与派发都要查表，两处必须同一份判据。
fn event_key(name: &str) -> Option<&'static str> {
    config::SUPPORTED_EVENTS
        .iter()
        .copied()
        .find(|e| *e == name)
}

/// 一次工具调用的身份与参数（`PreToolUse` / `PostToolUse` 共用）。
///
/// claude 侧就是 `tool_name` / `tool_input` / `tool_use_id` 三样；本仓再加一个「模型实际
/// 调用的名字」（MCP 工具是全名）。**打包成一个结构而不是加参数**：`post_tool_use` 还要
/// 多带一份工具结果，逐项加会越过 clippy 的 7 参上限——那个上限提醒的正是「这串参数该
/// 有个名字」。
pub struct ToolCall<'a> {
    /// 本仓规范名（`run_command` / `write_file` …）
    pub canonical: &'a str,
    /// 模型实际调用的名字（可能是 `mcp__server__tool`）
    pub raw_name: &'a str,
    /// 本次调用的 id（工具卡片的键）
    pub call_id: &'a str,
    /// 已经过门禁、可能被 `updatedInput` 改写过的参数
    pub args: &'a serde_json::Value,
}

/// 一次待办事件的身份与内容（`TodoCreated` / `TodoCompleted` 两阶段共用）。
///
/// 为什么打包成结构：两个入口各带 7 个字段，逐项传参会越过 clippy 的 7 参上限，
/// 而那个上限提醒的正是「这串参数该有个名字」。`all_todos` 用已序列化的 JSON 值
/// 而不是 `engine::todo::TodoItem`：`integrations::hooks` 不得反向依赖 `engine`
/// （`engine → integrations` 已是既有方向，反向会成环）。
pub struct TodoHook<'a> {
    pub todo_id: &'a str,
    pub todo_content: &'a str,
    /// 待办的新状态（仅 `TodoCreated` 的 payload 字段；`TodoCompleted` 照 qwen 的
    /// `TodoCompletedInput` 不含 `todo_status`，只带 `previous_status`）。
    pub todo_status: &'a str,
    /// 仅 `TodoCompleted`：变更前的状态（`pending` / `in_progress`）。
    pub previous_status: Option<&'a str>,
    /// 变更后的整份清单（`Vec<TodoItem>` 序列化值）。
    pub all_todos: &'a serde_json::Value,
    /// `"Validation"` 或 `"PostWrite"`（qwen `HookPhase` 的两阶段语义）。
    pub phase: &'a str,
}

/// hook 层的装配结果：一次 run 读一次盘，之后只读。
pub struct HookSet {
    cwd: String,
    shell: crate::tools::shell::ShellInfo,
    groups: EventGroups,
    /// 读到的配置来源（含坏文件与不支持的项），供 `GET /api/hooks` 与启动日志点名。
    sources: Vec<Source>,
    /// 全局开关：任一来源写了 `disableAllHooks: true` 且没有更高层写 `false` 时整层关闭。
    disabled: bool,
    /// handler 总数（去重后）。
    total: usize,
}

impl HookSet {
    /// 装配：读两个落点、去重、过滤到本仓支持的 5 个事件。
    ///
    /// 去重键是 `(事件, matcher, command+args)`：同一条命令在用户层与项目层各写一份
    /// 不该跑两遍。
    pub fn load(cwd: &str) -> Self {
        Self::assemble(cwd, config::candidates(cwd))
    }

    /// 装配的**可测入口**：落点由调用方给出。
    ///
    /// 生产路径永远经 [`HookSet::load`]；测试必须能指定落点，否则任何用例都会读到
    /// 真实数据目录与工作区里的 `hooks.json`——测试结果取决于开发机的个人配置。
    #[cfg(test)]
    pub fn load_from(cwd: &str, files: Vec<(std::path::PathBuf, &'static str)>) -> Self {
        Self::assemble(cwd, files)
    }

    fn assemble(cwd: &str, files: Vec<(std::path::PathBuf, &'static str)>) -> Self {
        let shell = hook_shell();
        let mut sources: Vec<Source> = Vec::new();
        // `disableAllHooks` 三态折叠：按装配顺序（用户层 → 项目层）**后者覆盖前者**——
        // 项目里写 `false` 能推翻用户层的 `true`。
        // 用 `Option<bool>` 而不是 `bool`：只有「没写这个键」与「明确写 false」可区分，
        // 才谈得上覆盖；`bool` 会把两者压成同一个值，于是用户层的 true 永远关不掉。
        let mut disable: Option<bool> = None;
        for (path, layer) in files {
            if let Some(src) = config::load_file(&path, layer) {
                if let Some(v) = src.disable_all {
                    disable = Some(v);
                }
                sources.push(src);
            }
        }
        let mut disabled = disable == Some(true);
        if std::env::var("CODER_DISABLE_HOOKS").ok().as_deref() == Some("1") {
            disabled = true;
        }
        let mut groups: EventGroups = BTreeMap::new();
        let mut seen: std::collections::BTreeSet<(String, String, String)> =
            std::collections::BTreeSet::new();
        let mut total = 0usize;
        if !disabled {
            for src in &sources {
                for (event, list) in &src.groups {
                    for g in list {
                        let mut handlers: Vec<ResolvedHandler> = Vec::new();
                        for h in &g.handlers {
                            let key = (
                                event.clone(),
                                g.matcher.clone().unwrap_or_default(),
                                // args 参与去重键：同程序不同参数是两条不同的 hook，
                                // 只按 command 去重会把第二条静默吞掉。
                                format!("{}\u{0}{:?}", h.command, h.args),
                            );
                            if !seen.insert(key) {
                                continue;
                            }
                            handlers.push(ResolvedHandler {
                                handler: h.clone(),
                                layer: src.layer.clone(),
                                path: src.path.clone(),
                            });
                        }
                        if handlers.is_empty() {
                            continue;
                        }
                        total += handlers.len();
                        // 事件名是固定的 5 个之一，`&'static str` 由查表得到：
                        // 这样 `EventGroups` 的键与 `SUPPORTED_EVENTS` 同源，不会拼错。
                        if let Some(ev) = event_key(event) {
                            groups.entry(ev).or_default().push(ResolvedGroup {
                                matcher: g.matcher.clone(),
                                handlers,
                            });
                        }
                    }
                }
            }
        }
        if total > 0 {
            tracing::info!(
                cwd = %cwd,
                handlers = total,
                files = sources.iter().filter(|s| s.handler_count() > 0).count(),
                events = groups.len(),
                shell = %shell.name,
                "hook 层已装配"
            );
            // 装配了 hook 但在跑 PowerShell：hook 脚本若是 POSIX（bash）写法就静默失败。
            // 这是唯一能在「跑起来之前」把这个错配说出来的地方。
            if shell.is_powershell {
                tracing::warn!(
                    shell = %shell.program.display(),
                    "hook 将用 PowerShell 执行，但 POSIX（bash）写法的脚本在这种 shell 下会静默失败：本机未找到非 WSL 的 bash.exe，请安装 Git for Windows，或给守卫型 hook 显式写 onFailure=block"
                );
            }
        }
        // 坏文件与不支持项一律留痕：静默跳过会让「守卫突然不生效」无从归因。
        for src in &sources {
            for e in &src.errors {
                tracing::warn!(path = %src.path.display(), "hook 配置有问题: {e}");
            }
            for u in &src.unsupported {
                tracing::info!(path = %src.path.display(), "hook 配置有一项未生效: {u}");
            }
        }
        Self {
            cwd: cwd.to_string(),
            shell,
            groups,
            sources,
            disabled,
            total,
        }
    }

    /// 有没有任何 handler（没有时调用方可以整条路径跳过，零开销）。
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// 供 `GET /api/hooks` 与设置页使用：**真实**装配结果（含坏文件与不支持的项）。
    ///
    /// `warning` 始终在场：正常解析时为 `null`；路由层拿不到工作区而按进程工作目录降级时
    /// 覆写成说明字符串。让键固定存在，前端契约门禁（`contract.test.mjs`）才能钉住它。
    pub fn describe(&self) -> serde_json::Value {
        let events: Vec<serde_json::Value> = config::SUPPORTED_EVENTS
            .iter()
            .map(|ev| {
                let groups = self.groups.get(ev).cloned().unwrap_or_default();
                serde_json::json!({
                    "event": ev,
                    "handlers": groups.iter().map(|g| serde_json::json!({
                        "matcher": g.matcher,
                        "items": g.handlers.iter().map(|r| serde_json::json!({
                            "command": r.handler.command,
                            "args": r.handler.args,
                            "timeout_ms": r.handler.timeout_ms,
                            "async": r.handler.detached,
                            "onFailure": if r.handler.on_failure_block { "block" } else { "continue" },
                            "layer": r.layer,
                            "source": r.path.display().to_string(),
                        })).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        serde_json::json!({
            "cwd": self.cwd,
            "shell": self.shell.name,
            "enabled": !self.disabled,
            "warning": serde_json::Value::Null,
            "handlers": self.total,
            "supported_events": config::SUPPORTED_EVENTS,
            "events": events,
            "sources": self.sources.iter().map(|s| serde_json::json!({
                "path": s.path.display().to_string(),
                "layer": s.layer,
                "handlers": s.handler_count(),
                "disableAllHooks": s.disable_all,
                "errors": s.errors,
                "unsupported": s.unsupported,
            })).collect::<Vec<_>>(),
        })
    }

    /// `UserPromptSubmit`：任务开始时问一次（可拒绝，可追加上下文）。
    pub async fn user_prompt_submit(
        &self,
        session_id: &str,
        run_id: &str,
        prompt: &str,
    ) -> Outcome {
        if self.is_empty() {
            return Outcome::default();
        }
        let mut p = self.base_payload("UserPromptSubmit", session_id, run_id);
        p.insert("prompt".into(), serde_json::Value::String(prompt.into()));
        self.dispatch("UserPromptSubmit", &[], p).await
    }

    /// `PreToolUse`：工具执行前问一次（可拒绝、可改参数、可追加上下文）。
    ///
    /// `names` 是该工具的全部可匹配名字（本仓规范名 + claude 别名），由
    /// [`matcher::names_for`] 给出——这里再算一次会让两处判据漂移。
    pub async fn pre_tool_use(
        &self,
        session_id: &str,
        run_id: &str,
        call: ToolCall<'_>,
    ) -> Outcome {
        if self.is_empty() {
            return Outcome::default();
        }
        let names = matcher::names_for(call.canonical);
        let p = self.tool_payload("PreToolUse", session_id, run_id, &call);
        let mut out = self.dispatch("PreToolUse", &names, p).await;
        // `updatedInput` 的一次性翻译：只在这里做，调用方拿到的是本仓参数形状。
        if let Some(updated) = out.updated_input.take() {
            out.updated_input = Some(matcher::from_claude_input(call.canonical, &updated));
        }
        out
    }

    /// `PostToolUse` / `PostToolUseFailure`：工具执行后问一次（只能反馈，不能撤销）。
    pub async fn post_tool_use(
        &self,
        session_id: &str,
        run_id: &str,
        call: ToolCall<'_>,
        result: &serde_json::Value,
    ) -> Outcome {
        if self.is_empty() {
            return Outcome::default();
        }
        // 成败判据只有一处：工具结果的 `ok` 字段（`false` 即失败）。这也是
        // `PostToolUseFailure` 与 `PostToolUse` 唯一的分界线。
        let failed = result.get("ok").and_then(|v| v.as_bool()) == Some(false);
        let event = if failed {
            "PostToolUseFailure"
        } else {
            "PostToolUse"
        };
        let names = matcher::names_for(call.canonical);
        let mut p = self.tool_payload(event, session_id, run_id, &call);
        p.insert("tool_response".into(), result.clone());
        if failed {
            p.insert(
                "error".into(),
                serde_json::Value::String(
                    result
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("工具执行失败")
                        .to_string(),
                ),
            );
            p.insert("is_interrupt".into(), serde_json::Value::Bool(false));
        }
        self.dispatch(event, &names, p).await
    }

    /// 工具事件（`PreToolUse` / `PostToolUse` / `PostToolUseFailure`）共用的 payload。
    ///
    /// 三个工具字段与 `coder` 子对象（带本仓规范名与原始名）三处必须逐字一致——
    /// 各入口自己拼一份时，加一个字段就得记得三处都加。
    fn tool_payload(
        &self,
        event: &str,
        session_id: &str,
        run_id: &str,
        call: &ToolCall<'_>,
    ) -> serde_json::Map<String, serde_json::Value> {
        let mut p = self.base_payload(event, session_id, run_id);
        p.insert(
            "tool_name".into(),
            serde_json::Value::String(matcher::claude_name(call.canonical)),
        );
        p.insert(
            "tool_input".into(),
            matcher::claude_input(call.canonical, call.args, &self.cwd),
        );
        p.insert(
            "tool_use_id".into(),
            serde_json::Value::String(call.call_id.into()),
        );
        p.insert(
            "coder".into(),
            serde_json::json!({
                "session_id": session_id,
                "run_id": run_id,
                "tool_name": call.canonical,
                "tool_raw_name": call.raw_name,
                "call_id": call.call_id,
            }),
        );
        p
    }

    /// `Stop`：本轮即将收尾时问一次（可拒绝 → 让模型继续干）。
    pub async fn stop(
        &self,
        session_id: &str,
        run_id: &str,
        last_assistant_message: &str,
        stop_hook_active: bool,
    ) -> Outcome {
        if self.is_empty() {
            return Outcome::default();
        }
        let mut p = self.base_payload("Stop", session_id, run_id);
        p.insert(
            "last_assistant_message".into(),
            serde_json::Value::String(last_assistant_message.to_string()),
        );
        p.insert(
            "stop_hook_active".into(),
            serde_json::Value::Bool(stop_hook_active),
        );
        self.dispatch("Stop", &[], p).await
    }

    /// `TodoCreated`：待办清单中**新建**了一项时触发（qwen `fireTodoCreatedEvent`）。
    ///
    /// `phase` 由调用方给出（`Validation` / `PostWrite`），payload 照 qwen 的
    /// `TodoCreatedInput`：`{hook_event_name:"TodoCreated", todo_id, todo_content,
    /// todo_status, all_todos, phase}`（外加公共字段）。
    ///
    /// qwen 的 `TodoCreated` / `TodoCompleted` **不支持 matcher**
    /// （`supportsMatchers(TodoCreated) === false`）：配了 matcher 也忽略。
    pub async fn todo_created(&self, session_id: &str, run_id: &str, ev: TodoHook<'_>) -> Outcome {
        self.todo_event("TodoCreated", session_id, run_id, ev).await
    }

    /// `TodoCompleted`：待办项从非 `completed` 变为 `completed` 时触发
    /// （qwen `fireTodoCompletedEvent`）；payload 照 `TodoCompletedInput`：
    /// `{hook_event_name:"TodoCompleted", todo_id, todo_content, previous_status,
    /// all_todos, phase}`（**不含 `todo_status`**，与 qwen 的输入类型一致）。
    pub async fn todo_completed(
        &self,
        session_id: &str,
        run_id: &str,
        ev: TodoHook<'_>,
    ) -> Outcome {
        self.todo_event("TodoCompleted", session_id, run_id, ev)
            .await
    }

    async fn todo_event(
        &self,
        event: &str,
        session_id: &str,
        run_id: &str,
        ev: TodoHook<'_>,
    ) -> Outcome {
        if self.is_empty() {
            return Outcome::default();
        }
        let mut p = self.base_payload(event, session_id, run_id);
        p.insert(
            "todo_id".into(),
            serde_json::Value::String(ev.todo_id.to_string()),
        );
        p.insert(
            "todo_content".into(),
            serde_json::Value::String(ev.todo_content.to_string()),
        );
        // qwen 的 `TodoCreatedInput` 带 `todo_status`；`todo_completed` 入口照
        // `TodoCompletedInput` 只给 `previous_status`（不塞 qwen 没有的字段）。
        if event == "TodoCreated" {
            p.insert(
                "todo_status".into(),
                serde_json::Value::String(ev.todo_status.to_string()),
            );
        }
        if let Some(prev) = ev.previous_status {
            p.insert(
                "previous_status".into(),
                serde_json::Value::String(prev.to_string()),
            );
        }
        p.insert("all_todos".into(), ev.all_todos.clone());
        p.insert(
            "phase".into(),
            serde_json::Value::String(ev.phase.to_string()),
        );
        self.dispatch(event, &[], p).await
    }

    /// claude 的公共字段（事件专属字段由各入口补）。
    fn base_payload(
        &self,
        event: &str,
        session_id: &str,
        run_id: &str,
    ) -> serde_json::Map<String, serde_json::Value> {
        let mut p = serde_json::Map::new();
        p.insert(
            "session_id".into(),
            serde_json::Value::String(session_id.into()),
        );
        // 本仓没有 claude 的 JSONL 转写文件：显式给空串而不是编一个路径
        // （编出来的路径会让脚本「读到空文件」而不是「知道自己拿不到」）。
        p.insert(
            "transcript_path".into(),
            serde_json::Value::String(String::new()),
        );
        p.insert("cwd".into(), serde_json::Value::String(self.cwd.clone()));
        p.insert(
            "hook_event_name".into(),
            serde_json::Value::String(event.into()),
        );
        p.insert(
            "permission_mode".into(),
            serde_json::Value::String("default".into()),
        );
        p.insert(
            "coder".into(),
            serde_json::json!({ "session_id": session_id, "run_id": run_id }),
        );
        p
    }

    /// 跑一个事件下所有命中的 handler，把答案折成一个 [`Outcome`]。
    async fn dispatch(
        &self,
        event: &str,
        names: &[String],
        mut payload: serde_json::Map<String, serde_json::Value>,
    ) -> Outcome {
        let Some(event_static) = event_key(event) else {
            return Outcome::default();
        };
        // claude 口径：`UserPromptSubmit` / `Stop` **没有 matcher 语义**（写了也静默忽略）。
        // 这里必须跟着忽略，否则 `matcher` 写错一个字符就让 hook 永不触发，而配置看起来是好的。
        let matcher_relevant = matches!(
            event_static,
            "PreToolUse" | "PostToolUse" | "PostToolUseFailure"
        );
        let groups = match self.groups.get(event_static) {
            Some(g) => g,
            None => return Outcome::default(),
        };
        // `coder.event` 由各入口写过一次（`base_payload`），这里补事件名以便脚本一处即读全。
        if let Some(coder) = payload.get_mut("coder").and_then(|v| v.as_object_mut()) {
            coder.insert("event".into(), serde_json::Value::String(event.into()));
        }
        let text = match serde_json::to_string(&serde_json::Value::Object(payload)) {
            Ok(t) => t,
            Err(e) => {
                // 走到这里说明 payload 里有不可序列化的东西（本仓自己构造的，不变量被破坏）。
                return Outcome {
                    errors: vec![format!("hook 输入序列化失败: {e}")],
                    ..Outcome::default()
                };
            }
        };
        let mut out = Outcome::default();
        let started = std::time::Instant::now();
        for g in groups {
            if matcher_relevant && !matcher::matches(g.matcher.as_deref(), names) {
                continue;
            }
            for r in &g.handlers {
                // 事件预算：算的是**本事件已花掉的**时间，不是单条 handler 的时间。
                let remaining =
                    EVENT_BUDGET_MS.saturating_sub(started.elapsed().as_millis() as u64);
                if remaining == 0 {
                    let line = format!(
                        "已用满 {EVENT_BUDGET_MS}ms 的事件预算，其余 hook 未执行（{} · {}）",
                        r.layer,
                        r.path.display()
                    );
                    tracing::warn!(event, "{line}");
                    out.errors.push(line);
                    return out;
                }
                out.ran += 1;
                if r.handler.detached {
                    // 异步 hook：只起进程，不读答案（claude 同样规定异步结果不能左右已发生的事）。
                    spawn_detached(&self.shell, r, &text, &self.cwd);
                    continue;
                }
                let run = exec::run(
                    &self.shell,
                    &r.handler,
                    &text,
                    std::path::Path::new(&self.cwd),
                    remaining,
                )
                .await;
                self.fold(event, r, run, &mut out);
            }
        }
        // 汇总一条：`ran` / `errors` 调用方并不逐条判（只有断言与块内折叠用），
        // 统一落一条 debug 读数，否则「几条在跑、几条失败」只能靠逐条日志拼。
        tracing::debug!(
            event,
            ran = out.ran,
            errors = out.errors.len(),
            blocked = out.blocked,
            "hook 事件已折叠"
        );
        out
    }

    /// 把一条 handler 的执行结果折进 [`Outcome`]（判据顺序见模块文档）。
    fn fold(&self, event: &str, r: &ResolvedHandler, run: exec::RunOutput, out: &mut Outcome) {
        let where_ = format!(
            "{} · {} · {}",
            r.layer,
            r.path.display(),
            crate::platform::text::truncate_chars(&r.handler.display_command(), 80)
        );
        // 逐条读数：hook 的耗时是「任务为什么慢」最常被问到的一项，而它只能在这里测到。
        tracing::debug!(
            event,
            ms = run.duration_ms,
            exit = ?run.exit,
            "hook 执行完成（{where_}）"
        );
        // 失败面：起不来 / 超时 / 非 0、2 退出码。`onFailure: "block"` 时按拒绝处理。
        if let Some(why) = failure_why(&run, r) {
            let line = format!("hook 执行失败（{where_}）: {why}");
            tracing::warn!(event, "{line}");
            out.errors.push(line);
            if r.handler.on_failure_block {
                out.block(format!(
                    "hook 无法执行，按 onFailure=block 拒绝：{why}（{where_}）"
                ));
                return;
            }
        }
        let parsed = parse_stdout(&run.stdout);
        // 阻塞判定先算出来：下面会逐个移走 `parsed` 的字段（追加上下文 / 提示 / updatedInput），
        // 而 `deny_reason` 拿的是整个 `&ParsedStdout`。
        let deny = deny_reason(&parsed, event);
        // **输出被截断 = 结论不可判定 → 按拒绝处理**（2026-12 对抗审查 P2）。
        //
        // 读侧是 `take(MAX)`，读满即当 EOF。于是「先打一大段日志、最后才写 deny JSON」的
        // hook 得到一个**没有结论**的输出，而旧代码把「没有结论」当放行——一个守卫因此
        // 可以被打日志这个动作本身解除，且事后完全看不出来（工具照常执行、`errors` 空）。
        //
        // 代价说清楚：一个只是爱打印的 hook（调试日志、进度条）会开始拦下所有工具调用。
        // 这是有意的选择：「该拦的没拦」是静默的，没人会去校对；而「多拦一次」会立刻
        // 撞上一条点名原因的错误文案，改脚本（少打印 / 改往 stderr 输出）即可。
        //
        // 不在这里 `continue`：本段在一个借 `&mut out` 的循环体里，`continue` 会让后面的
        // 「结论覆盖」不再执行，而 `if !out.blocked` 已经是同一道保护。
        if run.stdout_truncated && !out.blocked {
            let reason = format!(
                "hook 输出超过 {} KiB，结论不可判定，按拒绝处理（{where_}）：请让 hook 少打印 stdout，或改往 stderr 输出",
                exec::MAX_OUTPUT_BYTES / 1024
            );
            tracing::warn!(event, reason = %reason, "hook 输出被截断，按拒绝处理");
            out.block(reason);
        }
        // stdout 读失败 = 结论不可判定 → 与截断同一侧：按拒绝处理（不是当放行）。
        // `let _ = read_to_end(..)` 会把 IO 错误丢掉，而读错时缓冲区里只有半截输出：
        // 与「截断」是同一个可被绕开的失败面。
        if let Some(err) = run.stdout_error.as_deref() {
            if !out.blocked {
                let reason =
                    format!("hook stdout 读取失败（{err}），结论不可判定，按拒绝处理（{where_}）");
                tracing::warn!(event, reason = %reason, "hook stdout 读取失败，按拒绝处理");
                out.block(reason);
            }
        }
        // 追加上下文：JSON 的 `hookSpecificOutput.additionalContext` 与纯文本 stdout
        // （只有 `UserPromptSubmit` / `Stop` 两种事件的纯文本才有「上下文」语义）。
        if let Some(ctx) = parsed.context {
            out.additional_context.push(ctx);
        } else if parsed.json.is_none() {
            let plain = run.stdout.trim();
            if !plain.is_empty() && matches!(event, "UserPromptSubmit" | "Stop") {
                out.additional_context.push(plain.to_string());
            }
        }
        if let Some(msg) = parsed.system_message {
            out.system_messages.push(msg);
        }
        if let Some(updated) = parsed.updated_input {
            out.updated_input = Some(updated);
        }
        // 阻塞判定：`permissionDecision: deny` > `decision: block` > 退出码 2。
        if let Some(reason) = deny {
            // 退出码 2 且没有 JSON 结论时，理由取 stderr（claude 的契约）。
            let reason = if reason.is_empty() {
                run.stderr.trim().to_string()
            } else {
                reason
            };
            tracing::info!(event, blocked = true, "{reason}（{where_}）");
            out.block(reason);
        } else if run.blocked_by_exit() {
            let reason = run.stderr.trim();
            tracing::info!(event, "hook 以退出码 2 阻塞（{where_}）");
            let reason = if reason.is_empty() {
                format!("hook 以退出码 2 拒绝（{where_}）")
            } else {
                reason.to_string()
            };
            out.block(reason);
        }
    }
}

/// 执行失败面（起不来 / 超时 / 非 0、2 退出码）的原因；没失败返回 `None`。
fn failure_why(run: &exec::RunOutput, r: &ResolvedHandler) -> Option<String> {
    let failed =
        run.start_error.is_some() || run.timed_out || !matches!(run.exit, Some(0) | Some(2));
    if !failed {
        return None;
    }
    Some(run.start_error.clone().unwrap_or_else(|| {
        if run.timed_out {
            format!("超时（{}ms）", r.handler.timeout_ms)
        } else {
            format!("退出码 {:?}", run.exit)
        }
    }))
}

/// 从已解析的 stdout 里读出「结论是拒绝」的那一支。
///
/// 优先级：`permissionDecision`（`deny` / 降级为拒绝的 `ask`·`defer`）> `decision: block`
/// > `continue: false`（`Stop` 上等同放行，结束本轮）。返回 `None` = 这条 handler 没拦。
fn deny_reason(parsed: &ParsedStdout, event: &str) -> Option<String> {
    let by_permission = parsed
        .permission_decision
        .as_deref()
        .map(|d| (d.to_ascii_lowercase(), parsed.permission_reason.clone()))
        .and_then(|(d, reason)| match d.as_str() {
            "deny" => Some(reason.unwrap_or_else(|| "hook 拒绝（未给理由）".into())),
            // 本仓没有权限询问通道：`ask` / `defer` 降级为拒绝，并在理由里点名，
            // 否则用户会以为「hook 要求确认」而实际什么都没发生。
            "ask" | "defer" => Some(format!(
                "hook 要求人工确认（permissionDecision={d}），本宿主没有权限询问通道，按拒绝处理：{}",
                reason.unwrap_or_default()
            )),
            _ => None,
        });
    if by_permission.is_some() {
        return by_permission;
    }
    if parsed.decision.as_deref() == Some("block") {
        return Some(
            parsed
                .reason
                .clone()
                .unwrap_or_else(|| "hook 拒绝（未给理由）".into()),
        );
    }
    // `continue: false`：claude 用它表示「本回合到此为止」。本仓在收尾路径上把它当放行
    // （不续跑），在工具前则等同拒绝——与 claude 的分事件语义一致。
    if parsed.continue_false && event != "Stop" {
        return Some(
            parsed
                .stop_reason
                .clone()
                .unwrap_or_else(|| "hook 要求停止（continue=false）".into()),
        );
    }
    None
}

/// 一条 hook 的 stdout 解析结果（只认 claude 契约里的字段）。
#[derive(Debug, Default)]
struct ParsedStdout {
    json: Option<serde_json::Value>,
    decision: Option<String>,
    reason: Option<String>,
    permission_decision: Option<String>,
    permission_reason: Option<String>,
    context: Option<String>,
    updated_input: Option<serde_json::Value>,
    system_message: Option<String>,
    continue_false: bool,
    stop_reason: Option<String>,
}

/// 解析 hook 的 stdout。
///
/// 与 claude 同一条宽松规则：**整段输出里只有一个 JSON 对象**才算结构化结论；其余一律当纯文本。
/// 实现上取第一个 `{` 到最后一个 `}` 之间的内容再解析——脚本在 JSON 前后打印一行日志是
/// 常态，为此判成「没有结论」会让守卫静默失效。
fn parse_stdout(stdout: &str) -> ParsedStdout {
    let trimmed = stdout.trim();
    let mut out = ParsedStdout::default();
    let json_text = match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(a), Some(b)) if b > a => &trimmed[a..=b],
        _ => return out,
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json_text) else {
        return out;
    };
    if !v.is_object() {
        return out;
    }
    out.decision = v
        .get("decision")
        .and_then(|x| x.as_str())
        .map(str::to_string);
    out.reason = v.get("reason").and_then(|x| x.as_str()).map(str::to_string);
    out.continue_false = v.get("continue").and_then(|x| x.as_bool()) == Some(false);
    out.stop_reason = v
        .get("stopReason")
        .and_then(|x| x.as_str())
        .map(str::to_string);
    out.system_message = v
        .get("systemMessage")
        .and_then(|x| x.as_str())
        .map(str::to_string);
    if let Some(hso) = v.get("hookSpecificOutput") {
        out.permission_decision = hso
            .get("permissionDecision")
            .and_then(|x| x.as_str())
            .map(str::to_string);
        out.permission_reason = hso
            .get("permissionDecisionReason")
            .and_then(|x| x.as_str())
            .map(str::to_string);
        out.context = hso
            .get("additionalContext")
            .and_then(|x| x.as_str())
            .map(str::to_string);
        out.updated_input = hso.get("updatedInput").cloned();
    }
    out.json = Some(v);
    out
}

/// 起一条异步 hook（不读输出）。失败只记日志：异步 hook 的失败**不能**影响本轮。
fn spawn_detached(
    sh: &crate::tools::shell::ShellInfo,
    r: &ResolvedHandler,
    payload: &str,
    cwd: &str,
) {
    let sh = sh.clone();
    let handler = r.handler.clone();
    let payload = payload.to_string();
    let cwd = PathBuf::from(cwd);
    let where_ = format!("{} · {}", r.layer, r.path.display());
    tokio::spawn(async move {
        // 异步 hook 没有事件预算（它不等）——超时就用 handler 自己的那一档。
        let out = exec::run(&sh, &handler, &payload, &cwd, handler.timeout_ms).await;
        if out.start_error.is_some() || out.timed_out {
            tracing::warn!(
                "异步 hook 未正常收尾（{where_}）: timeout={} err={:?}",
                out.timed_out,
                out.start_error
            );
        }
    });
}

/// hook 用的 shell：优先 POSIX（`bash`），否则与 `run_command` 同一套探测。
///
/// 进程内算一次（探测要遍历 `PATH`，不必每个 run 都走一遍）。
fn hook_shell() -> crate::tools::shell::ShellInfo {
    static SHELL: OnceLock<crate::tools::shell::ShellInfo> = OnceLock::new();
    SHELL
        .get_or_init(|| {
            crate::tools::shell::detect_posix().unwrap_or_else(crate::tools::shell::detect)
        })
        .clone()
}

#[cfg(test)]
mod tests;
