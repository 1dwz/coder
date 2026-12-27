//! 任务执行引擎：run 生命周期、agent 轮次循环、上下文压缩与运行期子系统。
//!
//! 取消 / 事件 / 终态 / 恢复的判据都住在这里；HTTP 与持久化细节不进本层。

pub(crate) mod agent;
pub(crate) mod ask;
pub(crate) mod background_inject;
pub(crate) mod context;
/// 交付里「改动」块的唯一来源：写类工具执行前后的文件对比（见模块文档）。
pub(crate) mod file_edits;
pub(crate) mod finish;
/// `/goal` 持久目标：自动续跑、预算记账、三条入口共用同一份状态。
pub(crate) mod goal;
/// `locate_code`：主模型的一次调用式代码定位（提纯坐标包）。
pub(crate) mod locate;
pub(crate) mod runs;
/// 定时任务：一条「路径 + 指令 + 排期」，到点建一条普通会话 + 一轮普通任务。
/// 排期解析在 `schedule/cron`，到点触发在 `schedule::run_due`（常驻循环在 `boot`）。
pub(crate) mod schedule;
/// 子代理分发与执行（实验性）：独立会话里的普通 run，结论有两个出口且 exactly-once。
pub(crate) mod subagent;
pub(crate) mod todo;
/// 交付前的验证门禁：改了文件就必须真跑过命令（`run_execs` 是唯一判据来源）。
pub(crate) mod verification;
