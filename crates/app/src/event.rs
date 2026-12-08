//! 统一的聊天/任务事件枚举（SSE 帧的唯一来源）。
//!
//! **这是跨层契约，住在 crate 根而不是 `agent/` 里**（2026-11 从 `agent/chat_event.rs` 迁出）。
//! 判据：`agent` 是执行器（命令层），`runs` 是事件落库（持久层），`routes` 是 SSE 出口
//! （接口层）——三者都要写这份枚举，把它放在任何一层里都会造出「持久层依赖执行器」这类
//! 反向依赖（`runs → agent` 曾真实存在）。契约只依赖 `serde`，不依赖任何业务实现。
//!
//! 同一条判据也适用于本模块下半部分的**终态帧构造**（[`terminal_payload`] /
//! [`stream_error_payload`]）：终态帧同时被「落库摘要」（`db`）与「SSE 兜底合成」（`routes`）
//! 需要，原先住在 `routes/runs.rs`，于是 `db → routes` 成了反向依赖。
//!
//! ## 一个事实只发一条事件（2026-10-29 简化）
//!
//! 早先每个事实都**同时**发「legacy 事件 + typed block 事件」两条（`delta`+`block_delta`、
//! `tool_start`+`block_start`、`tool_result`+`block_done`），
//! 前端靠 `call_id` 认领与「已有 typed 正文块则丢弃 delta」两套去重机制把它们合成一个块。
//!
//! 双发的代价不只是带宽，它还**直接造成一个可见缺陷**：typed 块是空壳
//! （`block_start` 建 `items:[]`，`block_done` 原样返回），真正的内容在 legacy 事件里，
//! 于是每次委派都多渲染一张空卡（2026-10-29 真实 DOM 实测：3 张卡里 2 张是空的）。
//!
//! 现在的归属（每类事实**唯一**来源）：
//! - 正文 / 思考 / 工具的增量与终态 → typed block 事件（`block_start` / `block_delta` /
//!   `block_done`）。工具的 `block_done.data` 已携带 `call_id` / `result` / `elapsed_ms`，
//!   是 legacy `tool_result` 的超集；`block_start.data` 同理覆盖 `tool_start`。

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatEvent {
    /// Typed UI Block：UI 投影事件，不进入 LLM 上下文。
    BlockStart {
        block_id: String,
        block_type: String,
        parent_id: Option<String>,
        status: String,
        data: serde_json::Value,
    },
    BlockDelta {
        block_id: String,
        data: serde_json::Value,
    },
    BlockDone {
        block_id: String,
        block_type: String,
        status: String,
        data: serde_json::Value,
        error: Option<String>,
    },
    /// 这些 UI block 的**同一份内容已经落成消息行**（`messages.id = message_id`）。
    ///
    /// 前端据此把 live 块摘掉、改由消息列表渲染那一行。**「哪个块对应哪一行」只由本事件
    /// 声明**，前端不得再自行比对正文/思考/`call_id`。
    ///
    /// 为什么必须由服务端说（2026-11 操作者报「会话中插入消息后前端位置不对」的根因）：
    /// 前端旧判据是「历史里存在一条内容完全相同的行」，而 DB 与 live 的**来源不同**——
    /// ① 截断续写把 `carry` 拼进落库文本；② `finish_task` 轮 DB 存 headline 而 live 是正文；
    /// ③ 上下文压缩把行标 superseded 后它从历史里消失。三者任一命中，判据就漏掉一个块，
    /// 于是那个块的 live 副本留在 `rows` 之后，而它真正的位置在更早的一行之后——
    /// 表现为「插入的气泡跑到了更早的内容之前」。判据换成本事件后这类错位不可能发生。
    ///
    /// 与 `block_done` 的分工：`block_done` 只说「内容已说完」，本事件说「已成历史行」。
    /// 两者之间隔着一次 DB 写，**不能合并**——`block_done` 之后前端仍必须渲染 live 块
    /// （行还没进历史快照），提前摘掉会让内容闪一下再回来。
    BlockPersisted {
        /// 落库后的 `messages.id`
        message_id: i64,
        /// 这次落库覆盖的 live 块 id（与本 run 的 `block_start` 同源；本轮没产出的块不会出现）
        block_ids: Vec<String>,
    },
    /// **订阅起点快照**：`since=0` 重放前先发一次，列出此刻**已经落库**的 live 块。
    ///
    /// 为什么需要它（2026-12-08 操作者报「瞬间渲染出一大堆等待的命令又瞬间消失」）：
    /// 重放按事件日志顺序先发 `block_start`、后发对应的 `block_persisted`，而前端是
    /// 逐帧归约、边收边渲染。于是**早就落库**的历史工具块会先以「运行中」卡片出现，
    /// 等后面那条声明到达才被摘掉——一个正在跑的 run 切回会话 / F5 时整屏闪一下。
    ///
    /// 本快照先于任何重放帧到达，前端据此把这些块**从第一帧起**就判为历史（不再渲染
    /// live 副本，内容由 `/messages` 的历史行承载）。它只描述「订阅那一刻已在库里的块」，
    /// 不改变 `BlockPersisted` 的实时语义；两份数据同源（都来自落库点），后者只是聚合版。
    ///
    /// 只在 `since=0` 的首帧发送；断线续传（`since>0`）的客户端本就持有此前累积的映射。
    BlocksPersisted {
        /// `block_id → messages.id`（同一行可能覆盖多个块，键各自独立）
        blocks: std::collections::BTreeMap<String, i64>,
    },
    /// 上下文压缩（自动 / 强制 / 降级硬裁剪）已落地：被压缩的历史行已在 DB 标记 superseded，
    /// 前端应重新拉取消息列表，否则界面仍显示已被替换掉的历史。
    Compacted {
        /// 被本次压缩取代（隐藏）的消息条数
        dropped_count: usize,
        /// 压缩前后的估算 token（降级硬裁剪路径为 0，表示未做 LLM 估算）
        tokens_before: u64,
        tokens_after: u64,
        /// 生成的检查点消息 id（写入失败时为 None，前端仍应刷新列表）
        summary_id: Option<i64>,
    },
    /// 任务被用户取消（POST /api/runs/:id/cancel 协作式信号触发，运行中工具执行完成后停止）
    Cancelled,
    /// 会话标题已自动生成（首轮用户消息后由 title 模块写入 `sessions.title`）。
    /// 前端据此刷新会话列表，即时显示新标题；不进入 LLM 上下文。
    SessionTitle {
        session_id: String,
    },
    /// 一次调用正在**等待重试**（当前只由 `llm` 层发出，`scope="llm"`）。
    ///
    /// 为什么需要它：重试期间后端没有任何其它事件（既不在流式增量里，也没有工具在跑），
    /// 旧实现下界面只能停在上一阶段一动不动，用户无法区分「在等上游」与「卡死了」。
    ///
    /// 前端对同一 run 只保留**最后一条**（替换语义）：重试是进程内状态，不是历史，
    /// 重放/重连时堆出一串旧重试只会误导。
    Retry {
        /// 发生层次：`llm`（一次调用内部）。
        scope: String,
        /// 即将进行的是第几次重试（1 起）
        attempt: u32,
        /// 重试次数上限
        max_attempts: u32,
        /// 本次将等待的毫秒数。
        ///
        /// **前端当前不读它**（2026-11-24 实测：`frontend/src` 全文零处引用），文案
        /// 「上游 X，第 n/m 次重试（HH:MM:SS）」直接用 `next_at` 格式化——
        /// 相对量在重放里会凭空造出未来，这是下面 `next_at` 存在的理由。
        /// 保留它是为了日志/脚本消费者与「重试阶梯」本身的可读性，不是给 UI 的。
        delay_ms: u64,
        /// 等待的**绝对**到期时刻（RFC3339）。
        ///
        /// 为什么必须有绝对时刻：`delay_ms` 是相对量，而前端拿到它时早已不是
        /// 发生时刻——`run_events` 会重放（切会话、断线重连、F5 都是 `since=0`），
        /// 重放到的**历史** retry 事件若被前端按「现在 + delay_ms」推算，就会
        /// 凭空造出一个未来（阶梯末档 300s），表现为「切到别的会话还在说正在重试」。
        /// 绝对时刻在重放里天然过期，推算不出未来。
        next_at: String,
        /// 错误种类短名（`rate_limit` / `server` / `timeout` / `network` / `incomplete`），
        /// 取值与 `LlmError::kind` 一一对应，前端按值映射文案
        kind: String,
        /// 脱敏后的错误摘要
        message: String,
    },
    Error {
        message: String,
    },
    /// 服务端已注入「工作区上下文」段（`kind='context'` 的 user 消息）并落库。
    ///
    /// 前端据此重拉消息列表：那一行是 **agent 在 `run_exec` 开头才插入 DB** 的，
    /// 而消息列表是提交任务**之前**拿的快照——少了这个事件，「工作区上下文」卡
    /// 只能在刷新（F5）后才看到，运行中永远不出现（实测）。与 `Compacted` 同一机制。
    ContextInjected {
        session_id: String,
        /// 落库后的消息 id（DB 写失败时为 None：本轮仅内存生效，仍要重拉一次以对齐）
        message_id: Option<i64>,
    },
    /// 运行中由用户补入的消息已并入当前任务上下文（`POST /api/runs/:id/input`）。
    ///
    /// 前端据此把乐观插入的气泡对齐到真实消息 id（并确认「已生效」），避免重放时重复渲染。
    InputInserted {
        /// 落库后的 user 消息 id（供前端去重/对齐）
        message_id: i64,
        /// `run_inputs.id`
        input_id: i64,
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        images: Option<String>,
        /// 该条消息落库时的 `messages.kind`（`input` = 用户纠偏，`background_task` = 后台任务回注）。
        ///
        /// **为什么必须带上**：前端把这条事件并进消息列表时要据此分流渲染——`input` 走
        /// 「↩ 任务执行中插入」气泡，`background_task` 走折叠卡片。少了这个字段，前端只能
        /// 无条件写 `kind:'input'`，于是实时视图把后台任务结果渲染成气泡、F5 后由 DB 重建
        /// 才变回卡片——同一个事实两种形态，违反本仓「流式期渲染必须与 F5 后一致」铁律。
        /// 值与落库的 kind 同源（[`crate::db::resolve_message_kind`]），不得在事件侧另判一次。
        kind: String,
    },
    /// 会话目标（`/goal`）状态变化：创建、改状态、记账、清除。
    ///
    /// `goal` 是目标行的完整 JSON（与 `GET /api/sessions/:id/goal` 同形），`null` 表示
    /// 目标被清除。前端据此即时刷新目标条——目标会在一次任务**内部**跨多轮变化
    /// （预算耗尽、模型标记完成），只靠轮询会让用户看到过期读数。
    ///
    /// 为什么契约层只放一个不透明 `Value`：事件模块只依赖 serde（见模块文档），
    /// 目标的数据形状属于 `db::SessionGoal`，放进来会造成 `event → db` 的反向依赖。
    GoalUpdated {
        goal: serde_json::Value,
    },
    /// 一条**用户可见的状态提示**（Qoder 斜杠命令 / 中断的 `ui.addItem({type:"info"})` 行）。
    ///
    /// 只在「命令没有别的通道说这句话」时发：`/goal clear|pause`（Qoder `pFs` 重播）、
    /// 点停止触发的 `Goal paused: …`。`/goal set|resume|status` 的回执走命令响应或提交的正文，
    /// 与 Qoder 一样不再额外发一条。不进入 LLM 上下文，也不落库；没有活跃事件流时改写成
    /// 一条 `kind = "goal_notice"` 的会话提示行（同样不在 LLM 上下文里，刷新后仍在）。
    Notice {
        text: String,
    },
    Done {
        text: String,
    },
    /// 单轮 LLM 调用的真实 token 用量（取自 provider 响应 usage 字段），供前端顶栏实时展示
    /// - prompt_tokens / completion_tokens：上游原始输入/输出 token
    /// - prompt_tokens_billed：输入实收 = prompt_tokens - cache_read - cache_write（与 octopus 口径一致）
    /// - cache_read_tokens / cache_write_tokens：本轮命中/新写入的缓存 token
    /// - current_prompt_tokens：本轮请求实际发出的 prompt token 数（等于 prompt_tokens），
    ///   即"当前上下文占用"，前端顶栏用其覆盖旧的 current 值
    Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
        prompt_tokens_billed: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        current_prompt_tokens: u64,
        /// 思考 token（reasoning 模型上报时才有；缺失则省略保持旧 payload 逐字节一致）
        #[serde(skip_serializing_if = "Option::is_none")]
        reasoning_tokens: Option<u64>,
    },
}

impl ChatEvent {
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
        }
    }

    /// 一条用户可见的状态提示（见 [`ChatEvent::Notice`]）。
    pub fn notice(text: impl Into<String>) -> Self {
        Self::Notice { text: text.into() }
    }
}

// ---------------------------------------------------------------------------
// 终态帧构造（SSE 合成与落库摘要共用的唯一实现）
// ---------------------------------------------------------------------------
//
// 为什么住在这里（2026-11 从 `routes/runs.rs` 迁出）：终态帧有**两个**生产者，
// 一个是「终态之后才连上来的 SSE 客户端」需要的兜底合成（`routes`），
// 另一个是「终态事务里写进 run_events 的那条 outcome 摘要」（`db`）。
// 原先实现住在 `routes/runs.rs`，于是 `db::stats::outcome_payload` 只能
// `crate::routes::terminal_payload_json(..)` —— **持久层反向依赖接口层**。
// 两处形状必须逐字同构（否则「重放能收尾、合成不能」），所以它不能各写一份，
// 只能整体搬到两者都能依赖、且不依赖任何业务实现的这一层。

/// 构造「流的**自终止**错误事件」payload（用于 `run 不存在` 这类无从推进的情形）。
///
/// **必须带 `terminal:true`**：这条事件发出后服务端随即结束该 SSE 流，语义上就是终态。
/// 而前端收尾判据是 `type === 'done' || type === 'cancelled' || terminal === true`
/// ——**单看 `type === 'error'` 不终止**。因此若不带 `terminal`，浏览器 EventSource
/// 会把「服务端正常关闭」当作可重连断线，反复重订阅同一条不存在的 run，前端则持续
/// 显示「Agent 执行中」并保留停止按钮，直到 15 秒心跳兜底才恢复。
///
/// `seq` 恒为 0 且调用方不写 SSE `id` 字段（这些事件没有真实事件行 id），保持旧行为。
pub fn stream_error_payload(message: &str) -> String {
    serde_json::json!({
        "seq": 0,
        "type": "error",
        "terminal": true,
        "status": "error",
        "message": message,
    })
    .to_string()
}

/// 构造「**可重连**的服务端瞬时错误」payload（DB 读失败等）。
///
/// **必须不带 `terminal`**：run 本身的终态没有被确认，只是这条 SSE 流读不到它。
/// 旧实现把读库失败也标成 `terminal:true`，前端按契约不再重连，界面永远停在
/// 「执行失败」——而后端任务可能还在跑（2026-11-27 对账发现的假中断）。
/// 标记 `retryable:true` 让前端在 `reduce` 里保持 `status` 不变（不触发终态收尾），
/// 由 SSE 的 `onEnd` 走既有重连/慢速自愈；`/status` 探到真正终态时才收尾。
pub fn stream_retryable_error_payload(message: &str) -> String {
    serde_json::json!({
        "seq": 0,
        "type": "error",
        "status": "error",
        "retryable": true,
        "message": message,
    })
    .to_string()
}

/// 终态事件的 JSON 构造（纯函数，供 SSE 合成、落库摘要与测试共用）。
///
/// `seq` 为 0 或负数时**不写** `seq` 字段：调用方以 `(None, payload)` 发送时
/// 本就不写 SSE 的 `id:`，避免 payload 里出现与 SSE id 不一致的 seq。
pub fn terminal_payload(status: &str, error: Option<&str>, seq: i64) -> serde_json::Value {
    let event_type = match status {
        "done" => "done",
        "cancelled" => "cancelled",
        // 中断在事件协议层用 `error` 承载（前端只认 done/cancelled/terminal），
        // 但正文必须说明「中断」而非笼统的「任务已结束」。
        _ => "error",
    };
    let message = match (status, error) {
        // done / cancelled 无需文案
        ("done", _) | ("cancelled", _) => String::new(),
        ("interrupted", Some(e)) if !e.trim().is_empty() => format!("任务已中断：{e}"),
        ("interrupted", _) => {
            "任务已中断（可能因进程重启或长时间无进展被回收）；可重新发送该消息继续".into()
        }
        (_, Some(e)) if !e.trim().is_empty() => e.to_string(),
        _ => "任务已结束".into(),
    };
    let mut v = serde_json::json!({
        "type": event_type,
        // 稳定的「摘要」标记：`type` 承载前端终态语义（done/error/cancelled）会变，
        // 而清理逻辑需要一条与 status 无关、恒定可识别的字段来区分「摘要」与「重型流式事件」。
        // 不用 `type` 做判据：它每终态不同，写在 SQL 里要枚举四种值，易漂移。
        "outcome": true,
        "terminal": true,
        // 补充结构化 status：前端据此把「中断」与「失败」区分展示，无需解析文案
        "status": status,
        "message": message,
    });
    if seq > 0 {
        v["seq"] = serde_json::Value::from(seq);
    }
    v
}
