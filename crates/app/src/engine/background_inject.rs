//! 后台任务**终态回注**：任务结束时把结果送回它所属的会话，并在会话空闲时自动开一轮。
//!
//! # 为什么需要这个模块
//!
//! 后台任务（`background_run`）此前是**一条断头路**：模型启动它、拿到 task_id，然后
//! 要么在本轮 `background_wait` 空等（最长 24 小时），要么结束本轮——而任务结束的那一刻，
//! **没有任何人知道结果该送到哪**。用户只能过一会儿自己回来问「跑完了吗」。
//!
//! 归属信息由 `ToolContext.session_id` 带到 `Task.session_id`（见 `tools::tasks`），
//! 本模块负责把它兑现成一次投递。
//!
//! # 依赖倒置：为什么是回调而不是直接调用
//!
//! `TaskManager` ⊂ `BuiltinTools` ⊂ `AppState`，而投递需要 `AppState`（取 db 与 runs）。
//! 若让 `TaskManager` 直接持有 `AppState` 就是循环依赖。因此 `TaskManager` 只暴露
//! `set_finish_hook`，由 `boot.rs::bootstrap` 在 `AppState` 建好后把本模块的函数登记进去。
//!
//! # 投递的两条路径（判据唯一）
//!
//! | 会话状态 | 走哪条 | 为什么 |
//! |---|---|---|
//! | **有活跃 run** | `RunManager::request_input` | 结果并入当前轮上下文（与「运行中补入输入」同一机制），本轮的模型立刻能看到，不另开一轮 |
//! | **空闲** | `create_with_images` + `spawn_run` | 没有活跃 run 就没人会来消费 inbox，必须新起一轮 |
//!
//! 判据只有「当前有没有活跃 run」这一条（`RunManager::active_run_for_session`），
//! 不重复判断别的开关——两处各判一次必然漂移。
//!
//! # 本函数只管「还没人交付过」的终态（2026-10-28 重设计）
//!
//! 它**不是**终态唯一的出口：`background_wait` 的工具结果也是，而且是更强的那一个
//! （模型直接读到正文，不用再等一次轮边界）。
//!
//! 谁交付由 `TaskManager::finish` 在**置终态的同一个临界区**里裁定（见 `tasks::Delivery`）：
//! 有 `background_wait` 在等 → 由工具交付，回调根本不会被调用；否则才进到这里。
//!
//! 为何要这道裁定：旧实现两条出口都无条件发，于是同一份结果在一轮里出现两份。
//! 生产库实测（会话 `e6a31b78…`，2026-10-28T22:25:11）：
//! `263570` = `background_wait` 的 tool 结果（整段任务输出），
//! `263571` = `kind=background_task` 的 user 消息（同一段输出），相隔 **0.2ms** 落库。
//! 模型随即在同一件事上多做了一轮（日志：「收尾边界发现未注入的补入输入，已注入并继续本轮任务」）。
//!
//! # 安静失败
//!
//! 会话可能已经被删（用户删了会话，任务还在跑）。此时**不得**报错给用户、也不得
//! 把会话行重建出来——只记一条可排查的日志（spec FR-006）。

use crate::platform::db::NewMessage;
use crate::platform::state::SharedState;
use crate::tools::tasks::TaskFinish;

/// 注入消息在 `messages.kind` 里的取值。
///
/// **不复用 `input`**：`input` 的语义是「用户在任务中途补入的纠偏」，
/// 前端据此渲染成「↩ 任务执行中插入」。把系统生成的后台任务结果混进去，
/// 界面就会陈述一件不实的事（用户以为那是自己说过的）。
///
/// **判据唯一**：字面量定义在 [`crate::platform::db::BACKGROUND_TASK_MESSAGE_KIND`]，此处只做转发。
pub const BACKGROUND_TASK_MESSAGE_KIND: &str = crate::platform::db::BACKGROUND_TASK_MESSAGE_KIND;

/// 文案里输出尾部最多保留的行数（与工具 `background_output` 的默认值同量级）。
/// 尾部行数由 `TaskFinish` 携带时已经截好，这里只做**再次**兜底，防止超长文案。
const RENDER_MAX_LINES: usize = 40;
/// 单条注入文案的字符上限（防止一次把整个输出缓冲灌进会话）。
const RENDER_MAX_CHARS: usize = 6000;

/// 把终态快照渲染成注入消息的正文。
///
/// **必须自证来源**：用户会在历史里看到这条消息，若只写「任务结束」而不说清是哪个任务，
/// 它就会被误当成自己说过的话（与 `.coder/rules/7x24服务器标准.md` 里
/// 「提示条两级不得合并」同一取向：界面陈述的事实必须准确）。
///
/// 状态与退出码一律**如实**呈现（失败就是失败），不得只报成功。
pub fn render_finish_text(f: &TaskFinish) -> String {
    let mut s = String::new();
    s.push_str(&format!("[后台任务结束] {}\n", f.id));
    s.push_str(&format!("命令: {}\n", f.command.trim()));
    match f.exit_code {
        Some(code) => s.push_str(&format!("状态: {}（退出码 {}）\n", f.status, code)),
        None => s.push_str(&format!("状态: {}（无退出码）\n", f.status)),
    }
    let dur = f
        .duration_ms
        .map(crate::tools::tasks::fmt_dur)
        .unwrap_or_else(|| "N/A".into());
    s.push_str(&format!("耗时: {}（超时上限 {}s）\n", dur, f.timeout));

    let out = tail_lines(&f.stdout_tail, RENDER_MAX_LINES);
    let err = tail_lines(&f.stderr_tail, RENDER_MAX_LINES);
    // 尾部行数被 `tail_lines` 截过 = 这条消息里只有末尾 40 行，而任务本身还有更多输出。
    // 不写这一句的话，模型会以为「输出就这些」（2026-12 复盘 P3：续读还得自己想起
    // background_output）。
    let tail_cut = f.stdout_tail.lines().count() > RENDER_MAX_LINES
        || f.stderr_tail.lines().count() > RENDER_MAX_LINES;
    if out.trim().is_empty() && err.trim().is_empty() {
        // 空输出也要有一条完整消息：只报状态与耗时，不注入一段空白
        // （否则模型看到一条内容为空的 user 消息，只能猜发生了什么）。
        s.push_str("输出: （无输出）\n");
    } else {
        if !out.trim().is_empty() {
            s.push_str(&format!(
                "输出尾部（末 {} 行）:\n{}\n",
                RENDER_MAX_LINES, out
            ));
        }
        if !err.trim().is_empty() {
            s.push_str(&format!(
                "错误尾部（末 {} 行）:\n{}\n",
                RENDER_MAX_LINES, err
            ));
        }
    }
    if f.output_truncated {
        s.push_str("\n[输出超过缓冲上限，仅保留尾部；完整输出可用 background_output 查看]\n");
    }
    if tail_cut {
        s.push_str(&format!(
            "\n[上面只给了末 {RENDER_MAX_LINES} 行；完整输出用 background_output task_id=\"{}\" 拉（可配 max_lines / read_mode）]\n",
            f.id
        ));
    }
    truncate_chars(&s, RENDER_MAX_CHARS)
}

/// 取文本末尾最多 `max` 行（末尾优先：任务结论通常在最后）。
fn tail_lines(s: &str, max: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    if lines.len() <= max {
        return lines.join("\n");
    }
    lines[lines.len() - max..].join("\n")
}

/// 按字符数截断并补省略标记（UTF-8 边界安全）。
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str("\n…（已截断）");
    out
}

/// 渲染成日志/正文用的「归属尾巴」：无归属时为空串。
///
/// 为何要在日志里带上：后台任务是**异步**跑完的，出问题时（结果没回来 / 送到错的会话）
/// 日志里若只有 task_id，就无从知道它属于哪个 run——而 `run_id` 与 `session_id`
/// 一起才构成完整的追溯链。
fn owner_note(f: &TaskFinish) -> String {
    match (&f.session_id, &f.run_id) {
        (Some(s), Some(r)) => format!(" session={s} run={r}"),
        (Some(s), None) => format!(" session={s}"),
        _ => String::new(),
    }
}

/// 投递一个已终结的后台任务（`TaskManager` 的终态回调实现）。
///
/// 这是**回调本体**，由 `boot.rs::bootstrap` 登记进 `TaskManager`。它在任务结束的
/// 那条异步路径上被同步调用，因此**不得阻塞**：里面只做 DB 读写与 `tokio::spawn`。
///
/// **前提**：调用它之前 `TaskManager::finish` 已裁定「这份终态没有被工具出口认领」
/// （没有 `background_wait` 在等、也没被拉走）。本函数不再重复判一遍——两处各判一次必然漂移。
pub fn deliver(state: &SharedState, f: TaskFinish) {
    // 无归属（单测 / 无 run 上下文启动的任务）→ 无人可送。不记日志：这是正常形态。
    let Some(session_id) = f.session_id.clone() else {
        return;
    };
    let text = render_finish_text(&f);
    inject(
        state,
        &session_id,
        BACKGROUND_TASK_MESSAGE_KIND,
        &text,
        &format!("后台任务 {}{}", f.id, owner_note(&f)),
    );
}

/// 把一段**宿主生成的文本**投递进某个会话（回注的统一实现）。
///
/// 唯一的两个调用方：后台任务终态（[`deliver`]）与子代理终态（`crate::engine::subagent`）。
/// 抽成一份的理由是判据必须在**一处**——「有活跃 run 就并入、空闲就开新轮」这条
/// 若是各写一份，任何一份漏了兜底（`Ok(None)` 退出、`Err` 队列满）都会让结论永久丢失，
/// 而且两边看起来都「正常返回值」。
///
/// `kind` 是落库时的 `messages.kind`（`background_task` / `subagent_result`）：
/// **不得**退化成 `input`——那会把系统回注陈述成「用户中途插入」。
/// `what` 只用于日志（谁回注了什么）。
///
/// 返回「这份内容是否已被承载」（落了库或已并入活跃任务）。
///
/// **子代理回注必须看这个值**：它先认领交付权（库里一个键）、再调本函数。
/// 投递失败时不撤销认领，自愈轮就再也看不到这条（`undelivered_subagent_runs` 的
/// `NOT EXISTS` 判据会把它当成已交付），结论**永久丢失**且读数报“已交付”。
pub(crate) fn inject(
    state: &SharedState,
    session_id: &str,
    kind: &str,
    text: &str,
    what: &str,
) -> bool {
    // 会话必须仍然存在：删会话是异步的（用户可能在任务跑的过程中删），
    // 此时投递失败必须**安静**——不报错给用户、不重建会话（spec FR-006）。
    match state.db.get_session(session_id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            tracing::info!(%what, "会话已被删除，回注的结论不再投递");
            return false;
        }
        Err(e) => {
            tracing::warn!(%what, "投递前查询会话失败: {e:#}");
            return false;
        }
    }
    // 判据唯一：当前有没有活跃 run（有 → 并入；无 → 开新轮）。
    if let Some(run_id) = state.runs.active_run_for_session(session_id) {
        // kind 必须显式传：`None` 会退化为 `input`，前台就会把「系统回注的结论」
        // 陈述成「用户中途插入」——两回事。
        return match state.runs.request_input(&run_id, text, None, Some(kind)) {
            Ok(Some(_)) => {
                tracing::info!(%what, run = %run_id, "结论已并入活跃任务上下文");
                true
            }
            Ok(None) => {
                // 活跃 entry 在两次调用之间消失（任务刚好结束）：退回「开新轮」路径。
                // 这条竞态窗口很窄，但静默丢弃会让结果**永久丢失**，所以必须兜住。
                tracing::info!(%what, run = %run_id, "活跃任务刚好结束，改为新起一轮");
                start_new_round(state, session_id, kind, text, what)
            }
            Err(e) => {
                // 队列满（`MAX_INPUTS_PER_RUN`）等：结果不能丢，改为开新轮。
                tracing::warn!(%what, run = %run_id, "并入活跃任务失败，改为新起一轮: {e:#}");
                start_new_round(state, session_id, kind, text, what)
            }
        };
    }
    start_new_round(state, session_id, kind, text, what)
}

/// 会话空闲时新起一轮，让模型接着处理刚回注的结论。
///
/// 返回「内容是否已落库」（建 run 失败仍算已落库：结果在消息里，用户能自己接着说）。
/// 工作区目录不存在时写类工具由执行期闸门强制禁用，与人工提交同源。
fn start_new_round(
    state: &SharedState,
    session_id: &str,
    kind: &str,
    text: &str,
    what: &str,
) -> bool {
    // **先落消息、再建 run**（顺序不可颠倒）。
    //
    // 为何一定要先落：结果落库是 spec FR-002 的硬要求，而建 run 可能失败
    // （会话刚被删、DB 瞬时错误）。先建 run 的话，那些失败路径上结果就**永久消失**了；
    // 反过来则最坏只是「有记录、没自动开轮」——用户可以自己接着说一句。
    let msg_id = match state.db.insert_message(
        session_id,
        NewMessage {
            kind: Some(kind),
            ..NewMessage::user(text)
        },
    ) {
        Ok(m) => m.id,
        Err(e) => {
            tracing::warn!(%what, session = %session_id, "回注结论落库失败: {e:#}");
            return false;
        }
    };
    let run = match state.runs.create_with_images(session_id, text, None) {
        Ok(r) => r,
        Err(e) => {
            // 最常见的两种：会话刚被删（外键）、或并发提交占了活跃位。
            // 两种都不该报错给用户——结果已在上面那条消息里落库了。
            tracing::info!(%what, session = %session_id, "已落结果消息，但自动开轮失败: {e:#}");
            return true;
        }
    };
    // 回填 user 消息 id：`run_exec` 按 `user_message_id` 幂等插入（`is_none()` 才插），
    // 回填后它就跳过插入——于是历史上只有**一条**消息（上面那条带 kind 的回注），
    // 而不是「系统消息 + 普通 user 消息」两条重复内容。
    //
    // 回填失败只告警：最坏结果是同内容出现两条（第一条带 kind 标记），
    // 比丢掉结果轻得多。必须在 `spawn_run` **之前**做，否则会与 run_exec 的插入赛跑。
    if let Err(e) = state.db.set_run_user_message(&run.id, msg_id) {
        tracing::warn!(run = %run.id, "回填回注消息 id 失败: {e:#}");
    }
    tracing::info!(%what, session = %session_id, run = %run.id, "结论已开新一轮");
    // 用 `RunManager::spawn_run`（登记的实现是 `agent::spawn_run`，带 panic 兜底）而非裸
    // `tokio::spawn(run_chat)`：否则一次 panic 会让 runs.status 永久停在 running，把会话锁死。
    //
    // 为什么经 `RunManager` 而不直接调 `crate::engine::agent::spawn_run`：子代理模块也回注
    // （`subagent::on_child_finished`），而 `agent` 已经依赖 `subagent`——这里直接反向调用
    // 会把 `agent ⇄ background_inject ⇄ subagent` 连成一个环（成环红线；
    // 原 `archAcyclic.test.mjs` 已删，当前无机械门禁）。
    if !state.runs.spawn_run(&run.id) {
        tracing::error!(
            %what, session = %session_id, run = %run.id,
            "run 启动回调未登记（装配不完整）：回注结果已落库，但这一轮没有开起来"
        );
    }
    // 内容已在库里（无论这一轮有没有真的开起来）：对调用方而言交付已完成。
    true
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_flow;
