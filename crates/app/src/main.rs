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
mod ask;
mod auth;
mod autopilot;
mod background_inject;
mod clock;
/// 命令机制：人机双入口的流程指引（内置 + 全局 + 项目级三层层叠）。
mod commands;
mod context;
mod db;
mod finish;
mod folders;
mod frontmatter;
mod goal;
mod health;
mod hot_reload;
mod identity;
mod llm;
mod logging;
mod mcp;
mod memory;
mod model_catalog;
mod modes;
mod panic_guard;
mod paths;
mod pins;
mod plan;
mod plugins;
mod preset;
mod prompt_render;
mod resident;
mod routes;
mod rules;
mod run_mode;
mod runs;
mod session_models;
mod settings;
mod skills;
mod snapshots;
mod spec_kit;
mod state;
mod subagent;
mod subagent_models;
mod system_prompt;
#[cfg(test)]
mod test_support;
mod text;
mod thinking;
mod title;
mod tool_catalog;
mod tool_preview;
mod tools;
mod win_dialog;
mod workspaces;

use std::sync::Arc;

use futures_util::FutureExt as _;
use state::{AppState, SharedState};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 日志：stdout + 落盘（`<数据目录>/logs/coder.log`，按天轮转）。
    // 为什么不能只写 stdout：本进程由看门狗拉起、无属主控制台，stdout 无处可去，
    // 重启即丢——线上故障只能靠用户复述。落盘不可用时 `init` 内部退回纯 stdout，
    // 不让「日志目录不可写」变成「服务起不来」。
    logging::init(&paths::data_dir());

    // 安装 panic 位置捕获 hook（只装一次）：让 `spawn_run` / autopilot / subagent 的
    // catch_unwind 收尾能把「哪个文件哪一行 panic」写进 `runs.error`。
    // 背景：线上曾 6 次因 `start/end of range should be a character boundary` 终止，
    // 但落库只有消息文本、没有任何位置信息，排查只能靠猜。
    agent::install_panic_location_hook();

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
    // 默认仅 127.0.0.1。开关在设置页改动后**立即生效**（无需重启），见 `spawn_lan_supervisor`。
    let lan_enabled = state
        .db
        .get_setting("lan_enabled")
        .ok()
        .flatten()
        .as_deref()
        == Some("1");
    let addr = lan_bind_addr(port, lan_enabled);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    // 把启动监听器装入共享句柄：supervisor 之后的切换就是替换它，
    // accept 循环（`serve_swappable`）每轮从该句柄取「当前」监听器。
    *lan_listener().lock().unwrap_or_else(|e| e.into_inner()) = Some(listener);
    tracing::info!("coder 主进程启动: {addr}");
    if lan_enabled {
        tracing::info!(
            "已开启局域网访问：本机地址 http://127.0.0.1:{port}，局域网设备用 http://<本机IP>:{port}"
        );
        // 启动自愈：确保防火墙入站规则与配置一致（用户先前手动加过/删过也能对齐）
        apply_lan_firewall(port, true);
    }

    // 局域网访问口令：无论当前是否开着 LAN 都保证存在。
    // 放在启动而不是「第一次拒绝时再生成」，是为了让开关随时可拨——否则第一次
    // 局域网请求面对的是一个还不存在的口令，只能选择放行（漏洞）或直接锁死。
    if let Err(e) = auth::ensure_token(&state.db) {
        // 生成失败（随机源/写库故障）时**不得**放行：gate 读不到口令会一律 401，
        // 本机回环仍可用，因此这里只记错误并把原因留给设置页排查。
        tracing::error!("局域网访问口令初始化失败（非本机请求将被拒绝）: {e:#}");
    }

    // 路由合并：主路由 / autopilot / subagent 均为 Router<SharedState>，合并后统一 with_state
    let app = http_app(state.clone());

    // 局域网开关监听：设置页改动后**就地重建监听器**，无需重启进程。
    spawn_lan_supervisor(state.clone(), port, lan_enabled);

    // accept 循环由本任务驱动；监听器句柄可由 supervisor 在运行期整体替换
    // （见 `serve_swappable` 与 `LanListener` 的说明），因此「开关立即生效」不依赖进程重启。
    serve_swappable(lan_listener(), app).await;
    Ok(())
}

/// 请求体上限（字节）：**必须 ≥ 业务层最大的那一个**。
///
/// axum 的 `Json`/`Bytes` 抽取器自带 `DEFAULT_LIMIT` = 2 MiB（axum-core
/// `request.rs` 里的 `DEFAULT_LIMIT`），它**在业务校验之前**生效。本仓声明的
/// `MAX_CHAT_IMAGE_BYTES`(8 MiB) 与 `MAX_PASTE_BYTES`(5 MiB) 都大于它，
/// 于是那两个上限**永远到达不了**——实测带 2.1 MB body 的请求得到的是抽取器抛的 413
/// （`text/plain`），而不是业务层的 JSON 错误，前端 `api.js` 的 `res.json()` 解析失败，
/// 用户只看到光秃秃一个「413」。
///
/// 取 12 MiB：比最大的业务上限（8 MiB 图片）留一倍余量，同时仍是**有界**的常量
/// （超过它的请求由下面的 `jsonify_extractor_errors` 统一成 JSON）。业务层的细粒度上限继续在
/// `routes::validate_input` / `files::MAX_PASTE_BYTES` 里判，两处不重复。
const MAX_REQUEST_BODY_BYTES: usize = 12 * 1024 * 1024;

/// 把**抽取器直接产出**的错误响应对齐本仓约定：JSON + `error` 字段。
///
/// 为什么需要单独一层：`DefaultBodyLimit` 超限（413）与 JSON 反序列化失败（422）
/// 都由抽取器在**进入 handler 之前**返回，响应体是 `text/plain`，绕过
/// `routes::respond::error_response`。调用方（前端 `api.js`）只认 JSON——
/// 它 `res.json()` 失败后 `msg` 会退回裸状态码，用户只看到「413」「422」两个数字，
/// 没有任何解释。
///
/// 判据只认**这两个状态码 + 响应体不是 JSON**：
/// - 不按「所有非 2xx」改，否则会吞掉 SSE、静态资源、204 等本来正确的响应；
/// - 不按状态码本身判「是否已处理」，因为业务层也可能合法返回 422（那时它已是
///   JSON，`content-type` 检查会让它原样通过）。
async fn jsonify_extractor_errors(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let resp = next.run(req).await;
    let status = resp.status();
    let is_extractor_error = status == axum::http::StatusCode::PAYLOAD_TOO_LARGE
        || status == axum::http::StatusCode::UNPROCESSABLE_ENTITY;
    if !is_extractor_error {
        return resp;
    }
    // 已经是 JSON 的（业务层自己返回的 422）原样放过，不重复包装。
    let already_json = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if already_json {
        return resp;
    }
    let limit = MAX_REQUEST_BODY_BYTES;
    let error = if status == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
        format!("请求体过大（上限 {limit} 字节）；长文本请改用大文本粘贴或 @引用文件")
    } else {
        // 422 的原文是英文的 `Failed to deserialize the JSON body into the target type: …`，
        // 对用户没有意义，但对排查有用——所以只把它放在括号里，前面给中文结论。
        "请求体与接口约定不符（字段缺失或类型不对）".to_string()
    };
    (status, axum::Json(serde_json::json!({ "error": error }))).into_response()
}

/// 对外 HTTP 应用：合并全部路由并挂上局域网鉴权门。
///
/// 单独成一个函数只为让测试能对**真实接线**（含 gate 层）发请求；生产路径只有 `run()` 调用它。
fn http_app(state: SharedState) -> axum::Router {
    routes::router()
        .merge(autopilot::router())
        .merge(subagent::router())
        .merge(goal::router())
        // 请求体上限：显式抬到业务上限之上（见 `MAX_REQUEST_BODY_BYTES` 的理由）。
        // 挂在**合并后的整体**上而不是各个子路由：漏挂一个子路由就等于那条路径仍是 2 MiB。
        .layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        // gate 必须是**最后一道**（挂到合并后的整体上，且在 with_state 之前）：
        // 挂在单个子路由上会留下「另一个子路由忘了挂」的缺口。
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::gate,
        ))
        // 抽取器错误统一成 JSON（最外层，才能改到抽取器/传输层返回的那个响应）
        .layer(axum::middleware::from_fn(jsonify_extractor_errors))
        .with_state(state)
}

/// 服务监听地址：`lan_enabled` 决定绑定 `0.0.0.0`（同网段设备可访问）还是仅 `127.0.0.1`。
pub(crate) fn lan_bind_addr(port: u16, lan_enabled: bool) -> String {
    let host = if lan_enabled { "0.0.0.0" } else { "127.0.0.1" };
    format!("{host}:{port}")
}

/// 以「可被运行期替换的监听器」驱动 HTTP 服务。
///
/// `axum::serve` 只接受固定 `TcpListener`，而「局域网开关立即生效」要求运行期换掉监听
/// 地址。这里自己跑 accept 循环：每轮从共享句柄取**当前**监听器，把连接交给 hyper 的
/// auto builder，从而复用 axum 的同一套 HTTP/1+HTTP/2 服务栈（`app` 原样复用，
/// 不重写协议解析）。
///
/// 为何取到连接后立刻释放锁：`accept()` 会在等待期间挂起，若持锁等待，supervisor 就
/// 永远拿不到锁去替换监听器，开关等于没生效。因此锁内只**非阻塞地取一次**
/// （`accept().now_or_never()`），随即释放锁再处理连接。
async fn serve_swappable(listener: LanListener, app: axum::Router) {
    // 在锁内只做「取连接」这一件非阻塞的事：`now_or_never()` 在无连接待处理时立即返回
    // `None`，不挂起，因此锁持有时间是微秒级，supervisor 随时能拿到锁替换监听器。
    // 不能用 `accept().await`（会持锁挂起，切换永远等不到锁）。
    loop {
        let accepted = {
            let guard = listener.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(l) => l.accept().now_or_never().unwrap_or(Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "无待处理连接",
                ))),
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::NotConnected,
                    "监听器尚未安装",
                )),
            }
        };
        match accepted {
            Ok((stream, peer)) => {
                let app = app.clone();
                tokio::spawn(async move {
                    let io = hyper_util::rt::TokioIo::new(stream);
                    let svc = hyper::service::service_fn(move |mut req| {
                        let app = app.clone();
                        async move {
                            // 对端地址必须交给路由层：局域网鉴权门靠它区分「本机」与「同网段设备」。
                            // 漏了这一行会让所有请求（含本机）都按未知来源处理而 401——
                            // 响亮的失败，不会静默放行。
                            req.extensions_mut()
                                .insert(axum::extract::ConnectInfo(peer));
                            tower::ServiceExt::oneshot(app, req).await
                        }
                    });
                    if let Err(e) = hyper_util::server::conn::auto::Builder::new(
                        hyper_util::rt::TokioExecutor::new(),
                    )
                    .serve_connection_with_upgrades(io, svc)
                    .await
                    {
                        tracing::debug!(err = %e, "连接处理结束");
                    }
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotConnected => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            // 无待处理连接：让出执行权（避免忙轮询吃满 CPU）
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            Err(e) => {
                tracing::warn!(err = %e, "accept 失败，继续监听");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }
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

/// 公共启动序列（server 与 `--unattended` 两种模式共用）：
/// 打开数据库 → 记录进程起始时刻 → 清历史命令输出落盘 → 建共享 HTTP client →
/// 建内置工具集 → 加载并连 MCP → 加载并连插件 → 装配 `AppState` →
/// 注册 autopilot runner 并恢复遗留任务 → 注册 subagent runner 并恢复遗留记录 →
/// 拉起三个常驻任务（周期维护 / MCP 热重载 / 插件热重载）。
///
/// 局域网监听切换（第四个常驻任务）与 accept 循环不在本函数，因为它们是 **server 模式专属**
/// （`--unattended` 不监听端口），见 `main` 与 [`spawn_lan_supervisor`]。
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
        data_dir: data_dir.clone(),
        residents: Arc::new(resident::ResidentRegistry::new()),
        catalog: Arc::new(model_catalog::ModelCatalog::new()),
    });

    // 模型目录缓存（models.dev）：只在启动时读盘一次，缺了不影响任何既有功能，
    // 首轮维护会重新拉取。因此这里**不阻塞启动**（不在这里发网络请求）。
    let catalog_loaded = state.catalog.load_from_disk(&state.data_dir);
    tracing::info!(models = catalog_loaded, "模型目录缓存就绪");

    // 后台任务终态回调：任务结束 → 结果回注所属会话（空闲时自动开一轮）。
    //
    // **为什么必须在这里登记**：`TaskManager` ⊂ `BuiltinTools` ⊂ `AppState`，
    // 它不可能反过来持有 `AppState`（循环依赖）。回调把依赖方向倒过来，
    // 而登记时机必须在 `AppState` 建好之后——早一行都拿不到 `state`。
    //
    // 未登记时行为退回今天（终态不注入）：`--unattended` 等路径不经此处也无害，
    // 因为那条路径不会启动长时间后台任务。
    {
        let st = state.clone();
        state
            .tools
            .set_finish_hook(Arc::new(move |f| background_inject::deliver(&st, f)));
    }

    // 无人值守执行器：包装 agent::run_chat（内部开 mpsc 通道丢弃事件）
    autopilot::set_runner(make_autopilot_runner());
    autopilot::ensure_schema(&state.db)?;
    autopilot::recover_stale(state.clone()).await;

    // 子代理执行器：包装 agent::run_subagent（限深 1，子代理不再派生子代理）
    subagent::set_runner(make_subagent_runner());
    subagent::ensure_schema(&state.db)?;
    subagent::recover_stale(state.clone()).await;
    // 全局子代理并发上限：按设置值生效（未设置时用代码默认值）。
    // 必须在注册 runner 之后、任何一次 spawn_subagent 之前——否则首个任务会用默认值
    // 跑一截再被改，而「上限在启动那一刻就已确定」是它作为有界性的前提。
    subagent::set_global_limit(subagent::setting_global_limit(&state.db));

    // 长期目标：建表 + 恢复（活跃目标的当前轮若已终态，就地推进；仍挂起的轮由
    // recover_runs 重新调度，其 finalize 会正常触发 goal::supervise）。
    goal::ensure_schema(&state.db)?;
    goal::recover_stale(state.clone()).await;

    // 模式磁盘布局迁移：**旧扁平布局 → 容器布局**（`<名>.md` → `<名>/mode.md`，
    // `<名>-skills/` → `<名>/skills/`）。必须在任何 `modes::collect` 之前跑完，
    // 否则首个任务会看不到尚未迁移的模式定义。
    migrate_mode_layouts(&paths::project_dir());

    // 内置规则落盘（幂等覆盖写）：`inject: index` 的内置规则正文不进提示词，
    // 模型要按提示词里给的路径 `read_file` 取全文——磁盘上必须有一份与当前版本一致的副本。
    let builtin_rules = rules::materialize_builtin_rules();
    tracing::debug!(files = builtin_rules, "内置规则落盘完成");

    // spec-kit 内置快照落盘（逐文件同步）：引用它的**模式自己写契约与门禁**，而流程细则与模板不在 system 里，
    // 模型按首轮上下文给的路径按需 `read_file`，因此磁盘上必须有一份。
    // 与内置规则的关键差别：**不覆盖人工修改过的文件**（用户可在本机层换掉单份模板/细则）。
    let snapshot = spec_kit::sync_layer();
    tracing::debug!(
        written = snapshot.written,
        kept = snapshot.kept,
        "spec-kit 快照同步完成"
    );

    // 周期性维护：7x24 不重启的进程不能在启动时清一次就算了——运行期间产生的落盘文件
    // 会随运行时长单调增长。这里按固定间隔回收，使磁盘占用有上界。
    spawn_maintenance(state.clone());

    // MCP 配置监测：外部编辑/恢复 `mcp.json`（全局或项目级）后无需重启即可生效。
    spawn_mcp_watch(state.clone());

    // 插件配置监测：外部编辑/恢复 `plugins.json` 后无需重启即可生效。
    // 这是「AI 自己写 plugins.json 指向自建插件服务器、自主调试、给自己设计插件」的实现基础。
    spawn_plugin_watch(state.clone());

    // spec-kit 快照自动检查：上游更新频繁，快照不能长期冻结（详见 `spawn_spec_kit_refresh`）。
    spawn_spec_kit_refresh(state.clone());

    // 长期目标的轮级重试：失败后按阶梯排期到点再试（详见 `spawn_goal_retry`）。
    // 必须独立成一个短周期任务：maintenance 是 300s 一拍，承载不了 3s 级的等待。
    spawn_goal_retry(state.clone());

    tracing::info!("初始化完成 | 数据目录: {}", data_dir.display());
    Ok(state)
}

/// 维护周期（秒）：回收过期落盘文件、按判据刷新模型目录。
///
/// 取 300（5 分钟）而非小时级：回收侧的成本很低（一次目录枚举 + 按 mtime 删除，
/// 加一条主键查询），而模型目录在**首次拉取失败**时需要按 `model_catalog::RETRY_SECS`
/// 重试——维护轮若是一小时一次，那条重试节流就永远轮不到，用户要等一小时才有候选。
/// 保留窗口（`MAINTENANCE_KEEP_SECS` = 24h）远大于本周期，不会误删新文件。
const MAINTENANCE_INTERVAL_SECS: u64 = 300;
/// 落盘文件保留窗口：超过即回收。与启动维护一致（24h）。
const MAINTENANCE_KEEP_SECS: u64 = 24 * 3600;

/// 启动时把模式磁盘布局从**旧扁平布局**迁移到**容器布局**（幂等，见 `modes::migrate`）。
///
/// 覆盖全局层与**进程启动时的工作区**；其它工作区由各自的首轮任务迁移
/// （`agent::run_exec::migrate_workspace_modes`），两处共用 `modes::migrate::migrate_all`。
fn migrate_mode_layouts(project_dir: &std::path::Path) {
    crate::modes::migrate_all(project_dir);
}

/// 常驻任务名（同时是 `/api/health` 的 `residents[].name`）。
///
/// 名字是**读数契约**的一部分：改名会让监控侧基于旧名字的判据静默失配，
/// 因此集中在此声明并只此一处。
pub(crate) const RESIDENT_MAINTENANCE: &str = "maintenance";
pub(crate) const RESIDENT_MCP_WATCH: &str = "mcp_watch";
pub(crate) const RESIDENT_PLUGIN_WATCH: &str = "plugin_watch";
pub(crate) const RESIDENT_LAN_SUPERVISOR: &str = "lan_supervisor";
/// spec-kit 快照的自动检查（见 [`crate::spec_kit::auto_refresh_if_due`]）。
pub(crate) const RESIDENT_SPEC_KIT: &str = "spec_kit_refresh";
/// 长期目标的**轮级重试到期扫描**（见 [`crate::goal::fire_due_retries`]）。
pub(crate) const RESIDENT_GOAL_RETRY: &str = "goal_retry";

/// 轮级重试扫描周期（秒）。
///
/// 取 2s 的理由是**阶梯最短档是 3s**：tick 比它慢的话第一档就会被拉成
/// 「下一个 tick」，实际等待变成 2s 的整数倍（3s → 4s、5s → 6s）。
/// 成本可忽略：一轮就是一次 `next_retry_at IS NOT NULL` 的过滤，
/// 绝大多数时候命中 0 行（目标正常情况下根本没有排期）。
const GOAL_RETRY_TICK_SECS: u64 = 2;

/// 启动**常驻维护任务**：周期回收命令输出落盘文件（`%TEMP%`）与各会话工作区的
/// 粘贴落盘文件（`.coder/tmp`）。
///
/// 为何必须有：这两类文件原本只在 `bootstrap` 清理一次，对「进程长期不重启」的
/// 7x24 场景等于没有回收——反复执行长命令/粘贴大文本会让磁盘单调增长。
///
/// 单轮内的失败各自就地处理（目录被占用、权限等只跳过并记录，循环继续）；
/// 真 panic 由 [`resident::drive`] 隔离，且心跳/panic 次数进 `/api/health`——
/// 此前它是裸 `tokio::spawn`，一次 panic 就永久停摆而无人知晓。
fn spawn_maintenance(state: SharedState) {
    let handle = state
        .residents
        .register(RESIDENT_MAINTENANCE, MAINTENANCE_INTERVAL_SECS);
    let registry = state.residents.clone();
    tokio::spawn(async move {
        let st = state.clone();
        resident::drive(registry, handle, move || {
            let state = st.clone();
            async move { maintenance_round(&state).await }
        })
        .await;
    });
}

/// 启动**长期目标轮级重试**的到期扫描任务。
///
/// 为何必须有：目标一轮失败后按阶梯排期（`goals.next_retry_at`），到点要有人真的
/// 开新一轮。`supervise` 只在**有 run 刚收尾**时被调——排期的那一刻正是 run 刚死的时候，
/// 没人会再叫它；没有这个 tick，目标会一直停在「等待重试」直到用户手动恢复。
///
/// 为何要短周期（[`GOAL_RETRY_TICK_SECS`]）：阶梯最短一档是 3s，tick 太慢会把
/// 3s 的等待拉成一个 tick 的长度，用户看到的倒计时与实际不符。
///
/// 单轮内逐条目标独立成败（`fire_due_retries` 内部汇总），真 panic 由 [`resident::drive`]
/// 隔离并计入 `/api/health` 的 `residents` 读数——扫停摆的表现是「目标永远不再开新轮」，
/// 没有读数时无法与「上游真的整夜不可用」区分。
fn spawn_goal_retry(state: SharedState) {
    let handle = state
        .residents
        .register(RESIDENT_GOAL_RETRY, GOAL_RETRY_TICK_SECS);
    let registry = state.residents.clone();
    tokio::spawn(async move {
        let st = state.clone();
        resident::drive(registry, handle, move || {
            let state = st.clone();
            async move {
                let (fired, failed) = goal::fire_due_retries(&state);
                if fired > 0 || failed > 0 {
                    // 未完成项单独告警：它们会在下一个 tick 重试，但持续失败必须可被看见。
                    tracing::info!(fired, failed, "目标重试到期扫描完成");
                }
            }
        })
        .await;
    });
}

/// 启动**spec-kit 快照自动检查**常驻任务。
///
/// 为何必须有：上游 spec-kit 更新频繁（新增模板字段、改指令措辞），内置快照不能长期冻结；
/// 而「只靠用户想起来去点一下 `POST /api/spec-kit/update`」在实际使用中等同于不更新。
///
/// 三个取值都是**有意**的，改前先读 `spec_kit` 模块文档：
/// - 心跳 [`spec_kit::AUTO_TICK_SECS`]（10 分钟）远小于刷新周期（6 小时）：循环只回答
///   「到期了没」，到期才真发请求；心跳快才能让失败退避在下一轮就地生效。
/// - 同一周期下 `interval × 3` = 30 分钟，`/api/health` 的 `resident_stalled` 因此有实际意义。
/// - 请求是**条件请求**：上游未变时只回 304（几百字节），频繁检查不会变成频繁下载。
///
/// 单轮失败各就地处理（记日志 + 累加退避计数，循环继续）；真 panic 由 [`resident::drive`] 隔离。
/// 注意 `drive` 的首次 tick 是立即的：新装/升级后会先把上游对一遍，而不是干等一个周期。
fn spawn_spec_kit_refresh(state: SharedState) {
    let handle = state
        .residents
        .register(RESIDENT_SPEC_KIT, spec_kit::AUTO_TICK_SECS);
    let registry = state.residents.clone();
    tokio::spawn(async move {
        let st = state.clone();
        resident::drive(registry, handle, move || {
            let state = st.clone();
            async move {
                // 单轮内部失败不抛：`auto_refresh` 已把逐项失败收进 report。
                // 真抛出（不可预期）则由 `drive` 的 panic 隔离接住。
                let _ = spec_kit::auto_refresh_if_due(&state.http, spec_kit::RAW_BASE).await;
            }
        })
        .await;
    });
}

/// 维护循环的**单轮**执行体（抽出为独立函数，使 panic 隔离边界恰好是「一轮」）。
async fn maintenance_round(state: &SharedState) {
    let keep = std::time::Duration::from_secs(MAINTENANCE_KEEP_SECS);
    let spill = tools::exec::cleanup_spill_dir(keep);
    // 工作区 `.coder/tmp/` 的粘贴文件。
    //
    // 两条来源缺一不可：
    // ① 现存会话的 cwd（常规路径）；
    // ② 置顶工作区 + 当前工作区（兜底）。
    //
    // 为什么必须有 ②：产生 paste 文件的会话一旦被删除（或用户换了工作目录），
    // 其 cwd 就不再出现在 `list_sessions_with_runs` 里，于是那个目录下的过期
    // paste 文件**永不被扫**，磁盘单调增长。实测（routes.rs 回归测试
    // `paste回收不能只依赖现存会话的cwd`）：删除会话后该 cwd 列表为空。
    // paste 文件里是用户粘贴的正文（可能很大），不能任由其长期滞留。
    // 来源数量有界：置顶列表本身的规模由用户手工维护，且这里每轮只做一次
    // 目录枚举 + 按 mtime 删除，不随运行时间增长。
    let mut paste = 0usize;
    let mut cwds: Vec<String> = Vec::new();
    // 专用去重查询（只取 cwd）：不必为「要一个 cwd 集合」而把整张会话表
    // 连同每个会话的最新 run 摘要全量拉进内存。
    if let Ok(session_cwds) = state.db.distinct_session_cwds() {
        cwds.extend(session_cwds);
    }
    cwds.extend(crate::pins::load(&state.db));
    if let Ok(cwd) = std::env::current_dir() {
        cwds.push(cwd.to_string_lossy().to_string());
    }
    cwds.sort();
    cwds.dedup();
    for cwd in cwds {
        paste += routes::cleanup_paste_dir(&cwd, keep);
    }
    if spill > 0 || paste > 0 {
        tracing::info!(
            spill_removed = spill,
            paste_removed = paste,
            "周期维护：回收过期落盘文件"
        );
    }
    // autopilot 终态任务行与结果文件（见 autopilot::retain_terminal）。
    // 放在这里而非 autopilot 模块自建定时器：维护任务已是唯一回收入口，
    // 集中一处便于「磁盘/句柄有界」这条要求被一次性审计（7x24 标准）。
    // 它返回回收条数（内部已逐项记日志），没有失败态可传，因此无需 `let _ =`。
    let retained = autopilot::retain_terminal(state);
    if retained > 0 {
        tracing::info!(count = retained, "周期维护：回收 autopilot 终态任务");
    }
    // 孤儿活跃 entry 兑底回收：内存注册了但 DB 已终态的 entry（异常退出路径残留）。
    // 长期不重启时这是唯一回收路径（与上方落盘文件回收同理，不能只挂启动期）。
    let stale = state.runs.prune_stale_entries();
    if stale > 0 {
        tracing::warn!("周期维护：回收孤儿活跃 entry {stale} 个");
    }
    // 模型目录（models.dev）：按 REFRESH_SECS 判据跳过未过期的轮次，因此实际是
    // 「每小时检查一次、每天真下载一次」。失败只记日志，下一轮维护自然重试；
    // 已有快照在失败时**保留**（见 model_catalog 模块文档）。
    match model_catalog::refresh_if_stale(state).await {
        Some(Ok(n)) => tracing::info!(models = n, "周期维护：模型目录已刷新"),
        Some(Err(e)) => {
            tracing::warn!("周期维护：模型目录刷新失败（保留现有缓存，下轮重试）: {e:#}")
        }
        None => {}
    }
    // 日志落盘：按天轮转后的历史文件按 LOG_KEEP_DAYS 删除。
    // 放在这里而不是 logging 模块自建定时器：维护任务已是唯一回收入口，
    // 集中一处才能让「磁盘有界」这条要求被一次性审计（7x24 标准）。
    match logging::prune_old_now(&logging::log_dir(&state.data_dir)) {
        Ok(0) => {}
        Ok(n) => tracing::info!(count = n, "周期维护：回收过期日志文件"),
        Err(e) => tracing::warn!("周期维护：日志文件回收失败（下轮重试）: {e:#}"),
    }
    // 数据库空间维护：回收空闲页 + 截断 WAL。
    // VACUUM 会重写整库并长时间持写锁，故放到阻塞线程池，避免堵住异步 runtime
    // （否则期间所有任务的事件写入都会被这一轮维护卡住）。内部按空闲页占比把关，
    // 多数轮次是廉价的 early-return。
    let db = state.db.clone();
    let data_dir = state.data_dir.clone();
    // `spawn_blocking` 的 `JoinError` 必须显式处理：`let _ = ...` 会把
    // 「阻塞任务 panic/被取消」与「正常完成」抹成同一种结果，而这一轮维护实际什么都没做。
    match tokio::task::spawn_blocking(move || {
        if let Err(e) = db.maintain_storage() {
            tracing::warn!("周期维护：数据库空间回收失败: {e:#}");
        }
        // 快照镜像的**磁盘侧**对账：登记行已经没了、目录还留着的那些。
        // 预算淘汰只看登记行的字节数，够不到这一类残留（详见 prune_orphan_dirs）。
        match snapshots::prune_orphan_dirs(&db, &data_dir) {
            Ok(0) => {}
            Ok(n) => tracing::info!(dirs = n, "周期维护：回收孤儿快照目录"),
            Err(e) => tracing::warn!("孤儿快照目录回收失败（下轮维护重试）: {e:#}"),
        }
    })
    .await
    {
        Ok(()) => {}
        Err(e) => tracing::error!("周期维护：数据库维护阻塞任务异常结束（该轮未生效）: {e}"),
    }
}

/// MCP 配置监测轮询间隔（秒）。
///
/// 远小于人工编辑感知延迟，又足够廉价：每轮只做两次 `metadata`（不读盘、不连网），
/// 仅在指纹变化时才重读并差量对账。
const MCP_WATCH_INTERVAL_SECS: u64 = 5;

/// 插件配置监测轮询间隔（秒）。
///
/// 与 `mcp.json` 同口径：每轮只做一次 `metadata`（不读盘、不连网），
/// 仅在指纹变化时才重读并差量对账 + 重连。取 5 秒让「AI 写完 plugins.json 立刻调用」的
/// 等待短到无感。
const PLUGIN_WATCH_INTERVAL_SECS: u64 = 5;

/// 局域网开关的检查间隔（秒）。
///
/// 判定成本仅为一次 `settings` 主键查询（走 SQLite 主键索引，微秒级），可放心高频。
/// 取 2s：设置页保存后最迟 2 秒内生效，且远小于人类「保存后立刻用手机打开」的间隔。
const LAN_WATCH_INTERVAL_SECS: u64 = 2;

/// 局域网开关的**唯一持有者**：常驻任务，按固定间隔读取 `lan_enabled` 并就地切换监听器。
///
/// 为何需要：`lan_enabled` 原先只在进程启动时读一次，设置页保存后必须重启服务器才生效。
/// 对 7x24 不重启的服务（见 `.coder/rules/7x24服务器标准.md`）而言，这等于「配置改了但不生效」，
/// 且用户无任何提示。本任务使该开关成为**活配置**。
///
/// 切换方式：在同一次改动内完成「解绑旧地址 → 绑定新地址 → 交换共享监听器」。
/// 因为 accept 循环每轮从共享句柄取当前 listener，交换后下一轮 accept 即用新地址，
/// 不会出现两个监听器抢同一端口，也不会出现「旧监听器仍持有端口、新地址绑不上」。
///
/// 失败处理（关键：不能让开关卡在不可用态）：
/// - 新地址绑定失败（如端口被别的进程占用）→ **保持旧监听器不动**，记录错误并在下一轮重试；
///   绝不先解绑再绑定，否则一次失败就会让服务彻底不可达。
/// - 防火墙规则同步失败只记日志（需要管理员权限，见 [`apply_lan_firewall`]）。
///
/// 单轮读取/切换失败只记录并跳过，循环继续；真 panic 由 [`resident::drive`] 隔离
/// （该守卫的 `current` 跨轮持有，若被 panic 打断而丢掉，表现会是「开关拨了没反应」）。
fn spawn_lan_supervisor(state: SharedState, port: u16, initial: bool) {
    // 共享监听器：`serve_swappable` 每轮从它取「当前」监听器，本任务负责替换。
    let listener = lan_listener();
    let handle = state
        .residents
        .register(RESIDENT_LAN_SUPERVISOR, LAN_WATCH_INTERVAL_SECS);
    let registry = state.residents.clone();
    tokio::spawn(async move {
        // `current` 必须放在 `Arc<AtomicBool>` 里跨轮共享：`drive` 的闭包每轮返回一个
        // `async move` 块，而 `bool` 是 `Copy` 的——把状态留在闭包局部变量里会被每轮的
        // 异步块**拷贝一份**，块内的写入下一轮就看不见了（结果：每轮都重新 bind 一次）。
        let current = Arc::new(std::sync::atomic::AtomicBool::new(initial));
        resident::drive(registry, handle, move || {
            let state = state.clone();
            let listener = listener.clone();
            let current = current.clone();
            async move {
                use std::sync::atomic::Ordering;
                let want = state
                    .db
                    .get_setting("lan_enabled")
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some("1");
                if want == current.load(Ordering::Relaxed) {
                    return;
                }
                let addr = lan_bind_addr(port, want);
                match tokio::net::TcpListener::bind(&addr).await {
                    Ok(next) => {
                        // 先装新监听器、再解绑旧地址：新地址此前未被占用（bind 成功即证明），
                        // 因此交换点之后 accept 立即走新地址，不存在「两头都断」的窗口。
                        *listener.lock().unwrap_or_else(|e| e.into_inner()) = Some(next);
                        current.store(want, Ordering::Relaxed);
                        let port = server_port();
                        let apply = want;
                        tokio::task::spawn_blocking(move || apply_lan_firewall(port, apply));
                        if want {
                            tracing::info!(
                                "局域网访问已开启（即时生效，无需重启）: http://0.0.0.0:{port}"
                            );
                        } else {
                            tracing::info!("局域网访问已关闭（即时生效，仅监听 127.0.0.1）");
                        }
                    }
                    Err(e) => {
                        // 保持旧监听器可用，下一轮重试；不得让一次失败把服务变成不可达。
                        tracing::warn!(
                            addr = %addr,
                            err = %e,
                            "切换监听地址失败（端口可能被占用），保持当前监听不变，稍后重试"
                        );
                    }
                }
            }
        })
        .await;
    });
}

/// 共享监听器类型：`None` 表示尚未安装（启动早期）。
///
/// 用 `Arc<Mutex<Option<..>>>` 而非裸 `TcpListener`：`main` 安装首个监听器后，
/// supervisor 需要**在运行期整体替换**它才能让局域网开关立即生效。
type LanListener = Arc<std::sync::Mutex<Option<tokio::net::TcpListener>>>;

/// 进程级共享监听器句柄。用 `OnceLock` 而非在 `main` 里层层传参：
/// accept 循环与开关切换者需要同一份句柄，而两者都活在 `tokio::spawn` 的任务里。
static LAN_LISTENER: std::sync::OnceLock<LanListener> = std::sync::OnceLock::new();

/// 取出（首次调用时创建）共享监听器句柄。
fn lan_listener() -> LanListener {
    LAN_LISTENER
        .get_or_init(|| Arc::new(std::sync::Mutex::new(None)))
        .clone()
}

/// 启动 MCP 配置监测任务：周期检查全局与项目级 `mcp.json` 的指纹，变化即热重载。
///
/// 为何必须有：MCP 配置原先只在进程启动时读一次，外部新增/编辑/恢复 `mcp.json`
/// （例如误删后找回）时运行中的进程毫无感知，必须重启才能生效——对 7x24 不重启的
/// 服务器等于配置永久漂移。本任务使两份配置文件成为“活”配置。
///
/// 单轮失败（文件被占用、权限、JSON 损坏等）由 `reload_if_changed` 自己记日志并刷新指纹，
/// 不会每轮重复触发；真 panic 由 [`resident::drive`] 隔离并计入 `/api/health` 读数
/// ——热重载停摆的表现是「改了配置却不生效」，没有读数时完全无法与「配置写错了」区分。
fn spawn_mcp_watch(state: SharedState) {
    let handle = state
        .residents
        .register(RESIDENT_MCP_WATCH, MCP_WATCH_INTERVAL_SECS);
    let registry = state.residents.clone();
    tokio::spawn(async move {
        let st = state.clone();
        resident::drive(registry, handle, move || {
            let state = st.clone();
            async move {
                match state.mcp.reload_if_changed().await {
                    Some(outcome) if outcome.has_changes() => {
                        tracing::info!(
                            added = outcome.added.len(),
                            changed = outcome.changed.len(),
                            removed = outcome.removed.len(),
                            "MCP 配置文件变化，已热重载"
                        );
                    }
                    Some(_) => tracing::debug!("MCP 配置文件指纹变化但条目无差异"),
                    None => {}
                }
            }
        })
        .await;
    });
}

/// 插件配置监测任务：周期检查 `plugins.json` 的指纹，变化即热重载。
///
/// 为何必须有：插件配置原先只在进程启动时读一次，外部新增/编辑/恢复 `plugins.json` 时
/// 运行中的进程毫无感知，必须重启才能生效——对 7x24 不重启的服务器等于配置永久漂移。
///
/// 更关键的用途（AI 自举）：**让 AI 能自己给自己写插件**。AI 可以
/// ① 起一个本地 HTTP 插件服务器（实现 `GET /manifest` + `POST /tools/<t>/invoke`）；
/// ② 写 `plugins.json` 指向它；③ 不重启就获得 `ex__<name>__<tool>` 工具并能立刻调用调试；
/// ④ 改插件代码/改 url/改 vars 后同样无需重启即生效。整条闭环不需要人工介入。
///
/// 单轮失败的处理与读数口径同 [`spawn_mcp_watch`]。
fn spawn_plugin_watch(state: SharedState) {
    let handle = state
        .residents
        .register(RESIDENT_PLUGIN_WATCH, PLUGIN_WATCH_INTERVAL_SECS);
    let registry = state.residents.clone();
    tokio::spawn(async move {
        let st = state.clone();
        resident::drive(registry, handle, move || {
            let state = st.clone();
            async move {
                if let Some(outcome) = state.plugins.reload_if_changed().await {
                    if outcome.has_changes() {
                        tracing::info!(
                            added = outcome.added.len(),
                            changed = outcome.changed.len(),
                            removed = outcome.removed.len(),
                            "插件配置文件变化，已热重载"
                        );
                    } else {
                        tracing::debug!("插件配置文件指纹变化但条目无差异");
                    }
                }
            }
        })
        .await;
    });
}

/// 把 agent::run_chat 包装成 autopilot::AgentRunner：
/// - 每次尝试创建独立任务（run）并等待执行完成（事件写入 run_events，可回看）；
/// - run_chat 返回 None → Err（具体原因见会话记录与日志）；
/// - 返回文本以 "[mock 模式]" 开头 → 视为未配置 LLM，返回明确错误。
///
/// panic 隔离：这次尝试专属的 run 由这里创建，若 `run_chat` panic（例如 `run_exec` 的
/// `debug_assert` 不变量被打破），`finalize_run` 不会执行 → 该 run 永久停在 running 且
/// 活跃 entry 泄漏。捕获后补一次终态收尾，再把 panic 转成 `Err` 交给上层的重试逻辑
/// （重试会新建 run，因此这里的失败不会污染后续尝试）。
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
            let run_id = run.id.clone();
            let st = state.clone();
            let rid = run_id.clone();
            use futures_util::FutureExt as _;
            let text = match std::panic::AssertUnwindSafe(agent::run_chat(st, rid))
                .catch_unwind()
                .await
            {
                Ok(t) => t,
                Err(panic) => {
                    let reason = agent::panic_message(&panic);
                    let location = agent::take_panic_location();
                    let detail = match &location {
                        Some(loc) => {
                            format!("无人值守执行内部错误（panic）: {reason}（位置 {loc}）")
                        }
                        None => format!("无人值守执行内部错误（panic）: {reason}"),
                    };
                    tracing::error!(run = %run_id, location = ?location, "无人值守任务执行 panic，已强制收尾为 error: {reason}");
                    if let Some(sink) = state.runs.sink_for_run(&run_id) {
                        let _ = sink.emit(&agent::ChatEvent::error(format!(
                            "任务执行时发生内部错误（panic），已中止：{reason}"
                        )));
                    }
                    state.db.finish_run_or_log(&run_id, "error", Some(&detail));
                    state.runs.finish(&run_id);
                    return Err(anyhow::anyhow!("任务执行 panic: {reason}"));
                }
            };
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
///
/// panic 隔离：子任务 run 在这里创建，若 `run_subagent` panic（例如 `run_exec` 的
/// `debug_assert_eq!` 不变量被打破），该子 run 会永久停在 `running`，并通过
/// `idx_runs_one_active` 锁死该子会话（子会话是真实会话，用户可打开并要求重跑）。
/// 这里捕获 panic 后补一次终态收尾（error + 释放活跃 entry），让子会话可再次使用。
fn make_subagent_runner() -> subagent::SubagentRunner {
    Arc::new(
        |state, session_id, task, tools, model_override, system_override| {
            Box::pin(async move {
                // 子代理的能力边界由**它自己的类型**决定（`subagent::child_tools` 解析）。
                // 这里不再传「继承父模式」：父模式只约束主任务，子代理按类型白名单裁剪。
                // 子 run 落库时不写 mode（`None`）——那是「主任务运行模式」这一列，
                // 子代理的工具限制不在它里面（见 `agent::run_subagent` 的 tools 参数）。
                let run = match state.runs.create_with_mode(&session_id, &task, None, None) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::warn!("子代理创建任务失败（同会话可能已有任务在运行）: {e:#}");
                        return None;
                    }
                };
                let run_id = run.id.clone();
                let st = state.clone();
                let rid = run_id.clone();
                use futures_util::FutureExt as _;
                // `model_override` 由 `subagent::run_single` 按「类型专属 / 子代理默认 / 父会话级指定」
                // 三层解析后传入，随 run 一起传给 `run_subagent`（执行期参数，不落库）。
                match std::panic::AssertUnwindSafe(agent::run_subagent(
                    st,
                    rid,
                    tools,
                    model_override,
                    system_override,
                ))
                .catch_unwind()
                .await
                {
                    Ok(text) => text,
                    Err(panic) => {
                        let reason = agent::panic_message(&panic);
                        let location = agent::take_panic_location();
                        let detail = match &location {
                            Some(loc) => {
                                format!("子代理执行内部错误（panic）: {reason}（位置 {loc}）")
                            }
                            None => format!("子代理执行内部错误（panic）: {reason}"),
                        };
                        tracing::error!(run = %run_id, location = ?location, "子代理任务执行 panic，已强制收尾为 error: {reason}");
                        if let Some(sink) = state.runs.sink_for_run(&run_id) {
                            let _ = sink.emit(&agent::ChatEvent::error(format!(
                                "子代理任务执行时发生内部错误（panic），已中止：{reason}"
                            )));
                        }
                        state.db.finish_run_or_log(&run_id, "error", Some(&detail));
                        state.runs.finish(&run_id);
                        None
                    }
                }
            })
        },
    )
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
        // 恢复调度同样要兜 panic：重启后自动续跑的任务若 panic，必须留下可解释的
        // error 终态并释放活跃位，否则用户既看不到原因、也无法再提交新任务。
        agent::spawn_run(state.clone(), run.id, true);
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
