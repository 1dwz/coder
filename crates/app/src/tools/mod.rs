//! 内置工具集与装配：文件 / 编辑 / 检索 / 命令 / 任务 / AHK 语言服务，直接编译进主程序。
//!
//! - [`BuiltinTools`]：持有 Shell 探测结果与后台任务管理器，注册进 AppState；
//! - `all_defs()`：全部工具定义（LLM 请求体 tools + 系统提示词工具清单共用）；
//! - `execute()`：统一分发，**执行上下文**（cwd / vision）经 [`ToolContext`] 带外传入，
//!   不进入工具参数 args——外部 MCP 工具因此天然不会收到私有键（见 [`ToolContext`] 文档）。

pub mod ahk_lsp;
pub mod edit;
pub mod exec;
pub mod fs;
/// 工具输出上限的统一记账处（截断提示 = 可执行的续读指令），见模块文档。
pub mod limit;
/// `mcp_reconnect` 的工具定义（工具层是它的家，见模块文档）。
pub mod mcp_reconnect;
pub mod presentation;
pub mod registry;
pub mod search;
pub mod shell;
/// 装不下的工具结果落盘（超预算的原文写临时文件，模型按路径回读）。
pub mod spill;
pub mod tasks;
/// Tavily 网络能力（8 个内置工具）：搜索 / 提取 / 爬取 / 站点地图 / 深度研究 / 用量 / 反馈 / 密钥池状态。
pub mod tavily;

/// 工具集合装配（条件性追加 / 下发闸门）：编排层职责，认识每个工具定义所在的模块。
pub(crate) mod assembly;
/// 跨 run 的工具 schema 缓存与两道进缓存前的闸门。
pub(crate) mod catalog;
/// 工具能力门禁（工作区只读回退）：装配期与执行期共用的**唯一**判据。
pub(crate) mod pipeline;
/// 协议工具名单（`finish_task` / `todo_write`）：动态注册不得顶掉它们。
pub(crate) mod protocol;
/// 工具参数 schema DSL：纯 JSON 构造，供工具定义与插件注册共用。
pub(crate) mod schema;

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
    /// 为什么放进 ToolContext：长时工具（`background_wait` 最长可等 24 小时）必须能在用户点
    /// 「停止」时**立刻**返回，否则 agent 循环会一直卡在工具 `.await` 上——循环边界的
    /// 取消检查（`agent.rs` 每条工具调用之前）根本没有机会被求值。信号经带外通道传入，
    /// 与工具参数 args 完全无关，外部 MCP / 插件工具拿不到它（也不该拿到）。
    pub cancel: Option<tokio::sync::watch::Receiver<bool>>,
    /// 交互式工具（`ask_user_question`）的投递通道：**只有存在交互界面的执行环境**才有。
    ///
    /// 语义上这是「本工具调用可以被人在界面上作答」这一能力，而不是「有哪些工具可用」：
    /// - 主会话（用户正开着页面）→ `Some(handle)`，`ask_user_question` 才能登记等待；
    /// - 无界面执行环境 → `None`（没有独立的提问通道）；
    /// - 无 run 上下文（单测 / 直接调用）→ `None`。
    ///
    /// 用 `None` 而不是「等超时」表达「没有界面」：让工具**立刻**如实拒绝并给出替代做法，
    /// 而不是让 agent 空等到超时。判据在 `agent::execute_tool_round`（唯一构造点）。
    pub ask: Option<crate::engine::ask::AskHandle>,
    /// `ask_user_question` 的等待上限（秒）。
    ///
    /// 取值来自设置 `ask_timeout_secs`，由唯一构造点 `agent::execute_tool_round`
    /// 每工具轮写一次（解析唯一实现在 [`crate::engine::ask::setting_ask_timeout`]）。
    /// 默认 [`crate::engine::ask::ANSWER_TIMEOUT_SECS`]：测试与无 run 上下文直接拿到的行为与历史一致。
    pub ask_timeout_secs: u64,
    /// 当前 run 所属的会话 id（`None` = 无 run 上下文，如单元测试 / 直接调用）。
    ///
    /// 为什么放进 ToolContext：后台任务（`background_run`）需要**记住自己属于哪个会话**，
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
    /// 本会话的**子代理层级**：`0` = 主会话（可派子代理），`1` = 子代理会话（不可再派）。
    ///
    /// 为什么放在带外上下文：它不是「模型该提供的调用参数」，而是一个由会话归属决定的
    /// 宿主事实（`sessions.parent_session_id` 非空即子代理）。放进 args 会让模型能自称是
    /// 主会话从而绕过深度上限，也会被外部 MCP / 插件工具原样收到。
    ///
    /// 取值来自唯一构造点 `agent::execute_tool_round`（按会话查库一次），判据只在
    /// `subagent::MAX_DEPTH` 一处。
    pub subagent_depth: u8,
}

impl ToolContext {
    pub fn new(cwd: impl Into<PathBuf>, vision: bool) -> Self {
        Self {
            cwd: cwd.into(),
            vision,
            cancel: None,
            ask: None,
            ask_timeout_secs: crate::engine::ask::ANSWER_TIMEOUT_SECS,
            session_id: None,
            run_id: None,
            subagent_depth: 0,
        }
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
    /// 语义与调用点见字段文档；无 run 上下文不得调用它。
    pub fn with_ask(mut self, ask: crate::engine::ask::AskHandle) -> Self {
        self.ask = Some(ask);
        self
    }

    /// 写入 `ask_user_question` 的等待上限（链式，唯一构造点每工具轮调用一次）。
    pub fn with_ask_timeout(mut self, secs: u64) -> Self {
        self.ask_timeout_secs = secs;
        self
    }

    /// 写入本会话的子代理层级（链式，唯一构造点每工具轮调用一次）。
    pub fn with_subagent_depth(mut self, depth: u8) -> Self {
        self.subagent_depth = depth;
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
/// + 用户提问注册表（跨请求共享，见 [`crate::engine::ask`]）。
pub struct BuiltinTools {
    sh: Arc<ShellInfo>,
    tm: Arc<TaskManager>,
    ask: Arc<crate::engine::ask::AskRegistry>,
    /// 工具注册表：内置定义装配一次，动态工具可运行期增删（见 [`registry`]）。
    registry: registry::ToolRegistry,
}

impl BuiltinTools {
    pub fn new() -> Self {
        let sh = shell::detect();
        tracing::info!("使用 shell: {} ({})", sh.name, sh.program.display());
        let registry = registry::ToolRegistry::new(Self::builtin_defs_for(&sh));
        Self {
            sh: Arc::new(sh),
            tm: Arc::new(TaskManager::new()),
            ask: crate::engine::ask::AskRegistry::new(),
            registry,
        }
    }

    /// 进程启动时实测的 shell 事实（`run_command` / `background_run` 用的就是它）。
    ///
    /// 环境段的 `<env shell="…">` 属性与命令执行口径必须读它，不得在提示词侧写死。
    pub fn shell_info(&self) -> &crate::tools::shell::ShellInfo {
        &self.sh
    }

    /// 用户提问注册表。
    ///
    /// 挂在工具集上而不是 `AppState` 上：提问的**唯一**产生者是内置工具
    /// （`ask::execute` 经 `ToolContext` 拿到句柄），唯一消费者是回答端点；
    /// 挂在工具集上使「工具注册的通道」与「路由投递的通道」是同一个对象，
    /// 不存在两处各持一份、互相收不到对方信号的中间态。
    pub fn ask_registry(&self) -> &Arc<crate::engine::ask::AskRegistry> {
        &self.ask
    }

    /// 启动时装配的内置工具定义（**不含**动态注册工具）。
    ///
    /// 生产调用方：[`Self::new`]（建注册表）与 [`Self::builtin_tool_names`]（外部工具影子检测）。
    ///
    /// 这里只放**恒可用**的内置工具；条件性追加项（`use_skill` / `use_command` /
    /// 目标工具）由 `tools::assembly` 按运行时判据追加。
    fn builtin_defs() -> Vec<crate::contracts::ToolDef> {
        Self::builtin_defs_for(&shell::detect())
    }

    /// 按给定实测 shell 装配内置工具定义（`new()` 用它保证工具描述与 `self.sh` 同源）。
    fn builtin_defs_for(sh: &ShellInfo) -> Vec<crate::contracts::ToolDef> {
        fs::defs()
            .into_iter()
            .chain(std::iter::once(edit::def()))
            .chain(std::iter::once(search::def()))
            .chain(std::iter::once(ahk_lsp::def()))
            .chain(shell_defs(sh))
            .chain(std::iter::once(crate::engine::ask::tool_def_def()))
            .chain(tavily::defs())
            .collect()
    }

    /// 注册表全量定义（内置 + 动态）。装配下发给模型的集合从它取。
    pub fn registered_defs(&self) -> Vec<crate::contracts::ToolDef> {
        self.registry.all_defs()
    }

    /// 运行期注册一个动态工具（管理端点专用）。
    pub fn register_dynamic_tool(&self, def: crate::contracts::ToolDef) -> Result<(), String> {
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

    /// 工具状态（前端展示）：全部工具均为内置（无外部进程）。
    /// 是否可用由**工作区只读回退**决定（见 [`crate::tools::pipeline::Pipeline`]）。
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
    pub fn task_snapshots(
        &self,
        status: Option<&str>,
        limit: usize,
        session_id: Option<&str>,
    ) -> Vec<serde_json::Value> {
        self.tm.list_snapshots(status, limit, session_id)
    }

    /// 按会话过滤的后台任务规模 `(总数, 运行中数)`；`None` = 全部。
    pub fn task_stats_for(&self, session_id: Option<&str>) -> (usize, usize) {
        self.tm.stats_for(session_id)
    }

    /// 某后台任务是否仍在运行且属于该会话（Goal `update_goal(status="waiting")` 的判据）。
    ///
    /// 只认真实任务表：任务不存在 / 已终态 / 属于别的会话都返回 false——让模型「等」一个
    /// 不存在或已经结束的任务，等于把 Goal 悬空在一个永远不会到的通知上。
    pub fn is_background_task_running(&self, task_id: &str, session_id: &str) -> bool {
        let Some(task) = self.tm.get(task_id) else {
            return false;
        };
        if task.session_id.as_deref() != Some(session_id) {
            return false;
        }
        let inner = task
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.is_active()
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

    /// 登记后台任务终态回调（**装配单点**：`boot.rs::bootstrap` 调一次）。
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
    /// 所有结果统一附带 `duration_ms`（执行耗时，毫秒）；超预算的结果另带 `stored`（完整原文路径）。
    ///
    /// 这里就是内置工具的**统一裁剪点**：`dispatch` 之上的这一层把结果交给
    /// [`crate::tools::limit::fit_result`]（头 2000 行 / 50KB，超预算落盘）。
    /// 所有内置工具都走这里，因此没有哪个工具需要自己再封一道。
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
        // **入参先还原**：模型手里只有虚拟标识（`crate::security::tokens`），落盘 / 执行之前必须换回真实
        // token——否则它写进文件、拼进命令的就是一串假的标识，而工具会「成功地」做错事。
        // 放在 `execute` 的理由与下面的遮蔽相同：这是全部内置工具调用的唯一漏斗。
        let mut args = args;
        crate::security::tokens::restore_json_in_place(&mut args);
        let mut resp = self.dispatch(tool, &args, ctx).await;
        // 写 AHK 脚本之后**自动**跑一次静态诊断，把结果接在同一条工具结果后面。
        //
        // 位置选在这里的理由：`execute` 是全部内置工具调用的唯一漏斗（手动工具、子代理、
        // 任何调用方都经过它），因此「改了 .ahk 就一定有诊断」是一个结构性保证，
        // 而不是「模型记得调 ahk_diagnostics」这种靠自觉的约定。判据与文案住 `ahk_lsp`。
        if matches!(tool, "write_file" | "edit_file") {
            ahk_lsp::after_write(ctx, tool, &args, &mut resp).await;
        }
        // **出参再遮蔽**：结果要交给模型、落库、渲染成工具卡，三处同源，所以就地换
        // （`output` / `error` 里可能是文件正文、命令回显、diff 预览——真实 token 都不该出现）。
        // 放在本层而不是各工具实现里：这是唯一漏斗，谁都不用记得自己做一遍。
        crate::security::tokens::scrub_response(&mut resp);
        // 落盘副本（`run_command` 超长 stdout 的全文、本层裁剪落的那份）同样要洗：
        // 文件留在临时目录里，模型还能用 `read_file` 回读——磁盘上那份不该比结果多出东西。
        if let Some(path) = resp.stored.as_deref() {
            crate::security::tokens::scrub_spill_file(path);
        }
        resp.duration_ms = Some(started.elapsed().as_millis() as u64);
        results_to_json(resp, tool)
    }

    async fn dispatch(
        &self,
        tool: &str,
        args: &serde_json::Value,
        ctx: &ToolContext,
    ) -> crate::contracts::ExecuteResponse {
        // cwd 走带外上下文（不再从 args 提取）：内置工具的执行隔离目录由 agent 循环注入 ctx，
        // 与模型提供的调用参数彻底解耦（旧实现 `args.get("cwd")` 是私有键污染工具参数的根源）。
        let cwd = ctx.cwd().to_path_buf();
        match tool {
            "read_file" => fs::read_file(ctx, args).await,
            "write_file" => fs::write_file(&cwd, args).await,
            "edit_file" => edit::run(&cwd, args).await,
            "list_dir" => fs::list_dir(&cwd, args).await,
            "search_code" => search::run(ctx, args).await,
            ahk_lsp::TOOL_NAME => ahk_lsp::run(ctx, args).await,
            "run_command" => exec::run_command(cwd, args, &self.sh).await,
            "background_run" => tasks::background_run(&self.tm, &self.sh, cwd, args, ctx).await,
            "background_wait" => tasks::background_wait(&self.tm, args, ctx).await,
            "background_output" => tasks::background_output(&self.tm, args).await,
            "background_kill" => tasks::background_kill(&self.tm, args).await,
            // Tavily 网络能力（8 个工具，名字与定义同源 `tavily::TOOL_NAMES`）。
            name if tavily::is_tool(name) => tavily::run(name, args, ctx).await,
            // 交互式工具：会一直等到用户作答（或超时/取消）。
            // 时限取自 `ctx.ask_timeout_secs`——由唯一构造点按设置 `ask_timeout_secs` 写入
            // （见 `ask::setting_ask_timeout`）。这里读 ctx 而不是直接读常量：
            // 同一工具在不同上下文里可能用不同时限，而「当前是哪种上下文」只有
            // 构造 ToolContext 的 agent 循环知道。
            crate::engine::ask::TOOL_NAME => {
                crate::engine::ask::execute(
                    ctx.ask.as_ref(),
                    args,
                    std::time::Duration::from_secs(ctx.ask_timeout_secs),
                )
                .await
            }
            other => {
                // 需要 `SharedState` 的工具（命令 / 待办 / 收尾 / 目标）不在这个 match 里，
                // 由 agent 层的工具轮先行分流——`dispatch` 的签名里没有 `SharedState`。
                // 动态注册工具：注册表里有名字但没有绑定执行体，返回一个**诚实**的 stub
                // 结果（说明它已注册但未绑定实现），而不是「未知工具」——否则管理端点
                // 注册的工具会永远报未知，注册表就只是个装饰。
                if self.is_dynamic_tool(other) {
                    crate::contracts::ExecuteResponse::ok(format!(
                        "动态工具 {other} 已执行（未绑定执行体）：{}",
                        serde_json::to_string(args).unwrap_or_default()
                    ))
                } else {
                    crate::contracts::ExecuteResponse::err(format!("未知工具: {other}"))
                }
            }
        }
    }
}

/// 把一次工具执行的结果转成交给模型 / 落库的 JSON。
///
/// 这是 `duration_ms` / `exit_code` / `encoding` / `bom` / `images` 的**唯一装配处**，
/// 也是超预算裁剪的唯一入口（[`crate::tools::limit::fit_result`]）。
///
/// 裁剪放在**转 JSON 之后**：`output` 字段里装的是人读的正文，`ok` / `error` /
/// 其余键是判定所需的结构化信息——按字段名切「output」比按字节切整串安全得多
/// （旧实现切整串，会把 `{"ok":false,"err…` 切成半截 JSON，模型连成败都读不出来）。
///
/// `pub(crate)`：重启恢复要落一条「提问的真实结果」工具行（`agent::ask_resume`），
/// 它必须与正常路径**逐字节同形**——形状分叉的后果是模型读得懂一种、读不懂另一种。
pub(crate) fn results_to_json(
    resp: crate::contracts::ExecuteResponse,
    tool: &str,
) -> serde_json::Value {
    let mut v = if resp.ok {
        serde_json::json!({ "ok": true, "output": resp.output.unwrap_or_default() })
    } else if let Some(err) = resp.error {
        // 未执行类失败（参数错误/启动失败等）：error 说明原因
        serde_json::json!({ "ok": false, "error": err, "output": resp.output })
    } else {
        // 非零退出码 / 超时：output 携带完整输出（含 Exit code / 超时说明），不再填 error 噪音
        serde_json::json!({ "ok": false, "output": resp.output })
    };
    let Some(obj) = v.as_object_mut() else {
        return v;
    };
    if let Some(d) = resp.duration_ms {
        obj.insert("duration_ms".into(), d.into());
    }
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
    // **图片不走文本裁剪**：它是 base64，按「行 + 字节」切一刀就是一张坏图。
    if !resp.images.is_empty() {
        obj.insert(
            "images".into(),
            serde_json::to_value(&resp.images).unwrap_or_default(),
        );
    }
    // 落盘路径的两个来源，按优先级：
    //
    // 1. 工具自己在 `ExecuteResponse::stored` 里给的（`run_command` 超长 stdout 的完整输出）；
    // 2. 下面这次裁剪刚落盘的那份。
    //
    // **口径必须同源**：`stored` 指向的文件必须能被某一处的回收判据认领。工具自报的那份由
    // `exec::cleanup_spill_dir`（`out-*.txt`）回收，裁剪落的这份由
    // `spill::cleanup_tool_outputs`（`tool-*.txt`）回收——两个目录、两个前缀、两条回收，
    // 任一错位就是「一类文件永不回收」，而磁盘增长没有任何界面读数能发现它。
    let tool_spilled = resp.stored.is_some();
    let mut stored = resp.stored;
    if let Some(p) = stored.take() {
        // 同源校验：`stored` 指向的文件必须真的会被某条回收认领（`spill::is_reclaimable`）。
        // 不匹配时**不静默丢掉路径**（模型还需要它），但要在日志里点名——否则症状是
        // 「磁盘慢慢变大」，而界面、健康端点、日志全都正常，没人会想到是这里。
        if !crate::tools::spill::is_reclaimable(&p) {
            tracing::warn!(
                tool,
                stored = %p,
                "工具结果的落盘路径不在任何回收判据的范围内（该文件不会被回收）"
            );
        }
        obj.insert("stored".into(), p.into());
    }
    // **不二次裁**的两种情形（判据与 agent 层同一套，见 `agent::tool_names::truncates_itself`）：
    //
    // 1. `truncates_itself`：读取类工具已按语义裁过、自带续读参数。再按「行数 + 字节」从
    //    头部切一刀只会留下半截行，并把它的 256 KiB 上限悄悄降成 50 KiB（与那处的文档矛盾）。
    // 2. `tool_spilled`：工具**已经**给出了完整副本，并附了自己的截断说明。它的截断方向是
    //    按语义定的——`run_command` 刻意保「头 1000 + 尾 1000」，因为报错与最终结论在尾部；
    //    这一层只会保头，二次裁会把尾部那半段**正好切掉**（实测：`FINAL_ERROR_MARKER` 消失）。
    let self_bounded = tool_spilled || limit::self_truncating(tool);
    // **一个字段一个字段地裁**（`output` 与 `error` 都要裁）。
    //
    // 旧实现只看 `output`（2026-12 审查 P1）：而 `ExecuteResponse::err` 把正文放进 `error`，
    // 于是 `edit_file` 一条「`old_string` 200 KB 没命中」的失败能把整段原文铺进上下文，
    // 而它在 `self_truncating` 白名单里被放行的理由是「diff 预览按行裁剪」——那句话
    // 只对 `output` 成立。现在统一预算对两个字段一视同仁；条目落盘后模型可回读全文。
    let fit_field = |obj: &mut serde_json::Map<String, serde_json::Value>, field: &str| {
        let Some(raw) = obj.get(field).and_then(|o| o.as_str()).map(str::to_string) else {
            return;
        };
        if raw.is_empty() {
            return;
        }
        // 外层 JSON 已占的字节要先扣掉：裁剪是把摘要**塞回这个外层**的，
        // 不扣就是在预算之外再加一项（`Wire` 文档里有完整理由）。
        let without = serde_json::to_string(&*obj)
            .map(|s| s.len().saturating_sub(limit::wire_bytes(&raw)))
            .unwrap_or(0);
        let f = limit::fit_result(
            &raw,
            tool,
            Some("start_line"),
            limit::Wire::JsonValue { prefix: without },
        );
        // 条件必须包含 `f.stored.is_some()`：落盘成功但摘要文本恰好等于原文（例如原文
        // 只有一行且被行数预算判超）时，字段里那个路径是模型回读全文的**唯一**依据。
        if f.stored.is_some() || f.text != raw {
            if let Some(p) = &f.stored {
                obj.insert("stored".into(), p.clone().into());
            }
            obj.insert(field.to_string(), f.text.into());
        }
    };
    if !self_bounded {
        fit_field(obj, "output");
        fit_field(obj, "error");
    }
    v
}

/// `run_command` 的 shell 语法提示段：按进程实测的 shell 生成，不写死平台。
fn run_command_syntax(sh: &ShellInfo) -> String {
    let key = sh.key();
    let flag = sh.flag;
    if sh.is_powershell {
        format!(
            "PowerShell 语法：命令由 {key} {flag} 直接执行（argv 直传，无中间 shell），禁止嵌套 powershell / pwsh -NoProfile -Command 包装（跑仓库脚本用 pwsh -File 脚本文件 不在此列）——外层会把双引号内的 $ 变量先插值成空；含 $ 的字符串用单引号（如 '$f'、'$env:VAR'），字符串内需引号时用反引号转义，不要用反斜杠。再嵌一层别的 shell（adb shell / ssh / su -c）时，不要把含 $、引号、管道的脚本直接传进去（会被外层先展开）：先写成本地脚本文件 → 推过去 → 再 sh 文件 执行。"
        )
    } else if key == "cmd" {
        format!(
            "cmd 语法：命令由 {key} {flag} 直接执行（argv 直传，无中间 shell）；不要嵌套 shell 包装；%变量% 按 cmd 规则。"
        )
    } else if key == "bash" {
        format!(
            "bash 语法：命令由 {key} {flag} 直接执行（argv 直传，无中间 shell）；不要嵌套别的 shell 包装；含 $ 的字符串用单引号。"
        )
    } else {
        format!(
            "命令行由当前实测 shell（{key}）直接执行（argv 直传，无中间 shell）；语法与引号规则见环境段的实测 shell 行。"
        )
    }
}

/// `run_command` 描述里「失败即报错」的写法：按实测 shell 给对应语法。
fn run_command_fail_hint(sh: &ShellInfo) -> &'static str {
    if sh.is_powershell {
        "需要任一子命令失败即报错时请在命令内使用 $ErrorActionPreference='Stop' 或在末尾显式 exit $LASTEXITCODE"
    } else if sh.key() == "cmd" {
        "需要任一子命令失败即报错时用 && 串联或用 if errorlevel 判定"
    } else {
        "需要任一子命令失败即报错时用 set -e 或 && 串联"
    }
}

fn shell_defs(sh: &ShellInfo) -> Vec<crate::contracts::ToolDef> {
    fn tool(name: &str, desc: &str, params: serde_json::Value) -> crate::contracts::ToolDef {
        crate::contracts::ToolDef {
            name: name.into(),
            description: desc.into(),
            parameters: params,
        }
    }
    let shell_key = sh.key();
    let fail_hint = run_command_fail_hint(sh);
    let syntax = run_command_syntax(sh);
    // 字节预算预览只给多少 KB（与 `exec::PREVIEW_BYTES` 同源；描述里的数字靠
    // `工具描述里的数字与常量一致` 守住）。
    let preview_kb = crate::tools::exec::PREVIEW_BYTES / 1024;
    let run_command_desc = format!(
        "在工作目录中同步执行一条命令。\n\
         返回字段：ok 反映整条 shell 命令（{shell_key} 进程）的最终退出码——命令链（分号分隔）取最后一条语句的退出码，\
         {fail_hint}。\n\
         exit_code 直接给出退出码（整数；命令超时/被终止时无该字段）；output 恒携带完整输出\
         （stdout 与 stderr 分段，--- stdout --- / --- stderr --- 标记来源；非零退出码额外附 Exit code 行）；\
         duration_ms 为执行耗时（毫秒）。\n\
         执行特性只有这三条，**没有别的守护**——不要假设命令会被拦下来：\n\
         • 看门狗超时：默认 60s，最大 300s，超时自动终止整个进程树（超时前已产生的输出会保留；\
           但子进程自己 stdout 缓冲、被杀时还没刷出的部分拿不到——需要实时输出请用 background_run）\n\
         • 进程树随命令结束一并回收（Job Object）：命令里拉起的常驻守护（如 adb server）不会跨调用活着\n\
         • 输出截断：超过 2000 行时保留头尾各 1000 行；再超 50KB 时**只保留尾部 {preview_kb}KB 预览**（报错与最终结论在最后一行，砍头不砍尾）。提示含总行数/字节数、保留行数与触发阈值，\
           全量输出落盘并在结果的 stored 字段给出路径，按路径用 read_file + start_line/end_line 分段读（预览只有 {preview_kb}KB，要更多按 stored 读）\n\
         • ANSI 颜色转义会被剥掉，命令带的控制序列不进入结果\n\
         stdin 支持：命令需要输入时用 input 参数，如 {{\"command\":\"grep ERROR\",\"input\":\"a\\nERROR b\\nc\"}}\n\
         需要反复试错、多步编排或超过一行的命令：先用 write_file 落一个临时脚本（路径要确定性给出），再在同一轮调用本工具执行——写脚本与跑脚本必须放在同一轮发出，不得拆成两轮往返。\n\
         **本工具是同步前台命令：会一直阻塞到进程退出或看门狗超时**。常驻、不会自己退出的进程（dev server / watch / serve / 任何服务）必须改用 background_run——用本工具跑它只会白等超时再被杀掉整棵进程树。\n\
         预计超过 5 分钟的长任务也改用 background_run（用法见该工具说明）。\n\
         **顺手给 description**：一句话说明这条命令在做什么（15~40 字），它会成为命令卡折叠态的标题，用户回看时不用读完整条命令。只在命令较长或意图不明显时写；`ls` 这种一目了然的可省略。\n\
         {syntax}"
    );
    vec![
        tool(
            "run_command",
            &run_command_desc,
            serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "要执行的命令行"},
                    "description": {"type": "string", "description": "**一句话说明这条命令在做什么**（人读，15~40 字）。会显示在对话流的命令卡折叠态里，替代冗长的命令原文——用户在回看时靠它判断「这步在干什么」。省略时卡片显示命令本身。"},
                    "timeout_secs": {"type": "integer", "description": "超时秒数，默认 60，最大 300"},
                    "input": {"type": "string", "description": "可选：写入命令 stdin 的内容（命令从标准输入读取数据时使用）"},
                    "env": {"type": "object", "description": "可选：附加环境变量，如 {\"RUST_LOG\":\"debug\"}"}
                },
                "required": ["command"]
            }),
        ),
        tool(
            "background_run",
            "在后台异步执行命令，立即返回 task_id。\n\
             **启动后就继续推进其它能做的工作，不要立刻 background_wait 空等**——\
             没人在等它时，任务结束（成功、失败或超时）会自动把结果作为一条消息送进会话（会话空闲时自动开新轮）。\n\
             只有后续步骤确实依赖它的输出时，才 background_wait(task_id) 等它\
             **长任务一次等到终态**：构建 / 测试 / 下载等已知会跑很久的任务，background_wait 直接传 timeout_secs=0（等到任务结束，上限为该任务剩余执行时限）或显式预计秒数（如 600–900）——不要用默认 120 秒对同一 task_id 反复轮询（每次重等都是一轮完整 LLM 请求）。\n\
             平时用 background_output 看最新进度，background_kill 提前终止（整个进程树）。\n\
             默认超时 1 小时，最大 24 小时，超时自动终止整个进程树。\n\
             **任务只存在进程内存里**：服务重启/看门狗重启后 task_id 全部失效，\
             旧 id 会报「任务不存在」。此时不要重试旧 id——重新 background_run 起一个新任务。",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "要在后台执行的命令行"},
                    "description": {"type": "string", "description": "**一句话说明这条命令在做什么**（人读，15~40 字）。会显示在对话流的命令卡折叠态里，替代冗长的命令原文。省略时卡片显示命令本身。"},
                    "timeout_secs": {"type": "integer", "description": "任务超时秒数，默认 3600（1 小时），最大 86400（24 小时）"},
                    "input": {"type": "string", "description": "可选：写入命令 stdin 的内容"},
                    "env": {"type": "object", "description": "可选：附加环境变量"}
                },
                "required": ["command"]
            }),
        ),
        tool(
            "background_wait",
            "等后台任务完成（**有界等待**，不是一直等到底）。\n\
             **只在后续步骤确实依赖它的输出时才调用**——不依赖就别空等，先去做别的：\n\
             没人在等时，任务结束会自动把结果送进会话（会话空闲时自动开新轮）。\n\
             默认只等 120 秒：任务在窗口内结束 → 返回终态、退出码、耗时与输出预览；\n\
             没结束 → 返回当前进展与**输出增长读数**，并把控制权交回给你（**那是进展读数，不是失败**）——\n\
             **长任务（构建 / 测试 / 下载）一次等到终态**：传 timeout_secs=0（等到任务结束，上限为该任务剩余执行时限，最长 86400）或显式预计秒数（如 600–900）——不要用默认 120 秒对同一个 task_id 反复轮询：每重等一次 = 多一轮完整 LLM 请求；超时后不要立刻重调 background_wait，先看增长读数或 background_output，去做别的，或结束本轮等自动回注。\n\
             要等更久就**显式**传 timeout_secs（最大 86400）；\n\
             传 timeout_secs=0 表示等到任务终态（上限为该任务剩余执行时限）。\n\
             超时回执里的「增长 N 字节」与「**没有增长**」是判断「在干活」与「挂死」的唯一依据：\n\
             在涨说明在干活，长时间没有增长才考虑 background_kill。\n\
             轮询采用指数退避：初始 poll_interval_secs（默认 5s，最小 1s），每轮采样后翻倍至 60s 封顶。\n\
             **等到了就不会再另外通知**：终态由本次工具调用返回，不会再把你叫回来一遍——\n\
             任务已完成就接着干，不要重发 background_wait 求同一份结果。\n\
             **任务只存在进程内存里**：重启后旧 task_id 会报「任务不存在」，\n\
             报错里会列出当前内存中还活着的任务；都不合适就重新 background_run。",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "background_run 返回的任务 ID"},
                    "timeout_secs": {"type": "integer", "description": "本次等待上限秒数：默认 120；传 0 = 等到任务结束（上限为该任务剩余执行时限，最长 86400）；其余值按 1..86400 夹取"},
                    "poll_interval_secs": {"type": "integer", "description": "初始轮询间隔秒数，默认 5，最小 1（之后每轮 ×2，封顶 60）"}
                },
                "required": ["task_id"]
            }),
        ),
        tool(
            "background_output",
            "读取后台任务的 stdout/stderr。\n\
             read_mode=head 看开头，tail（默认）看最新进度；max_lines 控制行数（默认 200）。\n\
             两侧各自按「行数 + 字节」两条预算裁切（单侧 64KB）：代码先到时就**不会**建议调大 max_lines——\
             那没用，该按行读文件或让任务分段输出。回执里会说清是谁先到的。\n\
             **任务只存在进程内存里**：重启后旧 task_id 报「任务不存在」，要重新 background_run。",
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
            "background_kill",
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
mod tests;

#[cfg(test)]
mod desc_tests;
