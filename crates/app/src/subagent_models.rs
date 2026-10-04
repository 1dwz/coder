//! 子代理的默认模型配置（`subagent_models`）。
//!
//! 存储复用 settings 表：键 `subagent_models` 存 JSON 对象
//! `{ "default": "<模型名>", "types": { "<子代理类型>": "<模型名>" } }`，
//! 与置顶（`workspace_pins`）、会话级模型（`session_models`）同一套路，无需新增表/迁移。
//!
//! # 语义
//!
//! - `default`：**子代理默认模型**。空串 = 未配置 = 跟随上一层（父会话级指定 → 默认模型）。
//! - `types`：**按子代理类型覆盖**（`general` / `research` / `.coder/agents/*.md` 里的自定义类型）。
//!   值为空串或缺失 = 该类型跟随子代理默认。
//!
//! 「空串 = 跟随上一层」是本模块的关键约定：界面上「跟随默认」这一选项必须能表达为
//! 「不写这个键」，否则「我不想覆盖」与「我要覆盖成空」两种意图无法区分。
//!
//! 完整解析链（含「父会话级指定」「默认模型」两层）在 [`crate::settings::resolve_model`]，
//! 本模块只负责这两层的**取值**。
//!
//! # 有界性（7x24 相关）
//!
//! `types` 的条目数由用户显式配置决定，不会随运行时长增长（不同于 `session_models`
//! 按会话数增长、需要删除时清理）。但仍设硬上限 [`MAX_ENTRIES`]：这个键是用户可以手改的
//! JSON，一份畸形/巨大的文件不该让每次解析都去遍历几万条。
//! 超限时**保留前 N 条并告警**，不整份丢弃——丢弃会让「我配的全没了」，
//! 而截断至少还有一部分生效且日志里有据可查。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::db::Db;

const KEY: &str = "subagent_models";

/// `types` 的条目数上限（见模块文档「有界性」）。
const MAX_ENTRIES: usize = 200;

/// 子代理模型配置。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentModels {
    /// 子代理默认模型名；空串 = 未配置。
    #[serde(default)]
    pub default: String,
    /// 按子代理类型覆盖；空串值等价于未配置。
    #[serde(default)]
    pub types: BTreeMap<String, String>,
}

impl SubagentModels {
    /// 归一化：去空白、丢掉空条目（「不覆盖」不该以空串形式留在文件里）。
    pub fn normalize(&mut self) {
        self.default = self.default.trim().to_string();
        self.types = self
            .types
            .iter()
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .filter(|(k, v)| !k.is_empty() && !v.is_empty())
            .take(MAX_ENTRIES)
            .collect();
    }

    /// 某类型显式绑定的模型名（未绑定返回空串）。
    pub fn type_model(&self, agent_type: &str) -> &str {
        self.types
            .get(agent_type.trim())
            .map(|s| s.as_str())
            .unwrap_or("")
    }

    /// 是否存在任何绑定（界面据此显示「未配置」）。
    pub fn is_empty(&self) -> bool {
        self.default.is_empty() && self.types.is_empty()
    }
}

/// 读取配置；解析失败/缺省时返回空配置（= 全部跟随上一层）。
pub fn load(db: &Db) -> SubagentModels {
    let raw = match db.get_setting(KEY) {
        Ok(Some(raw)) => raw,
        Ok(None) => return SubagentModels::default(),
        Err(e) => {
            tracing::warn!("读取子代理模型配置失败: {e:#}");
            return SubagentModels::default();
        }
    };
    match serde_json::from_str::<SubagentModels>(&raw) {
        Ok(mut m) => {
            let before = m.types.len();
            m.normalize();
            if before > MAX_ENTRIES {
                tracing::warn!(
                    "子代理模型配置的类型条目数 {before} 超过上限 {MAX_ENTRIES}，已截断（超出的条目未生效）"
                );
            }
            m
        }
        Err(e) => {
            // 宽容：脏数据回落「全部跟随上一层」，而不是让整份设置不可用。
            tracing::warn!("子代理模型配置不是合法 JSON，按未配置处理: {e}");
            SubagentModels::default()
        }
    }
}

/// 写入配置（整份覆盖，先归一）。
pub fn save(db: &Db, models: &SubagentModels) -> anyhow::Result<()> {
    let mut m = models.clone();
    m.normalize();
    db.set_setting(KEY, &serde_json::to_string(&m)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_db(name: &str) -> (Db, std::path::PathBuf) {
        crate::test_support::db(name)
    }

    /// 往返一致：写进去的绑定读得回来，且与「父会话级 / 默认模型」两层互不干扰。
    #[test]
    fn 读写往返且类型绑定独立() {
        let (db, dir) = tmp_db("coder-test-subagent-models");
        assert!(load(&db).is_empty(), "未配置时必须是空配置");
        let mut m = SubagentModels {
            default: "便宜模型".into(),
            ..Default::default()
        };
        m.types.insert("research".into(), "强模型".into());
        save(&db, &m).unwrap();
        let back = load(&db);
        assert_eq!(back.default, "便宜模型");
        assert_eq!(back.type_model("research"), "强模型");
        // 未绑定的类型 → 空串（调用方据此回落子代理默认）
        assert_eq!(back.type_model("general"), "");
        assert!(!back.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 空串 = 不覆盖：落盘时被丢掉，读回来是「未配置」而不是「覆盖成空」。
    #[test]
    fn 空串等价于未配置() {
        let (db, dir) = tmp_db("coder-test-subagent-models-blank");
        let m = SubagentModels {
            default: "  ".into(),
            types: [
                ("research".to_string(), String::new()),
                ("  ".to_string(), "x".to_string()),
            ]
            .into(),
        };
        save(&db, &m).unwrap();
        assert!(load(&db).is_empty(), "空串与空类型名都该被丢掉");
        // 手写的情况也一样（宽容解析）
        db.set_setting(KEY, r#"{"default":"","types":{"general":""}}"#)
            .unwrap();
        assert!(load(&db).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 脏数据回落空配置且不 panic（用户手改出错的常见形态）。
    #[test]
    fn 脏数据回落空配置() {
        let (db, dir) = tmp_db("coder-test-subagent-models-bad");
        db.set_setting(KEY, "not-json").unwrap();
        assert!(load(&db).is_empty());
        db.set_setting(KEY, r#"[1,2,3]"#).unwrap();
        assert!(load(&db).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 有界性：手改出超量条目时截断到上限，而不是让解析无界遍历或整份丢弃。
    #[test]
    fn 条目数超限时截断() {
        let (db, dir) = tmp_db("coder-test-subagent-models-cap");
        let types: BTreeMap<String, String> = (0..MAX_ENTRIES + 50)
            .map(|i| (format!("t{i}"), format!("m{i}")))
            .collect();
        db.set_setting(
            KEY,
            &serde_json::to_string(&SubagentModels {
                default: String::new(),
                types,
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(load(&db).types.len(), MAX_ENTRIES);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
