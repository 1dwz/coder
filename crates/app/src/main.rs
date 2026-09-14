//! coder：Windows AI 编程服务器。
//!
//! 启动流程：打开 SQLite → 注册 autopilot runner → 建 autopilot 表
//! → 恢复遗留任务 → 注册 subagent runner（包装 agent::run_subagent，限深 1）
//! → 建 subagent_runs 表 → 恢复遗留子代理记录 → 按模式分流：//! - 默认：启动 HTTP 服务（主路由 + autopilot API + subagent API + 内嵌前端）
//! - `--unattended`：无人值守单任务执行（headless），完成后按退出码退出进程
//!
//! 无人值守联动：autopilot runner 与 headless CLI 均调用 agent::run_chat（允许派发子代理），
//! 因此无人值守任务的主 agent 同样可以派发子代理并行执行，全链路无人介入。
//!
//! 工具为内置（文件 + 命令执行直接编译进主程序）。

mod agent;
mod agents;
mod autopilot;
mod context;
mod db;
mod folders;
mod health;
mod identity;
mod llm;
mod mcp;
mod paths;
mod pins;
mod plugins;
mod routes;
mod rules;
mod runs;
mod session_models;
mod settings;
mod skills;
mod state;
mod subagent;
mod system_instruction;
mod system_prompt;
mod text;
mod title;
mod tool_catalog;
mod tools;
mod win_dialog;
mod workspaces;

use std::sync::Arc;

use state::{AppState, SharedState};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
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

    // 恢复上次进程中断遗留的 running/pending 任务（自动继续执行，完成契约：重启不丢任务）
    recover_runs(state.clone()).await;

    if let Some(cli) = unattended {
        let cwd = cli.cwd.unwrap_or_else(|| ".".into());
        let task = cli.task.unwrap_or_default();
        let code = autopilot::run_headless(state, cwd, task).await;
        std::process::exit(code);
    }

    let port = server_port();
    // 局域网监听：设置 lan_enabled=1 时绑定 0.0.0.0（同网段设备可访问，含 localhost）；
    // 默认仅 127.0.0.1。重启生效，绑定前从 DB 读取（bootstrap 已打开）。
    let lan_enabled = state
        .db
        .get_setting("lan_enabled")
        .ok()
        .flatten()
        .as_deref()
        == Some("1");
    let host = if lan_enabled { "0.0.0.0" } else { "127.0.0.1" };
    let addr = format!("{host}:{port}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("coder 主进程启动: {addr}");
    if lan_enabled {
        tracing::info!(
            "已开启局域网访问：本机地址 http://127.0.0.1:{port}，局域网设备用 http://<本机IP>:{port}"
        );
        // 启动自愈：确保防火墙入站规则与配置一致（用户先前手动加过/删过也能对齐）
        apply_lan_firewall(port, true);
    }

    // 路由合并：主路由 / autopilot / subagent 均为 Router<SharedState>，合并后统一 with_state
    let app = routes::router()
        .merge(autopilot::router())
        .merge(subagent::router())
        .with_state(state);
    axum::serve(listener, app).await?;
    Ok(())
}

/// 服务监听端口（CODER_PORT，默认 7610）。
pub(crate) fn server_port() -> u16 {
    std::env::var("CODER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(7610)
}

/// 同步 Windows 防火墙入站规则：开启局域网时放行 TCP 端口，关闭时移除。
/// 规则名固定 `coder-lan-<port>`；需要管理员权限，失败仅记录日志。
/// 幂等：enable 时先删除同名旧规则（忽略结果）再添加，重复调用不报错也不堆叠。
pub(crate) fn apply_lan_firewall(port: u16, enable: bool) {
    let rule = format!("coder-lan-{port}");
    let run = |args: &[String]| std::process::Command::new("netsh").args(args).output();
    if enable {
        // 幂等：先清同名旧规则（可能不存在，忽略失败）
        let _ = run(&[
            "advfirewall".into(),
            "firewall".into(),
            "delete".into(),
            "rule".into(),
            format!("name={rule}"),
        ]);
        let out = run(&[
            "advfirewall".into(),
            "firewall".into(),
            "add".into(),
            "rule".into(),
            format!("name={rule}"),
            "dir=in".into(),
            "action=allow".into(),
            "protocol=TCP".into(),
            format!("localport={port}"),
        ]);
        match out {
            Ok(o) if o.status.success() => {
                tracing::info!(port, "防火墙入站规则已放行 {port}/TCP")
            }
            Ok(o) => {
                let msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                tracing::warn!(port, msg = %msg, "添加入站规则失败（需以管理员运行 coder）");
            }
            Err(e) => tracing::warn!(port, err = %e, "无法执行 netsh，跳过防火墙规则"),
        }
    } else {
        let out = run(&[
            "advfirewall".into(),
            "firewall".into(),
            "delete".into(),
            "rule".into(),
            format!("name={rule}"),
        ]);
        match out {
            Ok(o) if o.status.success() => tracing::info!(port, "防火墙入站规则已移除"),
            Ok(o) => {
                let msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                tracing::debug!(port, msg = %msg, "移除入站规则（可能不存在）");
            }
            Err(e) => tracing::warn!(port, err = %e, "无法执行 netsh，跳过防火墙规则"),
        }
    }
}

/// 公共启动序列：打开数据库 → 构建共享 HTTP client → 构建内置工具集
/// → 注册 autopilot runner → 建 autopilot 表 → 恢复遗留 running 任务。
/// server 与 --unattended 两种模式共用。
async fn bootstrap() -> anyhow::Result<SharedState> {
    let data_dir = paths::data_dir();

    let db = db::Db::open(&data_dir)?;

    // 记录进程起始时刻：健康端点的 uptime 从服务启动算起，而非首次探测算起。
    health::mark_start();

    // 启动维护：清理 >24h 的命令输出落盘文件（%TEMP%\coder-shell-tool\out-*.txt）。
    // 这些文件只为单轮任务回看完整输出服务，不清理会随运行时长无界增长（实测 7 天 23MB）。
    let removed = tools::exec::cleanup_spill_dir(std::time::Duration::from_secs(24 * 3600));
    if removed > 0 {
        tracing::info!(count = removed, "启动维护：清理历史命令输出落盘文件");
    }

    // 全局共享带连接超时的 HTTP client（LLM 调用共用）
    let http = llm::build_client();
    let tools = Arc::new(tools::BuiltinTools::new());
    // MCP 客户端：加载配置并连接 eager server（失败仅标记，不阻塞启动）
    let mcp = Arc::new(mcp::McpManager::load(&data_dir));
    mcp.connect_eager().await;
    tracing::info!(
        path = %mcp.config_path().display(),
        servers = mcp.status().await.len(),
        "MCP 客户端就绪"
    );

    // HTTP 插件客户端：加载 plugins.json 并连接 eager 插件（失败仅标记，不阻塞启动）
    let plugins = Arc::new(plugins::PluginManager::load(&data_dir, http.clone()));
    plugins.connect_eager().await;
    tracing::info!(
        path = %plugins.config_path().display(),
        plugins = plugins.status().await.len(),
        "插件客户端就绪"
    );

    let state: SharedState = Arc::new(AppState {
        db: db.clone(),
        runs: Arc::new(runs::RunManager::new(db)),
        tools,
        mcp,
        plugins,
        http,
        tool_schema_cache: tool_catalog::ToolSchemaCache::new(),
    });

    // 无人值守执行器：包装 agent::run_chat（内部开 mpsc 通道丢弃事件）
    autopilot::set_runner(make_autopilot_runner());
    autopilot::ensure_schema(&state.db)?;
    autopilot::recover_stale(state.clone()).await;

    // 子代理执行器：包装 agent::run_subagent（限深 1，子代理不再派生子代理）
    subagent::set_runner(make_subagent_runner());
    subagent::ensure_schema(&state.db)?;
    subagent::recover_stale(state.clone()).await;

    // 周期性维护：7x24 不重启的进程不能在启动时清一次就算了——运行期间产生的落盘文件
    // 会随运行时长单调增长。这里按固定间隔回收，使磁盘占用有上界。
    spawn_maintenance(state.clone());

    tracing::info!("初始化完成 | 数据目录: {}", data_dir.display());
    Ok(state)
}

/// 维护周期（秒）：每小时回收一次落盘文件。远大于单轮任务时长，
/// 不会误删仍可能被 read_file 读取的新文件；又足够频繁以约束增长。
const MAINTENANCE_INTERVAL_SECS: u64 = 3600;
/// 落盘文件保留窗口：超过即回收。与启动维护一致（24h）。
const MAINTENANCE_KEEP_SECS: u64 = 24 * 3600;

/// 启动**常驻维护任务**：周期回收命令输出落盘文件（`%TEMP%`）与各会话工作区的
/// 粘贴落盘文件（`.coder/tmp`）。
///
/// 为何必须有：这两类文件原本只在 `bootstrap` 清理一次，对「进程长期不重启」的
/// 7x24 场景等于没有回收——反复执行长命令/粘贴大文本会让磁盘单调增长。
///
/// 任务自身不 panic：单次回收失败（目录被占用、权限等）只跳过并记录，循环继续。
fn spawn_maintenance(state: SharedState) {
    tokio::spawn(async move {
        let keep = std::time::Duration::from_secs(MAINTENANCE_KEEP_SECS);
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(
            MAINTENANCE_INTERVAL_SECS,
        ));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let spill = tools::exec::cleanup_spill_dir(keep);
            // 工作区 `.coder/tmp/` 的粘贴文件（按会话逐个回收）
            let mut paste = 0usize;
            if let Ok(sessions) = state.db.list_sessions_with_runs(false) {
                for (s, _) in sessions {
                    paste += routes::cleanup_paste_dir(&s.cwd, keep);
                }
            }
            if spill > 0 || paste > 0 {
                tracing::info!(
                    spill_removed = spill,
                    paste_removed = paste,
                    "周期维护：回收过期落盘文件"
                );
            }
            // 数据库空间维护：回收空闲页 + 截断 WAL。
            // VACUUM 会重写整库并长时间持写锁，故放到阻塞线程池，避免堵住异步 runtime
            // （否则期间所有任务的事件写入都会被这一轮维护卡住）。内部按空闲页占比把关，
            // 多数轮次是廉价的 early-return。
            let db = state.db.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(e) = db.maintain_storage() {
                    tracing::warn!("周期维护：数据库空间回收失败: {e:#}");
                }
            })
            .await;
        }
    });
}

/// 把 agent::run_chat 包装成 autopilot::AgentRunner：
/// - 每次尝试创建独立任务（run）并等待执行完成（事件写入 run_events，可回看）；
/// - run_chat 返回 None → Err（具体原因见会话记录与日志）；
/// - 返回文本以 "[mock 模式]" 开头 → 视为未配置 LLM，返回明确错误。
fn make_autopilot_runner() -> autopilot::AgentRunner {
    Arc::new(|state, session_id, input| {
        Box::pin(async move {
            let run = match state.runs.create(&session_id, &input) {
                Ok(r) => r,
                Err(e) => {
                    return Err(anyhow::anyhow!(
                        "创建任务失败（会话可能已有任务在运行）: {e}"
                    ))
                }
            };
            let text = agent::run_chat(state, run.id).await;
            match text {
                None => Err(anyhow::anyhow!("agent 执行失败（详见会话记录与任务状态）")),
                Some(t) if t.starts_with("[mock 模式]") => {
                    Err(anyhow::anyhow!("LLM 未配置，无人值守任务需要先配置模型"))
                }
                Some(t) => Ok(t),
            }
        })
    })
}

/// 把 agent::run_subagent 包装成 subagent::SubagentRunner（签名 (state, 子会话id, task)）：
/// 创建子任务 run 并执行（事件写入 run_events，子代理进度通过主任务转发）；返回 Option<String> 直接透传。
fn make_subagent_runner() -> subagent::SubagentRunner {
    Arc::new(|state, session_id, task, _mode| {
        Box::pin(async move {
            let run = match state.runs.create_with_mode(&session_id, &task, None, None) {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!("子代理创建任务失败（同会话可能已有任务在运行）: {e:#}");
                    return None;
                }
            };
            agent::run_subagent(state, run.id).await
        })
    })
}

/// 启动自动恢复：上次进程中断遗留的 running/pending 任务重新调度执行。
/// 任务上下文由 DB 消息重建（user 消息幂等插入，工具循环缺口由 heal_orphan_tool_calls 自愈），
/// 因此“继续执行”从最后一个完整边界恢复，不重复已完成的工具结果。
async fn recover_runs(state: SharedState) {
    let pending = match state.db.list_recoverable_runs() {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("读取待恢复任务失败: {e:#}");
            return;
        }
    };
    if pending.is_empty() {
        return;
    }
    tracing::warn!(
        "检测到 {} 个未完成任务（进程重启中断），自动恢复执行",
        pending.len()
    );
    for run in pending {
        let st = state.clone();
        tokio::spawn(async move {
            agent::run_chat(st, run.id).await;
        });
    }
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
           CODER_DATA_DIR      数据目录（默认 %APPDATA%\\coder）\n\
         \n\
         配置详见 docs/CONFIGURATION.md"
    );
}
