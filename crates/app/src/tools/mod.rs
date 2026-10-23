//! 内置工具集：文件操作（fs）+ 命令执行（shell），直接编译进主程序，
//! 文件与命令执行逻辑直接编译进主程序。
//!
//! - [`BuiltinTools`]：持有 Shell 探测结果与后台任务管理器，注册进 AppState；
//! - `all_defs()`：全部工具定义（LLM 请求体 tools + 系统提示词工具清单共用）；
//! - `execute()`：统一分发，**执行上下文**（cwd / vision）经 [`ToolContext`] 带外传入，
//!   不进入工具参数 args——外部 MCP 工具因此天然不会收到私有键（见 [`ToolContext`] 文档）。

pub mod edit;
pub mod encoding;
pub mod exec;
pub mod fs;
pub mod glob;
pub mod pipeline;
pub mod presentation;
pub mod registry;
pub mod restriction;
pub mod sandbox;
pub mod schema;
pub mod search;
pub mod shell;
pub mod tasks;

use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use shell::ShellInfo;
pub use tasks::TaskManager;

/// 内置工具的**执行上下文**（带外通道）：进程级、与单次调用参数无关的信息，
/// 由 agent 循环构造并沿调用链显式传递，**绝不混入工具参数 args**。
///
/// 为什么单独抽出（2026-09-12 重构）：
/// - 旧实现把 `cwd` / `_vision` 直接塞进工具参数 JSON，与模型传入的真实参数共处一个命名空间。
///   外部 MCP 工具转发时会把它们原样带给 server，而 server 的 zod `.strict()` schema 拒绝
///   未知键（实测 `unrecognized_keys: ["_vision"]`）——只能靠事后「剥离」打补丁，任一环节漏改即复发。
/// - 语义错位：`vision` 是**每次 run 固定的模型能力**、`cwd` 是**会话级执行隔离目录**，二者都不是
///   「模型应该提供的调用参数」。把它们降格为参数，才不得不注入 + 剥离两处对立补丁。
/// - 本结构把这类信息收敛为**显式参数**：内置工具经签名接收，外部工具**从不接触**，
///   从结构上杜绝「私有键污染工具参数」，无需任何黑名单剥离。
#[derive(Debug, Clone, Default)]
pub struct ToolContext {
    /// 会话工作目录（执行隔离基准），解析相对路径用。
    pub cwd: PathBuf,
    /// 当前模型是否支持图片输入（多模态）：read_file 读图时据此决定「返回图片数据」还是「报错」。
    pub vision: bool,
    /// 当前 run 的取消信号（`None` = 无 run 上下文，如单元测试 / 直接调用）。
    ///
    /// 为什么放进 ToolContext：长时工具（`wait_task` 最长可等 24 小时）必须能在用户点
    /// 「停止」时**立刻**返回，否则 agent 循环会一直卡在工具 `.await` 上——循环边界的
    /// 取消检查（`agent.rs` 每条工具调用之前）根本没有机会被求值。信号经带外通道传入，
    /// 与工具参数 args 完全无关，外部 MCP / 插件工具拿不到它（也不该拿到）。
    pub cancel: Option<tokio::sync::watch::Receiver<bool>>,
    /// 交互式工具（`ask_user_question`）的投递通道：**只有存在交互界面的执行环境**才有。
    ///
    /// 语义上这是「本工具调用可以被人在界面上作答」这一能力，而不是「有哪些工具可用」：
    /// - 主会话（用户正开着页面）→ `Some(handle)`，`ask_user_question` 才能登记等待；
    /// - 子代理 run → `None`（前端只订阅主会话的事件流，子代理没有独立的提问通道）；
    /// - 无 run 上下文（单测 / 直接调用）→ `None`。
    ///
    /// 用 `None` 而不是「等超时」表达「没有界面」：让工具**立刻**如实拒绝并给出替代做法，
    /// 而不是让 agent 空等到超时。判据在 `agent::execute_tool_round`（唯一构造点）。
    pub ask: Option<crate::ask::AskHandle>,
    /// `ask_user_question` 的等待上限（秒）。
    ///
    /// 取值来自设置（普通对话 `ask_timeout_secs` / goal 轮 `goal_ask_timeout_secs`），
    /// 由唯一构造点 `agent::execute_tool_round` 每工具轮写一次（解析唯一实现在
    /// [`crate::goal::ask_timeout_secs`]）。默认 [`crate::ask::ANSWER_TIMEOUT_SECS`]：
    /// 测试与无 run 上下文直接拿到的行为与历史一致。
    pub ask_timeout_secs: u64,
    /// 当前 run 所属的会话 id（`None` = 无 run 上下文，如单元测试 / 直接调用）。
    ///
    /// 为什么放进 ToolContext：后台任务（`run_background`）需要**记住自己属于哪个会话**，
    /// 否则它结束时无人知道该把结果送回哪、删会话时也无从判断哪些进程是它的。
    /// 与 `cwd` / `vision` 同属「带外执行上下文」——它们都不是「模型应该提供的调用参数」，
    /// 放在 args 里会被外部 MCP / 插件工具原样收到（server 的 `zod.strict()` 会拒未知键）。
    ///
    /// 判据在 `agent::execute_tool_round`（唯一构造点）。
    pub session_id: Option<String>,
    /// 当前 run 的 id（`None` = 无 run 上下文）。
    ///
    /// 用途：后台任务归属的**追溯**（日志、任务面板），不参与「结果送到哪」的决策——
    /// 那个只看 `session_id`（run 结束不影响会话仍在）。
    pub run_id: Option<String>,
    /// 写入目标的路径约束档位（设置 `write_sandbox`，解析见 [`sandbox::setting`]）。
    ///
    /// 缺省 [`sandbox::WriteSandbox::Off`]：历史行为逐字不变。由 `agent::execute_tool_round`
    /// 每工具轮按设置写一次（与 `ask_timeout_secs` 同一手法）。
    ///
    /// **只影响写**：`read_file` / `list_dir` 不受它约束，`run_command` 也不受（命令内部
    /// 可以写任意位置，路径校验对它只是假保证，见 [`sandbox`] 的模块文档）。
    pub write_sandbox: sandbox::WriteSandbox,
}

impl ToolContext {
    pub fn new(cwd: impl Into<PathBuf>, vision: bool) -> Self {
        Self {
            cwd: cwd.into(),
            vision,
            cancel: None,
            ask: None,
            ask_timeout_secs: crate::ask::ANSWER_TIMEOUT_SECS,
            session_id: None,
            run_id: None,
            write_sandbox: sandbox::WriteSandbox::Off,
        }
    }

    /// 写入 `write_sandbox` 档位（链式，唯一构造点每工具轮调用一次）。
    pub fn with_write_sandbox(mut self, mode: sandbox::WriteSandbox) -> Self {
        self.write_sandbox = mode;
        self
    }

    /// 附加归属会话 / run（链式，构造处一行接入）。
    ///
    /// 两者一起写：它们来自同一个调用点（`agent::execute_tool_round` 手里同时有
    /// `session_id` 与 `sink.run_id()`），分开写会让调用方多一次 `.with_session()` 链。
    pub fn with_owner(mut self, session_id: impl Into<String>, run_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self.run_id = Some(run_id.into());
        self
    }

    /// 附加取消信号（链式，构造处一行接入，避免每个调用点都写全结构体字面量）。
    pub fn with_cancel(mut self, cancel: tokio::sync::watch::Receiver<bool>) -> Self {
        self.cancel = Some(cancel);
        self
    }

    /// 附加「可被用户在界面上作答」的投递通道（链式，仅主会话的工具轮使用）。
    /// 语义与调用点见字段文档；子代理 / 无 run 上下文不得调用它。
    pub fn with_ask(mut self, ask: crate::ask::AskHandle) -> Self {
        self.ask = Some(ask);
        self
    }

    /// 写入 `ask_user_question` 的等待上限（链式，唯一构造点每工具轮调用一次）。
    pub fn with_ask_timeout(mut self, secs: u64) -> Self {
        self.ask_timeout_secs = secs;
        self
    }

    /// 同步查询当前 run 是否已被取消（无 run 上下文时为 false）。
    pub fn is_cancelled(&self) -> bool {
        self.cancel.as_ref().map(|c| *c.borrow()).unwrap_or(false)
    }

    /// 等待取消信号；无 run 上下文（`cancel == None`）时**永不**返回，
    /// 从而在 `select!` 中退化为「只有另一个分支有效」。
    pub async fn cancelled(&self) {
        let Some(rx) = self.cancel.clone() else {
            std::future::pending::<()>().await;
            return;
        };
        let mut rx = rx;
        if *rx.borrow() {
            return;
        }
        let _ = rx.changed().await;
    }

    /// 工作目录的 `&Path` 视图（多数工具函数签名用 `&Path`）。
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }
}

/// 内置工具集：shell 探测（进程启动时确定一次）+ 后台任务管理器（进程存活期内有效）
/// + 用户提问注册表与目标草稿审批注册表（跨请求共享，见 [`crate::ask`] / [`crate::goal::draft`]）。
pub struct BuiltinTools {
    sh: Arc<ShellInfo>,
    tm: Arc<TaskManager>,
    ask: Arc<crate::ask::AskRegistry>,
    draft: Arc<crate::goal::draft::DraftRegistry>,
    /// 工具注册表：内置定义装配一次，动态工具可运行期增删（见 [`registry`]）。
    registry: registry::ToolRegistry,
}

impl BuiltinTools {
    pub fn new() -> Self {
        let sh = shell::detect();
        tracing::info!("使用 shell: {} ({})", sh.name, sh.program.display());
        Self {
            sh: Arc::new(sh),
            tm: Arc::new(TaskManager::new()),
            ask: crate::ask::AskRegistry::new(),
            draft: crate::goal::draft::DraftRegistry::new(),
            registry: registry::ToolRegistry::new(Self::builtin_defs()),
        }
    }

    /// 目标草稿审批注册表。
    ///
    /// 与 [`Self::ask_registry`] 同一手法挂在工具集上：「工具注册的通道」与「路由投递的通道」
    /// 必须是同一个对象。两者**不合并**：超时语义相反（提问超时=模型自决 / 草稿超时=自动批准）。
    pub fn draft_registry(&self) -> &Arc<crate::goal::draft::DraftRegistry> {
        &self.draft
    }

    /// 用户提问注册表。
    ///
    /// 挂在工具集上而不是 `AppState` 上：提问的**唯一**产生者是内置工具
    /// （`ask::execute` 经 `ToolContext` 拿到句柄），唯一消费者是回答端点；
    /// 挂在工具集上使「工具注册的通道」与「路由投递的通道」是同一个对象，
    /// 不存在两处各持一份、互相收不到对方信号的中间态。
    pub fn ask_registry(&self) -> &Arc<crate::ask::AskRegistry> {
        &self.ask
    }

    /// 启动时装配的内置工具定义（**不含**动态注册工具）。
    ///
    /// 生产调用方：[`Self::new`]（建注册表）与 [`Self::builtin_tool_names`]（外部工具影子检测）。
    /// 它曾另有一个 `pub` 的兼容名 `all_defs`，唯一的生产调用方是「导入 MCP 工具时取描述」，
    /// 而那条路径已随项目级工具开关删除（测试改用本函数）。
    fn builtin_defs() -> Vec<common::ToolDef> {
        fs::defs()
            .into_iter()
            .chain(std::iter::once(edit::def()))
            .chain(std::iter::once(search::def()))
            .chain(shell_defs())
            .chain(std::iter::once(crate::ask::tool_def_def()))
            .collect()
    }

    /// 注册表全量定义（内置 + 动态）。装配下发给模型的集合从它取。
    pub fn registered_defs(&self) -> Vec<common::ToolDef> {
        self.registry.all_defs()
    }

    /// 运行期注册一个动态工具（管理端点专用）。
    pub fn register_dynamic_tool(&self, def: common::ToolDef) -> Result<(), String> {
        self.registry.register_dynamic(def)
    }

    /// 注销一个动态工具（内置工具删不掉）。
    pub fn unregister_dynamic_tool(&self, name: &str) -> bool {
        self.registry.unregister_dynamic(name)
    }

    /// 当前动态注册的工具名（升序）。
    pub fn dynamic_tool_names(&self) -> Vec<String> {
        self.registry.dynamic_names()
    }

    /// 该名字是否为动态注册工具（分发 stub 的判据）。
    pub fn is_dynamic_tool(&self, name: &str) -> bool {
        self.registry.is_dynamic(name)
    }

    /// 全部内置工具**名**（无需构造 `BuiltinTools` 实例）。
    ///
    /// 供外部工具（插件 / MCP）的注册路径做「影子检测」：这些名字**不带命名空间前缀**，
    /// 外部工具若与之同名，会被 `tool_catalog` 的去重遮蔽。插件侧据此打告警日志，
    /// 让运维能从日志发现冲突（而不是只看到插件工具悄悄消失）。
    pub fn builtin_tool_names() -> Vec<String> {
        Self::builtin_defs().into_iter().map(|d| d.name).collect()
    }

    /// 工具状态（前端展示）：全部工具均为内置（无外部进程）；
    /// **是否可用由子代理类型自己的 `tools` 白名单决定**，见 [`crate::agents::Agent`] 与
    /// `GET /api/agents`。
    pub fn status(&self) -> Vec<serde_json::Value> {
        self.registered_defs()
            .into_iter()
            .map(|t| serde_json::json!({ "name": t.name, "description": t.description }))
            .collect()
    }

    /// 后台任务注册表规模 `(总数, 运行中数)`。健康端点据此暴露内存有界性
    /// （注册表有上限，见 [`tasks::TaskManager::retain_recent`]）。
    pub fn task_stats(&self) -> (usize, usize) {
        self.tm.stats()
    }

    /// 后台任务只读快照（任务管理面板）。见 [`tasks::TaskManager::list_snapshots`]。
    pub fn task_snapshots(&self, status: Option<&str>, limit: usize) -> Vec<serde_json::Value> {
        self.tm.list_snapshots(status, limit)
    }

    /// 终止一个后台任务（HTTP 管理端点）。返回 `None` = 任务不存在。
    pub fn kill_background_task(&self, id: &str) -> Option<String> {
        let (found, msg) = self.tm.kill(id);
        found.then_some(msg)
    }

    /// 终止**属于某会话**的全部运行中后台任务（删会话级联）。返回终止的任务数。
    pub fn kill_background_tasks_of_session(&self, session_id: &str) -> usize {
        self.tm.kill_by_session(session_id)
    }

    /// 登记后台任务终态回调（**装配单点**：`main.rs::bootstrap` 调一次）。
    ///
    /// 见 [`tasks::TaskManager::set_finish_hook`] 对「为何是回调而不是直接依赖」的说明。
    pub fn set_finish_hook(&self, hook: Arc<tasks::FinishHook>) {
        self.tm.set_finish_hook(hook);
    }

    /// 后台任务管理器（**仅测试**：路由层用例需要直接造/查任务，
    /// 而生产路径只经工具入口操作它）。
    #[cfg(test)]
    pub fn tm_for_test(&self) -> &tasks::TaskManager {
        &self.tm
    }

    /// 统一分发执行。返回 JSON：
    /// `{"ok": true, "output": ...}`（成功）；
    /// `{"ok": false, "error": ..., "output": ...}`（参数错误/未执行）；
    /// `{"ok": false, "output": ..., "exit_code": N}`（非零退出码/超时，完整输出在 output）。
    /// 所有结果统一附带 `duration_ms`（执行耗时，毫秒）。
    ///
    /// `ctx` 是**带外执行上下文**（cwd / vision），由调用方（agent 循环）持有并显式传入；
    /// args 里**不含** cwd/vision（见 [`ToolContext`] 文档）。
    pub async fn execute(
        &self,
        tool: &str,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> serde_json::Value {
        let started = std::time::Instant::now();
        let resp = self.dispatch(tool, args, ctx).await;
        let duration_ms = started.elapsed().as_millis() as u64;
        let mut v = if resp.ok {
            serde_json::json!({ "ok": true, "output": resp.output.unwrap_or_default() })
        } else if let Some(err) = resp.error {
            // 未执行类失败（参数错误/启动失败等）：error 说明原因
            serde_json::json!({ "ok": false, "error": err, "output": resp.output })
        } else {
            // 非零退出码 / 超时：output 携带完整输出（含 Exit code / 超时说明），不再填 error 噪音
            serde_json::json!({ "ok": false, "output": resp.output })
        };
        if let Some(obj) = v.as_object_mut() {
            obj.insert("duration_ms".into(), duration_ms.into());
            if let Some(code) = resp.exit_code {
                obj.insert("exit_code".into(), code.into());
            }
            if let Some(enc) = resp.encoding {
                obj.insert("encoding".into(), enc.into());
            }
            if let Some(bom) = resp.bom {
                obj.insert("bom".into(), bom.into());
            }
            // 图片（read_file 读图片且模型支持图片输入时）：以 `images` 数组透传给 agent 循环，
            // 由循环作为多模态输入投喂模型；无图时不写入，保持旧 payload 不变。
            if !resp.images.is_empty() {
                obj.insert(
                    "images".into(),
                    serde_json::to_value(&resp.images).unwrap_or_default(),
                );
            }
        }
        v
    }

    async fn dispatch(
        &self,
        tool: &str,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> common::ExecuteResponse {
        // cwd 走带外上下文（不再从 args 提取）：内置工具的执行隔离目录由 agent 循环注入 ctx，
        // 与模型提供的调用参数彻底解耦（旧实现 `args.get("cwd")` 是私有键污染工具参数的根源）。
        let cwd = ctx.cwd().to_path_buf();
        match tool {
            "read_file" => fs::read_file(ctx, &args).await,
            "write_file" => fs::write_file(&cwd, ctx.write_sandbox, &args).await,
            "edit_file" => edit::run(&cwd, ctx.write_sandbox, &args).await,
            "list_dir" => fs::list_dir(&cwd, &args).await,
            "search_code" => search::run(ctx, &args).await,
            "run_command" => exec::run_command(cwd, &args, &self.sh).await,
            "run_background" => tasks::run_background(&self.tm, &self.sh, cwd, &args, ctx).await,
            "wait_task" => tasks::wait_task(&self.tm, &args, ctx).await,
            "get_task_output" => tasks::get_task_output(&self.tm, &args).await,
            "kill_task" => tasks::kill_task(&self.tm, &args).await,
            // 交互式工具：会一直等到用户作答（或超时/取消）。
            // 时限取自 `ctx.ask_timeout_secs`——由唯一构造点按设置写入（普通对话
            // `ask_timeout_secs` / goal 轮 `goal_ask_timeout_secs`，见 `goal::ask_timeout_secs`）。
            // 这里读 ctx 而不是直接读常量：同一个工具在不同上下文里必须用不同时限，
            // 而「当前是哪种上下文」只有构造 ToolContext 的 agent 循环知道。
            crate::ask::TOOL_NAME => {
                crate::ask::execute(
                    ctx,
                    &args,
                    std::time::Duration::from_secs(ctx.ask_timeout_secs),
                )
                .await
            }
            other => {
                // 动态注册工具：注册表里有名字但没有绑定执行体，返回一个**诚实**的 stub
                // 结果（说明它已注册但未绑定实现），而不是「未知工具」——否则管理端点
                // 注册的工具会永远报未知，注册表就只是个装饰。
                if self.is_dynamic_tool(other) {
                    common::ExecuteResponse::ok(format!(
                        "动态工具 {other} 已执行（未绑定执行体）：{}",
                        serde_json::to_string(&args).unwrap_or_default()
                    ))
                } else {
                    common::ExecuteResponse::err(format!("未知工具: {other}"))
                }
            }
        }
    }
}

/// shell 系工具定义（run_command / run_background / wait_task / get_task_output / kill_task）。
fn shell_defs() -> Vec<common::ToolDef> {
    fn tool(name: &str, desc: &str, params: serde_json::Value) -> common::ToolDef {
        common::ToolDef {
            name: name.into(),
            description: desc.into(),
            parameters: params,
        }
    }
    vec![
        tool(
            "run_command",
            "在工作目录中同步执行一条命令。\n\
             返回字段：ok 反映整条 shell 命令（pwsh 进程）的最终退出码——命令链（分号分隔）取最后一条语句的退出码，\
             需要任一子命令失败即报错时请在命令内使用 $ErrorActionPreference='Stop' 或在末尾显式 exit $LASTEXITCODE。\n\
             exit_code 直接给出退出码（整数；命令超时/被终止时无该字段）；output 恒携带完整输出\
             （stdout 与 stderr 分段，--- stdout --- / --- stderr --- 标记来源；非零退出码额外附 Exit code 行）；\
             duration_ms 为执行耗时（毫秒）。\n\
             安全特性：\n\
             • 看门狗超时：默认 60s，最大 300s，超时自动终止整个进程树（超时前已产生的输出会保留）\n\
             • 交互式命令/语句预拦截：vim/less/ssh/Read-Host 等作为命令或语句调用时执行前被拦截并给出替代方案\
               （不在字符串/注释内容里误伤，见命中规则字段）\n\
             • 输出截断：超过 2000 行或 50KB 时保留头尾（提示含总行数/字节数/保留行数与触发阈值），\
               全量输出落盘并给出路径\n\
             • 危险 kill 拦截：taskkill /IM python|node、Stop-Process -Name 会被拦截，改用端口终止\n\
             stdin 支持：命令需要输入时用 input 参数，如 {\"command\":\"grep ERROR\",\"input\":\"a\\nERROR b\\nc\"}\n\
             需要反复试错、多步编排或超过一行的命令：先用 write_file 落一个临时脚本（路径要确定性给出），再在同一轮调用本工具执行——写脚本与跑脚本必须放在同一轮发出，不得拆成两轮往返。\n\
             超过 5 分钟的长任务请改用 run_background + wait_task。\n\
             PowerShell 语法：命令由 pwsh -Command 直接执行（argv 直传，无中间 shell），禁止嵌套 powershell/pwsh -NoProfile -Command \\\"...\\\" 包装——外层会把双引号内的 $ 变量先插值成空；含 $ 的字符串用单引号（如 '$f'、'$env:VAR'），字符串内需引号时用反引号转义（`\\\"），不要用反斜杠。",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "要执行的命令行"},
                    "timeout_secs": {"type": "integer", "description": "超时秒数，默认 60，最大 300"},
                    "input": {"type": "string", "description": "可选：写入命令 stdin 的内容（命令从标准输入读取数据时使用）"},
                    "env": {"type": "object", "description": "可选：附加环境变量，如 {\"RUST_LOG\":\"debug\"}"}
                },
                "required": ["command"]
            }),
        ),
        tool(
            "run_background",
            "在后台异步执行命令，立即返回 task_id。\n\
             默认超时 1 小时，最大 24 小时，超时自动终止整个进程树。\n\
             启动后用 wait_task(task_id) 自动等待完成（无需手动 sleep），\
             get_task_output 读取输出，kill_task 提前终止。\n\
             适合构建、下载、长驻服务等耗时任务。",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "要在后台执行的命令行"},
                    "timeout_secs": {"type": "integer", "description": "任务超时秒数，默认 3600（1 小时），最大 86400（24 小时）"},
                    "input": {"type": "string", "description": "可选：写入命令 stdin 的内容"},
                    "env": {"type": "object", "description": "可选：附加环境变量"}
                },
                "required": ["command"]
            }),
        ),
        tool(
            "wait_task",
            "等待后台任务完成。\n\
             轮询采用指数退避：初始间隔为 poll_interval_secs（默认 5s，最小 1s），每轮采样后翻倍直至 60s 封顶，\
             全程无需手动 sleep。\n\
             任务结束时返回最终状态、退出码、耗时与最近输出预览；到达 timeout_secs 仍未完成则返回当前进度\
             （running + 最近输出），可再次调用继续等待。",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "run_background 返回的任务 ID"},
                    "timeout_secs": {"type": "integer", "description": "本次等待上限秒数，默认取任务剩余超时时间"},
                    "poll_interval_secs": {"type": "integer", "description": "初始轮询间隔秒数，默认 5，最小 1（之后每轮 ×2，封顶 60）"}
                },
                "required": ["task_id"]
            }),
        ),
        tool(
            "get_task_output",
            "读取后台任务的 stdout/stderr。\n\
             read_mode=head 看开头，tail（默认）看最新进度；max_lines 控制行数（默认 200）。",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "任务 ID"},
                    "read_mode": {"type": "string", "enum": ["head", "tail"], "description": "读取方向，默认 tail"},
                    "max_lines": {"type": "integer", "description": "最多返回行数，默认 200，最大 2000"}
                },
                "required": ["task_id"]
            }),
        ),
        tool(
            "kill_task",
            "终止运行中的后台任务（终止整个进程树，含所有子进程），任务状态置为 killed。",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "要终止的任务 ID"}
                },
                "required": ["task_id"]
            }),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 工具名与定义一一对应，分发表覆盖全部定义（漏注册会直接报「未知工具」）。
    #[test]
    fn dispatch_covers_all_defs() {
        let defs = BuiltinTools::builtin_defs();
        let expected = [
            "read_file",
            "write_file",
            "list_dir",
            "edit_file",
            "search_code",
            "run_command",
            "run_background",
            "wait_task",
            "get_task_output",
            "kill_task",
            "ask_user_question",
        ];
        let names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, expected.to_vec());
    }

    /// 工具专属规则已下沉到 `run_command` 的 description（原「### 工具调用纪律」）。
    #[test]
    fn run_command_描述含写脚本跑脚本规则() {
        let defs = BuiltinTools::builtin_defs();
        let rc = defs
            .iter()
            .find(|d| d.name == "run_command")
            .expect("run_command 定义必须存在");
        for needle in ["反复试错", "临时脚本", "同一轮", "确定性给出"] {
            assert!(
                rc.description.contains(needle),
                "run_command 描述缺少: {needle}"
            );
        }
    }

    #[tokio::test]
    async fn unknown_tool_errors() {
        let t = BuiltinTools::new();
        let ctx = ToolContext::new(".", false);
        let r = t.execute("nope", serde_json::json!({}), &ctx).await;
        assert_eq!(r["ok"], serde_json::json!(false));
        assert!(r["error"].as_str().unwrap().contains("未知工具"));
    }

    /// 注册表：动态注册的工具进入全量定义，且分发给它不报「未知工具」。
    #[tokio::test]
    async fn 动态注册工具可分发且注销后报未知() {
        let t = BuiltinTools::new();
        let def = common::ToolDef {
            name: "probe_dyn".into(),
            description: "注册表验收探针".into(),
            parameters: crate::tools::schema::params_object(&[]),
        };
        t.register_dynamic_tool(def).unwrap();
        assert!(t.registered_defs().iter().any(|d| d.name == "probe_dyn"));
        assert_eq!(t.dynamic_tool_names(), vec!["probe_dyn".to_string()]);
        let ctx = ToolContext::new(".", false);
        let r = t
            .execute("probe_dyn", serde_json::json!({"a": 1}), &ctx)
            .await;
        assert_eq!(r["ok"], serde_json::json!(true));
        assert!(r["output"].as_str().unwrap().contains("动态工具"));
        assert!(t.unregister_dynamic_tool("probe_dyn"));
        let r2 = t.execute("probe_dyn", serde_json::json!({}), &ctx).await;
        assert_eq!(r2["ok"], serde_json::json!(false));
        assert!(r2["error"].as_str().unwrap().contains("未知工具"));
    }

    /// cwd 是带外上下文（`ToolContext`），**不再**从工具参数读取：
    /// 即使 args 里塞了 `cwd` 也一律忽略，执行隔离目录只认 ctx。
    #[tokio::test]
    async fn cwd_来自上下文而非参数() {
        let t = BuiltinTools::new();
        let dir = std::env::temp_dir().join(format!("coder-tool-ctx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ctx.txt"), "from-context").unwrap();
        // ctx 指向真实目录；args 故意伪造一个不存在的 cwd → 必须读 ctx 的目录
        let ctx = ToolContext::new(&dir, false);
        let r = t
            .execute(
                "read_file",
                serde_json::json!({ "path": "ctx.txt", "cwd": "Z:/nope" }),
                &ctx,
            )
            .await;
        assert_eq!(r["ok"], serde_json::json!(true), "cwd 应来自 ctx: {r}");
        assert_eq!(r["output"], serde_json::json!("from-context"));
        // 且 args 里的 cwd 不会被读取：ctx 指向空目录时找不到文件
        let empty =
            std::env::temp_dir().join(format!("coder-tool-ctx-empty-{}", std::process::id()));
        std::fs::create_dir_all(&empty).unwrap();
        let ctx2 = ToolContext::new(&empty, false);
        let r2 = t
            .execute(
                "read_file",
                serde_json::json!({ "path": "ctx.txt", "cwd": dir.to_string_lossy() }),
                &ctx2,
            )
            .await;
        assert_eq!(
            r2["ok"],
            serde_json::json!(false),
            "不应回退读取 args 里的 cwd: {r2}"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }

    // ---------------------------------------------------------------------------
    // 以下集成测试走真实工具链路（真实 spawn pwsh），复现 2026-09-10 评估报告场景
    // ---------------------------------------------------------------------------

    fn tmp_cwd() -> String {
        let dir = std::env::temp_dir().join("coder-tool-e2e");
        std::fs::create_dir_all(&dir).expect("创建临时工作目录");
        dir.to_string_lossy().into_owned()
    }

    /// 便捷构造：测试用 ToolContext（cwd = 临时目录，vision=false）。
    fn tmp_ctx() -> ToolContext {
        ToolContext::new(tmp_cwd(), false)
    }

    /// 从 run_background 的返回文本里提取任务 ID。
    ///
    /// 格式为「任务 ID: t<毫秒>-<序号>」，即「任务 ID:」后的第一个词。
    /// 两处测试都靠它拿 id 去 wait/kill，格式一旦改动必须同步本函数——
    /// 抽成一份避免两处各自解析而其中一处漏改。
    fn task_id_of(out: &str) -> String {
        out.lines()
            .find(|l| l.trim_start().starts_with("任务 ID:"))
            .and_then(|l| {
                l.trim_start()
                    .trim_start_matches("任务 ID:")
                    .split_whitespace()
                    .next()
            })
            .expect("返回应含任务 ID")
            .to_string()
    }

    /// P4：非零退出码返回结构必须携带独立 exit_code 字段，成功时 exit_code=0。
    #[tokio::test]
    async fn run_command_exit_code_field() {
        let t = BuiltinTools::new();
        let ctx = tmp_ctx();
        // 非零退出码：不再依赖 stderr 文本，直接读 exit_code 字段
        let r = t
            .execute(
                "run_command",
                serde_json::json!({ "command": "exit 7" }),
                &ctx,
            )
            .await;
        assert_eq!(r["ok"], serde_json::json!(false));
        assert_eq!(r["exit_code"], serde_json::json!(7));
        assert!(r["duration_ms"].is_number());
        // output 仍保留完整输出（含 Exit code 行，向后兼容文本解析）
        assert!(r["output"]
            .as_str()
            .unwrap_or_default()
            .contains("Exit code: 7"));
        // 成功路径
        let ok = t
            .execute(
                "run_command",
                serde_json::json!({ "command": "Write-Output 'hi'" }),
                &ctx,
            )
            .await;
        assert_eq!(ok["ok"], serde_json::json!(true));
        assert_eq!(ok["exit_code"], serde_json::json!(0));
    }

    /// P5 配套：命令链最后一条语句决定退出码（ok 语义文档化），
    /// 验证「非零子命令 + 后续成功命令」整链退出码为 0（与文档一致的预期行为）。
    #[tokio::test]
    async fn run_command_chain_exit_semantics() {
        let t = BuiltinTools::new();
        let ctx = tmp_ctx();
        let r = t
            .execute(
                "run_command",
                serde_json::json!({ "command": "& cmd /c exit 7; Write-Output 'after'" }),
                &ctx,
            )
            .await;
        // 文档语义：ok 反映整条 shell 命令（pwsh 进程）最终退出码；末尾显式 exit 决定进程退出码
        assert_eq!(
            r["ok"],
            serde_json::json!(true),
            "命令链最终退出码取最后语句"
        );
        assert_eq!(r["exit_code"], serde_json::json!(0));
        assert!(r["output"].as_str().unwrap_or_default().contains("after"));
        // 若末尾是显式非零 exit → ok=false + exit_code=该值
        let r2 = t
            .execute(
                "run_command",
                serde_json::json!({ "command": "Write-Output 'x'; exit 3" }),
                &ctx,
            )
            .await;
        assert_eq!(r2["ok"], serde_json::json!(false));
        assert_eq!(r2["exit_code"], serde_json::json!(3));
    }

    /// P7：命令超时后，超时前已产生的 stdout 必须保留（不再吞输出）。
    #[tokio::test]
    async fn run_command_timeout_keeps_partial_output() {
        let t = BuiltinTools::new();
        let ctx = tmp_ctx();
        let r = t.execute(
            "run_command",
            serde_json::json!({
                "command": "for($i=1; $i -le 20; $i++){ [Console]::Out.WriteLine(\"$i\"); Start-Sleep -Milliseconds 200 }; [Console]::Out.WriteLine(\"end\")",
                "timeout_secs": 2,
            }),
            &ctx,
        ).await;
        let out = r["output"].as_str().unwrap_or_default();
        assert!(!r["ok"].as_bool().unwrap_or(true), "超时应 ok=false");
        assert!(out.contains("命令超时"), "应标记超时: {out}");
        // 超时（2s）前应已输出约 1..10 行；至少 1、2 两行必须保留
        assert!(
            out.starts_with("1\r") || out.starts_with("1\n"),
            "超时前部分输出必须保留: {out}"
        );
        assert!(out.contains('2'), "至少前两行应出现: {out}");
        assert!(!out.contains("end"), "不应执行到最后一行: {out}");
    }

    /// P9：截断提示携带总行数/总字节数/保留头尾行数/落盘路径。
    #[tokio::test]
    async fn run_command_truncation_notice_detailed() {
        let t = BuiltinTools::new();
        let ctx = tmp_ctx();
        let r = t.execute(
            "run_command",
            serde_json::json!({ "command": "for($i=0; $i -lt 5000; $i++){ [Console]::Out.WriteLine(\"line$i\") }" }),
            &ctx,
        ).await;
        let out = r["output"].as_str().unwrap_or_default();
        assert!(out.contains("共 5000 行"), "截断提示应含总行数");
        assert!(
            out.contains("保留头 1000 行 + 尾 1000 行"),
            "应说明保留头尾行数"
        );
        assert!(out.contains("全量输出已保存"), "应给出落盘路径");
        assert!(out.contains("line0"), "头部应保留");
        assert!(out.contains("line4999"), "尾部应保留");
    }

    /// 后台任务生命周期（P8 文档配套验证：wait_task 等待真实后台任务完成）。
    #[tokio::test]
    async fn background_task_lifecycle() {
        let t = BuiltinTools::new();
        let ctx = tmp_ctx();
        let r = t
            .execute(
                "run_background",
                serde_json::json!({ "command": "Write-Output 'bg-done'" }),
                &ctx,
            )
            .await;
        let out = r["output"].as_str().unwrap_or_default();
        let id = task_id_of(out);
        let w = t
            .execute(
                "wait_task",
                serde_json::json!({ "task_id": id, "timeout_secs": 15 }),
                &ctx,
            )
            .await;
        let wout = w["output"].as_str().unwrap_or_default();
        assert!(wout.contains("completed"), "后台任务应完成: {wout}");
        assert!(wout.contains("bg-done"), "应包含输出预览: {wout}");
        assert!(wout.contains("退出码:"), "应给出退出码字段: {wout}");
    }

    /// 回归护栏（停止按钮无效）：`wait_task` 必须能被取消信号**立即**打断。
    ///
    /// 旧实现是纯 `sleep` 轮询、完全不感知取消，等待上限又是 24 小时：用户点停止后
    /// 信号虽已发出却无人在等，agent 一直卡在工具 `.await` 上，表现为「停止无效、
    /// 无法终止」。这里用一个长跑后台任务（60s）验证：取消后应在数百毫秒内返回，
    /// 且结果明确说明「等待已中止、后台任务仍在运行」。
    #[tokio::test]
    async fn wait_task_可被取消立即打断() {
        let t = BuiltinTools::new();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let ctx = tmp_ctx().with_cancel(cancel_rx);
        // 后台任务睡 60s：远长于本测试允许的取消响应时间
        let r = t
            .execute(
                "run_background",
                serde_json::json!({
                    "command": "Start-Sleep -Seconds 60; Write-Output 'never'",
                    "timeout_secs": 120
                }),
                &ctx,
            )
            .await;
        let out = r["output"].as_str().unwrap_or_default();
        let id = task_id_of(out);

        // 100ms 后发出取消，然后等待 wait_task（上限 30s，若不可取消会一直等到任务结束）
        let t2 = std::sync::Arc::new(t);
        let t3 = t2.clone();
        let waiter = tokio::spawn(async move {
            t3.execute(
                "wait_task",
                serde_json::json!({ "task_id": id, "timeout_secs": 30 }),
                &ctx,
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let started = std::time::Instant::now();
        cancel_tx.send(true).unwrap();

        let res = tokio::time::timeout(std::time::Duration::from_secs(10), waiter)
            .await
            .expect("取消后 wait_task 必须及时返回（旧实现会一直等到任务结束）")
            .expect("任务不应 panic");
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "取消后应在数秒内返回，实际 {elapsed:?}"
        );
        let wout = res["output"].as_str().unwrap_or_default();
        assert!(wout.contains("等待已中止"), "应明确说明等待被取消: {wout}");
        assert!(
            wout.contains("仍在运行"),
            "应说明后台任务未被终止（取消的是等待，不是用户的任务）: {wout}"
        );
    }
}
