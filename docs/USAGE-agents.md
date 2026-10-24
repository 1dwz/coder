# 子代理类型（Agents）使用指导

Coder 的「子代理类型」机制：主 agent 派发子任务时，通过 `spawn_subagent` 的 `agent` 字段指定
**用哪一种子代理**执行。内置两类，并支持 `.coder/agents/*.yaml` 自定义。

> 本文只讲**类型机制**。派发本身的参数、并发与重试语义见 `docs/CONFIGURATION.md` §4；
> 文档分层与索引见 [`README.md`](./README.md)。

---

## 1. 一分钟上手

`spawn_subagent` 的 tasks 每项可带 `agent` 字段：

```json
{
  "tasks": [
    {
      "name": "定位配置读取点",
      "description": "找出 X 配置在代码里的读取位置",
      "task": "在 crates/ 下搜索 X 的读取点，按 路径:行号 列出（不要写分析报告）",
      "agent": "explore"
    },
    {
      "name": "批量改名",
      "description": "把文档中的旧名称统一替换",
      "task": "在 docs/ 下把 X 改名为 Y，报告改动文件清单",
      "agent": "general"
    }
  ]
}
```

- `agent` 缺省 = `general`（通用子代理）。
- `agent` 指定的类型不存在 → 回落 `general` 并记 warn，任务不中断。
- 要**后台执行**：顶层加 `"background": true`。工具立即返回 `batch_id`，主 agent 可以先结束本轮；
  之后用 `subagents_status` / `subagents_wait` / `subagents_cancel` 查询、等待、取消。
- 要**嵌套派发**：默认深度 2（主 → 子 → 孙），到达上限的会话不再拿到 `spawn_subagent`；
  深度与单根预算由设置页 `subagent_max_depth`（1–3）/ `subagent_max_runs_per_root`（1–200）控制。
- 要**独立工作树**：任务项加 `"isolation": "worktree"`。子代理在独立 git worktree 执行，
  结束后产出补丁文件（`<数据目录>/subagent-patches/<run_id>.patch`）与 `diff_stat`，**不自动合并**；
  主工作区必须干净，否则会拒绝并提示先提交或改用 `shared`。

---

## 2. 内置子代理类型

| 类型 | 名称 | 只读 | 适用场景 | 纪律 |
| --- | --- | --- | --- | --- |
| `general` | 通用子代理 | 否 | 需要**落地改动**（改文件/跑命令）、或无明显领域纪律的批量处理 | 先复述目标→执行→给结论；唯一能动手的类型 |
| `explore` | 探索子代理 | **是** | 要快速知道**东西在哪**（哪个文件、哪一行、叫什么） | 广度优先，输出 `路径:行号` 清单与一句结论，**不写分析报告** |

**怎么选**（主 agent 收到的类型清单里也写着这几条）：

- 要改东西 → `general`；`explore` 干不了落地改动。
- 只想知道东西在哪 → `explore`。要**对比、根因、能追溯的结论**，由主 agent 自己查（或另建一个自定义类型）——
  `explore` 只给定位结果，不给证据链。

**只读类型靠 `tools` 真门禁兜住**（2026-10-09 起）：`explore` 的 `tools` 只列
`read_file` / `list_dir` / `search_code`，宿主按它裁剪——名单外的工具**既不下发也不可执行**。
要自己造只读类型，同样只要把写类/执行类从 `tools` 里去掉即可，不必依赖父任务。

**「能力边界由类型决定」是本机制的单一来源**：父任务**不**影响子代理的工具面。
父任务只读时，它派出的 `general` 仍能按自己的类型写文件；反过来，父任务全能力也不会让
一个只读类型拿到写类工具。想让某种子代理写不了文件，就去改它的类型。唯一的跨层约束是
**递归深度**：到达 `subagent_max_depth` 的会话不再下发 `spawn_subagent`，详见 §1。

**内置只有这两类。**其余都是工作区/全局自定义类型（本仓就带一个 `reviewer`：
`.coder/agents/reviewer.yaml`，只读缺陷审查）——它们在运行时一并出现在「可用子代理类型」清单里，
但**不是内置项**。别把清单里的自定义类型当内置去改 `agents.rs`；也别反过来把内置类型写成文件
（同名会被忽略，见 §3.1）。某个工作区实际有哪些类型，以 `GET /api/agents?cwd=…` 为准。

---

## 3. 自定义子代理类型

### 3.0 两条等价入口

1. **手写** `<工作区>/.coder/agents/<类型名>.yaml` 或 `<数据目录>/agents/<类型名>.yaml`（格式见 §3.1–3.2）；
2. **设置页「子代理」分区**（或 `PUT /api/agents/:name`）：与手写写的是**同一个文件**，两条路等价。

界面上能做的事与手写一一对应：新建/编辑（`description` / `when_to_use` / `tools` / 指令正文）、
切作用域（项目级 / 全局）、删除该层文件；**内置类型只读**（后端 `PUT` 也 400，见 §3.4）。

**新建是两步，但不必先想好名字**：点顶栏「＋」→ 填类型名并选落点（项目级 / 全局）→ 点「新建」，
界面立刻出现一整张可填的表单（下拉里标着「未保存」），填完点「新建类型」才真正写入文件。
中途放弃点「放弃改动」即可，草稿不会留下半份文件。

**新建时可以「复制自」某个现有类型**（含内置类型——它们只读但**可复制**，而且是最有参考价值的
样板：内置只读类型 `explore` 的 `tools` 恰好就是「只读」该怎么写）：

- **复制**：指令正文 + `tools`（真门禁的名单）；
- **不复制**：`description` 与 `when_to_use`。它们是**选型依据**（注入主代理类型清单，
  是模型决定「用哪个类型」的全部信息）——照抄会让两个类型在清单里长得一模一样，
  模型无从区分、用户也看不出哪个是变体，必须重写。

新建表单的名字判据（见 `frontend/src/definitionNames.js`）：

| 情形 | 判定 | 为什么 |
| --- | --- | --- |
| 命中内置名 | **拦**（文案说「不可改写」） | 后端 `PUT` 一律 400，说「会覆盖」是假的 |
| **目标作用域**已有同名 | **拦**（保存会整份覆盖它） | 想改它请在下拉里选中它再改 |
| **另一层**已有同名 | 不拦，只提示 | 后端就是写目标层那一个文件，**这是合法的本层新建**（项目级优先）；旧实现拿全量清单查重把它误拦了 |

### 3.1 位置与命名

```text
<工作区>/.coder/agents/<类型名>.yaml     # 项目级（优先）
<数据目录>/agents/<类型名>.yaml          # 全局（默认 %APPDATA%\coder\agents\，跨项目兜底）
```

- 同名优先级固定为**内置 > 工作区 > 全局**（`agents::collect` 以先出现者为准），
  因此自定义**不能覆盖内置类型名**（`general`/`explore` 写了会被忽略），
  但工作区可覆盖全局同名。
- 一类型一文件：`<类型名>.yaml`。**只认 `.yaml`，不读 `.md`**（两种格式共存就会出现
  「我改的这份到底生不生效」的分叉）；读取时机为每次派发时扫描，增删文件即时生效。
- **类型名会变成文件名**，因此只允许字母数字与 `-` `_` `.`（≤64 字节），且**不得以 `.` 开头**。
  `GET` / `PUT` / `DELETE` 三个入口都校验——名字会被拼进路径，`../x` 这类值必须被拒。

**作用域的 cwd 要求（三个入口一致）**：`scope=global` **不需要 cwd**（全局层不依赖工作区），
只有项目级才需要（`cwd` 或 `session_id` 二选一）。这条对 `GET` / `PUT` / `DELETE` 都成立——
「写全局不要 cwd、删全局却要」是不允许的（那样 cwd 不可用时全局定义反而删不掉，
被一个与它无关的参数卡住）。
  点开头的名字额外被拒的理由：`agents::scan_dir` **跳过点开头的文件**（那是编辑器与系统留下的
  `.foo.yaml` 一类），允许它保存就等于允许一次「保存成功、清单里没有、文件却躺在磁盘上」的静默失败。
  写入侧与读取侧的口径必须一致，由 `agents_admin/tests.rs::写入的名字必须能被读回` 钉住
  （它遍历若干名字，逐个断言「PUT 成功 ⇒ collect 读得到」）。

### 3.2 文件格式（YAML）

一个文件 = 一个类型，**YAML**（`serde_yaml` 解析，结构体是 `agents::AgentYaml`）。
只认这五个键：`name` / `description` / `when_to_use` / `tools` / `instructions`。
**写错的键会报错并跳过整份文件**（`deny_unknown_fields`）——不宽容，因为「键名写错但文件
照常加载」的结果是用户看着自己写的那行被默默忽略。日志里会有一条 `warn` 带上文件名与解析错误。

```yaml
name: 数据库迁移专员
description: 负责 schema 迁移脚本的编写与验证
when_to_use: 需要新增/修改表结构、写迁移脚本时
tools: [read_file, write_file, run_command]   # 可选；缺省/空 = 不限制
instructions: |
  你是数据库迁移专员……（整段正文即该类型的子代理系统指令）
```

| 字段 | 必填 | 缺省行为 |
| --- | --- | --- |
| `name` | 否 | 回退为文件名（去 `.yaml`）；也是 `agent` 字段的匹配值 |
| `description` | 否 | 回退为 `instructions` 首个非标题行；注入主 agent 的类型清单 |
| `when_to_use` | 否 | 清单中「何时用」提示，辅助模型选型 |
| `tools` | 否 | 工具名数组；缺省/空 = **不限制**。**它是真门禁**（2026-10-09 起）：子代理的 `run_exec` 按它裁剪——名单外的工具既不下发也不可执行，执行期由同一个 `Pipeline::check` 再拒一次。写法支持 `mcp__<server>__*` / `ex__<plugin>__*` 前缀通配 |
| `instructions` | **是** | 角色指令正文。空则整份定义被跳过（经 API 保存会被 400 拒） |

`instructions`：**这段**即该类型系统提示词的**第一部分**（角色定义），运行时作为那个子代理
system 消息的主体（环境与项目上下文由宿主接在别处；不再拼进任务正文）。

用 YAML 而不是「frontmatter + markdown 正文」的理由（旧格式的缺陷已实测）：
旧实现按行解析头部，于是「指令里含一行 `---`」就能提前结束头部，而**任何含换行的字段值**
都会顶出新的键（`description: "第一行\n第二行"` 读回时哪个生效取决于解析顺序）。
那些缺陷当时靠 `flat_value` 把值压成单行来绕，代价是用户写在描述里的换行被默默吞掉。
YAML 把这些交给解析器：字符串里可以随便换行，字段边界不再依赖行首记号。

> **模型不在定义文件里配**（写 `model:` 会因未知键而**报错跳过整份文件**）：
> 子代理用哪个模型在**设置 → 子代理 → 模型**（或设置 → 模型 → 用途绑定）里配，
> 存取 `settings` 表的 `subagent_models`。解析链（左优先）：类型专属 → 子代理默认 →
> 父会话级指定 → 默认模型。
> 详见 `docs/CONFIGURATION.md` §1.1.1 与 `.coder/memory/模型配置与用途绑定.md`。

### 3.3 上限与容错

| 项 | 值 |
| --- | --- |
| 单条正文 | 不设长度上限（原样保存与读取，不截断） |
| 类型总数 | ≤ 60（`MAX_AGENT_COUNT`，超出则忽略剩余文件并记 warn；内置 2 个恒存在且计入该上限） |
| 描述/何时用 | ≤ 200 字符（`DESC_MAX_CHARS`，超出截断） |
| 单批次任务数 | ≤ 25（`subagent::MAX_TASKS`，超出直接报参数错误，不静默截断） |

空定义（无正文）跳过；重名跳过后者；目录不存在返回仅内置两类——均不报错、不阻塞 agent 循环。

**正文不设长度上限（改类型时最该知道的一条）**：手写文件与经设置页/API 保存都原样读取、
原样写入，不截断、也不因长度报错。唯一的内容校验是**空正文**：经 API 保存会被 400 拒，
手写一个空正文文件则会被解析侧静默跳过（用户看到的现象是「我刚建的类型不见了」）。

### 3.4 内置类型不可改写（但可以另建一个变体）

正确值：`PUT /api/agents/<内置名>` → **400**，且**不落盘**；设置页也不给编辑/保存/删除入口。

- 判定用 `agents::is_builtin_name(name)`（内置表逐名字比对），**不是**看当前解析结果里那条的
  `builtin` 标记——手写一份覆盖文件后仍要认得出它是保留名。
- 手写 `<内置名>.yaml` **不会生效**（`agents::collect` 先去重，内置永远在前）。
  因此子代理侧没有「回落到下一层」这回事，
  删掉一个自定义类型它就是消失了，不会回到某个内置定义。
- **但「被忽略」不再是静默的**：`GET /api/agents` 的 `shadowed` 数组如实列出这些文件
  （含路径与原因），设置页「子代理」分区渲染成告警块。层级冲突（项目级 vs 全局同名）
  走同一条通道，只是原因的**下一步动作不同**（一个无解、一个要删掉上层那份）。
- 定制变体的正路：新建一个不重名的类型（名字任意，由模型在 `agent` 字段里选用）。

解码口径与规则/身份文件一致（支持 BOM / UTF-16 / GBK），因此中文 Windows 上用编辑器另存成
ANSI/GBK 的定义文件不会被整体丢弃。

---

## 4. 注入边界与清单

- 主 agent 的系统提示注入「可用子代理类型」清单（**仅元数据**：名称 + 描述 + 何时用），
  帮助其决定 `agent` 选型；**指令正文不进主 agent 上下文**。
- 子代理运行时：其**类型系统提示词**作为该子代理的 system 消息，在独立子会话中执行。

### 4.0 生效工具预览（「这个类型实际能调用什么」）

设置页「子代理」分区的表单底部有一个**「生效工具预览」**块（内置类型也能看），
也可以直接调 `GET /api/agents/:name/effective?cwd=`。

预览的判据与真实下发同源（`agent::assemble_tool_defs` + `Pipeline::check`）：

| 前提 | 子代理 |
| --- | --- |
| 工作区只读回退 | 目录不存在时写类工具被禁（`layer="workspace"`） |
| 能否派生子代理 | **否**（限深 1，候选集里没有 `spawn_subagent`） |
| 长期目标 | 否（子代理跑在自己的新会话里） |
| 工具白名单 | **该类型自己的 `tools`**（`layer="agent_type"`） |

响应里这些前提**如实回显**（`workspace_missing` / `allow_subagents` / `goal_active`）：
差异本身在离线测试里可能不可观测（`spawn_subagent` 只在子代理 runner 已注册时才进候选集，
而那是进程级单例）——**不自报前提的话，「限深 1 被误传成 true」这类改动会一直绿灯**
（本轮实测踩到过这个假绿）。

前端还会顺手算出**「名单里哪些项命中不了任何工具」**——那是配置唯一的静默失效形态
（写错一项，工具只是静默消失，不报错）。它把「名字写错」与「来源没接上」分开：
`mcp__github__nope`（server 已连接、确凿不存在）与 `mcp__gitlab__x`（server 未连接、
此刻无从核对）的下一步动作完全不同。

预览**只读且不连接外部服务**：未连接的 MCP server / 插件状态如实列出，但不会被它顺手拉起来。

### 4.1 被忽略的定义文件可以直接删

`GET /api/agents` 的 `shadowed[]` 每项带 `file` / `name` / `winner` / `reason` / **`scope`**。
`scope` 由后台给出（它知道文件在哪一层），界面**不按路径反推**——反推的后果是删错层。
设置页据此在告警块里给一个「删除这份文件」按钮：说清「这份文件不生效，不需要就删掉」却不给删的
入口，等于让用户自己去文件管理器找路径，而「改了个没反应的文件」最想做的正是删掉它。

| 内容 | 主 agent | 子代理 |
| --- | --- | --- |
| 类型清单（名称+描述+何时用） | ✅ 注入 | ❌ |
| 类型指令正文 | ❌ | ✅ 注入 |
| **类型 `tools`（真门禁）** | ❌（不进上下文） | ✅ 由宿主按它裁剪下发集合 |

> 最后一行是关键：`tools` **不是**注入给模型的文字，而是宿主真正执行的裁剪判据。
> 它不出现在主 agent 的上下文里（主 agent 不需要知道子代理能调什么），
> 只在下发与执行两侧生效。

---

## 5. 查询 API

```bash
# 列出工作区可用子代理类型（含指令正文）
curl "http://127.0.0.1:7610/api/agents?session_id=<sid>"
# 或直接指定工作目录
curl "http://127.0.0.1:7610/api/agents?cwd=D:/proj"
# → {"dir":".coder/agents","global_dir":"C:\\Users\\<用户>\\AppData\\Roaming\\coder\\agents",
#    "agents":[{"name":"general","description":"...","when_to_use":"...","tools":[],
#               "builtin":true,"source":"builtin","file":null,"origin":"builtin",
#               "has_instructions":true,"instructions":"..."}, ...]}

# 单个类型的完整定义（未知 → 404）
curl "http://127.0.0.1:7610/api/agents/reviewer?cwd=D:/proj"

# 生效工具预览（只读）：派给它一个任务时它实际能调用哪些工具、被哪一层拦下
# → {"subject":"agent","agent":"explore","declared_tools":["read_file","list_dir","search_code"],
#    "unrestricted":false,"mode":"default","allow_subagents":false,"goal_active":false,
#    "allowed":[{"name":"read_file","group":"文件","source":"builtin"}, ...],
#    "blocked":[{"name":"write_file","layer":"agent_type","reason":"..."}, ...],
#    "external_sources":{"mcp":[...],"plugins":[...]},
#    "counts":{"candidates":N,"allowed":M,"blocked":K}}
curl "http://127.0.0.1:7610/api/agents/explore/effective?cwd=D:/proj"
```

前端入口：**「⚙ 设置 → 🤖 子代理」分区**（新建/编辑/删除，见 §3.0 与 `CONFIGURATION.md` §4）；
另有「📋 工具与能力」分区的「子代理类型」一节是**只读总览**（与工具清单 / 技能 / 项目规则同页）。
两处并列而不是合并：那个分区刻意保持只读（价值是「一眼核对现状」），
而一个既能改又只能看的分区会让人不知道该期待什么。

响应字段：`dir`（固定为常量 `.coder/agents`）、`global_dir`（展开后的全局目录）、
`agents[]` 每项含 `name` / `description` / `when_to_use` / `tools` / `builtin` / `source` /
`file`（该层定义文件绝对路径，内置为 `null`）/ `origin`（同 `source`）/ `has_instructions` /
`instructions`（**指令正文，清单里也给**——编辑器的核心内容就是它，让界面再发一次详情请求
只是多一次往返；类型总数上限 60，体积可控）。
`cwd` 与 `session_id` 二选一（都不传给默认工作区；两者都给时 `cwd` 优先）。

---

## 6. 设计说明

| 项 | 值 | 说明 |
| --- | --- | --- |
| 递归深度 | 限深 1 | 子代理会话不注册 `spawn_subagent`，不能再派生子代理 |
| 并发上限 | 5 | `MAX_CONCURRENCY`；同次派发的多个子任务并发，同一轮多个 `spawn_subagent` 调用也并发 |
| 重试策略 | 3 次，退避 3s/9s | `MAX_ATTEMPTS`；单任务失败自动重试，类型不存在时的回落**不计为失败** |
| 结果截断 | 20KB | `RESULT_TRUNCATE_BYTES`，回填与入库按 UTF-8 字符边界截断 |
| 子会话标题 | `[子代理] {name}` | 可在前端回看执行全过程 |

---

## 7. 相关代码位置

| 模块 | 职责 |
| --- | --- |
| `crates/app/src/agents.rs` | 子代理类型解析（内置类型的指令正文在 `prompt_builtin.rs`，无文件载体；自定义走 YAML，正文不设长度上限）、`render_agent_file`（写侧渲染，与解析共用 `AgentYaml`） |
| `crates/app/src/tool_preview.rs` | **生效预览的唯一实现**（两个端点共用）：候选集装配 + 逐名裁定 + 归因 + 外部来源状态 |
| `crates/app/src/routes/agents_admin.rs` | 类型定义的读写端点（清单 / 详情 / PUT / DELETE，含作用域、名字校验、内置名保护）与**生效预览** `GET /api/agents/:name/effective` |
| `subagent/mod.rs` | `SubTask.agent`（类型）；按类型取**该类型的指令模板**经 `SubagentRunner` 第 6 参 `system_override` 传入（任务正文是裸任务）；按类型解析模型覆盖（`subagent_model_override`）经第 5 参传入 |
| `agent/mod.rs` | `build_system_prompt` 注入「可用子代理类型」清单 |
| `routes/mod.rs` | `/api/agents` 路由注册（处理体在 `agents_admin.rs`） |
| `crates/app/src/paths.rs` | `agents_dir()`（全局目录） |
| `frontend/src/settingsAgents.jsx` | 设置页「子代理」分区（单页滚动表单：定义下拉 + 分区字段 + 页底两块预览 + 被忽略文件的删除入口） |
| `frontend/src/settingsToolPicker.jsx` | **工具白名单选择器**（现在只由「子代理」分区使用） |
| `frontend/src/settingsEffective.jsx` | 生效预览面板（「子代理」分区） |
| `frontend/src/toolPreview.js` | 预览的共享纯逻辑（命中判定 / 未命中项 / 结论文案），单测 `toolPreview.test.mjs` |
| `frontend/src/agentEditor.js` | 该分区的纯逻辑（校验 / 草稿 / 脏判定 / 作用域），单测 `agentEditor.test.mjs` |
| `frontend/src/settingsCatalog.jsx` | 设置页「工具与能力」分区的「子代理类型」只读总览 |
