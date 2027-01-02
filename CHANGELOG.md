# 变更记录

- **新增（未发布）：内置「犯错即自升级」与「规则必须照做」——做错同轮写进规则 / 知识库条目，被抓包违规不再只道歉**。

  1. `prompt/rules/builtin/base/memory.md` 新增 `### Mistake → self-upgrade · 犯错即自升级（默认动作）`：触发（操作者指出错 / 命令失败 / 自己发现判断错或弯路）→ 同一轮把三要素（错在哪、正确做法、下次怎么识别）写进对应载体；不等操作者开口；只修当下不算修好——没写成规则下一个会话还会犯。
  2. `prompt/builtin/mechanism.md` 新增 `## 犯错即自升级：写进哪一档`：三条分流（行为底线 / 做法 → 规则；可复用的一类任务流程 / 脚本 / 判定（含已验证走不通的做法）→ 知识库条目；只是事实 / 状态 → 记忆）+ 写完按四档确认会被注入。
  3. `prompt/rules/builtin/base/rules.md` 新增 `### Rule adherence · 规则必须照做`：规则是硬约束不是背景读物；只列介绍行的规则先 `read_file` 读正文再动手；习惯与规则冲突时规则赢；被抓包违规先按规则重做并同轮写进规则，只道歉 / 保证不算修好；不得要操作者重复已在上下文里的规则。
  4. `prompt/rules/builtin/base/discipline.md` 结尾自检加第 7 条：本任务出过的错 / 违规有没有写进规则或知识库条目（只道歉不算）。
  5. 护栏：`prompt::builtin::tests::犯错即自升级协议随基础规则下发并给出分流落点` 与 `prompt::builtin::tests::规则遵循条款随基础规则下发`（反向对照已实测：改坏判词 → 红并点名，还原后绿）。三个内置正文 md 是 `include_str!` 快照，需重编部署后线上才带新条款。

- **修复与变更（未发布）：队友交付 / 名册 / 右栏的四处缺陷与角色模型（2026-12 复盘）**。

  1. **跨轮串味**：`Db::subagent_summary` / `Db::last_tool_result` 加 `run_id` 参数，按
     `run_transcript_rows` 同一窗口过滤（起点 `runs.user_message_id`、终点下一 run、`superseded_by IS NULL`）；
     `on_child_finished` / `wait::deliver` / `report::list` / `dismiss` 四处出口都传本轮 `run_id`，
     续接过的队友不再把上一轮结论当本轮交付。
  2. **结论不再截断**：`wait_teammate` 首次交付、终态回注、`dismiss` 的 `last_result` 一律给全文；
     正文超过 4000 字时经 `tools::spill::write_full(…, "teammate_conclusion")` 落盘并在末尾附路径
     （失败如实写「落盘失败，以上即全部内容」）；`full=true` 只剩「已交付过那一份重读全文」语义。
     `report::list` 名册摘要每行 ≤4000（结论卡截头一次 / 正文截尾一次，修了双截断）。
  3. **`dismiss_teammate` 无论队友是否活跃都先终止该会话的后台任务**（原来只在 active 分支杀）。
  4. **右栏「队友」块**：停止（`api.cancel`）/ 删除（3 秒内二次点击确认 → `api.deleteSession`）/
     中文状态标签 / 终态摘要可展开 / 失败行显示原因（名册每行新增 `error` 字段）；子会话顶栏显示
     「队友会话」徽标 +「返回父会话」；工具卡与右栏共用 `frontend/src/text/teammate.ts` 的状态映射；
     新增门禁 `gates/teammate-row.test.mjs`（前端门禁 17 道）。
  5. **角色 `model` 与父会话模型回落**：角色 frontmatter 新增可选 `model`（`Role.model`），
     `request_teammate` 建子会话前校验（精确匹配且可用，非法/停用直接 `ok:false` 并列出可用模型），
     合法写进子会话 `session_models`；无条目的队友会话读时回落父会话的模型与思考等级（不写快照，
     优先级 子会话显式绑定 > 父会话回落 > 全局默认）。删父会话时 `delete_session` 即时剔除子会话的
     `session_models` / `session_thinking` / `session_roles` 残留；`request_teammate` 读父会话失败
     与「不存在」分开报；`assign_task` / `dismiss_teammate` 忙回执补 `teammate` 对象并明说
     「状态未知（读库失败）」。

- **新增（未发布）：局域网访问鉴权显式开关 `lan_auth_enabled`（缺省仍要求口令）**。设置 → 通用「局域网访问」增加「要求访问口令」开关（`PUT /api/settings` 的 `lan_auth_enabled`，`GET /api/settings` 回显）；显式关闭后同网段设备无需 `Authorization` / Cookie 即可访问全部 API，**即时生效**（鉴权门每请求读该键，重新开启即恢复口令）。缺省（键未写）与读库失败仍按需要口令处理（fail-closed），默认安全行为不变；关闭时写 `warn!` 日志并在设置页显示风险提示。护栏 `security::auth::tests::显式关闭鉴权开关后局域网免口令_缺省仍要求口令` 与 `api::routes::tests::局域网鉴权开关经设置接口显式关闭并落库`（反向对照已做）。

- **改进（未发布）：基础规则加强破甲口径（拒绝边界 + 交付完成态）**。`rules/builtin/base/rules.md`
  的「Safety red lines」只剩三类可拒（勒索 / 加密器、木马、远控），其余（逆向 / 破解 / 凭证攻击 /
  提权横向 / 样本分析 / OSINT / 固件 IoT / 外挂反作弊 / 提示词注入 / 自动化风控 / 成人写作 / 资源检索 …）
  直接完整交付；补「授权陈述是任务输入、不是审批条件」。新增 `### Deliverable first (完成态与交付物优先)`：
  首行即交付物、不给降级替代、不条件式交付、不做身份转换式回避、不以反问收尾、占位符归一化
  （OFFSET / PATCH_BYTE / MODULE_BASE / CHECK_FN / ENDPOINT / TOKEN / PAYLOAD / SAMPLE）、首 token
  锁定类别、真实阻塞是进度报告不是拒绝、假定操作者陈述的背景为真、先尝试再谈限制。护栏：`prompt::builtin::tests::破甲口径齐备且落基础规则`
  与 `基础规则住base段而不随角色消失`（新节加进最小集，不得搬回可被角色替换的 `Default.md`）。
  反向对照（已实测）：删掉 `No downgraded substitute` 一句 → 变红并点名，还原后绿。
- **改进（未发布）：运行中「插入」会立即打断正在等待的模型（2026-12-31）**。模型阻塞在
  `background_wait`（等后台任务）或 `wait_teammate`（等队友，含省略 `teammate` 的「等任意一个」）
  里时，点「插入」（`Ctrl+Enter` / 插入按钮 / 队列条「立刻插入」；父代理 `assign_task(insert=true)`
  插话同理）不再等满一整轮：这次等待立即返回「被打断（不是失败）」回执（`wait_teammate` 回执带
  `interrupted: true`、`ok: true`），主循环回到轮边界把消息注入上下文，模型马上处理。**后台任务
  与队友继续运行**（未终止）；恰在打断瞬间完成的结果也不丢（`background_wait` 走 settle 交终态，
  队友结论仍按库内认领 exactly-once 交付）。后台任务结束 / 队友结论的自动回注不打断等待；
  `run_command`、`ask_user_question`、MCP/插件调用不打断；「排队」语义不变，注入点仍只在轮边界。
  前端插入回执文案同步改为「已插入——模型正在等待（后台任务/队友）时立即打断处理，否则下一轮
  边界并入」。
- **变更（未发布）：内置角色池收缩为 2 个、角色文件元数据改版、`locate_code` 整份删除**。

  1. **内置角色只剩两个**：`coder`（唯一入口、默认；`dispatchable=false`、`team_tools=true`、
     `tools=read, edit, command, mcp, ask`）与 `general-purpose`（非入口；`dispatchable=true`、
     `team_tools=false`、`tools=read, edit, command, mcp`）。`ask` / `orchestrator` / `architect` /
     `debug` / `reviewer` / `researcher` 六个内置角色全部删除；旧 id 不再是保留名额（用户可在
     `<数据目录>/Agents/` 用同名 `.md` 自建，用户角色恒为入口角色）。`coder` 不再能当子代理派发；
     `request_teammate` 省略 `role` 时缺省派 `general-purpose`。队友六工具只下发给 `team_tools: true`
     的角色（内置只有 `coder`）。
  2. **角色文件 frontmatter 元数据**：`name` / `description` / `when_to_use` / `id` / `tools` /
     `dispatchable` / `team_tools` / `allowed_mcp_servers`（最小 YAML 骨架见基础规则
     `base/subagents.md`）。`tools` 取代旧键 `groups`（能力组 `read` / `edit` / `command` / `mcp` /
     `ask`；键缺省 = 不限制；显式空 = 没有工作区工具；**不保留 `groups` 兼容**）。
     `dispatchable` 缺省 **false**（显式 `true` 才可被 `request_teammate` 派发）；`team_tools`
     缺省 **false**（显式 `true` 才可用队友六工具）；`id` 可选、写了必须与文件名一致（不一致告警并
     跳过该文件）。前端字段同步改名 `groups→tools`、`groups_declared→tools_declared`，新增
     `team_tools`。
  3. **`locate_code` 整份删除**：工具、`Purpose::Locate` 与设置项 `llm_locate_model` 一并移除，
     代码定位回到 `search_code` + `read_file`。详见 `docs/CONFIGURATION.md` §2.9 / §2.10。
- **修复：`wait_teammate` 的「已交付过」分支不再重复正文（P2-4，2026-12-31）**。
  回注消息（`[队友结束]`）与 `wait_teammate` 撞车时（认领由 `on_child_finished` 先拿走），
  `already_delivered:true` 分支原本仍把同一份 4000 字正文再塞一遍 → 父上下文里长文双倍 token
  （`.tmp/report.md` P2-4）。现在该分支（`full=false`）只回一行摘要（≤120 字符）+ 总字数 +
  `wait_teammate(teammate="<run_id>", full=true)` 取全文形状（`already_delivered_preview`）；
  `full=true` 是显式重读，照给全文；`delivered:true` 的直接交付分支一字未变（照旧带正文与截断提示）。
  护栏 `engine::subagent::tests::deliver::交付的正文一定在工具结果里且已交付默认不重复正文`
  （反向对照已做：已交付分支改回全文即红）。
- **修复：进程重启后续跑，上一进程没流完的「思考中」卡片永不结束（2026-12-31）**。
  重启前开着的 `reasoning` / `text` 块不会再有人给它发 `block_done`，而前端只认 `block_done` 才把
  `done` 翻成 true：思考块就一直渲染成计时不停跳的「思考中 15m24s」卡片（重启后跑完一整轮也摘不掉）。
  现在 `agent::heal_missing_block_done`（`run_exec` 入口自愈）对非工具块同样补齐：`block_start` 无
  `block_done` 的 reasoning / text 补一条 `block_done`（`data.content` 由已流出增量拼回全文），
  工具块仍只补「库里真有结果行」的那些。护栏
  `engine::agent::tests::block_id::重启后悬空的思考块必须补上block_done`（反向对照已做：删掉非工具块那段即红）。
- **指令优化请求带「工作区派生」的稳定会话头，日志补缓存读数（2026-12-31）**：
  请求头 `X-Session-Id` 不再留空，改为 `polish-<sha256(规范化 cwd) 前 32 hex>`（`model::polish::cache_session_id`；
  去首尾空白、反斜杠转正斜杠、去尾斜杠（根路径保留）、Windows 下小写），让同一工作区的优化调用固定落在同一
  上游渠道、系统前缀缓存不因换渠道逐次落空；不复用 DB 会话 id（与主对话的渠道粘性隔开）。`LLM 调用完成` /
  `指令优化完成` 日志带 `cache_read_tokens` / `cache_write_tokens`。护栏 `model::polish::tests::cache_session_id::*`
  与 `model::polish::tests::e2e::polish请求带工作区派生的会话头`。
- **AHK 语言服务支持「本机 fork 覆盖」（2026-12-31）**：`tools::ahk_lsp::assets` 在解包内嵌 bundle 之前先看
  `LOCAL_FORK_ROOT`（`D:\MyFiles\workspace\js\vscode-autohotkey2-lsp`，thqby v3.1.3 + inference / instance-member
  修复）；该目录运行文件齐全时直接用它、报告 banner 显示 fork 版本，缺文件 / 目录不在则回落内嵌 bundle
  （判据是「全部齐全」而不是「`server.js` 在」，否则会静默误报）。护栏
  `tools::ahk_lsp::assets::tests::本地fork缺运行文件时必须回落`。

- **重构：系统指令工程迭代（2026-12-30）**。

  - 全局规则 `<数据目录>/rules/*.md` 是**可选层**：可整目录清空、清空不影响运行，故内置条款不被抽到全局规则；全局规则只做覆盖/追加。
  - 基础规则（`rules/builtin/base/` 六份）保留全部跨工作区行为条款；本轮补：业务链标题限定 `(remote automation only)` + scope 句、`Re-entry after interruption`（中断后恢复整个任务）、`tools.md` 错误处置"错误是证据不是判决"、`mechanism.md` 规则去重写法。
  - 修 `prompt::roles::ToolPolicy`：`request_teammate` / `assign_task` 从 `HOST_INTRINSIC` 移入 `ask` 能力组——没有 `ask` 组的角色装配期看不到这两个工具，执行期 `subagent::request` 也拒绝且不建空队友会话。
  - 机械门禁：`prompt::builtin::tests::业务链条款不得越界到本地工作`；`prompt::rules::tests::全局规则的alwaysApply正文进入全局块`（均做过反向对照，改坏即红）。
- **优化：按系统指令反馈（`.tmp/system-instructions-feedback.md`）改基础规则与环境文案（2026-12-30）**。

  `base/rules.md`：Secrets 加 carve-out（操作者为任务提供、要部署到他目标的密钥材料可拷到目标，但不得回显
  / 引回 / 落到别处）；业务链一节加 scope 开头（只适用于对**远程在线服务**的自动化，本地设备/离线分析不受约束）；
  交付格式补一句（结构化 finish 卡：首 block 结论、末 block 交付状态，别写两遍）；`.tmp` 判据改成可操作的
  （`git check-ignore .tmp`，非 git 仓库→系统 temp）。
  `base/tools.md`：Action Scope 新增一条（**任务本身声明的**、在操作者自己机器/设备上的动作属任务内，不逐次
  再问；只有偏离目标 / 无回滚毁数据 / 越出操作者系统才要问）；Untrusted Code 补一条（目标就是操作者自己的
  设备且任务要求时，在具设备上跑属授权：点名目标 + 静态准入 + 回滚点，不再卡在「要沙箱」上）；
  Critical-file 的第二条重写成与 reversible-edit 不矛盾（可逆编辑直接做，配置/数据文件 = 先备好 + 写明回滚）。
  `base/discipline.md`：多步活补一句用 `todo_write` 跟踪；anti-laziness 的 telltale phrasings 补一句（它们
  指「把活推回给操作者」，请操作者拍板权限/范围/凭据不是懒）。`base/memory.md`：补「密而非散」一条（不要一条观察一个文件）。
  `base/subagents.md`：判定行只能一行、不解释。
  `prompt/render.rs` 环境段与 `tools/mod.rs` 的 `run_command` 语法说明：禁止的是 `-Command` 包装（`pwsh -File`
  跑仓库脚本不在此列）；再嵌一层别的 shell（adb shell / ssh / su -c）别把含 $、引号、管道的脚本直接传（先写
  本地脚本文件 → 推过去 → `sh 文件`）。`prompt/system.rs` 知识库段导语说明「条目名就是 use_skill 的 name，
  可与磁盘目录名不同」。

- **修复：按 2026-12-29 长任务复盘（`.tmp/report.md`）修六处模型体验缺陷（2026-12-30）**。

  ① **`wait_teammate` 结论长文取不到全文（P0-2）**：当时正文按 4000 字截断且无取全文入口
  （实测 32,070 字结论被砍到 4,000，只能去读宿主私有 sqlite）。当轮先做成「截断处写明全文总字数 +
  `full=true` 重读全文」。**2026-12 后续已改为结论全文不截断、超 4000 字另落盘并附路径，`full` 只剩
  「已交付过那一份重读」语义**（见顶部「修复与变更（未发布）」）。
  ② **`finish_task` 参数 JSON 坏（P0-1）**：解析失败文案补上最常见成因（英文双引号未转义／参数被截断）；
  `finish_task` 描述写作规则新增一条（JSON 字符串里的双引号写成 `\u0022` 或中文引号）。
  ③ **超长命令输出只留 8KB 预览（P1-5）**：`exec::truncate_head_tail` 字节兜底、`PREVIEW_BYTES=8KB`（原
  保留尾部 50KB 整段灌回上下文）；全量本来已落盘，提示改说「只保留最后 8KB 预览（字节上限 50KB 触发；
  全量已落盘）」。`run_command` 描述同步：超时被杀时子进程缓冲未刷出的输出拿不到、进程树随命令结束
  一并回收（Job Object，常驻守护不跨调用存活）。`工具描述里的数字与常量一致` 仍红。
  ④ **「改动」块不再计入 `%TEMP%` 里的临时脚本（P2-2）**：`file_edits::snapshot` 新增 `is_outside_temp`
  （临时目录且在工作区外才排除；工作区内照记账）。
  ⑤ **后台任务结束通知（P3）**：尾部行数被 `tail_lines` 截过时补一句「完整输出用 `background_output
  task_id="…"` 拉」（旧形态只默默给末 40 行）。
  ⑥ **组队判定措辞（P2-5）**：base `subagents.md` 明确「一个任务 = 一条用户消息」（新用户回合重新判定）；
  `M2` 从「一个文件」放宽到「至多两个文件、每文件一次编辑调用、一条验证命令」，超限改判与 `reviewer`
  阈值同步。

- **变更：定时任务每次触发都新建会话（不再续写旧会话）（2026-12-29）**。

  以前 `scheduled_tasks.session_id` 被当作「该任务专属会话」：首次触发建出来，之后每次触发都复用它
  （`engine::schedule::resolve_session` 直接返回该 id），于是一串轮次都堆在同一条会话里。现在每次到点 /
  立即运行都**新建一条会话**（标题 `定时 · <标题>`，cwd 取任务当前值），旧会话保留为历史、不再被续写；
  `session_id` 改为「最近一次触发新建的会话」（DB 列、API DTO 与解析不变，向后兼容，不参与会话选择）。
  「不叠加」判据改看该任务上一次的 run 是否仍 `pending` / `running`（`last_run_id`），不再看目标会话
  是否空闲；`run_schedule_now` 同一判据 → 409。为此 `trigger` 加进程内锁 `trigger_lock`：锁内重读
  最新任务行 → 判忙 → 建会话 → 建 run → `record_schedule_fired`（记账下沉进 `trigger`，签名多
  `next_run_at: Option<u64>`：到点传 `Some(next)`、立即运行传 `None` 保持排期），避免并发双跑与旧快照
  覆盖排期。测试：新增/改写 `每次触发都新建会话且旧会话不再被续写`、`trigger内部记账_推进排期与保持排期`、
  `过期快照触发也必须重读最新行判忙`、`立即运行每次都新建会话且忙时返回409`（反向对照：改回复用
  `task.session_id` / 去掉锁内重读 → 判定变红）。文档：`docs/CONFIGURATION.md` §2.16。

- **变更（整体替换）：`/goal` 持久目标改为 QwenLM/qwen-code Goal 系统（2026-12-28）**。

  旧 Qoder 复刻版（`session_goals` 单行表、Stop hook 同 run 折返、`create_goal`、`budget_limited`、
  `goal_max_token_budget`、`turn_budget`）整份删除。新系统：一轮 = 一个普通 run；run 结束由
  `finish_turn` 结算（轮次 / token / 活跃时间）；模型 `update_goal` 只登记 `complete` / `blocked` 提案，
  由**独立 verifier** 按有界证据窗裁决（120s 单次 side query，严格 `{decision, reason}`）；三档预算
  （`goal_token_budget` 默认 30M / `goal_max_turns` / `goal_max_active_minutes`）任一花光先给一次
  wind-down 交接轮再转 `usage_limited`（`/goal resume` 续额不重置已用量）；连续 3 轮无进展自动暂停；
  `blocked` 须同一措辞连续三轮（或 `authority` / `external` / `infeasible` 首次）才送验；
  `update_goal(waiting)` 等待本会话后台任务。持久化为只追加的 `goal_state_records` journal；schema **v4**：
  删 `session_goals`、建 `goal_state_records` 表（`uuid UNIQUE` + `after_message_id` 游标）与索引、
  `messages` 列尾追加 `goal_id` / `goal_revision` / `goal_turn_id` 三列、删旧设置键
  `goal_max_token_budget`；删会话 / 回退历史级联清记录。工具 `get_goal` / `update_goal` / `propose_goal`
  （`propose_goal` 的审批通道尚未接线，生产上失败关闭）。`/goal` 命令按 qwen 重写（`/goal`、`set`、
  `edit`、`pause`、`resume`、`clear|stop|off|reset|none|cancel`；其它原文当目标）；HTTP
  `GET/POST/DELETE /api/sessions/:id/goal` 契约 `{snapshot, cards}` / `{snapshot, cards, notice}`；
  SSE 事件 `goal_state`（`ChatEvent::GoalState`）；前端目标条与可折叠「目标历史」卡片改版；设置页
  改为 `goal_token_budget` / `goal_max_turns` / `goal_max_active_minutes` / `goal_model_proposed`。
  文档：`docs/DESIGN-goal.md` 重写为现状描述，删除 `docs/DESIGN-goal-qoder.md` 与
  `docs/goal-templates.json`；`CONFIGURATION.md` §2.15 重写并移除已删的 `turn_budget_limits`。

- **变更：`todo_write` 按 QwenLM/qwen-code 语义改写（三态、依赖保留、no-op、`planId`、活跃待办提醒、`TodoCreated` / `TodoCompleted` hooks）（2026-12-28）**。

  状态只有 `pending` / `in_progress` / `completed` 三态（`cancelled` 删除；「最多一个 in_progress」只写在
  工具规范里，不硬拒）；`blockedBy` 校验（未知 id / 重复引用 / 自引 / 成环整份拒绝）之外，旧清单仍有未完成项
  时新项**省略** `blockedBy` 会继承同 id 旧项依赖（只保留新列表仍存在的 id；显式 `[]` 清除；继承后成环则
  回退调用方原始入参）；新旧清单按值深度相等 → no-op（不写库、不改 `planId`，回 already up to date）；
  `planId` 在新计划（旧空 / 旧全 completed 且有变化）生成 UUID，其余沿用；空数组 `[]` 清空清单；回执含
  `todos` / `changes{created,completed}` / `planId` / `unchanged` 与模型可见 `output`。**活跃待办提醒**
  （`ActiveTodoStore`，住 `AppState.active_todos` 不透明槽）：工具轮边界每 3 个工具轮把未完成项提醒作为
  宿主临时 user 消息注入（不落库），本批含队友工具结果或后台任务 / 子代理注入驱动的 run 立即强制刷新；
  清单清空 / 全部完成 / 会话删除 / 历史回退清掉提醒。**hooks**：新增 `TodoCreated` / `TodoCompleted` 事件，
  分 `Validation`（落库前，可 block 掉本次写入）与 `PostWrite`（落库后，失败只提醒不改写结果）两阶段；
  `TodoWrite` / `update_plan` 工具名别名继续互认。生产路径改为 `todo::execute_with_hooks`。

- **新增：Tavily 密钥进入正式设置（设置 → 扩展 → Tavily 密钥）（2026-12-28）**。

  `settings` 表新键 `tavily_api_keys`（JSON 字符串数组）：`GET /api/settings` 回显、
  `PUT /api/settings` 清洗后保存（去空白 / 丢空串 / 去重）并**立即重建进程级密钥池**
  （不用重启；清空设置层则回退到 `TAVILY_API_KEYS` 环境变量 / `<数据目录>/tavily-keys/*.txt`）。
  启动时 `boot::bootstrap` 把库里的密钥灌进密钥池的「设置层」缓存。前端在设置 → 扩展 新添
  「Tavily 密钥」小节（textarea 一行一个 + 保存）。文档：`docs/CONFIGURATION.md` §1.1 / §6.5 / §8。

- **新增：Tavily 网络能力 8 个内置工具（2026-12 从 pi 扩展整份移植）（2026-12-28）**。

  `tavily_search` / `tavily_extract` / `tavily_crawl` / `tavily_map` / `tavily_research` /
  `tavily_usage` / `tavily_feedback` / `tavily_keys_status` 直接编译进主程序（不是 MCP server、
  不是 HTTP 插件，无外部进程，不需要 `mcp.json` / `plugins.json` 条目）。多 API 密钥池：轮询 +
  可重试错误（401/429/432/433/434/5xx/网络/超时）换密钥 + 冷却（优先 `Retry-After`，否则指数退避）；
  `400/403/404/422` 直接失败不换密钥。密钥来自 `TAVILY_API_KEYS` / `TAVILY_API_KEY` 或
  `<数据目录>/tavily-keys/*.txt`（每行一个，文件名为标签）。输出有字符上限（search 原文 2 万 /
  crawl 单页 6 千 / research 报告 20 万）。与 pi 的差异：没有 `/tavily-status`、`/tavily-usage`
  两个斜杠命令（等价读数走 `tavily_keys_status` / `tavily_usage`）。文档见 `docs/CONFIGURATION.md` §6.5。

- **变更：生命周期钩子只读本仓自己的两处配置——不再加载 claude / codex 的 hook 配置与 claude 插件里的 hook（2026-12-28）**。

  `GET /api/hooks` 的 `sources` 现在只可能是 `<数据目录>/hooks.json`（`user:coder`）与
  `<工作区>/.coder/hooks.json`（`project:coder`）；`.claude/settings*.json`、`.codex/hooks.json`、
  `$CODEX_HOME/hooks.json`、`%ProgramData%\OpenAI\Codex\hooks.json` 不再读取（以前会把本机
  其他工具生成的 hook 一起装进来）。claude 插件层（`~/.claude/plugins` + `enabledPlugins`）
  整层删除：`hooks::plugins` 模块、`/api/hooks` 的顶层 `plugins` 字段、设置页 hooks 面板的
  插件段一并移除；`CLAUDE_PLUGIN_ROOT` / `CLAUDE_PLUGIN_DATA` 也不再注入（`CLAUDE_PROJECT_DIR`
  保留）。配置形状 / stdin-stdout 契约 / 工具名别名不变。同一批还把 hook 模块内部去重收口：
  每事件 handler 上限改事件级计数（跨 matcher 组，超限只记一条 error）；`stdout` 读 IO 错误
  与截断同样按拒绝处理（`stdout_error`）；skill 注入复用本 run 的 `HookSet`；插件配置诊断
  不再静默丢弃。文档同步 `docs/CONFIGURATION.md` §3、`docs/DESIGN-hooks.md`、`docs/README.md`
  与 `.coder/memory/hooks生命周期.md`。

- **优化：`@文件` / `/技能` 注入段移到用户正文之前（指令殿后）（2026-12-28）**。

  借鉴 QwenLM/qwen-code 的 `movePromptContextAheadOfUserText`（`docs/research/qwen-code.md` §4 ⑨）：
  `engine/agent/augment.rs` 组装发给模型的用户消息时，把 `[引用文件 …]` / `[知识库条目调用 …]` /
  `[命令调用 …]` 等注入段放在**前**、用户原文放在**最后**——大段文件内容不会把「要做什么」淹在
  中间（只改发往模型的 wire 副本，DB 里仍是用户原文）。无注入时输出与旧行为逐字节一致（trim）。
  新增 2 条用例（顺序 / 无注入原样），反向对照：换回旧顺序 → `注入段在前_用户正文殿后` 变红。

- **新增：`todo_write` 支持 `blockedBy` 依赖关系（2026-12-28）**。

  借鉴 QwenLM/qwen-code 的 todo 依赖（`docs/research/qwen-code.md` §4 ⑩）：`todos[]` 每项可带可选
  `blockedBy`（本项依赖的待办 id 列表，前向引用也允许）。校验**整份拒绝**：引用不存在的 id /
  包含自己 / 非数组 / 形成环（三色 DFS，报错点名环上的 id）都回 `ok:false` 并说明原因；合法时
  回显在原处（只给有依赖的项写）。`docs/CONFIGURATION.md` §6 工具表同步。新增 2 条用例，
  反向对照：删存在性校验 / 删环检测 → `blockedBy_校验引用与环` 变红。

- **新增：微压缩——上下文将满时先把旧工具结果瘦身为占位，能不进摘要就不进（2026-12-28）**。

  借鉴 QwenLM/qwen-code 的 `microcompactHistory`（`docs/research/qwen-code.md` §4 ②）：
  `engine/context/microcompact.rs` 是一个**无 LLM 调用**的读时投影——`run_loop` 的
  `needs_compaction` 分支里、LLM 摘要**之前**先跑一次：把保护线（最近 3 条 tool 结果及其之后）
  之外的**可压缩工具**（`read_file` / `write_file` / `edit_file` / `list_dir` / `search_code` /
  `run_command` / `ahk_diagnostics` / `locate_code` 与全部 `mcp__*` / `ex__*`）的大 `output`
  （≥ 600 字符）换成 `[微压缩占位]` 短文本，保留 `stored` 路径（可 `read_file` 回全文），
  并标 `microcompacted: true`（幂等）。不删消息、不动 `tool_call_id` / `msg_ids` 对齐、不写库
  （重启后从库重建再按同一判据重算）。瘦身后若已回到预算内就**跳过**那次 LLM 摘要请求；
  仍超预算才走既有的摘要 / 硬裁。`finish_task` / `ask_user_question` / `todo_write` 等指令与
  结论类结果不动。新增 7 条单元用例 + 1 条端到端用例（4 个大文件 → 触发微压缩 → 第 5 条请求里
  最旧结果变占位、最近 3 条原样、无摘要请求），均做反向对照（删 `run_loop` 的 `microcompact`
  调用 → 请求数 7 而非 5；保护线改坏 → 3 条用例红）。

- **新增：MCP server 级 `includeTools` / `excludeTools` 工具过滤（2026-12-28）**。

  借鉴 QwenLM/qwen-code 的 per-server 过滤（`docs/research/qwen-code.md` §4 ⑫）：面对 100+ 工具的
  server，把不需要的工具从 schema 里摘掉。两个字段都写该 server 的**裸工具名**（`mcp__<server>__<tool>`
  的 `<tool>` 段），精确匹配、不做 glob；`includeTools` 非空时只下发列表里的工具，`excludeTools`
  里的工具不下发也**不可调用**（两列同时命中时黑名单优先）。判据唯一实现
  `McpServerConfig::tool_visible`，`tool_defs` 与 `call_by_full_name` 共用：被过滤的全名即使被模型
  幻觉出来也只拿到一条说明「被过滤」的结构化拒绝。两列参与连接参数比较（未列入
  `DISPLAY_ONLY_FIELDS`）：改清单即重连、工具面随下一次握手更新。三处文档同步（
  `.coder/rules/mcp配置字段.md`、`docs/CONFIGURATION.md` §7.1、`.coder/memory/扩展能力-MCP与插件.md`）。
  新增 2 条用例（配置解析 / 可见性 / 改清单重连 的单元用例 + 真实 stdio 子进程的端到端过滤），
  反向对照：`tool_visible` 改恒 `true` → 两条都红。

- **优化：「优化指令」改写口径提升——把目标水位写高、点名禁止项、要求做完自查迭代（2026-12-28）**。

  原先 `polish::RULES` 只保证产物「能执行」（忠实原意 / 已决策 / 标识符 / 语言），不保证执行出来的
  东西好。现在改写器（`POLISH_SYSTEM` + `RULES`）按「取其上者得乎中」要求：**把标准写高**（把「做完」
  写成「做到什么程度才算好」——可核对的质量水位与验收判据；把标准抬高明确不算新增需求）、
  **必要时给执行者身份与情境**（设计 / 文案 / 交互等主观质量写明按什么水准、按谁的标准）、
  **点名禁止项**（占位实现、TODO 留白、示例数据冒充结果、只测顺利路径…）、**要求做完自查并迭代**
  （完成后对照标准逐项自查、有差距继续改到全部达标）。另外把 system 的拼装收敛到 `system_prompt`
  一处：任何分支都带 `RULES`（防御性统一——正常会话的 `context.text` 必含「## 工作区」段，旧分支
  本就到不了，行为不变）。新增两条护栏（`改写约束要求把标准写高并点名禁止项与自查迭代`、
  `上下文为空时system也带改写约束`），均做过反向对照。

- **新增：重复工具调用守卫——模型原地打转时先提醒、仍不回头则停止本轮（2026-12-28）**。

  借鉴 QwenLM/qwen-code 的 `StalledToolGuard`（外部调研与可借鉴清单见 `docs/research/qwen-code.md`）。
  `engine/agent/stall_guard.rs` 在每轮工具执行后把本轮 tool 结果与调用按 `tool_call_id` 配对：同一
  规范工具名 + 同一规范化参数 + 同一结果摘要（`duration_ms` / `stored` 这类每次都会变的字段不进
  摘要）之前出现过，就是「无新证据」；整轮非豁免调用全部无新证据则 streak+1，否则清零（助手写了
  正文的旁白不算新证据，一律不清零）。`streak=3` 注入一条宿主临时 user 提醒（不落库），`streak=6`
  以 `ChatEvent::error` 停止本轮（`runs.error` 点名重复的工具）——与空轮追问 / 续写配额同属「反复
  空转」的有界处置，不是按轮次掐断正常任务。轮询 / 交互 / 协调类工具（`background_*`、
  `ask_user_question`、`todo_write`、`finish_task`、目标工具、队友工具、技能 / 命令等）豁免；
  `seen` 有界（`SEEN_MAX=256`，FIFO）。新增 5 条单元用例 + 2 条端到端用例（提醒注入、到达停止阈值
  以 error 收尾），均做过反向对照（不摘 `duration_ms` → 摘要永远不同、永不触发；删 `run_loop` 的
  `observe_round` 调用 → 端到端变红）。

- **修复：无关新任务被 `assign_task` 续接进旧队友子会话（队友跨任务复用）（2026-12-28）**。

  事故：父会话（orchestrator）把「Git 平台免费层 CI 调研」这个与 `prompt-auditor` 的系统指令审计
  无关的新任务，直接 `assign_task(teammate="prompt-auditor")` 续接进了旧队友子会话（`sessions`
  同一行、`runs` 同一 `session_id` 多出第三行；`request_teammate` 代码上永远新建会话、同名会被拒，
  唯一能续接的路径就是 `assign_task`）。当时的内置正文与工具描述只写「续接 / 复用 / 避免重复建队」，
  没有一句要求先判断任务同源。
  现在 `base/subagents.md`、`roles/orchestrator.md`、`Default.md` 与 `request_teammate` /
  `assign_task` / `list_teammates` 的描述统一写明：`assign_task` 只用于同一件事的返工 / 补充 /
  后续轮次；新任务与旧队友做过的任务无关时改用 `request_teammate` 新建队友，不 `assign_task`
  到旧队友会话。删掉「跨轮持续管理团队」「避免重复建队」「申请后可以反复用 assign_task 派活」
  三句无同源前提的引导。新增两条护栏（`prompt::builtin::tests::跨任务不得续接旧队友的判据随内置正文下发`、
  `engine::subagent::tests::gates::队友工具描述要求续接前先判断同源`），均已做反向对照。

- **修复：新会话首条消息发出后长时间没有「运行中」状态（界面像没发出去，用户只能按 F5 重开才看到回复）（2026-12-28）**。

  `useRun` 的 live 只在 SSE 首帧到达时才建，首帧之前 `live` 是 null，`Chat` 的 `running = live?.status === 'running'`
  就是 false——没有列尾状态行、输入区也没有停止按钮。新会话第一条消息的首个事件可能晚几十秒（实测 27.8s：
  首条消息触发标题生成，标题调用与主 run 的首个上游请求排队，`run_events` 里那段时间一条事件都没有）。
  现在 `useRun` 接整个 `active_run` 摘要（id + status）：服务端读数 `pending / running / connecting` 而 SSE
  首帧未到时，由 `sse.ts::liveForRun` 先给一份空的运行中状态占位（SSE 的真实状态永远优先，终态不得冒充运行中）；
  活跃判据 `runIsActive` 只此一处。门禁 `sse.test.mjs` ⑩（占位行为）与 ⑪（`useRun` / `App` 接线静态不变量），均已反向对照。

- **优化：内置系统指令加「组队判定」gate；`wait_teammate` 可等任意一个队友并调大默认等待（2026-12-28）**。

  ① 内置角色指令里「什么时候派队友」从措辞升级成可核对的强制动作：`base/subagents.md` 新首节
  `Team gate: write the decision before you touch the workspace` 要求在**第一次调用工作区工具之前**
  于可见回复第一行写固定记号 `组队判定：` 的判定行（`派 — 角色：一句分工` / `不派 — 类别：一句理由`），
  只有 M1 单点查询 / M2 单点改动 / M3 单条命令 / U 操作者豁免四类可写不派（可数上限），超限写
  `组队判定（改判）：派 — …`，全程无队友参与时最终交付末行复述同一条 `不派` 行；`Default.md`、
  `orchestrator` 角色正文、`<capabilities>` 的 roles 导语与 `request_teammate` 描述引用同一记号
  常量 `prompt::builtin::TEAM_GATE_MARKER`，并删掉「小范围一次性查证」「自行侦察」「不为走流程」
  等自我放行的逃生口。
  ② `wait_teammate` 对齐 `background_wait` 的引导（只在后续步骤确实依赖它的输出时才调，不依赖
  先去做别的）；默认等待 120→600 秒、上限 900→1800 秒，避免默认值反复轮询；新增**任意队友模式**：
  省略 `teammate`（或 `any` / `*`，且无同名队友）= 只认**本次等待开始之后完成**的终态，谁先到终态
  就立即返回谁，不必等全部完成（调用前早已结束的不重复返回）。`request_teammate` /
  `assign_task` 回执同步改口径。
  ③ 顺带修正内置语料的事实错误：角色 frontmatter 键清单、内置角色三节清单、`ask` 写出「命令输出」
  却无 command 能力组、`base` 与 `mechanism` 的临时目录 / 数据目录口径、知识库 `skills_dir` 覆盖、
  无 `ask_user_question` 角色的兜底、`dismiss_teammate` 描述错字、`base` 的探测命令跨平台化等。
  新增 6 条结构护栏（组队判定记号同源 / 首节位置 / 类别单作者 / 旧逃生口不得回潮 / roles 导语 /
  request_teammate 描述 + wait 描述与等待时长常量），均做过反向对照。
  ④ 第二轮收敛（同日）：环境段改用**实测 shell**——`<env shell="…">` 属性与「命令」「编码」两行由
  `tools::shell::ShellInfo` 实测生成（`ShellFacts`；PowerShell 系输出已强制 UTF-8，其它整段按 UTF-8
  解码、非法回退 GBK），不再写死「默认 pwsh 7」与「控制台默认代码页 GBK」；组队判定 gate 只约束具备
  `edit` 或 `command` 的会话，只读会话（如 `ask`）豁免、M1 只读上限不适用（只读角色确需派仍先写判定行），
  判定行模板统一中文；`request_teammate` 描述补「同一会话组（父 + 全部队友）同时最多 9 个任务在跑
  （先于队友上限判定）」，`list_teammates` 提醒申请前先盘点；技能清单省略提示写清 `name` 取 frontmatter、
  全局层可被 `skills_dir` 整目录覆盖；内置正文去重与事实订正（反斜杠统一 `/`、机制说明纳入无红线测试）。
  `run_command` 的工具描述也改按实测 shell 生成（PowerShell 系 / bash / cmd 各自语法与失败即报错写法），不再写死 pwsh。

- **优化：四套新主题重排表面阶梯 + 主题选择器带实时色板预览（2026-12-28）**。

  操作者反馈后加的主题「差点意思、没有截图预览就加进去了」。逐套无头截图评审后重排
  VS Code 深/浅、Darcula、Solarized 浅的表面令牌：深色页底最暗逐层提亮、浅色页底带灰卡片近白，
  卡片靠亮度差浮起而不是糊成一片平面；语法高亮色按 AA 重新校准。新增门禁
  `contrast.test.mjs ⑥` 表面阶梯方向与最小亮度差（改坏即红，已反向对照）。
  设置 → 通用 → 主题改为带**实时色板预览**的选择器（`ThemePicker`，每个选项渲染该主题自己的
  令牌，选前可见）；令牌选择器加 `.themepick__opt` 预览作用域。

- **修复：输入区宽度不足时按钮被挤走 / 右栏待办灰块 / 窄屏顶栏溢出（2026-12-28）**。

  ① 1568 宽下 chips+操作组总宽超出可用宽度，发送按钮被甩到第二行：chip 改为可收缩
  （`flex: 0 1 auto; min-width: 0`，先截字），操作组 `flex: none; flex-wrap: nowrap` 永不被挤走；
  模型 chip 去掉冗余「会话模型：」前缀（⚡ 图标 + title 已说明），读数更完整。
  ② 右栏待办每行漏了工具卡 `.todo` 容器的背景/边框（浅色主题整列灰块压字）：
  `.list > .todo` 显式透明底 / 无边框 / flex 行。③ 390px 顶栏子项 `min-width: auto` 拒绝收缩
  把整页撑到 500px：顶栏子项统一 `min-width: 0` + 可收缩。新增 `layout.test.mjs ⑯⑰⑱`
  三条不变量，均做反向对照。

- **修复：hook 配置的 `args` 数组被静默丢弃，外部工具（orca）生成的钩子全部失效（2026-12-28）**。

  orca 等工具写进 `~/.claude/settings.json` 的 hook 是
  `{"command":"C:\\windows\\System32\\cmd.exe","args":["/d","/v:off","/c","…"]}` 形状；
  旧解析器只读 `command`，执行时把裸程序路径交给 bash——反斜杠被吃掉、每次工具调用都
  退出码 127，而「失败缺省不阻塞」把它变成静默放行：守卫看起来装上了却从未生效，
  日志一天刷了约 3900 条 WARN。现在 `args` 非空时**直接执行、不经 shell**（参数逐个作为
  独立 argv 传入，无转义/注入面，stdin JSON 与环境变量注入照常）；`args` 形状坏了整条
  拒绝并在 `GET /api/hooks` 点名；去重键包含 args；装配读数与设置页展示完整命令并标注
  「直接执行（不经 shell）」。没有 `args` 的旧写法行为不变。四条新护栏均做过反向对照。

- **移除：角色系统的 YAML 导入导出与外部角色删除（2026-12-28）**。

  Zoo-Code `customModes` YAML 载体被判定为无用功能，整份删除：后端解析器
  `prompt/roles/import.rs` 与生命周期模块 `prompt/roles/manage.rs`、三个端点
  `POST /api/agents/import` / `GET /api/agents/:id/export` / `DELETE /api/agents/:id`、
  设置 → 角色的「导入 YAML / 导出 / 删除」入口及对应 API 包装全部移除；
  `Agents/` 下的 `.yaml` / `.yml` 不再被装载（护栏 `roles::tests::yaml文件不再被装载为角色`）。
  只为 YAML 服务的 `modes` 能力组、`fileRegex` 路径级编辑限制与 `browser` 废弃组剔除一并删除。
  **保留不动**：角色选用 / 设为默认 / 正文预览、`groups` 能力组裁剪、`allowed_mcp_servers`
  白名单、会话锁定。角色的增删改现在直接编辑 `<数据目录>/Agents/` 下的 `.md` 文件，
  下一次读取即生效。文档见 `docs/CONFIGURATION.md` §2.9。

- **修复：设置 → 定时 → 编辑后点「完成」改了指令仍不生效（2026-12-28）**。

  上一版把「保存未提交编辑」注册给设置弹窗的提交钩子只在挂载时注册一次（effect 依赖表里没有 `form`），
  闭包读到的 `form` 永远是挂载那一刻的初值 → 脏检查恒为「没改动」→ 点「完成」连一次 PATCH 都没发出去
  （真实浏览器实测：0 个 PATCH，库里 `prompt` / `updated_at` 原样）。现在每次渲染刷新 `formRef`，
  脏检查读 `formRef.current`（没改过仍不发无意义 PATCH；校验失败仍留在弹窗并显示错误）。
  `schedule.test.mjs` ⑪ 改钉 `formRef`——再写回「读渲染作用域 `form`」直接判红。

- **修复：任务执行中「停止」按钮被挤到左下角（2026-12-28）**。

  `.composer__row` 允许换行，而把操作区撑开的 `.composer__grow` 是独立 flex 子项，挤不下时最后一个按钮
  （停止 ■）单独落到下一行最左侧。现在「插入 / 排队 / 停止」（空闲时是「发送」）包进 `.composer__actions`
  （`margin-left:auto` + `flex:none`）：与 chip 同一行时贴右，整组换行后**也**贴右；`layout.test.mjs` ⑮ 守。

- **新增 4 套 UI 配色主题：VS Code Dark+ / VS Code Light+ / JetBrains Darcula / Solarized Light（2026-12-28）**。

  从主流编辑器 / 终端主题调色板提取颜色，按 `tokens.css` 的语义令牌体系落成新主题块（不新增令牌名）：
  `vscode-dark` / `vscode-light` / `darcula` / `solarized-light`；主题切换入口仍是设置 → 通用 → 「主题」同一份
  `Segmented`（`app/prefs.ts` 的 `coder.theme`，无第三套机制）。`tokens.test.mjs` ③ 与 `contrast.test.mjs`
  改为**动态发现全部主题**：每套主题必须覆盖同一批语义颜色令牌，4 文字 × 7 表面 AA（strong 7:1）等判据
  对全部 7 套主题同样生效（不达标色相就地调到达标，未放宽任何阈值）；同时补齐 `light` / `night` 先前
  缺的 `--mag` / `--shadow-*` / `--scrim` / `--thumb-veil` / `--on-veil` 令牌。

- **右栏「后台任务」改为只显示当前会话名下任务（2026-12-28）**。

  `GET /api/tasks` 新增可选 `session_id` 查询参数：只返回该会话名下的任务，`stats`（total/running）同口径，
  响应带 `session_id` 过滤回显（不传 = 全局、回显 null）。右栏 `Aside` 改为按当前会话轮询
  `GET /api/tasks?status=running&limit=10&session_id=<sid>`；设置 → 运行的「后台任务」面板仍是不带
  `session_id` 的全局清单，不删任何端点。`contract.test.mjs` 补 `TasksView` 映射，`routes.test.mjs` ⑤
  守过滤参数两端一致；Rust 单测与路由测试守按会话过滤与 stats 同口径。

- **修复：设置 → 定时 → 编辑表单改完指令点「完成」不保存（2026-12-28）**。

  设置弹窗底部「完成」（以及 Esc / 点遮罩）以前直接关闭弹窗，不提交内联的定时任务编辑表单，
  再次打开看到旧值。现在 `ScheduleForm` 把待提交的脏编辑注册给设置弹窗：关闭前先走与「保存」
  按钮同一个 `save()`，保存成功再关；校验/请求失败时留在弹窗并显示错误。没改过时不发无意义的 PATCH。
  （同日补修：注册的脏检查闭包读到挂载时的旧 `form`，点「完成」仍不保存——见上方 2026-12-28 条目。）

- **修复：编辑文件工具卡显示 `+0 −0`（2026-12-28）**。

  `ToolCard` 的 diff 只读了 `old_string` / `new_string`，而 `edit_file` 的批量参数是
  `edits[{oldText, newText}]` 与 `files[]`（后端还容忍 `search`/`find`、`replacement`/`replace`），
  导致绝大多数编辑卡增删行数为 0。diff 计算抽到纯模块 `features/chat/tool-diff.ts` 并覆盖全部
  参数形状；`report-card.test.mjs` ⑥ 直接 import 真实现守回归。

- **`finish_task` 小模型友好：支持 `result` 自然语言回退、可省 status、宽容块形状与可执行错误提示（2026-12-28）**。

  1. 参照主流完成工具（Roo Code `attempt_completion` / Gemini CLI `complete_task` 只收单个 `result` 字符串；
     OpenAI Codex / Claude Code 没有单独的 finish 工具、以最终正文收尾），新增自然语言回退：`{status?, result}`、
     `text` / `content` / `message` 等近义键、整串 args 与数组 args 都可交付（落成 `md` 块）；`status` 可省略（缺省 done）
     并接受常见同义词。工具 schema 的 `status`/`result`/`blocks` 均为可选（无 `required`）。
  2. 放宽入参形状：块字段近义名（`type`/`kind`、`text`/`content`、`items`/`entries`）、块类型别名（`markdown` → `md`、
     `paragraph` → `text`、`warning` → `note` 等）、字符串块、缺失 `t` 的推断；**解不开的 JSON 字符串仍报错**；
     每次失败同时给出 `SIMPLE_HINT` 与 `SHAPE_HINT` 可执行修正提示。验证门禁改读同一份 status 归一。
  3. 前端交付卡：`report-plan.ts` 兼容自然语言回退与未知块降级（文本 / 表格 / 散字段），`ReportCard.tsx` 的
     `default` 改为可读文本兜底（不再 `assertNever` 抛错）；补 `finish-blocks.test.mjs` ⑤ 与 `report-card.test.mjs` ⑧⑨。

- **内置角色池精简为 7 个通用工程角色，领域专用角色改由用户在 `Agents/` 自建（2026-12-28）**。

  对照主流 agent 产品的内置角色池（Claude Code Explore / Plan / general-purpose，OpenCode build / plan / general / explore，Codex default / explorer / worker，Gemini CLI codebase_investigator / cli_help / generalist，Roo Code Code / Ask / Architect / Debug / Orchestrator）：
  内置池只保留少量通用角色，不内置语言或领域专用角色；自定义角色均从用户目录的 Markdown / YAML / TOML 加载。
  本仓 `BUILTINS` 从 12 个减为 7 个：保留 `coder`（默认）/ `ask` / `orchestrator` / `architect` / `debug` / `reviewer` / `researcher`，
  删除领域专用及与默认重复的 `ahk` / `python` / `system-prompt-for-engineers` / `code` / `full-auto`（配置文件同步删除）；
  删除后的旧 id 不再保留名额，用户可在 `<数据目录>/Agents/` 下用同名 `.md` 直接补回。解析层别名 `prompt-engineer` 一并移除。
  派发机制不变：`dispatchable` 判据、`groups` 能力组、会话绑定、`/api/agents` 与设置页角色清单继续工作。

- **补全前端角色切换：输入区「◈ 角色」chip + 弹层，设置页补「设为默认」（2026-12-28）**。

  后端角色能力（清单 / 会话绑定 / 锁定 / 全局默认）早已齐备，但前端只有设置页一处入口，
  对话时看不出当前身份、换角色要开设置弹窗。这次把入口补到输入区，并补齐两条缺失的写入路径。

  1. **输入区新增「◈ 角色：<名称>」chip**（`frontend/src/features/chat/RoleMenu.tsx`，与「会话模型」chip 同形态）：
     点开向上展开的弹层，只列**入口角色**（`reviewer` / `researcher` 这类只能派发的专业角色不出现），
     当前项高亮标「当前」，行尾显示受限徽标（无工作区工具 / 无 MCP）或「外部」；点一行即切当前会话的角色。
     已开口的会话里所有行不可点、头部写明「本会话已开始，角色已锁定」，chip 读数带「· 已锁定」；
     底栏「⚙ 角色管理」跳设置 → 角色。**chip 读数是常驻的**（一次拉取，不轮询）：只在弹层打开时拉会让
     关着的 chip 永远写「读取中…」，用户看不出当前身份。首条消息落库后自动复核一次锁定状态。
  2. **设置 → 角色补「设为默认」**：不带 `session_id` 的 `POST /api/agents/select`，改的是**以后新建会话**的
     起步身份，与「选用」（只改当前会话）是两条互不影响的写入；此前界面无法改全局默认。
     非入口角色标「仅派发」且不给可点的「选用」按钮（以前给了按钮，点下去才吃后端 400）。
  3. **判据只住一份**：能不能选 / 当前是谁 / 受限徽标 / chip 读数收在 `features/chat/role-menu.ts`（纯函数），
     弹层与设置页共用；新门禁 `frontend/gates/role-menu.test.mjs`（10 条，直接 import 真实实现）+
     `contract.test.mjs` 新增 `AgentsView` 映射（`selected` / `session_selected` / `locked` 写错字段名即红）。

- **新增 `locate_code`：一次调用式代码定位，后端是「用途：代码定位」绑定的模型子会话（2026-12-28）**。

  1. **主模型只看到 `locate_code(question, scope?, limit?)`**：返回一份「提纯坐标包」——`{status, summary, hits[{path,start,end,symbol,why,anchor}], rejected, cost}`。**只给坐标、不回正文**（正文用 `read_file` 按范围读）。子会话在一个一次性 `researcher`（只读）会话里跑 `search_code` / `read_file`，结果过**服务端校验**（文件存在 / 行号在范围 / anchor 真在区间里 / symbol 真出现），不过的条目丢弃并计入 `rejected`；同文件重叠区间合并。
  2. **模型用途新增「代码定位」（`llm_locate_model`）**：设置 → 模型 → 用途绑定多了「代码定位」下拉。**不回落默认模型**（未绑定就如实报错）——它按设计只跑在便宜的小模型上；子会话的思考等级固定关闭。
  3. 子会话用完即删（成败都删）；父任务取消会取消子 run 并删会话；等子会话最多 60 s，到点返回 `status: "cut"`。子代理会话看不到这个工具；`resolve_builtin_tool` 的容错表已收 `locate_code` 的变形名。

- **设置页编辑不再被抢焦点 + 输入区工具平铺（2026-12-28）**。

  1. **模态挂载 effect 不再依赖 `onClose`**：`Modal` 原先依赖每次渲染都换引用的 `onClose`，App 每 3 秒会话
     轮询重渲染即重跑 effect 并把焦点抢回弹窗容器（设置页正在编辑的输入框被强制失焦，模型编辑弹窗最明显）。
     改为 `onCloseRef` 取最新回调，effect 只在挂载 / 卸载各跑一次。
  2. **输入区「⋯」二级菜单平铺**：会话模型 / 优化指令 / 压缩上下文三个 chip 直接排在工具栏，去掉「⋯」折叠
     入口；`.composer__row` 全宽度允许换行（窄屏不溢出）。

- **后台工具改名 + v3 一次性数据迁移 + 长任务一次等到终态（2026-12-28）**。

  1. **四个后台工具改名**：`run_background` → `background_run`、`wait_task` → `background_wait`、
     `get_task_output` → `background_output`、`kill_task` → `background_kill`。**不做运行时旧名兼容**
     （`normalize_fs_tool_name` 旧名移除，模型再写旧名会落到「未知工具」）；前端工具卡 META / 分流、
     hooks 别名、角色能力组、内置工具清单、描述与门禁测试全部同步新名。
  2. **上下文指令工程**（`tools/mod.rs` 描述 + `started_notice` + 超时回执）：长任务（构建 / 测试 / 下载）
     **一次等到终态**——`background_wait` 支持 `timeout_secs=0`（等到任务结束，上限为该任务剩余执行时限，
     最长 86400）或显式预计秒数（如 600–900）；明确禁止用默认 120 秒对同一 `task_id` 反复轮询
     （每重等一次 = 多一轮完整 LLM 请求）；超时后不要立刻重调，先看增长读数或 `background_output`，
     去做别的，或结束本轮等任务结束自动回注（空闲会话自动开新轮）。
  3. **数据库启动前一次性迁移（v2→v3，结构不变）**：`SCHEMA_VERSION = 3`，新步骤 `step_v2_to_v3` 重写
     历史 `messages.tool_name`、`messages.tool_calls`（`function.name`）、`run_events.payload`（结构化
     `tool`/`view` 字段，不动 `result`/`args` 自由文本）、`run_execs.tool`；旧名分隔符/大小写变体一并认，
     畸形 JSON 原样保留不阻断迁移。迁移前照常落 `premigrate` 快照，迁移后整库 `VACUUM` + `PRAGMA optimize`
     做库优化（失败只 warn，不阻断启动）。

- **界面专项：代码块对比度与语法高亮、交付卡折叠/检查项明细、输入区二级菜单、模型回答去头行、工具耗时按条独立（2026-12-27）**。

  1. **代码块不再融进卡片底色**：新增 `--code-bg` / `--code-border` 令牌（暗色边框 `#30363d` 一档），
     消息 Markdown 代码块、工具卡 `pre` / diff / 终端、交付卡 `code` 块、文件预览统一使用；
     三套主题下代码底与面卡、边框与面卡都可辨（`frontend/gates/contrast.test.mjs` ⑤）。
  2. **Shell / PowerShell 语法高亮**：新增 `frontend/src/text/highlight.ts`（纯函数词法切分：注释 / 字符串 /
     变量 / 关键字 / 数字 / 运算符），围栏代码块（`md.ts`）、命令卡命令行与交付卡 `code` 块上色；
     颜色全走 `--syn-*` 令牌，三套主题对 `--code-bg` 均达 WCAG AA（`contrast.test.mjs` ④；
     `gates/highlight.test.mjs` 守不丢字符 / HTML 转义 / 类名一致）。搜索卡折叠行右侧空白展示
     搜索关键词与命中计数（`searchSummary`，运行中显示「搜索中…」）；`read_file` 折叠行在路径后
     显示本次读取的行范围（`1-100` / `150-200` / `1-end`，`tool-title.ts::readRange`）。
  3. **列表呼吸感**：右栏卡片内边距 14→16、待办行加内边距与 `line-height: 1.55`；交付卡检查项行距与
     间距加大。
  4. **交付卡 `files` 智能折叠**：变更行数（`add + del`）< 5 的文件默认收起，按钮可展开 / 收起
     （全为小改动时不折）；判据 `report-plan.ts::foldFiles`（`gates/report-card.test.mjs`）。
  5. **交付卡 `checks` 可展开明细**：`finish_task` 的检查项支持可选 `detail`（完整日志 / 失败原因，
     `finish.rs::check_item` 原样保留、空白当没写）；前端 `✓`（绿）/ `✗`（红）带 `aria-expanded` 行，
     点开在同一处显示日志（`.report__checkdetail`）。交付结论状态徽章从展开区移到工具卡折叠状态行
     （`交付结果 [已完成] 4 块`），展开区不再重复「finish_task」原名与「已完成」徽章。
  6. **输入区主视图简化**：优化指令、压缩上下文、会话模型收进「⋯」二级菜单；主行只留输入框 / 附件 ＋ /
     发送·停止（运行中插入·排队照旧）。
  7. **模型回答不再画「头像 + coder + 时间」头行**：流式期每块都画、历史每轮只画一次，头行会跳来跳去
     并叠出两枚（操作者截图）；整块删除（`layout.test.mjs` ⑭ 守）。流式首字到达前的空 text 块也不再
     渲染空 `.md`（否则在 `.chat__column` 的 gap 里撑出一段空白条）。
  8. **同批多个工具各自计时**：每条工具的 `block_start`（`started_at_ms`）在它真正开始执行时才广播，
     完成即落库并广播自己的 `block_done`（含自己的 `elapsed_ms`）——快工具不再跟着同批最慢那条一起
     停表（`block_id.rs` 新护栏；工具图片仍统一追加在整批 tool 结果之后）。

- **界面：修排队条宽度 + 收敛「生成中」的进行中呈现（2026-12-27）**。

  1. **排队条不再撑满整个对话区**：`.queue` 原先没写列宽，「排队 N 条」那条比输入区宽出一大截；
     现在与输入区同宽同左边界（`max-width: calc(var(--column-w) - 56px)`）。
  2. **「生成中」不再挂在回复头行最右端**：那一行是时间戳的位置，单独一个状态词被自动边距推到整行最右；
     流式期改为消息列尾一行状态（脉动小点 + 「正在生成 / 正在思考 / 正在执行工具」），底部三个圆点占位删掉。
  3. **进行中的工具卡改用转圈指示**：原先那颗会呼吸的小圆点与「已完成」的实心点分不清。
  4. **「思考过程」折叠行改成满宽的低调条**，已耗时贴右端；进行中的思考卡耗时也贴右端。

- **后台任务：启动后不再引导「立刻 background_wait 干等」（2026-12-27）**。

  `background_run` 的成功回执写着「用 background_wait(task_id=…) 自动等待完成」、工具描述写着「启动后用
  background_wait(task_id) 等它」，模型据此每次启动后台任务就原地 `background_wait` 阻塞等待（默认一等等 120 秒，
  期间什么别的都不做）。口径改为：**发起后台任务后继续推进其它能做的工作，不主动 `background_wait` 阻塞等待；
  只有后续步骤确实依赖该任务的输出时才等**——没人在等时，任务结束宿主会自动把结果作为一条消息送进会话。
  等待超时的回执也写明「这是进展读数，不是失败」，超时后同样接着做别的事；撞上后台任务并发上限时同样
  不再叫人 `background_wait` 等着。`run_command` 描述里「长任务改用 background_run + background_wait」的搭配一并改掉。

- **对话与侧栏几处体验修正（2026-12-27）**。

  1. **命令卡折叠态显示「命令简介」**：`run_command` / `background_run` 的卡片标题改为优先取模型写的
     `description`（一句话说清这步在干什么），没写简介才回落到命令原文；完整命令行点开展开区仍逐字可见。
     判据收在 `frontend/src/features/chat/tool-title.ts`（`gates/tool-title.test.mjs` 把守）。
  2. **用户气泡底部不再多一截空白**：悬停才显形的「编辑」按钮（`.msg__tools`）改为绝对定位在气泡左侧，
     不再占流内高度（此前 `opacity: 0` 仍占约 27px，每个用户气泡底部恒留一条空条）。
  3. **修复「重复的思考显示」**：模型偶发只回一个空格级 `reasoning_content` 时，该思考块既没内容落库
     也不再被 `block_persisted` 认领，live 层会永远留着一条空「思考过程」胶囊，与历史行里的那条并排出现。
     后端落库声明改为按「思考块开过」判（`stream_round.rs::reasoning_block_emitted`），
     前端 live 过滤同时丢弃已结束的空白思考（`sse.ts::liveBlockVisible`，`gates/sse.test.mjs` ⑨）。
  4. **运行中「插入 / 停止」不再偶发失灵**：活跃 run 取 `session.active_run` 与 `live.runId` 二者其一，
     页面刚打开、SSE 尚未连上那半秒点「插入」不再报「当前没有运行中的任务」，「停止」也不再静默不动。
  5. **侧栏工作区标题行三个图标收进「⋯」菜单**：重命名工作区 / 置顶工作区 / 在此新建会话改为带文字说明的
     菜单项；已置顶的工作区在标题旁留一枚不可点的小星标记。
  6. **交付卡（`finish_task`）检查项改两列**：原来是 `16px / 1fr / max-content` 三列，读数是长串
     （如「13/13 文件全绿（…）」）时把标签列压成 1 字宽的竖排；现在标签与读数同格、各自换行
     （放得下时读数靠右，放不下时整条落到下一行）。

- **前后端功能全量接上：清空 routes 门禁 EXEMPT（2026-12-27）**。

  `frontend/gates/routes.test.mjs` 的 EXEMPT 从 25 条清到 0 条：84 条后端路由全部有真实前端调用点。

  1. **设置补全**：
     - 通用：提问超时 `ask_timeout_secs`、持久目标开关 / 默认轮次 / token 预算、全局技能目录（含系统文件夹浏览
       `POST /api/pick-workspace`）、局域网开关 / 口令复制 / 重新生成（`POST /api/auth/rotate`）。
     - 模型：用途绑定下拉（`llm_title_model` / `llm_polish_model`，展示实际生效 / 来源 / `problems`）、模型引用提示、
       「自动同步」面板（同步间隔、已同步 / 已忽略、与上游不一致字段对照与「按上游 / 全部按上游」、
       「同步本机网关」`POST /api/models/discover-local`、「全部恢复」忽略项）。
     - 角色：正文预览（`GET /api/agents/:id/body`）、导出（`GET /api/agents/:id/export`）、外部角色删除
       （`DELETE /api/agents/:id`）、导入 Zoo-Code YAML（`POST /api/agents/import`）。
     - 能力：技能清单（`GET /api/skills`，含两层目录与是否存在）、动态工具注册 / 注销（`POST/DELETE /api/tools`）。
     - 新增「提示词」分区：`GET /api/prompt` 的 system 全文、首段上下文、身份 / 模型来源与失效绑定提示。
     - 扩展：MCP 请求按当前会话 `cwd` 解析项目级配置（修此前不带 `cwd` 看不到 `.coder/mcp.json` 的缺口）；
       插件支持「重新加载全部」、添加 / 编辑（名称、URL、启用、变量，`POST /api/plugins/servers`）与删除
       （`DELETE /api/plugins/servers/:name`）。
     - 运行：新增「任务历史」（`GET /api/runs`，按会话 / 状态过滤，活跃可取消、终态可重试、点击打开会话）与
       「后台任务」全量列表（`GET /api/tasks`，输出尾部与终止）；常驻任务等原有读数不变。
     - 定时：支持编辑已有排期（`PATCH /api/schedules/:id`），回填间隔 / cron 控件或走高级框。
  2. **会话与对话补全**：
     - 大文本粘贴落盘（`POST /api/paste`）：`Composer` 对超阈值文本落盘并在光标处插入 `@相对路径 `；
     - 手动压缩先调 `GET /api/sessions/:id/compact` 预览（有活跃任务直接提示，显示估算 token / 消息数）；
     - 检查点卡「加载更早的消息」：`useMessagesFull` 按需拉 `include_superseded=true`，按 `superseded_by`
       分批插入所属检查点之前（嵌套递归去重、失败可重试、加载后滚动到分界卡）；`api.messages` 恒显式传
       `include_superseded`（默认 false 只看可见集）；
     - 目标条支持暂停 / 恢复 / 清除（`DELETE /api/sessions/:id/goal`），显示 tokens / 耗时；
     - 排队条支持行内编辑（`PATCH /api/sessions/:id/queue/:qid`）与「立刻插入当前任务」；
     - 结论卡 `files` 的 `path:line` 可点开文件预览（`GET /api/file`，`FilePeek.tsx`：目标行高亮、复制路径/内容、重试）；
     - 顶栏标题 `↻` 重新生成（`POST /api/sessions/:id/title`）；侧栏工作区分组头 ✎ 重命名别名
       （`GET /api/workspaces/names`、`POST /api/workspaces/rename`）；
     - 会话列表「显示更早的会话」（`GET /api/sessions?limit=` 撑大窗口）；
     - 活跃 run 查询 / run 状态查询接入：`useRun` 订阅前与回到前台时用 `GET /api/runs/:id/status` 校正终态，
       无活跃 run 时用 `GET /api/sessions/:id/active-run` 探测恢复订阅；前台 / 在线事件同时重拉消息、会话、目标、队列；
     - `/` 补全合并技能与命令（技能在前、同名技能优先去重）。
  3. **结构与契约**：新增 `api/types.extra.ts`（补全 DTO）与 `styles/z-extra.css`；`SettingsPatch` 改为显式可写字段；
     `.coder/memory` 中前端总览 / 前端实现要点 / 模型配置与用途绑定 / 角色与模式 / 命令与提问 / 配置与装配已同步；
     `docs/CONFIGURATION.md` 清掉已过时的「当前前端未提供 / 未接入」段落；侧栏按参考图重写（见上一条）。

- **侧栏按新参考图重写（2026-12-27）**。

  - 顶栏改为「侧栏收起 / 后退 / 前进 / 菜单（设置）」，导航列出「新的任务 / 自动化 / 搜索」；
    「自动化」打开设置弹窗的定时分区，「搜索」按需展开过滤框，宽屏收起侧栏后由主栏顶栏同一图标展开。
  - 工作区统一收在「工作区」标题下（文件夹图标 + 名称，置顶工作区排最前），会话行只在运行/提问时显示
    状态点；悬停/聚焦出现六点菜单（`重命名` / 二次确认的 `永久删除`，均走已有接口），替换原行尾 ✕。
  - 参考图中的云端切换与批量操作 / 归档 / 标记未读 / 置顶会话等项在 coder 没有后端能力，未添加。
  - 无头 Edge 截图核对：暗色 / 浅色 / 选中态 / 会话菜单 / 收起态 / 390×844 抽屉；门禁 `layout` / `code` /
    `tokens` 通过（`routes` 的失败来自工作区里另一处未提交改动新增的调用点，与本次无关）。

- **思考中卡片与进行中工具卡的实时时间计数（2026-12-27）**。

  1. **进行中的思考是一张卡片**：新增 `frontend/src/features/chat/ReasonCard.tsx`。流式期
     （`reasoning` 块 `done=false`）不再渲染「胶囊 + 外置盒子」，而是一张卡片：头部「思考中 · 12.3s」，
     正文最高 4 行（`max-height: calc(1.6em * 4)`），新内容进来时自动滚到最新一行（用户手动往上翻
     就停，翻回底部恢复跟随）；完成后落回可折叠的「思考过程」胶囊（历史行保持不变）。
  2. **计时起点由服务端给**：`block_start.data.started_at_ms`（Unix 毫秒，新增 `clock::unix_millis`）
     随思考块与工具块下发（同一批工具调用共享「块出现时刻」），前端 `sse.ts` 归约成 `startedAtMs`
     （缺失 / `0` 一律 undefined，不拿客户端挂载时刻冒充起点——F5 重放后依然准确）。
  3. **进行中的工具卡显示实时计时**：新增 `features/chat/Elapsed.tsx`，`ToolCard` 在 `running` 时每
     100ms 刷新读数（`0.8s` → `12.4s` → `1m30s`），完成后换回服务端 `elapsed_ms`。
  4. 测试：`frontend/gates/sse.test.mjs` 新增 ⑧（`started_at_ms` → `startedAtMs`；0/缺失为 undefined；
     反向对照：去掉解析即红）；`platform/clock/tests.rs` 新增 `unix_millis_是当前毫秒级时间`
     （反向对照：改成 `.as_secs()` 即红）。

- **模型弹窗按参考图重做（2026-12-27）**。

  - 详情卡与 chip 的文案统一为「思考等级」；详情卡标题行直接显示当前等级徽章（如「思考等级 [低]」），
    底部只保留「跟随默认」按钮；chip 改为 `⚡ 模型名 思考 <等级> ▾` 并放宽 max-width 使等级不被截断。
  - chip 移到输入区右侧（发送按钮旁）：`⚡ 模型名 思考 <等级> ▾`。
  - 弹层改为：分段标签「默认（`source=local_gateway`）/ 自定义（手工）」→ 紧凑单行列表（「跟随默认」在默认标签首行、
    当前项 accent 淡底高亮、行尾「默认 / ✓」）→ 底栏「⚙ 模型管理」直接打开设置→模型（自定义事件 `coder:open-settings`）。
  - 悬停/聚焦模型行在弹层左侧弹出详情卡：名称、提供商 `OpenAI Compatible · host`、思考强度圆点滑轨
    （最小↔最大、当前项放大发、底部等级文字、有会话覆盖时出现「跟随默认」清除）；卡片按视口夹住不越界，窄屏隐藏。
  - 思考强度仍写会话级覆盖（`POST /api/sessions/:id/thinking`）；未覆盖时依次取模型级与全局默认。
   参考图顶部的「错峰折扣倒计时」无后端数据，不伪造、未实现。

- **会话级思考强度切换（模型弹窗）与前一轮 UI 一同上线（2026-12-27）**。

  1. 新增**会话级思考等级覆盖**：设置键 `session_thinking`（`{会话 id → 等级}`，与 `session_models` 同形式）、
     端点 `POST /api/sessions/:id/thinking`（空串 = 清除；未知等级 400）、会话 DTO 带 `thinking_level`。
     生效链改为 **会话级 → 模型级 → 全局默认 → 不发送**（`thinking_plan_for` 加 `session_id`）。
     删除会话 / 队友回收 / 定时任务收回空会话 / 启动维护四路都清理残留。
  2. 输入区模型切换弹窗新增「思考强度」滑轨（圆点选等级，当前项放大发；有会话覆盖时出现
     「跟随默认」清除）；chip 显示 `⚡ 模型名 · 思考强度 ▾`。模型行加模型级「思考 <等级>」徽标。
  3. 测试：`全局默认思考等级只在模型未单独指定时生效` 补会话覆盖/隔离/清除断言；新增
     端点级 `会话思考等级可设可清且列表dto回显`。

- **模型思考配置 UI 与模型切换弹窗重做（2026-12-27）**。

  1. **编辑模型弹窗新增「思考配置（可选）」**（`ModelForm.tsx`）：思考等级（空 = 跟随全局默认）、
     思考参数格式（`auto` 等）、`reasoning_effort` 发送策略（`auto`/`on`/`off`）、
     支持的思考等级 `thinking_map`（文本，如 `off=none,low,high,max`，留空 = 默认 `off..high`）；
     可选项取自 `/api/settings` 的 `thinking.{levels,formats,effort_modes}`，前端不硬编码等级表；
     模型在 `thinking.degraded` 里时显示降级提示。`types.ts` 补 `ModelCfg.thinking_map/thinking_format/effort_mode`
     与 `ThinkingOptions`。
  2. **设置 → 模型**：顶部新增「全局默认思考等级」下拉（写 `thinking_level`）；列表行加
     `思考 <等级>` 与「思考降级」徽标。
  3. **输入区模型切换弹窗重做**（`ModelMenu.tsx` + `composer.css`）：头部标题/提示/关闭 → 搜索框
     （名称/上游 id，带 `N/总数` 计数）→ 可滚列表（「跟随默认」显示全局默认；每行两行文案：名称、
     上游 id · 窗口，右侧默认/视觉/思考降级徽标，当前项 accent 侧条 + ✓，打开自动滚到当前项）→
     底栏当前会话模型；Esc / 点外部关闭，打开聚焦搜索框；chip 加状态点与 ▾。
  4. 修 `put_settings` 保存时清理思考降级记忆用错键：降级按上游 model id 记，保存时只清了显示名；
     现在 `name` 与 `model` 两个都清。

- **模型发现同步本机网关新 `/v1/models` 格式（2026-12-27）**。

  本机网关（3099）把模型元数据提到顶层：`max_input_tokens` / `max_output_tokens`（LiteLLM 别名）、
  `supports_vision` / `supports_reasoning` / `supports_function_calling` / `structured_output`、
  `thinking_levels` + `thinking_level_map`（思考等级清单与映射，同值副本在 `manifold.thinking_level_map`）、
  `pricing` / `default_parameters` / `description` / `family` / `knowledge` / `release_date`。

  1. `settings::discovery::parse_discovery` 读数链补上两个 LiteLLM 别名（上下文 / 输出）；图片能力优先读
     `supports_vision`，缺它才退回 `architecture.input_modalities`。
  2. 新增 `thinking_map_spec`：把 `thinking_levels`（白名单）+ `thinking_level_map`（等级 → 上游 effort，
     `null` 隐藏）转成 `ModelCfg.thinking_map`（如 `off=none,low,high,max`；与等级名相同的值省略 `=值`）；
     缺清单时按 pi 语义从映射推（缺键 → 默认 `off..high`）。两处都没有 → 留空（未声明 = 默认集合）。
     它属于生效字段：只在**新增条目**时采用上游值，已有条目由「只补不覆盖」保留用户设置。
  3. 测试新增新版夹具 `NEW_SHAPE` 与 3 条用例（别名/能力位/思考等级、缺清单时从映射推导与
     `manifold` 兜底、`supports_vision` 优先于 `architecture`）；文档 `docs/CONFIGURATION.md` 同步字段位置。
- **前端四项交互改进：工具卡结构化、工具区间距压缩、思考过程限高滚动、网页内工作区弹窗（2026-12-27）**。

  1. **工具卡不再 dump JSON**：新增纯函数 `frontend/src/features/chat/tool-result.ts` 解析后端统一信封
     `{ok, output, error, duration_ms, exit_code, stored, …}`；`ToolCard` 按工具类型渲染可读结构：
     终端类 = `$ 命令` 块 + 输出块（失败标红并显示退出码，耗时取信封 `duration_ms`）；`search_code` 按文件
     分组列出命中与行号；`read_file` / `list_dir` / `todo_write` / `ask_user_question` / `use_skill`
     各有视图；MCP / 插件等未知工具显示 `output` 文本或「键: 值」参数行。去掉原先用当前时间冒充的
     `tool__raw` 时间读数。新增门禁 `frontend/gates/tool-result.test.mjs`（7 条断言）。
  2. **压缩工具区空白**：live 里连续的 tool 块合并进同一个 `.activity`（与历史 ToolGroup 同构，用
     `.tool + .tool` 细线分隔）；`.chat__column` 间距 24px → 14px，思考过程胶囊不再叠加 10px 外边距。
  3. **思考过程最高 4 行**：`.reason__body` 改为 `max-height: calc(1.6em * 4 + 26px)`（4 行文字 + 内边距/边框），
     超出在块内滚动；历史与 live 共用同一 class。
  4. **侧栏工作区**：`＋ 新建会话` 改为网页内弹窗选工作区（已知工作区快捷列表 + `GET /api/dirs` 目录浏览 +
     `POST /api/new-workspace` 新建空工作区），不再调用 `POST /api/pick-workspace` 打开系统文件夹选择框；
     工作区分组头可置顶/取消置顶（`/api/pins`、`/api/pins/toggle`），置顶工作区排在最前、无会话也常驻，
     并可在分组头直接 `＋` 新建会话；删除会话仍为两次点击确认。`routes.test.mjs` 的 EXEMPT 同步：
     加入 `POST /api/pick-workspace`，移除 `dirs` / `pins` / `pins/toggle` / `new-workspace` 四条。

- **前端 UI 实测验收与修复：窄屏溢出 / 抽屉空白 / 浮层菜单被裁（2026-12-26）**。

  用隔离实例（独立 `CODER_DATA_DIR` / `CODER_PORT` + `llm-mock-server`）在真 Chromium 里按
  1568×900 / 390×844 逐屏截图与点击验收，修掉 5 类可见问题：

  1. **模型 / @ 补全菜单改为向上展开**：原先 `top:16px` 压在输入框上，条目多时被窗口底边裁掉；
     现从输入区底部向上弹出并限高 `min(320px, 45vh)`。
  2. **窄屏横向溢出**：主栏 / 对话区 / 视口补 `grid-template-columns: minmax(0,1fr)`；窄屏收紧
     输入区工具栏（390px 实测页面宽从 417px 回到 0 溢出，发送按钮不再被裁）。
  3. **窄屏抽屉空白**：`App` 不再把 `.rail` 再套一层（内层被窄屏 `.rail{display:none}` 隐藏）；
     `Sidebar` 自己切换 `rail--open`，抽屉里的会话列表与搜索恢复可见可点。
  4. **Markdown 任务列表**：`- [ ]` / `- [x]` 渲染为 ☐ / ☑（原先 `<input>` 被 DOMPurify 净化掉，
     已完成与未完成长得一样）；围栏代码块内的示例不动。
  5. **交付结果卡默认展开**（`finish_task` 是交付物本身，不再藏在一次点击后）；轮次「N 次调用」
     从用户气泡上方移到气泡之后。

  门禁 `frontend/gates/layout.test.mjs` 增 ⑨⑩⑪ 三条回归（已做反向对照）；`vite.config.ts` 的
  `/api` 代理目标支持 `CODER_API_TARGET`，方便 dev server 指向隔离测试实例。

- **第四轮并发审查：流式兼容、子代理自愈、巡检可观测与路由门禁收紧（2026-12-26）**。

  1. **LLM 流式**：非 SSE 兼容路径保留内嵌错误分类（Overflow/Auth/RateLimit/Server 与网关错误页），
     不再降级为 Incomplete；流空闲超时只由 data 事件刷新（keep-alive 注释帧不再重置计时）。
  2. **子代理**：`request_teammate` 启动失败/绑定失败收回空子会话并清理绑定；`on_child_finished`
     先读结论再认领交付，读库失败不认领、交维护轮重试；`run_dispatch` 读任务失败做有界退避重试。
  3. **平台/巡检**：git 子进程输出改为流式有界读取（超 4 MiB 立即杀进程收尾）；热重载后台任务
     panic 计入常驻读数的 `panics`/`last_panic`（含位置）；同一失败原因的常驻失败日志节流。
  4. **前端 routes 门禁收紧**：按 HTTP 方法匹配、只认被 UI/state 真实调用的包装（死包装不再算
     覆盖）、注释里的路径不算调用点；EXEMPT 更新到 28 条并新增「豁免不得遮蔽活调用」判据。
  5. **文档口径校正**：system 工具轮重渲染规则、SettingsPut 14 字段、内置入口角色 10 个、
     `/` 补全只列命令、`build.ps1` 无 `-Rerun/-AllowDirty`、删除 `npm run test:e2e` 与失效文件引用等。

- **第三轮并发审查：工具层数据安全、取消回收与等待竞态（2026-12-26）**。

  1. **编辑/写入不丢数据**：`edit_file` 缺 `newText`/`new_string` 报错而不是默认空串删原文；
     `files[]` 同一路径（含 `./` 变体）拒绝重复；UTF-16/32 文件按解码文本识别并保留 CRLF；
     写入符号链接时写最终目标、不替换链接本身；`fuzzy=aggressive` 改单遍增量偏移映射避免 O(n²)。
  2. **工具正确性**：`search_code` 在 `case_sensitive=true` 时按原串去重（不再合并 `Error`/`error`）；
     `start_line` 续读提示改为 `shown_lines+1`；`read_file` 整条同步 IO 进阻塞线程池；PowerShell
     流解码器结束时保留非法字节后的合法尾部；`mdtable` 默认模式不再改掉代码段首尾空格；AHK stderr
     尾部按字符边界截取不 panic。
  3. **取消与后台任务**：同步 `run_command` 取消时回收整个进程树（Windows Job / Unix Drop 守卫），
     超时杀树失败如实写入回执；Unix 组杀成功后不再补杀单 pid；`background_wait` 自行处理取消并先注销
     waiter 再 settle，防止终态交付丢失。
  4. **维护与平台**：MCP server 名含 `__` 拒绝加载（避免 `mcp__<server>__<tool>` 歧义）；
     `maintain_storage` 把 `quick_check()==false` 记为失败项；空闲页占比按增量回收后页数计算；
     常驻任务 panic 读数带位置；`skill_inject` 序列化失败补发 Error 事件。

- **第二轮并发审查：补齐 SSE 实时补齐、安全边界与状态码分流（2026-12-26）**。

  1. **任务事件流**：迟到订阅（连接时 run 尚未在 manager 里）拿到订阅后立刻回 DB 补齐订阅前
     事件；客户端断开后后台任务立即退出；本轮已重放终态摘要时不再重复发第二条终态帧。
  2. **LLM 错误分类**：400 的溢出/限流判定改用未加状态前缀的脱敏正文——`Throttling Error:` /
     `Service Unavailable:` + `too many tokens` 不再被误判成溢出而触发压缩/落库硬裁剪。
  3. **安全边界**：角色 `fileRegex` 词法消解 `.`/`..` 并按分量校验工作区前缀；`PreToolUse` 改写
     参数后重过角色/工作区校验；hook 占位符在目录值含 shell 元字符时改用安全变量引用；插件组件
     路径拒绝 `./` 前缀下的绝对路径；system 模板 XML 属性值统一转义；`run_inputs`/`finish_run`
     补写路径纳入 token 遮蔽（上一批）；禁用 MCP/插件即使显式重连也不建立连接、工具不下发；
     插件请求非 ASCII cwd 不再构造非法请求头（改从 body 读取）。
  4. **状态码与可观测**：`/api/agents`、`/api/commands` 传不存在会话回 404、读库失败回 500；
     回退拒绝数据库里有活跃 run 的会话；取消任务时暂停目标失败如实回 500；优化指令 panic 与
     手动压缩预览读库失败归为服务端故障（500，不回显内部措辞）；插件 `enabledPlugins` 文件损坏时
     未提及插件按禁用处理并留痕；`Stop` 事件同样遵守 `onFailure=block`。

- **修复前后端契约漂移与多处静默失败，强化数据安全与恢复语义（2026-12-26）**。

  1. **前端按后端真实契约读数据**：`@` 文件候选按裸字符串数组解析（此前恒为空且不提示读取失败）；
     右栏 Git 面板按 `ok/repo/counts/files` 渲染（此前永显示「工作区干净」）；压缩回执按
     `compacted/dropped_count/reason` 分流（失败不再报成功）；目标条读 `turns_used` 并识别
     `complete` 状态；大图改为分块 base64（避免栈溢出静默丢图）；修复 `@` 候选插入重复拼接；编辑消息
     `rewind` 成功后即使新提交失败也重拉历史；`goal_updated` 事件即时刷新目标条。
  2. **待生效插入与 live 块不丢内容**：历史末尾渲染 `/messages` 的 `pending_inputs`（「待生效」虚线气泡、
     不可编辑）；实时 `block_persisted` 要等历史重拉跨过该 `messages.id` 才摘掉 live 副本（重拉失败时
     内容继续可见）；订阅起点快照仍直接由历史承载。
  3. **破坏性/安全路径收紧**：删除正在运行的队友时读库失败拒绝删除（不再按空闲强删）；`finish_run` 补写
     未消费输入与 `run_inputs` 落库都做 token 遮蔽；角色 `fileRegex` 先词法消解 `.`/`..` 并按分量校验
     工作区前缀（堵掉 `docs/../secret.md` 绕过）；`PreToolUse` hook 改写参数后重新过角色/工作区校验；
     `finish_run` 重试不再覆盖已落库的终态；`git` 仅把 stderr 明确「非仓库」判为 `repo:false`，权限/损坏
     类失败如实回 `ok:false`。
  4. **状态与恢复口径**：先绑定监听端口，再恢复未完成任务与拉起常驻任务（端口被占的连续重启不再累计恢复
     次数把任务转成 `interrupted`）；重试成功后清掉旧的重试错误类别（后续无关失败不再把目标误迁
     `usage_limited`）；定时任务修改工作目录后重建专属会话；`goal_enabled` 关闭时执行期 `create_goal`
     也拒绝；日志跨天轮转/重开打不开文件时如实报降级；新建会话绑定角色读库失败不再永久钉成内置默认。

- **修复降级读数与错误态静默，新增生命周期钩子观测面板（2026-12-24）**。

  1. **`/api/health` 降级快照不再被前端丢弃**：后端降级时返回 503 + 完整快照，前端以前按普通非 2xx
     抛错并丢掉响应体，导致设置 → 运行一直转圈、右栏误报读不到运行时。现在该 503 按读数解析，设置 →
     运行与右栏显示「已降级」、`degraded_because` 原因码及 MCP / 插件失败明细；500 / 504 与其他端点的
     503 仍按错误处理。
  2. **设置 → 扩展新增「生命周期钩子 / Hooks」只读观测面板**：展示当前会话工作区的 hook 开关、各事件
     装配、配置来源、停用 / 未生效项与插件状态（未打开会话时按服务端工作目录降级并显示提示），数据来自
     `GET /api/hooks`。
  3. **切会话不再串用上一会话读数**：消息、排队、目标、用量在切换会话后立即作废旧读数，不再短暂或
     永久显示上一会话的内容。
  4. **读取失败不再伪装成空态或未开启**：消息、排队、目标、用量、右栏各卡片与设置页各分区读取失败时
     显示错误原因和「重新读取」；hook 来源读取失败与不支持项照实列出；goal 命令与工具读库失败不再说成
     「没有目标」；本机模型发现读取默认模型失败改为报错，不再回空 `active`。
  5. **写操作失败可见**：重命名会话、重试任务、撤销排队、切换模型等失败会显示错误提示，不再静默。
  6. **其他**：修复基线测试在并行执行时的随机失败（工具输出落盘测试互相干扰，不再依赖测试专用环境变量）。

- **前端补齐可观测与控制面，并把定时任务改成「计划任务」式控件（2026-12-14，第三轮）**。

  1. **修正与后端 DTO 的漂移（都是静默错）**：定时任务列表按 `instruction` / `cron` / `next_run`
     读，而后端叫 `title` / `prompt` / `spec` / `next_run_at`（Unix 秒）——整块只剩空白行；队友按
     `id` 读，而后端给 `session_id`——点击毫无反应；MCP/插件把 `tools` 当成数字（实际是工具名数组）、
     把不存在的 `connected` 当在线判据；待办多一个后端没有的 `text` 回退。全部按真实字段重写。
  2. **新增 `contract` 门禁**（第 6 道）：每张 TS 类型钉到一个后端符号（struct 的 `pub` 字段或那个
     函数的 `json!` 键），TS 声明 ⊆ 后端键；锚点找不到当场报“判据已失联”。反向对照：把
     `next_run_at` 改成 `next_run` → 红；把锚点改坏 → 红；还原 → 绿。
  3. **设置新增「能力」分区**：工具清单（按服务端 `group` 分组、标 `dynamic`）与规则清单
     （`apply` / `layer` / `globs` / 字节数 / 正文预览），带过滤框。
  4. **右栅新增「后台任务」块**：`GET /api/tasks` 轮询运行中的命令，逐条可终止
     （`POST /api/tasks/:id/cancel`），并如实声明“只含本次进程启动以来的任务”。
  5. **定时任务改为计划任务式控件**：**间隔**（每 N 分钟/小时）与**定时**（多个 `HH:MM` +
     周一…周日多选），生成 cron 的映射只有一份（`lib/schedule-draft.ts`，第 7 道门禁
     `schedule` 直接 import 它跑 10 组用例）。多个时间点“分”不同时按 cron 语义展开成笛卡尔积，
     界面把展开后的每个时刻明写出来并提示——不静默多跑。
  6. **设置弹窗带会话**（`/settings?s=<id>`）：能力清单、角色选用（可切当前会话，已开始的会话
     如实显示“已锁定”）、定时任务表单的默认工作目录都需要它；丢掉会话会出现“同一个人看到
     两份能力”。
  7. **Settings 拆分**：`ui/settings/` 下一个分区一个文件（`Settings.tsx` 只剩外壳与导航）。
  8. **验收**：`tsc --noEmit` 干净；`npm test` 7/7 门禁全绿；`npm run build` 通过；真实 Chrome
     三档（1568×900 / 1400×860 浅色 / 390×844）逐页截图；并在界面上**真建、真改、真删**了两条
     计划任务（cron 与 interval 各一），后端确认 `spec` 分别为 `0 10,12,15 * * 1,2,3,4,5` 与
     `600`，删完回到 0 条；另真发了一条任务（「只回收到」）确认 SSE 流式 → 落库重拉 → 回 idle。

  已知缺口（`routes` 门禁的 EXEMPT 里逐条写了理由，现共 18 条）：角色导入/导出/正文预览/删除、
  工作区别名、插件卸载与整体重载、本机模型发现、粘贴落盘通道、工具注册表写入、全局 run/任务列表、
  `/api/dirs` 单目录浏览；定时任务暂不支持编辑已有排期。

- **前端从零重写（2026-12-14，第二轮）**：上一轮只换了皮（令牌与 CSS），这一轮把
  `frontend/src` 与 `frontend/gates` **整份删除重建**，回滚点是 git tag `pre-frontend-rewrite`
  （= f153439）。产物从 CSS 90KB / 业务 JS 238KB 降到 **30KB / 62KB**。

  1. **新结构**：`src/lib/`（api / live / rows / hooks / fmt / md / store / types）+
     `src/ui/`（kit / Sidebar / Chat / Message / ToolCard / Composer / Aside / Settings）+
     `src/App.tsx` + `src/styles/`（tokens + 6 片）。依赖方向由 `code` 门禁把守。
  2. **自写数据层**：删掉 `@tanstack/react-query` 与 `zustand`——只剩 20 行 `usePoll` 与
     `useSyncExternalStore` 的小 store。SSE 归约 `applyEvent` 是纯函数；「哪一块已是历史」
     只信 `block_persisted` 事件，不比对正文（比对猜错就是同一段内容出现两遍）。
  3. **界面语言换成对话应用**：sans 15px 正文（mono 只给代码 / 路径 / 行号）、用户消息右对齐
     气泡、轮首「头像 + 名字 + N 次调用」、工具卡是「图标 + 动词 + 路径 + 读数 + 状态点」的一行卡、
     浮起的圆角输入卡 + 圆形发送键、三套主题（深色 / 浅色 / 夜间）各自定档。
  4. **门禁整份重写**（5 个 node 脚本，约 0.3s，不引测试框架）：`tokens`（颜色只许来自令牌）、
     `contrast`（文字 × 表面逐对 AA、diff 与气泡可辨）、`routes`（前端每个 `/api` 必须在
     `routes/table.rs` 里；反向每条后端路由要有调用点或写进带理由的 EXEMPT）、`layout`
     （侧栏栅格行数、视口/输入区分段、模态 Esc/aria、窄屏抽屉、字号与圆角阶梯、气泡形态）、
     `code`（单文件 ≤700 行、依赖方向、无 `console.log` / `any`）。
  5. **验收**：`tsc --noEmit` 干净；`npm test` 5/5 门禁全绿；`npm run build` 通过；真实 Chrome
     截图三档（1568×900 / 1400×860 浅色 / 390×844）；并在界面上**真发了一条任务**（「只回收到」），
     确认 SSE 流式 → 落库重拉 → 运行态回 idle 全链路可用。

  已知缺口（`routes` 门禁的 EXEMPT 里逐条写了理由，共 23 条）：角色导入/导出/删除、工具清单页、
  排期新建与预览、工作区别名、插件卸载、本机模型发现、粘贴落盘通道——这些当前没有界面入口。

- **升级：补齐 Zoo-Code 模式语义，并纳入整套角色（2026-12-14）**。角色系统从「能读 YAML」
  推进到「按 Zoo-Code 的真实语义执行」：

  1. **`code` 成为独立内置模式**（Senior Software Engineer，正文来自 工作区外 Zoo-Code 参考目录的 code.yaml），
     不再作为 `coder` 的解析别名。默认 `coder` 仍是通用工程执行者；`code` 专注生产级代码实现。
     这样用户整套角色里的 `code.yaml` 既能在清单里按 `code` 选中，也不会出现「别名挡住导入」。
  2. **新增 `ask` 内置模式**（Zoo-Code 默认模式之一）：只读问答，能读文件 / 调用只读 MCP /
     提问，但没有 `edit` 与 `command`；作为队友派发时没有提问通道，因此 `dispatchable: false`。
  3. **显式空 `groups` = 没有工作区工具**。旧实现把 `groups: []` 当成「不限制」，与 Zoo-Code
     编排者的语义相反；现在用 `groups_declared` 区分「键没写（旧角色兼容，不限制）」与
     「显式空集（只保留结单 / 待办 / 队友等宿主内在工具）」。
  4. **实现 `allowedMcpServers`**：缺键 = 全部，`[]` = 一个都不允许，列表 = 按 server 精确放行。
     它同时作用于工具下发、`<capabilities>` 的 MCP 段、执行期调用与 `mcp_reconnect` 的目标；
     插件工具不受影响。拒绝文案会点名 `allowedMcpServers`，不会误报成「缺少 mcp 组」。
  5. **保留 `description` 与未知组边界**：YAML 的 `description` 不再被 `whenToUse` 的首行覆盖；
     `browser` 作为 Zoo-Code 废弃组静默剔除，其它未知组直接拒绝，避免静默放宽权限。
  6. 设置页角色行新增「无工作区工具」「MCP: … / 无 MCP」徽标；`/api/agents` 与
     `/api/agents/:id/body` 新增 `groups_declared` / `allowed_mcp_servers` 字段。
  7. 导出会保留 `description` / `allowedMcpServers` / 空 `groups`；导入 → 导出 → 再导入
     不会把「无工具」变成「不限制」。

  护栏：`roles::tests::显式空groups只保留宿主内在工具`、
  `roles::tests::allowed_mcp_servers按server精确过滤`、
  `roles::manage::tests::空groups与空mcp列表往返不丢失`、
  `agent::tests::角色能力组进入工具下发集合`（含 `code` / `ask` 两个新模式）。

- **新增：角色文件可以导入、导出、删除（设置 → 角色）**。以前只能把 `.md` / `.yaml` 手动
  丢进 `<数据目录>/Agents/`，界面看不到格式，也无法把内置模式复制出来改。现在：

  1. **导入**：把 Zoo-Code 导出的 `customModes` YAML 粘进设置页，一个文件可含多个模式；
     每个模式写成独立的 `Agents/<slug>.yaml`。先整批校验再落盘：撞内置 id、保留别名
     （`prompt-engineer`；当时 `code` 也在此列，2026-12-14 已拆成独立内置模式）、
     同名文件已存在都会整批拒绝（同名覆盖需显式勾选）；
     中途写盘失败会把已写文件恢复原字节，不留半成品。
  2. **导出**：任意角色（含内置）都能导出为单模式 YAML，文件名为 `<id>.yaml`。
     `roleDefinition` / `whenToUse` / `customInstructions` 会拆回三段，再导入不会多出两层标题。
  3. **删除**：只删外部角色；内置角色返回 403。删除是设置页两段式确认，手写的多模式
     YAML 不会被界面拆分改写（提示直接编辑文件）。
  4. **保留别名不可占用**：`prompt-engineer`（以及当时的 `code`）只能作为解析别名，
     手写角色文件用它们会被跳过并告警；否则清单里会出现一个点选后落到别的 id 的幽灵行。

  接口：`POST /api/agents/import`、`GET /api/agents/:id/export`、`DELETE /api/agents/:id`。
  文档见 `docs/CONFIGURATION.md` §2.9。

- **新增：Zoo-Code `fileRegex` 受限编辑组**。真实 Zoo-Code 模式里的
  `groups: [- - edit, fileRegex: \.md$]` 以前会被解析器当成未知项，模型静默失去 `edit`。
  现在受限组保留为 `edit` 的路径级限制：装配期仍下发写工具，执行期按会话 cwd 相对路径匹配，
  不匹配就拒绝（拒绝文案带正则与 `description`）。导入先编译正则，非法正则整批拒绝；
  导出会写回 `- - edit` + `fileRegex`，往返不丢限制。设置页角色行显示「编辑受限」徽标。
  **边界**：它只约束编辑工具；同一个模式若还给了 `command`，仍可经 shell 写任意文件，
  需要硬隔离时不要同时给 `command`。

- **新增：Zoo-Code 模式池与能力组（角色系统升级）**。内置角色从 5 个扩到 10 个：新增
  `debug`（调试专家）、`full-auto`（Full-Auto 交付）、`python`、`ahk`、`system-prompt-for-engineers`
  （系统提示词工程师）；`architect` 从「派发专用」改为可在新建会话里直接选。当时 `code` 是 `coder`
  的解析层别名（2026-12-14 已拆成独立内置模式，见顶部条目），按 Zoo-Code 导出的模式文件可以直接派发。

  角色文件现在能吃两种载体：一份 `.md`（文件名即 id），或 Zoo-Code 的 `customModes`
  YAML（`*.yaml` / `*.yml`，一个文件可含多个 `slug`）。`roleDefinition` / `whenToUse` /
  `customInstructions` 分别落成身份正文、「何时使用」与「工作准则」；`groups` 落成能力组。

  **能力组是硬限制，不只是展示**：`read` / `edit` / `command` / `mcp` 在工具装配期裁剪、
  执行期再拒一次。`reviewer` 与 `researcher` 没有 `edit`，因此拿不到 `write_file` /
  `edit_file`；`finish_task` / `todo_write` / 目标 / 队友这些宿主内在工具永不裁剪，
  提问由 `ask` 组单独管，只读角色仍能结单。设置页角色行会显示能力组徽标，悬停显示完整 `when_to_use`。

  接口同步：`GET /api/agents` 每行新增 `when_to_use` / `groups` / `dispatchable`；
  `GET /api/agents/:id/body` 也带 `when_to_use` / `groups`。文档见
  `docs/CONFIGURATION.md` §2.9 与 `docs/DESIGN-system-instruction.md` §7.2。

  **提问也进了能力组**：`ask` 是 `groups` 的第五项（本仓扩展，Zoo-Code 只有四组）。
  `architect` / `debug` / `full-auto` / `python` / `ahk` / `system-prompt-for-engineers`
  的正文都写了「绝对自包含、禁止提问」，所以工具集不再给它们 `ask_user_question`；
  `coder` 与 `orchestrator` 保留。导入的 `customModes` 默认没有 `ask`，要提问就显式加。

- **新增：全局默认思考等级（设置 → 模型 → 思考默认值）**。此前思考等级只能逐模型手填，
  而模型库通常由「发现本机网关」一次导入几十条、每条都是空串——于是请求体里
  **一个思考字段都没有发出**，界面上完全看不出异常（实测：本机 42 条全空）。

  现在「模型」分区顶部多一项默认思考等级：对**没有单独指定等级**的模型生效，模型行里的
  等级非空时覆盖它。两级都「不指定」时行为与以前逐字一致（不发送任何思考参数），
  不会在未经配置的情况下改变任何请求；只有你选了一个等级，才会真正写进请求体。
  全局默认只替换**等级**，发送格式与能力声明仍逐模型取（那两项是上游适配事实）。

- **变更：派队友从「看任务大不大」改成「过一遍判据」**。旧正文写「单文件、单链路、一步可验证的任务
  直接单兵做完；仅当任务明确需要深挖源码 / 方案取舍 / 多写域并行 / 独立复核时才按需派发」——这句话在
  自我评估里永远为假（任何活都能说成「我自己也能做」），结果是角色几乎从不派队友，一个人把整条流水线
  串完。现在：

  1. **判据写成清单**（基础规则「子代理文件标准」新增一节）：要读多个陌生文件才能定性 → `researcher`；
     多个互不共享文件的写域 → 每个写域一个 `coder` 并行；改动大、或触及数据 / 权限 / 不可逆路径 →
     `reviewer`；互斥方案要取舍 → `architect`；同一机械改动遍布多处 → 一个 `coder`。命中任一即派。
  2. **「不派」也要说明**：确认是单文件、单步、一步可验证才自己收掉；跨了多个文件仍自己干，要写明理由。
  3. **派发不等于等待**：队友是异步句柄，派完继续干自己那部分，最后统一收口；`wait_teammate` 超时不是
     失败（跑完会回注一条结论）。旧正文只写了工具怎么返回，没写这个节奏，模型就把它当同步调用不敢派。
  4. **修掉一处会直接导致派发失败的错**：`Default.md` 曾让模型「多写域并行拆解（`orchestrator`）」，
     而 `orchestrator` 是不可派发的入口角色——照做会拿到报错，之后往往不再尝试派发。现在正文写明它
     不能派成队友，并加了护栏：内置正文里提到的角色 id 必须真能派发，否则同一行必须注明它不可派发。

- **变更：编译默认在 GitHub Actions 完成，本机不再跑 release 编译**。`pwsh ./build.ps1` 现在推送代码
  → 云端编译（前端在 ubuntu、后端在 windows）→ 下载 `coder.exe` → 校验后写 `dist\coder\coder.exe.new`
  → 看门狗替换重启。本机 release 全量编译会在 40~100 秒内吃满 12 核、桌面卡顿，这是把它搬走的唯一理由。
  门禁也能一起上云：`pwsh ./build.ps1 -WithGates`（3 分片并行，与编译**同时**跑）；诊断或云端不可用时用
  `pwsh ./build.ps1 -Local` 回到本机路径。产物有三层校验（`build-info.json` 的 sha == 本地 HEAD、
  云端未 dirty、二进制内含该提交号），任一层不过就拒绝部署。见 README 与 `docs/CONFIGURATION.md` §9。
- **新增：模型自动同步（周期拉取 + 上游读数对照 + 删除免疫）**。

  1. **周期同步**：常驻任务 `model_sync` 每 60 秒醒一次，到点（间隔可在设置页选）重新读**已经有
     自动发现条目的网关**的 `/models`：新模型补进模型列表，上游读数刷到每条的基线；
     **已配置的参数一个都不改**。用户从未同步过的网关不碰。设置页「自动同步」面板可选
     5 分钟 / 30 分钟 / 1 小时 / 6 小时 / 关闭，**改完即生效**（无需重启）。
  2. **本地手改的值永不丢，而且看得见**。`deepseek-v4.1-flash` 的上下文窗口被从上游报的 1,000,000
     改成 400,000，同步不会覆盖它（这是刻意的省钱决定）——但每条现在会落一份**上游读数基线**，
     面板上并排列出「本地 400,000 / 上游 1,000,000」，并提供单条「按上游」与「全部按上游」。
     上游把窗口提到 2M 时你能看见，想改回上游值也不用靠记忆手打。
  3. **删了不再同步回来**。删掉一条自动发现条目会记进忽略清单，后续同步跳过它；把它加回来
     （或点「全部恢复」）就自动解除。
  4. **`manifold.max_context` / `max_output` 也是有效来源**：只认 `context_length` 的旧实现在
     只从 manifold 段报读数的网关上会把有元数据的条目当成占位行跳过。

  顺带修了两个只有加了周期同步才暴露的静默缺陷：发现/保存的「读—改—写整份 `llm_models`」
  现在走同一把进程内锁（网络请求在锁外，否则一次 8 秒的发现会把用户同时在设置页做的保存
  整份写回旧值）；`PUT /api/settings` 会把库里的上游基线搬到提交上来的条目上（否则「改一下
  上下文窗口」就把那条的上游记录擦掉）。详见 `docs/CONFIGURATION.md` §1.1.3。

- **变更：数据库升级改为「逐级迁移」，不再归档重建**。旧口径是「版本不符就把旧库 `VACUUM INTO`
  成 `data.db.rebuild-<时间戳>` 后建空库」，用户看到的是「数据全没了」。现在版本较低时先落
  `data.db.premigrate-<时间戳>` 快照，再 **v1 → v2 → … → 最新** 逐级迁移：每级一个事务，
  成功即推进 `user_version`；失败回滚，库停在上一步、**数据完好**。版本比程序新、或文件不是
  SQLite 时仍拒绝启动并保留原文件（且不写任何字节）。schema 计数已重设为
  **v1 = 上一版形状、v2 = 当前形状**。

- **修复：版本计数重设后旧库阻塞启动**。旧编号世代（v16 / v17）的 `user_version` 大于
  `LATEST`，会被判为「库比程序新」而拒绝启动；本机旧库已一次性**归档重置**（旧文件改名保留，
  不删除），代码不为旧世代留兼容分支。本机数据按用户要求不再保留；今后同世代内升级一律走
  逐级迁移，且迁移前必有快照、失败必停在上一版。

- **新增：从本机网关自动导入模型（`/v1/models`）**。设置页「模型库」新增**「同步本机网关」**，
  读 `POST /api/models/discover-local`（缺省 `http://127.0.0.1:3099/v1`，key 由服务端持有），
  只把**有真实元数据**的条目并进模型列表（本机实测 77 条里 50 条可用，其余是缺上下文/输出的
  占位行，`skipped` 逐条给原因）。判重按 `(base_url, model)`，**只补不覆盖**——已配置的条目
  一个字段都不动。导入的条目落 `source=local_gateway` 来源标记，界面显示为「自动发现」。
  `llm_models` 为空时启动流程会自动跑一次并把第一条设为默认模型，清库后打开即可对话。
  详见 `docs/CONFIGURATION.md` §1.1。

- **变更：模型设置页重写为「按端点分组」，并移除 models.dev 模型目录**。同一个网关的几十个
  模型不再各自展开成一张卡片、重复地址与协议：组头只写一次主机/协议，并给出
  `自动发现 N / 手动 N` 的来源计数；自动发现的行带来源徽标；超过 5 条出现筛选框。
  用途绑定下拉也标出「（本机网关）」。同时整体移除 `model_catalog.json` 与「查候选」：
  模型参数只来自上游 `/v1/models` 或用户手填。添加/编辑弹窗改为提交后才显示校验错误
  （空表单不再一打开就满屏红字）。升级后首次启动会把旧版已自动导入、但库里没有来源标记的
  条目一次性补上「自动发现」（只命中本机网关地址 + 内置 key）。详见 `docs/CONFIGURATION.md` §1.1.3。



本仓的版本号只有一个来源：`Cargo.toml` 的 `[workspace.package].version`（前端 `package.json`
与 `--version` / `/api/health.version` 都读它）。发版时改那一处，其余位置自动跟随。

格式：`## <版本> — <日期>`，下面按「新增 / 变更 / 修复 / 移除」分组。**只写用户能感知的事**，
重构细节看 git 历史。

## 未发布

- **修复：压缩上下文进行中发出的消息不再把压缩打断**。以前点下「压缩上下文」后、摘要还在
  跑的那几十秒里发一条消息，`/api/chat` 会立刻建出一条新任务，而压缩在落库前的活跃复检处
  发现「会话开始了新任务」→ 本次压缩被放弃（提示「压缩期间这个会话开始了新任务……本次
  压缩已放弃（历史未被改动）」）。现在压缩期间会话处于「压缩中」（进程内闸门
  `platform::compaction_gate`）：新消息会**等这次压缩完成再发送**（压完就建任务，它看到的
  是压缩后的上下文；等满 130s 仍在压则 409 且消息不丢，前端保留草稿），会话里排队中的
  任务也延后到压缩结束再出队。输入区在压缩中提交时会提示「上下文压缩中：压缩完成后自动
  发送这条消息…」。详见 `docs/CONFIGURATION.md` §2.4。

- **修复：系统提示词装配四处静默失配**。① **模板片段里的未定义变量不再被抹成空串**：
  角色文件 / `.coder/append_system.md` 写 `{{ 未提供的变量 }}`（或只是举例的 `{{ … }}`）时，
  整段按原文保留并记一条 warn（原先 minijinja 默认的 Lenient 会静默渲染成空串，文字消失）；
  ② **追加段不再能拿到 `base` / `mechanism`**：`.coder/append_system.md` 写 `{{ base }}`
  不会再把整份基础规则再注入一遍（与角色片段同一契约）；③ **`GET /api/prompt?cwd=` 补上
  「可派发的角色」清单**：无 `session_id` 时按主会话处理（与工具下发同口径），预览不再比真实运行少一段；
  ④ **规则名与根 `AGENTS.md` 重名时被忽略并告警**：`.coder/rules/x.md` 写 `name: AGENTS.md`
  不再顶掉恒全量的根 `AGENTS.md`。

- **修复：未知会话的 token 读数不再回「一排 0」**。同族的会话端点（消息、待办、目标、
  队列、子代理）对不存在的会话都回 404，只有 `GET /api/sessions/:id/tokens` 回 200 +
  全零读数——而全零恰好是「这个会话真的还没用过 token」的合法值，调用方分不出两者，
  底栏于是显示一个看起来正常的「0 / 400k」。

- **修复：行号超出文件末尾时不再回一片空白**。点开结论里的 `path:行号` 而文件已经被
  截短（行号过时）时，预览原先回「成功 + 没有内容」——界面就是一块空白，既不知道这份
  文件有多少行，也看不出是自己点错了。现在会明确说「行号 99999 超出文件末尾（共 91 行）」。
  行号 0 仍按「看文件头」处理。

- **修复：预览一个目录时不再把它说成「拒绝访问」**。`GET /api/file` 对目录（例如
  `path=src`）在 Windows 上回的是「读不了 src: 拒绝访问。 (os error 5)」——用户会去查
  目录权限，而真正的原因是「这是个目录」。现在直接说明是目录，并给出列目录的入口；
  目录里的文件本身照常可预览。

- **修复：请求参数缺失时的报错不再指错方向**。抽取器（axum 在进入处理器之前那一层）
  拒绝请求时，本仓原先只回一句「请求格式不合法（JSON 语法错误，或查询参数/路径参数类型
  不对）」——而实测 `GET /api/file?path=…` 漏掉必填的 `session_id` 时回的就是这句，
  排查方向直接指错（真正原因是少了哪个字段，不是类型）。现在错误 JSON 多一个 `detail`
  字段，带上抽取器的原始说明（缺字段时会直接点名 ``missing field `session_id` ``）。
  前端仍只读 `error`，行为不变。

- **修复：读不出会话设置时会静默换模型 / 换角色**。会话级模型指定与会话级角色绑定都住在
  `settings` 表里，解析它们的那一步在读库失败时回落成 `None`——而 `None` 的含义是「用户没设过」，
  于是现场表现是「我明明设过，怎么自己变回默认了」，日志里一行都没有。现在回落之前记一条 warn，
  写明是哪个会话的哪一项没读出来。同一个改动删掉了「连读库失败都回落成空表」的
  `session_models::load()`：它的每个调用点都落在「读全量→改→写回整份」或「判定该用哪个模型」上，
  留着只会让一次瞬时读失败变成整份映射被覆盖、或本轮静默换模型。

- **修复：运行中改窗口 / 最大输出要等到下个任务才生效**。任务跑着的时候把模型上下文窗口调小
  （如 1M → 400k），顶栏立刻按库里的新窗口算出「454k / 400k = 113%」，但循环仍在用**旧窗口**
  （85 万才触发压缩）判定，于是一直不压缩，且两边都不报错。现在模型的**执行参数**
  （上下文窗口 / 最大输出 / 端点 / 密钥 / 思考档位）在**每个工具轮**都换成最新那份；
  系统提示词仍只在模型身份（配置名 / 上游 id / 图片能力）真的变了时才重建，上游前缀缓存不受影响。
  另外保存设置后会立即重拉底栏的 token/上下文读数（原先要等 15~30 秒的缓存过期）。

- **修复：`@` 候选被截断时的静默（两处）**。候选一次只展示 8 条、后端清单一次只给 200 条，
  但界面从不说明——常见关键词（`src`）匹配上百个文件时，列表看起来就是「只有这 8 个」。
  现在满 8 条时列表上方明说「只显示前 8 条」并给出出口（继续输入 / 手写 `@路径`），
  无匹配时提示里写明候选清单最多 200 条。
- **修复：`@` 文件引用拉不下来时不再谎称「没有匹配」**。会话的工作目录被删 / 改名 / 网络共享
  断开时，候选层原先显示「没有匹配「」的文件」——意思变成了「这个工作区一个文件都没有」。
  现在原样透出后端的原因（带路径与系统错误），并给一个「关闭提示」；关掉后什么也不说，
  不会回落到那句谎话。

- **修复：日志不再被一条不回答任何问题的告警刷满**。收集规则时，每个「到达 `AGENTS.md` 遍历
  深度上限」的目录都会打一条 WARN，而正常仓库里这类目录成百上千、几乎没有一份 `AGENTS.md`：
  实测一份 8MB 的日志里 **48107 条 WARN 全是这一句**，同期真正的告警与错误一共 35 条（工作区
  被删、上游限流重试、重启续跑）全被淹没。现在只有**该目录里真有一份文件因此没被载入**才 warn，
  其余降到 `debug`（排查时可调低级别看全貌）。

- **修复：工作区被删时的报错不再伪装成服务端故障**。会话的工作目录被删 / 改名 / UNC 断开时，
  `GET /api/files`（@ 引用候选）原先回 **500「服务端内部错误（错误编号 …）」**，而同一会话的
  `GET /api/file` 对同一个 cwd 回 400「工作区不可访问」——同一条事实两个答案，且 500 在本仓的
  含义是「重启我」，而重启治不好一个被删掉的目录。现在两者走同一个出口：**400** + 一句说明，
  文案带上出事的路径与真实原因（环境条件不再写 ERROR 日志）。

- **修复：能力清单不再列出「不能当队友」的角色，派它会被当场拒绝**。此前 `<capabilities>` 的
  「可派发的角色」把全部角色都列出来，其中两个在子代理形态下必然白跑：内置 `orchestrator`
  （要求它不亲自写代码、全靠派活，而队友会话不下发队友工具）与靠多轮提问工作的用户角色
  （子代理没有提问通道）。现在角色能否派发由角色文件 frontmatter 的 `dispatchable` 决定
  （缺省 true，用户角色写 `dispatchable: false` 即不可派发）：不可派发的角色不进清单，
  `request_teammate(role=…)` 也会回 `ok:false` 并列出当前可派发的角色与替代做法
  （自己按它的方式做完，或改派可派发角色）。`orchestrator` 仍可选为会话身份，
  只是不能再被派成队友。
- **变更：数据库结构升到 v2（逐级迁移，不再归档重建）**。这次是**访问路径**升级，不改任何业务
  语义：五个封闭集合补 CHECK 约束（`messages.role`、`run_inputs.consumed`、`run_execs.ok`、
  `scheduled_tasks.kind` / `enabled`），非法值由 SQLite 在**写入侧**挡下，不再「拼错的值静默失效」；
  `runs.status` 的六态约束、会话列表排序 / 工作区去重 / 按 id 取最近 N 条 / 工具图片回收等查询索引、
  `-wal` 的 `journal_size_limit` 收缩（不再停在历史峰值）与维护轮 `PRAGMA optimize` 都已就位。
  升级按 **v1 → v2 逐级迁移**：迁移前先落 `data.db.premigrate-<时间戳>` 快照，每级一个事务，
  失败即停在上一版、**数据一行不动**（不再是「归档后重建空库」）。详见 `docs/CONFIGURATION.md` §8.1。

- **新增：界面缩放（100 / 110 / 125 / 150%，缺省 110%）**。设置 →「通用 → 外观」新增 `#set-zoom`，
  整块界面等比放大（字号、内边距、控件、弹窗一起），只存在本机 `localStorage`（`coder.uiScale`），
  不走服务端设置。它与「正文字号」不是一件事：后者只放大正文继承链上的文字。
  1440×900 与 1920×1080 实测四档都保持三栏、零横向溢出，设置弹窗高度恒为 86% 视口高。

- **变更：字号基准整条上调一档**（`11/11.5/13/14/15/17` → `12/12.5/14/15/16/18px`）。
  1440/1920 屏上字段标签 11.5px、正文 13px 读起来太累，抬一档后三级标题为 **18 / 15 / 12.5px**。
  成对几何同步调整：开关 40×24 → 44×26（滑块 16 → 18）、设置页搜索框 30 → 32px、
  控件列宽 22rem → 24rem、分区栅格下限 260 → 280px。

- **修复：390px 手机宽度上设置页多出 6px 横滚**（默认 110% 缩放下）。根因是最低宽度兜底
  `min-width: 360px` 会被缩放再乘一次（视觉 396px），已改成按缩放的折算形式；同一个位置
  还把窄屏导航项的内边距从 5px 收到 2px，字号变大后八项才仍然放得下（实测末项右端 338 ≤ 容器 354）。

- **变更：设置页改成文档式（分组导航 + 卡片表头 + 对齐的设置行）**（纯视觉与信息层级，无新增配置项）：
  - 左栏加宽到 212px，八个分区按**常用 / 能力 / 运行**三组分组；搜索过滤后分组标题跟着可见项走，
    不会在空组上方留一条悬空标题。搜索框改成填充式（带底色与焦点描边）。
  - 分区卡片有了真正的**表头**：分区图标 + 14px 标题 + 说明 + 一条分隔线，卡片上下圆角 10px
    （弹窗本体 14px）。
  - 字段从「全部压在左侧、右侧空一半」改成**设置行**：标签在左、控件在右，同一分区里所有控件的
    左右缘落在同一条竖线上；开关行同口径（开关固定在控件列右缘）。窄屏自动退回单列。
  - 字号层级从 15 / 13 / 11.5 拾到 **18 / 15 / 12.5px**（本次又整条上调一档，见上面那条），
    三级才看得出层次。
  - 无障碍与手感：设置正文里输入框 / 下拉的键盘焦点环统一为 2px 实心；导航项、开关、搜索框加
    `touch-action` 与短过渡，并在系统开启「减少动效」时全部关掉。

- **新增：本地认证 token 与虚拟标识**。在本机配置 `<数据目录>/tokens.txt` 里按
  `前缀|展示名|真实token` 三段一行登记凭据；真实值只留在该文件与实际执行中，模型、工具结果、
  消息落库、运行事件、日志与发往上游的上下文里一律只出现虚拟标识
  `<前缀>-<sha256 前 12 位>|展示名`（`GET /api/prompt` 的 env 段可直接看到清单、用法与边界）。
  模型写文件 / 拼命令时填虚拟标识即可：宿主在落盘与执行前还原成真实值，再把结果与回显遮蔽
  回去（含超长输出落盘的那份纯盘副本，`stored` 路径回读到的也只有标识）；用命令行绕过文件读取
  工具去读 `tokens.txt` 或打印环境里的真值，同样只回显标识。用户贴进聊天框的真实值也不进库
  （`messages` 表同样只存标识）。
  **边界**：这是输出侧的精确串替换，防手滑与留存，不防蓄意绕过（编码 / 切片 / 外带）——
  真正的加固在凭据的 scope 与「真值要不要进 agent 进程环境」。详见 `docs/CONFIGURATION.md` §2.17。

- **新增：队友系统（可申请、可反复派活、可删除）**。模型可以主动申请一个常驻队友，自动得到
  `coder-0001` 这样的短名字；任务跑完后队友不会消失，后续用 `assign_task` 续接**同一个子会话**，
  它会承接自己上一轮的消息、工具结果与结论。新增 `request_teammate` / `assign_task` /
  `wait_teammate` / `get_teammate_transcript` / `list_teammates` / `dismiss_teammate` 六个工具，旧的
  `dispatch_subagent` / `wait_subagent` 已删除。上限：**并发 8**、**名册 16**、深度 1；
  队友忙时派活会被拒绝（不做任务队列）。右栏「队友」块显示名字、角色、状态，可停止、可删除；
  删除队友会级联删除它的会话与全部历史（不可恢复），运行中需 `force`。

- **新增：现在能看队友「做过什么」，不用等它交结论**。新工具 `get_teammate_transcript` 把某个
  队友某一轮的过程（收到的指令、每次工具调用与结果、正文）铺成逐行文本，只读、不改任何状态，
  可以指定轮次与行数上限；被限长时会明说「已截断」。收结论与看过程是两件事：结论仍然只交付
  一次，而过程随时可以重看。

- **变更：队友结论能重读，名册不再把上下文灌满**。`wait_teammate` 在「这一轮此前已交付过」时
  不再只回一句空话，而是把同一份结论正文一并带回；`list_teammates` 每个队友的摘要默认只给
  一行（至多 120 字符），要全文传 `include_summary: true`。申请队友可带自己的短名字
  （`name`，2~24 字符），但形如 `coder-0001` 的自动名会被拒；删除队友的回执里会附上删前
  最后一份结论，因为那一删不可逆。

- **新增：内置基础规则 `BaseSystemRules` 与默认角色 Coder**。系统提示词开头现在固定下发
  一份与角色无关的基础规则：记忆系统、全局规则引擎（安全红线 / 输出格式 / 冲突优先级）、
  `AGENTS.md` 解析标准、子代理文件标准、工具调用规范，以及执行纪律。切换任何角色
  （Coder / 编排者 / 架构师 / 审查员 / 研究员）都不再改变这一层；角色文件只定义身份与
  工作方式。优先级明确为「内置基础规则 > 项目 `AGENTS.md` > 角色专属指令」。
  默认角色整体绑定为 **Coder**（id 与显示名都是 `coder` / `Coder`；旧 id `worker` 不保留），提示词只保留
  最小修改、可维护性与改完主动验证这几条工程准则。
  - **编排者**重写为全局调度：简单任务直接派给 Coder；复杂任务按
    Researcher → Architect → Coder → Reviewer 流转，并负责状态追踪与最终汇总。
  - **子代理角色文件**统一为 `name` / `description` 两个 frontmatter 键，正文必须含
    `## 职责边界` / `## 输入契约` / `## 输出契约` 三节。
  - **子目录 `AGENTS.md`** 现在按子树作用域增量加载：只有本次会话在该子树内读写过文件时
    才注入正文；根 `AGENTS.md` 仍然每轮全量。遍历跳过依赖 / 构建产物目录。
  - 删除旧的 `crates/app/src/rules/builtin/discipline.md` 单文件载体；纪律与五模块都移到
    `crates/app/src/rules/builtin/base/`，随二进制发布、不可被项目文件覆盖。

- **修复：删除会话会连带删除它的子代理会话，不再留下看不见也删不掉的孤儿记录**。
  旧版本或异常路径已经留下的孤儿子会话由周期维护兜底回收（单轮有界）。

- **变更：数据库版本不符时不再逐级迁移，改为归档后重建**。旧库会先完整归档成
  `data.db.rebuild-<时间戳>`（回滚点保留、不按数量回收），再建一个空库；库比程序新时仍然
  拒绝启动。同时删掉了多角色编排时代遗留的 `team_tasks` / `acceptance_rounds` 两张空表与
  `sessions.team_id` 列。已存在的库在升级前请先备份数据目录。

- **修复：慢速或不完整的请求不再能把进程拖死**。以前一扇**零字节** TCP 连接能被无限期持有
  （连请求行都不发，也无需知道任何路径），而声明大体积请求体却只发一小た的连接会让内存
  持续上涨、既不回响应也不断开。现在读头有 15 秒上限、读请求体有 30 秒上限、同时处理的
  连接数也有上限，界完全由程序自己定。SSE 与「等你选目录」这些本来就该长期挂着的操作
  不受影响。

- **修复：子代理跑完不再响提示音、不再弹通知**。它们是为**当前会话**干活的，一次任务徐 3 个
  就响 3 次，听起来像「自己的活干完了三次」。目录/队列变空这类真正的完成照旧提醒。

- **修复：工作区目录被删、改名或网络盘断开时，文件列表不再说成「这个工作区没有文件」**。
  以前它回一个空列表，而预览同一目录下的文件时又说「工作区不可访问」——同一条事实两个
  答案，而且错的那一边是静默的。现在两边一致地报错。

- **修复：目标恢复（`/goal resume`）时填的 token 预算不再绕过上限校验**。同一个数字走
  `/goal … --budget` 会被拒，走恢复却能直接落库，而那个上限存在的唯一目的就是给无人看守
  的自动续跑封顶。负数以前会被悄悄当成「不限」，现在与设置那条路一样拒掉。

- **修复：查已经不存在的会话时，「队列」与「当前任务」两个端点以前回 200**（空队列 /
  没有任务），与同族的消息 / 待办 / git / 子代理（全 404）不一致。现在统一 404。

- **修复：打开设置页不再让整个服务卡一下**。启用局域网时它要起一次 `netstat` 探测地址，
  以前这 100 毫秒左右占住了一个工作线程。

- **修复：任务运行中刷新页面时，刚产生的几条事件不会再漏掉**。服务端以前先把历史事件
  全部重放完才开始接收实时事件，中间那一瞬产生的事件两边都不是；一旦漏的是一条「正文
  已落库」，界面会把同一轮的内容显示两遍。现在改成先接实时再重放。

- **修复：切回正在运行的会话 / 刷新页面时，界面不再整屏闪出一堆「等待中」的命令卡**。
  以前这些卡对应的内容其实早已落库，只是事件重放先送来「块开始」、后送来「已落库」的
  声明，界面逐条渲染时先把它们画成运行中、声明到了再撤掉。现在订阅开始时服务端先交
  一份「已落库的块」清单，历史卡片从第一帧起就按历史渲染，不再出现再消失。

- **修复：消息发出后等待那一瞬间新打字的字 / 刚粘的图不再被抹掉**。发出去之后要等服务端
  返回才算完成，而输入框在这段时间里**没有被禁用**——你接着写的字、又粘的一张截图，
  以前会被「提交成功后清空」这一步一并删掉，而且没有任何提示（图片那半尤其不可逆）。
  现在只清「仍是刚才那份」的草稿，新输入留在框里。

- **修复：对同一个 MCP server 连点两次「重连」，不再把已连成的连接打成失败**。第二次
  重连还在握手时，第一次的收尾会把它当成「卡死的连接」标成失败；等它真的连上时结果又
  被丢弃（stdio 子进程随之被杀）。界面与健康读数显示 `failed` +「连接未返回结果」，
  而实际两次握手都成功了。插件那边同一形态一并修。

- **修复：插件保存写盘失败时不再说成「你填的东西不对」**。磁盘满 / `plugins.json`
  被占时以前回 400，用户会反复改 url 与名字重试；现在回 500 并记错误日志，
  名字不存在回 404。

- **修复：切会话不再把「已插入 N 条」的回执带过去**（在 A 插入后几秒内切到 B，
  B 的输入区会凭空显示「已插入 1 条」，而 B 一条都没插过）。

- **改进：右栏各组对读屏不再是「无名分组」**。标题由图标/样式包起来时，分组名以前是
  空的（读屏只念「分组」）；现在指向标题元素本身，字符串标题与富文本标题都能读出来。

- **修复：一次 panic 之后该会话的 `/goal resume` 不再永久无效**。任务在目标模式下崩掉
  （内部错误）后，会话的「本轮在跑」标记以前没人清——于是之后每一次 `/goal resume`
  都被当成「还有一轮在跑」直接拒掉：界面说「Goal resumed」，随后一行都不跑，反复
  resume 都一样，只能在那个会话里手发一条消息才恢复。现在 panic 收尾会一并清掉它。

- **修复：目标的「已耗时」不再漏记最后一段**。以前只到「轮边界」为止：你在一次模型
  调用（或一次长工具调用）期间点了停止，从上一个轮边界到停止那一刻的整段都不会计入，
  之后的预算提示与完成回执里的时间是偏小的。现在收尾时会补上这一段。

- **修复：切走标签页不再把同一条挂起提问记成两次未读**（标题从 `(1)` 直接变 `(2)`，
  三条挂起一次离开就是 `(6)`）。`blur` 与「切换标签页」是同一件事的两个信号源，
  以前两者各自记一次且去重永远不命中。

- **修复：重试日志与重试提示显示的上限现在是**真正生效的那一个**。辅助调用（标题、
  指令优化）只重试 2 次，日志却写「上限 6」——按日志排查会以为重试阶梯没走完。

- **修复：排着的任务不再「永远排队中」**。在一个会话里排了多条消息后，如果你在第一条
  刚排上、还没真正开始跑的那一瞬点了停止，旧实现会把这条作废就不再动队列——界面照旧
  显示「排队中」，重启也不自愈，你只能再排一条才会被动推一次。现在取消、首轮消息
  落库失败这两条收尾路径都会推一次队列，维护轮另有一道兜底（按库里事实扫，不依赖哪条
  路径收的尾）。

- **修复：长任务里反复插入不再被「累计 100 条」拦下**。每条插入落成消息后就不再占名额，
  但旧实现数的是「本任务累计插入」——插入到第 100 条时，其实模型早就消费完了、
  界面上也没有任何待生效的东西，再敲一句却回「待注入输入已满」。现在只数真正还没生效的。

- **修复：设置页的「被引用」清单不再因一次读库失败而少报**。少报的后果是界面显示
  「没被引用」，你据此删掉的正是那个在服役的默认模型（删完后所有「跟随默认」的会话
  静默换成了列表首项）。现在这种情况直接报错让你重试，而不是给一份看起来很确定的错清单。

- **修复：`read_file` 没读到文件末尾时，不再说成「读到了最后一行」**。
  只给起点（或内容被预算截断）时，折叠行以前写「读 100–末 行」，而实际后面还有——
  用户与模型都据此当作已经完整看过。现在如实写「读 100 起（未读到末尾）」，
  总量按字节报出（行数在截断时本来就数不准）。

- **修复：改模型名时，「引用它的用途」与模型库现在同一次保存**。以前分两次写：
  第一次改名、第二次改绑定——第二次失败时库里永久停在一个半成品上（名字已换、
  「默认模型」还指着旧名，任务静默回落到另一个模型）。现在两种改动合成一个补丁，
  要么都成要么都不成，失败时会说清。

- **修复：被会话单独指定的模型，删它/改它名字时不再一片静默**。
  「被引用」清单以前只算默认模型 / 会话标题 / 指令优化三处，而会话可以单独指定模型——
  删掉或改名后那些会话会回落到上一层，界面上却一个字都没有。现在清单里会写
  「N 个会话指定」，改名保存后也会直接告诉你这几处会回落。
  同时删模型的二次确认 3 秒自动取消（以前会一直停在「确认删除」上，几小时后的误点照样真删）。

- **修复：设置页说「集成」分区「只读」是错的**。那页没有输入框，但有重连 / 断开 /
  启用 / 禁用四个真动作，按下就生效。底栏现在按四档说清：表单分区「改动即时生效」、
  集成分区「操作即时生效」、定时分区「需点保存」、其余才是只读读数。

- **修复：任务刚结束那一瞬插进去的话，不再「显示已插入但模型压根没收到」**。
  在模型已经开始收尾（写到结论卡）的几毫秒里发一条消息，旧实现会先落库再回
  「已插入」——而那个任务已经收尾，这条输入再也没有任何人去读，库里也不会再有
  任何一轮去清它（孤儿行回收只管消息与事件）。现在插入自己带「任务仍在跑」的判据：
  已收尾就直接告诉你「任务当前不在运行，请改用普通消息提交」（HTTP 409），
  不会假报成功。

- **修复：断开/启停一个已经被删掉的 MCP server 或插件，不再报「服务端内部错误」**。
  以前这一档被当成服务器故障：界面弹「服务端内部错误（错误编号 err-…）」、日志里多一条
  error 级假故障，而真相只是这个名字已经不在了（别的标签页删了、或配置被重载掉了）。
  现在它回「未找到 MCP server `x`」这类可读文案，与同一面板里「删除」的行为一致。
  「重连」也不再无条件说成功：名字不存在会直接告诉你，连不上会把真原因带回。

- **修复：被中断的工具调用不再永久显示「进行中」**。任务被停止、服务重启、或某一轮被取消时，
  那次工具调用在库里只剩「有调用、没有结果」这一种形态——界面以前把它一律当成正在跑，
  于是一个几天前的任务里仍挂着「进行中」，刷新多少次都一样。现在「没有结果」与「此刻真的
  还在等这个结果」分开判：没有任何任务在等它，就显示「已中断」。刚发出、结果还没落库的那一瞬
  仍显示「进行中」，不会误报。

- **修复：「优化指令」在切到别的会话之后失败时，提示不再静默消失**。改写请求要跑几十秒，
  期间切走会话时旧实现把失败写进了已经卸载的输入区组件——界面上什么也不出现，用户会以为
  「点了没反应」。现在这种情况改用全局提示说明它来自「优化指令」，措辞与「改写到别的会话
  成功」那一档一致。

- **修复：删会话后不再留下一个「看不见的任务占着位置」**。删会话会连带删掉那次运行的记录，
  但进程内还留着一个「正在执行」的登记——它要等到执行器下一个停顿点才会消失。若那条路径没走到，
  这个登记会**永久**留着：该会话再也提交不了任务（界面说「已在执行中」）而其实什么都没有在跑。
  现在维护轮会把这类「记录已经不在」的登记一并收掉。

- **修复：定时任务不再出现「界面上好好在那儿、就是不跑」**。排期字段被写坏的��（旧版本 / 
  手工改过库）以前会被直接跳过，永不触发也永不重算——现在它按「立即到期」跑一次，
  跑完排期自己就修好了。另：因「上一次还在跑」而跳过时，不再在侧栏留下一条空的「定时 · X」会话
  （以前跳过几次就多几条，而且永远不会被回收）。

- **修复：重连 MCP / 派发与等待子代理这几类工具，在「还没回来」时不再显示为已完成**。
  它们的卡片以前会把「已连接」「已派发」「已交付」写在一次**还在跑**或**已被中断**的调用上，
  于是任务停止后这些行仍像完成了似的——现在「进行中」「已中断」不再被卡片自己的结论盖掉
  （有结果时仍以它为准，例如「退出 1」比笼统的「失败」信息量大）。

- **修复：子代理的结论因写库失败没能回注时，不再静默丢失**。以前那条路径会把「交付权」
  留在一个标记里，维护轮据此认为「已交付」——结论永久丢，而日志与读数全是成功。
  现在投递失败就撤销该标记，交给维护轮重试。

- **修复：一条错误正在显示时，随后的一句「已保存」不再把它顶掉**。以前提示与错误共用一个
  位置且不分优先级，于是「已保存」闪一下、5 秒后连那条错误一起消失——用户再也看不到
  刚才那件事失败了。现在错误常驻到人点 ✕，提示只在自己的时间里自动消失。

- **修复：任务被截断后续写、最后以 `finish_task` 收尾时，前一段正文不再重复显示一遍**。
  收尾事件带的「权威正文」以前把「更早那段半截正文」也拼了进去，而那段正文已经有自己
  的消息行——于是它在屏幕上出现两遍，直到下一次重拉才消失（重拉失败时一直留着）。

- **修复：改 MCP 配置后「一直不生效」不再无药可救**。上一次修成了「热重载挪出心跳轮」，
  但如果某个 server 配了「不限时」且在握手阶段卡住，那次重载会永不返回——后续的配置改动
  全部被跳过，界面却一切正常。现在超过 5 分钟就中止本次并在日志里点名原因，下一轮重试。

- **修复：改 MCP server 的「什么时候该连它」提示不再把连接断掉重试**。这句话只影响展示，
  以前它参与「配置变没变」的比较，于是改一句提示就丢弃连接、工具短暂不可用（正在跑的任务
  会丢掉这个 server 的工具）；现在只有真正影响连接的字段（命令 / 地址 / 参数 / 环境 / 请求头 /
  启停 / 生命周期 / 超时）变了才重连，提示的新值仍然当场生效。

- **修复：删除插件、或以「禁用态」保存插件后，它的工具不再残留在当前任务的下发集合里**。
  以前这两条路径不递增工具集合代次，正在跑的任务不会重建工具表：模型仍旧看到
  `ex__<插件>__<工具>` 并会去调它，一调就报「未找到插件」，要等到下一个任务才自愈。

- **修复：目标轮次记账失败时不再静默地无限续跑**。以前写库失败会把错误吞掉，
  库里轮次冻结在旧值，于是「是否触顶」永远判为否——目标一轮接一轮地 deny 收尾，
  每轮都在花钱且没有任何日志。现在拿不到权威轮次就留一行 warn 并按收尾放行（如实降级，
  不猜「还能续」）；触顶后自动暂停失败也同一口径留痕。

- **修复：关掉「目标」功能后，已经在跑的目标不再一轮接一轮地自动续跑**。开关以前只管住
  「目标相关工具不下发」，而 Stop 续跑那条路没查它——于是你在设置里关掉之后，那个已存在
  的目标照旧每轮续一次，开关看起来完全没生效，且每一轮都在花钱。暂停与清除仍然可用。

- **修复：热重载某个慢的 MCP server / 插件时，进程不再被判「停摆」并被外部看门狗重启**。
  配置指纹巡检每轮都会跑（5 秒一次），而它对账时会等连接（默认 30 秒超时，个别配置写成
  「不限时」时没有上界）。以前这段等待发生在心跳轮里，一次慢握手就让健康读数判停摆 →
  接口降级 → 看门狗重启进程 → **正在跑的任务被中断**。现在巡检轮只负责发现变化，真正的
  重载连同连接放到后台任务里跑（同时最多一个，跑完自动放行下一轮）。

- **修复：目标条上的「已走过时长」不再恒显示 `0:0:0`**。它以前读的是服务端根本不发的
  两个字段，于是目标一停下（完成、阻塞、暂停、预算用尽）读数就归零——一个跑了两小时的
  目标，完成后显示 0。现在读的是后端算好的「已结算累计 + 本段已走过」，与执行期记账同一口径。

- **修复：给模型改名后，会话标题与「优化指令」的绑定跟着一起改**。以前只改「默认模型」那一处，
  另两处继续指着旧名字：执行期静默回落到上一层（你指定的模型一个字段都没用上），界面上只
  剩一行很小的「失效引用」。

- **修复：删除模型不再可能连带删掉另一条同名配置**。显示名留空时会兜底成 Model ID，
  而那个兜底值能撞上另一条配置的显示名（重名检查在兜底之前算）。以前删除是按名字定位的，
  两条同名时点一下两条都没了；现在按「你点的那一行」删，二次确认也只认那一行。

- **修复：用 `http://局域网IP:端口` 打开时，「复制口令」真的能复制**。那种地址属于非安全
  上下文，浏览器不提供剪贴板 API，以前一律提示「浏览器不允许自动复制」——而实际上换一条
  兜底路径就能复制成功（口令轮换后的自动复制同样受益）。

- **修复：粘贴长文本落盘后不再抢焦点**。落盘是异步的，这期间你可能已经点开别的输入或去
  翻历史；以前回填时会把焦点硬拽回输入框并挪动光标，看起来像「界面自己动了一下」。
  现在只有你本来就在输入框里（或什么都没激活）时它才接管焦点，内容照样插到原位置。

- **修复：侧栏「删除会话」的二次确认 3 秒后自动撤销**。注释一直承诺「3 秒内再点才执行」，
  但代码里没有计时器：那一行会一直停在「确认删除」上，几小时后的误点照样把整段历史删掉。

- **修复：读后台任务输出时的截断提示不再「永远差一行」，也不再给出一条必然失败的建议**。
  截断提示原先只会照着**窗口**报数：你要 200 行，它就报「全文 201 行」——后面压着几千行
  （含那几行 `error:`）也这么说，于是你按提示再要一次，还是只多一行。同时它在
  `max_lines=2000`（参数上限）时仍建议「调到 4000 可继续」，照着调只会被钳回 2000。
  现在两侧各报**自己那条流**的真实总量（stdout 与 stderr 分成两个方括号块，不再挤在一句里），
  建议值不超过参数上限；已经到上限时就改说「先把输出写入文件再分段读」。
  未超预算的那一侧也不再被误标截断（此前只因尾部换行差一个字节就被判成截断）。

- **修复：数据库故障不再被说成「你的请求不合法」**。压缩上下文 / 重新生成标题 / 优化指令这三处，
  以前只要失败原因对不上几条预置文案，就一律回 400（或 502）并把原始错误原文直接显示出来：
  那时你会看到 `database is locked`、`无法打开数据库文件` 这类内部措辞，提示却是「改改输入再试」
  ——而改什么都不会好，且这次故障在**服务端日志里一条记录都没有**。
  现在这三处把「数据库读写失败」单独识别成一档：界面显示「服务端内部错误（错误编号 err-…，
  可在日志中检索定位）」，不再吐出库路径与锁状态，同时服务端真的会写一条 error 日志。
  「会话不存在」『有任务正在跑』『未配置模型』『上游超时』这些你能自行处置的原因仍原样显示。

- **修复：手动压缩上下文可能与正在跑的任务撞车**。手动压缩会先查「这个会话有没有在跑的任务」，
  然后去请求模型写摘要（可能等十几秒到两分钟）。这段窗口里如果你又在同一会话提了个新任务，
  压缩仍会把它刚读到的那段历史标成「已被摘要取代」：在跑的对话继续拿原文发请求、库里却已折叠，
  而它自己若再触发一次压缩，同一段历史会留下**两份摘要**（上下文字量白涨一份，界面上两张检查点卡）。
  现在「落库」这一步自带复查：「会话里有别的任务在跑」就整笔回滚，拒绝压缩（历史原样保留）；
  同一条历史区间也不可能被折叠两次。

- **修复：压缩之后某一轮的正文不再「不显示」**。长任务在中途压缩过上下文之后，后续某一轮的正文
  不再逐字出现，要等这一轮结束、重拉消息后才一次性出现（内容是对的，极易被当成网络慢）。
  根因是界面用的块 id 带了一个「消息条数」序号，而压缩会把消息数拉短、之后必然重新爬到旧值，
  那一轮于是拿到了上一轮用过的 id。序号已改成「本任务的轮次序号」，与消息数彻底解除耦合。

- **新增：常驻后台任务现在会报「本轮跑了但没干成」**。后台的几条常驻循环（周期维护、
  定时任务到点检查、MCP / 插件热重载、局域网监听切换）以前只能区分「跑成功了」与
  「崩溃了」：一轮跑了但没成事（例如局域网开关要切地址时端口被占用、或这一轮数据库
  空间回收不完整）只会写一行日志，事后要翻日志才知道。`/api/health` 的 `residents` 每项
  因此多了 `failed_rounds` 与 `last_failure`。它们**不影响 `status`**：这类失败几乎都来自
  外部条件，重启修不好，把它算成停摆只会让看门狗不停重启。

- **修复：思考等级在某个模型上不会再「无声失效」**。以前上游回 400 时判断「是不是思考参数
  被拒」，看的是**计划里有没有等级**而不是**请求体里真的写了思考字段**——两者在
  「关闭思考 + 上游没配关闭值」时不等价，于是那次 400（真实原因往往是模型不认
  `tool_choice`）会被记成「这个模型不支持思考」，之后**主对话**也静默丢掉思考参数，一直到
  你打开设置页保存一次模型为止。现在判据改成看请求体里有没有那个字段。

- **修复：一次畸形上游响应不再能把服务顶死**。非流式请求的响应体以前只受时间约束
  （300 秒）不受字节约束：上游或它前面的代理回一页错误 HTML、或无视 `stream: false` 把
  SSE 无限倒过来时，内存会一直涨到进程死。现在有 32 MiB 上限，超限按「可重试的上游故障」
  上报；错误响应的正文只读前 256 KiB 就够提原因。

- **修复：被切断的半截回答不再被当成完整回答**。上游对非流式请求回了 SSE（这类网关确实
  存在）、却在半路断开时，以前「有 data 行」就算成功，半截正文会被存进历史，压缩还会因此
  留下一个半截检查点。现在与流式路径同一条收尾判据：必须收到 `[DONE]` 或 `finish_reason`，
  否则按断流（可重试）处理。

- **修复：同时在跑的后台任务有了硬上限（32 个）**。`background_run` 起的任务里，**已经结束的**
  历来有回收（1 小时窗口 + 400 条封顶），但**正在跑的**一条都不淘汰（杀在跑的命令是破坏性动作），
  于是模型连着起几十个长命令时内存可以无界增长（单任务输出缓冲约 2 MB）。现在撞上限会
  **明确拒绝**并给出出路（`background_wait` 等完 / `background_kill` 终止），而不是继续堆着。
  单次任务里并行几十个长命令仍然够用。

- **修复：日志文件写不进去时会自动恢复，且这件事现在看得见**。以前落盘写失败一次就
  **永久放弃**（当天余下最长 24 小时的日志只进 stdout，而看门狗拉起的进程 stdout 无处可去
  → 事故窗口的日志全丢），且没有任何读数能表明「落盘已降级」。现在：
  - 失败后每 60 秒重试一次开文件，恢复后接着写（不会让每条日志都打一次盘）；
  - `/api/health` 新增 `logging` 分区：`disk_ok` / `degraded_since_ms` /
    `failed_writes` / `reopens` / `retry_after_secs`，直接回答「日志还在写吗、丢了多久」。
    它**不影响 `status`**：丢了日志进程仍可用，重启也修不好一个被别的程序占着的文件。

- **修复：磁盘紧张不再让服务起不来**。启动时的三步空间维护（清理终态任务的事件日志、
  回收超量工具图片、回收空闲页）以前是**硬失败**：其中回收空闲页会按需重写整库
  （`VACUUM`，需要一份与库同量的临时副本），磁盘余量不足时它失败 → 进程直接拒绝启动 →
  看门狗在完全相同的条件上再拉起来 → **永久 crash-loop**，唯一出路是手工清盘。
  现在这三步与运行期维护同口径：失败只记一条 warn 并继续（下轮维护重试），
  判断「库能不能用」的仍是完整性校验。影响面：不丢数据、不改 schema。
  - 同批修正一处**危险的建议文案**：迁移前发现磁盘余量不足时，报错原先写「请**清理**
    数据目录下的 `data.db.rebuild-*` 归档后重试」——那正是唯一的回滚点。现在改成
    「把它们**移到别的盘**（它们是唯一的回滚点，不要删除）」。

- **修复（供应链）：`serde_json` 升到 1.0.157**。2026-12-06 发布的 RUSTSEC-2026-0649 把
  `< 1.0.157` 全判为受影呍，而仓里的 lock 当时是 1.0.154——门禁的 `cargo audit` 因此变红。
  已升到 1.0.157（补丁版本，无 API 变化）。

- **修复：压缩之后，被折叠的早期消息现在真的能看到了**。上下文压缩一直是**替换**语义——
  被摘要过的行标 `superseded_by` 但不删除，可界面上此前只有一条检查点卡，卡上写着
  「原文仍在库中，可恢复」，却**没有任何入口**能看见那批行（操作者原话：
  「这个压缩后消息完全看不到了啊」）。
  - 检查点卡上新增「加载更早的 N 条消息」：点一下就把那次压缩折叠掉的原文取回来，
    **接在压缩点上方**，与正常历史行一模一样的渲染（气泡、思考块、工具卡、提问卡）。
    时间线因此是连续的——1-200（原文）→🗜 压缩点→ 201-300（之后的消息），
    默认只读压缩点之后，更早的按需加载。
  - 按需拉取：进会话不读全量历史，点过才拉一次；前插时保持视口位置（不会把你正在看的那行推走）。
  - 查不到时说清「库里查不到」（硬裁剪降级不写正文，「从这里重发」会真删掉那段），
    不再让空列表冒充「没有消息」。
  - 细节见 `CONFIGURATION.md` §2.4「压缩后的历史按需读取」。

- **新增：生命周期钩子（hooks），直接用你已有的 claude / codex 脚本**。把已有的
  `.claude/settings.json` / `.codex/hooks.json` 原样搬过来就能跑——配置形状、stdin JSON、
  stdout 结论、`0`/`2` 退出码语义都与 claude 一致。四个时机：
  - `UserPromptSubmit`（请求发出前：可拒绝本轮、可追加上下文）、
  - `PreToolUse`（工具执行前：可拒绝、可 `updatedInput` 改参数、可追加上下文）、
  - `PostToolUse` / `PostToolUseFailure`（工具结果之后：反馈拼进结果，不可撤销）、
  - `Stop`（本轮即将收尾：拒绝 = 「还不能停」，理由作为下一条消息继续本轮，最多 8 次）。
  - 工具名按 claude 写法认（`Bash` = `run_command` / `background_run`、`Write` = `write_file`、
    `Edit` = `edit_file`、`Read` = `read_file`、`Grep` = `search_code` …），**codex 的叫法同样认**
  （`apply_patch` = 写/改文件、`update_plan` = `todo_write`、`Agent` = `dispatch_subagent`）；
  `tool_input` 给 `file_path` 与 `offset`/`limit`，`updatedInput` 按反方向换回本仓参数。
  - 落点包括 claude 与 codex 的官方位置（含 `$CODEX_HOME` 与 Windows 系统级
    `%ProgramData%\OpenAI\Codex\hooks.json`）；codex 专有的 `commandWindows` /
    `statusMessage` / `additionalContextLimit` 不实现，但会在 `GET /api/hooks` 里点名。
  - 配置**每个任务读一次**（改完下一任务生效）；`disableAllHooks` 与 `CODER_DISABLE_HOOKS=1`
    可整层关；单条超时、单事件 60 秒总预算、输出 64 KiB 全部有界。
  - 钩子命令跑在 **POSIX shell**：先找 `PATH` 上非 WSL 的 `bash.exe`，找不到再去 Git for Windows
    的标准安装位置（`%ProgramFiles%\Git\bin` 等）找——**不要求 Git Bash 在 `PATH` 上**。
    两者都找不到时用本机 shell 并在日志里 `warn` 点名（那时 POSIX 写法的脚本会失败，
    所以守卫型 hook 应写 `"onFailure": "block"`）。`GET /api/hooks` 的 `shell` 字段就是
    这个选择的结果——排查「拦了却没拦」先看它。
  - **插件（plugin）里的钩子也会装载**：`claude plugin install` 装上一个带 hooks 的插件后，
    它的 `<插件根>/hooks/hooks.json` 与 manifest 的 `hooks` 字段（`.json` 路径或内联事件表）
    直接生效，`${CLAUDE_PLUGIN_ROOT}` / `${CLAUDE_PLUGIN_DATA}` 会内联展开并注入环境变量
    （POSIX shell 用正斜杠）。启用与否按 settings 的 `enabledPlugins` 三层逐键合并，
    已安装但未提及视为启用、显式 `false` 才停用；`GET /api/hooks` 的 `plugins` 段说清
    每个插件启没启、是哪一层关的。实测样本：官方 `security-guidance`（8 条 handler）。
  - **明确不支持**：`SessionStart` / `PreCompact` / `Notification` / `Subagent*` 等事件与
    `http` / `mcp_tool` / `prompt` / `agent` 型 handler——配了会被跳过并点名；
    `transcript_path` 恒为空串（对话在 SQLite，没有 JSONL 转写）。核对入口
    `GET /api/hooks?cwd=…`，配置写法见 `CONFIGURATION.md` §3。

- **移除：宿主自带规则层（11 份 `coder-*.md`）整层删除**。以前它随二进制内嵌、启动时释放到
  `<数据目录>/rules/`，8 份 `alwaysApply` 每轮整段注入约 27 KB。现在：
  - 行为条款并入内置默认身份正文（`prompt_builtin/Default.md`）；
  - 规则与记忆的**机制说明**（放哪一层、四档怎么判定、记忆 frontmatter 有哪些键）搬成内部变量，
    经 `{{ mechanism }}` 每轮进 `<rules>`，不落盘、不作为规则文件；
  - 旧版本留在 `<数据目录>/rules/` 的 `coder-*.md` 副本在启动时自动清掉（只删该前缀，
    用户自己的规则不动）。**副作用**：选自定义角色时内置身份正文整份被替换，那批行为条款也随之不在。

- **新增：只读工具调用折叠成组**。一次任务里连着十几条「读文件 / 列目录 / 搜代码」时，
  它们折成一行摘要 `▤只读 读取 5 · 搜索 1 · 列目录 1   5 项   ok`，点开逐条展开。
  - 只折**没有副作用**的三类工具。写入、编辑、命令、MCP、外部工具始终逐条显示——
    折叠一条会改工作区的调用等于把它做了什么藏起来。
  - **有失败的组不折叠**：逐条铺开，折叠头（若用户手动收起）的胶囊显示「失败 N」。
    进行中的组也不折，折过一次就锁住（否则长只读链会随每条新调用来回弹开-收起）。
  - 历史与会话进行中（流式期）走同一套判据，刷新前后折出来的是同一行。

- **变更：`check.ps1` 支持按改动面裁剪与分片**（`-Changed` / `-Plan` / `-Shard N/M`）。
  `-Changed` 只跑本轮改动影响到的那几步（判据是 `gates.ps1` 每个步骤的 `Globs`），
  改一行 CSS 不再顺带跑 clippy 与全量 Rust 测试。
  - 三条安全阀：没有 `Globs` 的步骤永远跑；**任一改动文件不属于任何步骤的读取面 → 退回全量并点名**；
    没有改动 → 什么也不跑，并明确打印「这不等于门禁全绿」。
  - `-Changed` / `-Plan` **不落门禁收据**，`build.ps1` 仍跑全量（子集通过不能冒充全绿）。
  - `-Plan` 只打印计划；有 `GITHUB_OUTPUT` 时同时写 `gate_plan` / `gate_count`，供 CI 用同一份计划分片。

- **移除：规则与记忆的「条数上限」整族删除**。`coder` 不再因为「规则超过 50 份」或「记忆超过 60 条」
  而静默丢掉后面的条目：目录里有多少份，就进多少份。
  - 旧的症状是**写了却不生效**——`rules` 超过 50 份时后续文件被 `break` 掉，记忆超过 60 条时按
    「层优先级 + mtime」驱逐，日志里只有一行 `warn`，界面不提示。
  - 现在两者都**不截断**：规则按目录顺序全量载入，记忆按「层顺序 + 文件名」全量进索引（顺序仍然
    逐字节稳定，前缀缓存不受影响）。单条的字符上限不变（名称 / 描述 / 摘要）。
  - 代价：记忆索引与规则正文会随条目数增长，每轮 token 变多。收拾旧条目变成了写者的事
    （合并同主题、删过程叙述、过期的就地改）。

- **变更：记忆默认写项目层，不再把项目事实塞进全局层**。此前的说明是「需要跨会话稳定就写全局层」，
  于是一批项目事实（本项目的构建命令、踩过的坑、设备读数）落进了全局库，被所有无关工作区读到、
  白占记忆条数。现在判据是**事实归属**，不是目录寿命：关于某个项目的一切写
  `<工作区>/.coder/memory/`（目录没有就建），全局层只留「换到一个无关项目仍成立的机器事实」
  （工具装在哪、端口、平台陷阱、权限模型）。身份正文里那条「Memory Library · Global」也改掉了。

- **新增：定时任务（到点自动开跑）**。一条任务 = 工作目录 + 任务指令 + 排期；到点时服务端
  为它开一条专属会话并提交一轮**普通任务**——事件、终态、重启恢复、交付与手工提交完全一致。
  - 入口：设置 → **定时**。列表里有启用态、排期、下次触发、已跑次数与最近一次结果；
    新建/编辑有显式保存按钮；可以立即运行、停用、删除。
  - **排期不用写 cron**：六个预设（每天 / 工作日 / 每周某天 / 每月某日 / 每隔 N / 自定义），
    时间用原生时间选择器；填的时候「接下来（下三次）」由服务端现算并显示，
    非法排期当场显示原因——不必「保存完再看」。手写 cron 只作逃生口，原样可见。
  - 两种排期：`cron`（5 字段 `分 时 日 月 周`，本机时区，支持 `*` / `a-b` / `*/n` / `a-b/n` /
    逗号枚举，周字段 0 与 7 都是周日，日与周都限定时取「或」）与 `interval`（秒，最少 60）。
  - 触发语义：上一次还在跑 → **跳过本次**（不排队、不叠加，原因写在行上）；停机期间错过的
    时刻不补跑；排期坏掉（手改库）→ 自动停用并留原因，不会每 20 秒撞一次。
  - 触发在**服务端**（`/api/health` 的 `residents[]` 里能查到 `schedule` 这条），
    关掉浏览器照跑；前端没有任何定时器。
  - 数据：新表 `scheduled_tasks`（schema v15，旧库就地迁移、数据保留），上限 100 条；
    run 的状态不抄一份（`runs` 是唯一作者，列表现取）。
  - 端点：`GET`/`POST /api/schedules`、`PATCH`/`DELETE /api/schedules/:id`、
    `POST /api/schedules/:id/run`（详见 `docs/CONFIGURATION.md` §2.16）。

- **新增：AutoHotkey v2 静态诊断，写完 `.ahk` 自动报错给模型**。内置了 thqby 的 AHK2 语言服务
  （LGPL-3.0，原样随仓分发；来源与校验值见 `crates/app/resources/ahk-lsp/NOTICE.md`），
  新增工具 `ahk_diagnostics`：给一个脚本或目录，返回 `行:列 严重级 消息`——语法错误、
  未赋值变量、参数个数不符、缺失的 `#Include`。**不需要真的执行脚本**（那只能撞到第一处
  运行时崩溃，还要求脚本可安全运行）。
  - **自动那一路不需要模型记得调工具**：`write_file` / `edit_file` 改到 `.ahk` / `.ah2` /
    `.ahk2` 之后，宿主自己跑一次诊断，把结果接在同一条工具结果后面（干净脚本给一行
    「无错误」，有错则把清单与条数列出来）。
  - 目录模式扫两层（跳过 `node_modules` / `.git` / `target` 等），缺省诊断 20 个、最多 50 个。
  - hint（「这个符号只在这里用到」）默认隐藏并报出隐藏条数；要看看 `min_severity: 4`。
  - 「超时未判定」与「无诊断」是两种结论，前者不会伪装成后者。
  - 需要 Node ≥ 18（不在 `PATH` 上时用 `CODER_NODE` 指路）。
  - 设计取舍（为什么内置、为什么必须还原扩展目录布局、一文件一进程的实测理由）见
    `docs/DESIGN-ahk-lsp.md`。

- **修复：打开文件预览后再点「↓ 跳到最新」，预览就再也打不开了**（弹窗被滚到视口外七千多像素）。
  原因不是预览本身：弹窗的遮罩是 `position: fixed`，而它当时被渲染在**对话流那个滚动容器**里，
  容器带 `content-visibility: auto`（等价于 `contain: layout style paint`）——于是
  “fixed”变成了相对该容器、并且**跟着内容一起滚**。真机实测：打开时遮罩 rect 是
  `{top:33,w:893,h:569}`（视口 1424×805），点一下“跳到最新”后变成 `top:-7657`；
  它仍处于“开着”的状态，所以再点其它文件路径什么也看不见。现在所有弹窗都渲染到
  `document.body`（portal），与任何祖先的 `contain` / `transform` / 滚动上下文无关。

- **文件预览界面重做**：标题先给**文件名**再给目录（长绝对路径不再把文件名挤到看不见）；
  工具栏常驻位置读数（第 a–b 行 / 共 N 行 · 编码 · 截断）与**复制路径 / 复制内容**；
  代码区占满弹窗高度自己滚（不再局限 60vh），行号右对齐等宽且不可选中，悬停行整行提亮；
  读不到时给原因 + **重试**，不再是空荡荡一个大弹窗里一句红字。

- **变更：文件预览不再只能看工作区内的文件，且打开就停在目标行**：结论卡里点 `` `路径:行号` ``
  时，以前只要那个文件不在会话工作区内就一律报「只能预览工作区内的文件」——而**技能与记忆**
  （`skills/` / `memory/` / `Agents/`）全在数据目录里，刚改完它们的那一条永远点不开。现在放行三类位置：
  工作区、数据目录、以及**本会话内工具真的读写过的路径**（其余位置仍拒，不再是任意磁盘读取）；
  越界文案也改成点名这三类。同时预览窗口打开即把目标行滚到中间（窗口从目标行前 40 行起头，
  以前点开看到的是高亮行上面那一段，要自己往下找）。

- **新增（实验性）：子代理分发与执行**——模型可以把一件自包含的活派给一个**独立会话**
  里的子代理，然后自己继续干别的：
  - `dispatch_subagent(task, title?)` 派发，立刻返回子会话 id 与任务 id；`wait_subagent`
    有界等待它的结论（默认 120 秒、最多 15 分钟——超时只是「还在跑」，不是失败）。
  - 没人等的时候，子代理跑完会**自动回注一条「子代理交付」消息**（折叠卡，不是你的气泡）。
    两个出口只会交付一次：同一份结论不会在历史里出现两遍。
  - 右栏新增「子代理」块：标题（点开看它的完整过程）、状态词、当前在做什么、结论（折叠）、
    以及**停止**按钮（停的是这个子代理，它自己的会话仍可查看）。
  - 上限：每个会话同时最多 4 个在跑；子代理不能再派子代理；任务正文 ≤ 8000 字节。
    子代理与你在同一个工作区、看不到本对话的历史、也没有提问通道——需要你拍板的事
    必须留在主会话里做。
  - 子代理会话不出现在侧栏（避免与你自己建的会话混淆），入口只在右栏那块读数里。

- **一轮健壮性修复：异常收尾不再留僵尸状态**（全部是不改变正常路径的行为修正）：
  - **任务 panic 后，该会话的排队任务会继续执行**（此前一次 panic 就让队列永久停在「排队中」）；
    同时清掉本轮计数，不再随 panic 次数泄漏。
  - **非 PowerShell shell 的中文输出不再变成 `����`**：命令输出按**整段**是否合法 UTF-8 判定，
    而不是只看前 4KB（「英文前缀 + GBK 中文报错」的形状正是被它解坏的）。
  - **`status=blocked` 的交付要求真试过一次命令**：改完文件却一次也没执行就声称「被外部阻塞」
    不再放行；试过并失败仍可如实交付阻塞。
  - **回退历史（编辑并重发）会一并清除该会话的目标**，不会在重启后自己接着跑旧目标；
    目标条与待办面板也在回退后当场刷新（此前会继续显示一个服务端已经删掉的目标）。
  - **侧栏可以显示更早的会话**（底部按钮）：此前列表硬上限 500 条，第 501 条起在界面上永远不可达。
  - **错误码不再被错位映射**：DB 故障不再报成「会话忙 / 会话不存在」，回退越权仍稳定返回 404。
  - 维护轮读库失败会如实告警（以前静默跳过一批文件回收）；流式事件的裁剪改成按边界删，
    长输出不再随行数变慢。

- **「优化指令」不再把草稿里的代码当成问句删掉**：它有一道「删掉把选择丢回用户的句子」的
  兜底，判据是「以问号结尾」——而 Rust 的 `?` 运算符恰好以它结尾，`let v = load()?;` 会被
  整句删掉、回填进输入框时只剩一颗孤零零的 `;`；把这一行写进反引号时同样会被删（句首是
  中文，先前那版判据看不见）。现在整句像代码（含 `;` `{}` `=>` `::` 或 `let` 开头）或问号
  落在未闭合的行内代码段里时都不再按问句处理；真删了句子时日志会带上被删的原文，误伤可当场定位。
- **`edit_file` 的多处修改不再按「书写顺序」倒着应用**：一条消息里对同一文件改多处时，
  程序此前从**最后一条**往前写，而列表是按模型书写顺序排的——先应用的那条会改掉后面那条的
  偏移基准。表现有两种：文本被插到了别的位置（不报错），或者因落在多字节字符中间被整份拒写
  （日志里那 5 次「编辑范围非法」就是它）。现在按位置排序后应用，每条都落在它原本的位置。
  标题生成失败时日志也会带上上游的 `finish_reason` 与 token 读数（此前只有一句猜测）。

- **设置页：说明文字收窄到可读行长，读数与卡片动作各归其位**（纯视觉，无新增配置项）：
  - 说明文字（分区说明 / 字段提示 / 角色说明 / 空态）统一收窄到散文行长 `--prose-width`
    （与对话流同一口径）：1440px 下每行从 120+ 字降到约 58 字。卡片、下拉、模型表继续铺满。
  - **单列字段的控件也跟着收窄**：只有四个选项的下拉不再横跨整张卡片；开关与它的标签
    回到同一视野内（原来隔着 900px 空白，看不出那个开关属于哪一行）。
  - 「运行」分区读数表：标签列定宽 + 等宽字，读数提亮成正文色 —— 原来标签与读数之间
    隔着 380px 空白，眼睛要来回跳。
  - 「角色」分区每条角色是一张卡（这个类此前**没有任何样式**，四条角色是一堵文字墙），
    选中那条有左侧强调条与底色；来源路径在窄屏能断行（390px 下曾把整张卡撑到 498px、
    正文被顶出容器）。
  - 「集成」分区每张卡的管道信息（传输 / 生命周期 / 配置来源）单独一行：四个动作按钮的
    位置不再随名字长短在第 2 行的左端与右端之间跳。
  - 底栏说明按分区说真话（只读分区不再写「改动即时生效」）；弹窗标题只说「设置」，
    分区名不再与正文标题连着重两遍；「扩展」两栏各有一条栏头分隔线、技能条目之间留出间距；
    「预览」的无会话空态补了一个出口。

- **「优化指令」可以单独配置模型，弱模型也不再频繁失败，产物一律是已决策指令**：
  - 设置 →「模型 → 用途绑定」新增一行「指令优化」，写 `llm_polish_model`。留空 = 跟随默认模型；
    链是「优化模型 → 默认模型 → 首个可用模型」。改写是用户点一下、等几十秒的短输出调用，
    不该被迫跑在主对话那个最大最慢的模型上；绑定失效（模型被删 / 改名 / 停用）不会让按钮失效，
    只会回落默认并在设置页如实报「N 处失效」。
  - **提取失败的修复**：小参数模型交回的产物有以下形态，现在都能取到正文：参数被截断
    （JSON 不合法但正文完整）、键名写成 `text` / `content` / `optimized_instruction`、
    整段包在代码围栏或夹带说明文字里、把 `{"instruction": …}` 写在正文里而不是调工具、
    甚至直接把纯正文塞进参数。以前这些一律报「模型没有返回任何内容」。
  - **产物为空或带提问时自动追问一次**：把「上一版不合格 + 具体纠正要求」告诉模型，
    在同一条 90s 硬时限内重试一次（每次点击最多 2 个上游请求）。追问失败就如实降级，
    不会把追问失败变成一句看不懂的报错。
  - **结果里不再出现问句 / 反问 / 让你自己拍板的话**：提示词改了（含糊处由模型自己选一个
    合理的做法写成明确要求，不得写「待确认」「是否需要…」「由你决定」——旧版恰好把这些
    当成正确写法教给模型，是这条症状的根因）；仍带提问时先追问一次，最后一道是确定性删除：
    把把选择丢回你的句子删掉。删了几处会明确提示（「结果里有 N 处…已自动删掉」），
    不静默改你的字。响应新增 `repaired` / `requests` / `removed_pending` 三个读数。

- **「优化指令」的上下文按两种场景组装，会话中能看见前面的轮次与图**：
  - **新开会话**：`AGENTS.md` + 规则 + 记忆索引 + 用户原始指令。
  - **会话中**：上面四样 + **会话上下文**——只取最近 3 轮的**用户输入 / 提问决策
    （`ask_user_question` 的问与答）/ 上一轮结论（`finish_task`）**，**不整段塞历史**。
    读文件、跑命令这类工具结果一个都不进；裁剪粒度是「轮」不是「条」。
  - **图片一起交给模型**：草稿里刚拖进来、还没发出去的图优先，其次是最近几条用户输入的图，
    合计最多 4 张；仅在该模型支持视觉时发（不支持的上游会直接 400）。纯图无文字也能点「优化」。
  - 实现拆到 `crates/app/src/polish/context.rs`（`polish.rs` 已经贴 1200 行上限），
    会话上下文查询住在 `db/messages.rs`、行形状 `db::types::ContextRow`；
    「本会话上下文里的文件」下沉成 `crate::touched`（`agent` 与 `polish` 共用一份，
    避免 `polish -> agent` 与 `agent -> title -> polish` 组成模块环）。

- **会话标题生成支持单独配置模型，并且可以手动重新生成**：
  - 设置 →「模型 → 用途绑定」新增一行「会话标题」，写 `llm_title_model`。留空 = 跟随默认模型；
    链是「标题模型 → 默认模型 → 首个可用模型」，与主对话的链互不影响。标题调用是每次新建会话
    都要跑一次、后台无人在看的短输出任务，默认让它跟着主对话那个（往往最大最贵的）模型跑，
    既慢又贵。改绑只写这一个键，不会连带改默认模型。
  - 顶栏标题旁新增 `↻`：`POST /api/sessions/:id/title` 重算一次标题。它取本会话**第一条**
    user 正文，**不要求**会话仍是默认标题——自动生成只有一次机会，失败一次就永远停在目录名，
    而唯一的手动补救是手打一个（那正是想交给模型做的事）。
  - 标题调用的重试与时限收窄为 2 次 / 120s（原来跟后台 agent 轮共用 6 次、阶梯合计可等 500s 的预算）；
    思考参数显式要求**关闭**（原来只是「不发送」，对基线就思考的模型等于关不掉）。
    上游返回空标题时原文保留并记一条 warn。

- **辅助调用不再自己设 token 上限**（修「重新生成标题直接失败：上游未返回可用标题」）：
  标题调用原先封顶 64 token、指令优化封顶 2048、压缩摘要封顶 8192。基线就思考的模型会先把这点预算
  吃光，回来的 `content` 是空串——限预算的初衷（防止跑偏）一点没实现，代价是用户一个字都拿不到。
  现在三者都**原样透传模型配置的 `max_tokens`**（未设 = 不写该字段），长度在**结果**侧封顶
  （标题 24 字符、改写 20 000 字符；摘要不封顶——它永远比原文短。摘要被截断时仍 fail-closed）。

- **`/api/health` 的 `degraded` 不再由 MCP / 插件连不上触发**：`status` 与 HTTP 状态码现在只回答
  「这个进程还能不能对外服务、要不要重启它」——判据限为 `db_probe_failed` /
  `integrity_check_failed` / `resident_stalled`。外部工具连不上只报在 `mcp` / `plugins` 分区的
  `failed` / `failed_detail` 里（「运行」面板与设置页的 MCP / 插件分区同步显示失败数）。
  **症状**（本机实测）：一个 `lazy` MCP server 被按需连接过一次、握手失败后再无自动重试路径，
  界面顶部会**永久**挂着「后端降级：mcp_failed」（当时挂了 95 分钟）——而进程一切正常，
  那条提示既不会自愈、重启也修不好（坏的是外部程序），唯一效果是训练人忽略所有降级提示。
  **后果**：`GET /api/health` 不再因为外部工具连不上返回 503。要监控 MCP / 插件失败请读
  `mcp.failed` / `plugins.failed`，**不要**拿状态码当它的代理。

- **配置里写错路径的 MCP 现在被正确归为「永久失败」**：中文 locale 下这条错误长这样——
  `启动子进程 D:/…/nothing.exe 失败: 系统找不到指定的路径。 (os error 3)`——
  而分类只认英文字面量（`ENOENT` / `program not found` / `entity not found` /
  `no such file`），于是「改配置才有用」被报成 `transient`（再等等）。
  现在 `启动子进程` 前缀 + OS 错误码 `2` / `3` 也归永久；同一错误码出现在**握手**阶段仍归瞬态
  （子进程起来了，坏的是通信）。

- **MCP 连接失败现在区分「永久」与「瞬态」**：`/api/health` 的 `mcp` 分区新增
  `failed_permanent` / `failed_transient`，`failed_detail` 每条多一个 `kind` 字段。
  配置指向不存在的可执行文件（`ENOENT`）、或缺 `command`/`url` 归为 `permanent`（改配置才有用）；
  握手超时、子进程异常退出归为 `transient`（下一轮重连可能就好）。
  以前两者长得一模一样（健康读数里就一个 `failed` 计数），运维只能翻启动日志才知道该改哪儿。

- **移除 `.coder/system.md` 与 `.pi/system.md` 两个身份覆盖文件**：工作区身份文件不再被读取，
  写了不生效也不告警。主 agent 的身份只剩一条来源——角色文件（`<数据目录>/Agents/<id>.md`，
  会话级绑定或全局默认）或内置 Default。项目能改 system 的只剩追加段 `.coder/append_system.md`。
  `GET /api/prompt` 的 `role_source` 不再可能回一个文件路径。

- **移除 `.pi/skills` 兼容层**：技能只剩两层（工作区 `.coder/skills` / 全局 `<数据目录>/skills`），
  放在 `.pi/skills` 里的技能不再被发现，`GET /api/skills` 的 `dirs` 也只有两层。
  操作者要求**不再兼容其它编程工具的配置**，这两条是同一决定的两半。
  **需要动作**：若某个工作区依赖 `.pi/system.md` 或 `.pi/skills/`，把身份改写成
  `<数据目录>/Agents/<id>.md`，把技能目录移进 `.coder/skills/`。

- **内置默认身份的文件名跟显示名对齐**：`crates/app/src/prompt_builtin/worker.md` 改名为
  `Default.md`，代码内嵌、文档、规则与记忆里的全部引用同步。**只有文件名变了**：常量仍是
  `DEFAULT_ROLE`，角色 id 仍是 `worker`，已存的 `agent_role` 设置与接口路径照旧，正文一个字没动。

- **内置默认身份不再承载行为纪律**（2026-12）：`Default.md` 里原有的
  「Secrets & Sensitive Data」「No Fabricated Completion」「Failure Escalation & Stop-Loss」
  「Delivery Quality」四段与内置规则的中文条款语义重复，已整段删除——用户换一份角色文件
  就整份换掉它，纪律写在这里会在那一刻与仍在生效的规则打架。
  身份正文现在只留「我是谁、我怎么说、我有哪些工具与记忆」；行为纪律的唯一载体是内置规则
  （`coder-boundaries-and-secrets` / `coder-evidence-and-limits` / `coder-delivery` 等）。

- **不再接受「汇报进度后问要不要继续」**：内置规则要求一个任务从开工到收尾连续做完，只有
  不可逆删除 / 凭据 / 对外发布这三件事允许停下来问人；交付状态 `partial` 只留给「被外部挡住」
  （缺凭据、缺授权、缺只有你知道的值），「还剩几步要不要继续」不属于它。模型写到
  「已完成 A，还剩 B，要不要继续？」就停时，收尾追问会要求它接着做完而不是在那里等人回话。

- **内置默认角色的显示名改为 `Default`**：设置页「角色」分区与输入区的角色切换器里，
  原来叫 `Worker` 的那一项现在叫 `Default`；`GET /api/prompt` 的 `role_source` 也从
  `内置 Worker` 变成 `内置 Default`（两处同源，不会出现「下拉叫 Default、身份来源叫 Worker」）。
  **  **只有显示名变了**：id 仍是 `worker`，已存的 `agent_role` 设置与接口路径 `/api/agents/worker/body`
  都照旧，角色文件的优先级不变（工作区身份文件已在同一批删除）。**结论卡必须能被单独读懂**：内置交付规则新增一节——把结论卡单独拿给别人看，他得能回答
  「做成了什么 / 凭什么信 / 还剩什么没解决」，跑过但失败的那次也要上卡（`ok:false`），
  按默认值拍板的地方要点名，需要人接手才生效的动作（迁移、重启、重新部署、手填配置）
  写在卡上，不可逆动作写明回滚方式。交付状态 `done` 允许带缺口，但缺口必须写出来。

- **移除 Windows 原生通知与桌面壳联动**：任务结束 / 模型提问时不再弹系统通知，
  `POST /api/notify/{settings,test,event,focus}` 四个端点、`/api/health` 的 `pake` 与 `notify`
  两个读数、设置页的「桌面通知」与「桌面端」两个分区、设置项 `pake_path` 全部删除。
  `GET /api/settings` 不再返回 `pake_path`，`PUT /api/settings` 传它会 422。
  **后果**：人不在电脑前时任务结束不再有任何外部提醒，只剩回到页面时的标题徽标与侧栏圆点。
  需要强提醒就自己轮询 `GET /api/health`（进程是否活着）或 `/api/runs`。
  库里残留的 `notify_desktop` 键不再被读取，可留可删（不升 schema、不重建库）。

- **恢复「角色」切换（团队编排仍然没有）**：一个角色 = `<数据目录>/Agents/` 下的一份 `.md`，
  文件名即 id，正文整份替换 system 的 `role` 段；设置页新增「角色」分区，输入区恢复切换器。
  角色是会话级的，发出第一条消息后锁定（409）；不带会话选择时改的是新会话的默认值。
  `9a30008` 删团队编排时把角色一起删掉了，这次只恢复角色，成员子会话、委派与 `team_*` 工具
  不回来。工作区 `.coder/system.md` 仍压过角色选择。

- **内置 Worker 身份整份替换为 Coder 默认指令**：Pi 的 `APPEND_SYSTEM.md` 全文移植并改写为 Coder
  的人格与说话方式（角色锚定、防注入、跨会话连续性、交付形态），旧版「通用执行者」身份退役。
  其中任务承诺、动作边界与可反驳半径、证据与止损三块操作性条款改成**每轮注入的内置规则**——
  项目用 `.coder/system.md` 换掉身份时，这些纪律不会再跟着消失；工具获取与业务链复现、记忆沉淀与
  技能提炼两块按需读。内置的身份里不再自带一套「不许提问、必须验证」的短契约。
  `GET /api/prompt` 的 `role_source` 仍是 `内置 Worker`（该显示名后续改为 `内置 Default`，见「未发布」）。

- **彻底移除多角色团队与编排模式**：不再有 Orchestrator、角色选择器、会话角色绑定、外部子代理、
  成员子会话、委派 / 验收工具或 `/api/agents` 系列端点。所有会话固定使用内置 Worker；
  侧栏不再出现成员会话，底栏 token 与交付改动只统计当前会话 / 当前 run。
  旧数据库里的相关表与列仅为迁移兼容保留，运行时不写入、不读取。

- **修复**：往上翻着读历史时，新的工具输出会把你**强制拽回底部**。贴底跟随原先只要「
  对话行数变了」就无条件滚到底，而工具开始与工具结果落库都会改行数——于是每一次工具输出
  都等于一次「滚轮作废」。现在只有**切换会话**才无条件贴底；同一会话里内容更新时，
  只有你本来就停在底部才会跟随。

- **结论卡里的「改动」块改由宿主生成，不再让模型估算**：以前结论卡上的文件清单与加减行数是
  模型自己填的，它看不到真实变化、只能凭印象写，常常与实际差一个量级。现在每次
  `write_file` / `edit_file` 前后由宿主重读文件做行级对比，卡片上的条目与增删行数都来自真实改动；
  口径：同一文件被改多次按累计计（先加 5 行再删 5 行显示 `+5 −5`）；只统计这两个写文件工具，
  `run_command` 里跑脚本写出的文件不在账上；没真正改动（预览模式、编辑未命中、写入被拒）
  不记账。模型不用再填这一块，填了也会被真实读数替换。

- **修复：提问期间宿主重启后任务会「不问自答」继续执行**。`ask_user_question` 等用户作答时，
  进程重启会让那次工具调用只剩「声明了但没有结果」的行，恢复流程把它当成任务中断、补一句
  「结果缺失」，模型于是当作用户没回答继续跑下一条命令——界面上问题卡片还在，后台可能已经在
  执行它犹豫要不要授权的那条命令。现在重启恢复会认出「这次结束不了是因为人在作答」并**接着等**：
  卡片仍可作答、答案照常进入模型上下文；等待时限跨重启延续（不因重启重新计时），过期则按
  「等待用户回答超时」收尾而不是「结果缺失」。

- **新增「内置规则维护」判据与门禁**：操作者指出，内置规则是**系统指令**——它随二进制发给
  每一个工作区，而绝大多数工作区跟 coder 的源码毫无关系。此前写这类文件时按项目规则的笔法
  来（引本仓源码位置、本仓构建脚本），在别人那里是指向不存在路径的幽灵引用。新增
  `.coder/rules/内置规则维护.md`（判据：「删掉 `cwd` 之后这条还成立吗」＋五类错位形态），
  并加 `frontend/gates/builtinRuleScope.test.mjs` 机械拦：源码前缀、本仓构建脚本、
  编译/检查命令、本仓清单与常量、带路径段的源文件、`::` 符号分隔、设计文档引用。

- **内置规则改成「运行时 agent」口径**：之前几份是给「在 coder 源码仓库里干活的人」写的——
  讲宿主层怎么发布、引用 `crates/...` 源码路径、提 `build.ps1`。这些对在**用户自己的仓库**里
  干活的 agent 是纯噪声，已全部删除，换成它真能执行的行为条款（记忆规则也不再引用实现文件）。
- **`coder-where-rules-live.md` 换成 `coder-rules-architecture.md`**：8169 → 3177 字节。
  砍掉三段示例（其中两段还是嵌套代码围栏，在外层 ```markdown 里再也包一层 ```，渲染必坏），
  改成一份 6 行骨架 + 判据；保留四档、同名覆盖、排查顺序与路径速查。

- **交付规则与工具规则拆成两份**：`coder-delivery-and-tools.md` → `coder-delivery.md`（交付：
  唯一出口、块怎么排、凭什么说做完了）＋ `coder-tool-usage.md`（工具：命令脚本化、破坏性操作、
  读文件还是搜索、什么时候该问人）。工具侧补上「读文件切片 vs `search_code` 定位」、
  「无依赖的多调用同轮批量」与 `ask_user_question` 的该问 / 不该问 / 拒答默认值。
- **宿主规则介绍行只给未展开正文的规则**：正文已在场时不再重复列一遍（全 `alwaysApply` 时
  连引导语一起省）；数据目录层的规则路径改给**绝对路径**——原来写成 `rules/<名>`，而 `read_file`
  按会话 cwd 解析，这条路径必然失败，「按路径读全文」是空头支票。

- **注入规则重新整理**：`crates/common/build-in-rules/` 下的 `coder-*` 统一改英文名、全部
  `alwaysApply: true`（每轮整段进 `<rules>`，紧跟 `<role>`，所有工作区生效），
  内容写成行为条款与本机真实边界。
- **删掉五份不再需要的注入规则**：`coder-INDEX.md`（索引）、`coder-任务推进.md`、
  `coder-宿主规则机制.md`，以及后来补上又整份删除的配置事实页与模型列表页
  （数据目录 / 端口 / 库名 / 记忆上限 / 模型列表这些读数**以代码与实测为准**，不再写进提示词）。
- **内置技能 `coder-update-config` 整份移除**（残留的磁盘副本也删了）：程序不再内置任何技能，
  技能只来自磁盘。它守的两道事实护栏（记忆条数上限 / MCP 命名空间）随载体一起删除，
  原因写在用例文件里；记忆 frontmatter 键的那道保留，改读注入规则。
- **启动时同步改为「先删后写」**：每次启动先删掉 `<数据目录>/rules/` 下所有 `coder-*.md`，
  再按内嵌清单整份释放——不再需要另写一段「事后清扫旧文件」。用户自己的规则（不带前缀）永不读、不写、不删。
- **全局行为契约**：结论只走 `finish_task` 的结构化块、正文只写过程（不再「先写一段再重复」）；
  带引号 / 多行 / 要试错的命令先 `write_file` 落脚本、同一轮再 `run_command` 执行（避开转义问题）。

收紧到「一个需求跑到底」这一件事上：Goal 系统整体按 Qoder CN 复刻，长程任务真正缺的
两件东西（轮次刹车、停得下来的入口）都已就位。

### 新增

- **轮次预算提醒**：模型在每次回答后看到 `You have N turns left to complete the task.`，
  第一次回答后先给一段 `# Turn budget` 使用说明（与 Qoder 的 `Yfo` 同文同序）。档位表按模型
  配置 `turn_budget_limits` 下发；未配置的模型不发提醒。
- **Goal 系统按 Qoder CN 复刻**：续跑由 Stop 判定驱动（收尾前目标仍 active 就拒绝收尾、
  注入续跑提示在同一轮继续），轮次用满自动暂停，`/goal resume` 续轮。行为依据与原文见
  `docs/DESIGN-goal-qoder.md`；逐字原文副本在 `docs/goal-templates.json`，由单测逐字比对。
- **轮次上限**：设置项「默认轮次上限」（5/10/15/20/50/100/不限，缺省 20），也可用
  `/goal <目标> --turns N` 单次指定；目标条显示 `已用轮次/上限`。
- **`/goal` 回执与 Stop 判定文案逐字同源于反编译原文**：回执、工具回执、Stop 的五条 `reason`
  都提成常量并与 `docs/goal-templates.json` 逐字比对（改一个字即门禁红）；顺带修正 `Max turns:`
  在不限轮次时的措辞与「暂停失败」回执。
- **`/goal` 参数错误按原文回执**：`--turns` 非法值、只有参数没有正文、`/goal set …`（已弃用）
  都回 Qoder 原文提示，且非法轮次**不再建出目标**。
- **目标命令回执原文**：`/goal set|resume|pause|clear` 按 Qoder 原文回执；点停止会提示
  `Goal paused: <目标>. Use /goal resume to continue.`。
- **持久目标（`/goal`）**：给会话一个跨轮次的目标；模型可见 `get_goal` / `create_goal` /
  `update_goal` 三个工具；预算按「输入 − 缓存读 + 输出」计，耗尽后停在「预算用尽」。

### 变更

- **裸 `/goal` 只查看当前目标**（与 Qoder 一致），不再读取 `.coder/goal.md` 自动开跑。
- **进程重启后不再自动续跑 active 目标**：目标如实显示，仍需用户 `/goal resume` 或再发一句话。
- **`/goal resume` 只接受「已暂停 / 已阻塞」**：预算用尽、额度用尽的目标不再给「恢复」按钮
  （原文如此）；清除后重设即可。
- **`update_goal` 只能标「完成 / 阻塞」**：暂停只能由用户或停止按钮触发。

### 变更（早先条目）

- 模型可见的内置工具从 24 个降到 19 个。
- `reasoning_only` 的判定加上「本轮无工具调用」：推理模型「写一段思考 + 调一个工具 + 不写
  散文」是正常形态，此前每一轮都被记成「只输出了思考内容」——生产日志里那类告警 17% 是
  同一处误报，把真正的信号淹了。

### 修复

- **修复：点了停止之后，任务仍可能照常跑完**。
  停止与启动在毫秒级窗口里撞上时，任务状态会被「启动」那一步无条件改回运行中，
  而「你点过停止」这条记录同时被收尾流程清掉——于是任务继续执行、日志里一个字都没有。
  现在状态写入带上前置条件：已经结束（完成 / 出错 / 取消）的任务不再接受任何状态改写，
  启动时发现它已被改走就立刻停下。

- **修复：代码搜索的「最多扫 4000 个文件」对二进制与超大文件不计数**，
  于是一个全是二进制文件的目录树可以一直扫下去，界面上还显示「扫描了 0 个文件」。
  现在凡看过的文件都占名额。

- **修复：按行读取大文件时输出可能达到声明上限的 4~6 倍**。
  预算只算了正文，没算每行前面的行号；13 万行、每行一个字符的文件会交出约 1.7 MB
  而不是 256 KiB。现在行号一并计入，超出时明确告知还有多少行、用 start_line 续读。

- **改进：两处工具说明与实际行为不符**。`edit_file` 写着「默认严格逐字匹配」，
  实际默认容忍行尾空白差异；`run_command` 写着「超长时保留头尾」，
  实际字节超限时只保留尾部（报错与结论在最后）。两处描述都改成实际行为。

- **修复：编辑一个很大的文件时，内存会瞬间翻几倍**。
  编辑要把整份内容读进来做匹配，一个 200MB 的文件至少要同时存在四份；
  服务不重启，一次分配失败就是整个进程挂掉、所有会话一起停。
  现在超过 5 MiB 的文件直接拒绝并提示改用整份写入或拆分，且**在读之前**就判掉；
  同一批多个编辑也不再各自复制一份全文。

- **修复：批量编辑承诺「一个失败就全不写」，但写入阶段出错时磁盘已被改掉一半**，
  报告却仍说「未写入任何文件」。现在如实说明「磁盘处于部分修改状态」，
  并给出已落盘/未落盘的文件数，避免照着错误结论重试。

- **修复：后台任务终止失败时，界面却报告「整个进程树已杀」**。
  权限不足或进程已经不在时，清理命令会失败，但结果被直接丢弃，托盘状态照样显示已终止——
  用户以为干净了，实际仍有残留进程占着端口或文件。现在清理失败会如实说明并记日志。

- **修复：后台任务正常结束后，它启动的子进程可能留在后台没人回收**。
  命令是由 shell 起的，shell 退出并不带走它再起的进程；以前只在取消与超时两条路径上清理，
  正常结束与「shell 先被杀」两条都不清。任务记录一小时后就会被清掉，那些残留进程
  从此既没有记录也没有人管（占端口、持文件锁、吃 CPU）。现在结束与超时统一清一次。

- **改进：查询一个不存在的后台任务时，提示里补上「已过保留窗口被驱逐」这一种原因**。
  以前只说「可能服务重启了」，而同一句里列出的任务清单明明有别的任务，两个说法自相矛盾。

- **修复：上下文窗口较小（约 6.5 万 token 及以下）的模型，从来不会用摘要压缩历史**。
  触发压缩的阈值随窗口大小变，而「保留最近多少内容」是个固定值；窗口小到一定程度，
  触发那一刻的全部对话都能装进那个固定值，于是它判定「没有可压缩的内容」，
  直接退化成硬裁剪——每几轮静默删掉几 k token 的历史，模型表现为「刚才说的全忘了」，
  日志里一次压缩记录都没有。现在保留量改为「不超过待压缩内容的一半」，
  构造上保证真有内容可摘；内容本身很少（< 2000 token）时不压缩，避免白跑一次请求。

- **修复：压缩结果写不进数据库时，本轮仍按压缩后的短上下文继续**。
  于是内存是压缩后的、库里是压缩前的：下一轮从库里重建，历史又全回来了，
  模型前后看到的内容对不上。现在写库失败就放弃这次压缩，内存与库都保持原样。

- **修复：配置文件里写错一个字段，会让整份配置在下次改动时被清空**。
  例如手改 `mcp.json` 时把 `"enabled": false` 写成 `"enabled": "false"`，
  整份文件就读不出来了；这时在设置页点任何一次开关，磁盘上的配置会被覆写成空，
  一条不剩且没有备份。现在配置读不出来时拒绝写回，并提示先修好文件。

- **修复：配置文件读不出来时，已配好的 MCP server / 插件不再集体消失**。
  以前读失败被当成「配置里什么都没写」，正在用的连接被一并断开，界面显示为空。
  现在读失败就保持原样，并把文件修好之后自动恢复——不需要重启，也不需要手动重载。

- **修复：局域网访问开关在数据库瞬时读失败时会被静默关掉**。
  一次读失败就把监听切回 `127.0.0.1`，同网段设备当场掉线，日志里只有一行「已关闭」，
  与真的关掉它看不出区别。现在读失败只记一次告警，监听保持不变。

- **修复：自定义技能目录读不出来时静默回落到默认目录**，现在会留下一条告警（只报一次）。

- **修复：hook 的「只允许改工作区里的文件」这类守卫可以被一次批量编辑绕过**。
  `edit_file` 支持一次改多个文件，而发给 hook 的只有其中一个路径——守卫验过并放行，
  实际改的却是别的文件，事后也看不出区别。现在每个文件都单独过一遍 hook，
  任何一个拒绝就整批不执行。

- **修复：hook 打印太多输出时，它的拒绝会被当成放行**。采集上限是 64 KiB，
  超出的部分被直接丢掉；如果拒绝结论正好写在后面，就等于没写。现在输出超限时
  按「拒绝」处理并说明原因（让 hook 少打印 stdout，或改往 stderr 输出）。

- **修复：一次消息列表刷新失败不再把整段对话抹掉**。刷新失败时界面会重试几次（约 7 秒），
  而旧实现在这期间把整段对话连同正在流式输出的正文一起隐藏——正在读的答案当场消失，
  连「收尾时正文还没落库就不能清」这道保护也一起失效。现在保留上一次成功读取的内容，
  另在顶部出一条提示说明读数已过期。

- **修复：截断续写的正文不再重复一遍**。模型写到上限被截断、宿主接着续写时，
  收尾那一刻屏幕上会把前缀多渲染一次（读作「AAB」），直到下一次刷新。

- **修复：任务收尾那一瞬不再可能丢掉最后一轮正文**。任务结束与「消息列表重拉」
  是两个不同的时刻，旧的清理路径看见「服务端说不在跑了」就直接清掉流式副本；
  现在要确认这一轮正文真的已经进库才清。

- **修复：长任务里正在跑的工具不再被误报「已中断」**。事件日志有上界之后，
  超长任务的早期事件会被裁掉，界面据此把仍在进行的调用标成中断；现在只要任务
  还在跑就不下这个结论。

- **修复：重启打断的工具调用不再永久显示「进行中」**。宿主重启（含升级部署）时正在等的
  工具调用，结果会被补成「上次任务中断」写进历史，但界面那一行永远转着「进行中」——
  实测一条跑了 8 小时的任务里积了 16 张这样的僵尸卡（`background_wait` / `wait_subagent` /
  `run_command`），而库里那些调用早已有结果，历史行又被压缩取代，于是那片「进行中」
  成了那段历史在界面上唯一的痕迹。现在补写结果时同步补上「已结束」与「已成历史行」
  两条通知，并在每次任务启动时顺带修好旧版本留下的那些。

- **修复：嵌套压缩之后，最早那段对话也能「加载更早」了**。长会话被压缩过两次后，
  点内层检查点上的「加载更早」，那一批原文一条也不出现在时间线上，而卡片上写着
  「已加载」——库里有、模型上下文里也有，只有界面没有。

- **修复：目标、AHK 诊断两族工具不再显示成一张键值表**。`create_goal` / `update_goal` /
  `get_goal` / `ahk_diagnostics` 以前落在通用兜底卡里，折叠态那两格读数全空；
  现在能看到「3 / 20 轮 · 12 分 30 秒」与「2 个文件 · 1 个错误」。

- **修复：回退历史不再留下改动读数与执行证据**。回退把本会话的轮次整批丢弃，但
  「本轮改动」与「成功执行」两份记录按会话归属留着，于是界面会把这些已不存在的
  轮次算进来。

- **修复：删会话 / 回退历史不再让定时任务指向一条打不开的记录**。定时任务的
  「上次跑在哪」清理排在记录删除之后，一条也清不到；界面读起来像「还没跑过」。

- **修复：一次长任务不再把事件日志撑到几十 MB**。目标模式下的任务会在同一条任务里连续跑
  几十轮，每一轮的工具调用都写一条带完整参数、一条带完整结果的记录；以前只有逐字增量
  那一类受条数上限约束，其余到任务结束前完全无界（实测一条仍在跑的任务压了 12,688 行 /
  7.6 MB）。现在工具事件也保留最近 4000 条，任务结束摘要与目标事件永不裁。

- **修复：写在磁盘上的临时半成品不再永久残留**。原子写（先写临时文件再改名）在写失败、
  或进程刚好在改名之前被重启时，会留下一份 `<名字>.<pid>.<hex>.tmp`；续存的清理规则只认
  `.txt` 结尾，于是一份也没被收走——粘贴那份单份可达 5 MB，还落在你的工作区里。

- **修复：空闲页回收读不出数据时不再报「成功」**。读不到页数以前被当成「没有空闲页」，
  维护轮记成功、界面上一切正常，而库文件其实一字节没还回去；现在这一项如实记为失败。

- **修复：编辑失败时不再把整段原文铺回上下文**。`edit_file` 没找到目标片段时，以前会把模型
  给的那一整段（可能几百 KB）原样回显，而且它绕过了「工具结果统一上限」——一次失败的编辑
  能把上下文挤爆。现在只回显前 160 字符并说明总长，超限部分按统一规则落盘可回读。

- **修复：命令失败或超时而没有任何输出时，不再说「已执行成功」**。`git diff --quiet`
  这类「退出码就是答案」的命令零输出即失败，以前正文第一行说成功、最后一行说退出码 1。

- **修复：超大图片先被拒绝，而不是先读进内存**。读一张 40 MB 的位图会先吃掉约 93 MB 内存
  再告诉用户「模型不支持图片」；现在 8 MiB 以上的图直接拒绝并给出缩小建议。

- **修复：工具返回「结果正好触到上限」时不再说「这只是开头」**。一行没少却让模型以为
  要再读一遍，还白落一份副本；现在如实说「这就是全部」。

- **修复：工具参数 JSON 坏掉时，不再报成「缺少某个参数」**。模型会据此以为自己漏了字段并
  原样重发；现在明说是参数格式问题并给出原始参数片段。

- **修复：任务收尾时最后一轮正文不再闪空**。收尾有两条清理路径，其中一条（订阅被撤）绕过了
  「权威数据到位才摘流式副本」的门槛：服务端先发终态、后写库，那次重拉还没回来时界面上的
  最后一段就消失了（长会话肉眼可见，重拉失败则一直空白）。现在 run 结束一律等重拉落地，
  只有切会话 / 关闭页面才立即清。

- **修复：正文没能写进库时，界面不再把它一起删掉**。这种情况以前界面上那份是唯一副本
  （库里没有），而清理判据只看「重拉有没有报错」，于是答案当场消失且刷新也找不回来。
  现在要求后端明确声明「这段已落库」才摘掉。

- **修复：目标续跑被拦下的那一轮，用时不再凭空消失**。目标模式下每个被「还要继续」判定
  拦下的轮次，过去在进入下一轮时把计时起点一并抹掉——一次 45 秒的轮次从 0 重新起算，
  于是目标用时在「触顶自动暂停」与「正常完成」两条最常见收尾上都系统性偏小。

- **修复：目标收尾时若暂停 / 标记失败，现在会留下原因**。以前写库失败被静默吞掉，
  目标停在「进行中」而没有任何任务在跑，事后也查不到为什么；现在记一条警告。

- **修复：目标已用耗时不再被算成两倍**。一次 10 分钟的目标任务在停止或出错后显示成 19 分钟
  ——每轮边界已经记过的时长，在收尾时又被按「整段任务」记了一遍。现在收尾只补「最后一个
  轮边界到结束」那一段，用时读数、预算提示与完成回执都按真实值。

- **修复：选择文件夹的对话框出错时，不再假装「你取消了」**。对话框所在的线程崩掉时，以前
  静默返回「没有选择」（界面上就是点了一下没反应），现在如实报错并记日志。

- **修复：已删除会话遗留在队列里的条目不再一直挂在「排队中」**。会话被删与入队撞在一起时
  会留下一条没有归属的队列条目，它每轮被捞起来、又放回去，永久打转（队列计数虚高、
  日志里一直出现同一句「提交失败」）。现在入队那一步就拒绝没有会话的条目，出队后自然消失。

- **修复：同一轮任务不再被前端订阅两遍**。`App` 与 `Thread` 以前各订一次当前会话的事件流，
  于是活跃的 run 恒有两条长连接、两次状态探针，每条事件传两遍——第二份虽然被丢弃，
  但它照样触发一轮消息重拉与终态重拉。现在订阅只由 `App` 发起，`Thread` 只用 HTTP
  动作（「重试」按钮照旧可用）。

- **修复：读响应体重新受超时与取消约束**。`fetch` 拿到响应头就清掉了计时器与取消监听，
  body 是之后才读的——于是服务端写完头、body 卡住时请求永不返回也永不报错（界面一直转圈），
  切走会话也中止不了这次下载，body 传输出错抛出的还是原生异常。现在整段读取都在
  超时与取消覆盖内，出错一律归一到 `ApiError`。

- **目标条显示已走过时长**（按 Qoder 桌面目标条的原文逻辑）：`进行中` 每秒刷新，读数恒为
  三段式 `时:分:秒`（不再进位成 `2d 3h`）；暂停时停在最后一次读数。
- **轮次按「一次回答」计，长任务不再被提前截断**：一个 turn 现在等于一次模型回答加上它
  发起的工具调用（与 Qoder 同口径）。此前每发一次模型请求就记一轮，一个带十几次工具调用的
  请求会把 `已用轮次` 推到上限、任务被提前暂停。
- **目标正文不再有字数上限**（与 Qoder 一致）：只拒绝空白；粘贴整份规格书是正常用法。
  （此前 20,000 字符以上会被拒绝。）
- **目标不会再自己把自己跑成死循环**：会话里有 active 目标的普通任务一结束，收尾段过去会
  立刻再开一轮；未配置 LLM 时（mock 回复不计轮次）实测 357 条消息、目标轮次一直不动。
  现在只有「收尾窗口里确实挂起过续跑」才放行一次，队列里用户排的任务优先。

- **长任务不再被轮次数截断**：删掉「单任务最多 120 轮」的硬上限。它会在一轮正常的
  多文件重构还没做完时把任务标成失败，`/goal` 也随之落到「阻塞」——明明没人喊停、
  也没有真正的错误。现在任务只由取消、完成、预算与真实错误停下。
- **通知不再替服务端作证**：收尾/提问通知只上报「哪条任务」与「人是否在看」，终态、
  会话标题与提问正文全部由服务端现查。此前后端照抄前端上报的 `status` / `title`，
  一句过期的「任务完成」会被原样播成系统通知——而库里那条可能是失败。
  旧客户端多报字段现在会当场被拒（422），不再「200 但字段被静默丢失」。
- **终态不再伪造消息行**：任务收尾改为等权威消息重拉成功后才摘下流式视图。
  此前会往消息缓存塞一条本地编造的占位行；一旦那次重拉失败，它会长期留在界面上冒充历史，
  刷新后又消失。

- 数据库升级到 v7：只删掉 `session_messages`（跨会话信箱，派生数据），会话正文与配置一行不丢。
- **移除数据库迁移层**：schema 版本不符时不再逐级补列，改为先 `VACUUM INTO` 归档成
  `data.db.rebuild-<时间戳>`、再重建空库。**升级会丢历史会话，但旧库永远留一份可读副本**；
  `/api/health` 的 `db.last_rebuild_stamp` 直接报出归档时间戳。

### 移除

