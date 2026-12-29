//! 设置页：SettingsDto / purpose_views / 本机模型发现 / LAN URL 探测 / put_settings
//!

use super::*;

#[derive(serde::Serialize)]
pub(in crate::api::routes) struct SettingsDto {
    pub(in crate::api::routes) skills_dir: String,
    pub(in crate::api::routes) llm_models: Vec<crate::config::settings::ModelCfg>,
    pub(in crate::api::routes) llm_active: String,
    /// 会话标题生成专用的模型名（空 = 跟随默认模型）。
    ///
    /// 与 `llm_active` **并列**而不是共用：标题生成是辅助调用，用户有权让它走一个
    /// 更便宜的模型，而默认模型是主对话的。执行期只看 `Purpose::Title` 那条链。
    #[serde(default)]
    pub(in crate::api::routes) llm_title_model: String,
    /// 「优化指令」（输入区那个按钮）专用的模型名（空 = 跟随默认模型）。
    ///
    /// 与 `llm_title_model` 并列：两者都是**短输出**辅助调用，而主对话模型往往是最慢的
    /// 那个；用户有权为它们各挑一个便宜、快的。执行期只看 `Purpose::Polish` 那条链。
    #[serde(default)]
    pub(in crate::api::routes) llm_polish_model: String,
    /// `locate_code` 定位子循环专用的模型名（空 = 未绑定）。
    ///
    /// **不回落默认模型**：未绑定时该用途没有可用模型（`Purpose::Locate` 只有自己这一层）。
    #[serde(default)]
    pub(in crate::api::routes) llm_locate_model: String,
    /// 模型的周期同步间隔（秒；`0` = 关闭）。
    ///
    /// 后端已钳到 `0 | MIN_SYNC_INTERVAL_SECS..=MAX_SYNC_INTERVAL_SECS`，前端拿到的就是生效值——
    /// 不在前端再钳一次（两份判据必然漂移，「界面上 5 秒、实际跑 5 分钟」就是那样货的）。
    pub(in crate::api::routes) model_sync_interval_secs: u64,
    /// 用户删掉、不再同步回来的模型引用（`(base_url, model)`）。
    ///
    /// 写入方是服务端（`PUT /api/settings` 看差集自己落库），读侧只用它回答
    /// 「已忽略 N 个」并提供「全部恢复」。
    pub(in crate::api::routes) model_sync_ignored:
        Vec<crate::config::settings::discovery::ModelRef>,
    /// **各用途的解析结果**（主对话 / 默认模型）：界面据此显示
    /// 「这个用途实际在用哪个模型、值来自哪一层、哪条绑定失效了」。
    ///
    /// 为什么由后端算而不是前端推：解析链只有一处实现（`settings::resolve_model`），
    /// 前端再算一遍就一定会与执行期用到的模型分叉——那是本功能最坏的失效形态。
    #[serde(default)]
    pub(in crate::api::routes) model_purposes: Vec<PurposeView>,
    /// 模型名 → 引用它的用途描述（界面用来提示「删这个会影响谁」）。
    #[serde(default)]
    pub(in crate::api::routes) model_references: std::collections::BTreeMap<String, Vec<String>>,
    /// 全局默认思考等级（`settings::THINKING_LEVEL_KEY`；空串 = 未指定 = 不发送任何思考参数）。
    ///
    /// 与模型条目里那个同名 `thinking_level` 的区别只在**层级**：模型级非空时它胜出，
    /// 否则用这一条。生效链的唯一实现在 `settings::thinking_plan_for`。
    ///
    /// 为什么必须有全局一级：模型库往往是「发现本机网关」一次导入四十几条，逐条都是空串，
    /// 于是请求体里一个思考字段都不发——用户看到的是「思考等级写了却完全不起作用」。
    #[serde(default)]
    pub(in crate::api::routes) thinking_level: String,
    /// 思考等级的**可选项与预算映射**（前端不再硬编码这张表，改数值只需改一处）。
    #[serde(default)]
    pub(in crate::api::routes) thinking: ThinkingOptions,
    /// 是否监听局域网（0.0.0.0）供同网段设备访问；保存后**立即生效**（无需重启，见 `spawn_lan_supervisor`）。
    #[serde(default)]
    pub(in crate::api::routes) lan_enabled: bool,
    /// 开启局域网时本机供设备访问的地址列表（如 `["http://192.168.1.5:7610"]`）。
    #[serde(default)]
    pub(in crate::api::routes) lan_urls: Vec<String>,
    /// 局域网访问口令（非回环来源必须出示；见 `crate::security::auth`）。
    /// 进程启动时保证已生成。能读到本响应说明已通过鉴权（或来自本机回环），
    /// 因此回显它是安全的——设置页需要把它显示出来才能复制给其它设备。
    #[serde(default)]
    pub(in crate::api::routes) lan_token: String,
    /// 普通对话里 `ask_user_question` 的等待上限（秒）。超时即作废本次提问、由模型自行决策。
    #[serde(default)]
    pub(in crate::api::routes) ask_timeout_secs: u64,
    /// `/goal` 持久目标总开关（生效值）。关闭时目标工具不再下发、续跑停止。
    #[serde(default)]
    pub(in crate::api::routes) goal_enabled: bool,
    /// 单个目标 token 预算（生效值；`0` = 无上限；缺省 30_000_000；上限 300_000_000）。
    #[serde(default)]
    pub(in crate::api::routes) goal_token_budget: i64,
    /// 单个目标最大轮次（生效值；`0` = 无上限；上限 10_000）。
    #[serde(default)]
    pub(in crate::api::routes) goal_max_turns: i64,
    /// 单个目标最大活跃分钟（生效值；`0` = 无上限；上限 10_080）。
    #[serde(default)]
    pub(in crate::api::routes) goal_max_active_minutes: i64,
    /// 模型可提议目标：`alwaysAsk`（缺省）| `disabled`。
    #[serde(default)]
    pub(in crate::api::routes) goal_model_proposed: String,
    /// **Tavily 多 API 密钥**（`settings` 表 `tavily_api_keys`，JSON 字符串数组）。
    ///
    /// 与 `llm_models[].api_key` / `lan_token` 同一条口径：真实值存 settings 表、
    /// `GET /api/settings` 回显（本响应只在鉴权后/本机回环可取）——设置页需要它才能编辑。
    /// 密码池优先级：本项非空时独占；空则回退到 `TAVILY_API_KEYS` 环境变量 / 密钥目录。
    #[serde(default)]
    pub(in crate::api::routes) tavily_api_keys: Vec<String>,
}

/// 一个「模型用途」的视图行。
#[derive(serde::Serialize)]
pub(in crate::api::routes) struct PurposeView {
    /// `chat`（主对话）
    pub(in crate::api::routes) kind: String,
    /// 用户为该用途**显式绑定**的模型名（空 = 跟随上一层）
    pub(in crate::api::routes) bound: String,
    /// 实际生效的模型名（空 = 当前无可用模型）
    pub(in crate::api::routes) effective: String,
    /// 该用途是否被**显式绑定**（空 = 跟随上一层；界面据此显示「跟随默认」而非一个空下拉）
    pub(in crate::api::routes) configured: bool,
    /// 生效值来自哪一层（`settings::ModelSource` 的 snake_case 名）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api::routes) source: Option<crate::config::settings::ModelSource>,
    /// 该用途链条上被跳过的绑定（已删 / 已停用）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::api::routes) problems: Vec<String>,
}

/// 思考配置的可选项与当前状态（前端据此渲染下拉与徽标，不再自己维护一张表）。
#[derive(serde::Serialize)]
pub(in crate::api::routes) struct ThinkingOptions {
    /// 等级（从低到高）。`off` 是最低那一档 —— 「不指定等级」是**另一个**语义
    /// （不发送任何思考参数），由前端单独给一项空值。
    pub(in crate::api::routes) levels: Vec<&'static str>,
    /// 思考参数的发送格式（含 `auto`）。
    pub(in crate::api::routes) formats: Vec<&'static str>,
    /// `reasoning_effort` 三态（`auto` / `on` / `off`）。
    pub(in crate::api::routes) effort_modes: &'static [&'static str],
    /// 思考参数被上游 4xx 拒绝、已自动降级的模型名。
    ///
    /// 降级是静默的（任务照常成功），不展示出来用户就永远不会知道
    /// 自己设的等级其实一个字段都没发出去 —— 「失效必须可见」。
    pub(in crate::api::routes) degraded: Vec<String>,
}

impl ThinkingOptions {
    fn current() -> Self {
        Self {
            levels: crate::model::thinking::level_names(),
            formats: crate::model::thinking::format_names(),
            effort_modes: crate::model::thinking::EFFORT_MODES,
            degraded: crate::model::llm::thinking_rejected_models(),
        }
    }
}

/// 组装各用途的解析视图。
///
/// 每一项都是 `settings::resolve_model` 的**投影**，不在这里重算任何东西：
/// 前端再推一遍必然与执行期分叉，而分叉的表现是「界面说 A、实际用 B」。
fn purpose_views(state: &SharedState) -> Vec<PurposeView> {
    let db = &state.db;
    let chat = crate::config::settings::resolve_model(
        db,
        crate::config::settings::Purpose::Chat { session_id: None },
    );
    let title = crate::config::settings::resolve_model(db, crate::config::settings::Purpose::Title);
    let polish =
        crate::config::settings::resolve_model(db, crate::config::settings::Purpose::Polish);
    let locate =
        crate::config::settings::resolve_model(db, crate::config::settings::Purpose::Locate);
    // 绑定名只读一次：它是两个字段的共同事实源，读两遍时中间若有一次读库抖动，
    // `bound` 与 `configured` 会对同一件事给出相反答案（一个空、一个非空）。
    let bound = crate::config::settings::default_model_name(db);
    let title_bound = crate::config::settings::title_model_name(db);
    let polish_bound = crate::config::settings::polish_model_name(db);
    let locate_bound = crate::config::settings::locate_model_name(db);
    vec![
        PurposeView {
            kind: "chat".into(),
            bound: bound.clone(),
            effective: chat
                .model
                .as_ref()
                .map(|m| m.name.clone())
                .unwrap_or_default(),
            source: chat.source,
            problems: chat.problems,
            configured: !bound.is_empty(),
        },
        // 标题这一行的 `bound` 为空时前端会显示「跟随上一层」——那正是真实语义
        // （标题链的第二层就是默认模型）。
        PurposeView {
            kind: "title".into(),
            bound: title_bound.clone(),
            effective: title
                .model
                .as_ref()
                .map(|m| m.name.clone())
                .unwrap_or_default(),
            source: title.source,
            problems: title.problems,
            configured: !title_bound.is_empty(),
        },
        PurposeView {
            kind: "polish".into(),
            bound: polish_bound.clone(),
            effective: polish
                .model
                .as_ref()
                .map(|m| m.name.clone())
                .unwrap_or_default(),
            source: polish.source,
            problems: polish.problems,
            configured: !polish_bound.is_empty(),
        },
        // 代码定位这一行没有「跟随默认模型」：未绑定就是没有可用模型（见 `Purpose::Locate`）。
        PurposeView {
            kind: "locate".into(),
            bound: locate_bound.clone(),
            effective: locate
                .model
                .as_ref()
                .map(|m| m.name.clone())
                .unwrap_or_default(),
            source: locate.source,
            problems: locate.problems,
            configured: !locate_bound.is_empty(),
        },
    ]
}

/// 本地网关模型发现（`POST /api/models/discover-local`）。
///
/// 请求体：`{ base_url?, api_key? }`。缺省值只用于**本机网关**（`LOCAL_GATEWAY`），
/// 不是「随便猜一个上游」——设置页的「同步本机网关」按钮就是这么调的。
///
/// 行为：请求 `{base}/models` → 只留「有数据」的条目 → **只补不覆盖**地并入模型列表（
/// 已有的条目只刷上游基线，生效字段一个不动）→ 落库。返回
/// `{ok, endpoint, total, usable, added, refreshed, ignored, skipped, models, active}`。
///
/// why 写库（而不是只回一份候选让前端自己 PUT）：前端拿到的 `LlmModel` 与后端
/// `ModelCfg` 是两份结构，前端再序列化一遍必然漂移；而且「补哪些、留哪些」的判据
/// （按 `(base_url, model)` 判重、不覆盖用户手改的字段、跳过删过的条目）属于服务端规则，
/// 写在前端就成了第二份实现。
///
/// **网络请求在锁外、读—改—写在锁内**：一次发现最长 8 秒，把读库之后的整段时间占住
/// 锁会让用户在这期间的保存被静默写回旧值（写锁与理由见 `settings::models_write_lock`）。
pub(in crate::api::routes) async fn discover_local_models(
    State(state): State<SharedState>,
    Json(req): Json<LocalDiscoveryReq>,
) -> Response {
    let base = if req.base_url.trim().is_empty() {
        crate::config::settings::discovery::LOCAL_GATEWAY.to_string()
    } else {
        req.base_url.trim().to_string()
    };
    let key = if req.api_key.trim().is_empty() {
        crate::config::settings::discovery::LOCAL_GATEWAY_KEY.to_string()
    } else {
        req.api_key.trim().to_string()
    };
    let discovered =
        match crate::config::settings::discovery::discover(&state.http, &base, &key).await {
            Ok(d) => d,
            Err(e) => return server_err(e.context("发现本地模型失败")),
        };

    // 读—改—写回整份（含忽略清单）的唯一实现。读失败/坏值会在这里停下来，
    // 不会把库里的模型配置覆盖成「只有新发现的模型」。
    let report =
        match crate::config::settings::discovery::apply_discovery(&state.db, &discovered.models) {
            Ok(r) => r,
            Err(e) => return server_err(e.context("写入模型列表失败，未做任何改动")),
        };
    // 这次读失败**不得**压成空串：那会让响应仍是 `ok:true` 却报 `active:""`，
    // 把一次读库故障说成「没有生效模型」。与同函数其它读/写失败同口径——走 `server_err`。
    // （`apply_discovery` 的 `MergeReport` 只有计数，不含 active，无法复用。）
    let active = match crate::config::settings::default_model_name_checked(&state.db) {
        Ok(v) => v,
        Err(e) => return server_err(e.context("读取当前默认模型失败")),
    };
    Json(serde_json::json!({
        "ok": true,
        "endpoint": discovered.endpoint,
        "total": discovered.total,
        "usable": discovered.usable,
        "added": report.added,
        // 「新增了 N 条」与「上游读数变了 N 条」是两件事，分开报：前者影响列表，
        // 后者影响的是「上游报的值 / 你填的值」那个对照。
        "refreshed": report.refreshed,
        // 用户删过的条目不会再被加回来；这个数字回答「为什么只有 43 而不是 50」。
        "ignored": report.ignored,
        "skipped": discovered.skipped,
        "models": discovered.models,
        "active": active,
    }))
    .into_response()
}

/// `POST /api/models/discover-local` 的请求体。
#[derive(Deserialize)]
pub(in crate::api::routes) struct LocalDiscoveryReq {
    #[serde(default)]
    pub(in crate::api::routes) base_url: String,
    #[serde(default)]
    pub(in crate::api::routes) api_key: String,
}

pub(in crate::api::routes) async fn get_settings(State(state): State<SharedState>) -> Response {
    let get = |k: &str| -> Result<String, anyhow::Error> {
        Ok(state.db.get_setting(k)?.unwrap_or_default())
    };
    let lan_enabled = match get("lan_enabled") {
        Ok(v) => v == "1",
        Err(e) => return server_err(e),
    };
    let lan_token = match get(crate::security::auth::TOKEN_KEY) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    let skills_dir = match state.db.get_setting("skills_dir") {
        Ok(Some(v)) => v,
        Ok(None) => crate::prompt::skills::resolve_dir(&state.db)
            .to_string_lossy()
            .into_owned(),
        Err(e) => return server_err(e),
    };
    let llm_active = match get("llm_active") {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    let llm_title_model = match get(crate::config::settings::TITLE_MODEL_KEY) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    let llm_polish_model = match get(crate::config::settings::POLISH_MODEL_KEY) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    let llm_locate_model = match get(crate::config::settings::LOCATE_MODEL_KEY) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    // 探测放最后：`lan_urls()` 要起一次 `netstat -rn` 子进程并枚举网卡，而上面任何一次
    // 读库失败都会以 500 收场。先做完所有可能失败的读，再付这笔开销——否则 DB 故障时
    // 每次打开设置页都白跑一个子进程（见 `.coder/rules/7x24服务器标准.md` 的有界性要求）。
    //
    // **必须进阻塞线程池**（2026-12 审查 P3）：`netstat -rn` 在本机实测 104~110 ms，
    // 而 `Command::output()` 是同步的——它会占住一个 tokio worker 线程去等子进程结束
    // 并读完管道。同文件里 `collect_files` / `save_paste` / `pick_workspace` /
    // `preview_file` / `polish::prepare` 都已进 `spawn_blocking`，只有这里漏网。
    // `JoinError` 如实报错，不给空列表（空列表会让前端以为「没有可访问的局域网地址」）。
    let lan_urls = if lan_enabled {
        match tokio::task::spawn_blocking(lan_urls).await {
            Ok(v) => v,
            Err(e) => return server_err(anyhow::anyhow!("探测局域网地址失败: {e}")),
        }
    } else {
        Vec::new()
    };
    // 会话级模型指定也是引用：改名/删除模型时那些会话会静默回落。读失败**不得**当成
    // 「没有会话指定」，也不得降级成空表——空表会让提示行凭一个读故障就说「没人用它」，
    // 用户据此删掉一个正在服役的模型。与上方每一次读同口径：读不出就 500，让用户重试。
    let session_models = match crate::config::session_models::load_checked(&state.db) {
        Ok(m) => m,
        Err(e) => return server_err(e),
    };
    let model_references = match crate::config::settings::references(&state.db, &session_models) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    // 忽略清单读不出就读不出 500：降级成空数组会让界面说「已忽略 0 个」，
    // 而用户随之点「全部恢复」的那一下会把真实清单抹掉（与 `model_references` 同一条判据）。
    let model_sync_ignored = match crate::config::settings::discovery::load_ignored(&state.db) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    // Tavily 密钥（settings 表）：读库失败一律 500——不得回空列表当「没配」。
    let tavily_api_keys = match crate::tools::tavily::load_settings_keys(&state.db) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    // 目标预算三档（与运行时归一同源；0 = 无上限）。
    let budgets = crate::engine::goal::settings::display_budgets(&state.db);
    Json(SettingsDto {
        skills_dir,
        llm_models: crate::config::settings::load_models(&state.db),
        llm_active,
        llm_title_model,
        llm_polish_model,
        llm_locate_model,
        model_purposes: purpose_views(&state),
        model_references,
        model_sync_interval_secs: crate::config::settings::discovery::sync_interval_secs(&state.db),
        model_sync_ignored,
        thinking_level: crate::config::settings::default_thinking_level(&state.db),
        thinking: ThinkingOptions::current(),
        lan_enabled,
        lan_urls,
        lan_token,
        ask_timeout_secs: crate::engine::ask::setting_ask_timeout(&state.db),
        goal_enabled: crate::engine::goal::settings::goal_enabled(&state.db),
        goal_token_budget: budgets.0,
        goal_max_turns: budgets.1,
        goal_max_active_minutes: budgets.2,
        goal_model_proposed: crate::engine::goal::settings::model_proposed_wire(&state.db)
            .to_string(),
        tavily_api_keys,
    })
    .into_response()
}

/// 探测本机局域网 IPv4 地址列表（供移动设备访问）。
///
/// 主路径：解析 `netstat -rn` 的默认路由（目的 0.0.0.0）对应的**本机接口 IP**。
/// 这是「真正能出局域网」的网卡——物理网卡有默认路由，而 VMware/Hyper-V 等
/// 虚拟网卡没有默认路由，天然被排除。Clash TUN 也有默认路由但地址落在
/// 198.18.0.0/15 fake-ip 保留段，显式排除。
///
/// 兜底：netstat 解析失败时枚举全部 IPv4，按名称/网段特征剔除虚拟网卡。
/// 返回形如 `http://192.168.1.5:7610`。无候选时返回空 Vec。
pub(in crate::api::routes) fn lan_urls() -> Vec<String> {
    let port = crate::boot::server_port();
    let mut ips = default_route_ips();
    if ips.is_empty() {
        ips = fallback_physical_ips();
    }
    let mut out: Vec<String> = ips
        .into_iter()
        .filter(|ip| !is_clash_fake_ip(*ip) && !ip.is_loopback() && !ip.is_unspecified())
        .map(|ip| format!("http://{ip}:{port}"))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// 是否为 Clash/Meta TUN 的 fake-ip 保留段（198.18.0.0/15）：这类地址只在代理
/// 虚拟网卡上出现，局域网设备无法访问。
fn is_clash_fake_ip(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 198 && o[1] & 0xFE == 18
}

/// 解析 `netstat -rn` 中默认路由（`0.0.0.0  0.0.0.0  <网关>  <接口IP>`）的接口 IP。
/// Windows 下物理网卡必有默认路由；虚拟网卡（VMware/Hyper-V）没有。
fn default_route_ips() -> Vec<std::net::Ipv4Addr> {
    let out = match std::process::Command::new("netstat").arg("-rn").output() {
        Ok(o) => o.stdout,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&out);
    let mut ips = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // 默认路由行：目的=0.0.0.0 掩码=0.0.0.0 网关=任意 接口IP=本机地址
        if fields.len() >= 5 && fields[0] == "0.0.0.0" && fields[1] == "0.0.0.0" {
            if let Ok(ip) = fields[3].parse::<std::net::Ipv4Addr>() {
                ips.push(ip);
            }
        }
    }
    ips
}

/// 兜底：枚举本机全部 IPv4（get_if_addrs），剔除虚拟/代理网卡特征。
fn fallback_physical_ips() -> Vec<std::net::Ipv4Addr> {
    let Ok(ifs) = get_if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    ifs.into_iter()
        .filter_map(|iface| match iface.ip() {
            std::net::IpAddr::V4(v4) => Some((iface.name.to_lowercase(), v4)),
            _ => None,
        })
        .filter(|(name, ip)| {
            !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !is_clash_fake_ip(*ip)
                && ![
                    "vmnet",
                    "virtual",
                    "hyper-v",
                    "vethernet",
                    "bluetooth",
                    "tailscale",
                    "zerotier",
                    "docker",
                    "wsl",
                    "loopback",
                ]
                .iter()
                .any(|k| name.contains(k))
        })
        .map(|(_, ip)| ip)
        .collect()
}

/// 上下文压缩预览（`GET /api/sessions/:id/compact`）：这次点下去大概是什么情况。
///
/// 只估算不写库，因此不拒绝「有活跃任务」——前端需要它来把按钮说准（已到/未到阈值、
/// 大概多少 token），而活跃判定已经包含在响应里。
pub(in crate::api::routes) async fn compact_preview(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match crate::engine::agent::manual_compact_preview(&state, &id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => not_found_or_server(e),
    }
}

/// 手动压缩上下文（`POST /api/sessions/:id/compact`）。
///
/// 返回 `{compacted, dropped_count, tokens_before, tokens_after, summary_id, reason}`。
/// 三种结果必须分得清，否则界面会「什么都没变但弹一个成功」：
/// - `compacted=true` → 真的写了检查点；
/// - `compacted=false` → 没改任何库，附人话 `reason`（内容太少 / 压不动）；
/// - HTTP 错误 → 有任务在跑、未配置模型、摘要调用或落库失败（历史未被改动）。
pub(in crate::api::routes) async fn compact_now(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match crate::engine::agent::manual_compact(&state, &id).await {
        Ok(r) => Json(serde_json::json!({
            "compacted": r.compacted,
            "dropped_count": r.dropped_count,
            "tokens_before": r.tokens_before,
            "tokens_after": r.tokens_after,
            "summary_id": r.summary_id,
            "reason": r.reason,
        }))
        .into_response(),
        Err(e) => not_found_or_server(e),
    }
}

/// 把失败分流成「客户端可修正」与「服务端自己坏了」两类。
///
/// 手动压缩的失败原因里有一半是**一句话人话**（“该会话有任务正在执行…”、“未配置可用的模型…”），
/// 必须直接回给客户端显示；而 `server_err` 会把它抹成「服务端内部错误」，
/// 用户就再也看不到“等任务结束再压缩”这句话。
///
/// 另一半是**服务端自己坏了**（读库/写库失败、落库失败），必须走 `server_err`：
/// 它不回显内部措辞、会写 error 日志、并在文案里带可检索的错误编号。
/// 判据是 [`is_server_fault`]（产生侧标的类型），不是文案——库故障的文案
/// （`database is locked`）永远匹配不上业务白名单。
///
/// **超时单列成 504**（与 `routes/polish.rs` 同一档）：它与「客户端的请求不合法」是
/// 相反的两类故障——连接一直好好的，只是上游模型没在预算内回话。混进 400 会让
/// `describeError` 把它当成「改改输入再试」，而正确处置是重试或换模型。
pub(in crate::api::routes) fn not_found_or_server(e: anyhow::Error) -> Response {
    match compact_error_status(&e) {
        // 服务端故障：详情只进日志（`server_err` 自带 err_id），不回显原文。
        StatusCode::INTERNAL_SERVER_ERROR => server_err(e),
        StatusCode::NOT_FOUND => session_not_found(),
        status => error_response(
            status,
            crate::platform::text::truncate_chars(&e.to_string(), 500),
        ),
    }
}

/// 手动压缩失败 → HTTP 状态码（**唯一实现**；[`not_found_or_server`] 与用例共用）。
///
/// 为什么把它单独抽出来、并让用例直接调：状态码是**跨端契约**——前端 `describeError`
/// 按 404 / 504 / 400 分三档给不同文案（会话不存在 / 上游超时 / 改输入再试）。
/// 若用例自己复制一遍 `if` 链，它守的就是自己的副本，实现改坏了照样绿。
///
/// 504 这一档是最新补的（2026-11-22 实测缺陷：20s 处客户端先超时，用户看到
/// 「请求超时：服务在期限内没有响应」而服务一直在正常摘要）。它与 400 分档的理由：
/// 连接一直好好的，只是上游模型没在预算内回话——正确处置是重试或换模型，
/// 而不是「改改输入」。
pub(in crate::api::routes) fn compact_error_status(e: &anyhow::Error) -> StatusCode {
    // 最高优先级：产生侧已标注「这是基础设施失败」（读库/写库/落库）。
    // 它必须排在一切文案白名单之前——库坏了不是「你请求写错了」，
    // 而库故障的文案（`database is locked` / `数据库连接锁已中毒`）永远匹配不上白名单。
    if is_server_fault(e) {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    let msg = e.to_string();
    if msg.contains("会话不存在") {
        StatusCode::NOT_FOUND
    } else if msg.contains("本次压缩超时") {
        StatusCode::GATEWAY_TIMEOUT
    } else {
        StatusCode::BAD_REQUEST
    }
}

/// `PUT /api/settings` 的请求体：**只接受下面这些可写项**，其余字段一概拒收。
///
/// # 为什么要 `deny_unknown_fields`
///
/// 本仓已经有过同形状的事故：某个设置项在**读侧**存在，而写侧没有同名字段——前端 PUT
/// 上去被 serde **静默丢掉**，且返回 204。用户改了、刷新又被改回去，而服务端日志、
/// 响应、前端提示**都没有任何异常**。
///
/// 拒收未知字段把这类「契约漂移」从静默变成 422：客户端要么改对，要么立刻看见。
/// 代价是前端**不得**把 `GET /api/settings` 的响应原样回传（那里面还有
/// `model_purposes` / `model_references` / `thinking` / `lan_urls` 等派生只读字段）。
/// 前端 `SettingsPatch`（`frontend/src/api/types.ts`）需与本结构体字段集保持同步；原
/// `frontend/gates/settingsContract.test.mjs` 已随 2026-12 前端重写删除，当前无机械门禁。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::api::routes) struct SettingsPut {
    pub(in crate::api::routes) skills_dir: Option<String>,
    pub(in crate::api::routes) llm_models: Option<Vec<crate::config::settings::ModelCfg>>,
    pub(in crate::api::routes) llm_active: Option<String>,
    /// 会话标题生成专用的模型名（空串 = 清除绑定、回到跟随默认模型）。
    ///
    /// 与 `llm_active` **分开处理**：改模型列表时不得连带重置它（那条路径上的 2026-10-29
    /// 事故就是这么来的——`llm_active` 被无条件 `or_else(|| models.first())` 静默换掉）。
    /// 这里只认「显式传了才写」，并且写完不再做任何推导。
    #[serde(default)]
    pub(in crate::api::routes) llm_title_model: Option<String>,
    /// 「优化指令」专用的模型名（空串 = 清除绑定、回到跟随默认模型）。与 `llm_title_model`
    /// 同一条形态：只认「显式传了才写」，不在写入时重算任何东西。
    #[serde(default)]
    pub(in crate::api::routes) llm_polish_model: Option<String>,
    /// `locate_code` 定位子循环专用的模型名（空串 = 清除绑定；**不回落默认模型**）。
    #[serde(default)]
    pub(in crate::api::routes) llm_locate_model: Option<String>,
    /// 模型的周期同步间隔（秒）。`0` = 关闭；其余钳到 `MIN..=MAX`（写错一个数字
    /// 不该让整份设置存不进去，与 `ask_timeout_secs` 同口径）。
    #[serde(default)]
    pub(in crate::api::routes) model_sync_interval_secs: Option<u64>,
    /// 忽略清单的**整份替换**。
    ///
    /// 唯一合法的写入场景是界面上那个「全部恢复」按钮（提交空数组）。为什么允许它可写：
    /// 「算了，还是把我删的那些都同步回来」是**用户意图**，服务端无从推导——
    /// 前端不可能知道用户删过哪些（它只看到当前列表）。
    /// 其余时候这里不传，忽略清单的增删由服务端自己维护（见 `model_sync_removed`）。
    #[serde(default)]
    pub(in crate::api::routes) model_sync_ignored:
        Option<Vec<crate::config::settings::discovery::ModelRef>>,
    /// 本次**被用户删掉**的条目（前端删除行时传）。
    ///
    /// 为什么这个必须由前端说：差集分不清「删了这条」与「改了这条的名字」——
    /// 两者在新列表里一模一样。而后果完全不同：前者要记忽略（否则下一轮同步把它加回来），
    /// 后者绝不能记（否则用户改完名，旧 id 的条目永远同步不回来）。
    /// 为什么它不是「服务端事实」：库里的终态确实只剩新列表，但**这个终态是怎么来的**
    /// （删了一条 vs 改了一条）只有做动作的那一侧知道。
    /// 不传时退回差集推断（兼容旧前端与直连 API）。
    #[serde(default)]
    pub(in crate::api::routes) model_sync_removed:
        Option<Vec<crate::config::settings::discovery::ModelRef>>,
    /// 全局默认思考等级（空串 = 未指定 = 不发送任何思考参数）。
    ///
    /// 归一为 `crate::model::thinking::Level` 的标准写法；认不出的词当作空串（宽容，
    /// 与模型级 `thinking_level` 同一条归一规则）。写它会**清空整份思考降级记忆**：
    /// 用户改了默认就该重新给一次机会，而降级记忆按模型名记——只清一个是无从谈起。
    #[serde(default)]
    pub(in crate::api::routes) thinking_level: Option<String>,
    /// 局域网监听开关（保存后立即生效，无需重启）
    #[serde(default)]
    pub(in crate::api::routes) lan_enabled: Option<bool>,
    /// 普通对话提问超时（秒，1..；范围钳制在 `ask::ASK_TIMEOUT_MIN_SECS..=MAX`）。
    #[serde(default)]
    pub(in crate::api::routes) ask_timeout_secs: Option<u64>,
    /// `/goal` 持久目标总开关。关闭时目标工具不下发、续跑停止。
    #[serde(default)]
    pub(in crate::api::routes) goal_enabled: Option<bool>,
    /// 单个目标 token 预算（`0` / `-1` = 无上限；正整数按 cap 归一化）。
    #[serde(default)]
    pub(in crate::api::routes) goal_token_budget: Option<i64>,
    /// 单个目标最大轮次（`0` / `-1` = 无上限；正整数按 cap 归一化）。
    #[serde(default)]
    pub(in crate::api::routes) goal_max_turns: Option<i64>,
    /// 单个目标最大活跃分钟（`0` / `-1` = 无上限；正整数按 cap 归一化）。
    #[serde(default)]
    pub(in crate::api::routes) goal_max_active_minutes: Option<i64>,
    /// 模型可提议目标：`alwaysAsk`（缺省）| `disabled`。
    #[serde(default)]
    pub(in crate::api::routes) goal_model_proposed: Option<String>,
    /// **Tavily 多 API 密钥**（整份替换；空数组 = 清除设置层密钥，回退到环境变量/密钥目录）。
    ///
    /// 清洗（去首尾空白 / 丢空串 / 去重）后写 `settings.tavily_api_keys`，并**立即重建
    /// 进程级密钥池**（设置层密钥热生效，不用重启）。
    #[serde(default)]
    pub(in crate::api::routes) tavily_api_keys: Option<Vec<String>>,
}

pub(in crate::api::routes) async fn put_settings(
    State(state): State<SharedState>,
    Json(req): Json<SettingsPut>,
) -> Response {
    let put = |k: &str, v: &Option<String>| -> Result<(), anyhow::Error> {
        if let Some(val) = v {
            state.db.set_setting(k, val)?;
        }
        Ok(())
    };
    let result = (|| -> anyhow::Result<()> {
        put("skills_dir", &req.skills_dir)?;
        if let Some(level) = &req.thinking_level {
            // 归一在写入侧做：库里只存标准写法，读取侧（`default_thinking_level`）才不用
            // 把「High」「 high 」这类同义写法再容错一遍。
            let norm = crate::model::thinking::Level::parse(level)
                .map(|l| l.as_str().to_string())
                .unwrap_or_default();
            state
                .db
                .set_setting(crate::config::settings::THINKING_LEVEL_KEY, &norm)?;
            // 降级记忆是按模型名记的，而这一改动影响的是「所有未单独指定等级的模型」，
            // 因此整份清空（与单模型保存时只清那一个的分工）。
            crate::model::llm::clear_thinking_rejections();
        }
        if let Some(lan) = req.lan_enabled {
            // 局域网监听开关：写 settings；常驻的 `spawn_lan_supervisor` 会在 ≤2s 内读到并
            // 就地切换监听地址（无需重启）。
            //
            // **防火墙规则也由它一处施加**（`apply_lan_firewall`），这里不再另起线程。
            // 此前这里是 `std::thread::spawn(apply_lan_firewall)`，与 supervisor 的那条
            // 成对并发：两个 `netsh advfirewall` 同时操作同名规则，结果取决于谁后落地，
            // 于是「开关拨了、规则却是反的」，且没有任何报错（`netsh` 的输出被忽略）。
            // 唯一的权威收敛点是 supervisor——它每轮先看「想要的状态 vs 当前状态」，
            // 有差异才施加，天然幂等且与监听切换同步。
            state
                .db
                .set_setting("lan_enabled", if lan { "1" } else { "0" })?;
        }
        if let Some(models) = &req.llm_models {
            // 默认模型的选择规则（2026-10-29 修，勿改成无条件回落 `models.first()`）：
            //
            // ① 显式传了 `llm_active` → 用它；
            // ② 没传 → **保留库里现有的值**，只要它还在新列表里；
            // ③ 只有在「库里为空」或「那个模型已经不在了」（改名/删除）时才回落第一个。
            //
            // 为何必须这样：前端「改模型」只发 `llm_models`（不发 `llm_active`），而旧实现
            // 在 ② 的情形直接 `or_else(|| models.first())` —— 于是**动任何一个模型的任何一个
            // 字段，默认模型就会被静默重置成列表第一个**。2026-10-29 真实事故：改了一个模型的
            // 上下文窗口，默认模型从 Qwen3.8 Max 被静默换成列表首项，后续回合全跑在另一个
            // 上游上、额度耗尽，而界面上“默认”徽标也跟着换了——用户只看到“额度莫名其妙没了”。
            // **读要用 `_checked`**：读失败时把 `current` 当成空串，会让下面那个
            // `keep` 判据得到「库里那个模型不在新列表里」，于是**默认模型被静默重置成
            // 列表第一个**——与 2026-10-29 那次事故同形（只是触发原因变成一次瞬时读失败）。
            let current = crate::config::settings::default_model_name_checked(&state.db)?;
            let active = match &req.llm_active {
                Some(a) => a.clone(),
                None => {
                    let keep = !current.is_empty() && models.iter().any(|m| m.name == current);
                    if keep {
                        current
                    } else {
                        models.first().map(|m| m.name.clone()).unwrap_or_default()
                    }
                }
            };
            // 读—改—写**全在锁内**（`settings::models_write_lock`）：周期同步的
            // 「读库」与「写库」之间夹着一次网络请求（最长 8 秒），不锁就会把用户
            // 这一次保存整份写回旧值，而两边都返回成功。
            let _guard = crate::config::settings::models_write_lock();
            let stored = crate::config::settings::load_models_checked(&state.db)?;
            let mut incoming = models.clone();
            // 上游基线是**服务端写的事实**，前端整份提交时不带它（它不属于表单）。
            // 不搬过来的后果：改一下上下文窗口，那条的「上游报的是多少」就被静默擦掉。
            let carried =
                crate::config::settings::discovery::carry_baseline(&mut incoming, &stored);
            // 删了就不再同步回来 / 加回来就不再忽略。
            //
            // 两条来源，**显式优先**：
            //   ① `model_sync_removed`（前端在删除行时传）——它知道「用户按的是删除」，
            //      而差集分不清删除与改名（两者在差集里长得一模一样）。
            //   ② 差集（兜底：直连 API 或旧前端）。不兜底会漏掉真实删除。
            match crate::config::settings::discovery::load_ignored(&state.db) {
                Ok(mut ignored) => {
                    let mut tomb = crate::config::settings::discovery::tombstone_explicit(
                        &mut ignored,
                        &stored,
                        req.model_sync_removed.as_deref().unwrap_or_default(),
                    );
                    // 显式清掉的不重复算（它们本来也不会进差集分支）。
                    // **空列表不是「删了很多」**：那叫「清空模型库」，它的语义是「不要这些模型了」，
                    // 而不是「以后也别再同步回来」。把 50 条全记成忽略＝用户下次想同步回来时，
                    // 得先去面板里点「全部恢复」——而那时他已经忘了自己是怎么把库清空的。
                    // （实测踩到：清空后 ignored=49、再同步 added=0，看起来像“同步坏了”。）
                    if !incoming.is_empty() {
                        tomb += crate::config::settings::discovery::tombstone_deleted(
                            &mut ignored,
                            &stored,
                            &incoming,
                        );
                    }
                    let cleared = crate::config::settings::discovery::reconcile_ignored(
                        &mut ignored,
                        &incoming,
                    );
                    if tomb > 0 || cleared > 0 {
                        crate::config::settings::discovery::save_ignored(&state.db, &ignored)?;
                        tracing::info!(
                            tomb = tomb,
                            cleared = cleared,
                            total = ignored.len(),
                            "模型同步：忽略清单已更新"
                        );
                    }
                }
                // 读不出就**跳过记账**但照存模型：一个坏掉的忽略清单不该让用户
                // 连模型都改不了。降级要留痕（上面已经 warn），不能静默。
                Err(e) => {
                    tracing::warn!("忽略清单读不出，本次跳过同步记账（模型列表照常保存）: {e:#}")
                }
            }
            crate::config::settings::save_models(&state.db, &incoming, &active)?;
            if carried > 0 {
                tracing::debug!(carried, "模型保存：已搬回上游基线（不参与任何执行路径）");
            }
            // 用户改了模型配置 → 清掉这些模型的「思考参数被上游拒绝」记忆，
            // 重新给一次机会（否则改了格式/等级，降级记忆还在，新配置永远不会被尝试）。
            // 降级记忆按**上游 model id**（`cfg.model`）记，显示名不一定是同一个字符串，
            // 所以两个都清（只清 `name` 时改名后的那条永远解不了降级）。
            for m in &incoming {
                crate::model::llm::forget_thinking_rejection(&m.name);
                crate::model::llm::forget_thinking_rejection(&m.model);
            }
        } else if let Some(active) = &req.llm_active {
            // 仅切换当前模型。
            //
            // **空串不等于「把默认模型清掉」**：前端从不发空串来表达意图（`SettingsPatch` 的
            // 可选字段不传就是不改），而空串一旦写进去，所有「跟随默认」的用途就落在 mock 上。
            // 真实的坑（ 2026-12 部署后手动验 API 时踩到）：只发 `{model_sync_ignored: []}`
            // （“全部恢复”按钮就是这种只改一项的补丁），而旧实现把 `active` 读成了空串并写入，
            // 于是模型全部回来但默认模型变成空——用户在界面上只看到一个空掉的“默认”徽标。
            if active.trim().is_empty() {
                tracing::debug!("收到空的 llm_active，忽略（清默认模型不是一个合法意图）");
            } else {
                state.db.set_setting("llm_active", active)?;
            }
        }
        // 标题模型绑定：**原样写入**（含空串 = 清除绑定、跟随默认）。
        //
        // 不做「名字不在列表里就回落默认」这类推导：那会让「先改绑、后加模型」的两步操作
        // 中的第一步静默失效；而失效绑定本身由 `resolve_model` 跳过并记 problem，
        // 界面上的「N 处失效」徽标会如实显示。
        if let Some(title_model) = &req.llm_title_model {
            state
                .db
                .set_setting(crate::config::settings::TITLE_MODEL_KEY, title_model.trim())?;
        }
        if let Some(polish_model) = &req.llm_polish_model {
            state.db.set_setting(
                crate::config::settings::POLISH_MODEL_KEY,
                polish_model.trim(),
            )?;
        }
        if let Some(locate_model) = &req.llm_locate_model {
            state.db.set_setting(
                crate::config::settings::LOCATE_MODEL_KEY,
                locate_model.trim(),
            )?;
        }
        // 模型周期同步间隔：钳制后写库，常驻任务下一轮就读到（无需重启）。
        if let Some(secs) = req.model_sync_interval_secs {
            let effective =
                crate::config::settings::discovery::save_sync_interval(&state.db, secs)?;
            tracing::info!(secs = effective, "模型同步：间隔已更新（0 = 关闭）");
        }
        // 忽略清单的整份替换（目前唯一的合法调用是界面上的「全部恢复」）。
        if let Some(list) = &req.model_sync_ignored {
            crate::config::settings::discovery::save_ignored(&state.db, list)?;
            tracing::info!(total = list.len(), "模型同步：忽略清单已被整份替换");
        }
        // 提问设置：钳制到合法范围后写库。钳制（而不是 400 拒绝）
        // 与其它设置的宽容口径一致：写错一个数字不该让整份设置存不进去。
        if let Some(secs) = req.ask_timeout_secs {
            let clamped = secs.clamp(
                crate::engine::ask::ASK_TIMEOUT_MIN_SECS,
                crate::engine::ask::ASK_TIMEOUT_MAX_SECS,
            );
            state.db.set_setting(
                crate::engine::ask::SETTING_ASK_TIMEOUT,
                &clamped.to_string(),
            )?;
        }
        // 目标设置：键常量统一住 `goal::settings`（与运行时读设置同一处）；负数按 `-1`（无上限）落库。
        if let Some(on) = req.goal_enabled {
            state.db.set_setting(
                crate::engine::goal::settings::GOAL_ENABLED_KEY,
                if on { "1" } else { "0" },
            )?;
        }
        if let Some(budget) = req.goal_token_budget {
            let budget = if budget < 0 { -1 } else { budget };
            state.db.set_setting(
                crate::engine::goal::settings::GOAL_TOKEN_BUDGET_KEY,
                &budget.to_string(),
            )?;
        }
        if let Some(turns) = req.goal_max_turns {
            let turns = if turns < 0 { -1 } else { turns };
            state.db.set_setting(
                crate::engine::goal::settings::GOAL_MAX_TURNS_KEY,
                &turns.to_string(),
            )?;
        }
        if let Some(minutes) = req.goal_max_active_minutes {
            let minutes = if minutes < 0 { -1 } else { minutes };
            state.db.set_setting(
                crate::engine::goal::settings::GOAL_MAX_ACTIVE_MINUTES_KEY,
                &minutes.to_string(),
            )?;
        }
        if let Some(mode) = req.goal_model_proposed.as_deref() {
            let mode = if mode.trim().eq_ignore_ascii_case("disabled") {
                "disabled"
            } else {
                "alwaysAsk"
            };
            state
                .db
                .set_setting(crate::engine::goal::settings::GOAL_MODEL_PROPOSED_KEY, mode)?;
        }
        if let Some(keys) = &req.tavily_api_keys {
            // Tavily 密钥：清洗后落 settings 表，并**立即重建进程级密钥池**（热生效）。
            crate::tools::tavily::save_settings_keys(&state.db, keys)?;
            crate::tools::tavily::set_settings_keys(keys.clone());
            tracing::info!(
                count = crate::tools::tavily::settings_keys().len(),
                "Tavily 密钥已更新（密钥池已重建）"
            );
        }
        Ok(())
    })();
    if let Err(e) = result {
        return server_err(e);
    }
    StatusCode::NO_CONTENT.into_response()
}
