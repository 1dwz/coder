# 右栏读数（待办 / 队友 / Git / 运行）

> **时效定位**：**现状描述**（2026-11 起）。可变具体值（端点、字段名、常量、上限）
> 一律以 `crates/app/src/workspace/git/mod.rs`、`crates/app/src/platform/db/todos.rs`、
 > `frontend/src/features/panels/Aside.tsx` 与 `.coder/memory/` 为准，本文只记设计取舍。

## 1. 要解决的问题

操作者原话：「右侧改为展示 todo 和 git 状态」。

改造前的右栏是**一块「状态」**：三张指标卡（内存 / 运行时长 / 库体积）+ 一张六行
键值表（连接 / 运行中 / 排队 / MCP / 插件 / 构建）。两处实测结论促成了重排：

1. **抬头第一眼看不到「这次任务在做什么」**。机器面读数（内存 110 MB、运行时长 8h42m）
   从不变化，也不影响任何决策；而「剩几步待办」「工作区有没有未提交改动」
   这些才是用户一分钟内会看很多次的东西。

## 2. 四块读数与排序依据

| 块 | 回答的问题 | 数据源 | 轮询 |
|---|---|---|---|
| **待办** | 这次任务还剩哪几步？ | `GET /api/sessions/:id/todos` | 5s |
| **队友** | 我派出去的活跑得怎样了？ | `GET /api/sessions/:id/subagents` | 5s |
| **Git** | 工作区有未提交改动吗？ | `GET /api/sessions/:id/git` | 8s |
| **运行** | 服务还健康吗？跑着几个任务？ | `/api/health` | 6s |

当前 `Aside.tsx` 另有一块 **后台任务（本会话）**（`GET /api/tasks?status=running&limit=10&session_id=<sid>`，4s）。
不传 `session_id` 的全局清单只在设置 → 运行（`Runtime.tsx`）：右栏回答的是「我当前会话还有哪些命令在跑」，
不是「整台服务器上有哪些命令在跑」（后者会让人分不清归属、还可能误杀别的会话的进程）。
排序是**工作面在前、机器面在后**：前三块随任务变化，最后一块是趋势读数。
机器面没有被删掉——「故障可观测」的唯一界面入口就是它（7x24 标准）。

**队友为什么必须在这里有一块**（2026-12）：队友跑在独立会话里，而那个会话不进侧栏
（`groupByWorkspace` 按 `parent_session_id` 过滤成顶层项）。也就是说「派出去之后主视图
看不到任何进展」是它的默认状态——这块读数不是附加面板，是那个功能在界面上的唯一可见面。
它的状态 / 结论 / 活跃数**全部由服务端算**（`crates/app/src/engine/subagent/report.rs::list`），
前端只做投影；运行中的队友不展示结论（那是过程稿，见 `DESIGN-subagent.md` §6）。
队友行选提供停止（`api.cancel`，仅 `pending`/`running` 且有 `run_id`）、删除
（`api.deleteSession`，3 秒内二次点击确认）、终态摘要展开与失败原因（`error` 字段）；纯函数判据在
`features/panels/teammate-row.ts`（门禁 `gates/teammate-row.test.mjs`），中文状态标签与颜色档
与工具卡共用 `src/text/teammate.ts`。

## 3. 三个关键取舍

### 3.1 待办清单为什么落表（`session_todos`），而不是从 `messages` 里捞

`todo_write` 的输出已经作为 tool 消息落在 `messages` 里，看似「再查一次表」是多余的。
两个真实原因否决了那个方案：

1. **压缩会把工具行藏起来**。压缩采用替换语义（`superseded_by`），一条较早的
   `todo_write` 结果行被折叠后，`list_messages_filtered(.., false)` 就再也看不到它——
   右栏会显示「本会话还没建清单」，而模型手上明明有一份清单在推进。
2. **判不出「这份清单属于哪次任务」**。`messages` 没有 `run_id` 列，而
   「清单是否还属于当前这次任务」正是界面要不要标「上次任务」的依据。反查最新 run
   再比时间是猜：会话里跑过 A（有清单）、B（没清单）时，猜法会把 A 的清单标成 B 的。

因此 `session_todos` 一行一个会话（主键就是 `session_id`）：规模上限 = 会话数，
且随 `delete_session_rows` 级联删除（`platform::db::todos::tests::删除会话时清单一并回收` 钉住）。
写入点唯一在 `todo::execute_and_persist`，且**只有 `ok:true` 且非 no-op（`unchanged:false`）的调用才落库**——
一次被拒的调用（如 status 写错）没有改变任何清单状态；清单没变（深度相等）也不写库。

### 3.2 Git 读数为什么在后端，且必须 `--no-optional-locks`

前端拿不到仓库状态：仓库在**服务器**的磁盘上（与 `SessionRow.cwd_exists` 同一条理由）。
后端跑 `git status --porcelain=v2 --branch --untracked-files=normal`，三条硬约束：

1. **只读、不写盘**。不带 `--no-optional-locks` 时 git 会拿 `index.lock` 去刷新 index——
   那是一次**写**，且会与用户同时跑着的 git 命令抢锁。本机 git 2.55 实测：带上它完全
   不碰 index。
2. **有界**。三处上限：进程超时 3s、输出 4 MiB、列出 40 条（超出报 `more` 计数）。
   没有上限时，一个几十万未跟踪文件的工作区会让一次 HTTP 请求变成内存事故。
3. **不冒充**。「不是 git 仓库」是**事实**（`ok:true, repo:false`）；「git 超时 / 起不了
   进程 / 输出过大」是**故障**（`ok:false, error`）。两者在界面上必须是两句话——
   把故障说成「你的工作区很干净」正是本仓明令禁止的「读不到 ≠ 0」。

用 `--porcelain=v2` 而不是 v1：v1 的 `XY path` 对含空格的路径没有转义（靠
`core.quotepath` 加引号又依赖配置），而 v2 字段位置固定、路径在最后一段，
`splitn` 即可安全切分。另加 `-c core.quotepath=false` 让中文路径以原文输出
（默认会转成 `"\344\270\255..."`，界面上就是一堆八进制转义）。

**解析器的位置偏移是这条链路最脆的地方**：`1` 行的字段是
`1 XY sub mH mI mW hH hI path`，两次 `next()` 之后还要 `nth(6)` 才是路径——
少算 1 位就会把 40 位 sha 当成文件名（实测发生过，而界面上只表现为「文件名全变成哈希」）。
因此解析器是**纯函数**并有真实输出原文的用例（`git::tests::解析真实porcelain_v2输出`）。

#### 3.2.1 按工作区裁剪（2026-11 操作者报「有问题啊 不是工作路径 的git！」）

`git status` 报的是**整个仓库**。会话的工作区常常只是仓库的一个子目录（典型：仓库在
用户主目录，工作区是 `~/proj/x`），不裁剪就会把与它无关的几千个改动摊出来——
实测截图：某个工作区只有 3 个自己的改动，右栏却报 `已暂存 3 / 未暂存 2301 / 未跟踪 19`，
前十几行全是 `.agents/skills/...`。那不是读数不准，是**答错了问题**：右栏要答的是
「你这个工作区有什么没提交」。

裁剪判据（三处实测决定，**别改成 pathspec**）：

1. `git status -- <工作区>` 看似最直接，但**路径写错时 git 静默返回空 + 退出码 0**
   （实测：`-- WORK` 大小写不合 / `-- nosuchdir` 都得到「无改动」）。把「我没匹配上」
   显示成「工作区很干净」是本仓最不能接受的一类谎话。
2. 因此在**仓库根**跑 status（路径相对根、无 `../`），再用
   `git rev-parse --show-prefix` 拿到的工作区相对前缀过滤条目。前缀由 git 自己算，
   大小写与符号链接都已归一（实测 `work/` / `work/sub/` / 空串三种形态）。
   前缀拿不到时**报错**而不是退回「不裁剪」——「读不到范围」与「范围内没改动」是两件事。
3. `--untracked-files=normal` 会把未跟踪**目录**折叠成一行（`? work/mine/`）。
   前缀过滤必须把被折叠的那一行**算进本工作区**（`in_prefix` 的
   `path.starts_with(prefix) || prefix.starts_with(path)`），否则「新目录里有一堆文件」
   会被判成「没改动」——而那恰好是最该被看见的一类改动。

载荷里两个字段把这件事**说出来**：`scope`（裁剪前缀，`""` = 整个仓库）与
`out_of_scope`（工作区外的改动条数）。藏而不说等于让用户以为仓库是干净的。

## 4. 界面纪律

- **读不到 ≠ 0**：任何读数拿不到时写「读不到」/ 整块不渲染，绝不写 0。
  当前前端（2026-12 重写后）由 `features/panels/Aside.tsx` 的「读不到…」分支承接；
  旧树 `Panels.test.tsx` 的「读不到 ≠ 0」用例已随重写删除。
- **事实与故障分开**：Git 块 `repo:false` 走 hint 语气、读取失败走 err 语气；
  旧树 `feedbackVisibility.test.mjs` 静态门禁已随重写删除。
- **两种空态分开**：待办「还没建清单」与「读取失败」是两句话（当前无独立门禁）。
- **`active:false` 必须标「上次任务」**：否则用户以为当前任务正按历史清单推进。
- **`ahead/behind = null` 写「无上游」而不是 `↑0↓0`**：0 会被读成「与远端齐平」。
- **状态双通道**：待办用字形（○ 未开始 / ◐ 进行中 / ✓ 已完成；qwen 三态，旧 `cancelled` 已删除）+ 颜色；
  健康态用文字 + 圆点（圆点 `aria-hidden`，读屏已读到文字）。
- **右栏自身不得横向溢出**：待办正文与 git 路径都是长字符串，
  一条 `nowrap` 就能把 268px 的列顶到几千像素，而整页 `scrollWidth` 不会超标
（溢出被 `.panels` 自己的 `overflow:auto` 吸收了）。真实浏览器手工验收时量这一条
（原 `ui-polish-check.mjs` 已随旧树删除）。

## 5. 这次一并修掉的缺陷：上游重试横幅不消失

操作者报（截图）：「上游 超时，第 1/6 次重试（09:23:13）… 这个成功之后也不会消失」。

根因不在渲染，而在**归约的判据集合**：`retry` 原先只在 `error` / `cancelled` / `done`
三个**终态**里被清空，而重试成功的路径是「上游恢复 → 继续流式输出」，
**一条终态事件都没有**。于是横幅挂到任务结束，用户看到「它在重试第 1 次」定格几十分钟。

修法：`reduce` 外面包一层 —— 只要有「正文 / 思考 / 工具 / 用量」流出，就认为上游已恢复
并清掉 `retry`（`RETRY_CLEARING`）。不把这四个 `retry: null` 抄进四个 `case` 里：
那是四份判据，漏一处就退化成旧缺陷，而漏掉的那一处不会有任何报错。

判据互补性由两条用例钉死：一条守「恢复后必须清空」，一条守「重试途中不得清空」
（`retry` 事件本身、旁路事件如 `session_title`、未识别类型都不得清）。

## 6. 验证

| 层 | 用例 / 门禁 |
|---|---|
| git 解析器 | `git::tests`（真实输出原文、空格路径、重命名 TAB、冲突行、`(initial)`、detached、畸形行） |
| git 工作区裁剪 | `workspace::git::tests::前缀匹配按段而不是字面量开头` / `折叠的未跟踪目录仍算本工作区` / `展示路径相对工作区` / `工作区在仓库子目录时只报本工作区的改动` / `工作区是仓库根时不裁剪` |
| git 端点 | `workspace::git::tests::非仓库目录返回repo_false而不是错误` / `真仓库的改动计数与文件清单` / `干净仓库的计数是零而不是读不到` / `目录不存在返回失败而不是干净` |
| 待办存储 | `platform::db::todos::tests`（覆盖式写、级联回收） |
| 待办端点 | `api::routes::tests::会话待办端点三种形态都分开报`（真 HTTP 栈，含 404 分流） |
| Git 端点 | `api::routes::tests::会话git端点在非仓库目录上不是错误`（真 HTTP 栈） |
| 右栏渲染 | 重构后无独立单测（`features/panels/Aside.tsx`） |
| retry 归约 | `frontend/gates/sse.test.mjs`（直接 import `api/sse.ts`：notice 按 SSE id/seq 幂等、retry/streamError 清理、openRun） |
| 真实浏览器 | 手工验收右栏：块标题顺序、指标卡、圆点、自身不溢出（原 `ui-polish-check.mjs` 已删） |
| 静态契约 | 无机械判据（原 `feedbackVisibility.test.mjs` 已删） |

**反向对照（已实测）**：
- 把 `git/mod.rs` 的「不是仓库」改成 `ok:false` → `非仓库目录返回repo_false而不是错误` 红；
- 把 `report` 里的 `in_scope` 过滤去掉（`filter(|_e| true)`）→ `工作区在仓库子目录时只报本工作区的改动` 红，且失败读数正是缺陷原状（`changed: 4` 且混入 `outside.txt` / `work/other.txt`）；
- 把 `applyEvent` 的 `RETRY_CLEARING` 清除逻辑注掉 → `sse.test.mjs` ①② 红；
- （旧树记录）把 `Panels` 的 error 分支改回一句固定文案 → 当时由 `feedbackVisibility.test.mjs` 守红；该门禁已随 2026-12 重写删除，当前无机械判据；
- 把 `execute_and_persist` 里的 `save_session_todos` 删掉 → `合法清单落库且工具回执不变` 红
  （这条守的是「`engine/agent/tool_round` 有没有接线」：改回 `execute(&args)` 时工具照旧
  `ok:true`、模型照旧推进，**没有任何报错**，只有右栏永远显示「还没建清单」）。

## 7. 未覆盖 / 已知边界

- **git 读数不含 submodule 与未跟踪目录内部**：`--untracked-files=normal` 把未跟踪
  目录折叠成一行（这是有意的：`--untracked-files=all` 在 `node_modules` 未忽略的仓库里
  会输出几十万行）。
- **不做 git 写操作**：右栏只读。暂存 / 提交 / 切分支一律走模型工具或用户自己的终端。
- **待办只保留最新一份**：`todo_write` 是覆盖式语义，存历史会制造第二份真相。
  需要「这个任务当时怎么计划的」请读会话流里的 tool 结果行。
