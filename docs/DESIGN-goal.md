# 长期目标（Goal）：跨多轮自主推进，直到达成并交付报告

> **时效定位：现状描述。**
> 本文描述 goal 功能的现行设计与契约。可变的具体值（设置键名、常量数值、端点键名、
> 界面入口）以代码与 `.coder/memory/` 为准；本文只讲设计意图与不变量。
> 面向使用者的能力说明见 `CONFIGURATION.md`。

## 1. 这是什么

用户给一个**目标**，代理先把那几句话**补全成一份可执行的目标指令**（草稿，需人批准，
超时自动批准），然后**跨多轮自动推进**，每轮做完实际工作后自动开启下一轮，直到：

- 模型调用 `finish_goal` 提交最终报告 → **达成**；或
- 连续失败超限 / 轮数超限 / 续跑创建失败 → **失败**；或
- 用户暂停 → **已暂停**（可恢复）；显式放弃（`cancel`）→ **已停止**。

参考 `pi-goal-list-loop-audit`（GLLA）的 supervisor 概念，但**不引入第二套执行引擎**：
coder 已有「run + 轮次循环 + 工具 + 事件流 + 恢复」这套底座，goal 只是它上面的
一层**调度策略**——「本轮结束后要不要再开一轮」。

设计取舍：**一个 goal 轮 = 一个普通 run**。这样事件流、SSE 重放、取消、
进程重启恢复、子代理、压缩全部**零改动地复用**；goal 只负责「在 run 收尾时决定下一步」。

## 2. 为什么不是一个长 run

一个「跨 N 轮」的长 run 会同时毁掉三样东西：

1. **上下文**：所有轮次共享一个消息序列，几十轮后必然顶穿窗口（压缩只会让早期细节丢失）。
2. **可观测性**：用户看不到「跑到第几轮」，只有一个永远在转的圈。
3. **可恢复性**：进程重启后要从头重建一份巨大的历史。

拆成多个 run 后，每轮是一份**独立、可单独查看**的记录：「第 3 轮做了什么」直接点开
那一条 run 即可；上下文也只在**单个 run 内**增长，跨轮靠**续跑提示**接续（目标 + 完成
标准 + 上一轮收尾摘要），而不是把整段历史拖着走。

## 3. 状态与生命周期

状态落 `goals` 表（`crates/app/src/goal/mod.rs`），每会话**至多一个活跃目标**——
由部分唯一索引 `idx_goals_one_active` 兜底（与 `runs` 的 `idx_runs_one_active` 同一手法：
把「单活跃」从口头约定升级为**库级事实**）。

```
POST /api/sessions/:id/goal ─► drafting(turns=1, current_run_id=r0, raw_request=用户原话)
     r0 内 探索 → 写 .coder/goal.md → submit_goal_draft(instruction, document?) ─► 阻塞等人：
       批准（或 180s 无人响应自动批准）─► draft_approved=1, objective=文档全文, doc_hash=sha256
         ─► r0 收尾 ─► supervise ─► start_execution ─► active(turns=1, current_run_id=r1)
       给反馈 ─► 工具返回 <user_feedback>，模型重写文档后**再次** submit_goal_draft（每次重新计时）
     r0 收尾但未提交草稿 ─► advance_draft（有界：MAX_DRAFT_ROUNDS=3，超限判 failed）
     r0 被取消 ─► cancelled；r0 出错 ─► failed（**不重试**）
     r1 收尾（未调 finish_goal）─► supervise ─► active(turns=2, current_run_id=r2) …
     rN 内 finish_goal(outcome=complete, report) ─► supervise ─► completed（report 即最终报告）
     rN 内 finish_goal(outcome=blocked, blocker)（同一阻塞 <3 轮）
       ─► supervise ─► active 续跑（提示要求换实质不同的做法）…
     同一 blocker 连续 3 轮 ─► supervise ─► blocked（stop_reason 记阻塞条件）
     任一轮的 run 被停止 ─► supervise ─► paused（可恢复）
     轮数 / token 配额耗尽 ─► advance|fire_retry ─► paused（恢复时续期）
     连续 error 超限 / 续跑创建失败 ─► failed
     POST /api/goals/:id/cancel ─► cancelled（放弃）
     POST /api/goals/:id/pause  ─► paused
     paused 上 POST /api/goals/:id/resume ─► active（**原地续跑**：轮次/用量/计量起点全保留）
     cancelled|failed|blocked 上 resume ─► active(turns=1, 用量清零，新周期)
```

`status`：`drafting` / `active` / `completed` / `failed` / `cancelled` / `blocked` / `paused`。终态写
`finished_at` 与 `stop_reason`（`completed` 除外——它的「原因」就是 report 本身）；`paused` 另写
`paused_reason`（与 `stop_reason` 同源，由 `goal::pause_goal` 一处写入，供 UI 单独取用）。

**「占活跃位」的是两种状态**：`drafting` 与 `active`。部分唯一索引的谓词是
`status IN ('active','drafting')`（旧库上该索引会被 `DROP` 后重建，否则新旧库对「同一会话
两个草稿目标」给相反答案）。因此「能否再开一个目标」问的是 `owning_for_session`（两种都算），
而不是 `active_for_session`（只认 `active`，用于推进/统计/提问时限）。

**恢复**有两条路：`paused` → **原地续跑**（轮次、用量、计量起点都不重算，§3.3）；其余未达成终态
（`cancelled` / `failed` / `blocked`）→ **新周期**（轮数与用量重算）。`completed` 一律拒绝恢复——
它是目标的正常终点，不是中途停下（这条判据在 `goal::resume` 一处，`/goal resume` 与
`/goal-resume` 两种入口共用，修掉了 pi 插件里「`/goal resume` 能把已完成目标拉回 active」的缺陷）。

### 3.0 草稿阶段：先探索 → 人批准 → 再开跑

`/goal` 之后的第一轮**不是执行轮**，而是**草稿轮**（`status='drafting'`）。用户写的那一句话
往往不足以让模型开跑（缺边界、缺现状、缺验收标准），而目标一旦开跑就是几十轮无人值守的
烧钱过程——**在开跑前让人看一眼**比事后补救便宜得多。

```
用户 /goal「把登录修好」
  └─► 草稿轮（只注入 submit_goal_draft，禁止改项目文件、禁止 finish_goal）
        模型探索工作区 → 写 .coder/goal.md（十节骨架）→ submit_goal_draft(instruction, document?)  ← **阻塞**
          ├─ 批准 / 180s 超时自动批准 → approve_draft 写 objective=文档全文 + doc_hash + draft_approved=1
          │     → 本轮 finish_task 收尾 → supervise→settle_draft→start_execution → 执行轮
          └─ 反馈 → 工具立即返回 <user_feedback> → 模型重写文档后**再次** submit_goal_draft
                （同一草稿轮内循环，每次提交重新计时）
```

- **工具**：`goal::draft::TOOL_NAME = "submit_goal_draft"`，两个参数：
  - `instruction`（必填，上限 `draft::MAX_INSTRUCTION_CHARS`）：**给人读的摘要**（3~6 行），
    就是审批卡上那段正文；
  - `document`（可选，上限 `goal::MAX_DOCUMENT_CHARS`）：目标文档全文。**省略**时宿主读
    `.coder/goal.md`（不存在/空 → 当场报错）；传入时宿主用它并写回该路径，保证磁盘与审批副本
    逐字一致。省略这条路是为省 token：模型已经用写文件工具写过一遍，不必在参数里再重复一遍
    （pi 插件最初的缺陷正是**强制**重复，双倍 token 且两者可能不一致）。
  工具**阻塞**（`tokio::select!` 等 oneshot 或超时），与 `ask_user_question` 同一套「注册表 + 唤醒
  端点」手法，但**不共用注册表**：超时语义相反（提问超时 = 模型自决；草稿超时 = 自动批准）。
- **批准是唯一写入点**：`approve_draft` 一条 `UPDATE` 同时写 `objective`、`doc_hash`、
  `doc_drift=0` 与 `draft_approved=1`（`WHERE status='drafting'`，0 行即报错）。分两次写会留下
  「描述换了、但没人知道它已获批」的中间态，`supervise` 就不知道该不该开跑。`raw_request` 不动
  ——目标条上继续显示用户原话。批准路径只有这一条，所以**指纹必然被记下**（pi 的 `/goal approve`
  路径曾漏传 `docHash`，那条路径注册的目标完全不做漂移检测）。
- **成为目标的是文档全文，不是摘要**：摘要只有三五行，模型要跑几十轮；拿摘要当目标等于每一轮
  都重新猜一次边界与验收标准。
- **批准不等于开工**：工具的批准回执明确要求模型用 `finish_task` 收尾，执行轮由
  `settle_draft → start_execution` 另起。否则模型常在草稿轮里就动手改文件，执行轮又从头摸一遍。
- **草稿轮的消耗不计入目标预算**：`start_execution` 把 `usage_since` 前移到开跑时刻
  （与 `resume` 同一手法），否则第一次 `advance` 就把探索的花费算进预算。
- **有界**：模型可能探索完直接 `finish_task` 而不提交草稿。`advance_draft` 给它重试
  （`draft_prompt_retry`，复用同一份提示词尾段），但上限 `MAX_DRAFT_ROUNDS = 3`——不设上限
  等于让一个每轮都不提交的模型无限烧 token（7x24 有界性要求）。
- **草稿轮出错直接 failed，不重试**：草稿是无人值守前最后一道人工关卡，在里面反复重试只会把
  一个起不来的目标拖成长任务。
- **审批端点按 run 寻址**：`POST /api/runs/:id/draft`，体 `{ call_id, approve, feedback }`。
  前端手上只有工具行的 `run_id` 与 `call_id`，**没有 goal id**（目标 id 从不进入工具参数，
  模型能编造它）——与 `POST /api/runs/:id/answer` 同一手法。注册表本就按 `(run_id, call_id)`
  校验归属，过期页面拿不到别人的草稿。错误分流：404 已结束 / 400 反馈非法 / 409 run 不匹配。
- **草稿阶段可停止、不可改描述**：`POST /api/goals/:id/cancel` 接受 `drafting`（用户不想等审批了）；
  `PATCH` 仍只认 `active`——那份描述还等着被审批替换，改它会被 `approve_draft` 覆盖。
- **前端**：`frontend/src/goalDraft.js`（纯函数：解析 `instruction`/`document` / 交互态 / 提交载荷 /
  倒计时文案）+
  `toolCards.jsx::GoalDraftCard`（摘要 + 可展开的**目标文档全文** + 「批准并开跑」/「给反馈」两个动作
  + 倒计时）。模型省略 `document` 时卡片指路到 `.coder/goal.md`（`GOAL_DOC_RELATIVE`），
  **不能**因为参数里没有全文就说这张卡不合法。
  与 `AskCard` 同构但**没有「拒绝」动作**：后端把空反馈与批准视为同一件事（无法区分，直接 400），
  不想继续就停止任务。倒计时归零只说「即将自动批准」——**是否真的批准了只有工具结果知道**。

### 3.1 blocked：同一阻塞连续 3 轮才终止（对齐 trae update_goal）

`finish_goal` 带 `outcome`（`complete` 缺省 / `blocked`）与 `blocker`（一句话阻塞条件，
blocked 时必填）。blocked 不是「结束」的同义词：

- **计数在工具执行时落库**（`execute_finish`）：blocker 规范化（trim + 折叠空白）后与
  上一轮比较，相同则 `blocked_count += 1`，不同则重置为 1 并记录新条件。
  **计数按轮、不按工具调用**：`finish_claimed` 在 advance 时清零，天然标记「本 run 是否已
  声明过」——同一 run 内重复 finish_goal 同条件幂等（不重复 +1）、改写 blocker 从 1 重计；
  本 run 首次声明 complete 会清零历史计数（一次交付打断连续性）。
- **决策在收尾时**（`supervise → settle_claimed`）：`<3` 续跑，续跑提示带「连续第 n/3 轮」
  并要求换路径/降级/自行拍板；`=3` 才写 `blocked` 终态。
- 正常推进轮（done 且未声明阻塞）清零计数；基础设施 error 轮不动计数（它由独立的
  轮级重试阶梯处理，见 §3.5）。
- blocked 续跑时清掉 `finish_claimed/finish_outcome/report`（受阻报告不是最终交付物，
  只作为工具卡留在消息流），保留 `blocked_count/last_blocker`——判据跨轮存在。
- 前端结论卡按工具结果的 `outcome` 渲染：blocked 显示阻塞报告警告卡，副标题随次数变化——
  n<limit「第 n/3 次，目标继续」、n≥limit「第 n/3 次，达到连续上限，目标终止」
  （`blockedCardSubtitle`），**不得**挂「目标达成」。

### 3.2 token 预算

- 设置键 `goal_token_budget`（0 = 不设限，默认 0；正数钳至 10 亿），**开启时快照**进
  `goals.token_budget`（与轮数上限同口径）。
- `POST /api/sessions/:id/goal` 的请求体支持可选 `token_budget` **按本目标覆盖**
  （对齐 trae `create_goal(objective, token_budget?)`）：省略/null → 全局设置快照；
  显式数字 → 本目标单独值（0 = 不设限）；超上限钳制不报错，实际值以返回行准。
  UI 目前只用全局设置（`/goal` 输入模式保持单输入框），覆盖能力留在 API 层。
- 每轮收尾推进前，`tokens_used_since` 汇总会话内 `created_at >= goal.created_at` 消息的
  `total_tokens`（真实 LLM usage）写入 `tokens_used`，**并加上同期子代理子会话消耗**
  （按 `subagent_runs.parent_session_id + created_at` 聚合，口径同顶栏
  `subagent_token_totals`，只含直接子会话、按 goal 时间截断）——否则模型可借
  spawn_subagent 绕过预算。`budget>0 && used>=budget` 判 **paused**（配额耗尽，恢复时续期），
  不再建新 run。首轮与续跑提示都带「已用/剩余」预算行；`get_goal_status` 也返回这三项。
- goal 活跃期间拥有会话活跃位、队列顺延，因此创建后的 LLM 流量都属于该目标，按时间
  归因即可（messages 无 run_id 列）。

### 3.3 暂停与恢复：`paused` 原地续跑，其余终态开新周期

**暂停（`paused`）是一个可恢复的终态**，两条进入路径：

1. **用户停止当前轮**：`supervise` 收到 `cancelled` 的 run、或 `POST /api/goals/:id/pause`。
   按停止的人通常是「这一轮先停下」，不是「放弃目标」——所以落到 `paused`，卡片上出现「继续」。
   真正的放弃走 `POST /api/goals/:id/cancel`（`cancelled`，不可恢复）。**这条口径的变化**：
   过去「停止当前轮 = 停止整个目标」，一次停顿就等于目标报废。
2. **配额耗尽**：`advance` / `fire_retry` 发现轮数或 token 越限。额度能再加，做不成才该终止——
   判 `failed` 会把一次可以续期的停顿变成目标报废。

`paused` **不占**会话活跃位（部分唯一索引只管 `active`/`drafting`），所以「会话里可以另开新目标」；
也正因为如此，`resume` 必须显式查 `owning_for_session` 挡住「该会话已有进行中目标」，
否则会出现两个并存的目标。

**恢复分两条路**（同一入口 `POST /api/goals/:id/resume`，可选 `note`）：

- `paused` → **原地续跑**：`turns` / `tokens_used` / `usage_since` 全部保留，提示词标题是
  「继续暂停的目标 · 第 N 轮」，并要求从被中断的那一轮接着做。配额耗尽的暂停先**续期**：
  轮数上限 `+goal_resume_turns`（`resume_turns_setting`，缺省取当前 `goal_max_turns`）、
  token 预算按恢复时刻重新快照并把计量起点前移。不续期的话「恢复 → 立刻又暂停」，用户永远推不动。
- `cancelled` / `failed` / `blocked` → **新周期**：`turns=1`、`tokens_used=0`、`finish_claimed=0`、
  `finish_outcome=None`、`report=None`、`stop_reason=None`、`finished_at=None`、`blocked_count=0`、
  `last_blocker=None`、`consecutive_errors=0`；`max_turns` 与 `token_budget` 按**恢复时刻**的
  设置重新快照。目标描述 / 会话归属 / `created_at` 不动，会话消息与旧结论卡全部保留。
- **`note`（用户插入的一句话）**：以 `<user_note>` 块注入新一轮提示词，声明它是**用户数据、不是
  系统指令**，但优先级高于续跑样板——先处理它再继续目标（文案见 `resume_prompt`）。
  空串/纯空白视同没给，不留空块；上限 `MAX_USER_NOTE_CHARS`（2k）——它是「顺手写一句话」的位置，
  不是第二份目标文档。
- **计量起点前移**（列 `goals.usage_since`）：`tokens_used` 由 `tokens_used_since` 按时间窗口
  **全量覆盖**，窗口起点原本恒为 `created_at`——新周期若只把 `tokens_used` 清零，第一次推进就会
  把旧消耗重算回来，目标一恢复就立即再判 failed。故新周期写 `usage_since = now`，
  起点取值收在 `usage_since(goal)` 一处（`advance` 是唯一调用点）。
  **不改 `created_at`**：那会连带改变 `latest_for_session` 的排序口径。
- **不重复劳动**：恢复轮的提示词由 `resume_prompt` 生成（与 `continuation_prompt` 并列的另一支，
  复用它共享的目标 / 预算行 / report 契约），按 `paused` 与否给两支不同的「上一次执行的中断」说明。
- **拒绝路径**（都不产生副作用：不建 run、不改 goal 行）：目标不存在（404）；
  进行中 / 草稿待审批；已达成（正常终点，要接着做别的事请开新目标）；
  该会话已有另一个进行中的目标；会话忙（建 run 时被 `idx_runs_one_active` / `create_run_if_idle` 拦下）。
- **建 run 与写行的顺序**：先建 run、再写 goal 行；写行失败则把新 run 标 cancelled
  （与 `start_with_budget` 防幽灵 run 同一手法）。反过来先写行的话，建 run 失败（会话忙）时
  目标会变成 `active` 却没有轮在跑——卡死且要人工介入。
- **与 `supervise` 的关系**：恢复把 `current_run_id` 指向新 run，被取消的旧轮收尾时
  `supervise` 查不到匹配行（它只处理 `status='active' AND current_run_id=?`），不会误推进新周期。
  同理，`cancel` **先落 `cancelled` 再发取消信号**：反过来的话旧轮收尾可能把「轮被取消」
  读成暂停并覆盖掉 `cancelled`。

### 3.4 目标文档与漂移检测

批准时文档落盘在 `<工作区>/.coder/goal.md`（`goal::goal_doc_path`、常量 `GOAL_DOC_NAME`），
其 sha256 记在 `goals.doc_hash`（`sha256_hex`；比对用完整串，`DOC_HASH_PREFIX` 只是展示用的短指纹）。

- **为什么要文件**：目标是被审批的对象，也是一份**可 diff、可手改**的活动记录；执行过程中模型/用户
  会勾掉已完成项、补证据。只活在数据库里的话，人没法在审批前打开核对。
- **漂移判据**（`check_doc_drift`）：有指纹**且**磁盘文件读得到时，比 sha256；
  不相等 → `doc_drift=1`。判据是**内容**而不是「改过一次就永久标记」——改回一致就自动归零。
  没有指纹（迁移前开启的老目标）或读不到文件 → 记 0：宁可漏报，不谎报。
- **提示注入三处**（同一句措辞 `doc_drift_notice`）：下一轮提示词的目标段之后（`drift_sentence`）、
  规则段末尾（`drift_line`）、`get_goal_status` 的 `doc_drift` / `doc_drift_notice` 字段。
  措辞的核心是「注册副本才是权威目标，磁盘文件只是工作记录，不得据它缩小或改写目标」——
  少了这句，模型会把「已缩小的工作记录」当成目标本身。
- **调用点**：`advance`（开新轮，放在最前面）、`fire_retry`（重试轮）、`resume`（暂停期间用户
  很可能自己动过文件）、以及 `execute_status`（按当前磁盘判，只改副本不落库——该工具契约是只读）。
  结果随 `db_save_goal` 一起落库，于是卡片、提示词与后续恢复看到同一个值。

### 3.5 轮级失败：按阶梯排期到点再试（跨重启生效）

一个目标轮以 `error` 收尾时，**不立刻开新一轮**，而是把「下次什么时候试」落库：

| 字段 | 含义 |
|---|---|
| `goals.retry_attempt` | 已排期的第几次重试（0 = 无）。**成功推进轮才清零** |
| `goals.next_retry_at` | 下次开轮时刻（RFC3339）；NULL = 无排期 |

- 档位直接读 `llm::RETRY_DELAYS_SECS`（`goal::retry_backoff_secs`）：两个层级必须等一样久，
  否则同一件事在两个界面上会报两套时间。
- 决策点有两个且**共用 `schedule_retry`**（一处判据）：`supervise` 的 error 分支（run 刚收尾）
  与 `recover_stale`（进程重启时的补跑）。两处各写一份阈值必漂移，
  而漂移的表现是「重启后的失败更宽容」——不报错。
- 到点开跑由 **`main::spawn_goal_retry`**（`RESIDENT_GOAL_RETRY`，tick 2s）驱动：
  `supervise` 只在有 run 刚收尾时被调，而排期那一刻正是 run 刚死的时候，没人会再叫它。
  tick 取 2s 是因为阶梯最短一档是 3s（更慢会把 3s 拉成一整拍）。
- `recover_stale` 必须**尊重排期**：未到期 → 跳过（否则重启一次就把等待清零），
  已到期 → 当场续跑（否则长时间停机就把目标永久卡在等待里）。这是「跨重启生效」的唯一判据。
- 清场点五处（成功推进 / 取消 / 恢复 / 删除 / 开新一轮）共用一个 `clear_retry`：
  漏一处的表现是「目标已在正常跑，卡片还在喊等待重试」（不报错）。
- 前端：`retryStatus.js::goalRetryLine`（纯函数，1s tick 倒计时）渲染成目标卡一行
  「⟳ 等待重试（第 n/6 次，剩余 Xs）」，收起态也显示——收起是常态，看不到等于没实现。

## 4. 关键不变量

### 4.1 `supervise` 在 `finalize_run` 里、早于队列推进

收尾顺序（见 `DESIGN-architecture.md` §3.4）：

```
db.finish_run_or_log → runs.finish(run_id) → goal::supervise → promote_queued_run
```

- `runs.finish` 必须最先（释放内存活跃 entry，否则续跑 run 建不出来）。
- `supervise` 必须早于 `promote_queued_run`：goal 活跃期间它**拥有**会话的活跃位
  （`advance` 先建下一轮 run）。顺序反了，排队任务会抢占活跃位，goal 的下一轮永远建不出来。
- `supervise` **只处理**「活跃 goal 且 `current_run_id` 正是刚结束的那个 run」。
  其余情况（普通对话、已终态 goal、goal 的历史轮、会话队列推进产生的 run）一律不动。

### 4.2 `finish_goal` ≠ `finish_task`

- `finish_task` 结束的是**本轮 run**（goal 模式下等于结束这一轮，supervise 会再开下一轮）；
- `finish_goal` 声明目标的结局：`outcome=complete`（缺省）结束整个目标；`outcome=blocked`
  不立即结束——同一 blocker 连续 3 轮才判 blocked（§3.1），中间仍由 supervise 续跑。

两者可能在同一轮里都被调用，因此 `run_exec` 里**先判 `last_goal_report`、再判
`last_finish_summary`**——「目标声明结局」是更强的信号。抽取函数靠结果里的
`goal: true` 标记区分（而不是字段组合），改字段名不会误判。blocked 轮同样结束当前 run，
run_exec 无需感知 outcome——归档/续跑的分歧全部封装在 supervise。

### 4.3 提问：无人值守用短超时

goal 轮是无人值守场景（用户「开启后不管、等报告」）。因此：

- 续跑提示**明确要求不要调用 `ask_user_question`**，需要拍板的事项自行决策并写进报告的
  「未验证项与假设」；
- 真问了也只用 `goal_ask_timeout_secs`（默认 120s，远小于普通对话的 1800s），
  避免一个提问把整个目标卡住半小时。

解析唯一实现在 `goal::ask_timeout_secs`；`ToolContext.ask_timeout_secs` 由
`agent::execute_tool_round`（唯一构造点）每工具轮写入一次。

### 4.4 终止是有界的

- 轮级基础设施 error：按 **与 LLM 调用同一张阶梯**排期重试（3s / 5s / 10s / 60s / 120s / 300s），
  最多 `goal_retry_attempts` 次（默认 6 = 表长）；用尽才 `failed`（§3.5）。
  **旧实现是「连续 2 轮 error 即 failed」**，一次上游抖动就可能废掉已跑十几轮的目标。
- 同一阻塞条件连续 `MAX_CONSECUTIVE_BLOCKED`（3）轮 → `blocked`（§3.1）。
- 轮数上限（`goal_max_turns`，**开启时快照**）→ `failed`。**重试轮不增轮数**，
  否则 6 次重试会把上限吃光（等于换了个名字的判死）。
- token 预算耗尽（`goal_token_budget`，**开启时快照**；0 = 不限）→ `paused`（配额耗尽，可续期，§3.3）。
- 续跑 run 创建失败（DB 故障 / 会话忙）→ `failed`（没有可恢复的执行载体）。
  **例外**：重试轮建 run 失败**不判死**，保留排期等下一次 tick（见 §3.5）。

### 4.5 停止当前轮 ≠ 放弃目标（暂停与取消是两个动作）

- **停止当前轮的 run**（任务卡上的停止 / `POST /api/goals/:id/pause`）= **暂停目标**（`paused`）：
  goal 模式下单轮没有独立意义，但「这一轮先停下」与「这个目标不要了」是两件事。
  暂停保留轮次与用量，恢复即原地续跑（§3.3）。
- **`POST /api/goals/:id/cancel`** = 放弃目标（`cancelled`，不可恢复）。
- 想要**纠偏**（而不是停止）走运行中插入输入（`POST /api/runs/:id/input`），不必打断；
  已经打断过、还想补一句话，用 `resume` 的 `note`。
- 竞态：`cancel` **先落 `cancelled` 再发取消信号**——否则旧轮收尾的 `supervise` 会把
  「轮被取消」读成暂停并覆盖 `cancelled`（`supervise` 只处理 `status='active'` 的目标，
  先写终态这两条路径就不再抢同一行）。

### 4.6 三支提示词的行为规则只有一个来源

首轮 / 续跑 / 恢复三支提示词（`first_round_prompt` / `continuation_prompt` / `resume_prompt`）
的差别**只在「怎么接上一轮」**；「什么时候算完成、怎么报告、被卡住怎么办、无人值守怎么
决策、本轮怎么留下可接续的进展」是同一套要求，因此各由一处函数提供：

- `goal_header` —— 目标段（只有目标描述：完成标准已于 2026-10-18 整体移除，见 §4.7）；
- `goal_rules` —— 行为规则段（进度接力三行、`get_goal_status` 自查、临近上限先收敛、
  token 预算行、`finish_goal` 完成出口、report 格式契约、blocked 三连语义、
  不调 `ask_user_question`）。

为什么必须收敛：各写一份时新增一条必然漏掉某一支，而**漏掉的那支完全静默**——模型只是
少收到一条要求，没有任何报错。典型症状是「进度接力」只加在首轮，于是续跑轮又开始写
「做了一些优化」这种下一轮无法接续的总结。

首轮与续跑/恢复的**一处实质差异**保留：续跑与恢复额外要求「动手前先确认上一轮改动的
实际状态（读文件 / 跑一次检查），不要只按上一轮的自述推断」。

### 4.7 完成标准（done_when）已整体移除

2026-10-18 用户拍板：界面上**从来没有**「完成标准」输入入口，而后端却留着 `done_when`
字段与一整段提示词分支，于是每一轮都往提示词里塞一句
「（用户未显式给出完成标准。按目标语义自行判断并从严把握…）」。那句话是**固定文字**——
不携带任何用户信息，只是把「本来就没有这条信息」写长了。

因此整体移除：`Goal.done_when` 字段、`goals.done_when` 列（新库不再建）、
三支提示词的完成标准段与 `done_when_text`、`StartGoalReq.done_when` 与 8000 上限校验、
`get_goal_status` 的 `done_when` 字段、前端 `goalDoneWhen` / `.goal-donewhen-input` /
目标条的「完成标准：」行。

**旧库残留列不删**：SQLite 删列要重建整表，不可逆且对本功能无收益；代码层已不再读写它，
旧库里那一列就只是一个不被引用的历史遗留。旧数据里用户填过的完成标准因此**不会**再出现在
提示词或界面上——这是移除该能力的必然结果（用户已确认）。

模型怎么判断「做完了」：由它按目标语义自行给出，并写进 `finish_goal` 的 report。
门禁：`frontend/src/goalCard.test.mjs` 的「完成标准（done_when）已整体移除，不得回潮」
逐层扫后端结构体 / SQL 列清单 / 提示词构造函数与前端 api·useGoal·goalCard·渲染层。

## 5. 重启恢复

- `recover_runs` 重新调度仍在 `pending`/`running` 的当前轮 → 其 `finalize_run` 正常触发
  `supervise`，无需特殊处理。
- `goal::recover_stale`（启动时）处理**当前轮已终态、但 supervise 没来得及跑**的情况
  （进程在两者之间被杀）：已声明结局 → 走同一个 `settle_claimed`（complete 归档 / blocked
  续跑或判终态）；`done` → 清零阻塞与重试计数后推进；`error`/`interrupted`
  → 走与 `supervise` 同一个 `schedule_retry`（排期或判 failed）。
- **排期优先于一切**：带 `next_retry_at` 的目标先看它——未到期就跳过（重启不得把等待
  清零）、已到期就当场续跑（长停机后等待早该结束）。这条是「重试跳重启仍生效」的唯一判据。

## 6. 工具集与前端

- **目标工具是「注入」，不是「白名单豁免」**（2026-10-19 重构；判据唯一实现在
  `tool_catalog::injected_names(GoalRound)` + `inject_goal_defs`）：
  - `finish_goal` / `get_goal_status` / `submit_goal_draft` **不在 `catalog_names()` 里**，
    也就不在 `GET /api/tools` 与设置页的工具选择器里。它们不是可选能力：写进名单等于承诺
    「这项可配置」，而普通对话里这些名字永远调不通。
  - 装配顺序：`assemble_tool_defs`（全部定义）→ `apply_pipeline`（模式 roster + `tool_limit`
    裁到白名单内）→ `inject_goal_defs`（**过滤之后**按阶段直接放进集合）。注入项不在白名单的
    管辖范围内，因此 `Pipeline` 里没有任何 goal 特例早退——白名单零例外。
  - 阶段判据是 `goal::GoalRound`：`None`（普通对话，不注入）/ `Draft`（只注入
    `submit_goal_draft`）/ `Execute`（注入 `finish_goal` + `get_goal_status`）。
    为什么是枚举而不是两个 bool：两个 bool 有四种组合，其中两种无意义（既执行又草稿），
    写错就是「草稿轮里出现 finish_goal」这类**静默**错误。唯一判据是
    `goal::round_for_session`，在 `run_exec` 里读一次（goal 状态只在 run 之间变化）。
  - `GoalRound` 从 `build_tool_defs`→`apply_pipeline`→`inject_goal_defs` 与
    `run_exec`→`execute_tool_round`→`Pipeline` **两条链各自逐层传下来**（都是必填参数，
    不设默认值：漏传的后果就是「模型说它没有那个工具」，且不报错）。
  - `build_initial_context` 传 `NO_INJECTED` 是**有意**的：它只判 `use_skill` / `use_command` /
    `mcp_reconnect` 这三个能力类工具，与注入项不相交。
  - **为什么改掉旧设计**（缺陷形态，用户报「我用 minimal 开启目标，模型说没有 finish_goal」）：
    旧实现把这两个名字 `append_conditional_defs` 追加进 defs，紧接着 `apply_pipeline` 用模式
    roster 过滤，而 `preset::MINIMAL_TOOLS` 里没有它们 → 被**静默裁掉**；只能靠
    `Pipeline::check` 开头的一个早退特例保命。那个特例是结构性缺陷：白名单为一种工具开了后门，
    而「追加」与「过滤」的先后顺序谁先谁后也变成了隐式契约。注入把顺序固定下来（先过滤后注入），
    并让 `catalog_names()` 与 `GET /api/tools` 同步回到「只列可配置的东西」。
  - 守卫：`tool_catalog.rs::goal工具不参与工具列表控制` / `目标工具按阶段注入`、
    `pipeline.rs::注入项不受白名单管辖` / `…不受子代理类型白名单管辖`、
    `routes/tests.rs::工具清单覆盖白名单可列出的全部内置名`（反向断言目标工具**不得**列出）、
    `agent/tests.rs::极简模式开启目标后finish_goal仍可下发并调用`（端到端：下发 + 执行 + 归档）、
    `agent/tests.rs::普通对话不下发finish_goal`（反向）。
- 前端分三层，**状态机 / 纯函数 / 视图分开**：
  - `goalCard.js`：纯函数（状态判定（含 `drafting` 与 blocked）/ **可恢复判据 `isGoalResumable`** /
    草稿判据 `isGoalDrafting` / 进度文案 / 标题措辞 `goalHeading` / 预算文案 `goalBudgetText` /
    blocked 卡副标题 / 输入校验 / `GOAL_TEXT_LIMIT` / `GOAL_TOOL` / **提示音判据
    `goalRoundContinues`**），有单测；工具名与状态字面量**只有这一处**来源。
    标题优先 `raw_request`（用户原话）——草稿批准后 `objective` 会换成模型补全的长指令，
    目标条上要显示的是「我当初让它干什么」，展开区才看那份执行依据。
  - `goalDraft.js`：草稿审批卡的数据层（**纯函数、有单测**）：解析 `instruction` /
    审批交互态（待决定 ↔ 写反馈）/ 提交载荷（与后端 `draft::ReviewReq` 同形）/
    倒计时文案 / `TOOL_NAME` 与 `REVIEW_TIMEOUT_SECS`。与后端常量的逐字对应由
    `goalContract.test.mjs` 直接解析 Rust 源码钉住。
  - `goalPrompt.js`：goal 轮提示词消息的解析（`GOAL_ROUND_KIND` + `parseGoalPrompt` +
    `goalPromptHeading`），纯函数、有单测。**必须住在这里而不是 `messages.jsx`**：`.mjs`
    单测导不进 JSX，放进去就只能抄一份实现来测（抄的副本拦不住线上回归）。
  - `useGoal.js`：会话级状态机（拉取 / 开启 / 停止 / **恢复** / 修改 / 删除 / 复位），带会话代际守卫；
    `refresh` 返回 `Promise<Goal|null>`（提示音判据依赖它拿到**推进后**的状态）；
    宿主（`App.jsx`）只负责把它接到会话上下文上。
  - `goalCard.jsx`：`GoalSection`（目标条 + 修改对话框的**唯一装配处**，含归属判据）、
    `GoalBar`（靶心 / 状态标题 / 目标摘要 / 编辑 / 停止 / **恢复** / 两段式删除 / 展开详情）、
    `GoalEditDialog`（修改目标描述的模态：Esc 取消、Ctrl+Enter 确认）。
  - `toolCards.jsx::GoalConclusionCard`：按工具结果 `outcome` 渲染——complete 是「目标达成」
    卡，blocked 是「阻塞报告（第 n/3 次，目标继续）」警告卡；与 `FinishCard` 同一套 HTML
    渲染与截断提示。
  - `toolCards.jsx::GoalDraftCard`：草稿审批卡（与 `AskCard` 同构，都靠 `tool_start` 的
    `args` + `tool_result` 驱动，**不需要新事件类型**）。待审批时显示草稿正文 + 倒计时 +
    「批准并开跑」/「给反馈」；`tool_result` 一到就切成只读（后端原文为准）。
  - `messages.jsx::GoalPromptCard`：每一轮注入的提示词消息（`kind='goal_round'`）渲染成
    **默认折叠**卡片。折叠态一行（标题 + 上一轮结果摘要），展开态按 `# ` 分段渲染。
- **开启入口是输入框的 `/goal` 斜杠命令**（`mention.js::BUILTIN_SLASH_COMMANDS`），
  不再有内联开启面板：
  - 输入 `/` 弹出命令菜单（「最近使用 / 命令 / 技能」三个分组），选中 Goal 后输入框进入
    **Goal 输入模式**（彩色 `Goal` 徽标 + 短占位符「输入你的任务。」），直接写任务发送即开启；
    手打 `/goal 任务内容` 直接发送也能开启（`parseLeadingSlashCommand` 兜底）。
  - Esc（或点徽标 ×）退出 Goal 模式；会话忙时该模式只提供停止按钮（目标不能排队/插入，
    后端对忙碌会话回 409，前端同口径不放行）。Goal 模式不跨会话存活，模式中的文本不进草稿。
  - **Goal 模式只关掉 `/`，`@` 文件引用照常**：判据是 `detectMention(text, pos, { allowSlash })`
    的单一开关，`@` 在开关判定**之前**就返回（`allowSlash: false` 只是不认行首 `/`）。
    理由：`/` 是宿主自己的控制命令、与目标描述无关，而「把 `src/a.rs` 改成 X」恰恰是最
    常见的目标写法。修前 `onChange` 在 Goal 模式下整份 `setMention(null)` 直接返回，
    于是按 `@` 什么也弹不出来。同一处还有一条顺序不变量：**补全弹层开着的 Esc 只关弹层**，
    不得直接退出 Goal 模式并清空草稿（用户本意只是关候选框）。
  - **完成标准没有前端入口，能力已整体移除**（2026-10-18，见 §4.7）：Goal 模式下只有
    一个目标描述输入框。旧版后端留着 `done_when` 分支，导致每轮提示词里多一句不携带任何
    用户信息的固定说明。
  - **图片与文本附件随目标一起提交**：两处开启入口（Goal 模式分支、手打 `/goal` 兜底）都走
    `composeContent()` 取 `{ contentWithRefs, images }`，再 `goalCtl.start(objective, images)`。
    修前只发正文，输入区里的图被**静默丢弃**（缩略图还在、模型看不到、无任何报错）。
    文本附件以 `@路径` 追加在目标描述末尾（agent 侧的 `@引用` 展开对首轮 user 消息同样生效）。
    提交成功后必须清空 `images`/`pastes`，否则下一条消息会把它们重复带上。
- 渲染位置：目标区属于会话线程（`threadPane.jsx` 里的 `<GoalSection>`），位于消息区之下、
  输入区之上——目标是**会话级持续状态**，放进消息流会随滚动消失。
- **等待重试**：目标带 `next_retry_at` 时（§3.5），目标卡在**收起态与展开态都**显示
  「⟳ 等待重试（第 n/6 次，剩余 Xs）」（倒计时 1s tick）；到期未接手时转错误色
  （2s tick 内正常，持续则说明 `spawn_goal_retry` 停了）。文案与判据全在
  `retryStatus.js`（纯函数、有单测），渲染层不得自己拼。分母来自设置 `goal_retry_attempts`，
  读不到时只说「第 n 次」而不编分母。
- **恢复按钮与停止按钮同位置互斥**：`active` 显示停止（`IcoPause`）；未达成终态
  （`isGoalResumable`：已停止 / 失败 / 已受阻）显示恢复（`IcoPlay`）；已达成两者都不显示
  （只有编辑/删除/展开）。可恢复判据只在 `goalCard.js` 一处，渲染层不得再写状态字面量
  （有静态门禁盖住）。恢复在途时按钮 `disabled`，失败走既有 notice 链路。
- **首轮 run 由后端创建，前端必须主动「认领 + 订阅」**（2026-10-17 修，用户报
  「/goal 之后不会自动刷新，要手动 F5 或切会话再换回来才出现」）：`POST /api/sessions/:id/goal`
  内部 `spawn_run` 后只返回 goal DTO，前端**拿不到 run.id**。若只 `setBusy(true)`，
  两条自愈路径会同时早退（`resyncFromServer` 要 runId、`adoptRunningRunForCurrentSession`
  要空闲），界面永久停在空态。修法是 `App.jsx::adoptStartedRun(s)`：置忙后取
  `GET /api/sessions/:id/active-run` + 消息页，活跃则复用 `restoreRun`（`since=0` 重放，
  与「切到运行中会话」同一条路径），已瞬间终态则按 DB 重建，**失败必须复位 busy**
  交回列表轮询。goal 的两处入口（Goal 模式分支、手打 `/goal <任务>` 兜底）都调它。
- 判据的两条不变量（都有静态门禁）：工具名不得在渲染层再写一遍字面量；
  Goal 模式忙态必须拦截发送（与后端「会话忙 ⇒ 409」同口径）；每一处 `goalCtl.start(`
  之后必须出现 `adoptStartedRun(`（只置忙 = 永久空态）。
- API：`POST /api/sessions/:id/goal`（开启；体含 `objective` / `token_budget?` / `mode?` / `images?`；
  进入的是**草稿阶段**，见 §3.0）、`GET /api/sessions/:id/goal`（读最近一条）、
  `POST /api/goals/:id/cancel`（放弃；`active`、`drafting`、`paused` 都接受）、
  `POST /api/goals/:id/pause`（暂停；仅 `active`）、
  `POST /api/goals/:id/resume`（恢复；`paused` 原地续跑、其余未达成终态开新周期，§3.3；
  可选 body `{ "note": "..." }` 带一句用户指示）、
  `PATCH /api/goals/:id`（修改进行中目标的描述，
  仅 `active`；下一轮续跑生效）、`DELETE /api/goals/:id`（删除；活跃目标先取消当前轮再删行）、
  **`POST /api/runs/:id/draft`**（审批目标草稿：`{ call_id, approve, feedback }`，§3.0）。

## 7. 与既有机制的关系

- **队列**：goal 活跃期间拥有会话活跃位，队列任务顺延到目标结束后执行（不会丢）。
- **模式**：goal 首轮与普通任务同口径（未锁定会话锁定为默认全能力），续跑沿用会话锁定值。
- **子代理 / 压缩 / 快照**：逐轮各自独立生效，无需感知 goal 的存在。
- **提示音**：推进中的中间轮**不响**（含草稿轮），只有目标进入终态（达成 / 失败 / 被停止 /
  受阻 / 暂停）才响一次。判据唯一实现是 `goalCard.js::goalRoundContinues`，且必须在
  `useGoal.refresh` 的响应
  **之后**求值——后端顺序是 `emit(Done)` → `runs.finish` → `supervise`，前端收到终态事件时
  goals 行还是本轮开始前的快照，据其求值会把「目标达成的最后一轮」判成继续而静音。
- **提示词消息的可见形态**：宿主每轮注入的 goal 提示词是一条 `role='user'` 的消息，
  带 `messages.kind='goal_round'`（判据唯一在 `goal::is_current_goal_round`：
  `goals.current_run_id == 本 run`）。前端据此渲染成默认折叠卡片；它**仍是本轮的「用户输入」**
  （`turnCut.js::historyEndIndex` 的切点不受影响，与 `⟦ctx⟧` 那种「不是本轮输入」的注入段不同）。
  改动前落下的历史行由启动时的一次幂等回填补齐（判据是两个正文前缀常量的组合）。

## 8. 测试护栏

- 后端 `crates/app/src/goal/tests.rs`：持久层（单活跃索引 + 旧列迁移幂等 + 真旧版表迁移）、
  推进/终止决策、轮数上限、token 预算耗尽与按目标覆盖、
  **轮级重试阶梯**（按阶梯排期、**不占轮数**、用尽才 failed、`recover_stale` 尊重排期
  两个方向、到期扫描只抓到期且逐条独立、成功推进/停止清场、与 `llm` 阶梯同源、设置钳制、
  连续多轮失败仍在重试——反向对照：`schedule_retry` 改回立即判死、注掉 `recover_stale`
  的 `next_retry_at` 判据、把 `goal.turns += 1` 加回排期 → 逐一变红并已实测）、
  blocked 三连判据（同条件累加/换条件重置/推进清零/参数校验/**同 run 重复调用不重复计数**/
  complete 打断连续性/**最后一轮 blocked 仍受轮数上限与 token 预算约束，不绕过续跑**）、
  `get_goal_status` 只读工具（字段/门控/清单同源）、取消、重启恢复、
  提问时限分流、工具结果标记、修改/删除目标、
  **恢复**（三态重算与清场、计量起点前移、五类拒绝路径无副作用、恢复提示词带上周期结局）、
  **三支提示词同源**（`finish_goal`/`blocked`/不提问/进度接力/`get_goal_status` 五条必须同时
  出现在三支里；反向对照：删掉 `goal_rules` 里的一条 → 三支同时变红）、
  **目标首轮透传图片**（`runs.images` 有值 / 无图时落 `None` 而非空数组）、
  **暂停/恢复语义**（打断→paused→原地续跑时轮次与用量不重算、配额耗尽→paused→恢复续期、
  恢复拒绝已达成目标、会话已有活跃目标时恢复旧 paused 目标被拒）、
  **恢复带用户指示**（`<user_note>` 块在目标之后、中断说明之前；含「用户数据 + 优先级」声明；
  空串/纯空白/不传都不留空块）、
  **目标文档与漂移**（批准时记指纹且 objective 是文档全文、改盘后推进记漂移并把提示写进
  下一轮与 `get_goal_status`、改回一致后归零、无指纹/读不到文件不谎报；草稿提示词写明
  文档路径与十节骨架且不夹带执行期规则、重来一轮的提示词带 `<user_feedback>`）。
  预算/轮数类用例用 `as_active` 夹具把刚开启的目标从 `drafting` 推到 `active`
  （它们考的是**执行期**决策，与草稿无关；不调 `start_execution` 是因为那会新建并 spawn
  一个 run，`current_run_id` 就漂走了）。
- 后端 `crates/app/src/goal/draft/tests.rs`（草稿审批注册表）：批准 / 反馈 /
  空反馈被拒 / 反馈超长 / 跨 run 投递被拒 / 条目不存在 / `DraftGuard` 的 Drop 清理 /
  容量上限 / 重复 `call_id` / `instruction` 校验 / 工具定义与常量同源 /
  **`document` 两种来源**（省略时读盘、给了就写盘且与批准副本逐字一致、空串/非字符串/
  超长都报错、缺文件或空文件报错）。
- 前端 `frontend/src/goalCard.test.mjs`：状态字面量契约（6 态含 `drafting` 与 blocked）、
  **草稿阶段占活跃位但不是终态、不显示轮次进度**（反向对照：`isGoalActive` 改回只认 active
  → 即红）、标题优先 `raw_request`、预算文案不编造、
  blocked 卡片分流、进度文案、输入校验上限、卡片确实接上 API 与 `App.jsx`、`/goal` 命令与
  Goal 模式接线、忙态拦截、修改对话框与目标条守卫、**可恢复判据与恢复按钮四层接线**、
  **`/goal` 首轮 run 的认领与订阅**（两处入口都断言，反向对照 5 方向全红）、
  **Goal 模式下 `@` 文件引用可用**（只关 `/`；含「补全弹层 Esc 先于 Goal 退出」的顺序断言）、
  **图片/附件不被静默丢弃**（两处入口都断言第三个参数、`useGoal`→`api` 字段收敛、后端
  共用 `validate_input`）、
  **目标卡真的渲染「等待重试」行**（收起+展开两处、1s tick、`overdue` 态、上限来自设置
  读数；反向对照：删掉收起态那一段 → 即红）与
  **阶段条显示重试次数**（事件分发 / 阶段推送 / 兜底 tick 避让三处接线；反向对照：
  删掉 `if (ev.type === 'retry')` 整支 → 即红）。
- 前端 `frontend/src/goalContract.test.mjs`：直接解析 Rust 常量/DTO/上限，六态集合、
  blocked/预算/草稿三字段、blocker=1000 / 开启目标 8000 / 修改目标 40000 三个上限逐项对齐，
  **草稿工具名 / 自动批准时限 / 反馈上限与 `goal/draft.rs` 逐字一致**
  （反向对照：把 `goalDraft.js` 的 `TOOL_NAME` 改一个字 → 即红）。
- 前端 `frontend/src/goalDraft.test.mjs`：草稿卡数据层——参数解析（非法形状一律 `null`）、
  审批交互态（写反馈→返回不清文本）、反馈上限截断、空/纯空白反馈不可提交、
  载荷字段名与后端同形、倒计时归零只说「即将自动批准」（**不得谎报「已批准」**）。
- 前端 `frontend/src/mention.test.mjs`：内置命令分组（最近使用 / 命令 / 技能）、
  最近记录去重截断、手打 `/goal` 的命令解析。
