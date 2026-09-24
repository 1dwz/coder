//! 热重载共用的原语：配置文件指纹、变更摘要、配置等价判定。
//!
//! MCP（`mcp.rs`）与插件（`plugins.rs`）是两套**独立的运行时**，但它们的「配置文件
//! 变了没变 → 按差量对账」这一段逻辑完全相同，且此前各自复制了一份：
//! `FileFingerprint` 类型别名、`fingerprint_of`、`ReloadOutcome`（含 `has_changes`）、
//! `config_eq`（序列化后比较）——两处注释甚至还互相引用对方（"与 `mcp.rs` 同口径"）。
//!
//! 这类逻辑必须**同口径**才安全：若一处改成「比较内容 hash」而另一处仍是「mtime+大小」，
//! 同一个文件在两套系统里会得到不同的「变了没变」结论，症状是「MCP 重载了但插件没有」，
//! 且极难归因。因此收敛到本模块。

use std::path::Path;
use std::time::SystemTime;

/// 单个配置文件的指纹：`None` = 文件不存在（「从未有过」与「刚被删除」都可区分）。
///
/// 用（mtime, 大小）而非内容 hash：只需发现「变过」而不需知道「变了什么」，
/// 且每轮轮询都很廉价（一次 `metadata` 调用，不读盘）。Windows 下 `mtime` 分辨率为
/// 100ns，进程每若干秒轮询一次，不会漏掉人手动保存的变更。
pub type FileFingerprint = Option<(SystemTime, u64)>;

/// 读取文件指纹；不存在 / 不是普通文件 / 读元数据失败都返回 `None`。
pub fn fingerprint_of(path: &Path) -> FileFingerprint {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((meta.modified().ok()?, meta.len()))
}

/// 配置文件热重载的变更摘要（供日志与手动重载 API 返回）。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ReloadOutcome {
    /// 新增的条目名
    pub added: Vec<String>,
    /// 配置变更并重连的条目名
    pub changed: Vec<String>,
    /// 因文件删除而移除的条目名
    pub removed: Vec<String>,
}

impl ReloadOutcome {
    /// 是否发生了实质变更（三组均空 = 仅文件指纹变化，条目无差异）。
    pub fn has_changes(&self) -> bool {
        !(self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty())
    }

    /// 有变更时打一条 info 日志（无变更时**不输出**，避免每轮轮询刷屏）。
    ///
    /// `scope` 是日志里的主题词（"MCP" / "插件"），使同一份格式在两套子系统里保持一致。
    pub fn log_if_changed(&self, scope: &str) {
        if self.has_changes() {
            tracing::info!(
                added = self.added.len(),
                changed = self.changed.len(),
                removed = self.removed.len(),
                "{scope} 配置热重载完成"
            );
        }
    }
}

/// 用序列化后的 JSON 比较两个配置是否等价。
///
/// 为何不依赖 `PartialEq`：配置结构字段多且含 `HashMap`，序列化后比较一次即可覆盖
/// 全部字段，未来新增字段也不会遗漏（`serde_json` 输出对 map 是确定性有序的，
/// 不受迭代顺序影响）。序列化失败时保守返回 `false`（视为变化 → 触发重连），
/// 不会漏掉配置变更。
pub fn config_eq<T: serde::Serialize>(a: &T, b: &T) -> bool {
    match (serde_json::to_value(a), serde_json::to_value(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 不存在的文件指纹为空() {
        let p = std::env::temp_dir().join("coder-hot-reload-not-exist-xyz.json");
        let _ = std::fs::remove_file(&p);
        assert!(fingerprint_of(&p).is_none());
    }

    #[test]
    fn 目录不算文件() {
        assert!(fingerprint_of(&std::env::temp_dir()).is_none());
    }

    #[test]
    fn 存在的文件指纹随内容变化() {
        let p =
            std::env::temp_dir().join(format!("coder-hot-reload-fp-{}.json", std::process::id()));
        std::fs::write(&p, "a").unwrap();
        let f1 = fingerprint_of(&p).expect("存在文件应有指纹");
        std::fs::write(&p, "abcdef").unwrap();
        let f2 = fingerprint_of(&p).expect("存在文件应有指纹");
        assert_ne!(f1.1, f2.1, "大小变化必须体现在指纹里");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn 变更摘要判空() {
        let empty = ReloadOutcome::default();
        assert!(!empty.has_changes());
        let one = ReloadOutcome {
            added: vec!["x".into()],
            ..Default::default()
        };
        assert!(one.has_changes());
    }

    /// 序列化比较必须忽略字段顺序、识别值差异，且对 map 迭代顺序免疫。
    #[test]
    fn 配置等价用序列化判定() {
        #[derive(serde::Serialize)]
        struct C {
            name: String,
            vars: std::collections::HashMap<String, String>,
        }
        let mk = |v: &[(&str, &str)]| C {
            name: "n".into(),
            vars: v
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        assert!(config_eq(
            &mk(&[("a", "1"), ("b", "2")]),
            &mk(&[("b", "2"), ("a", "1")])
        ));
        assert!(!config_eq(&mk(&[("a", "1")]), &mk(&[("a", "2")])));
    }
}
