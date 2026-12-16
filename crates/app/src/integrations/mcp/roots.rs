//! 「活跃工作区根」集合：内存里的 MCP 项目层凭什么保活。
//!
//! 项目级配置按**会话 cwd** 解析之后，进程里就要同时记着若干个工作区的项目层。
//! 那是**有界内存**问题的核心：历史工作区是无界的，若「见过就留着」，
//! `servers` 会随会话数单调增长（每个根还各带一批 stdio 子进程 / HTTP 会话）。
//!
//! 本模块给出唯一的「该留哪些根」判据：**有活跃任务的会话 cwd ∪ 置顶工作区**。
//! 每轮重算、不累积——它不是历史记录，只描述「此刻可能需要项目级 MCP 配置的地方」。
//! 周期任务每轮把它喂给 [`crate::integrations::mcp::McpManager::reload_if_changed`]，
//! 后者据此登记新根、回收无引用的根。

use crate::platform::db::Db;

/// 当前活跃的工作区根（原始路径，去重由 `McpManager` 的归一化键完成）。
///
/// 两处来源各有理由：
/// - **有活跃任务的会话**：任务正在跑，它的项目级 MCP 工具随时会被调用；
/// - **置顶工作区**：人把它们钉在侧栏上，就是「我常在这儿干活」，回收后下次打开
///   要重新付一次 stdio 冷启动。
///
/// 读库失败按「只算读到的部分」处理并记日志——**不**因此拒绝回收：
/// 少保活一个根只会让那个根多一次重新登记（下次有人在那里开会话时），
/// 而 `servers` 里的项目条目若一直不回收，内存会无界增长（7x24 标准里更严重的那一侧）。
pub(crate) fn active_roots(db: &Db) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    match db.distinct_active_session_cwds() {
        Ok(v) => roots.extend(v),
        Err(e) => tracing::warn!("读取活跃任务的工作目录失败（本轮少保活这些根）: {e:#}"),
    }
    match crate::workspace::pins::load(db) {
        Ok(v) => roots.extend(v),
        Err(e) => tracing::warn!("读取置顶工作区失败（本轮少保活这些根）: {e:#}"),
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只有**有活跃任务**的会话才算活跃根：早就结束的历史会话不进来。
    ///
    /// 这条用例守的是有界性本身：若判据退化成 `distinct_session_cwds`（全部历史会话），
    /// `T2` 就会出现在结果里——那正是「随历史会话数单调增长」的形状。
    #[test]
    fn 活跃根只收有活跃任务的会话与置顶工作区() {
        let (state, dir) = crate::test_support::state("mcp-active-roots");
        let db = &state.db;
        // T1：有活跃任务；T2：任务已结束；T3：置顶但无会话
        let t1 = db.create_session("D:/ws/active").unwrap();
        // `create_run_if_idle` / `create_run` 落库即为 `pending`——已在活跃集合里，
        // 不必再改状态（不要为了一条断言去造一个生产用不上的测试钩子）。
        let _r1 = db.create_run(&t1.id, "x", None).unwrap();
        let t2 = db.create_session("D:/ws/done").unwrap();
        let r2 = db.create_run(&t2.id, "x", None).unwrap();
        db.finish_run(&r2.id, "done", None).unwrap();
        crate::workspace::pins::toggle(db, "D:/ws/pinned").unwrap();

        let got: Vec<String> = active_roots(db)
            .into_iter()
            .map(|p| crate::platform::paths::normalize_workspace_path(&p))
            .collect();
        assert!(
            got.contains(&crate::platform::paths::normalize_workspace_path(
                "D:/ws/active"
            )),
            "有活跃任务的会话必须在活跃集合里: {got:?}"
        );
        assert!(
            got.contains(&crate::platform::paths::normalize_workspace_path(
                "D:/ws/pinned"
            )),
            "置顶工作区必须在活跃集合里: {got:?}"
        );
        assert!(
            !got.contains(&crate::platform::paths::normalize_workspace_path(
                "D:/ws/done"
            )),
            "任务已结束的历史会话不得进活跃集合（否则集合随会话数无界增长）: {got:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
