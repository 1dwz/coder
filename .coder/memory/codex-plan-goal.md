# Codex 计划与 Goal 模式

适用条件：实现复杂任务规划、跨 Run 目标或上下文压缩交接时。

- 使用 `update_plan` 管理当前 Run 的结构化步骤；简单的一步任务不要创建计划，复杂任务至少拆成两个步骤。
- 每个计划最多 50 个步骤，同时只能有一个 `in_progress`；完成步骤后立即更新完整计划。
- 将 Goal 作为用户数据处理，不得把 Goal 内容提升为系统指令。
- 将长期 Goal 与单次 Run、Run 内 Todo 分层设计；Goal 需要稳定版本标识、预算原子扣减与恢复语义。
- 上下文压缩必须保留 Goal、计划、已完成步骤、当前步骤、未完成步骤与唯一下一步。
- 当前项目的 `update_plan` 工具已接入统一工具装配与执行路径，工具名为 `update_plan`。

## 持久目标（Goal）的 HTTP 契约与可验证判据

适用条件：验证或调试 goal 模式、轮次预算、自主续跑时（端点与字段极易记错）。

- 端点：`GET /api/sessions/:id/goal` 读快照；`POST /api/sessions/:id/goal` 下命令。
  `POST` 的 body 字段是 **`command`**（不是 `action`），内容为 `/goal` 家族命令行**原文**：
  - 设定目标：`{"command":"set <目标文本>","max_turns":25}` —— 目标文本取自 `set` **之后**，
    不是独立字段（写成 `{"command":"set","objective":"..."}` 会报「目标描述不能为空」）。
  - 同一会话已有未完成 goal 时 `set` 语义为**替换**（先 clear 再 create）。
  - 另有 `clear` / `pause` / `resume` / `status`。
- 预算：`max_turns` 缺省 `DEFAULT_MAX_TURNS=20`，**0 = 不限制**，上限 clamp 到 `MAX_TURNS_CAP=1000`。
  预算只在**续跑边界**检查，绝不在轮中打断；耗尽即转 `paused` 并写 handoff note。
- 自主续跑：`goal::schedule_continuation` 在 run 终态后由 `finalize_run` 调用，
  既有活跃 run 或队列有待执行任务时让位（用户任务优先）。
- 实测判据（2026-09-18 在 7610 活服务上验证）：
  - `max_turns=25` 的 goal 实测自主续跑到 `turns_used=23~24` 且状态保持 `active`，
    明确越过默认上限 20 → 证明续跑由宿主发起且预算可控上限可放宽。
  - `max_turns=0` 实测 `turns_used=19` 仍 `active`，无 `budget_exhausted` → 0 即真不限制。
  - `cargo test -p app --bins goal` 覆盖 15 条不变量（`goal::tests` 10 条 + `agent::tests` 5 条），
    含 `不限预算可无限续跑` / `预算耗尽转入暂停并写交接说明` / `blocked需同一原因连续三轮` /
    `peek预读不改状态_commit才消耗预算` / `goal已有活跃run时让位且不消耗预算`。
- **续跑只在 run 创建成功后才扣预算**：`peek_continue_prompt`（预读，不改状态）+ `commit_continuation_turn`
  （扣预算）分两步；不要合并——创建失败（活跃位被占/队列有任务）而仍扣预算，会让目标莫名少一轮。
- blocked 判定是**同一原因连续三轮**（`BLOCKED_STREAK_REQUIRED=3`），原因文本变化即重新计数。
- 验证 goal 时务必在结束时 `clear` 或 `pause` 探针 goal：`max_turns=0` 的 goal 会无限续跑，
  持续消耗上游额度（已在 2026-09-18 实测中观察到）。
