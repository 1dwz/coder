//! 多角色团队：一个队长 + 若干专家成员协同完成一整套工作流。
//!
//! # 模型（复刻 open-vetta agent-teams，落地到本仓的 `Models/` 与 `sessions`）
//!
//! ```text
//! 用户 ──→ 队长会话（team_id = 团队；role = 队长角色的 system.md + 团队任务书）
//!            │ team_delegate_task(member, task)   ← 异步，立即返回 task id
//!            ├──→ 成员 A 子会话（parent = 队长会话；role = A 的 system.md + A 的任务书）
//!            ├──→ 成员 B 子会话
//!            └──→ …
//!            ←── team_report(result)  结论回到 team_tasks + 作为公开消息回注队长 inbox
//! ```
//!
//! # 五条口径
//!
//! 1. **团队是会话级的，一旦开始就锁**（与角色预设同一判据：库里有 user 消息即锁）。
//!    system 是请求的第一个 token，历史里那些轮次是在**另一个编排**下产生的。
//! 2. **队长 = 用户唯一入口**。成员只对队长回报，不互相调度（一项任务的责任人始终明确）。
//! 3. **成员各有一条子会话、一条车道**：不同成员真并行；同一成员的任务按顺序来。
//!    子会话有自己的历史（`parent_session_id` 回指队长），不进侧栏。
//! 4. **共享结果，不共享过程**：成员之间只看得到彼此**发布的结论**（经队长时间线），
//!    读不到彼此的思考与工具调用。文件系统才是它们真正的共享工作台。
//! 5. **完成必须带结论**：只有拿到一条 `team_report` 的结果，任务才能进 `completed`。
//!    成员 run 结束却没回报 → `failed` 并如实回注队长（队长决定重派还是放弃）。
//!
//! # 模块分工
//!
//! - [`def`]：`team.json` 的读写与校验（纯数据，`identity` 可以依赖它来装配 system）。
//! - [`runtime`]：会话绑定、成员子会话、委派、成员 run 的启动与收尾、结论回注。
//!   需要 `AppState`，由 `agent` / `routes` 调用；它**不**反向依赖 `agent`
//!   （启动成员 run 经 `RunManager::spawn_run` 回调，与 `goal` 同一倒置）。

pub mod def;
pub mod runtime;
pub mod seed;
pub mod tool;
