//! coder：Windows AI 编程服务器。
//!
//! 启动流程：打开 SQLite → 注册 autopilot runner → 建 autopilot 表
//! → 恢复遗留任务 → 注册 subagent runner（包装 agent::run_subagent，限深 1）
//! → 建 subagent_runs 表 → 恢复遗留子代理记录 → 按模式分流：
//! - 默认：启动 HTTP 服务（主路由 + autopilot API + subagent API + 内嵌前端）
//! - `--unattended`：无人值守单任务执行（headless），完成后按退出码退出进程
//!
//! 无人值守联动：autopilot runner 与 headless CLI 均调用 agent::run_chat（允许派发子代理），
//! 因此无人值守任务的主 agent 同样可以派发子代理并行执行，全链路无人介入。
//!
//! 工具为内置（文件 + 命令执行直接编译进主程序）。

mod agent;
mod autopilot;
mod context;
mod db;
mod llm;
mod rules;
mod routes;
mod settings;
mod skills;
mod state;
mod subagent;
mod system_prompt;
mod tools;
mod win_dialog;

use std::path::PathBuf;
use std::sync::Arc;

use state::{AppState, SharedState};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }
    let unattended = parse_unattended(&args);
    if unattended.as_ref().is_some_and(|c| c.invalid) {
        // --unattended 但缺 --task：提示用法后以非零码退出
        eprintln!("错误: --unattended 需要 --task <任务描述>");
        print_help();
        std::process::exit(2);
    }

    let state = bootstrap().await?;

    if let Some(cli) = unattended {
        let cwd = cli.cwd.unwrap_or_else(|| ".".into());
        let task = cli.task.unwrap_or_default();
        let code = autopilot::run_headless(state, cwd, task).await;
        std::process::exit(code);
    }

    let port = server_port();
    let addr = format!("127.0.0.1:{port}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("coder 主进程启动: {addr}");

    // 路由合并：主路由 / autopilot / subagent 均为 Router<SharedState>，合并后统一 with_state
    let app = routes::router()
        .merge(autopilot::router())
        .merge(subagent::router())
        .with_state(state);
    axum::serve(listener, app).await?;
    Ok(())
}

/// 服务监听端口（CODER_PORT，默认 7610）。
fn server_port() -> u16 {
    std::env::var("CODER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(7610)
}

/// 公共启动序列：打开数据库 → 构建共享 HTTP client → 构建内置工具集
/// → 注册 autopilot runner → 建 autopilot 表 → 恢复遗留 running 任务。
/// server 与 --unattended 两种模式共用。
async fn bootstrap() -> anyhow::Result<SharedState> {
    let data_dir = PathBuf::from(std::env::var("CODER_DATA_DIR").unwrap_or_else(|_| "data".into()));

    let db = db::Db::open(&data_dir)?;
    // 全局共享带连接超时的 HTTP client（LLM 调用共用）
    let http = llm::build_client();
    let tools = Arc::new(tools::BuiltinTools::new());

    let state: SharedState = Arc::new(AppState { db, tools, http });

    // 无人值守执行器：包装 agent::run_chat（内部开 mpsc 通道丢弃事件）
    autopilot::set_runner(make_autopilot_runner());
    autopilot::ensure_schema(&state.db)?;
    autopilot::recover_stale(state.clone()).await;

    // 子代理执行器：包装 agent::run_subagent（限深 1，子代理不再派生子代理）
    subagent::set_runner(make_subagent_runner());
    subagent::ensure_schema(&state.db)?;
    subagent::recover_stale(state.clone()).await;

    tracing::info!("初始化完成 | 数据目录: {}", data_dir.display());
    Ok(state)
}

/// 把 agent::run_chat 包装成 autopilot::AgentRunner：
/// - 内部开 mpsc channel，事件无人消费（rx 持活到执行结束，保证 tx.send 不失败）；
/// - run_chat 返回 None → Err（具体原因见会话记录与日志）；
/// - 返回文本以 "[mock 模式]" 开头 → 视为未配置 LLM，返回明确错误。
fn make_autopilot_runner() -> autopilot::AgentRunner {
    Arc::new(|state, session_id, input| {
        Box::pin(async move {
            let (tx, mut rx) = tokio::sync::mpsc::channel::<agent::ChatEvent>(64);
            let run = agent::run_chat(state, session_id, input, tx);
            // 持续排空事件通道（不阻塞 agent），同时保证通道不被提前关闭
            let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
            let text = run.await;
            drain.abort();
            match text {
                None => Err(anyhow::anyhow!("agent 执行失败（详见服务日志与会话记录）")),
                Some(t) if t.starts_with("[mock 模式]") => {
                    Err(anyhow::anyhow!("LLM 未配置，无人值守任务需要先配置模型"))
                }
                Some(t) => Ok(t),
            }
        })
    })
}

/// 把 agent::run_subagent 包装成 subagent::SubagentRunner（签名 (state, 子会话id, task)）：
/// - 内部开 mpsc 通道并 spawn 排空任务，保证 tx.send 不失败（子代理事件无人消费）；
/// - 返回 Option<String> 直接透传，None/空串由 subagent.rs 按失败处理并自动重试。
fn make_subagent_runner() -> subagent::SubagentRunner {
    Arc::new(|state, session_id, task| {
        Box::pin(async move {
            let (tx, mut rx) = tokio::sync::mpsc::channel::<agent::ChatEvent>(64);
            let run = agent::run_subagent(state, session_id, task, tx);
            let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
            let text = run.await;
            drain.abort();
            text
        })
    })
}

// ---------------------------------------------------------------------------
// 命令行解析（手写，不引依赖）
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct UnattendedCli {
    cwd: Option<String>,
    task: Option<String>,
    /// true 表示参数不完整（如缺 --task），main 中据此报错退出
    invalid: bool,
}

/// 解析 `--unattended` 模式参数。支持 `--cwd <dir>` / `--cwd=<dir>`、
/// `--task <text>` / `--task=<text>`（--input 为别名）。
fn parse_unattended(args: &[String]) -> Option<UnattendedCli> {
    if !args.iter().any(|a| a == "--unattended") {
        return None;
    }
    let mut cli = UnattendedCli::default();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--unattended" {
            i += 1;
            continue;
        }
        let (key, inline_val) = match a.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        match key {
            "--cwd" => {
                cli.cwd = take_value(args, &mut i, inline_val);
            }
            "--task" | "--input" => {
                cli.task = take_value(args, &mut i, inline_val);
            }
            _ => {
                eprintln!("警告: 无法识别的参数 {a}，已忽略");
                i += 1;
            }
        }
    }
    if cli.task.is_none() {
        cli.invalid = true;
    }
    Some(cli)
}

/// 取选项值：`--opt=value` 直接取；`--opt value` 取下一参数；缺值返回 None。
/// 成功消费后推进 `i`。
fn take_value(args: &[String], i: &mut usize, inline: Option<String>) -> Option<String> {
    if let Some(v) = inline {
        *i += 1;
        return Some(v);
    }
    match args.get(*i + 1) {
        Some(v) if !v.starts_with("--") => {
            *i += 2;
            Some(v.clone())
        }
        _ => {
            *i += 1;
            None
        }
    }
}

fn print_help() {
    println!(
        "coder — Windows AI 编程服务器\n\
         \n\
         用法:\n\
           coder                                  启动 HTTP 服务（默认 127.0.0.1:7610）\n\
           coder --unattended --cwd <dir> --task <text>\n\
                                                  无人值守执行单个任务后退出\n\
         \n\
         无人值守参数:\n\
           --unattended        无人值守（headless）模式\n\
           --cwd <dir>         任务工作目录（默认当前目录）\n\
           --task <text>       任务描述（也接受 --task=xxx / --input 形式）\n\
         \n\
         退出码: 0 成功；非 0 失败（参数错误为 2，执行失败为 1）\n\
         \n\
         环境变量:\n\
           CODER_PORT          HTTP 端口（默认 7610）\n\
           CODER_DATA_DIR      数据目录（默认 data）\n\
         \n\
         配置详见 docs/CONFIGURATION.md"
    );
}
