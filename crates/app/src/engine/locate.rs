//! `locate_code`：主模型的一次调用式代码定位（「提纯坐标包」）。
//!
//! 主模型只看到**一个工具**与一份**坐标**（文件 + 行号范围 + 一句理由 + 一行 anchor）。
//! 真正的 search / read / 分析在**一次性子会话**里由**用途 `Locate` 绑定的小模型**跑完：
//!
//! 1. 建 child session（角色 `researcher`，会话模型 = `llm_locate_model`，思考关）
//! 2. 建 run → spawn（复用 `engine::agent::spawn_run`：取消 / panic 兜底 / 断流续写 / 终态落库全都有）
//! 3. 有界等待（[`TIMEOUT_SECS`]），父取消即中断
//! 4. 读子会话的交付（`finish_task` 块或最后一条 assistant 正文）→ 解析 JSON → **服务端校验**
//!    （文件存在 / 行号在范围 / anchor 真的在区间里）→ 合并去重
//! 5. **删除 child session**（无论成败，由 [`Cleanup`] 的 `Drop` 保证）
//!
//! 两条硬约定：
//! - **不回落主对话模型**：`Purpose::Locate` 只有自己那一层绑定（见 `settings::resolve_model`）。
//!   未绑定时本工具如实报错，而不是拿最贵的模型去跑子循环。
//! - **子会话不下发 `locate_code`**：只有主会话能看到（`tools::assembly::append_locate_defs` 的
//!   判据与队友工具同源 `subagent::can_dispatch`），执行侧还有 `subagent_depth` 深度闸门。

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::platform::state::SharedState;

/// 工具名（唯一来源：`tools::assembly`、`engine::agent::tool_round` 的分发、`tool_names` 的容错表）。
pub const TOOL_NAME: &str = "locate_code";

/// 等子会话跑完的上限（秒）。到点取消子 run、删子会话、返回 `status: "cut"`。
pub const TIMEOUT_SECS: u64 = 60;

/// `limit` 的缺省值与上限。
pub const DEFAULT_LIMIT: usize = 5;
pub const MAX_LIMIT: usize = 10;

/// `question` 的字符上限（超长的话是「把整段对话贴进来」的信号）。
const MAX_QUESTION_CHARS: usize = 2000;

/// 定位子会话的 title 前缀（同一坦白两用：给用户读、给 [`is_locate_session`] 认人）。
///
/// 为什么用 title 而不是另存一个标记键：子会话很快就要删，title 随会话一起消失，
/// **不需要额外的回收**；而 `settings` 里的标记键一旦进程被杀就会留下孤儿。
pub const TITLE_PREFIX: &str = "locate ";

/// 定位子会话的最小 system（**不走六段模板**：不注基础规则 / AGENTS.md / 规则 / 记忆 / 能力段）。
///
/// 主会话的 system 在本仓约 70 K 字符（~33 K token）——那是给「写代码的主代理」的；
/// 定位子会话只需要定位，整份注进去只会拖慢小模型、把它带偏。
pub const MINIMAL_SYSTEM: &str = "你是代码定位子代理：只找代码位置，不修改任何文件，也不执行命令。\n\
\n\
只用 search_code / read_file / list_dir / finish_task 这四件工具：\n\
1. 先用 search_code 找候选（符号名、拼法变体、调用点都试）。\n\
2. 用 read_file（带 start_line / end_line）确认命中真的对。\n\
3. 最后必须调用 finish_task 收尾：把下面这份 JSON 放进一个 text 块。\n\
{\"summary\":\"一句话结论\",\"hits\":[{\"path\":\"相对路径\",\"start\":1,\"end\":2,\"symbol\":null,\"why\":\"为什么是它\",\"anchor\":\"start..end 里真实存在的一行原文\"}]}";

/// 定位子会话允许的工具（最小集）。`tool_assembly::build_tool_defs` 的过滤与它同源。
pub(crate) const CHILD_TOOLS: &[&str] = &["search_code", "read_file", "list_dir", "finish_task"];

/// 这个会话是不是一次性的定位子会话（按 title 前缀认）。
///
/// 读失败按「不是」处理并告警：把一次 DB 抖动升级成「这个会话被当成定位子会话、
/// 裁成最小 system」比退回全量更危险。
pub fn is_locate_session(db: &crate::platform::db::Db, session_id: &str) -> bool {
    match db.get_session(session_id) {
        Ok(Some(s)) => s.title.starts_with(TITLE_PREFIX),
        Ok(None) => false,
        Err(e) => {
            tracing::warn!(session = %session_id, "判断定位子会话时读会话失败（按否处理）: {e:#}");
            false
        }
    }
}

/// 轮询子 run 状态的初始间隔（毫秒）与封顶（指数退避）。
const POLL_START_MS: u64 = 150;
const POLL_MAX_MS: u64 = 2_000;

/// 子会话绑定的角色：只读、无 edit、无 ask（`prompt/roles` 的派发专用角色）。
const LOCATE_ROLE: &str = "researcher";

/// 工具定义（主模型可见的那个 `locate_code`）。
///
/// 描述只承诺**行为**，不提实现（不提「小模型」「agent」「embedding」）：
/// 模型对「向量搜索」的先验会把它用成「给相似代码」，反而用不对。
pub fn tool_defs() -> Vec<crate::contracts::ToolDef> {
    vec![crate::contracts::ToolDef {
        name: TOOL_NAME.into(),
        description: "按描述、符号名或文件名找代码：一次调用返回最可能的「文件 + 行号范围」+ 一句理由与一行原文锚点。\n\
                      **要定位代码位置时优先用它**：一次调用（一次就给出坐标）比多轮 search_code + read_file 少走几轮；\n\
                      拿到 hits 后按 path + start/end 用 read_file 精确读。\n\
                      支持自然语言描述与精确标识符；可能需要数十秒（上限约 60 秒，超时返回 cut）。\n\
                      status：found（有 hits）/ not_found（没找到）/ cut（超时或子任务被截断）/ error（ok=false：未配置模型或参数非法）；有 next 时按它再查一次。"
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "question": {
                    "type": "string",
                    "description": "要定位什么：一句自然语言描述，或一个精确的符号名 / 文件名（必填）"
                },
                "scope": {
                    "type": "string",
                    "description": "限定搜索范围：相对工作目录的子路径（默认整个工作目录；不得含 ..）"
                },
                "limit": {
                    "type": "integer",
                    "description": "最多返回几条命中（1-10，默认 5）"
                }
            },
            "required": ["question"]
        }),
    }]
}

/// 一次调用的入口（`tool_round` 调）。
///
/// `cancel` 是父 run 的取消接收端（`ToolContext::cancel`）：它一响，本次定位立即中断返回
/// `status: "cut"`，子 run 由 [`Cleanup`] 取消、子会话删除。
pub async fn run(
    state: &SharedState,
    parent_session: &str,
    depth: u8,
    cwd: &str,
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
    args: &Value,
) -> Value {
    if depth >= crate::engine::subagent::MAX_DEPTH {
        return fail("代码定位只能在主会话里用（子代理会话不得再派子任务）");
    }
    let question = args
        .get("question")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if question.is_empty() {
        return fail("question 不能为空：要定位什么？（一句描述或一个符号名）");
    }
    if question.chars().count() > MAX_QUESTION_CHARS {
        return fail(&format!(
            "question 超过 {MAX_QUESTION_CHARS} 字符：只写一句要定位什么，不要贴整段对话"
        ));
    }
    let scope = args
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(sc) = &scope {
        if sc.starts_with('/')
            || sc.starts_with('\\')
            || sc.contains("..")
            || std::path::Path::new(sc).is_absolute()
        {
            return fail("scope 必须是工作目录内的相对路径（不得是绝对路径、不得含 ..）");
        }
    }
    let limit = args
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(DEFAULT_LIMIT as i64)
        .clamp(1, MAX_LIMIT as i64) as usize;

    // 定位用途只认自己的绑定（`Purpose::Locate` 不回落默认模型）。
    let model = match crate::config::settings::resolve_model(
        &state.db,
        crate::config::settings::Purpose::Locate,
    )
    .model
    {
        Some(m) => m,
        None => {
            return fail(
                "还没绑定定位模型：设置 → 模型 → 用途绑定 → 代码定位（选一个便宜的小模型）。\
                 未绑定不会回落到主对话模型——定位子循环按设计只跑在小模型上。",
            )
        }
    };

    if let Ok(None) = state.db.get_session(parent_session) {
        return fail("当前会话不存在（可能已被删除）");
    }

    // 一次性子会话：title 带问题片段，便于用户在日志/库里认出它。
    let title = format!("{TITLE_PREFIX}{}", snippet_chars(&question, 24));
    let child = match state
        .db
        .create_subagent_session(parent_session, cwd, &title)
    {
        Ok(c) => c,
        Err(e) => return fail(&format!("建定位子会话失败: {e}")),
    };
    // 无论后面哪条路返回/被 drop（父取消会把本 future 直接丢弃），都保证删掉这个子会话。
    let mut guard = Cleanup {
        state: state.clone(),
        child_id: child.id.clone(),
        run_id: None,
        armed: true,
    };

    // 身份：只读的 researcher；模型：定位用途解析出的那个小模型；思考固定关。
    if let Err(e) = crate::config::session_roles::set(&state.db, &child.id, Some(LOCATE_ROLE)) {
        tracing::warn!(child = %child.id, "定位子会话绑定角色失败: {e:#}");
        return fail(&format!("定位子会话绑定角色失败: {e}"));
    }
    if let Err(e) = crate::config::session_models::set(&state.db, &child.id, &model.name) {
        tracing::warn!(child = %child.id, "定位子会话绑定模型失败: {e:#}");
        return fail(&format!("定位子会话绑定模型失败: {e}"));
    }
    if let Err(e) = crate::config::session_thinking::set(&state.db, &child.id, "off") {
        // 不是致命错：思考等级只是提示词/请求参数偏好，失败也照跑。
        tracing::warn!(child = %child.id, "定位子会话关闭思考失败（继续）: {e:#}");
    }

    let task = task_text(&question, scope.as_deref(), limit);
    let run = match state.runs.create_with_images(&child.id, &task, None) {
        Ok(r) => r,
        Err(e) => {
            if let Some(full) = e.downcast_ref::<crate::platform::db::ConcurrencyFull>() {
                return fail(&format!(
                    "本会话（含子会话）同时最多 {} 个任务在跑（当前 {} 个）——等一个收尾再调 {TOOL_NAME}。",
                    full.limit, full.active
                ));
            }
            return fail(&format!("创建定位任务失败: {e}"));
        }
    };
    guard.run_id = Some(run.id.clone());
    if !state.runs.spawn_run(&run.id) {
        return fail(
            "定位任务已入库但未能启动（宿主装配不完整，宿主日志有记录）：它会停在 pending，重启恢复会捡起它",
        );
    }

    let started = Instant::now();
    let deadline = started + Duration::from_secs(TIMEOUT_SECS);
    let mut delay = POLL_START_MS;
    let status: String = loop {
        if cancel.as_ref().is_some_and(|rx| *rx.borrow()) {
            return preserve(cut_json(
                "任务已取消，本次定位中断（未返回任何命中）",
                started,
                &model.name,
            ));
        }
        match state.db.get_run(&run.id) {
            Ok(Some(r)) if crate::engine::subagent::is_terminal(&r.status) => break r.status,
            Ok(Some(_)) => {}
            Ok(None) => return fail("定位子任务消失（子会话可能已被删）"),
            Err(e) => return fail(&format!("等待定位任务时读库失败: {e}")),
        }
        if Instant::now() >= deadline {
            state.runs.request_cancel(&run.id);
            return preserve(json!({
                "ok": true,
                "status": "cut",
                "summary": "",
                "hits": [],
                "next": format!(
                    "定位超时（{TIMEOUT_SECS} 秒）——把 scope 缩小到一个子目录，或把 question 写得更具体，再调一次 {TOOL_NAME}。"
                ),
                "rejected": 0,
                "cost": { "ms": started.elapsed().as_millis() as u64, "model": model.name },
            }));
        }
        tokio::time::sleep(Duration::from_millis(delay)).await;
        delay = (delay * 2).min(POLL_MAX_MS);
    };

    let raw = collect_conclusion(state, &child.id);
    let parsed = match extract_json(&raw) {
        Some(v) => v,
        None => {
            let head: String = raw.chars().take(400).collect();
            return json!({
                "ok": false,
                "status": "error",
                "error": "定位子会话没有给出可解析的 JSON 结论",
                "summary": "",
                "hits": [],
                "rejected": 0,
                "raw_excerpt": head,
                "cost": { "ms": started.elapsed().as_millis() as u64, "model": model.name },
            });
        }
    };

    let (hits, rejected) = validate_hits(cwd, &parsed, limit);
    let summary = parsed
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let st = if !hits.is_empty() {
        "found"
    } else if status != "done" {
        "cut"
    } else {
        "not_found"
    };
    let next = if st == "not_found" {
        Some(format!(
            "没找到：把 question 换个说法（换成可能的符号名/文件名），或用 scope 缩小范围再调 {TOOL_NAME}。"
        ))
    } else {
        None
    };
    let mut out = json!({
        "ok": true,
        "status": st,
        "summary": summary,
        "hits": hits,
        "rejected": rejected,
        "cost": {
            "ms": started.elapsed().as_millis() as u64,
            "model": model.name,
            "child_status": status,
        },
    });
    if let Some(n) = next {
        out["next"] = json!(n);
    }
    out
}

/// 失败形状（`status: "error"`：没配模型 / 参数错 / 内部失败）。
fn fail(msg: &str) -> Value {
    json!({
        "ok": false,
        "status": "error",
        "error": msg,
        "summary": "",
        "hits": [],
        "rejected": 0,
    })
}

fn cut_json(msg: &str, started: Instant, model: &str) -> Value {
    json!({
        "ok": true,
        "status": "cut",
        "summary": "",
        "hits": [],
        "rejected": 0,
        "next": format!("{msg}——可缩小 scope 或用更具体的 question 再调 {TOOL_NAME}。"),
        "cost": { "ms": started.elapsed().as_millis() as u64, "model": model },
    })
}

/// 原样返回一个已构造好的 JSON（保持签名一致的可读性）。
fn preserve(v: Value) -> Value {
    v
}

/// 一次性子会话的清理：`Drop` 里取消子 run + 删会话 + 清三处会话级绑定。
///
/// 放在 `Drop` 里是因为父取消会把本 future 直接丢弃（`tool_round` 的 `select!`），
/// 那时函数体走不到任何 `return`；只有 `Drop` 保证「用完即删」不被取消漏掉。
struct Cleanup {
    state: SharedState,
    child_id: String,
    run_id: Option<String>,
    armed: bool,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(rid) = &self.run_id {
            self.state.runs.request_cancel(rid);
        }
        if let Err(e) = self.state.db.delete_session(&self.child_id) {
            tracing::warn!(child = %self.child_id, "删除定位子会话失败: {e:#}");
        }
        for (what, r) in [
            (
                "角色",
                crate::config::session_roles::remove(&self.state.db, &self.child_id),
            ),
            (
                "模型",
                crate::config::session_models::remove(&self.state.db, &self.child_id),
            ),
            (
                "思考",
                crate::config::session_thinking::remove(&self.state.db, &self.child_id),
            ),
        ] {
            if let Err(e) = r {
                tracing::warn!(child = %self.child_id, what, "清理定位子会话绑定失败: {e:#}");
            }
        }
    }
}

/// 子会话的任务正文：只读定位、回一份 JSON。
fn task_text(question: &str, scope: Option<&str>, limit: usize) -> String {
    let scope_line = match scope {
        Some(s) => format!("范围：只看 `{s}` 这个子路径。"),
        None => "范围：整个工作目录。".to_string(),
    };
    format!(
        "你在一个**只读**的定位子任务里：只找代码位置，不改任何文件，也不执行命令。\n\
\n\
问题：{question}\n\
{scope_line}\n\
\n\
做法：\n\
1. 先用 search_code 找候选（符号名、拼法变体、调用点都试）。\n\
2. 用 read_file（务必带 start_line / end_line，只读一小块）确认命中真的对。\n\
3. 确认够了就停。\n\
\n\
最后调用 finish_task 收尾：把下面这份 JSON **原样**放进一个 text 块里（不要代码围栏、不要多余的话）：\n\
{{\"summary\":\"一句话结论\",\"hits\":[{{\"path\":\"相对工作目录的路径\",\"start\":123,\"end\":200,\"symbol\":\"符号名或 null\",\"why\":\"为什么是它\",\"anchor\":\"start..end 里真实存在的一行原文\"}}]}}\n\
\n\
要求：最多 {limit} 条 hit；找不到就给 {{\"summary\":\"...\",\"hits\":[]}}；\
anchor 必须是该区间里的真实一行（服务端会按原文校验，编的会被丢掉）。"
    )
}

/// 子会话的交付文本：优先 `finish_task` 的块，退回最后一条 assistant 正文。
fn collect_conclusion(state: &SharedState, child_id: &str) -> String {
    if let Ok(Some(raw)) = state
        .db
        .last_tool_result(child_id, crate::engine::finish::TOOL_NAME)
    {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(blocks) = v.get("blocks").and_then(Value::as_array) {
                let mut out = String::new();
                for b in blocks {
                    if let Some(s) = b.get("v").and_then(Value::as_str) {
                        out.push_str(s);
                        out.push('\n');
                    }
                }
                if !out.trim().is_empty() {
                    return out;
                }
            }
        }
    }
    match state.db.subagent_summary(child_id) {
        Ok(Some(s)) => s,
        Ok(None) => String::new(),
        Err(e) => {
            tracing::warn!(child = %child_id, "读定位子会话结论失败: {e:#}");
            String::new()
        }
    }
}

/// 从一段文本里抠出第一个能解析成 JSON 对象的片段（先当整段 JSON 试，再按 `{…}` 夹取）。
fn extract_json(text: &str) -> Option<Value> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        if v.is_object() {
            return Some(v);
        }
    }
    let start = t.find('{')?;
    let end = t.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Value>(&t[start..=end])
        .ok()
        .filter(Value::is_object)
}

/// 空白规范化后比对（模型抄 anchor 时可能把缩进/多重空格抄错）。
fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn snippet_chars(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}…")
    } else {
        t
    }
}

/// **服务端校验**（不可省）：小模型会编行号。
///
/// 每条 hit 必须：
/// - `path` 相对工作目录、不含 `..`、文件真的存在；
/// - `1 <= start <= end <= 文件行数`；
/// - `anchor` 非空，且（空白规范化后）出现在 `start..end` 这段原文里。
///
/// 校验不过就丢掉并 `rejected += 1`。通过的后按 `(path, start)` 排序，
/// **同文件相邻/重叠区间合并**，最后截到 `limit` 条。
pub(crate) fn validate_hits(cwd: &str, root: &Value, limit: usize) -> (Vec<Value>, usize) {
    let mut rejected = 0usize;
    let items = root
        .get("hits")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut ok: Vec<(String, usize, usize, Value)> = Vec::new();
    for it in items {
        let Some(o) = it.as_object() else {
            rejected += 1;
            continue;
        };
        let path = o
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .replace('\\', "/");
        let start = o.get("start").and_then(Value::as_i64).unwrap_or(0);
        let end = o.get("end").and_then(Value::as_i64).unwrap_or(0);
        let anchor = o
            .get("anchor")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if path.is_empty()
            || path.contains("..")
            || std::path::Path::new(&path).is_absolute()
            || start < 1
            || end < start
            || anchor.is_empty()
        {
            rejected += 1;
            continue;
        }
        let full = std::path::Path::new(cwd).join(&path);
        let text = match std::fs::read_to_string(&full) {
            Ok(t) => t,
            Err(_) => {
                rejected += 1;
                continue;
            }
        };
        let lines: Vec<&str> = text.lines().collect();
        let (s_idx, e_idx) = (start as usize, end as usize);
        if e_idx > lines.len() {
            rejected += 1;
            continue;
        }
        let range_text = lines[s_idx - 1..e_idx].join("\n");
        if !normalize_ws(&range_text).contains(&normalize_ws(&anchor)) {
            rejected += 1;
            continue;
        }
        // `symbol` 是可选声称：给了就必须真的出现在区间里，否则置 null（不丢条）。
        let symbol = o
            .get("symbol")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && range_text.contains(s));
        let why = o
            .get("why")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        ok.push((
            path.clone(),
            s_idx,
            e_idx,
            json!({
                "path": path,
                "start": start,
                "end": end,
                "symbol": symbol,
                "why": why,
                "anchor": anchor,
            }),
        ));
    }
    ok.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    // 同文件重叠/相邻（这里只合并重叠）的区间并成一条。
    let mut merged: Vec<(String, usize, usize, Value)> = Vec::new();
    for (p, s, e, v) in ok {
        if let Some(last) = merged.last_mut() {
            if last.0 == p && s <= last.2 {
                if e > last.2 {
                    last.2 = e;
                    last.3["end"] = json!(e);
                }
                continue;
            }
        }
        merged.push((p, s, e, v));
    }
    let hits: Vec<Value> = merged.into_iter().take(limit).map(|x| x.3).collect();
    (hits, rejected)
}

#[cfg(test)]
mod tests;
