//! 启动编排：bootstrap / 重启恢复 / 维护轮
//!
//! 本模块是 `boot` 子系统入口：用各子系统的 glob 导入取所需条目，子模块（app / cli /
//! runner / watch）再经 `use super::*` 共享这些绑定。

use crate::api::*;
use crate::engine::*;
use crate::integrations::*;
use crate::model::*;
use crate::platform::*;
use crate::security::*;
use crate::tools;

use std::sync::Arc;

use crate::platform::state::{AppState, SharedState};

pub(crate) mod app;
pub(crate) mod cli;
pub(crate) mod runner;
pub(crate) mod watch;

pub(crate) use self::app::*;
use self::cli::*;
use self::runner::*;
use self::watch::*;

/// 进程主体：日志与 panic hook → 启动编排 → 服务循环。
///
/// 住在 lib 里、bin 只留 `#[tokio::main]` 调 [`crate::run`]：这样 `cargo test -p app --lib`
/// 才是完整的单测入口，而 `main.rs` 不持有任何逻辑。
pub(crate) async fn run(args: Vec<String>) -> anyhow::Result<()> {
    // 瞬时问题（版本 / 用法）在**任何副作用之前**回答：不建日志、不碰数据目录。
    if wants_version(&args) {
        println!("coder {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if wants_help(&args) {
        print_help();
        return Ok(());
    }
    // 已删除的开关：**报错并以 2 退出**，不得静默忽略。
    //
    // 实测过的失效形态：传入 `--unattended` 时进程一句话不说就
    // 退回 HTTP 服务模式，然后因端口被占用报 `os error 10048` —— 用户完全看不出
    // 真实原因是「这个参数已经不存在了」。参数集变更必须留下可读的痕迹。
    if let Some(gone) = removed_switch(&args) {
        eprintln!(
            "coder: {gone} 已不再支持。本进程只有一个入口：自己作为服务端启动。\n\
             要自动跑任务请用 HTTP API（见 docs/CONFIGURATION.md）。\n\
             `coder --help` 查看当前支持的参数。"
        );
        std::process::exit(2);
    }

    // 日志：stdout + 落盘（`<数据目录>/logs/coder.log`，按天轮转）。
    // 为什么不能只写 stdout：本进程由看门狗拉起、无属主控制台，stdout 无处可去，
    // 重启即丢——线上故障只能靠用户复述。落盘不可用时 `init` 内部退回纯 stdout，
    // 不让「日志目录不可写」变成「服务起不来」。
    logging::init(&paths::data_dir());

    // 安装 panic 位置捕获 hook（只装一次）：让 `spawn_run` 的 catch_unwind 收尾能把
    // 「哪个文件哪一行 panic」写进 `runs.error`，而不是只留一句消息文本。
    agent::install_panic_location_hook();

    let state = bootstrap().await?;

    let port = server_port();
    // 局域网监听：设置 lan_enabled=1 时绑定 0.0.0.0（同网段设备可访问，含 localhost）；
    // 默认仅 127.0.0.1。开关在设置页改动后**立即生效**（无需重启），见 `spawn_lan_supervisor`。
    // 读失败不得冒充「没启用」（2026-11-24）：本函数签名是 `anyhow::Result`，启动路径
    // 本就该在库读不出来时失败退出，而不是静默绑到 127.0.0.1 —— 用户明明开了
    // 局域网访问，重启后却发现同网段连不上，而日志里没有任何记录。`Ok(None)`（确实
    // 没配）仍是「不启用」，那是正常情形。
    let lan_enabled = state.db.get_setting("lan_enabled")?.as_deref() == Some("1");
    let addr = lan_bind_addr(port, lan_enabled);
    // **监听绑定必须早于恢复调度与常驻任务**：端口被占时进程退出、看门狗重启，
    // 若此前已跑过 `recover_runs`，每次失败重启都会给同一批 run 的恢复计数 +1，
    // 第 4 次直接转 `interrupted`；常驻任务也会在真正开始服务前触发定时任务/维护写库。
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

    let app = http_app(state.clone());

    // 绑定成功之后才恢复上次中断的任务并拉起常驻任务（见上面绑定位置的说明）。
    recover_after_restart(state.clone()).await;
    activate(&state).await;

    // 局域网开关监听：设置页改动后**就地重建监听器**，无需重启进程。
    spawn_lan_supervisor(state.clone(), port, lan_enabled);

    // accept 循环由本任务驱动；监听器句柄可由 supervisor 在运行期整体替换
    // （见 `serve_swappable` 与 `LanListener` 的说明），因此「开关立即生效」不依赖进程重启。
    serve_swappable(lan_listener(), app).await;
    Ok(())
}

/// 启动序列：打开数据库 → 记录进程起始时刻 → 清历史命令输出落盘 → 建共享 HTTP client →
/// 建内置工具集 → 加载并连 MCP → 加载并连插件 → 装配 `AppState`。
///
/// **常驻任务不在这里拉起**：它们由监听绑定成功后的 [`activate`] 启动，避免端口绑定失败
/// 的每次看门狗重启都先跑一轮维护/定时写库。
pub(crate) async fn bootstrap() -> anyhow::Result<SharedState> {
    let data_dir = paths::data_dir();

    let db = db::Db::open(&data_dir)?;

    // 一次性回填：旧版自动导入的模型在库里没有 `source` 标记，不补的话新版界面会把
    // 它们全显示成「手动添加」（见 `settings::discovery::backfill_source_marker`）。
    // 失败只记 warn：它只影响界面的来源区分，不影响模型能否使用。
    match crate::config::settings::discovery::backfill_source_marker(&db) {
        Ok(0) => {}
        Ok(n) => tracing::info!(count = n, "已回填旧模型的来源标记（本机网关）"),
        Err(e) => tracing::warn!("回填模型来源标记失败（不影响使用）: {e:#}"),
    }

    // Tavily 密钥（settings 表 `tavily_api_keys`）：灌进进程级密钥池的「设置层」缓存。
    // 池本身仍是懒加载（首次调 tavily 工具时才建）——这里只把库里的值交给它。
    // 读库失败只记 warn、不阻断启动：池仍可回退到环境变量 / 密钥目录。
    match crate::tools::tavily::load_settings_keys(&db) {
        Ok(keys) if !keys.is_empty() => {
            tracing::info!(count = keys.len(), "Tavily：已从设置加载密钥");
            crate::tools::tavily::seed_settings_keys(keys);
        }
        Ok(_) => {}
        Err(e) => {
            tracing::warn!("读取 Tavily 密钥设置失败（将回退到环境变量 / 密钥目录）: {e:#}")
        }
    }

    // 记录进程起始时刻：健康端点的 uptime 从服务启动算起，而非首次探测算起。
    health::mark_start();

    // 启动维护：清理 >24h 的命令输出落盘文件（%TEMP%\coder-shell-tool\out-*.txt）
    // 与工具结果落盘文件（%TEMP%\coder-tool-output\tool-*.txt）。
    // 这些文件只为单轮任务回看服务，不清理会随运行时长无界增长（实测 7 天 23MB）。
    let removed = tools::exec::cleanup_spill_dir(std::time::Duration::from_secs(24 * 3600));
    let tool_dumps = tools::spill::cleanup_tool_outputs(std::time::Duration::from_secs(24 * 3600));
    if removed > 0 || tool_dumps > 0 {
        tracing::info!(
            count = removed,
            tool_outputs = tool_dumps,
            "启动维护：清理历史落盘文件"
        );
    }

    // 角色目录：`<数据目录>/Agents/example.md` 是示例参考文件——每次启动用最新
    // `EXAMPLE` 常量无条件覆盖它（不作为角色装载，只供照抄骨架）。
    crate::prompt::roles::ensure_example();

    // 全局共享带连接超时的 HTTP client（LLM 调用共用）
    let http = llm::build_client();
    let tools = Arc::new(tools::BuiltinTools::new());
    // MCP 客户端：加载配置并连接 eager server（失败仅标记，不阻塞启动）
    let mcp = Arc::new(mcp::McpManager::load(&data_dir));
    // 只连全局层的 eager server：项目层的根要等真实会话的 cwd 到来才登记
    // （启动期没有「当前工作区」这回事，拿进程工作目录充数正是旧缺陷）。
    mcp.connect_eager().await;
    tracing::info!(
        path = %mcp.config_path().display(),
        servers = mcp.status("").await.len(),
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
        tool_schema_cache: crate::tools::catalog::ToolSchemaCache::new(),
        data_dir: data_dir.clone(),
        residents: Arc::new(resident::ResidentRegistry::new()),
        goal: crate::platform::session_slot::GoalSlot::new(),
        active_todos: crate::platform::session_slot::TodoSlot::new(),
        compacting: Arc::new(crate::platform::compaction_gate::CompactionGate::new()),
    });

    // Goal 状态广播监听器：把每次运行时状态迁移写成 `ChatEvent::GoalState`，经该会话
    // 活跃 run 的 sink 发出去（没有活跃 run 时静默跳过，状态已落库）。监听器内部持
    // `Weak<AppState>`，不会与 `AppState.goal` 形成引用环。
    crate::engine::goal::install_listener(&state);

    // 后台任务终态回调：任务结束 → 结果回注所属会话（空闲时自动开一轮）。
    //
    // **为什么必须在这里登记**：`TaskManager` ⊂ `BuiltinTools` ⊂ `AppState`，
    // 它不可能反过来持有 `AppState`（循环依赖）。回调把依赖方向倒过来，
    // 而登记时机必须在 `AppState` 建好之后——早一行都拿不到 `state`。
    //
    // 未登记时终态不注入（单测路径不经此处）。
    {
        let st = state.clone();
        state
            .tools
            .set_finish_hook(Arc::new(move |f| background_inject::deliver(&st, f)));
    }

    // 「怎么开一轮」：同一套依赖倒置（与上面的 finish_hook 并列）。`background_inject` /
    // `schedule` / `subagent` 都要经 `agent::spawn_run`（带 panic 兜底）开轮，而 `runs`
    // 不能反过来依赖 `agent`（装配层成环），所以由持有执行器的这一层登记实现。
    // 回调只拿 `Weak`：持有 `Arc<AppState>` 会与 `AppState → RunManager → 回调`
    // 构成引用环（进程寿命内永不释放），而在签名里带 `SharedState` 又会让
    // `runs` 依赖 `state`、两者成环。升级失败（状态已销毁）时什么都不做——
    // 那时进程正在退出，开新轮本来也无意义。
    {
        let weak = Arc::downgrade(&state);
        state.runs.set_spawn_hook(Arc::new(move |run_id| {
            if let Some(st) = weak.upgrade() {
                agent::spawn_run(st, run_id.to_string());
            }
        }));
    }

    Ok(state)
}

/// 服务真正可用之后启动的副作用：周期维护、首次模型自举与各常驻任务。
///
/// 与 [`bootstrap`] 分开是因为它们都有写库/触发任务的副作用，必须在监听绑定成功之后才跑；
/// 否则端口被占导致的重启循环会在服务不可用期间不断触发定时任务、维护回收与模型发现。
async fn activate(state: &SharedState) {
    // 周期维护：7x24 不重启的进程不能在启动时清一次就算了——运行期间产生的落盘文件
    // 会随运行时长单调增长。这里按固定间隔回收，使磁盘占用有上界。
    spawn_maintenance(state.clone());

    // 首次启动的模型自举：模型列表为空时，从本机网关发现一次并落库。
    //
    // **只在这个条件下动手**：`llm_models` 非空时一个字段都不碰——那是用户配置过的库，
    // 自动发现没有资格往里塞条目（用户可能刻意只留两个模型，多塞 50 个就是灾难）。
    // 空列表则是「刚清库 / 首次安装」，此时任何模型都没有，填进去只有收益。
    //
    // 失败不致命：网关没起来时启动照常，设置页可以手动再点一次「发现本机网关」。
    autoconfig_local_models(state).await;

    // 模型的**周期同步**：把网关新增的模型补进来、把上游读数刷新到基线。
    //
    // 与上面那个自举不同，它**不写用户没同意过的东西**：只同步「已经带自动来源条目」的
    // 网关（即用户已经点过一次同步的），且跳过用户删过的条目；间隔可在设置页改（0 = 关）。
    spawn_model_sync(state.clone());

    // 定时任务：到点检查（见 `spawn_schedule_runner` 的间隔理由）。
    spawn_schedule_runner(state.clone());

    // MCP 配置监测：外部编辑/恢复 `mcp.json`（全局或项目级）后无需重启即可生效。
    spawn_mcp_watch(state.clone());

    // 插件配置监测：外部编辑/恢复 `plugins.json` 后无需重启即可生效。
    // 这是「AI 自己写 plugins.json 指向自建插件服务器、自主调试、给自己设计插件」的实现基础。
    spawn_plugin_watch(state.clone());

    tracing::info!("初始化完成 | 数据目录: {}", state.data_dir.display());
}

/// 首次启动的模型自举：模型列表为空时从本机网关发现一次并落库。
///
/// # 为什么只在「列表为空」时动手
///
/// 这是唯一能自动写用户配置的条件：`llm_models` 为空意味着没有任何模型可用（既没有默认
/// 模型也没有候选），此时不填等于服务不可用。列表非空则完全是用户的地盘——自动发现往
/// 里塞 50 条会把「我刻意只留两个」变成一屏噪声，而那种改动**没有任何提示**。
///
/// # 为什么在启动期做而不是只留按钮
///
/// 用户清库重建后的第一件事是打开界面问一句话；此时没有模型意味着**第一次交互必然失败**，
/// 而失败信息（「没有可用模型」）指向的是「去设置页配一个」，用户还得知道要配什么。
/// 启动期自举把这一步变成「打开就能用」。
///
/// 失败一律只记日志：网关没起来、key 不对、上游超时都不该阻止服务启动——设置页有手动入口。
async fn autoconfig_local_models(state: &SharedState) {
    let stored = match crate::config::settings::load_models_checked(&state.db) {
        Ok(v) => v,
        Err(e) => {
            // 读失败不猜：把「读不到」当空列表会覆盖用户配置（本仓 2026-10-29 事故同形）。
            tracing::warn!("启动自举：读取 llm_models 失败，跳过本地模型发现: {e:#}");
            return;
        }
    };
    if !stored.is_empty() {
        tracing::debug!("启动自举：模型列表已有内容，跳过本地模型发现");
        return;
    }
    let base = crate::config::settings::discovery::LOCAL_GATEWAY;
    let key = crate::config::settings::discovery::LOCAL_GATEWAY_KEY;
    let found = match crate::config::settings::discovery::discover(&state.http, base, key).await {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!("启动自举：发现本机模型失败（可在设置页手动重试）: {e:#}");
            return;
        }
    };
    if found.models.is_empty() {
        tracing::warn!(
            total = found.total,
            "启动自举：本机网关没有任何带元数据的模型（全部是占位行），未写入任何配置"
        );
        return;
    }
    // 写回与按钮 / 周期同步**同一条实现**（`apply_discovery`）：它包含「读不出就停」
    // 「跳过已忽略」「无改动不写」三条判据。此处列表刚从库里确认是空的，所以效果就是全量写入。
    match crate::config::settings::discovery::apply_discovery(&state.db, &found.models) {
        Ok(report) => {
            // 空库自举要顺手定一个默认模型：否则「有 43 个模型但所有用途都没绑定」，
            // 界面上的默认徽标是空的，用户还得先去另一个分区选一下。
            // 只在 `llm_active` **确实是空**时写：不能把用户在启动瞬间刚设好的值覆盖。
            let active = crate::config::settings::default_model_name_checked(&state.db);
            if let (Ok(a), Some(first)) = (active, found.models.first()) {
                if a.trim().is_empty() {
                    if let Err(e) = state.db.set_setting("llm_active", &first.name) {
                        tracing::warn!("启动自举：写默认模型失败: {e:#}");
                    }
                }
            }
            tracing::info!(
                added = report.added,
                skipped = found.skipped.len(),
                endpoint = %found.endpoint,
                "启动自举：已从本机网关写入模型列表"
            );
        }
        Err(e) => tracing::error!("启动自举：保存模型列表失败: {e:#}"),
    }
}

/// 启动**模型的周期同步**。
///
/// # 它做什么
///
/// 每 `MODEL_SYNC_TICK_SECS` 醒一次，若距上次同步已超过用户设的间隔（缺省 30 分钟）：
/// 对每个「已经有自动发现条目的网关」重新发一次 `/models`，把新模型补进列表、
/// 把上游读数刷到每条的基线。**一个已经生效的字段都不改**（只补不覆盖）。
///
/// # 三个边界
///
/// - **只同步已同意的网关**：目标端点从「带 `source=local_gateway` 的条目」里取。
///   用户从未点过同步的网关不碰——自动发现没有资格往空配置里塞 43 条。
/// - **用户删过的不再回来**：忽略清单由 `PUT /api/settings` 看差集自己维护，这里只看它。
/// - **失败不拦下一轮**：网关没起来时本轮记 `Err`（进 `failed_rounds` / `last_failure`，
///   **不进** `status`——外部程序连不上不是「重启本进程」能修的），且同样推迟到下一个间隔
///   再试，不会每 60 秒去敲一次死网关。
fn spawn_model_sync(state: SharedState) {
    let handle = state
        .residents
        .register(RESIDENT_MODEL_SYNC, MODEL_SYNC_TICK_SECS);
    let registry = state.residents.clone();
    // 上次真正发过同步的 Unix 秒（0 = 还没发过，即启动后第一轮就会跑）。
    //
    // 用 `AtomicU64` 而不是闭包里的 `let mut`：闭包每轮返回的 future 若借走
    // 闭包自身的可变借用，`FnMut() -> Fut` 就要求一个无法表达的生命周期。
    let last_at = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    tokio::spawn(async move {
        let st = state.clone();
        resident::drive(registry, handle, move || {
            let state = st.clone();
            let last_at = last_at.clone();
            async move { model_sync_round(&state, &last_at).await }
        })
        .await;
    });
}

/// 同步循环的**单轮**执行体（panic 隔离边界恰好是「一轮」）。
async fn model_sync_round(
    state: &SharedState,
    last_at: &std::sync::atomic::AtomicU64,
) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let interval = crate::config::settings::discovery::sync_interval_secs(&state.db);
    if interval == 0 {
        return Ok(()); // 用户在设置页关掉了
    }
    let now = crate::platform::clock::unix_secs();
    let last = last_at.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < interval {
        return Ok(());
    }
    // 目标端点：从「已经带自动来源的条目」取 `(base_url, api_key)`。
    // 不用 `load_models`（它把读失败降级成空表）：空表在这里会被读成「没有需要同步的网关」，
    // 于是库读失败一轮就静默不干活。
    let models = crate::config::settings::load_models_checked(&state.db)
        .map_err(|e| format!("读取模型列表失败: {e:#}"))?;
    let mut targets: Vec<(String, String)> = Vec::new();
    for m in models
        .iter()
        .filter(|m| m.source == crate::config::settings::discovery::SOURCE_LOCAL_GATEWAY)
    {
        let base = m.base_url.trim().to_string();
        if base.is_empty() {
            continue;
        }
        let pair = (base, m.api_key.clone());
        if !targets.contains(&pair) {
            targets.push(pair);
        }
        if targets.len() >= MAX_SYNC_ENDPOINTS {
            break;
        }
    }
    if targets.is_empty() {
        // 还没有任何自动发现条目（用户从未点过同步）：无事可做，但**算成功**——
        // 这不是失败，只是没有对象。
        last_at.store(now, Ordering::Relaxed);
        tracing::debug!("模型同步：没有带自动来源的网关，跳过本轮");
        return Ok(());
    }
    // 先落时间戳再干活：网关彻底死掉时也必须推迟到下一个间隔，不能每 60 秒敲一次。
    last_at.store(now, Ordering::Relaxed);
    let mut added = 0usize;
    let mut refreshed = 0usize;
    let mut failed: Vec<String> = Vec::new();
    for (base, key) in &targets {
        match crate::config::settings::discovery::discover(&state.http, base, key).await {
            Ok(d) => {
                match crate::config::settings::discovery::apply_discovery(&state.db, &d.models) {
                    Ok(r) => {
                        added += r.added;
                        refreshed += r.refreshed;
                    }
                    Err(e) => failed.push(format!("{base} 写库失败: {e:#}")),
                }
            }
            Err(e) => failed.push(format!("{base}: {e:#}")),
        }
    }
    if added > 0 || refreshed > 0 {
        tracing::info!(
            added,
            refreshed,
            endpoints = targets.len(),
            "模型同步：本轮到点同步完成"
        );
    } else {
        tracing::debug!(endpoints = targets.len(), "模型同步：上游读数无变化");
    }
    if !failed.is_empty() {
        // 部分失败也算「本轮未完成」：`failed_rounds` 与 `last_failure` 是它唯一的可见处。
        // 注意这**不进** `status`——网关是外部程序，重启本进程修不好它。
        return Err(failed.join("；"));
    }
    Ok(())
}

/// 重启后的遗留状态恢复。
///
/// 必须在 `bootstrap()` **之后**调用：恢复要读写 `runs` 表，而建表在 bootstrap 里。
pub(crate) async fn recover_after_restart(state: SharedState) {
    // 主 run：必须用 spawn_run 重新调度（不能用裸 tokio::spawn，否则 runs.status 永停 running）。
    recover_runs(state.clone()).await;
    // 目标恢复（qwen ACP 的 restore + activateRestoredWork）：对「有 goal_state 记录」的会话
    // 逐个恢复；**最新可恢复快照仍 active 且该会话没有活跃 run** 的，重绑宿主并激活续跑
    // （`bind_host` 自己会恢复激活并 `queueContinuation`）。有活跃 run 的会话让位——那一轮
    // 起跑时 dispatch 会 bind_host + begin_turn，收尾后走 resume_after_run。
    //
    // 顺序在 recover_runs 之后：被中断的 run 先重新排队（pending/running 行已可见，
    // `session_has_active_run` 按库判就能跳过这些会话，不依赖异步 dispatch 的注册时序）。
    match state.db.goal_state_record_sessions() {
        Ok(sessions) => {
            for session_id in sessions {
                match state.db.session_has_active_run(&session_id) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(
                            session = %session_id,
                            "启动恢复：判断会话有没有活跃任务失败，跳过该会话的 Goal 恢复: {error:#}"
                        );
                        continue;
                    }
                }
                crate::engine::agent::goal_host::bind_host(&state, &session_id);
                match crate::engine::goal::service(&state).restore(&state, &session_id) {
                    Ok(snapshot) => {
                        let active = snapshot.goal.as_ref().is_some_and(|goal| {
                            goal.status == crate::engine::goal::GoalStatus::Active
                        });
                        if active {
                            tracing::info!(
                                session = %session_id,
                                "启动恢复：Goal 仍 active，已重新绑定宿主并排定续跑"
                            );
                        }
                    }
                    Err(error) => tracing::warn!(
                        session = %session_id,
                        "启动恢复：恢复 Goal 失败: {}",
                        error.message()
                    ),
                }
            }
        }
        Err(error) => {
            tracing::warn!("启动恢复：读取有 Goal 记录的会话失败（本轮跳过 Goal 恢复）: {error:#}")
        }
    }
}

/// 维护周期（秒）：回收过期落盘文件、回收孤儿行、维护数据库空间。
///
/// 取 300（5 分钟）而非小时级：回收侧的成本很低（一次目录枚举 + 按 mtime 删除，
/// 加一条主键查询），而会话队列兜底、终态事件回收都依赖这个节奏。
/// 保留窗口（`MAINTENANCE_KEEP_SECS` = 24h）远大于本周期，不会误删新文件。
///
/// # 单轮最坏耗时必须 < `interval × 3`（`resident::STALL_TICK_MULTIPLE`）
///
/// 心跳取「最近一次**成功完成**」，停摆判据是 `age_secs > interval × 3`。于是一轮若
/// 跑满 900s，`/api/health` 会先报 `resident_stalled` 再自愈——那是**假警报**
/// （任务其实一直在干活），而 `resident_stalled` 是会让外部看门狗重启进程的降级码。
///
/// 实测这一轮目前离 900s 很远（`VACUUM` 在 11k 行库上是秒级，见 `db/storage.rs`），
/// 所以它是**边界说明**而不是已知缺陷。加新步骤（大目录对账、带重试的网络链路、
/// 逐文件镜像）时把这条算一下：它的最坏耗时决定了这条心跳还准不准——
/// **验证靠 `/api/health` 的 `residents[name=maintenance].last_round_ms`**（最近一次
/// **成功**轮次的耗时），不必靠猜，也不必把 `stalled` 当真耗时读。
pub(crate) const MAINTENANCE_INTERVAL_SECS: u64 = 300;
/// 落盘文件保留窗口：超过即回收。与启动维护一致（24h）。
const MAINTENANCE_KEEP_SECS: u64 = 24 * 3600;

/// 常驻任务名（同时是 `/api/health` 的 `residents[].name`）。
///
/// 名字是**读数契约**的一部分：改名会让监控侧基于旧名字的判据静默失配，
/// 因此集中在此声明并只此一处。
pub(crate) const RESIDENT_MAINTENANCE: &str = "maintenance";
pub(crate) const RESIDENT_MCP_WATCH: &str = "mcp_watch";
pub(crate) const RESIDENT_PLUGIN_WATCH: &str = "plugin_watch";
pub(crate) const RESIDENT_LAN_SUPERVISOR: &str = "lan_supervisor";
/// 定时任务的到点检查。名字进 `/api/health` 的 `residents[].name`（读数契约，只此一处）。
pub(crate) const RESIDENT_SCHEDULE: &str = "schedule";
/// 模型的周期同步（发现本机网关新模型 / 刷新上游基线）。
pub(crate) const RESIDENT_MODEL_SYNC: &str = "model_sync";

/// 模型同步循环的**打点**间隔（秒）。
///
/// 它**不是**同步间隔：真正的间隔是用户在设置页选的 `model_sync_interval_secs`
/// （缺省 30 分钟）。循环每 60 秒醒来一次，看一眼「到点了吗」就回去睡。
///
/// 为何不直接把间隔注册成 ticker：那样改完设置必须重启才能生效，而设置页的
/// 其它项都是当场生效的。60 秒的 ticker 每轮只读一个 settings 键，代价可忽略；
/// 停摆判据也变成「这个循环还在转吗」（3 × 60s），与用户选的同步间隔无关——
/// 否则把间隔设成 1 小时时，一次较慢的同步就会把 `stalled` 报成真。
pub(crate) const MODEL_SYNC_TICK_SECS: u64 = 60;
/// 单轮最多同步几个网关。
///
/// 上限的用途是给停摆判据一个可算的上界（`8 × FETCH_TIMEOUT_SECS` = 64s < 3 × tick）。
/// 实际数量就是用户配置过的、带自动来源的网关数（正常 1 个）。
const MAX_SYNC_ENDPOINTS: usize = 8;

/// 启动**定时任务**的到点检查：每 `schedule::TICK_SECS`（20s）看一眼有没有该跑的任务。
///
/// 三条设计取舍：
/// - **间隔 20s 而不是 60s**：`interval` 排期的下限是 60 秒，检查周期再大就会把
///   「每 60 秒」跑成「每 120 秒」。20 秒相对 60 秒留三倍余量，而每轮只是一条
///   索引查询（`idx_scheduled_tasks_due`），代价可忽略。
/// - **单轮有界**：一次最多触发 `schedule::MAX_TRIGGER_PER_ROUND` 条。进程停机一天后
///   会有很多条同时到点，一次全触发等于给自己造一波惊群，剩下的下一轮继续。
/// - **逐条独立成败**：`run_due` 内部对每条任务单独记成败，一条坏排期不影响其余任务；
///   真 panic 由 [`resident::drive`] 隔离，心跳与 panic 次数进 `/api/health`。
fn spawn_schedule_runner(state: SharedState) {
    let handle = state
        .residents
        .register(RESIDENT_SCHEDULE, crate::engine::schedule::TICK_SECS);
    let registry = state.residents.clone();
    tokio::spawn(async move {
        let st = state.clone();
        resident::drive(registry, handle, move || {
            let state = st.clone();
            async move {
                let report = crate::engine::schedule::run_due(&state);
                // 只有真发生了事才打一行：每 20 秒一条「什么都没发生」的日志会把有用
                // 的记录淹掉（`fired` / `skipped` / `failed` / `disabled` 全 0 = 无动作）。
                if report != crate::engine::schedule::RoundReport::default() {
                    tracing::info!(
                        fired = report.fired,
                        skipped = report.skipped,
                        failed = report.failed,
                        disabled = report.disabled,
                        "定时任务：本轮到点检查完成"
                    );
                }
                // 单条任务的成败由 `run_due` 逐条记录（它知道是哪一条），本轮本身
                // 跑了、也没任何事成败不明，所以这里总是 `Ok`：把某一条任务失败
                // 算成「循环没干成」只会让全局读数变噪（一条坏排期 = 永久 degraded）。
                Ok(())
            }
        })
        .await;
    });
}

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

/// 维护循环的**单轮**执行体（抽出为独立函数，使 panic 隔离边界恰好是「一轮」）。
async fn maintenance_round(state: &SharedState) -> Result<(), String> {
    let keep = std::time::Duration::from_secs(MAINTENANCE_KEEP_SECS);
    let spill = tools::exec::cleanup_spill_dir(keep);
    // 工具结果落盘（`%TEMP%\coder-tool-output`）：与命令输出落盘**同窗口、同判据实现**，
    // 但必须**单独调一次**——两处的文件名前缀不同，漏一处就是一类文件永不回收。
    let tool_dumps = tools::spill::cleanup_tool_outputs(keep);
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
    // 读失败不得静默跳过：来源少了现存会话的 cwd，那些目录下的过期 paste 本轮
    // 一个都不会被扫（磁盘单调增长），而一条日志都不留。与下面 `pins` 分支同形。
    match state.db.distinct_session_cwds() {
        Ok(session_cwds) => cwds.extend(session_cwds),
        Err(e) => {
            tracing::warn!("维护：读取会话 cwd 失败，本轮将漏掉它们的 paste 回收: {e:#}")
        }
    }
    // `pins` 读失败不得静默跳过：来源少了置顶工作区，那些孤儿 cwd 下的过期 paste
    // 就本永远不被扫（磁盘单调增长）。所以失败时显式告警，让“回收漏了一批”可被看见。
    match crate::workspace::pins::load(&state.db) {
        Ok(p) => cwds.extend(p),
        Err(e) => tracing::warn!("维护：读取置顶工作区失败，本轮将漏掉它们的 paste 回收: {e:#}"),
    }
    if let Ok(cwd) = std::env::current_dir() {
        cwds.push(cwd.to_string_lossy().to_string());
    }
    cwds.sort();
    cwds.dedup();
    for cwd in cwds {
        paste += routes::cleanup_paste_dir(&cwd, keep);
    }
    if spill > 0 || paste > 0 || tool_dumps > 0 {
        tracing::info!(
            spill_removed = spill,
            tool_outputs_removed = tool_dumps,
            paste_removed = paste,
            "周期维护：回收过期落盘文件"
        );
    }
    // 孤儿活跃 entry 兑底回收：内存注册了但 DB 已终态的 entry（异常退出路径残留）。
    // 长期不重启时这是唯一回收路径（与上方落盘文件回收同理，不能只挂启动期）。
    let stale = state.runs.prune_stale_entries();
    if stale > 0 {
        tracing::warn!("周期维护：回收孤儿活跃 entry {stale} 个");
    }
    // 恢复/停止标记的兜底清扫：正常路径由 `finish_run` 在同一终态事务里删掉，
    // 这里覆盖「request_cancel 与终态落库并发」的极小窗口与历史残留。
    // `settings` 不随运行时间无界增长（7x24 有界性）。
    match state.db.prune_run_control_keys() {
        Ok(0) => {}
        Ok(n) => tracing::info!(count = n, "周期维护：清理不在活跃任务上的恢复/停止标记"),
        Err(e) => tracing::warn!("周期维护：清理恢复/停止标记失败（下轮重试）: {e:#}"),
    }
    // 终态落库失败的重试：`finish_run_or_log` 入队，这里重试瞬时 DB 故障；
    // 否则 run 会停在 running，`idx_runs_one_active` 锁死会话直到下次重启。
    let (finish_attempted, finish_succeeded) = state.db.retry_pending_finishes();
    if finish_attempted > 0 {
        tracing::info!(
            attempted = finish_attempted,
            succeeded = finish_succeeded,
            pending = state.db.pending_finish_count(),
            "周期维护：终态落库重试"
        );
    }
    // 子代理结论的自愈：`on_child_finished` 只在 `finalize_run` 里调用，而写终态的路径不止一条
    // （panic 兜底 / 首轮 user 消息落库失败 / 重启恢复的 cancelled 与 interrupted / 无活跃 entry
    // 的取消）。那些路径上子代理的结论永远不会回到派发者，也没有任何日志——这里按库里的
    // 「终态 + 无交付认领」补齐，判据只此一处。`keep_secs` 与交付标记的保留窗口同一个值
    // （自愈窗口更宽的话，标记回收之后会把同一条结论再交付一遍）。
    let healed = subagent::heal_undelivered(state, MAINTENANCE_KEEP_SECS);
    if healed > 0 {
        tracing::info!(count = healed, "周期维护：子代理结论自愈完成");
    }
    // **会话级设置残留兜底回收**（2026-12 审查 P2 实测）：`session_models` /
    // `session_roles` 是 settings 里的两张 map，`Db::delete_session` 不碰它们——
    // 删除责任在调用方，而调用方不止一处（HTTP 删会话、定时任务收回空会话）。
    // 实测漏过一处：库里攒下了指向已删会话的 `session_presets` 条目，永远不回收。
    // 与上面的队列兜底推进同一条理由：清理不能只挂某一个入口。
    match state.db.all_session_ids() {
        Ok(alive) => {
            for (label, r) in [
                (
                    "会话级模型",
                    crate::config::session_models::prune_orphans(&state.db, &alive),
                ),
                (
                    "会话级思考等级",
                    crate::config::session_thinking::prune_orphans(&state.db, &alive),
                ),
                (
                    "会话级角色",
                    crate::config::session_roles::prune_orphans(&state.db, &alive),
                ),
            ] {
                match r {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(
                        count = n,
                        kind = label,
                        "周期维护：回收指向已删会话的设置残留"
                    ),
                    Err(e) => tracing::warn!(
                        kind = label,
                        "周期维护：{}残留回收失败（下轮重试）: {e:#}",
                        label
                    ),
                }
            }
        }
        Err(e) => tracing::warn!("周期维护：读取会话 id 集合失败，本轮不回收设置残留: {e:#}"),
    }
    // 会话队列的**兜底推进**：`promote_queued_run` 的调用点都是「某条特定终态路径」，
    // 新增一条就漏（实测「取消一个还没注册内存 entry 的 pending run」之后，该会话的
    // 队列永久停住：界面照旧显示「排队中」、重启也不自愈）。这里按**库里事实**判：
    // 有排队条目、该会话没有任何 pending/running run → 推一次。
    // 与上面两项同理：不能只挂在某条路径上，否则那一条路径出错就永远修不回来。
    match state.db.sessions_with_stalled_queue() {
        Ok(sessions) => {
            let mut promoted = 0;
            for sid in &sessions {
                if crate::engine::agent::promote_queued_run(state, sid) {
                    promoted += 1;
                }
            }
            if !sessions.is_empty() {
                tracing::info!(
                    stalled = sessions.len(),
                    promoted,
                    "周期维护：会话队列兜底推进"
                );
            }
        }
        Err(e) => tracing::warn!("周期维护：扫描停滞会话队列失败（下轮重试）: {e:#}"),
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
    let keep_secs = MAINTENANCE_KEEP_SECS;
    // `spawn_blocking` 的 `JoinError` 必须显式处理：`let _ = ...` 会把
    // 「阻塞任务 panic/被取消」与「正常完成」抹成同一种结果，而这一轮维护实际什么都没做。
    //
    // 同时对「这一轮没干成」给出**一个真实的返回值**：`maintain_storage` 逐项独立成败，
    // 有任一项没成就会带原因返回 `Err`——那正是「跑了但没成」的形态，交给
    // `resident::drive` 记进 `failed_rounds` / `last_failure`（不进 `status`：
    // 重启修不好磁盘紧张或单项竞争）。其余各项（文件回收 / 目录刷新）各自记一条
    // warn 并在下轮重试，不参与这个返回值：它们失败时本轮的核心工作（库空间回收）
    // 仍然做完了，报成「整轮失败」会让读数分不出真正要紧的事。
    match tokio::task::spawn_blocking(move || db.maintain_storage(keep_secs)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => {
            tracing::warn!("周期维护：数据库空间回收不完整: {e:#}");
            Err(format!("数据库空间回收不完整: {e:#}"))
        }
        Err(e) => {
            tracing::error!("周期维护：数据库维护阻塞任务异常结束（该轮未生效）: {e}");
            Err(format!("数据库维护阻塞任务异常结束: {e}"))
        }
    }
}
