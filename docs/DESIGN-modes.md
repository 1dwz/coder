# 模式系统（多模式 / 专属指令 / 会话锁定）设计

**时效定位：现状描述。** 本文描述当前生效的模式系统。可变值（模式表、roster、端点、常量）
以代码与 `.coder/memory/运行模式与只读门禁.md` 为准；本文只写设计意图与边界。

## 1. 要解决的问题

`minimal`（极简）此前只做**能力裁剪**：裁工具集、拒写类。但「模式」的完整语义应包含
**工作方式**——同一个模型在不同模式下该怎么干活。缺了这半截，用户只能在「全能力」与「只读」
之间二选一，没有「只调度不亲自动手」（编排者）这类中间形态，也无法给某语言/某项目配一套专属纪律。

本设计交付三件事：

1. **多模式**：一张模式表，每个模式 = 工具 roster + 只读性 + 外部扩展开关 + **专属系统指令**；
2. **会话开始前可选、开始后锁定**：模式在会话首次提交任务时定格，此后不可改；
3. **与自定义身份共存**：`.coder/system.md` 只替换身份段，不禁用模式（两者落在不同段位）。

## 2. 定义载体（三层，先到先得）

```
内置（modes.rs::builtin，代码声明，唯一来源，不依赖配置文件）
  ↓ 被同名覆盖
<工作区>/.coder/modes/*.md   # frontmatter(description/read_only/tools/external/lock/subagent_mode) + 正文=专属指令
```

- 内置与工作区**同名时工作区胜**（与子代理「内置不可覆盖」相反）：模式是**用户自己的工作方式**，
  覆盖内置比新增一个近似的自定义模式更好用。
- **但「同名胜」只适用于手写文件**：设置页与 `PUT /api/modes/<内置名>` **一律拒写**内置名
  （`modes::is_builtin_name`，400）。两者不是矛盾：内置名是**代码声明的既定行为**，
  不得由一次界面误点整份改掉；而一份**显式落盘**的 `.coder/modes/<内置名>.md` 是有意的声明
  （已有用户靠它把内部模式 `plan` 拿回界面），禁掉会让升级后的行为静默改变。
  因此：**界面/API 拒绝写入**，**文件覆盖仍然生效**；定制变体的正路是新建一个不重名的模式。
- 每个 `.md` 用 `crate::frontmatter::split` 解析（与技能、子代理同一套，避免第三个解析器
  再次踩「行内 `---` 切在汉字中间」的线上事故）。
- `tools` 键**区分「没写」与「写了空」**：没写 = 不裁剪（全量）；写了 `[]` = 全拒。
  （与 `ToolRestriction::allow` 的 `None` / `Some(空集)` 同语义。）`external` 同理**缺省为 true**。
- 坏文件逐项跳过并告警，**不影响其余模式**（否则一个写坏的 `.md` 会让「所有模式突然没了」）。
- 模式名做合法性校验（`[A-Za-z0-9-_.]`，≤64）：模式名是**文件名与 URL 段的攻击面**
  （外部调研结论：codex `ProfileV2Name::from_str` 禁止 `.` 与 `/` 正是为此）。

## 3. 内置模式

| 模式 | read_only | roster | 外部扩展 | 会话锁定 | 子代理模式 | 专属指令要点 |
|---|---|---|---|---|---|---|
| `default` | false | 全量 | 加载 | 否 | 继承 | 无（不向模型描述一个不存在的限制） |
| `orchestrator` 编排者 | false | 只读侦察 + 派发/计划/提问/收尾 | 加载 | **是** | **`default`** | 先拆解、并行必派发、**自己不写文件** |
| `minimal` 极简 | false | **只有** `read_file` / `write_file` / `edit_file` / `list_dir` + 协议工具 | **不加载** | **是** | 继承（派发不在 roster 里） | 只用文件读写与列目录、轮次尽量少 |
| `plan` 只读 | true | 全量但 deny 写类 | 加载 | 否 | 继承（只读一律继承） | 列名被禁工具 + 只给方案。**内部模式** |

**编排者模式**的价值不在提示词，而在**机械保证**——roster 白名单里**没有任何**写类 / 执行类工具
（`modes.rs::ORCHESTRATOR_TOOLS`），因此「只调度不亲自动手」不是靠模型自觉，而是**没得选**。
它同时保留只读侦察（`read_file` / `list_dir` / `search_code`），否则「凡可并行一律派发」会退化成瞎猜。

**子代理必须拿到能动手的模式，否则上面那条机械保证会把最坏情况变成「谁也干不了」**：编排者的
roster 同时约束不了子代理的 roster——两者是**分开的**。内置声明 `subagent_mode: default`
（`ORCHESTRATOR_TOOLS[..]` 是「本任务由谁动手」的政策，不是能力上限）；只读性不参与该维度：
`delegation_at` 对只读模式**一律返回继承**，因此「父任务不能写、让子任务替它写」的绕过口仍然封死。

**极简模式的两个维度必须分开看**：

- **能力**由 roster 白名单给出，且名单里**含写类**（极简能改工作区里的文件）。因此它
  `read_only = false` —— `read_only` 是「在 roster 内再抽掉写类」，两者同时开会把名单里的
  写类工具 `deny` 掉，退化成「又一个只读模式」，与用户可见契约相反。
- **不加载外部扩展**由 `external = false` 表达，落地为四件**同一判据**的事（`RunMode::external_at`）：
  MCP 工具不进下发集合、插件工具不进、技能清单与 `use_skill` 不接入、
  「MCP 连接状态」与「工具插件」两个上下文段不注入，连 `ensure_all_connected` 都跳过。
  为什么连连接也跳过：去连一个注定不下发的 server 不只白花时间，还会拉起外部进程、
  写入连接状态并留下与本轮无关的失败告警。

**`plan` 是内部模式**（`Mode::internal`）：它的能力（写类全禁）是**宿主自己的回退态**，
不是一种「工作方式」——由 `RunMode::effective` 在工作区目录不存在时强制套用。
此前它在下拉里可选，用户选了却不知道真正的起因是目录没了，也无法通过改模式解决。
现在：`GET /api/modes` 不列它（`modes::selectable` 是**唯一**的过滤点，路由与错误文案都从它派生）、
提交它 400；而读库路径（`parse_stored`）**仍解析得到它**，使排队 / 重试 / 重启恢复的
历史只读任务保持原语义（否则一个排队的只读任务会在出队时悄悄变成全能力）。
工作区 `.coder/modes/plan.md` 同名覆盖后 `internal = false`（以文件为准）——想把它拿回界面的人
用这种方式显式声明。

## 4. 判定链（唯一判据源）

- `Mode::restriction()`：模式 → `ToolRestriction`（`tools: None` 不限；`read_only` 再 deny 写类）。
- `RunMode::restriction_at(cwd)`：解析到定义则用它的；**解析不到 = 全拒**
  （`Default` 除外——它是「无模式」语义，恒 open）。工作区自定义模式的 roster 只能靠 `cwd` 解析。
- `RunMode::external_at(cwd)`：是否加载外部扩展。与 `restriction_at` 同源（都从模式定义读），
  因此「不下发外部工具」「不试着连外部服务」「不往上下文里写外部指令段」三件事永远同值。
- `RunMode::delegation_at(cwd) -> Delegation`：派出的子代理跑哪个模式。默认 `Inherit`；
  模式声明了 `subagent_mode` 时 `Use(目标)`。**两条硬约束都是失败收敛为继承**：只读模式一律继承、
  目标解析不到一律继承（写错名字不得变成提权）。唯一消费者 `subagent/mod.rs::child_mode_literal`。
- `tools::pipeline::Pipeline::new(cwd, mode)`：**下发期与执行期共用**，且**必须传 cwd**。
  - `tool_catalog::apply_pipeline` 在装配期过滤下发集合；
  - `agent::execute_tool_round` 的 `verdict` 在执行期兜第二道。
- 拒绝文案唯一实现在 `RunMode::deny_reason_at(cwd, tool)`。

**工具限制只在模式这一处**：曾经的另一套「项目级工具开关」（`.coder/tools.json`：内置白名单 +
MCP 静态白名单，按工作区裁剪）**已于 2026-10-08 整份删除**。想收窄某个项目的工具，就给它建一个
`tools` 白名单的模式并选用它（见 §8 的设置页「模式」分区）——不用再记「项目级叠加任务级」两个概念。

## 5. 会话级锁定

模式在**会话首次提交任务时定格**（`sessions.mode` + `sessions.mode_locked`），此后该会话
所有轮次都用它。换模式需新建会话。

- `Db::lock_session_mode` 单条 SQL 完成「条件更新（`mode_locked=0` 才写）+ 回读」，
  并发的两个首个任务不会写出两个不同的锁定值。
- `sessions.mode` 与 `sessions.mode_locked` **两列分开**：`mode = NULL` 既可能是「未锁定」
  也可能是「锁定为默认全能力」，一个列区分不了。
- `modes::resolve_with_lock(requested, locked)`：未锁定 → 取请求模式并写锁；
  已锁定 → 一律用锁定值，**带不同显式模式时报错**（静默忽略会让用户以为切换生效了）。
- **为什么锁定而不是每轮可切**：中途切模式会让工具集、历史 `tool_calls` 与提示词三者不同步
  （外部调研结论：codex / claude-code / gemini-cli 的实际故障集中于此）。会话级锁定是
  更保守、更少坑的选择，代价是灵活性。

## 6. 与自定义身份的关系：共存（不禁用）

`.coder/system.md`（或 `.pi/system.md`、全局 `<数据目录>/system.md`）**不禁用模式系统**。

- 身份文件替换的是 **system 段**的「身份与目标」（软内容，`identity::load`）；
  模式的专属指令注入 **context 段**的「运行模式」（`RunMode::notice_at`）。两者落点不同，
  因此可以同时生效：「默认 + 自定义身份」= 用自己的身份干活；「极简 + 自定义身份」=
  用自己的身份、但只用极简那套工具与纪律。
- 曾经有过「有身份文件 ⇒ 模式系统整体禁用」的设计，**已删除**：它把「身份怎么写」与
  「任务怎么干」两件正交的事绑成人择其一（用户写了自己的身份就再也选不了模式），
  而二者本就住在不同段位。回归护栏见 `modes/tests.rs::身份文件不禁用模式`。

## 7. 三段边界（不碰行为内核）

模式的专属指令注入 **context 段的「运行模式」段**（`Priority::High`），
**绝不碰** `## 身份与目标` / `## 核心指令` / `## 工程事实`。

外部调研结论：pi 的 `customPrompt` 实现会**悄悄比注释多做删除**（连带删掉 tools/rules/docs 三段），
是已知反模式。本仓的三分层（可替换身份 / 不可替换行为内核 / 不可替换客观事实）优于四家参照实现，
**不得用任何「模式能整段替换 prompt」的设计去稀释它**。

模式**不携带 model 与思考等级**：后者走本仓既有的「用途绑定」轴（见
`.coder/memory/模型配置与用途绑定.md`）。若模式也能指定模型，就会出现两个都能指定模型的地方
（外部调研：codex 为此专门分了 `plan_mode_reasoning_effort` 等独立字段）。

## 8. API 与前端

- `GET /api/modes?cwd=` —— **对外提供**的模式清单（`modes` / `default` / `dir`；每项含
  `external` 与 `subagent_mode`（`null` = 子代理继承本模式），另有 `source`（`"builtin"` | `"workspace"`）
  与 `file`（覆盖文件绝对路径，无则 `null`））。内部模式（`plan`）不在其中。
  `/api/presets` 保留为兼容别名。**不返回 `prompt` 正文**（只给 `has_prompt`）。
- `GET /api/modes/:name?cwd=` —— 单个模式的完整定义（额外 `internal` + `prompt` 正文 + `dir`）。未知 → 404。
- `PUT /api/modes/:name` —— 写入 `<cwd>/.coder/modes/<name>.md`（frontmatter + 正文）；`tools` 三态、
  `prompt` 超 32 KiB → 400 不截断；先写 `.tmp` 再 rename。
- `DELETE /api/modes/:name?cwd=` —— 删掉工作区覆盖文件（无文件 → 404），回到内置定义。
- 会话 DTO 只带 `mode`（锁定值）；**没有**「模式是否可选」这类开关字段——模式对任何工作区都可用。
- 前端 `runModes.js` 的 `modeSelectorState` 给出选择器状态：判据只有「会话是否已开始」
  （`.coder/system.md` 不再参与）；**已锁定时展示锁定值**（不是用户上次的草稿）。
- **设置页「模式」分区**（键 `modes`）：列出内置与工作区模式、查看/编辑专属系统指令正文、
  新建 / 保存 / 删除（写 `PUT` / `DELETE /api/modes/:name`），与手写 `.coder/modes/*.md` 等价。
  它取代了已被删除的「项目工具开关」分区（键 `tools`）。
- `selectValueFor(modes, value)`：锁定值可能**已不在清单里**（内部模式 `plan`、被删掉的自定义模式），
  直接塞进 `<select value=…>` 会得到一个「与任何 option 都不匹配」的控件（React 静默显示第一项，
  界面与实际生效的模式不一致却无提示）。落在清单外时回落 `'default'`。
- 提交参数由 `modePayload` 生成：`''`/`'default'` → `undefined`（整个 `mode` 键不出现）。
- 界面上**没有**只读快捷胶囊：只读回退不是可选项，只在真的触发时由 `plan-flag` 常驻条说明。

## 9. 测试锚点

- `modes/tests.rs`：内置表契约、**各模式专属指令互不重复**、编排者 roster 无写类、
  **编排者声明子代理模式且目标能写**、`subagent_mode` 解析与继承缺省（工作区覆盖不残留内置值）、
  `plan` 内部模式（不进对外清单 + 工作区覆盖可收回）、极简 `external = false`、
  工作区覆盖、`tools` / `external` 空与非空语义、坏文件隔离、身份文件不禁用模式、锁定合成。
- `run_mode.rs`：`parse_requested` 严格 / `parse_stored` 宽松、内部模式不接受显式请求、
  极简 roster 白名单（含写类放行）、`external_at` 判定、编排者拒写类、
  自定义模式按 cwd 解析（反向对照：无 cwd 解析不到）。
- `agent/tests.rs`：`子代理协作段不越过has_runner判据`（四条件交叉断言下发侧与上下文段同值）。
- `routes/tests.rs`：会话模式首个任务定格、锁定为默认后拒具体模式、身份文件不禁用模式、
  内部只读模式不接受客户端提交。
- 前端：`runModes.test.mjs`（选择器判据 + `selectValueFor` 回落 + 后缀文案）、
  `runMode.test.mjs`（请求体）、`modeEditor.test.mjs`（设置页「模式」分区的增删改）。
