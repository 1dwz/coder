//! 任务执行引擎：run 生命周期、agent 轮次循环、上下文压缩与运行期子系统。
//!
//! 取消 / 事件 / 终态 / 恢复的判据都住在这里；HTTP 与持久化细节不进本层。

pub(crate) mod agent;
pub(crate) mod ask;
pub(crate) mod background_inject;
pub(crate) mod context;
pub(crate) mod file_edits;
pub(crate) mod finish;
pub(crate) mod goal;
pub(crate) mod runs;
pub(crate) mod schedule;
pub(crate) mod subagent;
pub(crate) mod todo;
pub(crate) mod verification;
