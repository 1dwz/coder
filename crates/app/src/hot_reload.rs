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

    /// 累积另一次对账的结果。
    ///
    /// 一次 `reload_if_changed` 可能对账多个 scope（全局层 + N 个已登记的项目根），
    /// 调用方需要拿到**合并后**的摘要；不合并就只能逐次覆盖，前 N-1 次变更在日志与
    /// 手动重载 API 的返回值里凭空消失。
    pub fn merge(&mut self, other: ReloadOutcome) {
        self.added.extend(other.added);
        self.changed.extend(other.changed);
        self.removed.extend(other.removed);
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
mod tests;
