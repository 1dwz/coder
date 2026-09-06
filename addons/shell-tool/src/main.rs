//! shell-tool：增强命令执行插件（参考 pi agent bash 扩展实现）。
//!
//! 特性：
//! - Shell 自动探测：pwsh > powershell > bash（排除 WSL）> cmd；PowerShell 强制 UTF-8 输出
//! - run_command：同步执行，看门狗超时（默认 60s/最大 300s）+ 进程树终止、stdin 支持、
//!   交互式命令预拦截、危险 kill 拦截、输出头尾截断 + 全量落盘
//! - 后台任务：run_background / wait_task / get_task_output / kill_task（默认超时 1h，最大 24h）
//! - 执行隔离：工作目录固定由主进程注入的会话 cwd

mod exec;
mod guard;
mod shell;
mod tasks;

use std::path::PathBuf;
use std::sync::Arc;

use common::{ExecuteResponse, ToolDef, ToolManifest};
use plugin_kit::ExecuteFn;
use serde_json::json;

use shell::ShellInfo;
use tasks::TaskManager;

fn tool(name: &str, desc: &str, params: serde_json::Value) -> ToolDef {
    ToolDef { name: name.into(), description: desc.into(), parameters: params }
}

fn manifest() -> ToolManifest {
    ToolManifest {
        name: "shell-tool".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        tools: vec![
            tool(
                "run_command",
                "在工作目录中同步执行一条命令，返回 stdout/stderr/退出码。\n\
                 输出格式：stdout 与 stderr 分段返回（--- stdout --- / --- stderr --- 标记来源）；\
                 非零退出码时结果仍携带完整输出与 Exit code。\n\
                 安全特性：\n\
                 • 看门狗超时：默认 60s，最大 300s，超时自动终止整个进程树\n\
                 • 交互式命令预拦截：vim/less/ssh/Read-Host 等执行前被拦截并给出替代方案\n\
                 • 输出截断：超 2000 行/50KB 时保留头尾，全量输出落盘并给出路径\n\
                 • 危险 kill 拦截：taskkill /IM python|node、Stop-Process -Name 会被拦截，改用端口终止\n\
                 stdin 支持：命令需要输入时用 input 参数，如 {\"command\":\"grep ERROR\",\"input\":\"a\\nERROR b\\nc\"}\n\
                 超过 5 分钟的长任务请改用 run_background + wait_task。",
                json!({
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
                json!({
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
                "等待后台任务完成（内部指数退避轮询，初始 5s，无需手动 sleep）。\n\
                 返回最终状态、退出码、耗时与最近输出预览；等待超时则返回当前进度。",
                json!({
                    "type": "object",
                    "properties": {
                        "task_id": {"type": "string", "description": "run_background 返回的任务 ID"},
                        "timeout_secs": {"type": "integer", "description": "本次等待上限秒数，默认取任务剩余超时时间"},
                        "poll_interval_secs": {"type": "integer", "description": "初始轮询间隔秒数，默认 5（指数退避至 60）"}
                    },
                    "required": ["task_id"]
                }),
            ),
            tool(
                "get_task_output",
                "读取后台任务的 stdout/stderr。\n\
                 read_mode=head 看开头，tail（默认）看最新进度；max_lines 控制行数（默认 200）。",
                json!({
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
                json!({
                    "type": "object",
                    "properties": {
                        "task_id": {"type": "string", "description": "要终止的任务 ID"}
                    },
                    "required": ["task_id"]
                }),
            ),
        ],
    }
}

async fn dispatch(tool: &str, args: serde_json::Value, tm: &TaskManager, sh: &ShellInfo) -> ExecuteResponse {
    let Some(cwd) = args.get("cwd").and_then(|v| v.as_str()) else {
        return ExecuteResponse::err("缺少 cwd 参数");
    };
    let cwd = PathBuf::from(cwd);
    match tool {
        "run_command" => exec::run_command(cwd, &args, sh).await,
        "run_background" => tasks::run_background(tm, sh, cwd, &args).await,
        "wait_task" => tasks::wait_task(tm, &args).await,
        "get_task_output" => tasks::get_task_output(tm, &args).await,
        "kill_task" => tasks::kill_task(tm, &args).await,
        _ => ExecuteResponse::err(format!("未知工具: {tool}")),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();
    let sh = Arc::new(shell::detect());
    tracing::info!("使用 shell: {} ({})", sh.name, sh.program.display());
    let tm = Arc::new(TaskManager::new());

    let sh2 = sh.clone();
    let exec: ExecuteFn = Arc::new(move |tool, args| {
        let tm = tm.clone();
        let sh = sh2.clone();
        Box::pin(async move { dispatch(&tool, args, &tm, &sh).await })
    });
    plugin_kit::run(manifest(), exec).await
}
