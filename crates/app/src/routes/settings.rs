//! 设置页：SettingsDto / purpose_views / model-catalog / LAN URL 探测 / put_settings
//!

use super::*;

#[derive(serde::Serialize)]
pub(in crate::routes) struct SettingsDto {
    pub(in crate::routes) skills_dir: String,
    pub(in crate::routes) llm_models: Vec<crate::settings::ModelCfg>,
    pub(in crate::routes) llm_active: String,
    /// 会话标题生成专用的模型名（空 = 跟随默认模型）。
    ///
    /// 与 `llm_active` **并列**而不是共用：标题生成是辅助调用，用户有权让它走一个
    /// 更便宜的模型，而默认模型是主对话的。执行期只看 `Purpose::Title` 那条链。
    #[serde(default)]
    pub(in crate::routes) llm_title_model: String,
    /// 「优化指令」（输入区那个按钮）专用的模型名（空 = 跟随默认模型）。
    ///
    /// 与 `llm_title_model` 并列：两者都是**短输出**辅助调用，而主对话模型往往是最慢的
    /// 那个；用户有权为它们各挑一个便宜、快的。执行期只看 `Purpose::Polish` 那条链。
    #[serde(default)]
    pub(in crate::routes) llm_polish_model: String,
    /// **各用途的解析结果**（主对话 / 默认模型）：界面据此显示
    /// 「这个用途实际在用哪个模型、值来自哪一层、哪条绑定失效了」。
    ///
    /// 为什么由后端算而不是前端推：解析链只有一处实现（`settings::resolve_model`），
    /// 前端再算一遍就一定会与执行期用到的模型分叉——那是本功能最坏的失效形态。
    #[serde(default)]
    pub(in crate::routes) model_purposes: Vec<PurposeView>,
    /// 模型名 → 引用它的用途描述（界面用来提示「删这个会影响谁」）。
    #[serde(default)]
    pub(in crate::routes) model_references: std::collections::BTreeMap<String, Vec<String>>,
    /// 思考等级的**可选项与预算映射**（前端不再硬编码这张表，改数值只需改一处）。
    #[serde(default)]
    pub(in crate::routes) thinking: ThinkingOptions,
    /// 是否监听局域网（0.0.0.0）供同网段设备访问；保存后**立即生效**（无需重启，见 `spawn_lan_supervisor`）。
    #[serde(default)]
    pub(in crate::routes) lan_enabled: bool,
    /// 开启局域网时本机供设备访问的地址列表（如 `["http://192.168.1.5:7610"]`）。
    #[serde(default)]
    pub(in crate::routes) lan_urls: Vec<String>,
    /// 局域网访问口令（非回环来源必须出示；见 `crate::auth`）。
    /// 进程启动时保证已生成。能读到本响应说明已通过鉴权（或来自本机回环），
    /// 因此回显它是安全的——设置页需要把它显示出来才能复制给其它设备。
    #[serde(default)]
    pub(in crate::routes) lan_token: String,
    /// 普通对话里 `ask_user_question` 的等待上限（秒）。超时即作废本次提问、由模型自行决策。
    #[serde(default)]
    pub(in crate::routes) ask_timeout_secs: u64,
    /// `/goal` 持久目标总开关（生效值）。关闭时三个目标工具不再下发、
    /// 自动续跑停止、`/goal` 命令返回 400。
    #[serde(default)]
    pub(in crate::routes) goal_enabled: bool,
    /// 单个目标的 token 预算上限（生效值；`0` = 不设上限）。
    #[serde(default)]
    pub(in crate::routes) goal_max_token_budget: i64,
    /// 新建目标/恢复时默认的轮次预算（生效值；`-1` = 不限；可选值见
    /// `goal::MAX_TURNS_CHOICES`）。Qoder 设置项 `chatSession.goalMaxTurns`。
    #[serde(default)]
    pub(in crate::routes) goal_max_turns: i64,
}

/// 一个「模型用途」的视图行。
#[derive(serde::Serialize)]
pub(in crate::routes) struct PurposeView {
    /// `chat`（主对话）
    pub(in crate::routes) kind: String,
    /// 用户为该用途**显式绑定**的模型名（空 = 跟随上一层）
    pub(in crate::routes) bound: String,
    /// 实际生效的模型名（空 = 当前无可用模型）
    pub(in crate::routes) effective: String,
    /// 该用途是否被**显式绑定**（空 = 跟随上一层；界面据此显示「跟随默认」而非一个空下拉）
    pub(in crate::routes) configured: bool,
    /// 生效值来自哪一层（`settings::ModelSource` 的 snake_case 名）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::routes) source: Option<crate::settings::ModelSource>,
    /// 该用途链条上被跳过的绑定（已删 / 已停用）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::routes) problems: Vec<String>,
}

/// 思考配置的可选项与当前状态（前端据此渲染下拉与徽标，不再自己维护一张表）。
#[derive(serde::Serialize)]
pub(in crate::routes) struct ThinkingOptions {
    /// 等级（从低到高）。`off` 是最低那一档 —— 「不指定等级」是**另一个**语义
    /// （不发送任何思考参数），由前端单独给一项空值。
    pub(in crate::routes) levels: Vec<&'static str>,
    /// 思考参数的发送格式（含 `auto`）。
    pub(in crate::routes) formats: Vec<&'static str>,
    /// `reasoning_effort` 三态（`auto` / `on` / `off`）。
    pub(in crate::routes) effort_modes: &'static [&'static str],
    /// 思考参数被上游 4xx 拒绝、已自动降级的模型名。
    ///
    /// 降级是静默的（任务照常成功），不展示出来用户就永远不会知道
    /// 自己设的等级其实一个字段都没发出去 —— 「失效必须可见」。
    pub(in crate::routes) degraded: Vec<String>,
}

impl ThinkingOptions {
    fn current() -> Self {
        Self {
            levels: crate::thinking::level_names(),
            formats: crate::thinking::format_names(),
            effort_modes: crate::thinking::EFFORT_MODES,
            degraded: crate::llm::thinking_rejected_models(),
        }
    }
}

/// 组装各用途的解析视图。
///
/// 每一项都是 `settings::resolve_model` 的**投影**，不在这里重算任何东西：
/// 前端再推一遍必然与执行期分叉，而分叉的表现是「界面说 A、实际用 B」。
fn purpose_views(state: &SharedState) -> Vec<PurposeView> {
    let db = &state.db;
    let chat =
        crate::settings::resolve_model(db, crate::settings::Purpose::Chat { session_id: None });
    let title = crate::settings::resolve_model(db, crate::settings::Purpose::Title);
    let polish = crate::settings::resolve_model(db, crate::settings::Purpose::Polish);
    // 绑定名只读一次：它是两个字段的共同事实源，读两遍时中间若有一次读库抖动，
    // `bound` 与 `configured` 会对同一件事给出相反答案（一个空、一个非空）。
    let bound = crate::settings::default_model_name(db);
    let title_bound = crate::settings::title_model_name(db);
    let polish_bound = crate::settings::polish_model_name(db);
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
    ]
}

#[derive(Deserialize)]
pub(super) struct CatalogQuery {
    /// 查询词（模型 id 或它的一部分）。空 = 返回空表（不返回全量）。
    pub(in crate::routes) q: Option<String>,
    /// 返回条数（缺省 20，上限 `model_catalog::MAX_SEARCH_LIMIT`）。
    pub(in crate::routes) limit: Option<usize>,
}

/// 模型目录候选查询（`GET /api/model-catalog?q=glm-5.3`）。
///
/// 供设置页「自动填充」使用：用户输入 Model ID 时列出目录里的匹配项及其参数。
/// **只读**，不触发任何网络请求——数据来自常驻维护任务维护的本地缓存。
pub(in crate::routes) async fn model_catalog_search(
    State(state): State<SharedState>,
    AxumQuery(q): AxumQuery<CatalogQuery>,
) -> Response {
    let query = q.q.unwrap_or_default();
    let limit = q
        .limit
        .unwrap_or(crate::model_catalog::DEFAULT_SEARCH_LIMIT);
    let Some(snap) = state.catalog.snapshot() else {
        // 还没有任何目录（首次启动且尚未拉取成功）。**如实报出**而不是空表：
        // 前端据此显示「目录还没就绪」，而不是让用户以为「上游没有这个模型」。
        return Json(serde_json::json!({
            "ready": false,
            "updated_at": serde_json::Value::Null,
            "age_secs": serde_json::Value::Null,
            "results": [],
        }))
        .into_response();
    };
    let results = crate::model_catalog::search(&snap, &query, limit);
    Json(serde_json::json!({
        "ready": true,
        "updated_at": snap.updated_at,
        "age_secs": snap.age_secs(),
        "results": results,
    }))
    .into_response()
}

/// 本地网关模型发现（`POST /api/model-catalog/local`）。
///
/// 请求体：`{ base_url?, api_key? }`。缺省值只用于**本机网关**（`LOCAL_GATEWAY`），
/// 不是「随便猜一个上游」——设置页的「发现本地模型」按钮就是这么调的。
///
/// 行为：请求 `{base}/models` → 只留「有数据」的条目 → **只补不覆盖**地并入模型列表 →
/// 落库。返回 `{discovered, added, usable, total, skipped, models, active}`。
///
/// 为什么写库（而不是只回一份候选让前端自己 PUT）：前端拿到的 `LlmModel` 与后端
/// `ModelCfg` 是两份结构，前端再序列化一遍必然漂移；而且「补哪些、留哪些」的判据
/// （按 name 去重、不覆盖用户手改的字段）属于服务端规则，写在前端就成了第二份实现。
pub(in crate::routes) async fn discover_local_models(
    State(state): State<SharedState>,
    Json(req): Json<LocalDiscoveryReq>,
) -> Response {
    let base = if req.base_url.trim().is_empty() {
        crate::settings::discovery::LOCAL_GATEWAY.to_string()
    } else {
        req.base_url.trim().to_string()
    };
    let key = if req.api_key.trim().is_empty() {
        crate::settings::discovery::LOCAL_GATEWAY_KEY.to_string()
    } else {
        req.api_key.trim().to_string()
    };
    let discovered = match crate::settings::discovery::discover(&state.http, &base, &key).await {
        Ok(d) => d,
        Err(e) => return server_err(e.context("发现本地模型失败")),
    };

    // 读—改—写回整份：`llm_models` 是单键 JSON 数组，只补不覆盖需要看到全量。
    // 读失败必须上抛（`load_models` 读失败会返回空表 ⇒ 覆盖掉用户全部配置）。
    let mut models = match state.db.get_setting("llm_models") {
        Ok(Some(raw)) if !raw.trim().is_empty() => {
            match serde_json::from_str::<Vec<crate::settings::ModelCfg>>(&raw) {
                Ok(v) => v,
                Err(e) => {
                    // 解析失败不得当成空表继续写：那会把一份坏值覆盖成「只有新发现的模型」，
                    // 用户原有的条目全部消失，且没有任何错误提示。
                    return server_err(
                        anyhow::anyhow!(e).context("库里 llm_models 不是合法 JSON，拒绝覆盖写入"),
                    );
                }
            }
        }
        Ok(_) => Vec::new(),
        Err(e) => return server_err(e.context("读取现有模型列表失败，未做任何改动")),
    };
    let before = models.len();
    let added = crate::settings::discovery::merge_into(&mut models, &discovered.models);
    let active = crate::settings::default_model_name_checked(&state.db).unwrap_or_default();
    // 没有任何新增时也写一次：这一步是幂等的，且能让「发现成功但已全部存在」与
    // 「发现失败」在界面之外可区分（写库成功即真实）。
    if added > 0 || models.len() != before {
        if let Err(e) = crate::settings::save_models(&state.db, &models, &active) {
            return server_err(e.context("保存模型列表失败"));
        }
    }
    Json(serde_json::json!({
        "ok": true,
        "endpoint": discovered.endpoint,
        "total": discovered.total,
        "usable": discovered.usable,
        "added": added,
        "skipped": discovered.skipped,
        "models": discovered.models,
        "active": active,
    }))
    .into_response()
}

/// `POST /api/model-catalog/local` 的请求体。
#[derive(Deserialize)]
pub(in crate::routes) struct LocalDiscoveryReq {
    #[serde(default)]
    pub(in crate::routes) base_url: String,
    #[serde(default)]
    pub(in crate::routes) api_key: String,
}

/// 手动刷新模型目录（`POST /api/model-catalog/reload`）。
///
/// 与 `POST /api/mcp/reload` 同口径：不必等下一轮维护。失败返回 500 并保留现有缓存。
pub(in crate::routes) async fn model_catalog_reload(State(state): State<SharedState>) -> Response {
    match crate::model_catalog::refresh(&state.catalog, &state.http, &state.data_dir).await {
        Ok(n) => Json(serde_json::json!({
            "ok": true,
            "models": n,
            "updated_at": state.catalog.snapshot().map(|s| s.updated_at),
        }))
        .into_response(),
        Err(e) => server_err(e.context("刷新模型目录失败（已保留现有缓存）")),
    }
}

pub(in crate::routes) async fn get_settings(State(state): State<SharedState>) -> Response {
    let get = |k: &str| -> Result<String, anyhow::Error> {
        Ok(state.db.get_setting(k)?.unwrap_or_default())
    };
    let lan_enabled = match get("lan_enabled") {
        Ok(v) => v == "1",
        Err(e) => return server_err(e),
    };
    let lan_token = match get(crate::auth::TOKEN_KEY) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    let skills_dir = match state.db.get_setting("skills_dir") {
        Ok(Some(v)) => v,
        Ok(None) => crate::skills::resolve_dir(&state.db)
            .to_string_lossy()
            .into_owned(),
        Err(e) => return server_err(e),
    };
    let llm_active = match get("llm_active") {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    let llm_title_model = match get(crate::settings::TITLE_MODEL_KEY) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    let llm_polish_model = match get(crate::settings::POLISH_MODEL_KEY) {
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
    let session_models = match crate::session_models::load_checked(&state.db) {
        Ok(m) => m,
        Err(e) => return server_err(e),
    };
    let model_references = match crate::settings::references(&state.db, &session_models) {
        Ok(v) => v,
        Err(e) => return server_err(e),
    };
    Json(SettingsDto {
        skills_dir,
        llm_models: crate::settings::load_models(&state.db),
        llm_active,
        llm_title_model,
        llm_polish_model,
        model_purposes: purpose_views(&state),
        model_references,
        thinking: ThinkingOptions::current(),
        lan_enabled,
        lan_urls,
        lan_token,
        ask_timeout_secs: crate::ask::setting_ask_timeout(&state.db),
        goal_enabled: crate::goal::enabled(&state.db),
        goal_max_token_budget: crate::goal::max_token_budget(&state.db).unwrap_or(0),
        goal_max_turns: crate::goal::default_max_turns(&state.db),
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
pub(in crate::routes) fn lan_urls() -> Vec<String> {
    let port = crate::server_port();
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
pub(in crate::routes) async fn compact_preview(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match crate::agent::manual_compact_preview(&state, &id).await {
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
pub(in crate::routes) async fn compact_now(
    State(state): State<SharedState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match crate::agent::manual_compact(&state, &id).await {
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
pub(in crate::routes) fn not_found_or_server(e: anyhow::Error) -> Response {
    match compact_error_status(&e) {
        // 服务端故障：详情只进日志（`server_err` 自带 err_id），不回显原文。
        StatusCode::INTERNAL_SERVER_ERROR => server_err(e),
        StatusCode::NOT_FOUND => session_not_found(),
        status => error_response(status, crate::text::truncate_chars(&e.to_string(), 500)),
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
pub(in crate::routes) fn compact_error_status(e: &anyhow::Error) -> StatusCode {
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
/// 那一侧由 `frontend/gates/settingsContract.test.mjs` 把守：它从本结构体解析字段集，
/// 与前端 `SettingsPatch` 逐项双向比对（少一个/多一个都红）。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::routes) struct SettingsPut {
    pub(in crate::routes) skills_dir: Option<String>,
    pub(in crate::routes) llm_models: Option<Vec<crate::settings::ModelCfg>>,
    pub(in crate::routes) llm_active: Option<String>,
    /// 会话标题生成专用的模型名（空串 = 清除绑定、回到跟随默认模型）。
    ///
    /// 与 `llm_active` **分开处理**：改模型列表时不得连带重置它（那条路径上的 2026-10-29
    /// 事故就是这么来的——`llm_active` 被无条件 `or_else(|| models.first())` 静默换掉）。
    /// 这里只认「显式传了才写」，并且写完不再做任何推导。
    #[serde(default)]
    pub(in crate::routes) llm_title_model: Option<String>,
    /// 「优化指令」专用的模型名（空串 = 清除绑定、回到跟随默认模型）。与 `llm_title_model`
    /// 同一条形态：只认「显式传了才写」，不在写入时重算任何东西。
    #[serde(default)]
    pub(in crate::routes) llm_polish_model: Option<String>,
    /// 局域网监听开关（保存后立即生效，无需重启）
    #[serde(default)]
    pub(in crate::routes) lan_enabled: Option<bool>,
    /// 普通对话提问超时（秒，1..；范围钳制在 `ask::ASK_TIMEOUT_MIN_SECS..=MAX`）。
    #[serde(default)]
    pub(in crate::routes) ask_timeout_secs: Option<u64>,
    /// `/goal` 持久目标总开关。关闭时工具不下发、续跑停止（已有目标行保留，重新打开后
    /// 可恢复）。
    #[serde(default)]
    pub(in crate::routes) goal_enabled: Option<bool>,
    /// 单个目标的 token 预算上限（`0` = 不设上限；负数按 0 处理）。
    #[serde(default)]
    pub(in crate::routes) goal_max_token_budget: Option<i64>,
    /// 默认轮次预算。Qoder `setGoalMaxTurns(null)` 恢复默认 20；这里用空/超出
    /// 可选值集合的值表示「恢复默认」，正整数与 `-1` 原样落库（不重算已有目标）。
    #[serde(default)]
    pub(in crate::routes) goal_max_turns: Option<i64>,
}

pub(in crate::routes) async fn put_settings(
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
            let current = crate::settings::default_model_name_checked(&state.db)?;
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
            crate::settings::save_models(&state.db, models, &active)?;
            // 用户改了模型配置 → 清掉这些模型的「思考参数被上游拒绝」记忆，
            // 重新给一次机会（否则改了格式/等级，降级记忆还在，新配置永远不会被尝试）。
            for m in models {
                crate::llm::forget_thinking_rejection(&m.name);
            }
        } else if let Some(active) = &req.llm_active {
            // 仅切换当前模型
            state.db.set_setting("llm_active", active)?;
        }
        // 标题模型绑定：**原样写入**（含空串 = 清除绑定、跟随默认）。
        //
        // 不做「名字不在列表里就回落默认」这类推导：那会让「先改绑、后加模型」的两步操作
        // 中的第一步静默失效；而失效绑定本身由 `resolve_model` 跳过并记 problem，
        // 界面上的「N 处失效」徽标会如实显示。
        if let Some(title_model) = &req.llm_title_model {
            state
                .db
                .set_setting(crate::settings::TITLE_MODEL_KEY, title_model.trim())?;
        }
        if let Some(polish_model) = &req.llm_polish_model {
            state
                .db
                .set_setting(crate::settings::POLISH_MODEL_KEY, polish_model.trim())?;
        }
        // 提问设置：钳制到合法范围后写库。钳制（而不是 400 拒绝）
        // 与其它设置的宽容口径一致：写错一个数字不该让整份设置存不进去。
        if let Some(secs) = req.ask_timeout_secs {
            let clamped = secs.clamp(
                crate::ask::ASK_TIMEOUT_MIN_SECS,
                crate::ask::ASK_TIMEOUT_MAX_SECS,
            );
            state
                .db
                .set_setting(crate::ask::SETTING_ASK_TIMEOUT, &clamped.to_string())?;
        }
        // 目标开关与预算上限：与其它开关同一口径（`1`/`0` 落库，负数按 0 = 不设上限）。
        if let Some(on) = req.goal_enabled {
            state
                .db
                .set_setting(crate::goal::ENABLED_KEY, if on { "1" } else { "0" })?;
        }
        if let Some(budget) = req.goal_max_token_budget {
            let budget = budget.max(0).to_string();
            state
                .db
                .set_setting(crate::goal::MAX_TOKEN_BUDGET_KEY, &budget)?;
        }
        if let Some(turns) = req.goal_max_turns {
            let turns = if crate::goal::MAX_TURNS_CHOICES.contains(&turns) {
                turns
            } else {
                // Qoder `setGoalMaxTurns(null)` → 默认值；不在可选项里的一律当作 null。
                crate::db::DEFAULT_GOAL_MAX_TURNS
            };
            state
                .db
                .set_setting(crate::goal::MAX_TURNS_KEY, &turns.to_string())?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        return server_err(e);
    }
    StatusCode::NO_CONTENT.into_response()
}
