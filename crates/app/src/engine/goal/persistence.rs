//! Goal 记录的恢复投影（逐条对应上游 `goal-persistence.ts`）。
//!
//! 输入由调用方给出（DB 层把 `goal_state_records` 行转成 [`GoalRecoveryRecord`]），
//! 这里只做纯选择：从后往前找**最新可解析**的 `goal_state` 记录；新记录坏掉就回退到更旧的
//! 可解析记录并 warn；全都不可解析 → `Unsupported`（上层据此进入粘性的持久化不可用）；
//! 根本没有 `goal_state` 记录 → `None`。只有 `goal_state` 是候选——旧的 `goal_status`
//! 卡片是历史，不是状态。
//!
//! 与 protocol 同属待接线的纯单元，接线前整体 `allow(dead_code)`。

#![allow(dead_code)]

use serde_json::Value;

use super::protocol::GoalStateRecordPayloadV2;
use super::reducer::parse_goal_state_record_payload_v2;

/// transcript 里一条记录的恢复所需切片（`record_type` 对应上游 `type`）。
#[derive(Debug, Clone, PartialEq)]
pub struct GoalRecoveryRecord {
    pub uuid: String,
    pub record_type: String,
    pub subtype: Option<String>,
    /// 上游可缺省；缺省按 `Value::Null` 传（解析会被拒，与 undefined 同结论）。
    pub system_payload: Value,
}

impl GoalRecoveryRecord {
    pub fn new(
        uuid: impl Into<String>,
        record_type: impl Into<String>,
        subtype: Option<&str>,
        system_payload: Value,
    ) -> Self {
        Self {
            uuid: uuid.into(),
            record_type: record_type.into(),
            subtype: subtype.map(str::to_string),
            system_payload,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // V2 携带整份 payload（qwen 语义的恢复结果），装箱会改公开形状
pub enum GoalRecovery {
    V2 { payload: GoalStateRecordPayloadV2 },
    Unsupported { reason: String },
    None,
}

impl GoalRecovery {
    /// 与上游判别式同名的种类标签（`v2` / `unsupported` / `none`）。
    pub fn kind(&self) -> &'static str {
        match self {
            Self::V2 { .. } => "v2",
            Self::Unsupported { .. } => "unsupported",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GoalRecoverySelection {
    pub recovery: GoalRecovery,
    pub source_uuid: Option<String>,
}

pub fn recover_goal_from_records(records: &[GoalRecoveryRecord]) -> GoalRecovery {
    select_goal_recovery_from_records(records).recovery
}

pub fn select_goal_recovery_from_records(records: &[GoalRecoveryRecord]) -> GoalRecoverySelection {
    let mut unsupported: Option<GoalRecovery> = None;
    let mut unsupported_source_uuid: Option<String> = None;
    let mut skipped_uuids: Vec<String> = Vec::new();
    for record in records.iter().rev() {
        if record.subtype.as_deref() != Some("goal_state") {
            continue;
        }
        let payload = if record.record_type == "system" {
            parse_goal_state_record_payload_v2(&record.system_payload)
        } else {
            None
        };
        if let Some(payload) = payload {
            if !skipped_uuids.is_empty() {
                // 恢复会取最新可解析记录：跳过更新的坏记录等于静默回退到更旧的迁移，
                // 不是调用方能处理的错误（Goal 仍能恢复），但必须留下唯一一条可追的痕迹。
                tracing::warn!("{}", skipped_records_warning(&skipped_uuids, &record.uuid));
            }
            return GoalRecoverySelection {
                recovery: GoalRecovery::V2 { payload },
                source_uuid: Some(record.uuid.clone()),
            };
        }
        skipped_uuids.push(record.uuid.clone());
        if unsupported.is_none() {
            unsupported = Some(GoalRecovery::Unsupported {
                reason: format!(
                    "Goal lifecycle record {} is malformed or uses an unsupported version",
                    record.uuid
                ),
            });
            unsupported_source_uuid = Some(record.uuid.clone());
        }
    }
    match unsupported {
        Some(recovery) => GoalRecoverySelection {
            recovery,
            source_uuid: unsupported_source_uuid,
        },
        None => GoalRecoverySelection {
            recovery: GoalRecovery::None,
            source_uuid: None,
        },
    }
}

fn skipped_records_warning(skipped_uuids: &[String], source_uuid: &str) -> String {
    format!(
        "Goal recovery skipped {} newer goal_state record(s) that did not parse ({}) and restored from {}.",
        skipped_uuids.len(),
        skipped_uuids.join(", "),
        source_uuid
    )
}

/// 恢复候选只有 `goal_state`；预先写进 transcript 的旧 `goal_status` 卡片不算。
pub fn is_goal_recovery_candidate(record: &GoalRecoveryRecord) -> bool {
    record.subtype.as_deref() == Some("goal_state")
}

/// 恢复投影读取的记录切片：非候选返回 `None`；候选解析成功带解析后的 payload，
/// 否则带 `null`（解析失败/非 system 记录）。
pub fn normalize_goal_recovery_record(record: &GoalRecoveryRecord) -> Option<GoalRecoveryRecord> {
    if !is_goal_recovery_candidate(record) {
        return None;
    }
    let system_payload = if record.record_type == "system" {
        parse_goal_state_record_payload_v2(&record.system_payload)
            .and_then(|payload| serde_json::to_value(&payload).ok())
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    Some(GoalRecoveryRecord {
        uuid: record.uuid.clone(),
        record_type: record.record_type.clone(),
        subtype: record.subtype.clone(),
        system_payload,
    })
}
