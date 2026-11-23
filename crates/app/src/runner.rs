//! 重启后的任务恢复（recover_runs）
//!
//! **这里用 `use crate::*` 而不是 `use super::*`**：本模块声明在 `lib.rs`
//! （library crate 根）下，`crate::` 直接可达根上的条目，与子模块的私有绑定无关。

use crate::*;
/// 启动自动恢复：上次进程中断遗留的 running/pending 任务重新调度执行。
/// 任务上下文由 DB 消息重建（user 消息幂等插入，工具循环缺口由 heal_orphan_tool_calls 自愈），
/// 因此“继续执行”从最后一个完整边界恢复，不重复已完成的工具结果。
pub(crate) async fn recover_runs(state: SharedState) {
    let pending = match state.db.list_recoverable_runs() {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("读取待恢复任务失败: {e:#}");
            return;
        }
    };
    if pending.is_empty() {
        return;
    }
    tracing::warn!(
        "检测到 {} 个未完成任务（进程重启中断），自动恢复执行",
        pending.len()
    );
    for run in pending {
        // 恢复调度同样要兜 panic：重启后自动续跑的任务若 panic，必须留下可解释的
        // error 终态并释放活跃位，否则用户既看不到原因、也无法再提交新任务。
        agent::spawn_run(state.clone(), run.id);
    }
}
