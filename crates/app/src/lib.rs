//! coder 的库根：全部模块住在这里，`main.rs` 只是调用 [`run`] 的薄壳。
//!
//! 为什么要有 lib：60+ 个 `#[cfg(test)] mod tests` 与产品代码同属一个编译单元。bin 作为
//! crate 根时它们只能以 `cargo test --bins` 执行；拆出 lib 后 `cargo test -p app --lib`
//! 是语义正确的单测入口。
//!
//! **这不减少重编量**：35k 行测试仍随产品代码一起过 `cfg(test)`，改一行产品代码依旧要让
//! 整个 lib-test 单元过期。提速靠 `[profile.test] debug = 1` 与「内层循环只跑筛选用例」，
//! 不靠这次拆分——别把两件事混成一条因果。
//!
//! 启动流程与参数分流见 [`boot::run`] 的文档。

mod agent;
mod ask;
mod auth;
mod background_inject;
mod clock;
/// 命令机制：人机双入口的流程指引（全局 + 项目级两层层叠；宿主不内置任何命令）。
mod commands;
mod context;
/// 内置工具定义与执行结果（`ToolDef` / `ExecuteResponse` / `ImagePart`）。
///
/// 2026-12 从已删除的 `crates/common` 并回来：那个 crate 只剩这三个类型、唯一消费者是本 crate，
/// 「独立的公开契约」只是错觉。理由与再拆条件写在该模块的文档里。
mod contracts;
mod db;
/// 文件读取的编码探测与转换（UTF-8 / BOM / GBK 等）：纯函数，按内容猜不按扩展名猜。
mod encoding;
/// 前后端事件契约（`ChatEvent`）与终态帧构造：跨层契约，不依赖任何业务实现。
mod event;
/// 交付里「改动」块的唯一来源：写类工具执行前后的文件对比（见模块文档）。
mod file_edits;
mod finish;
mod folders;
mod frontmatter;
/// 工作区 git 读数（右栏「Git」块）：只读、有界、不写盘，见模块文档。
mod git;
/// Glob 模式匹配（Cursor 规则的 `globs` 用同一套语法）：纯字符串判据，不碰文件系统。
mod glob;
/// `/goal` 持久目标：自动续跑、预算记账、三条入口共用同一份状态。
mod goal;

mod health;
/// 生命周期 hook（claude / codex 兼容）：工具调用前后、提示词、收尾时跑用户脚本。
mod hooks;
mod hot_reload;
/// HTTP 响应构造与错误出口（与路由表无关）：`auth` 与 `routes` 共用，避免两者成环。
mod http_respond;
mod identity;
mod llm;
mod logging;
mod mcp;
mod memory;
mod model_catalog;
mod panic_guard;
mod paths;
mod pins;
/// 工具能力门禁（工作区只读回退）：装配期与执行期共用的**唯一**判据。
mod pipeline;
mod plugins;
/// 指令优化（输入区「优化指令」按钮）：一次非流式调用把草稿改写成更可执行的指令。
mod polish;
mod prompt_builtin;
mod prompt_render;
/// 协议工具名单（`finish_task` / `todo_write`）：动态注册不得顶掉它们。
mod protocol_tools;
mod resident;
mod roles;
mod routes;
mod rules;
mod runs;
/// 定时任务：一条「路径 + 指令 + 排期」，到点建一条普通会话 + 一轮普通任务。
/// 排期解析在 `schedule/cron`，到点触发在 `schedule::run_due`（常驻循环在 `boot.rs`）。
mod schedule;
mod session_models;
mod session_roles;
/// 会话小槽：一次请求/一轮的进程内小状态（进程装配层持有，仓库根独立模块，两个方向都不依赖）。
mod session_slot;
mod settings;
mod skills;
mod state;
/// 子代理分发与执行（实验性）：独立会话里的普通 run，结论有两个出口且 exactly-once。
mod subagent;
mod system_prompt;
/// 临时落盘的按时间窗回收（`out-*.txt` / `paste*.txt`）——**唯一实现**。
///
/// 曾经两份逐行重复的副本在两个模块里各自演化，漏改一侧的症状是
/// 「一类文件被正确回收、另一类永不回收」。判据收在这里一份。
mod tempfiles;
#[cfg(test)]
mod test_support;
mod text;
mod thinking;
mod title;
mod todo;
/// 本地认证秘钥 token：真实值只留在本机配置与实际执行里，其余文本一律只出现虚拟标识
/// （配置读取、虚拟标识派生、双向替换与兜底清洗的唯一实现，见模块文档）。
mod tokens;
/// 工具集合的装配（条件性追加 / 下发闸门）：编排层职责，认识每个工具定义所在的模块。
mod tool_assembly;
mod tool_catalog;
/// 工具参数 schema DSL：纯 JSON 构造，供工具定义与插件注册共用。
mod tool_schema;
mod tools;
/// 本会话「上下文里的文件」（规则 `globs` 判定的唯一实现）。
///
/// 两个消费者：`agent`（真跑的 system 装配）与 `polish`（优化指令看到的规则集必须与真跑
/// 同一批）。住仓库根是为了两个方向都不依赖（否则 `polish -> agent` 会与
/// `agent -> title -> polish` 组成环）。
mod touched;
/// 交付前的验证门禁：改了文件就必须真跑过命令（`run_execs` 是唯一判据来源）。
mod verification;
mod win_dialog;
mod workspaces;

// 子模块：crate 根只留模块声明与入口。
// 子模块是**兄弟**（crate 根的子节点）：它们各自 `use crate::{…}` 取所需，
// 没有 `use super::*` 这条链——这一点与目录里的 `mod.rs` 不同。
mod app;
mod boot;
mod cli;
mod runner;
mod watch;

// 兄弟子模块之间用 `crate::X` 互相引用，外部目录（`routes/settings.rs` 用 `crate::server_port`）
// 也一样；而 `mod x;` 只把**公开**项送到 crate 根。这里用**整段 glob**把它们重新导出：
// 逐项 `pub(crate) use self::x::Y;` 也行，但会被判成 `unused import`（`use crate::*` 已经
// 把同名的引进来了，实测 1 条警告）；glob 重导出不会。
pub(crate) use self::app::*;
pub(crate) use self::boot::*;
pub(crate) use self::cli::*;
pub(crate) use self::runner::*;
pub(crate) use self::watch::*;

// 这几行是子模块 `use crate::*` 的**供体**，不是死代码：`app.rs` / `boot.rs` 只写
// `use crate::*` 却直接用 `Arc` / `AppState` / `.now_or_never()`，全部来自这里。
use std::sync::Arc;

use futures_util::FutureExt as _;
use state::{AppState, SharedState};

/// 进程入口：参数解析、server / headless 分流、HTTP 服务驱动。
pub async fn run(args: Vec<String>) -> anyhow::Result<()> {
    boot::run(args).await
}
