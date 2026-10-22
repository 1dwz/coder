//! 统一的聊天/任务事件枚举（SSE 帧的唯一来源）。
//!
//! 从 `agent/mod.rs` 抽出：这是**前后端之间的事件契约**，与 agent 的执行逻辑正交，
//! 但被 agent、runs（事件落库）与 routes（SSE 重放）共同引用，单独成模块更便于对照契约。

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatEvent {
    /// Typed UI Block：UI 投影事件，不进入 LLM 上下文；旧事件仍保留兼容。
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
    Delta {
        text: String,
    },
    ToolStart {
        call_id: String,
        tool: String,
        args: serde_json::Value,
    },
    ToolResult {
        call_id: String,
        tool: String,
        result: String,
        elapsed_ms: u64,
    },
    /// 子代理开始执行（spawn_subagent 进度事件；session_id 供前端订阅子代理工具调用）
    SubagentStart {
        run_id: String,
        /// `tasks[]` 里的稳定下标：前端按下标而非 `name` 配对进度与结果
        /// （`name` 可能重复，按名字配对会把两张卡串成一张）。
        task_index: usize,
        name: String,
        /// 一句话职责（`tasks[].description`）；前端卡片标题优先展示它
        description: String,
        /// 实际生效的子代理类型名（未指定时回落内置 `general`）
        agent: String,
        /// 模型是否显式传了 `agent`（false = 参数遗漏、回落默认）
        agent_explicit: bool,
        /// 该子任务解析时发现的问题（缺字段/类型不符被忽略），空 = 参数齐备
        warnings: Vec<String>,
        task: String,
        session_id: String,
        batch_id: Option<String>,
        depth: u32,
    },
    /// 子代理到达终态 done/failed（spawn_subagent 进度事件）
    SubagentDone {
        run_id: String,
        /// 与 `SubagentStart` 同一取值的 `tasks[]` 下标。
        task_index: usize,
        name: String,
        status: String,
        summary: String,
        /// 该子任务整段生命周期（含重试退避）的墙钟耗时（毫秒）。
        elapsed_ms: u64,
        batch_id: Option<String>,
        depth: u32,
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
        /// 发生层次：`llm`（一次调用内部）。留作扩展（goal 轮间重试走 Goal DTO）。
        scope: String,
        /// 即将进行的是第几次重试（1 起）
        attempt: u32,
        /// 重试次数上限
        max_attempts: u32,
        /// 本次将等待的毫秒数（**只用于文案**「5s 后重试」）
        delay_ms: u64,
        /// 等待的**绝对**到期时刻（RFC3339，与 `goals.next_retry_at` 同口径）。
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
    pub fn delta(text: impl Into<String>) -> Self {
        Self::Delta { text: text.into() }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self::Error {
            message: message.into(),
        }
    }
}
