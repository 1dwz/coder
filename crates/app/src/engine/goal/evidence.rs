//! Goal 证据窗构建（逐条对应上游 `goal-evidence.ts` + `goal-tool-result-provenance.ts`）。
//!
//! # 证据窗是什么
//!
//! 终态提案（complete / blocked）由一个独立的 verifier 裁决，它**只看**这份有界证据窗：
//! 证据游标（创建/编辑 Goal 时那条 `goal_state` 记录的 uuid 位置）之后、属于当前 Goal
//! revision、`provenance` 相干、有可见内容的最新那批记录。窗口从最新往旧填，一旦某条
//! 放不下字节预算就停止，更旧的只计入 `omitted`——「连续尾部」让 `omitted` 永远表示
//! 「比窗口里所有记录更旧」，verifier 才知道缺了哪一头。
//!
//! # coder 的映射规则（契约 D3；与 qwen 记录模型不同，逐条写在这里）
//!
//! qwen 的证据记录是 JSONL transcript 里的 `{type, subtype, provenance, goalContext,
//! message.parts}`；coder 的持久单位是 `messages` 表的 [`Message`] 行，provenance 不另存
//! 一列，而是从既有字段**推导**：
//!
//! | `messages` 形状 | provenance | 进证据窗？ | proofKind |
//! |---|---|---|---|
//! | `role=user` 且无 `kind` | `real_user` | 是 | `user_input` |
//! | `role=user` 且 `kind='input'`（任务中途用户补入的纠偏） | `real_user` | 是 | `user_input` |
//! | `role=user` 且 `kind='context'`（首轮注入的上下文段） | `system` | 否 | — |
//! | `role=user` 且 `kind='tool_image'`（工具图片补写行） | `system` | 否 | — |
//! | `role=user` 且 `kind='goal_continuation'`（宿主续跑提示） | `goal_runtime` | 否 | — |
//! | `role=user` 且 `kind='background_task'` / `'subagent_result'` | `execution_output` | 是 | `execution_output` |
//! | `role=user` 且其它未知 `kind`（宿主注入、不是用户发言） | `system` | 否 | — |
//! | `role=assistant` | `assistant_output` | 是 | `delivered_output` |
//! | `role=tool`，`tool_name` ∈ `get_goal` / `update_goal` / `propose_goal` | `goal_runtime` | 否 | — |
//! | `role=tool`，`tool_name` ∈ 队友六工具（见下） | `execution_output` | 是 | `execution_output` |
//! | `role=tool`，其余工具（含无 `tool_name`） | `tool_result` | 是 | `external_fact` |
//! | `role=summary` | `system` | 否 | — |
//! | 其它 role | `system` | 否 | — |
//!
//! - **`background_task` / `subagent_result` 为什么选 `execution_output` 而不是 `system`**：
//!   这两条是宿主回注的**交付文本**（后台命令的完成通知 / 子代理的终局回答），不是真实用户
//!   发言，但它们是模型需要的运行结果。qwen 把脚本与聚合包装器（`exec`/`agent`/`advisor`/
//!   `workflow`/`thread_read`）的输出定为 `execution_output`：能让 verifier 读到、但**不能**
//!   用来证明外部事实（`external_fact`），因为包装器的摘要可以转抄、改写或编造上游结果。
//!   coder 的这两条回注正是同一种「聚合结果」，因此归 `execution_output`——若归 `system`
//!   它们会彻底看不见，若归 `tool_result` 则会被当成可证明外部事实的一手观察。
//! - **队友六工具为什么是 `execution_output`**：qwen 的包装类工具（`exec`/`agent`/`advisor`/
//!   `workflow`/`thread_read`）在 coder 里的对应物是队友工具 `request_teammate` /
//!   `assign_task` / `wait_teammate` / `get_teammate_transcript` / `list_teammates` /
//!   `dismiss_teammate`（契约 D3/D11）。队友的交付同样是「另一个参与者记录的文本」，
//!   verifier 不得把它当作外部事实；真正的一手证据是父 Goal turn 里直接工具调用的结果。
//!   目标三工具的结果是 Goal 自己的记账（`goal_runtime`），绝不升级为 `external_fact`，
//!   否则 Goal 引用自己读出的元数据当证据会形成循环论证。
//! - **`GoalControl` / `ModPrompt`**：qwen 里 `goal_state` 记录（`goal_control`）与 Mod 自带
//!   提示（`mod_prompt`）都不是证据。coder 的 `goal_state` 记录住在 `goal_state_records`
//!   而不是 `messages` 表（不会出现在证据链里），Mod 机制也不存在；两个枚举变体保留是为
//!   了与上游线值一一对应，本函数不会产出它们。
//! - **与上游的其它差异**：
//!   - qwen 的 `mid_turn_user_message` subtype ↔ coder `kind='input'`；qwen 的
//!     `code_mode_tool_result` subtype（单独记录的一手结果）coder 无 code mode，不产生。
//!   - qwen 的 `tool_call` 桥接与 `functionCall/functionResponse` 旧记录归类（按 call id
//!     把被包装的 `exec` 结果降级为 `execution_output`）在 coder 无对应物：coder 的工具行
//!     直接带 `tool_name`，归类只看 `tool_name`（大小写不敏感，对齐上游 `canonicalToolName`
//!     归一后的小写比较）。
//!   - qwen 的 `projectUserTranscriptForDisplay`（把 `displayText` 与模型面 `parts` 分开、
//!     剥掉 hook-context 尾巴）在 coder 无对应物：`messages.content` 本身就是唯一的用户可见
//!     文本投影（图片另列），因此 `real_user` 的内容就是 `content.trim()`。
//!   - 证据条目的 proofKind 在 coder 是 provenance 的**纯函数**（没有 legacy 记录可按
//!     functionResponse 名再嗅探），[`GoalEvidenceRecord::proof_kind`] 由
//!     [`evidence_record_from_message`] 填好；窗口仍按 provenance 再映射一次（上游
//!     `proofKindOf` 的对应位置），不信任外部可构造的字段。
//!   - [`build_goal_verifier_evidence_window`] 收到的 `chain` 已由调用方截为「严格在
//!     `evidenceCursor` 之后」的时间升序候选；`cursor_not_found` 由 runtime 查记录表解析
//!     `evidenceCursor.recordId` 时判定（契约 §4.2 注），本函数不重查游标在链中的下标。
//!   - [`EvidenceSourceUnavailableCode::message`] 的签名返回 `&'static str`：上游错误消息
//!     里嵌了具体 uuid / 游标 id，这里只能给静态文案（动态 id 留给 runtime 记日志）。

#![allow(dead_code)]

use std::collections::HashSet;

use serde::Serialize;

use super::protocol::{GoalEvidenceProofKind, GoalRecord, GoalTurnPermit};
use crate::platform::db::{
    Message, BACKGROUND_TASK_MESSAGE_KIND, INPUT_MESSAGE_KIND, SUBAGENT_RESULT_MESSAGE_KIND,
};

/// 一条记录进入 verifier 窗口后的内容上限（UTF-8 字节）。
///
/// 为什么截中间：工具结果开头是命令、结尾是结论行（「Tests 412 passed」），用户消息结尾
/// 是决定，所以保留头 3000 字节 + 尾巴的剩余预算，中间用标记替代。
pub const VERIFIER_EVIDENCE_CONTENT_BYTE_LIMIT: usize = 8_000;
/// 截断时保留的头部字节数。
pub const VERIFIER_EVIDENCE_HEAD_BYTES: usize = 3_000;
/// 中间截断的标记（与上游逐字符一致：`\n` + U+2026 省略号 + `[middle truncated]` + `\n`）。
pub const VERIFIER_EVIDENCE_MIDDLE_TRUNCATION_MARKER: &str = "\n…[middle truncated]\n";
/// verifier 请求至少要为证据留出的字节数：一条到内容上限的记录、每个字节被 JSON 转义
/// 翻倍，再加键与 id 的开销（= 8000 × 2 + 512）。低于它窗口只剩残片或为空，verifier
/// 只能拒绝、模型只能再次提案；这时该缩小的是 objective，由 runtime 如实告诉用户。
pub const VERIFIER_EVIDENCE_WINDOW_MIN_BYTES: usize =
    VERIFIER_EVIDENCE_CONTENT_BYTE_LIMIT * 2 + 512;

/// 目标三工具（Goal 自己的记账，不是证据）。
const GOAL_TOOL_NAMES: [&str; 3] = ["get_goal", "update_goal", "propose_goal"];
/// 队友六工具（聚合/包装类的 `execution_output`）。
const TEAMMATE_TOOL_NAMES: [&str; 6] = [
    "request_teammate",
    "assign_task",
    "wait_teammate",
    "get_teammate_transcript",
    "list_teammates",
    "dismiss_teammate",
];

/// 记录的来源归类（上游 `GoalRecordProvenance` 中与 Goal 证据有关的子集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceProvenance {
    RealUser,
    AssistantOutput,
    ToolResult,
    ExecutionOutput,
    GoalRuntime,
    GoalControl,
    System,
    ModPrompt,
}

impl EvidenceProvenance {
    /// 上游线值（写进 verifier 请求的 `provenance` 字段）。
    pub fn wire(self) -> &'static str {
        match self {
            Self::RealUser => "real_user",
            Self::AssistantOutput => "assistant_output",
            Self::ToolResult => "tool_result",
            Self::ExecutionOutput => "execution_output",
            Self::GoalRuntime => "goal_runtime",
            Self::GoalControl => "goal_control",
            Self::System => "system",
            Self::ModPrompt => "mod_prompt",
        }
    }
}

/// 消息行上的 goal 轮上下文（v4 的 `goal_id` / `goal_revision` / `goal_turn_id` 三列）。
///
/// 三列同生同灭；只有三列都合法（goalId 非空白、revision ≥ 1、turnId 非空白）才解析出
/// 上下文——任何一列缺失或非法都按「不在 Goal 轮里」处理，记录不会进证据窗。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalEvidenceContext {
    pub goal_id: String,
    pub revision: i64,
    pub turn_id: String,
}

/// coder 侧的证据记录（`messages` 行的投影；窗口与 verifier 的输入单位）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalEvidenceRecord {
    /// = `messages.id.to_string()`（证据游标与条目 uuid 共用这一命名空间）。
    pub uuid: String,
    pub provenance: EvidenceProvenance,
    /// 三列解析出的 goal 上下文；`None` = 不属于任何 Goal 轮（窗口会跳过）。
    pub goal_context: Option<GoalEvidenceContext>,
    /// 已提取好的可见内容（assistant 不含 reasoning）。
    pub content: String,
    /// 证据型才有（上游 `proofKindOf` 的映射结果；非证据型为 `None`）。
    pub proof_kind: Option<GoalEvidenceProofKind>,
}

/// 送给 verifier 的一条证据（`GoalVerifierEvidenceRecord` 的 Rust 形态）。
///
/// 字段顺序与上游请求里的对象字面量一致（uuid, provenance, turnId, proofKind, content）；
/// 序列化字节数就是证据窗预算的计量单位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalVerifierEvidenceEntry {
    pub uuid: String,
    pub provenance: String,
    /// 上游恒为字符串；契约用 `Option` 以便手工构造（`None` 时该键省略，等价于
    /// JSON.stringify 对 undefined 属性省略键）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub proof_kind: String,
    pub content: String,
}

/// 终态提案的裁决依据：Goal 转录的尾部 + 被预算挤掉的更旧记录条数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalVerifierEvidenceWindow {
    /// 最新记录在前（newest first）。
    pub evidence: Vec<GoalVerifierEvidenceEntry>,
    /// 窗口里记录所属的 Goal turn（oldest first，去重）。
    pub turn_ids: Vec<String>,
    /// 字节预算放不下的更旧候选条数（只计数、不渲染）。
    pub omitted: usize,
}

/// 证据窗无法锚定时的错误码（上游 `EvidenceSourceUnavailableCode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceSourceUnavailableCode {
    CursorUnset,
    /// 由 runtime 解析 `evidenceCursor.recordId` 时判定，不由窗口函数抛。
    CursorNotFound,
    DuplicateRecordUuid,
    PermitGoalMismatch,
    /// 以下三项在上游只有类型定义、没有抛出点；coder 保留同样的枚举值，供接线层
    /// 在各自的校验点复用。
    MalformedTurnContext,
    TurnReentry,
    CurrentTurnNotTail,
}

impl EvidenceSourceUnavailableCode {
    /// 人读文案。上游消息嵌具体 uuid / 游标 id，这里受 `&'static str` 签名限制只给固定文案。
    pub fn message(self) -> &'static str {
        match self {
            Self::CursorUnset => "The Goal evidence cursor is not available.",
            Self::CursorNotFound => {
                "The Goal evidence cursor is not in the active transcript chain."
            }
            Self::DuplicateRecordUuid => {
                "The active transcript chain contains duplicate record UUIDs."
            }
            Self::PermitGoalMismatch => {
                "The current Goal permit does not match the Goal evidence revision."
            }
            Self::MalformedTurnContext => "The Goal turn context is malformed.",
            Self::TurnReentry => "The Goal turn re-entered the active transcript chain.",
            Self::CurrentTurnNotTail => {
                "The current Goal turn is not at the tail of the active transcript chain."
            }
        }
    }
}

/// provenance → proofKind（上游 `proofKindOf` 的 coder 版，等价于一个纯函数）。
///
/// 为什么纯函数就够：上游需要看 `functionResponse.name` 是因为旧记录没有包装类
/// provenance 标记；coder 的统一入口 [`evidence_record_from_message`] 已经按 `tool_name`
/// 把包装/队友工具标成 `ExecutionOutput`，因此 proofKind 完全由 provenance 决定。
fn proof_kind_for_provenance(provenance: EvidenceProvenance) -> Option<GoalEvidenceProofKind> {
    match provenance {
        EvidenceProvenance::RealUser => Some(GoalEvidenceProofKind::UserInput),
        EvidenceProvenance::AssistantOutput => Some(GoalEvidenceProofKind::DeliveredOutput),
        EvidenceProvenance::ExecutionOutput => Some(GoalEvidenceProofKind::ExecutionOutput),
        EvidenceProvenance::ToolResult => Some(GoalEvidenceProofKind::ExternalFact),
        EvidenceProvenance::GoalRuntime
        | EvidenceProvenance::GoalControl
        | EvidenceProvenance::System
        | EvidenceProvenance::ModPrompt => None,
    }
}

/// 只有这四类 provenance 是**证据**（其余都只进链、不进窗口）。
fn is_evidence_provenance(provenance: EvidenceProvenance) -> bool {
    matches!(
        provenance,
        EvidenceProvenance::RealUser
            | EvidenceProvenance::AssistantOutput
            | EvidenceProvenance::ToolResult
            | EvidenceProvenance::ExecutionOutput
    )
}

/// 从一条 `messages` 行推导 provenance（映射表见模块文档；契约 D3）。
fn provenance_of_message(message: &Message) -> EvidenceProvenance {
    match message.role.as_str() {
        "user" => match message.kind.as_deref() {
            None => EvidenceProvenance::RealUser,
            Some(kind) if kind == INPUT_MESSAGE_KIND => EvidenceProvenance::RealUser,
            Some(kind) if kind == super::CONTINUATION_KIND => EvidenceProvenance::GoalRuntime,
            Some(kind)
                if kind == BACKGROUND_TASK_MESSAGE_KIND || kind == SUBAGENT_RESULT_MESSAGE_KIND =>
            {
                EvidenceProvenance::ExecutionOutput
            }
            // 其余 user kind（`context` / `tool_image` / 空串 / 一切未知宿主注入）都不是
            // 用户说的话。
            Some(_) => EvidenceProvenance::System,
        },
        "assistant" => EvidenceProvenance::AssistantOutput,
        "tool" => match message.tool_name.as_deref() {
            Some(name) => {
                let lower = name.trim().to_ascii_lowercase();
                if GOAL_TOOL_NAMES.contains(&lower.as_str()) {
                    EvidenceProvenance::GoalRuntime
                } else if TEAMMATE_TOOL_NAMES.contains(&lower.as_str()) {
                    EvidenceProvenance::ExecutionOutput
                } else {
                    EvidenceProvenance::ToolResult
                }
            }
            // 没有工具名的 tool 行仍是一手工具观察（不是 Goal 记账）。
            None => EvidenceProvenance::ToolResult,
        },
        // 压缩摘要与未知角色都不算证据：摘要是模型对历史的再叙述。
        "summary" => EvidenceProvenance::System,
        _ => EvidenceProvenance::System,
    }
}

/// 三列 goal 上下文 → [`GoalEvidenceContext`]（对齐上游 `parseGoalContext` 的校验口径）。
fn goal_context_of_message(message: &Message) -> Option<GoalEvidenceContext> {
    let goal_id = message.goal_id.as_deref()?;
    let revision = message.goal_revision?;
    let turn_id = message.goal_turn_id.as_deref()?;
    if goal_id.trim().is_empty() || turn_id.trim().is_empty() || revision < 1 {
        return None;
    }
    Some(GoalEvidenceContext {
        goal_id: goal_id.to_string(),
        revision,
        turn_id: turn_id.to_string(),
    })
}

/// 工具结果的内容提取：等价于上游 `JSON.stringify({ name?, response })`。
///
/// coder 的工具结果列 `tool_result` 是原始结果文本，即上游 `functionResponse.response`
/// 的原值（不把它再解析成 JSON：工具层并不保证它是 JSON，且用户可见内容就是这段文本）。
fn render_tool_response(message: &Message) -> String {
    let Some(response) = message.tool_result.as_deref() else {
        // 上游 `functionResponse.response === undefined` → 空串（窗口会跳过该记录）。
        return String::new();
    };
    let mut object = serde_json::Map::new();
    if let Some(name) = message.tool_name.as_deref() {
        object.insert(
            "name".to_string(),
            serde_json::Value::String(name.to_string()),
        );
    }
    object.insert(
        "response".to_string(),
        serde_json::Value::String(response.to_string()),
    );
    serde_json::to_string(&serde_json::Value::Object(object)).unwrap_or_default()
}

/// 记录的内容提取：assistant 只取可见 `content`（不含 `reasoning`）；tool 取工具结果
/// 渲染；其余取 `content` 文本投影。
fn content_of_message(message: &Message) -> String {
    if message.role == "tool" {
        render_tool_response(message)
    } else {
        message.content.as_deref().unwrap_or("").trim().to_string()
    }
}

/// 把一条 `messages` 行投影成证据记录（契约 §4.2 的唯一直通入口）。
///
/// 入口不 panic：任何字段缺失（无 content / 无 goal 三列 / 无 tool_result）都落成空串或
/// `None`，由窗口按上游语义跳过。
pub fn evidence_record_from_message(m: &Message) -> GoalEvidenceRecord {
    let provenance = provenance_of_message(m);
    GoalEvidenceRecord {
        uuid: m.id.to_string(),
        provenance,
        goal_context: goal_context_of_message(m),
        content: content_of_message(m),
        proof_kind: proof_kind_for_provenance(provenance),
    }
}

/// 把一个字符串按 UTF-8 字节上限切前缀，不切坏码点（上游 `capPreviewBytes`）。
fn cap_preview_bytes(value: &str, limit: usize) -> String {
    if value.len() <= limit {
        return value.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in value.chars() {
        let bytes = ch.len_utf8();
        if used + bytes > limit {
            break;
        }
        used += bytes;
        out.push(ch);
    }
    out
}

/// 取一个字符串的**最长后缀**，不超过 `budget` 字节且落在码点边界上（上游
/// `takeTrailingBytes`）。从尾部按码点向前退，开销与预算成正比而不是与整段日志成正比。
fn take_trailing_bytes(value: &str, budget: usize) -> String {
    let mut used = 0usize;
    let mut start = value.len();
    for (index, ch) in value.char_indices().rev() {
        let bytes = ch.len_utf8();
        if used + bytes > budget {
            break;
        }
        used += bytes;
        start = index;
    }
    value[start..].to_string()
}

/// 单条证据内容截断：整条 ≤ 8000 字节原样保留；超过则「头 3000 + 标记 + 尾剩余预算」。
fn cap_verifier_evidence_content(content: &str) -> String {
    if content.len() <= VERIFIER_EVIDENCE_CONTENT_BYTE_LIMIT {
        return content.to_string();
    }
    let tail_budget = VERIFIER_EVIDENCE_CONTENT_BYTE_LIMIT
        - VERIFIER_EVIDENCE_HEAD_BYTES
        - VERIFIER_EVIDENCE_MIDDLE_TRUNCATION_MARKER.len();
    format!(
        "{}{}{}",
        cap_preview_bytes(content, VERIFIER_EVIDENCE_HEAD_BYTES),
        VERIFIER_EVIDENCE_MIDDLE_TRUNCATION_MARKER,
        take_trailing_bytes(content, tail_budget)
    )
}

/// 一条证据条目在请求里占的字节数：`JSON.stringify(entry)` + 数组逗号，再加首次出现的
/// turnId 的 JSON 字节与逗号（同一个 turn 的后续记录不再为 id 付费）。
fn evidence_entry_cost(entry: &GoalVerifierEvidenceEntry, is_new_turn: bool) -> usize {
    let entry_bytes = serde_json::to_string(entry)
        .map(|text| text.len())
        .unwrap_or(0);
    let turn_bytes = if is_new_turn {
        entry
            .turn_id
            .as_deref()
            .map(|turn_id| {
                serde_json::to_string(turn_id)
                    .map(|text| text.len())
                    .unwrap_or(0)
                    + 1
            })
            .unwrap_or(0)
    } else {
        0
    };
    entry_bytes + 1 + turn_bytes
}

fn is_valid_goal_context(context: &GoalEvidenceContext) -> bool {
    !context.goal_id.trim().is_empty()
        && context.revision >= 1
        && !context.turn_id.trim().is_empty()
}

/// 构建终态提案的证据窗（上游 `buildGoalVerifierEvidenceWindow` 的精确移植）。
///
/// 参数 `chain` 是**时间升序**、由调用方截为「严格在 `evidenceCursor` 之后」的候选记录。
/// 返回 `Err(code)` 当窗口无法锚定：permit 与 Goal 不匹配（或 turnId 为空）、游标未设置
/// （`recordId: null`）、或链中 uuid 重复。一个还没有记录任何东西的 Goal **不是错误**：
/// 窗口为空，verifier 会以拒绝作答，模型可以据此行动。
pub fn build_goal_verifier_evidence_window(
    goal: &GoalRecord,
    permit: &GoalTurnPermit,
    chain: &[GoalEvidenceRecord],
    budget_bytes: usize,
) -> Result<GoalVerifierEvidenceWindow, EvidenceSourceUnavailableCode> {
    // 上游顺序：先校验 permit 与 Goal 一致，再找游标。
    if permit.goal_id != goal.goal_id
        || permit.revision != goal.revision
        || permit.turn_id.trim().is_empty()
    {
        return Err(EvidenceSourceUnavailableCode::PermitGoalMismatch);
    }
    if goal.evidence_cursor.record_id.is_none() {
        return Err(EvidenceSourceUnavailableCode::CursorUnset);
    }
    // 链里重复的 uuid 意味着转录被拼过或回放重入，证据锚点不可信。
    let mut seen_uuids: HashSet<&str> = HashSet::with_capacity(chain.len());
    for record in chain {
        if !seen_uuids.insert(record.uuid.as_str()) {
            return Err(EvidenceSourceUnavailableCode::DuplicateRecordUuid);
        }
    }

    let mut evidence: Vec<GoalVerifierEvidenceEntry> = Vec::new();
    let mut seen_turn_ids: HashSet<String> = HashSet::new();
    // 按「第一次遇到」的顺序存放（这里从新到旧遍历，最后反转成 oldest-first）。
    let mut turn_ids_newest_first: Vec<String> = Vec::new();
    let mut remaining = budget_bytes;
    let mut full = false;
    let mut omitted: usize = 0;

    for record in chain.iter().rev() {
        let provenance = record.provenance;
        // provenance 相干性：非证据类（system / goal_runtime / goal_control / mod_prompt）
        // 连候选都不是，不计入 omitted。
        if !is_evidence_provenance(provenance) {
            continue;
        }
        let Some(context) = record.goal_context.as_ref() else {
            continue;
        };
        // 只收属于当前 Goal revision 的记录；goalContext 不合法的同样不进候选。
        if !is_valid_goal_context(context)
            || context.goal_id != goal.goal_id
            || context.revision != goal.revision
        {
            continue;
        }
        if full {
            // 只计数不渲染：长会话窗口后面可能挂着上千条工具结果，一条都不会发出去。
            omitted += 1;
            continue;
        }
        let content = record.content.trim();
        if content.is_empty() {
            // 上游：没有可见内容的记录（例如只有思考的 assistant 行）不是候选。
            continue;
        }
        let Some(proof_kind) = proof_kind_for_provenance(provenance) else {
            continue;
        };
        let entry = GoalVerifierEvidenceEntry {
            uuid: record.uuid.clone(),
            provenance: provenance.wire().to_string(),
            turn_id: Some(context.turn_id.clone()),
            proof_kind: proof_kind.as_wire_str().to_string(),
            content: cap_verifier_evidence_content(content),
        };
        let is_new_turn = !seen_turn_ids.contains(&context.turn_id);
        let bytes = evidence_entry_cost(&entry, is_new_turn);
        if bytes > remaining {
            // 窗口是连续尾部：一旦某条放不下，更旧的全都跟着丢弃，`omitted` 才永远表示
            // 「比窗口里所有记录更旧」。
            full = true;
            omitted += 1;
            continue;
        }
        remaining -= bytes;
        if is_new_turn {
            seen_turn_ids.insert(context.turn_id.clone());
            turn_ids_newest_first.push(context.turn_id.clone());
        }
        evidence.push(entry);
    }

    turn_ids_newest_first.reverse();
    Ok(GoalVerifierEvidenceWindow {
        evidence,
        turn_ids: turn_ids_newest_first,
        omitted,
    })
}

#[cfg(test)]
mod tests;
