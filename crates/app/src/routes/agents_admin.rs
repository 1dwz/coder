//! 子代理定义（`.coder/agents/*.md`）的**读写端点**：列表 / 详情 / 新建与编辑 / 删除。
//!
//! # 为什么需要它（本轮之前的情形）
//!
//! 子代理类型此前**只有读接口**：`GET /api/agents` 给出清单，而新增/修改一个自定义类型
//! 只能手写 `<工作区>/.coder/agents/<名>.md`。于是「子代理管理」在界面上只有一份**只读清单**
//! （设置页「工具与能力」里的一节折叠面板），用户改一个 `when_to_use` 也得先去查文件格式、
//! 自己拼 frontmatter——而 frontmatter 的换行与 `---` 边界正是本仓实测踩过事故的地方
//! （见 `crate::frontmatter` 的模块文档）。
//!
//! # 与 `modes_admin` 的关系：同一套纪律，各自实现
//!
//! 本模块刻意与 [`super::modes_admin`] 保持**同构**（作用域 / 名字校验 / tmp+rename /
//! 内置名不可写 / 回执带最新清单），因为两者回答的是同一类问题：**一份文件式定义的增删改查**。
//! 但不抽公共层：两者的字段集与校验规则不同（模式有 `read_only` / `external` / `lock` /
//! `subagent_mode` 与 `tools` 三态，子代理有 `when_to_use` 与 `tools` 两态），
//! 强行合并会得到一个到处 `if kind == Mode` 的公共函数——比两份各自清晰的实现更难维护。
//! **纪律必须一致，实现可以各写**：改任一处前先看另一处是不是也要同步。
//!
//! | 端点 | 语义 |
//! |---|---|
//! | `GET /api/agents?cwd=` | 全部子代理类型（内置 + 全局 + 项目级），**含**指令正文 |
//! | `GET /api/agents/:name?cwd=` | 单个类型完整定义 |
//! | `PUT /api/agents/:name` | 写 `<scope 目录>/<name>.md`（`scope` 缺省 = 项目级） |
//! | `DELETE /api/agents/:name?cwd=&scope=` | 删该层 `.md`（无文件即 404） |
//!
//! # 与既有 `GET /api/agents` 的兼容（**不得破坏**）
//!
//! `routes::list_agents` 已存在且被前端与 `docs/USAGE-agents.md` 引用，它返回
//! `{dir, global_dir, agents:[{name, description, when_to_use, tools, builtin, source}]}`
//! —— **不含指令正文**。本模块的清单端点在此之上加 `origin` 与 `instructions`，
//! 因此把路由改指到本模块即可，字段是**超集**，老消费点不会缺字段。
//! `tools` 保持「空数组 = 不限制」这一既有对外语义（见 [`render_agent_file`] 的说明）。

use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, Query as AxumQuery};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::agents::{AgentOrigin, AGENTS_DIR, PER_AGENT_PROMPT_MAX_BYTES};

use super::respond::{bad_request, error_response};
use super::RulesQuery;

/// 定义文件扩展名 / 临时文件后缀（与模式同一手法）。
const AGENT_EXT: &str = "md";
const TMP_SUFFIX: &str = ".md.tmp";

/// 写请求的作用域解析结果：一层定义文件的落点。
///
/// 与 `modes_admin::Target` 同构：`cwd` 只有项目级才需要，放进 enum 让「全局层要求 cwd」
/// 这种不变量由类型表达。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Project(String),
    Global,
}

impl Target {
    fn scope_label(&self) -> &'static str {
        match self {
            Target::Project(_) => "project",
            Target::Global => "global",
        }
    }

    /// 对外 `source` 字面值（与 [`AgentOrigin::label`] 同口径：项目级 = `workspace` 是历史字面值）。
    fn source_label(&self) -> &'static str {
        match self {
            Target::Project(_) => AgentOrigin::Project.label(),
            Target::Global => AgentOrigin::Global.label(),
        }
    }

    /// 回执里回填清单用的 `cwd`：全局写不依赖 cwd。
    fn cwd_for_payload(&self) -> String {
        match self {
            Target::Project(cwd) => cwd.clone(),
            Target::Global => String::new(),
        }
    }
}

/// 解析并校验作用域。缺省 = 项目级（与 `modes_admin` 一致，老客户端不带 `scope` 行为不变）。
fn resolve_target(raw_scope: Option<&str>, raw_cwd: Option<&str>) -> Result<Target, String> {
    let scope = raw_scope.unwrap_or("").trim();
    match scope {
        "" | "project" => Ok(Target::Project(require_cwd(raw_cwd)?)),
        "global" => Ok(Target::Global),
        other => Err(format!(
            "未知 scope {other:?}：只允许 \"project\"（写当前工作区 {AGENTS_DIR}/）或 \
             \"global\"（写全局 <数据目录>/agents/）"
        )),
    }
}

/// 从查询参数解析出**要操作哪一层**——`scope=global` 时**不要 cwd**。
///
/// 为什么必须与 [`resolve_target`] 分开、而不能先无条件 `cwd_of`：`cwd_of` 要求
/// `cwd` 或 `session_id` 至少有一个，而**全局层完全不依赖工作区**。
/// 先要 cwd 的写法（本模块 DELETE 曾经如此）会造成两个问题：
/// ① 与 `PUT` 自相矛盾——同一个资源，「写全局」不需要 cwd，「删全局」却需要；
/// ② 删一份全局定义会被一个与它无关的 cwd 卡住（cwd 已被删/不可用时，全局定义反而删不掉）。
/// `modes_admin::delete_mode` 从第一天起就是「先解析 scope、再校验 cwd」，本函数与它同口径。
fn target_of(state: &crate::state::SharedState, q: &AgentQuery) -> Result<Target, Box<Response>> {
    if q.scope.as_deref().map(str::trim) == Some("global") {
        return Ok(Target::Global);
    }
    let cwd = cwd_of(state, q)?;
    resolve_target(q.scope.as_deref(), Some(cwd.as_str())).map_err(|m| Box::new(bad_request(m)))
}

/// 归一并校验项目级的 `cwd`：空 / 目录不存在 → 文案（由调用方转 400）。
///
/// 拒绝而不是回落默认：写一个不存在的目录只会在磁盘上凭空造出 `.coder/agents/` 骨架。
fn require_cwd(raw: Option<&str>) -> Result<String, String> {
    let cwd = raw.unwrap_or_default().trim().to_string();
    if cwd.is_empty() {
        return Err(
            "cwd 不能为空：项目级子代理定义必须指明要读/写哪个工作区（想写全局请传 scope=global）"
                .to_string(),
        );
    }
    if !crate::workspaces::dir_exists(&cwd) {
        return Err(format!(
            "工作区目录不存在: {cwd}。不会为不存在的目录凭空创建 {AGENTS_DIR}（对不存在的目录写\
             只会留下一个没人使用的工作区骨架）"
        ));
    }
    Ok(cwd)
}

/// 某层级下子代理定义文件所在目录（不判断是否存在）。
fn scope_dir(target: &Target) -> PathBuf {
    match target {
        Target::Project(cwd) => Path::new(cwd).join(AGENTS_DIR),
        Target::Global => crate::paths::agents_dir(),
    }
}

fn agent_file_in(target: &Target, name: &str) -> PathBuf {
    scope_dir(target).join(format!("{name}.{AGENT_EXT}"))
}

fn agent_tmp_file_in(target: &Target, name: &str) -> PathBuf {
    scope_dir(target).join(format!("{name}{TMP_SUFFIX}"))
}

fn file_in(target: &Target, name: &str) -> Option<PathBuf> {
    let p = agent_file_in(target, name);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

/// 该类型在该层是否有定义文件（界面据此决定能否编辑/删除该层）。
fn source_and_file(cwd: &str, a: &crate::agents::Agent) -> (&'static str, Option<PathBuf>) {
    match a.origin {
        AgentOrigin::Builtin => ("builtin", None),
        AgentOrigin::Global => (
            AgentOrigin::Global.label(),
            file_in(&Target::Global, &a.name),
        ),
        AgentOrigin::Project => {
            let t = Target::Project(cwd.to_string());
            (AgentOrigin::Project.label(), file_in(&t, &a.name))
        }
    }
}

/// 单个类型的对外 JSON 形状。`include_instructions` 为真时带指令正文。
///
/// 清单与详情**同源构造**：两处各拼一遍必然漂移（详情少了字段，编辑器保存时就把它抹掉）。
fn agent_json(
    cwd: &str,
    a: &crate::agents::Agent,
    include_instructions: bool,
) -> serde_json::Value {
    let (source, file) = source_and_file(cwd, a);
    let mut v = serde_json::json!({
        "name": a.name,
        "description": a.description,
        "when_to_use": a.when_to_use,
        // 空数组 = 不限制（既有对外语义，见模块文档）。
        "tools": a.tools,
        "builtin": a.builtin,
        // `source` 与路径：老消费点（设置页清单、USAGE-agents.md）已按它取值。
        "source": source,
        "file": file.as_ref().map(|p| p.to_string_lossy().to_string()),
        // 新增：来源层级（编辑/删除该去哪一层）与是否有正文。
        "origin": source,
        "has_instructions": !a.instructions.trim().is_empty(),
    });
    if include_instructions {
        if let Some(obj) = v.as_object_mut() {
            obj.insert("instructions".into(), serde_json::json!(a.instructions));
            obj.insert("dir".into(), serde_json::json!(AGENTS_DIR));
            obj.insert(
                "global_dir".into(),
                serde_json::json!(crate::paths::agents_dir().to_string_lossy()),
            );
        }
    }
    v
}

/// `GET /api/agents?cwd=|session_id=` 的响应体（`{dir, global_dir, agents}`）。
///
/// **唯一构造点**：清单路由与 PUT/DELETE 的成功回执都用它——回执里的清单少了字段，
/// 前端保存后回填就会丢信息。
pub(super) fn agents_payload(cwd: &str, include_instructions: bool) -> serde_json::Value {
    let (agents, shadowed) = crate::agents::collect_with_shadowed(cwd);
    let items: Vec<serde_json::Value> = agents
        .iter()
        .map(|a| agent_json(cwd, a, include_instructions))
        .collect();
    serde_json::json!({
        "dir": AGENTS_DIR,
        "global_dir": crate::paths::agents_dir().to_string_lossy(),
        "agents": items,
        // 被忽略的定义文件（同名冲突）。**必须如实下发**：子代理的内置类型不可被文件覆盖，
        // 手写一份 `general.md` 会被完全忽略——用户看到的现象是「改了没反应」，
        // 而日志里的 warn 他看不到。界面据此告诉用户「这份文件不会生效 + 该怎么改」。
        "shadowed": shadowed,
    })
}

/// 校验类型名（**凡把 name 拼进路径的入口都必须先过这里**）。
///
/// 不校验的真实后果（`modes_admin` 已实测过一次）：路由的 `:name` 是**百分号解码后**的
/// 原始字符串，`DELETE /api/agents/..%2F..%2Fx` 会拼出 `agents/../../x.md`
/// 并删掉 `agents/` 之外的任意 `.md`。三入口共用一个名字，必须**都**校验。
fn check_name(name: &str) -> Result<(), String> {
    if crate::agents::valid_name(name) {
        return Ok(());
    }
    Err(format!(
        "非法子代理类型名 {name:?}：只允许字母数字与 - _ .（不超过 64 字节）——\
         类型名会变成文件名，必须拒绝路径分隔符这类值"
    ))
}

/// 校验工具白名单项。
///
/// 与模式侧（`modes_admin::validate_tools`）**同口径**：内置名必须命中工具目录 ∪ 协议名，
/// 外部工具放行 `mcp__` / `ex__` 前缀，并支持**外部来源前缀通配**（`mcp__github__*`）。
///
/// 为什么这里也支持通配：子代理的 `tools` 是**真门禁**（子代理的 `run_exec` 按它裁剪），
/// 而它与模式白名单在界面上是同一个控件形态（同一份工具清单、同一组复选框）。
/// 两处语法不同会让用户写出「在模式里合法、在子代理里 400」的同一串字符。
fn validate_tools(tools: &[String]) -> Result<(), String> {
    let mut known = crate::tool_catalog::catalog_names();
    known.extend(crate::tool_catalog::protocol_names());
    let mut bad: Vec<&str> = Vec::new();
    for t in tools {
        let name = t.trim();
        if name.is_empty() {
            bad.push(t);
            continue;
        }
        if name.contains(crate::tools::restriction::WILDCARD_SUFFIX) {
            if !is_external_wildcard(name) {
                bad.push(t);
            }
            continue;
        }
        if name.starts_with(crate::mcp::TOOL_PREFIX)
            || name.starts_with(crate::plugins::TOOL_PREFIX)
        {
            continue;
        }
        if !known.iter().any(|k| k == name) {
            bad.push(t);
        }
    }
    if bad.is_empty() {
        return Ok(());
    }
    Err(format!(
        "含未知工具名: {}。内置工具只允许列内置与条件性内置工具（如 read_file / search_code / \
         run_command）；外部工具接受 mcp__<server>__<tool> / ex__<plugin>__<tool>，\
         也接受在其后写 `*` 表示整个 server / 整个插件（如 mcp__github__*：对端新增的工具自动覆盖）",
        bad.join("、")
    ))
}

/// 通配项是否合法（形态与 `modes_admin::wildcard_prefix` **逐字同判据**）。
///
/// 抽成独立函数而不是调 `modes_admin`：那个是私有函数且语义上属于「模式写入」。
/// 两处必须同时改——判据分叉的后果是「同一个字符串在模式里能存、在子代理里 400」。
fn is_external_wildcard(name: &str) -> bool {
    let star = crate::tools::restriction::WILDCARD_SUFFIX;
    let Some(prefix) = name.strip_suffix(star) else {
        return false;
    };
    if prefix.is_empty() || prefix.contains(star) {
        return false;
    }
    prefix.starts_with(crate::mcp::TOOL_PREFIX) || prefix.starts_with(crate::plugins::TOOL_PREFIX)
}

/// `GET /api/agents/:name/effective?cwd=|session_id=` —— **子代理类型生效预览**。
///
/// 回答：「派给这个类型一个任务时，它实际能调用哪些工具？」
///
/// # 为什么它与模式预览是两个端点（而不是同一个）
///
/// 因为**判据的入参不同**，且这正是最容易被误判的一点：
/// 子代理的工具集**不由父模式决定**——`main.rs::make_subagent_runner` 建子 run 时
/// `mode` 列写 `None`，因此子代理运行在 `default` 模式（父模式不传染），
/// 它的能力边界**完全**来自这个类型自己的 `tools`。
/// 若复用模式预览端点，用户会看到一份被父模式裁剪过的清单——而子代理实际拿到的是另一份。
///
/// 三个入参必须与真实派发链一致，否则预览描述的是另一件事：
/// - `mode = default.effective(cwd)`：子 run 的模式列恒为 `NULL`（见上）；
///   工作区目录不存在时仍会被 `effective` 收成 `plan`（这一条对子代理同样成立）。
/// - `allow_subagents = false`：限深 1，子代理**不再派生子代理**，
///   因此它的候选集里没有 `spawn_subagent`。传 `true` 会显示一个它根本拿不到的工具。
/// - `goal_active = false`：子代理跑在自己的新会话里，那里没有长期目标。
///
/// 裁定与装配 [同源](crate::tool_preview)，不重写任何一条判定。
pub(super) async fn agent_effective(
    axum::extract::State(state): axum::extract::State<crate::state::SharedState>,
    AxumPath(name): AxumPath<String>,
    AxumQuery(q): AxumQuery<RulesQuery>,
) -> Response {
    // 名字先校验：它会进 `agents::find` 的逐名字比对与 404 文案（与另外三个入口同一条纪律）。
    if let Err(msg) = check_name(&name) {
        return bad_request(msg);
    }
    let cwd = match super::respond::resolve_query_cwd(&state, &q) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    // 走真实链路同一个入口 `agents::find`（它多做一层「忽略大小写与首尾空白」的归一，
    // 与派发侧一致）——预览必须回答「派发时会不会找到这个名字」。
    let Some(agent) = crate::agents::find(&cwd, &name) else {
        return error_response(StatusCode::NOT_FOUND, format!("未知子代理类型: {name}"));
    };
    // 子代理自己的 run 模式列恒为 NULL ⇒ `default`；再按工作区可用来判定是否被收成只读。
    let mode = crate::run_mode::RunMode::parse_stored(&cwd, None).effective(&cwd);
    let tool_limit: Option<Vec<String>> = agent
        .restriction()
        .allow
        .map(|s| s.into_iter().collect::<Vec<String>>());
    // 两个前提既**参与计算**、又**如实回显**，因此必须是同一份值：写成两个字面量会各自漂移，
    // 而回显的是一个、计算用的是另一个 —— 那正是本仓反复踩过的「说一套做一套」。
    // 它们还是子代理预览与模式预览的**全部差异来源**，而差异本身在测试环境里可能是不可观测的
    // （`spawn_subagent` 只在子代理 runner 已注册时才进候选集，而那是进程级单例）：
    // 不自报前提的话，「限深 1 被误传成 true」这类改动在离线测试里**永远绿**（实测过）。
    let allow_subagents = false;
    let goal_active = false;
    let preview = crate::tool_preview::preview(
        &state,
        &cwd,
        allow_subagents,
        &mode,
        goal_active,
        tool_limit.as_deref(),
    )
    .await;
    let counts = crate::tool_preview::counts(&preview);
    Json(serde_json::json!({
        // 这份读数**在描述谁**（`agent` = 这个类型本身，与模式端点的「可选叠加类型」不同名同义）。
        // 界面靠它选文案，**不靠猜字段在不在**——猜的判据改名后静默走错分支。
        "subject": "agent",
        "agent": agent.name,
        "allow_subagents": allow_subagents,
        "goal_active": goal_active,
        "builtin": agent.builtin,
        "source": agent_source_label(&agent),
        // 类型自己声明的白名单：**空数组 = 不限制**（与模式的三态不同，见 `Agent::tools`）。
        "declared_tools": agent.tools,
        "unrestricted": agent.tools.is_empty(),
        // 子代理运行在 `default`（父模式不传染）；工作区目录不存在时这里是 `plan`。
        "mode": mode.name().unwrap_or(crate::preset::DEFAULT),
        "workspace_missing": !crate::workspaces::dir_exists(&cwd),
        "read_only": mode.readonly_at(&cwd),
        "allowed": preview.allowed,
        "blocked": preview.blocked,
        "external_sources": crate::tool_preview::external_sources(&state).await,
        "counts": counts,
    }))
    .into_response()
}

/// 类型的来源标记（与 `agent_json` 的 `source` 同口径，取自 `source_and_file`）。
fn agent_source_label(a: &crate::agents::Agent) -> &'static str {
    match a.origin {
        AgentOrigin::Builtin => "builtin",
        AgentOrigin::Global => AgentOrigin::Global.label(),
        AgentOrigin::Project => AgentOrigin::Project.label(),
    }
}

#[derive(Deserialize)]
pub(super) struct AgentPut {
    /// 项目级写时用到；`scope=global` 时可为空。
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    /// 一句话职责（注入主 agent 的类型清单）。
    #[serde(default)]
    description: Option<String>,
    /// 何时选用（可选，清单中辅助模型选型）。
    #[serde(default)]
    when_to_use: Option<String>,
    /// 工具建议（**空 = 不限制**；没有「全拒」这一态）。
    #[serde(default)]
    tools: Option<Vec<String>>,
    /// 指令正文（子代理的系统指令主体）。
    #[serde(default)]
    instructions: Option<String>,
}

/// 读取/删除的查询参数：`RulesQuery` 的双源 cwd + 可选的 `scope`。
///
/// 为什么不给 `RulesQuery` 加 `scope`：那个类型被 `list_rules` / `list_agents` /
/// `list_tools` 共用，给它们加一个永远被忽略的字段，会让「传了 scope 却没生效」
/// 变成一个不报错的用法。这里用一个只属于读写端点的类型，字段各有明确含义。
#[derive(Deserialize)]
pub(super) struct AgentQuery {
    #[serde(default)]
    pub(super) cwd: String,
    #[serde(default)]
    pub(super) session_id: String,
    /// 作用域（`project` / `global`）。缺省 `project`。
    #[serde(default)]
    pub(super) scope: Option<String>,
}

/// 把 `AgentQuery` 解析成真正的工作目录（复用双源语义：`cwd` 优先 → `session_id` 反查）。
///
/// 删除/详情都必须走它：只认 `cwd` 会让「用 session_id 调进来」的调用方拿到空 cwd，
/// 而空 cwd 在项目级 = 400、在详情 = 只看内置——两种都是静默错误答案。
fn cwd_of(state: &crate::state::SharedState, q: &AgentQuery) -> Result<String, Box<Response>> {
    let as_rules = RulesQuery {
        cwd: q.cwd.clone(),
        session_id: q.session_id.clone(),
    };
    super::respond::resolve_query_cwd(state, &as_rules)
}

/// `GET /api/agents?cwd=|session_id=` —— 全部子代理类型（含指令正文或元数据）。
///
/// 含正文的理由：编辑器的核心内容就是那段指令，让界面再发一次详情请求只是多一次往返；
/// 而子代理类型数量有 [`crate::agents::MAX_AGENT_COUNT`] = 60 的上限，体积可控。
///
/// **cwd 与 session_id 都可省略**（与 `/api/modes` 对齐）：两个都给不出时按「无工作区」
/// 处理，返回内置 + 全局两层。此前这里直接 400，于是设置页在没打开任务时整页不可用——
/// 而用户此刻最想做的（改一份全局类型）本就不需要工作区。项目级那一层没有工作区时
/// 自然为空，不需要额外判据。
pub(super) async fn list_agents(
    axum::extract::State(state): axum::extract::State<crate::state::SharedState>,
    AxumQuery(q): AxumQuery<RulesQuery>,
) -> Response {
    // `session_id` 给了但会话不存在仍是 404（那是真错误）；两者都空则按空 cwd 继续。
    let cwd = match super::respond::resolve_query_cwd_opt(&state, &q) {
        Ok(cwd) => cwd,
        Err(resp) => return *resp,
    };
    Json(agents_payload(&cwd, true)).into_response()
}

/// `GET /api/agents/:name?cwd=&scope=` —— 单个类型完整定义。未知 → 404。
///
/// **`scope` 可选，但给了就精确寻址**：两层同名时（全局一份 + 项目级一份），不带 `scope`
/// 只能返回此刻生效的那一份，于是「点全局那行的编辑」会加载到项目级的内容。设置页编辑器
/// 按定义自己所在的层寻址，因此必须能指定层。缺省（不传）保持原行为。
pub(super) async fn get_agent(
    axum::extract::State(state): axum::extract::State<crate::state::SharedState>,
    AxumPath(name): AxumPath<String>,
    AxumQuery(q): AxumQuery<AgentQuery>,
) -> Response {
    // 带 scope 时 cwd 可空（`scope=global` 不依赖工作区）；不带时用**可选**双源解析
    // （两个都给不出时按「无工作区」处理，只读内置与全局——与清单端点同口径：
    // 详情在没打开任务时也要能看，否则设置页点内置条目永远停在「正在读取」）。
    let cwd = match q.scope.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => q.cwd.trim().to_string(),
        _ => super::respond::resolve_query_cwd_opt(
            &state,
            &RulesQuery {
                cwd: q.cwd.clone(),
                session_id: q.session_id.clone(),
            },
        )
        .unwrap_or_default(),
    };
    let scoped = q
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Err(msg) = check_name(&name) {
        return bad_request(msg);
    }
    // scope 给定即精确查该层：不回落生效层——回落正是本参数要修掉的那个错。
    let hit = match scoped.as_deref() {
        None => crate::agents::find(&cwd, &name),
        Some(raw) => match resolve_read_target(raw, &cwd) {
            Ok(origin) => crate::agents::find_in(&cwd, &name, origin),
            Err(msg) => return bad_request(msg),
        },
    };
    match hit {
        Some(a) => Json(agent_json(&cwd, &a, true)).into_response(),
        None => error_response(StatusCode::NOT_FOUND, format!("未知子代理类型: {name}")),
    }
}

/// 读取语义的作用域解析：`project` 只要求 cwd 非空（**不要求目录存在**，与写侧
/// [`resolve_target`] 有意不同——读一个刚被删掉的工作区应当得到空/404 而不是 400）。
fn resolve_read_target(raw: &str, cwd: &str) -> Result<AgentOrigin, String> {
    match raw {
        "project" => {
            if cwd.trim().is_empty() {
                return Err(
                    "scope=project 需要 cwd：项目级类型必须指明哪个工作区（想读全局请传 scope=global）"
                        .to_string(),
                );
            }
            Ok(AgentOrigin::Project)
        }
        "global" => Ok(AgentOrigin::Global),
        other => Err(format!(
            "未知 scope {other:?}：只允许 \"project\"（当前工作区）或 \"global\"（所有工作区共用）"
        )),
    }
}

/// `PUT /api/agents/:name` —— 写该层级的类型定义文件（`scope` 缺省 = 项目级）。
///
/// 成功后返回**更新后的完整清单**（与 `GET /api/agents` 同形）：前端拿它直接回填，
/// 不必再发一次请求，也就不会出现「保存了但列表还是旧的」。
///
/// **内置类型名一律 400**（`agents::is_builtin_name`）：内置类型的指令与工具建议由宿主代码
/// 声明，被整份覆盖等于把「内置类型表」这条唯一来源交给一次误点。这条校验必须在这里
/// （而不只在界面）——设置页只是其中一个调用方，界面隐藏按钮挡不住直接打接口。
pub(super) async fn put_agent(
    AxumPath(name): AxumPath<String>,
    Json(req): Json<AgentPut>,
) -> Response {
    let target = match resolve_target(req.scope.as_deref(), req.cwd.as_deref()) {
        Ok(t) => t,
        Err(msg) => return bad_request(msg),
    };
    if let Err(msg) = check_name(&name) {
        return bad_request(msg);
    }
    // 内置名判定**必须在写任何文件之前**：跑到 `fs::write` 之后再拒就晚了
    // （写入已完成，用户拿到 400 却已经把内置定义覆盖掉，症状是「报错但类型确实变了」）。
    if crate::agents::is_builtin_name(&name) {
        return bad_request(format!(
            "{name} 是内置子代理类型，其定义不可修改（由宿主代码声明，是唯一来源）；\
             如需定制，请新建一个类型（名字不与内置类型重名）"
        ));
    }
    // ↑ 反向对照：把这整段删掉，「内置类型不可通过接口改写」即红。
    let instructions = req.instructions.unwrap_or_default();
    if instructions.trim().is_empty() {
        return bad_request(
            "子代理指令正文不能为空：它是该类型的系统指令主体（空正文的定义读回时会被跳过）"
                .to_string(),
        );
    }
    let tools = req.tools.unwrap_or_default();
    if let Err(msg) = validate_tools(&tools) {
        return bad_request(msg);
    }
    let body = match crate::agents::render_agent_file(
        &name,
        req.description.as_deref().unwrap_or_default(),
        req.when_to_use.as_deref().unwrap_or_default(),
        &tools,
        &instructions,
        PER_AGENT_PROMPT_MAX_BYTES,
    ) {
        Ok(b) => b,
        Err(e) => return bad_request(e),
    };
    let dir = scope_dir(&target);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return bad_request(format!("无法创建子代理目录 {}: {e}", dir.display()));
    }
    let tmp = agent_tmp_file_in(&target, &name);
    let target_file = agent_file_in(&target, &name);
    // 先写 tmp 再 rename：进程在写到一半被杀（本项目自迭代构建时看门狗重启正是这种情形）
    // 会留下半截定义，下一次解析把它当坏文件跳过——用户看到的是「我刚保存的类型不见了」。
    // `.md.tmp` 不会被 `agents::scan_dir` 收为定义（它只收 `.md` 结尾）。
    if let Err(e) = std::fs::write(&tmp, body.as_bytes()) {
        return bad_request(format!("写入临时文件失败 {}: {e}", tmp.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, &target_file) {
        let _ = std::fs::remove_file(&tmp);
        return bad_request(format!("替换子代理定义失败 {}: {e}", target_file.display()));
    }
    tracing::info!(
        scope = target.scope_label(),
        name = %name,
        file = %target_file.display(),
        "子代理定义已保存（下一轮任务解析时生效，无需重启）"
    );
    let cwd = target.cwd_for_payload();
    Json(serde_json::json!({
        "ok": true,
        "name": name,
        "file": target_file.to_string_lossy(),
        "source": target.source_label(),
        "agents": agents_payload(&cwd, true)["agents"],
    }))
    .into_response()
}

/// `DELETE /api/agents/:name?cwd=&scope=` —— 删该层级的定义文件（`scope` 缺省 = 项目级）。
///
/// 无文件即 404（内置类型默认没有文件）：删掉该层定义后该名字消失
/// （子代理的内置类型**不可被文件覆盖**，因此与模式不同，没有「回落到下一层」这一说）。
pub(super) async fn delete_agent(
    axum::extract::State(state): axum::extract::State<crate::state::SharedState>,
    AxumPath(name): AxumPath<String>,
    AxumQuery(q): AxumQuery<AgentQuery>,
) -> Response {
    // **先解析作用域**：`scope=global` 不需要 cwd（见 `target_of` 的文档）。
    let target = match target_of(&state, &q) {
        Ok(t) => t,
        Err(resp) => return *resp,
    };
    // **必须在 `file_in` 之前校验**：它会把 name 拼成路径并去 stat，
    // `../../x` 这类名字足以让它指向目录之外（模式侧已实测能删掉仓外文件）。
    if let Err(msg) = check_name(&name) {
        return bad_request(msg);
    }
    let Some(target_file) = file_in(&target, &name) else {
        return error_response(
            StatusCode::NOT_FOUND,
            format!(
                "该作用域没有子代理类型 {name} 的定义文件（内置类型没有文件；\
                 也可能它只在另一层有文件，请切换作用域后再删）"
            ),
        );
    };
    if let Err(e) = std::fs::remove_file(&target_file) {
        return bad_request(format!("删除失败 {}: {e}", target_file.display()));
    }
    tracing::info!(
        scope = target.scope_label(),
        name = %name,
        file = %target_file.display(),
        "子代理定义文件已删除"
    );
    let cwd = target.cwd_for_payload();
    Json(serde_json::json!({
        "ok": true,
        "name": name,
        "file": target_file.to_string_lossy(),
        "agents": agents_payload(&cwd, true)["agents"],
    }))
    .into_response()
}

#[cfg(test)]
mod tests;
