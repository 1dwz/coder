//! 悬空工具调用：「模型声明了调用、却没等到结果就中断」的扫描、补写与查询。
//! 从 `runs.rs` 切出：三个方法共用同一份判据（`scan_dangling_calls`）与同一段落座实现
//! （`insert_tool_row_after`），改动动因与「状态推进 / 终态 / 事件」无关。
use super::super::*;

/// 一条「已声明但没有对应结果」的工具调用。
///
/// 正常路径下这种行只出现在「进程在工具执行中间被杀」的窗口里；重启恢复要按**工具语义**
/// 分别处理（提问要接着等，其余补占位），因此判据必须暴露带工具名与原始参数的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanglingCall {
    pub call_id: String,
    /// 声明这次调用的 assistant 行 id（同一轮 = 同一行）。
    pub assistant_row_id: i64,
    pub tool_name: String,
    /// 原始参数 JSON（声明时为空则为 `{}`）。
    pub args: String,
}

impl Db {
    /// 为「声明了工具调用但没有对应结果」的 assistant 消息补写显式占位 tool 结果。
    ///
    /// **调用方必须先确认会话没有活跃 run**（见 [`Db::session_has_active_run`]）。
    /// 会话还在跑时，未返回的 tool 是进行中，不是中断；误补会写成假失败。
    ///
    /// **为什么必须在写入侧做**：工具循环里 assistant(tool_calls) 先入库、tool 结果后入库
    /// （见 `agent.rs` 的 `insert_message` 调用点）。进程在两者之间被杀（本项目自迭代构建
    /// 时看门狗重启正是这种情形）就会在 DB 里永久留下「有调用无结果」的缺口。
    ///
    /// 旧实现只在**读取侧**用 `heal_orphan_tool_calls` 自愈内存序列，DB 里的缺口从不落盘，
    /// 于是：① 用户重新打开会话看到的是「助手说了要做但什么都没发生」，无从判断是被中断；
    /// ② 缺口只能靠每次重放时重新推断，属隐性状态。
    ///
    /// 本函数把占位结果**落盘**，使中断成为可持久化、可展示的事实。
    /// 只补缺失项，绝不改写已有结果；幂等（已补过的 call_id 不再重复插入）。
    ///
    /// **并发安全**：扫描与插入在**同一次持锁 + 单事务**内完成。若像早期草稿那样
    /// 「先持锁扫描、释放后逐条插入」，两个并发调用（多标签页 GET `/messages`、
    /// 或 `run_exec` 与 GET 并发）会各自扫出同一缺口、各自插入一遍，同一 call_id 得到
    /// 多条占位行。单事务下第二个调用看到的是已补写的行，自然幂等。
    ///
    /// 补写的占位行按 `surface_seq` 中值鎢定在声明它的 assistant 之后（经
    /// [`place_message_after_conn`]），保证展示顺序不依赖 id；忽略已被压缩取代
    /// （`superseded_by` 非空）的声明——那段历史不再进上下文，补写只会制造游离 tool 行。
    ///
    /// 返回补写的每一条 **`(call_id, 新结果行 id)`**。
    ///
    /// 为什么不是条数：调用方（`agent::run_loop`）还要拿这两个值补发
    /// `block_done` / `block_persisted`。少了那两条事件，前端从事件流重建的 live 块
    /// 会**永远停在 `running`**，而库里那些调用早已有结果（2026-12 实测：一条 8 小时的
    /// 任务里积了 16 张永远「进行中」的等待卡）。
    pub fn backfill_dangling_tool_results(
        &self,
        session_id: &str,
        reason: &str,
    ) -> anyhow::Result<Vec<(String, i64)>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let missing = scan_dangling_calls(&tx, session_id)?;
        if missing.is_empty() {
            return Ok(Vec::new());
        }
        // 返回 `(call_id, 新结果行 id)` 而不是条数：调用方还要拿它补发
        // `block_done` / `block_persisted`（见 `agent::run_loop` 的注释）。
        let mut backfilled: Vec<(String, i64)> = Vec::new();
        // 同一 assistant 声明多个缺失调用时的顺序锚：下一条鎢定刚插入的行，
        // 而非仍鎢 assistant（否则多条会挤向同一中值、次序不确定）。
        let mut order_anchor: Option<(i64, i64)> = None; // (assistant 行 id, 上次插入行 id)
        for (cid, after_id, name, args) in &missing {
            let text = dangling_placeholder_text(reason, cid, name);
            // 表层顺序：鎢点（上一次插入行 / assistant）之后的中值。
            let anchor_id: i64 = match order_anchor {
                Some((prev_after, inserted_id)) if prev_after == *after_id => inserted_id,
                _ => *after_id,
            };
            let new_id = insert_tool_row_after(
                &tx,
                &ToolRow {
                    session_id,
                    call_id: cid,
                    tool_name: name,
                    args,
                    text: &text,
                    anchor_id,
                },
            )?;
            order_anchor = Some((*after_id, new_id));
            backfilled.push((cid.clone(), new_id));
        }
        tx.commit()?;
        Ok(backfilled)
    }

    /// 把「停在提问上的那一轮」按声明顺序一次性补齐：提问给真实结果，其余同轮调用补占位。
    ///
    /// 与 [`Db::backfill_dangling_tool_results`] 的分工：那条是进程重启后的**通用**恢复
    /// （所有缺口一律补「结果缺失」占位），这条只用于「本轮的提问还给得出真实结果」的
    /// 情形——提问的结果必须与同轮其它调用的占位**在同一事务里、按声明顺序**落座。
    /// 否则模型读到的结果顺序与它声明的调用顺序不一致（`agent::tool_results` 的注释
    /// 解释了为什么这个顺序不能漂），而提问恰好排在其它调用之前时正是这种情形。
    ///
    /// 只处理 `assistant_row_id` 那一轮；更早轮次的缺口仍由通用 backfill 兜。
    /// 返回提问那条结果行的 id（`None` = 该轮已经没有悬空调用，别处已经补过）。
    pub fn settle_dangling_round(
        &self,
        session_id: &str,
        assistant_row_id: i64,
        ask_call_id: &str,
        ask_result: &str,
        reason: &str,
    ) -> anyhow::Result<Option<i64>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let round: Vec<(String, i64, String, String)> = scan_dangling_calls(&tx, session_id)?
            .into_iter()
            .filter(|(_, after_id, _, _)| *after_id == assistant_row_id)
            .collect();
        if round.is_empty() {
            return Ok(None);
        }
        let mut ask_row = None;
        let mut anchor = assistant_row_id;
        for (cid, _after, name, args) in &round {
            let text = if cid == ask_call_id {
                ask_result.to_string()
            } else {
                dangling_placeholder_text(reason, cid, name)
            };
            let new_id = insert_tool_row_after(
                &tx,
                &ToolRow {
                    session_id,
                    call_id: cid,
                    tool_name: name,
                    args,
                    text: &text,
                    anchor_id: anchor,
                },
            )?;
            if cid == ask_call_id {
                ask_row = Some(new_id);
            }
            anchor = new_id;
        }
        tx.commit()?;
        Ok(ask_row)
    }

    /// 会话历史里「声明了但没有对应结果」的工具调用（按声明顺序）。
    ///
    /// 判据与 [`Db::backfill_dangling_tool_results`] **同一实现**（`scan_dangling_calls`）：
    /// 一处补占位、一处按工具语义分别处理（提问要接着等），两份判据分叉就会产出
    /// 「补了占位、却仍被当成挂起提问」这类自相矛盾的决定。
    ///
    /// **调用方必须先确认会话没有正在执行的任务**（`Db::session_has_active_run`）：
    /// 会话在跑时，未返回的工具是进行中，不是中断。
    pub fn dangling_tool_calls(&self, session_id: &str) -> anyhow::Result<Vec<DanglingCall>> {
        let conn = self.lock()?;
        Ok(scan_dangling_calls(&conn, session_id)?
            .into_iter()
            .map(
                |(call_id, assistant_row_id, tool_name, args)| DanglingCall {
                    call_id,
                    assistant_row_id,
                    tool_name,
                    args: if args.is_empty() { "{}".into() } else { args },
                },
            )
            .collect())
    }
}

/// 扫描会话历史里「声明了但没有对应结果」的工具调用。
///
/// 返回 `(call_id, 声明它的 assistant 行 id, 工具名, 参数 JSON)`，按声明顺序。
/// 忽略已被压缩取代（`superseded_by` 非空）的声明：那段历史不再进上下文，
/// 为它补占位只会制造游离 tool 行。
///
/// 这是「历史里有调用无结果」的**唯一判据**：写入侧补占位
/// （[`Db::backfill_dangling_tool_results`]）与读取侧按语义处理
/// （[`Db::dangling_tool_calls`]）都走它。
fn scan_dangling_calls(
    conn: &Connection,
    session_id: &str,
) -> anyhow::Result<Vec<(String, i64, String, String)>> {
    // 声明过的调用 → (call_id, assistant 行 id, 工具名, 参数 JSON)；已有结果的 call_id
    let mut declared: Vec<(String, i64, String, String)> = Vec::new();
    let mut answered: std::collections::HashSet<String> = std::collections::HashSet::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, role, tool_calls, tool_call_id FROM messages\n             WHERE session_id=?1 AND superseded_by IS NULL\n             ORDER BY COALESCE(surface_seq, id) ASC, id ASC",
        )?;
        let rows = stmt.query_map([session_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?;
        for row in rows {
            let (id, role, calls, call_id) = row?;
            match role.as_str() {
                "assistant" => {
                    let Some(raw) = calls else { continue };
                    let Some(arr) = parse_tool_call_ids(&raw) else {
                        continue;
                    };
                    for (cid, name, args) in arr {
                        declared.push((cid, id, name, args));
                    }
                }
                "tool" => {
                    if let Some(cid) = call_id {
                        answered.insert(cid);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(declared
        .into_iter()
        .filter(|(cid, _, _, _)| !answered.contains(cid))
        .collect())
}

/// 「有调用无结果」的占位结果正文。
///
/// `backfill_dangling_tool_results`（通用恢复）与 `settle_dangling_round`（同轮补齐）
/// 共用一份文案：两条路径写进历史的东西必须同形，否则「中断」在界面上会有两种说法。
fn dangling_placeholder_text(reason: &str, call_id: &str, tool_name: &str) -> String {
    format!(
        "{{\"ok\":false,\"error\":\"工具结果缺失：{reason}；调用 {call_id}（{tool_name}）未返回结果。\"}}"
    )
}

/// 一条待落座的 tool 结果行（`insert_tool_row_after` 的入参）。
///
/// 单独成结构体而不是继续加参数：这条 INSERT 已经有六列事实要传，再多一个就分不清
/// 「哪个参数是它会话 / 哪个是正文」——而全部传错时 SQLite 不会报错，只会写出一行怪数据。
struct ToolRow<'a> {
    session_id: &'a str,
    call_id: &'a str,
    tool_name: &'a str,
    /// 原始参数 JSON（声明时为空则落 `{}`）。
    args: &'a str,
    /// 结果正文（真实结果或占位说明）。
    text: &'a str,
    /// 表层顺序锚点（声明它的 assistant 行，或同一轮上一条结果行）。
    anchor_id: i64,
}

/// 插入一条 tool 结果行，并按**表层顺序**锚定在 `row.anchor_id` 之后。
///
/// 表层顺序（`surface_seq` 中值）不依赖自增 id，历史重放才不会出现「结果排到别处」。
/// `last_insert_rowid()` 必须紧接 insert 取——中间任何一次写入都会覆盖它。
fn insert_tool_row_after(conn: &Connection, row: &ToolRow<'_>) -> anyhow::Result<i64> {
    // 参数原样带入（供前端回放命令摘要）；声明时无参数则用空对象占位。
    let args_json = if row.args.is_empty() { "{}" } else { row.args };
    // 与 `insert_message_on` 同一道落库闸：这条路径直接写表、不经过那一个函数，漏了它就是
    // 一条「工具结果里的真实 token 进库」的窄路（工具卡与 F5 重建都从这行读）。
    let args_json = crate::security::tokens::real_to_virtual(args_json);
    let text = crate::security::tokens::real_to_virtual(row.text);
    conn.execute(
        "INSERT INTO messages(session_id, role, content, tool_calls, tool_call_id, tool_name, tool_args, tool_result, prompt_tokens, completion_tokens, total_tokens, cache_read_tokens, cache_write_tokens, images, kind, created_at)\n         VALUES(?1,'tool',NULL,NULL,?2,?3,?4,?5,NULL,NULL,NULL,NULL,NULL,NULL,NULL,?6)",
        rusqlite::params![
            row.session_id,
            row.call_id,
            row.tool_name,
            args_json,
            text,
            crate::platform::clock::now_rfc3339()
        ],
    )?;
    let new_id = conn.last_insert_rowid();
    place_message_after_conn(conn, row.session_id, new_id, row.anchor_id)?;
    Ok(new_id)
}
