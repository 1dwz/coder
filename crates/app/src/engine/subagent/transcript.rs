//! 队友的**过程读数**：工具 `get_teammate_transcript` 的渲染。
//!
//! # 为什么需要它（真实缺口）
//!
//! `wait_teammate` 只交**结论**。父代理拿到一句「已修好，1195 passed」之后没有任何办法
//! 分辨那个数字是**跑出来的**还是**估出来的**——它要么信、要么自己把同一件事重跑一遍
//! （后者等于白派了一个队友）。缺的正是「它到底做了什么」这一层：调了哪些工具、
//! 命令回显了什么、卡在哪一步。
//!
//! 所以本工具**只读**：不认领交付（[`Db::claim_subagent_delivery`] 一个字节都不碰），
//! 不写库。一份结论可以被等一次、被回注一次，而过程可以被读任意多次——把它做成
//! 「有副作用的第二出口」会让 exactly-once 判据多出第三个作者。
//!
//! # 有界（内存与上下文两头）
//!
//! - 行：缺省 [`TRANSCRIPT_DEFAULT_LINES`]，夹在 [`TRANSCRIPT_MIN_LINES`]..=[`TRANSCRIPT_MAX_LINES`]；
//! - 字符：总量 [`MAX_TRANSCRIPT_CHARS`]，超了**从头砍**（越靠后越接近它卡住的那一步）；
//! - 查库：`LIMIT` 压在 SQL 上，取完就丢（[`crate::platform::db::Db::run_transcript_rows`]）。

use super::report::{clip_chars, fold_one_line};
use super::*;

/// 渲染文本的字符总量上限（超过时从头砍并记 `truncated`）。
///
/// 取 6000：一次 40 行的过程读数通常在这一半以内，而它已经足够回答「卡在哪一步」；
/// 再大就开始顶掉父代理真正要干的活的上下文。
pub const MAX_TRANSCRIPT_CHARS: usize = 6000;

/// 缺省返回多少行（从尾部取）。
pub const TRANSCRIPT_DEFAULT_LINES: usize = 40;
/// `max_lines` 下限：少于 10 行读不出任何过程。
pub const TRANSCRIPT_MIN_LINES: usize = 10;
/// `max_lines` 上限：与 `db::MAX_TRANSCRIPT_ROWS` 同量级，防止一次拉爆内存。
pub const TRANSCRIPT_MAX_LINES: usize = 200;

/// 单行正文的裁剪上限（各自独立，按消息种类定）。
const INSTRUCTION_MAX_CHARS: usize = 200;
const ASSISTANT_MAX_CHARS: usize = 600;
const TOOL_RESULT_MAX_CHARS: usize = 300;
const TOOL_ARGS_MAX_CHARS: usize = 120;
/// `tool_result` 先按行取这么多行，再按字符裁（避免一条长 stdout 把整段挤掉）。
const TOOL_RESULT_MAX_LINES: usize = 4;

/// 取队友某一轮的过程读数。返回给模型的工具结果。
///
/// 目标解析复用 `wait_teammate` 的那一套（[`resolve_target`]）：名字 / 子会话 id / run id
/// 都认，且必须属于 `parent_session`——否则一个会话就能读到别人队友的完整过程。
///
/// `run_id` 给出时只认**该队友自己的**那一轮：给一个别家的 run id 要报错而不是静默改读最新，
/// 否则「读的是哪一轮」变成猜测。
pub fn transcript(state: &SharedState, parent_session: &str, args: &Value) -> Value {
    let target = args
        .get("teammate")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if target.is_empty() {
        return json!({
            "ok": false,
            "error": "teammate 不能为空：给 request_teammate 返回的名字、子会话 id 或 run id",
        });
    }
    let (child, latest_run_id) = match resolve_target(state, parent_session, target) {
        Ok(Some(x)) => x,
        Ok(None) => {
            // 目标存在但一轮都没跑过：这是「空闲队友」，不是「找不到」——
            // 两者的处置完全不同（前者派活、后者核对名字）。
            if let Ok(Some(child)) = resolve_teammate(state, parent_session, target) {
                return json!({
                    "ok": true,
                    "has_result": false,
                    "output": format!(
                        "[队友过程] {}（会话 {}）\n它还没派过活，没有任何过程可读。用 assign_task 给它派一件。",
                        child.title, child.id
                    ),
                    "teammate": {
                        "name": child.title,
                        "session_id": child.id,
                        "run_id": Value::Null,
                        "status": Value::Null,
                    },
                    "lines": 0,
                    "truncated": false,
                });
            }
            return json!({
                "ok": false,
                "error": format!(
                    "没找到队友 {target}：它必须是由本会话申请的（别的会话的队友看不到）"
                ),
            });
        }
        Err(e) => {
            tracing::warn!(target, "解析队友目标失败（读过程读数）: {e:#}");
            return json!({ "ok": false, "error": format!("读取队友失败: {e}") });
        }
    };
    let run_id = match explicit_run(state, &child, args, &latest_run_id) {
        Ok(id) => id,
        Err(err) => return err,
    };
    let run = match state.db.get_run(&run_id) {
        Ok(Some(r)) => r,
        Ok(None) => {
            return json!({
                "ok": false,
                "error": format!("队友的任务 {run_id} 已不存在（会话可能被删了）"),
            })
        }
        Err(e) => {
            tracing::warn!(run = %run_id, "读过程读数时读取任务失败: {e:#}");
            return json!({ "ok": false, "error": format!("读取队友任务失败: {e}") });
        }
    };
    let max_lines = requested_lines(args);
    // 多取一行只为判断「还有更早的」：不取就无从区分「恰好这么长」与「后面被砍了」。
    let rows = match state
        .db
        .run_transcript_rows(&child.id, &run_id, max_lines.saturating_add(1))
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(child = %child.id, run = %run_id, "读取队友过程失败: {e:#}");
            return json!({ "ok": false, "error": format!("读取队友过程失败: {e}") });
        }
    };
    let mut lines_cut = rows.len() > max_lines;
    let picked: Vec<&crate::platform::db::Message> = rows.iter().take(max_lines).collect();
    // 查询是倒序（最新在前），渲染要时间序：反转后「它先做什么」读起来才顺。
    let mut lines: Vec<String> = Vec::new();
    for m in picked.into_iter().rev() {
        render_message(&mut lines, m);
    }
    // 字符上限：从头砍（后者才是「卡在哪一步」）。
    let mut total: usize = lines.iter().map(|l| l.chars().count() + 1).sum();
    let mut hard_cut = false;
    while total > MAX_TRANSCRIPT_CHARS && !lines.is_empty() {
        let dropped = lines.remove(0);
        total -= dropped.chars().count() + 1;
        hard_cut = true;
    }
    // 两个读数的语义（**不要按「真实行数」理解**）：
    // - `lines` = **本次真给了几行**：字符上限从头砍过之后、`output` 里数得到的那些行。
    //   它不是窗口里的真实行数（真实行数可能更大）。
    // - `truncated` = 还有该给而没给的行：尾部行数窗口外还有更早的，或者字符上限又砍了一段。
    //   两个原因各自在 `output` 里有一行说明；都没发生时**必须为 false**，
    //   否则模型会以为还有一段没读到而白白多调一次。
    let rendered = lines.len();
    let mut out = format!(
        "[队友过程] {}（会话 {}，任务 {}，状态 {}）\n",
        child.title, child.id, run_id, run.status
    );
    if lines_cut {
        out.push_str("…（更早的消息已省略）\n");
    }
    if hard_cut {
        out.push_str("…（前段已省略）\n");
    }
    if lines.is_empty() {
        out.push_str("（这一轮没有任何可读的消息：还没落库，或全部被上限切掉。）\n");
        lines_cut = false;
    } else {
        for l in &lines {
            out.push_str(l);
            out.push('\n');
        }
    }
    json!({
        "ok": true,
        "has_result": rendered > 0,
        "output": out,
        "teammate": {
            "name": child.title,
            "session_id": child.id,
            "run_id": run_id,
            "status": run.status,
        },
        "lines": rendered,
        "truncated": lines_cut || hard_cut,
    })
}

/// 解析要读哪一轮：显式 `run_id` 必须属于该队友，否则报错（不静默改读最新）。
fn explicit_run(
    state: &SharedState,
    child: &Session,
    args: &Value,
    latest_run_id: &str,
) -> Result<String, Value> {
    let wanted = args
        .get("run_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(id) = wanted else {
        return Ok(latest_run_id.to_string());
    };
    match state.db.get_run(id) {
        Ok(Some(r)) if r.session_id == child.id => Ok(r.id),
        Ok(Some(_)) => Err(json!({
            "ok": false,
            "error": format!("任务 {id} 不属于队友「{}」（会话 {}）", child.title, child.id),
        })),
        Ok(None) => Err(json!({
            "ok": false,
            "error": format!("任务 {id} 不存在（可能已被删除）"),
        })),
        Err(e) => {
            tracing::warn!(run = %id, "解析 run_id 失败: {e:#}");
            Err(json!({ "ok": false, "error": format!("读取队友任务失败: {e}") }))
        }
    }
}

/// `max_lines`：字符串或数字都收（模型常把数字写成字符串），越界即夹、非数字走缺省。
fn requested_lines(args: &Value) -> usize {
    let raw = args.get("max_lines").and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
    });
    match raw {
        Some(n) => (n as usize).clamp(TRANSCRIPT_MIN_LINES, TRANSCRIPT_MAX_LINES),
        None => TRANSCRIPT_DEFAULT_LINES,
    }
}

/// 一条消息 → 一行或多行渲染文本。
///
/// 四种形态与工具描述一致；其余 role（压缩摘要行等）**不占行**——它们不是队友的动作，
/// 混进来会让「它到底做了什么」多出一段不是它说的话。
fn render_message(out: &mut Vec<String>, m: &crate::platform::db::Message) {
    match m.role.as_str() {
        "user" => {
            let body = fold_one_line(m.content.as_deref().unwrap_or_default());
            out.push(format!(
                "▶ 指令: {}",
                clip_chars(body.trim(), INSTRUCTION_MAX_CHARS)
            ));
        }
        "assistant" => {
            // 工具调用先出（那是它「做了什么」）；同一条消息里的正文随后。
            if let Some(calls) = m
                .tool_calls
                .as_deref()
                .and_then(crate::platform::db::parse_tool_call_ids)
            {
                for (_, name, args) in calls {
                    out.push(format!(
                        "→ {} {}",
                        name,
                        clip_chars(fold_one_line(&args).trim(), TOOL_ARGS_MAX_CHARS)
                    ));
                }
            }
            if let Some(c) = m
                .content
                .as_deref()
                .map(fold_one_line)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                out.push(format!("💬 {}", clip_chars(&c, ASSISTANT_MAX_CHARS)));
            }
        }
        "tool" => {
            let name = m.tool_name.as_deref().unwrap_or("tool");
            let body = first_lines(
                m.tool_result.as_deref().unwrap_or_default(),
                TOOL_RESULT_MAX_LINES,
            );
            out.push(format!(
                "← {name}: {}",
                clip_chars(fold_one_line(&body).trim(), TOOL_RESULT_MAX_CHARS)
            ));
        }
        // 未列出的 role（压缩摘要行等）：不占行。
        _ => {}
    }
}

/// 取前 `n` 行（不足则原地返回）。
fn first_lines(s: &str, n: usize) -> String {
    s.lines().take(n).collect::<Vec<_>>().join(" ")
}
