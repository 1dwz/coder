# 架构：系统指令（三层分离 + minijinja 模板）

> 时效定位：**现状描述**。历史演进（默认指令精简、`full/lean` 档位轴与 `MECHANISM_FACTS`
> 删除、内置文档下沉）集中在 §9，不在正文里重复。
>
> 本文描述主 agent 的 system 装配、**三类内容的放置判据**、内置正文的载体、规则与记忆注入，以及预览端点。
> 权威实现：`crates/app/src/prompt_render.rs`、`crates/app/src/prompt_builtin.rs`、
> `crates/app/src/identity.rs`、`agent/system_assembly.rs::render_system`、
> `rules::render_for_prompt`、`memory::render_for_prompt`。
> 改文案前的归属判定与红线见 `.coder/rules/系统指令构建.md`。

## 0. 全景

```
                 ┌─ 常驻（每轮都发）─────────────────────────────┐
   roles/*.rs   │ 角色正文：8 个内置角色，一个角色一个 rs          │
                │ 身份：worker / orchestrator / task-acceptance     │
                │ 成员：planner / debugger / security-auditor       │
                │       doc-writer / release-engineer               │
                │ （外部 Agents/<id>.md 同层，只提供 role）          │
                └───────────────────────────────────────┘
   identity.rs ─── 角色来源四级（命中即停）
                  .coder/system.md > .pi/system.md > 会话绑定角色 > 内置 Worker
   rules.rs   ─── AGENTS.md + .coder/rules/ + <数据目录>/rules/（宿主 coder-* 与用户全局，按四档判定）
   memory.rs  ─── 记忆索引行（文件名 + 体积 + 触发条件；正文不进提示词）
   prompt_render::env_text ── cwd / OS / 本轮模型
        ↓
   SYSTEM_TEMPLATE（minijinja，五个标签）→ render() → system 全文

                 ┌─ 可选外部子代理（选中或委派才生效）─────────┐
   <数据目录>/Agents/<id>.md → frontmatter + 正文，只提供 role  │
                 └───────────────────────────────────────┘

                 ┌─ 按需（模型自己决定读不读）─────────────┐
   <capabilities>：技能清单 + 可按需加载的 MCP server 清单        │
   <rules> 里的注入规则（`coder-*.md`）                 │
        → 模型 `read_file` / `use_skill` 才把正文拉进来             │
                 └───────────────────────────────────────┘
```

**三条不变式**（改任何一处前先对一下）：

1. **编排只在模板里**：加一段内容 = 加一个变量并在 `SYSTEM_TEMPLATE` 里放位置，不在 Rust 里拼字符串。
2. **项目/角色只换 `role`**：行为纪律、机制事实、规则、记忆、环境由宿主统一注入，不交给文件去关。
3. **同一句话只住一处**：按 §7.5 的表判归属，跨载体重复由 `instructionDedup` 抓。

## 1. 目标

主 agent **只有一条 system 装配路径**，且装配知识只在模板里：

1. `prompt_builtin::SYSTEM_TEMPLATE` 是一份 minijinja 模板，把六个标签（`role` /
   `rules` / `memory` / `index` / `capabilities` / `env`）编排成 system；
2. `prompt_render::render(template, vars)` 渲染整份模板，失败时退回固定拼接并 `error!`
   （空 system 会让模型完全失去约束，是最难发现的一类故障）；
3. `.coder/system.md`（优先）或 `.pi/system.md` 只替换 `role` 变量，其余变量照常注入；
4. `.coder/append_system.md` 渲染后作为最后一个非空段追加。

这两份文件只作用于主 agent。

## 2. 为什么改成模板引擎

旧实现只做两处 `str::replace`（`{{env}}` / `{{project_context}}`），且由宿主决定
「缺段补在末尾」。两个后果：

- 想加一段新的系统内容，就得改 Rust 拼接代码——装配知识散在 `agent::render_system` 里；
- 「角色 / 规则 / 记忆」的相对位置由代码定死，作者无法表达。

现在加一段内容 = 加一个变量并在模板里放位置。判据是**编排只在模板里**：Rust 只负责取值与渲染。

另一处是 `.coder/system.md` 的语义：旧实现「整份替换内置模板」，于是项目要自己写
`{{project_context}}` 兜底，写漏了规则与记忆整份消失（静默）。现在项目只回答
「你是什么角色」，规则与工作区事实由宿主统一注入——项目覆盖不需要、也不应该承担
「维护规则与事实」的职责。

## 3. 变量

| 变量 | 来源 | 可否被项目覆盖 |
|---|---|---|
| `role` | `prompt_builtin::DEFAULT_ROLE`，或工作区文件 / 选中的预设 | **可以**（见 §7.1 的四级优先级） |
| `rules` | `AGENTS.md` 全文 + 全局规则 + 工作区规则 | 通过写文件 |
| `memory` | 记忆库介绍行（取 frontmatter 的 `description`） | 通过写文件 |
| `index` | `<数据目录>/docs/` 内置文档的索引行（取 frontmatter 的 `description`） | 不可以 |
| `capabilities` | 技能清单 + 可按需加载的 MCP server 清单 | 通过写文件 |
| `env` | 工作目录 + OS/ARCH + 本轮模型事实 | 不可以 |

**技能正文不由 system 承载**（`<capabilities>` 里只有清单）：`SKILL.md` 的 `globs` 命中本会话读写过的文件时，宿主补的是一条
真实的 `use_skill` 调用对（`assistant(tool_calls)` + 工具结果），见
`crates/app/src/agent/skill_inject.rs`。技能因此只有「被加载」一种形态，不因触发者是谁
（模型自己 / 宿主替它）而多出一段常驻 system——那会让同一份正文出现两个来源。

`env` 由 `prompt_render::env_text(cwd, model)` 生成，**刻意不含当前时间**：分钟级时间戳会让
system 每分钟变化一次，击穿上游 KV cache 前缀复用。模型事实由调用方传入本轮实际解析出的
那份配置——渲染期不查库，否则会出现「system 说 A、请求用 B」。

空变量渲染成空串，连续空行压成一个（`collapse_blank_runs`），整份结果逐字节稳定。

## 4. 模板源与变量值是两种契约

`render` 接收的**变量值按字面保留**，不会被再求值；`render_fragment` 渲染**片段**
（项目提供的角色段 / 追加段），片段里的 `{{ … }}` 会求值。

两者不能合并：把变量值当模板再渲染一次，作者在角色里写一句 `{{ env }}` 就会意外插进环境段；
反过来把项目文件按字面拼进去，作者就失去了用变量的能力。失败策略也不同——整份模板失败要
退回固定拼接（不能产出空 system），片段失败按原文保留（丢一段比丢整个 system 代价小）。

## 5. 内置正文的载体

只剩一份常量，住 `crates/app/src/prompt_builtin.rs`：

```text
DEFAULT_ROLE           身份：我是谁
SYSTEM_TEMPLATE        编排模板（六个标签）
```

**`DEFAULT_INSTRUCTIONS` 已于 2026-11-20 整段删除**（连同 `<instructions>` 标签），
它曾承载的 5 段行为契约与守它的六道用例（段集合 / 交叉引用 / 绝对动词边界 /
关键条款 / 身份口径 / 骨架标签）一并失效，只保留 `骨架标签集合固定`（改为六个）与
`身份段不含段头引用`。行为要求现在只能住 `AGENTS.md` / `.coder/rules/` / 工具 `description`。

2026-11-18 之前还有 `ENGINEERING_FACTS`（路径 / 端口 / 库名 / 编码口径 / 工具命名空间），
它与后来拆出的机制事实一起迁到了注入规则
`crates/common/build-in-rules/coder-*.md`（当时是内置技能正文，2026-11 技能整族删除后改为规则），
事实页后来又被删掉，现在这两类事实以代码为准，见 §7.4。

**字数 / 体积不设上限**（2026-11 操作者要求整族删除，2026-11-20 又删了契约那一项）：
目前只剩 system 全长、alwaysApply 规则合计、`AGENTS.md`、记忆索引体量四条，
`frontend/gates/contextBudget.test.mjs` 里只剩容量两项（记忆条数 ≤60、每条必须有 `description`）。

**没有 `.md` 载体、不落盘副本、不参与规则层叠、不可被文件覆盖。**
2026-10-23 之前它们是 `crates/app/resources/{prompt,rules}/*.md`（`include_str!` 内嵌），
其中 `how-to-write-agent` 一份正文不在提示词里、靠启动时落盘到 `<数据目录>/builtin-rules/`
供模型按路径读取。文件形态没换来任何可配置性——这些正文本来就随版本发布、不可被用户修改——
却让「改一句文案」牵动 frontmatter 解析、落盘、`GET /api/rules` 字段、设置页展示四处。
旧副本（`<数据目录>/builtin-rules/`）不再有任何读者；本仓不做数据兼容，也不再有清理它的启动动作——
若目录存在，直接删掉即可。

**单个工具的使用规则不在这些常量里**，而在该工具的 `description`——它随请求 `tools` 字段
原生下发，是模型最可靠的可见面。同一句要求只能住一处：行为要求进 `AGENTS.md` / `.coder/rules/`，
单工具专属进该工具 `description`，客观事实进注入规则（规则/记忆机制进
`crates/common/build-in-rules/coder-*.md`，释放到 `<数据目录>/rules/` 后被当作普通规则，
按需 `read_file`），
跨工具**调用形状**（同轮批量 / 真依赖分步 / 专用工具优先）进工作区规则
`.coder/rules/工具调用纪律.md`——它随项目走，不是每个 agent 都必须一样。

**「全局行为契约」住宿主规则**：`crates/common/build-in-rules/coder-delivery.md`（交付）与
`coder-tool-usage.md`（工具使用）带 `alwaysApply: true`，正文**每轮整段注入** `<rules>`
（紧跟 `<role>`，所有工作区、所有角色、含团队成员 run）。两者**分家**：交付格式与工具纪律
是两种读者、两种改因，混在一份里改一处要翻过整段才找得到。它取代的是当年 `<instructions>` 的位置，但载体不同：
仍是普通规则文件，改一句话不需要动模板，也不会与规则系统成为两套机制。
**不要为了「加一段总是要看的要求」去改 `SYSTEM_TEMPLATE`**：模板里的固定段只能是身份，
其余靠规则层（`alwaysApply` 就是其「每轮注入」档）。

**身份与别的载体必须分家**（原因见 §2）：把行为要求并进身份后，项目写一份 `system.md` 就会
顺手把它们整段换掉，且没有任何报错。**这道判据现已没有机械门禁**——契约 2026-11-20 删除时，
守它那几道用例一并移除；现存的只有 `prompt_builtin::tests::内置正文无红线`（非空 / 无反斜杠 /
无时间词）与 `身份段不含段头引用`（`【…】` 死指针）。

**拒绝域已于 2026-11-20 整段删除**（操作者要求「彻底删除」）：`DEFAULT_ROLE` 现只剩一句
身份，`【Scope of Task Rejections】` 段与守它的 `身份段的拒绝口径与拒绝域一致` 一并移除。
取而代之的是 `身份段不含段头引用` 里那一条：身份段不得出现任何 `【…】` 段头
引用——角色正文在 `roles/<id>.rs` 里是编译期常量，**不存在**「引用没定义」的落盘副本问题
（旧的 `Models/` 播种机制已随目录一起删除）。

## 6. 规则与记忆

- 规则：`AGENTS.md`（恒全量、不解析 frontmatter）+ 全局 `<数据目录>/rules/` + 工作区
  `.coder/rules/`（递归收 `*.md`）；层叠 **全局 < 工作区**，同名更具体者胜。
  frontmatter 三字段 `alwaysApply` / `globs` / `description`，四档判定唯一实现在
  `rules::Rule::apply`。`globs` 的命中依据是本会话内工具读写过的文件（无 IDE 上下文这一维）。
- 记忆：工作区 `.coder/memory/` > 全局 `<数据目录>/memory/`；只注入介绍行，正文按需
  `read_file`。渲染按层分组，组头给一次目录、条目只写相对文件名。

两者是两个独立变量（`rules` / `memory`），位置由模板定——旧实现在 Rust 里把记忆拼在规则
之后（`render_project_context`），那是「装配在代码里」的形态，已随模板化删除。

### 6.1 两类的分工与各自的失效形态

写哪一层不是风格问题，它决定「改动何时生效」与「过期时谁会报错」：

| | 规则（`AGENTS.md` + `.coder/rules/`） | 记忆（`.coder/memory/`） |
|---|---|---|
| 形态 | **可执行祈使句**：命令、常量、路径、「必须 / 不得」 | **事实缓存**：适用条件 + 结论 + 为什么这么做 |
| 进提示词 | `alwaysApply: true` 的**正文每轮全量** | 只有**介绍行**（层 + 名 + 描述 + 正文首段摘要；文件名能由名称推出时不重复写路径） |
| 膨胀的后果 | 每轮 token 直接变多；没有回收 | 超 `memory.rs::MAX_MEMORY_ITEMS` 后按「层 + mtime」**静默驱逐** |
| 过期时 | 读者按它执行，做错事 | 读者按它判断，判断错 |
| 护栏 | 字数/体积**不设上限**（旧的四条棘轮已随 `contextBudget.test.mjs` 的断言一起删除）；跨载体逐句重复仍由 `frontend/gates/instructionDedup.test.mjs` 守 | 同文件（条数 ≤60、每条必须有 `description`）；跨引用由 `frontend/gates/refIntegrity.test.mjs` ② 的**模块级定义**判据守 |

两条由此得出的硬口径（行为要求在内置契约的 `【Memory & Rule Upkeep】`，这里是**为什么**）：

- **新增前先看条数**：记忆触顶时 `collect` 会按分数丢条目，而丢哪条不是写者决定的 ——
  所以「写进去」不等于「还在索引里」。这也是为什么 `contextBudget.test.mjs` 盯的是条数
  而不是字节数：字节多只是浪费，条数超才会**丢东西**。
- **`模块::符号` 必须指向符号真正住的模块**：读者按记忆里写的模块去打开文件，
  搬走了就是扑空。`refIntegrity` ② 的模块级判据（2026-10-25 加严）要求的正是这一点；
  在那之前的判据只比 `::` 后的最后一段符号名，于是「函数搬去别处」「模块整体删除」两类
  漂移全部绿灯（实测积了 47 处）。

## 7. 三类内容的放置判据（常驻 / 预设 / 按需）

system 里每多一段，都是**每一轮**都付的 token，而且内容越长越容易被模型当成行为要求去逐条
执行。反过来，藏得太深的内容等价于没有。所以只有一条判据，按「不告诉它会怎样」分三档：

| 类别 | 判据 | 载体 | 何时进场 |
|---|---|---|---|
| **常驻** | 不告诉它，它会**误用已注入的内容** | `DEFAULT_ROLE` / `env` / `rules`（`AGENTS.md` + alwaysApply 规则） | 每轮 |
| **角色** | 换掉它只是「换一个人来干」，不是「少说一句」 | `roles/<id>.rs` 或 `Agents/<id>.md`（只替换 `role`） | 该会话绑定时 |
| **注入规则** | 不告诉它，它只是**多查一次** | `crates/common/build-in-rules/coder-*.md` | 随规则档位（现全是 `alwaysApply`） |
| **按需规则** | 同上，且正文只对特定任务有用 | `<数据目录>/rules/coder-*.md`（宿主自带，带 `description`） | 模型 `read_file` 时 |

这条线的由来（2026-11-19 修正）：`MECHANISM_FACTS` **已整份删除**——它原先按「规则与记忆怎么工作」
每轮都在，理由是只给一堆索引行、不给判据，模型会把它们当背景噪音。但实测这一千多字符
**不是每轮都需要**，于是下沉成独立的说明文件；2026-11-26 起这些文件并入规则系统
（`crates/common/build-in-rules/` → `<数据目录>/rules/`），system 里只留规则介绍行。
判据不变：**不告诉它就会误用的，才常驻**。
而「数据目录在哪、端口多少、改完何时生效」属于**查一次就够**，搬进技能——它不改变行为，
只影响会不会多调一次工具。

### 7.1 为什么没有「档位」

2026-11-18 曾有过 `full` / `lean` 两档（由预设声明，lean 不注入行为契约与工程事实）。
实测下来它解决的是**默认指令本身太重**（16,865 字符，执行型），而不是「需要两种档位」：

- 默认已经精简，档位不再有职责；
- 档位与预设叠在一起时，「同一份角色文件在两种档位下行为不同」不可复现；
- 用户看到的下拉里多一个「轻」徽标，只会问「这是什么」。

因此改为**把重量搬到载体上**。档位轴整份删除（见 §9）；曾经承载「原版整份指令」的
`Models/原版/system.md` 也随 `Models/` 目录一起删除。旧角色文件里的
`<!-- tier: lean -->` / `<!-- tier: full -->` 标记行不再有任何读取路径，程序也不会再去摘它
——那些文件已不在加载链里。

### 7.2 角色来源四级（`identity::resolve_role`，命中即停）

1. `<cwd>/.coder/system.md`
2. `<cwd>/.pi/system.md`
3. **本会话绑定的**角色：内置 `roles/<id>.rs`，或外部 `<数据目录>/Agents/<id>.md`
4. 内置默认角色 Worker（`roles/worker.rs`；`prompt_builtin::SYSTEM_TEMPLATE` 的占位常量
   `DEFAULT_ROLE` 只用于模板自身的单测，生产路径不会回落到它）

工作区文件赢，因为它更具体（「这个仓库里我就该怎么干活」）。它赢的时候**只贡献 `role`**；
角色不再携带 `skills/` 层（角色专属技能的旧机制已删除），技能只来自工作区 / `.pi` / 全局三层。

### 7.2.1 角色是会话级的，而且一旦开始就锁

第 3 级不是「全局选中的那个」，而是**本会话的绑定**。两层：

| 层 | 存哪 | 谁改 | 作用 |
|---|---|---|---|
| 全局默认 | `settings.agent_role` | 设置页「角色」/ 未打开会话时的输入区下拉 | **只决定新会话从哪个可选角色起步** |
| 会话绑定 | `settings.session_presets`（JSON `{sid: agent_id}`） | 首条 user 消息落库时自动快照 | 该会话此后只认它 |

**为什么锁**：system 是请求的第一个 token，而历史里那些轮次是在**另一个身份**下产生的。
中途换掉，新角色会继承一段「不是我说的」对话，且没有任何东西告诉它这件事发生过。
代价是被锁的会话只能新建，但这远小于「同一串对话前后两个身份」。

**判据必须是库里的 user 消息**（`session_presets::is_locked`），不是内存标志：
进程重启、F5、看门狗替换二进制之后必须给出同一个答案。`POST /api/agents/select`
对已开始的会话返 **409**（不是 400：请求合法、状态不允许），前端置灰只是体验。

**三种绑定值必须分开**（混同会让「我明明选了默认」在下次读时变回全局值）：

| 存储值 | 含义 | `effective` 的结果 |
|---|---|---|
| 键不存在 | 还没快照过 / 写失败 | 跟全局默认 |
| 空串 | **明确绑定到内置默认** | 内置默认，**不跟全局变** |
| 某个 id | 绑定到它 | 用它；`Agents/<id>.md` 被删则回落全局默认 |

**为什么 `roles` 不许引用 `session_presets`**：依赖方向是 `session_presets → roles`
（绑定值要靠 `roles` 校验角色还在不在、可不可选）。第一版把解析压进模块里，`archAcyclic`
当场报环。正确切法是**返回数据、调用方执行副作用**：
`roles::existing_or_default(db, bound: Option<&str>)` 只接受一个值、不查任何会话；
「读哪条绑定」留在上层（`identity::effective_preset` 与 `agent::run_loop` 的会话快照），
两者都委托 `session_presets::effective` 这一处唯一实现。

### 7.3 不重建旧 `mode` 轴

旧的多模式系统已于 2026-10-22 整份删除（见 §9），API 上的 `mode` 字段至今**非空即 400**。
本功能走 `agents` 端点与 `roles/` 内置角色，与那条轴无关；界面文案一律用「角色」，不用「模式」
——同一个词指两个已删/在用的机制，只会让后来人把死路当活路。

实现落点：`roles/mod.rs`（注册表 / 外部 `Agents/*.md` 解析 / 全局默认 / `existing_or_default`）、
`roles/<id>.rs`（一个角色一个文件：身份三个 `worker` / `orchestrator` / `task_acceptance`，
成员五个 `planner` / `debugger` / `security_auditor` / `doc_writer` / `release_engineer`）、
`session_presets.rs`（会话级绑定 + 锁定判据 + 首条消息快照）、
`identity.rs::resolve_role`（优先级）、`agent/system_assembly.rs::render_system`（变量取值与追加段）、
`routes/agents.rs`（三个端点）、`frontend/src/features/composer/RoleSwitcher.tsx` +
`features/settings/sections/Role.tsx`。用户视角的语义见 `docs/CONFIGURATION.md` §2.9。

### 7.4 注入规则（`crates/common/build-in-rules/`）

启动时先删掉 `<数据目录>/rules/` 下的全部 `coder-*.md`，再按内嵌清单整份写回；
写回的就是普通规则文件，按规则系统自己的档位进上下文：

- 当前全部是 `alwaysApply: true`：正文每轮整段进 `<rules>`，紧跟 `<role>`，
  对所有工作区与所有角色（含团队成员 run）生效。
- 内容只写**行为条款**与**本机真实边界**（工作目录不是沙箱、数据目录不可动、凭据不外带等）。
- **读数类事实不进提示词**：数据目录 / 端口 / 库名 / 记忆上限 / 模型列表这些以代码与实测为准；
  曾经有一份配置事实页与一份模型列表页，2026-11 由操作者整份删除。反向的成本很具体：
  常驻段每加 1k 字符，**每一轮**都多付 1k，而这类查表知识大多数轮次用不上。

**沿革**：工程事实先住 `ENGINEERING_FACTS` 常量（每轮注入）→ 2026-11-18 搬进内置技能
`coder-update-config`（`use_skill` 读取）→ 2026-11 技能整族删除、事实改成注入规则 →
随后操作者把事实页也删了，只留下行为与边界。

### 7.5 事实与行为的分工（改文案前先判这一格）

| 内容 | 住哪 |
|---|---|
| 身份 | `DEFAULT_ROLE`（可被工作区文件 / 预设替换） |
| 行为纪律 | `AGENTS.md` + `.coder/rules/`（`DEFAULT_INSTRUCTIONS` 已于 2026-11-20 删除） |
| 规则与记忆怎么工作 | `<数据目录>/docs/coder-MECHANISM-*.md`（启动释放，按需 `read_file`） |
| 环境（cwd / OS / 模型） | `prompt_render::env_text` |
| 规则本体 | `AGENTS.md` + `.coder/rules/` |
| 记忆本体 | `.coder/memory/`（正文按需读） |
| 配置事实（路径 / 端口 / 生效时机） | 以代码与实测为准（不写进提示词） |
| 单个工具的用法 | 该工具的 `description` |

**同一句要求只能住一处。** 抄两份就会改一处漏一处，而模型看到的是并集；
`frontend/gates/instructionDedup.test.mjs` 按汉字重合度（>16 字）与英文词串（≥8 词）把重复抓出来。

## 8. 预览端点

- `GET /api/prompt?cwd=|session_id=`：主 agent 的 system + 首轮上下文 + `role_source`
  （**恒为字符串**；空串 = 内置角色，否则是生效的那个来源）。

`GET /api/prompt` 与运行**同源**：直接调 `agent::build_system_prompt`，
不另写装配，避免「预览说一套、实际发一套」。

## 9. 历史（已删除，仅供追溯）

- 多模式、会话级模式锁定、模式专属技能容器（`.coder/modes/<名>/skills/`）、
  `plan` 内部只读模式、`external = false` 极简模式：2026-10-22 整份删除。
- `.coder/system.md` 曾是「默认模式模板的前置身份」，后改为「整份替换内置模板」，
  2026-10-23 起改为**只替换角色变量**。
- `.pi/system.md` / `system_append.md` / 全局 `system.md` 通道已于 2026-10-21 删除；
  2026-10-23 起 `.pi/system.md` 作为**角色覆盖的兼容路径**恢复（`.coder/system.md` 优先），
  其余旧通道不恢复。
- 内置提示词与内置规则的 `.md` 载体、`how-to-write-agent` 的落盘副本与按路径读取：
  2026-10-23 整份删除。
- `full` / `lean` 两档位、角色文件里的 `<!-- tier: … -->` 声明、`models::Tier`、
  `agent/tier_tests.rs`、界面上的「轻」徽标：2026-11-18 已删除（理由见 §7.1）。
- 外置角色目录 `<数据目录>/Models/`（`<id>/system.md` + `skills/`）、`models` 模块、
  角色技能层、`/api/models` 三个端点：2026-11-28 已删除，角色改为内置 `roles/*.rs`，
  外部扩展只认 `<数据目录>/Agents/*.md`。
- `ENGINEERING_FACTS` 常量：2026-11-18 并入内置技能正文，`engineering_facts` 变量从模板里移除；
  2026-11 技能整族删除后改为注入规则，随后事实页也被操作者删除。
- `DEFAULT_INSTRUCTIONS` 常量与 `<instructions>` 标签：2026-11-20 整段删除。行为要求改住
  `AGENTS.md` / `.coder/rules/` 或工具 `description`，身份段只回答「我是谁」。
- `prompt_render::fill` / `fill_inline`（**已删除**：旧实现只做两处 `str::replace` + 缺段补末尾，模板引擎改造后由 `render` / `render_fragment` 取代）：
  2026-10-23 由 minijinja 模板取代。
