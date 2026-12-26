//! 存储维护：图片回收、事件裁窗、空闲页回收与 WAL 截断
//!
//! 同一类型的 `impl Db` 可以分散在多个文件里，本文件只放它这一段职责的方法。

use super::*;

/// 构造「从 `run_events.payload` 取一个 JSON 字段」的 SQL 表达式，**畸形行求值为 `NULL`**。
///
/// 为什么不各处直接写 `json_extract(payload,'$.x')`：那在非法 JSON 行上会让整条语句
/// 报 `malformed JSON` 而失败。本模块两处消费（终态重型事件回收、活跃流式帧裁剪）都跑在
/// 维护路径上，其中一处还带在 `Db::open` 的 `?` 链里——一条脏行就足以让进程起不来
/// （见 [`prune_stale_run_events`] 的说明）。
///
/// `CASE` 的惰性求值保证 `json_extract` 不会在坏行上执行；因此这个表达式与裸
/// `json_extract` 在**所有合法行**上逐字等价，唯一差异是坏行从「让语句失败」变成
/// 「取值为 NULL」。判据写在 SQL 里而不是先 `json_valid` 筛一遍再删：后者要多一次
/// 全表扫描，且两遍之间新插入的行会漏。
///
/// `path` 必须是**编译期常量**（调用处传字面量）：它是 SQL 片段，拼接用户输入就是注入面。
/// 本函数是 `pub(in crate::platform::db)`，调用方只有本文件的三个常量路径，不对外暴露。
pub(in crate::platform::db) fn payload_json(path: &str) -> String {
    format!("CASE WHEN json_valid(payload) THEN json_extract(payload,'{path}') END")
}

/// [`prune_tool_images_on`] 的 `Db` 入口。
impl Db {
    /// 单个会话的即时回收：在**插入新的工具图片之后**立刻调用，把该会话的驻留量当场钉回上限，
    /// 而不是等到下一轮小时级维护（一次连续截几十张图的任务不该先把库撑起来）。
    pub fn prune_tool_images(&self, session_id: &str) -> anyhow::Result<u64> {
        let conn = self.lock()?;
        let reclaimed = conn.execute(
            "UPDATE messages
                SET images = NULL,
                    content = COALESCE(content,'') || ?1
              WHERE session_id = ?2 AND kind = 'tool_image'
                AND images IS NOT NULL AND images <> ''
                AND id NOT IN (
                    SELECT id FROM messages
                     WHERE session_id = ?2 AND kind = 'tool_image'
                       AND images IS NOT NULL AND images <> ''
                     ORDER BY id DESC LIMIT ?3
                )",
            rusqlite::params![TOOL_IMAGE_RECLAIMED_NOTE, session_id, TOOL_IMAGE_KEEP_LAST],
        )?;
        Ok(reclaimed as u64)
    }

    /// 本会话所有工具图片行的 `(行 id, 图片是否仍在)`，用于把**内存历史**与库里的回收结果对齐。
    ///
    /// 见 [`tool_image_states_on`]：没有这张表，调用方就只能靠正文前缀去认「这条是工具图」，
    /// 改一次文案就静默失效，还有把用户上传的图一并清掉的风险。
    pub fn tool_image_states(&self, session_id: &str) -> anyhow::Result<Vec<(i64, bool)>> {
        let conn = self.lock()?;
        tool_image_states_on(&conn, session_id)
    }
}

/// [`Db::prune_tool_images`] 的判据表：本会话每一条工具图片行的 `(id, 图片是否还在)`。
///
/// 为什么调用方需要它：内存里的 `messages` 与本 run 的历史**同构但没有 kind**，
/// 光看正文前缀去认「这条是工具图」会在改文案时静默失效。用 DB 行 id 对齐
/// （`messages[i]` ↔ `msg_ids[i]`）就能精确判定，且**用户上传的图不在这张表里**，
/// 因此绝不会被顺手清空。
fn tool_image_states_on(conn: &Connection, session_id: &str) -> anyhow::Result<Vec<(i64, bool)>> {
    let mut stmt = conn.prepare(
        "SELECT id, COALESCE(images,'') <> '' FROM messages
          WHERE session_id=?1 AND kind='tool_image'",
    )?;
    let rows = stmt
        .query_map([session_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// 清理终态 run 的**重型**事件日志（保留 `outcome` 摘要）。
///
/// 事件日志（`run_events`）只为**执行期间**的实时渲染与断点续传服务：
/// 前端对活跃 run 从 `since=0` 重放事件重建视图（`restoreRun`），而对终态 run
/// 一律改从 `messages` 表加载完整历史——终态 run 的流式事件**没有任何消费者**。
///
/// 实测这部分是库体积的绝对主体（约占 60%）：`tool_result` 与 `block_done`
/// 两类事件各自把整份工具输出**再存一遍**（单条可达数百 KB），而同一内容已在
/// `messages.tool_result` 落库。因此终态即删重型事件。
///
/// **但 `outcome` 摘要必须保留**：它是「任务怎么结束、为何没做完」的唯一持久化凭证。
/// 旧实现连它一并删（`DELETE FROM run_events WHERE run_id=?1`），导致事后只能靠推断。
///
/// 只处理终态（done/error/cancelled/interrupted）run 的事件：活跃 run 的流式事件仍可能
/// 被重放的 SSE 订阅端消费，删掉会丢帧。幂等：重复调用时无匹配行即不做修改。
///
/// # 畸形 payload 不得让本函数失败（2026-11-17）
///
/// 判据不能写成裸 `json_extract(payload,'$.outcome')`：SQLite 遇到非法 JSON 会直接报
/// `malformed JSON`，整条 `DELETE` 失败。而本函数有两个**会放大后果**的调用点：
///
/// 1. `Db::open` 里带 `?` 调用 —— 启动失败 = 进程起不来。看门狗会立刻重启，撞上同一行，
///    **永久 crash-loop**：服务彻底不可用，且没有任何自愈路径（脏行一直躺在库里）。
///    这比 `finish_run` 那条同族缺陷（会话被 `idx_runs_one_active` 锁死）更重：
///    那条只废掉一个会话，这条废掉整个进程。
/// 2. 周期维护 —— 每轮都卡在同一行，重型事件永不回收（磁盘有界失效）。
///
/// 畸形 payload 的来源不必是攻击：旧版本写过的事件、手工改库、终态事务中途失败留下的
/// 残留都算。正文写入路径都走 serde 序列化，所以这里防的是**历史与环境**，不是当前代码。
///
/// 修法是让坏行参与判定而不是让语句失败：`CASE WHEN json_valid(payload) THEN … END`
/// 对畸形行求值为 `NULL`，于是它按「不是摘要」被回收（正是想要的结果），
/// 而 SQLite 的 `CASE` 保证惰性求值，`json_extract` 根本不会在坏行上执行。
pub(in crate::platform::db) fn prune_stale_run_events(conn: &Connection) -> anyhow::Result<()> {
    let removed = conn.execute(
        &format!(
            "DELETE FROM run_events
               WHERE {} IS NOT 1
                 AND run_id IN (
                     SELECT id FROM runs
                      WHERE status IN ('done','error','cancelled','interrupted')
               )",
            payload_json("$.outcome")
        ),
        [],
    )?;
    if removed > 0 {
        tracing::info!(count = removed, "启动维护：清理终态任务的重型事件日志");
    }
    Ok(())
}

/// 单轮孤儿行回收上限（事件 / 消息各自计数）。
///
/// 取 200：正常形态下这个队列是个位数，而一条 `block_delta` 事件不大；即使一次积下
/// 上千条，五轮维护也就清完了，却不会出现「一轮扫全表」卡住心跳。
pub(in crate::platform::db) const ORPHAN_SWEEP_LIMIT: usize = 200;

/// 单轮最多回收多少条**孤儿子会话**（父会话已不存在）。
///
/// 子会话本应随父会话一起删（`Db::delete_session` 一层级联）；这份兜底只覆盖
/// 「旧版本 / 异常路径已经留下的孤儿」与「父会话删除时并发插进来的子会话」。
/// 它们不进侧栏、没有入口，留着只会让库只涨不缩。
pub(in crate::platform::db) const ORPHAN_SESSION_SWEEP_LIMIT: usize = 50;

/// 孤儿行回收：**run 已不存在的事件**与**会话已不存在的消息**。
///
/// # 为什么会有孤儿（实测 2026-12-04）
///
/// 用户在任务跑着时删会话：`delete_session_rows` 删掉 `runs` / `messages` / `run_events`，
/// 但执行器要到**下一个协作点**才因取消信号停下；中间它还会 `insert_message` +
/// `append_run_event`。本仓没有开 `PRAGMA foreign_keys`，这些写会**成功**，于是留下
/// 永远没有读者的行（会话没了：历史列表不会列、事件重放不会读）。
/// 本机实测那一轮留下 2 条消息 + 8 条事件（时间戳全簇在 100 ms 内，与日志里两条
/// `终态落库失败 … Query returned no rows` 同一时刻）。
///
/// [`prune_stale_run_events`] 盖不到它们：它的判据要求 run **仍在** `runs` 里。
///
/// # 为什么用 `EXCEPT` 而不是 `NOT IN`（v17）
///
/// 旧判据是 `WHERE session_id NOT IN (SELECT id FROM sessions)`——反连接无法用索引跳过，
/// SQLite 只能**全表扫** `messages` / `run_events`。而这两张表恰好是本库的两大体量：
/// 实测一份 39 MB 的历史库里 `tool_result` 占 98%，`run_events` 占体积约 60%。
/// 于是「稳态下一条孤儿都没有」的每一轮维护都要把整库读一遍，代价与历史长度成正比。
///
/// 改用「先取**出现过的键**（`SELECT DISTINCT session_id FROM messages`，只读索引页，
/// 不读任何正文/图片列）再 `EXCEPT` 掉仍存在的行」后，扫描面从「表（含最大的 payload 列）」
/// 降到「索引」——这是 id 上建索引的**真正用途**，也是 v17 补 `idx_messages_session_id` 的理由。
/// 语义逐字等价：`messages.session_id` / `run_events.run_id` 都是 `NOT NULL`，
/// 不会出现 `NOT IN` 遇 NULL 的语义差异。
///
/// # 有界
///
/// 单轮最多删 `limit` 条（按 id 升序，可预测）：一次意外残留是**个位数**，
/// 真出现大批量时靠多轮扫完，不让一轮维护扫全表（心跳会在扫完前假报 stalled）。
pub(in crate::platform::db) fn prune_orphan_rows_on(
    conn: &Connection,
    limit: usize,
) -> anyhow::Result<(usize, usize)> {
    if limit == 0 {
        return Ok((0, 0));
    }
    let events = conn.execute(
        "DELETE FROM run_events WHERE id IN (
             SELECT id FROM run_events
              WHERE run_id IN (
                  SELECT DISTINCT run_id FROM run_events
                  EXCEPT SELECT id FROM runs
              )
              ORDER BY id LIMIT ?1)",
        [limit as i64],
    )?;
    let messages = conn.execute(
        "DELETE FROM messages WHERE id IN (
             SELECT id FROM messages
              WHERE session_id IN (
                  SELECT DISTINCT session_id FROM messages
                  EXCEPT SELECT id FROM sessions
              )
              ORDER BY id LIMIT ?1)",
        [limit as i64],
    )?;
    Ok((events, messages))
}

/// 回收**父会话已不存在**的子会话（连同它们的消息 / run / 事件）。
///
/// 判据只看 `sessions.parent_session_id` 与父行是否存在；单轮有界（按 id 升序），
/// 一次大批残留靠多轮扫完。删除复用 [`super::schema::delete_session_rows`]，
/// 不另写一份级联清单。
pub(in crate::platform::db) fn prune_orphan_sessions_on(
    conn: &Connection,
    limit: usize,
) -> anyhow::Result<usize> {
    let ids: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT c.id FROM sessions c
              WHERE c.parent_session_id IS NOT NULL
                AND NOT EXISTS (SELECT 1 FROM sessions p WHERE p.id = c.parent_session_id)
              ORDER BY c.id
              LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for id in &ids {
        super::schema::delete_session_rows(conn, id)?;
    }
    Ok(ids.len())
}

/// 活跃 run 允许保留的**流式帧**（`block_delta`）条数上限。
///
/// 为什么需要：流式帧是逐 token 累积的（正文每 token 一条 `block_delta`），
/// 实测一次 1.2 万 token 的输出留下 **11,211 行 / 1.25 MB**，且**只增不减**——终态 run
/// 由 `finish_run` 收敛为一条摘要，但运行中的 run 此前没有任何上界（违反 7x24 标准
/// 的「磁盘有界」）。
///
/// 取值 2000 的依据：重连的 SSE 客户端需要能重放「刚刚发生的」流式增量，但它**并不
/// 依赖**这些帧才能得到正确结果——`block_done` 事件携带整段完整正文（前端以
/// `{...current.data, ...ev.data}` 覆盖式写入），
/// 因此即便旧帧被裁掉，重建出的内容依然完整。2000 条 ≈ 数十 KB，足够覆盖一次断线的
/// 重放窗口，同时把单 run 驻留量钉在几 MB 以内。
pub(in crate::platform::db) const ACTIVE_RUN_STREAM_CAP: i64 = 2000;

/// 流式帧裁剪的节流步长（每 N 次追加才扫描一次）。
///
/// 裁剪用「保留最新 N 条」的子查询实现，逐条追加时都跑一次会带来恒定的额外开销。
/// 每 64 条跑一次即可把条数控制在 `CAP + STRIDE` 附近，代价可忽略。
pub(in crate::platform::db) const STREAM_PRUNE_STRIDE: i64 = 64;

/// 一个活跃 run 里**结构类事件**（`block_start` / `block_done`）的保留条数。
///
/// 为何必须有（2026-12 审查 P1，本机实测）：旧实现只裁 `block_delta`，于是
/// `block_start`（带完整工具入参）/ `block_done`（带完整工具**结果**）在终态之前没有任何上界。
/// 一个 `/goal` 长任务（Stop 判定在同一条 run 里续跑）在终态之前压了 **12,688 行 / 7.57 MB**，
/// 而唯一受约束的 `block_delta` 只占 259 KB——剩下 96% 全是这两类。
///
/// 为何裁掉是安全的：`block_done` 携带该块**完整正文**，且落库后 `block_persisted` 会让前端
/// 摘掉 live 副本；重连重放拿到的只是「最近窗口内」的状态，更早的历史本来就来自 `/messages`。
/// 真正不能裁的是终态与目标事件，它们每 run 只几条，且根本不在下面的白名单里。
pub(in crate::platform::db) const ACTIVE_RUN_EVENT_CAP: i64 = 4000;

/// 按「保留最新 `cap` 条 `predicate` 匹配的行」裁剪一个 run 的事件。
///
/// 判据用「先算边界 id、再范围删」而不是 `NOT IN (SELECT … LIMIT cap)`：后者要逐行判定
/// 它是否在那 cap 个 id 里，成本 O(本 run 行数)；流式帧是逐 token 累积的，
/// 那条写法会让总成本 ≈ 行数²/节流步长。
fn cap_by_predicate(
    conn: &Connection,
    run_id: &str,
    predicate: &str,
    cap: i64,
    what: &str,
) -> anyhow::Result<()> {
    let boundary: Option<i64> = conn
        .query_row(
            &format!(
                "SELECT id FROM run_events
                  WHERE run_id=?1 AND {predicate}
                  ORDER BY id DESC LIMIT 1 OFFSET ?2"
            ),
            rusqlite::params![run_id, cap],
            |r| r.get(0),
        )
        .optional()?;
    // 窗口还没满（匹配行不足 cap+1 条）：什么都不用做。
    let Some(boundary) = boundary else {
        return Ok(());
    };
    let removed = conn.execute(
        &format!(
            "DELETE FROM run_events
               WHERE run_id=?1
                 AND id <= ?2
                 AND {predicate}"
        ),
        rusqlite::params![run_id, boundary],
    )?;
    if removed > 0 {
        tracing::debug!(run = %run_id, count = removed, kind = what, "事件日志：裁剪过量的活跃事件");
    }
    Ok(())
}

pub(in crate::platform::db) fn cap_active_run_events(
    conn: &Connection,
    run_id: &str,
) -> anyhow::Result<()> {
    // 判据走 [`payload_json`]：这是**每条流式事件追加时**都要跑的热路径，而历史库里
    // 可能已经存在半截 payload 行——旧版 `RunSink::emit` 每写一条就 `UPDATE` 回写 seq
    // （`update_run_event_payload`），而那次 UPDATE 与进程被 kill 之间没有保证
    // （INSERT 是原子的，UPDATE 不是）。回写本身已于 2026-11-21 删除，但**已装机的
    // 库里那些行还在**，所以这里的容错不能跟着删。裸 `json_extract` 会让一次这样的残留
    // 变成「该 run 此后每次追加事件都失败」——而调用方 `RunSink::emit` 把 append 失败
    // 当作 DB 故障并**终止任务**，于是脏行会废掉整条任务。
    let is_delta = payload_json("$.type");
    // 保留窗口的**下界**：倒序数第 `CAP + 1` 条匹配行的 id。它是窗口外最近的一条，
    // 所以判据是 `id <= 它`（含）——写成 `id <` 会把它留下，窗口变成 CAP+1 条：
    // 不是上界事故，但「保留最新 N 条」这句承诺就与实现对不上了，而多出来的那条没有任何读者。
    //
    // ① 流式增量帧：`ACTIVE_RUN_STREAM_CAP` 窗口（原判据不变）。
    cap_by_predicate(
        conn,
        run_id,
        &format!("{is_delta} = 'block_delta'"),
        ACTIVE_RUN_STREAM_CAP,
        "block_delta",
    )?;
    // ② 结构类事件：`ACTIVE_RUN_EVENT_CAP` 窗口（2026-12 审查 P1）。
    //
    // **白名单而不是黑名单**：只裁这一张表里的类型。新增一种高频大体积事件时必须把它加进来，
    // 否则它默认无界——这个方向是有意选的：宁可在评审时漏看一眼，也不把「新类型」默认删掉
    // 而砸掉一条还没人知道依赖它的事件。终态摘要（`outcome` / `done` / `cancelled` / `error`）
    // 与 `goal_updated` / `block_persisted` / `usage` **永不进这张表**。
    cap_by_predicate(
        conn,
        run_id,
        &format!("{is_delta} IN ('block_start','block_done')"),
        ACTIVE_RUN_EVENT_CAP,
        "block_start|block_done",
    )?;
    Ok(())
}

/// 空闲页占比达到此比例才值得做一次性 `VACUUM`（重写整库，代价高）。
/// 低于阈值时留着空闲页给后续插入复用更划算。
const VACUUM_FREELIST_RATIO: f64 = 0.25;

/// 回收空闲页，把库文件占用的空间交还文件系统。
///
/// 关键陷阱：`PRAGMA auto_vacuum=INCREMENTAL` **写在已存在的库上不会立即生效**——
/// 该 pragma 只设置「下次 VACUUM 之后采用」的模式，而读取时已返回 2。因此
/// 「读到 2 就认为处于增量模式」是错的：库的真实模式仍是 NONE，`incremental_vacuum`
/// 是 **no-op**，文件只涨不缩（实测迁移后 67 MB 空闲页一个都没交还）。
///
/// 因此本函数不依赖 pragma 读数，而是**实测**：先试 `incremental_vacuum`，
/// 若空闲页仍占显著比例，则做一次性 `VACUUM`（重写整库，真正回收并把 auto_vacuum
/// 切到 INCREMENTAL 使其后续再生效）。
///
/// 启动期（`Db::open`）与运行期（[`Db::maintain_storage`]）共用本实现：
/// 启动时无并发压力、可放心重写整库；运行期由内部阈值把关，只在空闲页确实
/// 显著时才付出 VACUUM 的代价，空闲页为 0 时是两次 PRAGMA 读的廉价 early-return。
///
/// **两个动作的成败互相独立**（这层包装的全部意义）：回收与 WAL 截断在结构上被拆开，
/// 截断**无条件执行**，因此不存在「某条 `?` 分支漏了截断」的可能。历史形态就是三条
/// 失败分支（`incremental_vacuum` / `pragma_update` / `VACUUM`）各自 `?` 直接上抛，
/// 而它们恰恰是 `-wal` 最可能很大的时刻（回收失败往往因为被占用或磁盘紧张）——
/// 已提交数据继续只停在 `-wal` 里，丢失风险窗口不必要地拉长。规则要求「每个返回分支
/// 都须截断 WAL」，这里用结构而非纪律来保证它。
pub fn reclaim_free_pages_on(conn: &Connection) -> anyhow::Result<()> {
    let reclaimed = reclaim_free_pages_inner(conn);
    // 截断与回收成败无关：WAL 是否膨胀与空闲页数量无关（见 `checkpoint_truncate`）。
    // 先做回收再截断的顺序也对：VACUUM 会重写整库并刷新 WAL，截断放在其后才真正收起文件。
    checkpoint_truncate(conn);
    reclaimed
}

/// [`reclaim_free_pages_on`] 的回收部分（不含 WAL 截断，由外层无条件负责）。
pub(in crate::platform::db) fn reclaim_free_pages_inner(conn: &Connection) -> anyhow::Result<()> {
    // 读不出 PRAGMA 就是**本项失败**，不得 early-return `Ok(())`：那会让维护轮把
    // 「空闲页回收」记成成功，而库文件实际一字节没交还。
    let Some(page_count) = pragma_i64(conn, "page_count") else {
        anyhow::bail!("读取 PRAGMA page_count 失败：无法判断是否有空闲页（本轮不当作成功）");
    };
    let page_size = pragma_i64(conn, "page_size").unwrap_or(0).max(1);
    if page_count <= 0 {
        return Ok(());
    }
    let Some(before) = pragma_i64(conn, "freelist_count") else {
        anyhow::bail!("读取 PRAGMA freelist_count 失败：无法判断空闲页数量");
    };
    if before == 0 {
        // 无空闲页可回收（WAL 截断已由外层完成）。
        return Ok(());
    }
    // 增量回收（仅对**真实**处于 INCREMENTAL 模式的库有效；否则为 no-op）。
    conn.execute_batch("PRAGMA incremental_vacuum")?;
    let Some(after_incremental) = pragma_i64(conn, "freelist_count") else {
        anyhow::bail!("增量回收后读取 PRAGMA freelist_count 失败：无法确认回收效果");
    };
    if after_incremental == 0 {
        tracing::info!(
            freed_pages = before,
            freed_bytes = before * page_size,
            "维护：增量回收空闲页"
        );
        return Ok(());
    }
    // 增量回收无效（库并非真的处于增量模式）→ 空闲页占比显著时做一次性 VACUUM。
    // 阈值 25%：低于此不值得重写整库（留空闲页给后续插入复用）；删过大会话/清理历史后触发。
    // 必须用**增量回收后**的 page_count：回收会缩小文件页数，拿回收前的总数当分母会低估占比。
    let Some(page_count_after) = pragma_i64(conn, "page_count") else {
        anyhow::bail!("增量回收后读取 PRAGMA page_count 失败：无法判断空闲页占比");
    };
    let ratio = after_incremental as f64 / page_count_after.max(1) as f64;
    if ratio >= VACUUM_FREELIST_RATIO {
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        let started = std::time::Instant::now();
        conn.execute_batch("VACUUM")?;
        tracing::info!(
            freed_pages = after_incremental,
            freed_bytes = after_incremental * page_size,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "维护：VACUUM 回收空闲页并切换为增量回收模式"
        );
    }
    Ok(())
}

/// 收缩 WAL：把 `-wal` 中的改动合并回主库并截断该文件。
///
/// 若不显式截断，WAL 会长期停在「最后一次自动 checkpoint 时的大小」——实测删掉大量
/// 记录后 `-wal` 仍挂着 34 MB。自动 checkpoint 只负责「合并」不负责「缩小文件」，
/// 因此需要在这里补一次 `TRUNCATE`。
///
/// **这同时是一条数据安全措施，不只是空间优化**：WAL 模式下已提交事务先落在 `-wal`，
/// 只有 checkpoint 才写进主库。实测线上库 `-wal` 4.14MB、主库仅 647KB —— 即绝大部分
/// 历史只存在于 `-wal`。此时若 `-wal` 丢失（被清理工具删除、外因重置、误删），
/// **已提交数据会静默蒸发，而 `PRAGMA quick_check` 仍返回 `ok`**（库结构完好，只是数据没了）。
/// 因此「已提交数据必须在主库里也有一份」是正确性要求，`TRUNCATE` 把暴露窗口压到
/// 一个维护周期内。判据见 [`Db::file_stats`]：`wal_bytes` 显著大于 `main_bytes` 即为危险态。
///
/// 失败只记 debug 日志：被其他连接占用时 `wal_checkpoint` 会短暂阻塞，不应因此中断维护；
/// 下一轮维护会重试。
pub(in crate::platform::db) fn checkpoint_truncate(conn: &Connection) {
    if let Err(e) = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)") {
        tracing::debug!("WAL 截断未完成（可能被占用）: {e}");
    }
}

/// `Db::open` 的启动期回收封装（保留原名，语义等价于 [`reclaim_free_pages_on`]）。
pub(in crate::platform::db) fn reclaim_free_pages(conn: &Connection) -> anyhow::Result<()> {
    reclaim_free_pages_on(conn)
}

/// 读取一个返回单个整数的 PRAGMA（`PRAGMA x` 的列名即 `x`）。缺失/非整数时返回 0。
/// 读一个整数 PRAGMA。**读不出时返回 `None`，不再压成 0**。
///
/// 为何（2026-12 审查 P2）：`page_count` / `freelist_count` 读失败时压成 0 →
/// `reclaim_free_pages_inner` 把它当成「没有空闲页」early-return `Ok(())`，于是
/// `maintain_storage` 把「空闲页回收」记为**成功**——这是全仓唯一一处把「读失败」压成
/// 成功的地方：库文件永久只涨不缩，而 `failed_rounds` 不涨、健康端点全绿。
/// 与 `schema_version` 同口径（那里也是「压成 0 会把读失败说成全新空库」，于是返回 `None`）。
pub(in crate::platform::db) fn pragma_i64(conn: &Connection, name: &str) -> Option<i64> {
    conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0))
        .ok()
}
