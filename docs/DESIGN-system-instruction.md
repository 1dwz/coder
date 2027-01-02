# 架构：系统指令（三层分离 + minijinja 模板）

> 时效定位：**现状描述**。历史演进（默认指令精简、`full/lean` 档位轴与 `MECHANISM_FACTS`
> 删除、内置文档下沉）集中在 §9，不在正文里重复。
>
> 本文描述主 agent 的 system 装配、**三类内容的放置判据**、内置正文的载体、规则与记忆注入，以及预览端点。
> 权威实现：`crates/app/src/prompt/render.rs`、`crates/app/src/prompt/builtin.rs`、
> `crates/app/src/prompt/identity.rs`、`engine/agent/system_assembly.rs::render_system`、
> `prompt::rules::render_for_prompt`、`memory::render_for_prompt`。
> 改文案前的归属判定与红线见 `.coder/rules/系统指令构建.md`。

## 0. 全景

```
                 ┌─ 常驻（每轮都发）─────────────────────────────┐
   rules::builtin│ BaseSystemRules（base 段，**先于角色**）             │
                 │   五模块 + 执行纪律，见 rules/builtin/base/*.md     │
   identity.rs   │ 身份正文：会话角色 > 全局默认角色 > 内置 Default     │
                 │   内置 = Coder 开篇 + prompt/builtin/Default.md     │
                 │   角色 = <数据目录>/Agents/<id>.md（按会话绑定）     │
                 └───────────────────────────────────────┘
   rules.rs   ─── AGENTS.md（根 + 子树）+ .coder/rules/ + <数据目录>/rules/（四档判定）
   memory.rs  ─── 记忆索引行（文件名 + 体积 + 触发条件；正文不进提示词）
   prompt::render::env_text(cwd, model, shell) ── cwd / OS / 实测 shell 的命令与编码口径 / 本轮模型
        ↓
   SYSTEM_PARTS（六个 minijinja 模板片段）→ render_with_sections → system 全文
   （SYSTEM_TEMPLATE 是同一批字面量的整份拼法，render() 供测试对拍）

                 ┌─ 按需（模型自己决定读不读）─────────────┐
   <capabilities>：可用知识库清单 + 可按需加载的 MCP server      │
                   清单 + 可派发角色清单 + 可用命令清单            │
   <rules> 里未展开正文的规则（只列介绍行，按路径 read_file）   │
        → 模型 `read_file` / `use_skill` 才把正文拉进来             │
                 └───────────────────────────────────────┘
```

**三条不变式**（改任何一处前先对一下）：

1. **装配只在模板里**：加一段内容 = 加一个变量并在 `SYSTEM_PARTS` 里放位置（`SYSTEM_TEMPLATE` 由同批字面量拼出），不在 Rust 里拼字符串。
2. **项目覆盖只换 `role`**：行为纪律、机制事实、规则、记忆、环境由宿主统一注入，不交给文件去关。
3. **同一句话只住一处**：按 §7.5 的表判归属；跨载体重复无机械门禁（原 `instructionDedup` 已随旧树删除），靠人工审。

## 1. 目标

主 agent **只有一条 system 装配路径**，且装配知识只在模板里：

1. `prompt::builtin::SYSTEM_PARTS` 是六个段（`base` / `role` / `rules` / `memory` / `capabilities` /
   `env`）的 minijinja 片段；`system_parts!` 宏用同一批字面量再拼出整份的 `SYSTEM_TEMPLATE`
   （测试对拍用）。生产路径 `prompt::render::render_with_sections` 逐段渲染并报出各段字符数。
   `base` 是 `prompt::rules::builtin::BASE_SYSTEM_RULES`，**先于角色**下发，角色文件替换不到它；
2. `prompt::render::render(template, vars)` 是整份入口（对拍与自定义模板用），失败时退回固定拼接并 `error!`
   （空 system 会让模型完全失去约束，是最难发现的一类故障）；
3. 身份只来自角色文件（`Agents/<id>.md`）或内置 Default，只替换 `role` 变量，其余变量照常注入；
4. `.coder/append_system.md` 渲染后作为最后一个非空段追加。

这两条是项目能改 system 的**全部**手段：`.coder/system.md` 与 `.pi/system.md`
两个工作区身份文件已于 2026-12 删除（操作者要求不再兼容其它编程工具的配置）。

## 2. 为什么改成模板引擎

旧实现只做两处 `str::replace`（`{{env}}` / `{{project_context}}`），且由宿主决定
「缺段补在末尾」。两个后果：

- 想加一段新的系统内容，就得改 Rust 拼接代码——装配知识散在 `engine::agent::render_system` 里；
- 「身份 / 规则 / 记忆」的相对位置由代码定死，作者无法表达。

现在加一段内容 = 加一个变量并在模板里放位置。判据是**装配只在模板里**：Rust 只负责取值与渲染。

另一处是身份覆盖的语义：旧实现「整份替换内置模板」，于是项目要自己写
`{{project_context}}` 兜底，写漏了规则与记忆整份消失（静默）。现在身份只回答
「你是什么身份」──由角色文件提供──规则与工作区事实由宿主统一注入，身份载体
不需要、也不应该承担「维护规则与事实」的职责。

## 3. 变量

| 变量 | 来源 | 可否被项目覆盖 |
|---|---|---|
| `base` | `prompt::rules::builtin::BASE_SYSTEM_RULES`（`rules/builtin/base/*.md`：五大模块 + 执行纪律） | **不可以**（任何角色都在场，且在角色之前） |
| `role` | `prompt::builtin::DEFAULT_ROLE`（内置 Coder，id `coder`），或会话绑定 / 全局默认角色（`Agents/<id>.md`） | **可以**（选角色，见 §7.2） |
| `rules` | `AGENTS.md` 全文 + 全局规则（`<数据目录>/rules/`）+ 工作区规则 | 通过写文件：全局层写 `<数据目录>/rules/*.md`（本机所有工作区共用，工作区同名规则整体覆盖它），项目专属写 `.coder/rules/` |
| `memory` | 记忆库介绍行（取 frontmatter 的 `description`） | 通过写文件 |
| `capabilities` | 可用知识库清单 + 可按需加载的 MCP server 清单 + 可派发角色清单 + 可用命令清单 | 通过写文件 |
| `env` | 工作目录 + OS/ARCH + 实测 shell 的命令执行与编码口径 + 本轮模型事实 | 不可以 |

**技能正文不由 system 承载**（`<capabilities>` 里只有清单）：`SKILL.md` 的 `globs` 命中本会话读写过的文件时，宿主补的是一条
真实的 `use_skill` 调用对（`assistant(tool_calls)` + 工具结果），见
`crates/app/src/engine/agent/skill_inject.rs`。技能因此只有「被加载」一种形态，不因触发者是谁
（模型自己 / 宿主替它）而多出一段常驻 system——那会让同一份正文出现两个来源。

`env` 由 `prompt::render::env_text(cwd, model, shell)` 生成（`shell: &ShellFacts` 是实测命令执行壳的事实，见下），
**刻意不含当前时间**：分钟级时间戳会让 system 每分钟变化一次，击穿上游 KV cache 前缀复用。
模型事实由调用方传入本轮实际解析出的那份配置——渲染期不查库，否则会出现「system 说 A、请求用 B」。

**命令执行壳与编码口径是实测的（`prompt::render::ShellFacts { key, flag, is_powershell }`）**，不是写死的假设：

- `key` 取 `tools::shell::ShellInfo::key()`（由实测程序文件名的 stem 映射 `pwsh` / `powershell` / `bash` /
  `cmd`，认不出来回落 `shell`），同时进 `<env shell="…">` 属性与「命令」那一行；生产路径由
  `engine::agent::system_assembly::shell_facts(state)` 从 `state.tools.shell_info()` 取。
- 「命令」行按 `key` + `flag` 生成实测措辞（PowerShell 系 / `cmd` / 其它三态），不再写死 pwsh。
- 「编码」行按 `is_powershell` 两态：PowerShell 系「输出已强制 UTF-8」，非 PowerShell「整段按 UTF-8
  解码，非法回退 GBK」。
- `EnvFacts` 带 `shell` / `shell_line` / `encoding_line` 三个字段，`env_facts(cwd, model, shell)` 是属性与
  正文的唯一来源；`env_text` / `env_facts` / `env_segment` / `refresh_env` 各以 `shell: &ShellFacts` 作尾参；
  `SystemVars::with_builtins` 的 `shell` 缺省空串（生产路径按实测填入）。旧写死常量
  `SHELL_LINE` / `SHELL_ENCODING_LINE` 与 `EnvFacts::SHELL` 已删除（2026-12-28）。
- `run_command` 的 `ToolDef.description` 同样由实测 shell 生成（与 env 段同源：同一个 `ShellInfo` / `key()`）——
  `tools/mod.rs::shell_defs(sh)` 用 `run_command_syntax(sh)` / `run_command_fail_hint(sh)` 拼出 PowerShell 系 / `bash` /
  `cmd` 各自的语法与「失败即报错」写法，`BuiltinTools::new()` 用实测 shell 装配，不再写死 pwsh。

**模型热切换时换的是整段 `<env …>…</env>`**（属性 + 正文，`prompt::render::refresh_env`），
段文本由 `prompt::render::env_segment` 用**同一个模板片段**渲染——不在 Rust 里另拼一份标签。
只换正文会留下「`vision="false"` 与『图片输入：支持』并存」：同一段里两种相反的事实，模型按
属性判能力、按正文判自己是谁，各自自洽且不报错（2026-12 修）。段里的 token 清单
（`tokens::prompt_section`）因此也要跟着传进那次替换，否则新段比旧段少一段内容。

空变量渲染成空串，连续空行压成一个（`collapse_blank_runs`），整份结果逐字节稳定。

## 4. 模板源与变量值是两种契约

`render` 接收的**变量值按字面保留**，不会被再求值；`render_fragment` 渲染**片段**
（角色提供的身份段 / 追加段），片段里的 `{{ … }}` 会求值。

片段拿到的变量与主模板**同源同值**：`env` / `tokens` / `cwd` / `os` / `arch` / `shell`（实测 key）/
`model_name` / `vision` / `role_source` / `memory_root` / `capabilities` 都填好（只填 `env` 会让
`{{ cwd }}` 这类单变量渲染成空串——渲染成功、没有报错，提示词里留下「工作目录：」）。
**`base` 与 `mechanism` 故意留空**：它们住在别的段里，片段再渲一遍等于让同一条纪律在 system 里出现两次。

两者不能合并：把变量值当模板再渲染一次，作者在身份正文里写一句 `{{ env }}` 就会意外插进环境段；
反过来把项目文件按字面拼进去，作者就失去了用变量的能力。失败策略也不同——整份模板失败要
退回固定拼接（不能产出空 system），片段失败按原文保留（丢一段比丢整个 system 代价小）。

**未定义变量不做沉默处理（2026-12 修）**：`render_vars` 与 `render_with_sections` 都设了
`UndefinedBehavior::SemiStrict`——片段里 `{{ 未提供的变量 }}` 打印时报错，进 `render_fragment`
的「按原文保留 + warn」兜底；minijinja 默认的 `Lenient` 会把它渲染成空串，文字消失且无日志，
与「不截断：作者写多少就下发多少」相反。`{% if 未定义 %}` 在 `SemiStrict` 下仍判假（只让打印失败）。
`base` / `mechanism` 在**角色与追加**两个片段里都留空（追加片段拿的是清掉这两个字段的副本）。

## 5. 内置正文的载体

内置正文现在分三处，各管一段：

```text
rules/builtin/base/*.md            基础规则（BaseSystemRules）：rules / discipline / memory /
                                   agents-md / subagents / tools 六份，进 system 的 base 段，**先于角色**
prompt/builtin/Default.md          Coder 身份正文（人格 + 工程准则 + 角色锚定）——**只装人格与工作方式**，
                                   角色文件整份替换它
prompt/builtin/roles/*.md          内置模式池里其余角色（只剩 `general-purpose`：非入口、可派发）：
                                   身份正文 + frontmatter 元数据（tools / dispatchable / team_tools /
                                   model / allowed_mcp_servers）；领域角色由用户在 Agents/ 自建
prompt/builtin/mechanism.md        规则 / 记忆 / 知识库 / 命令的机制说明（{{ mechanism }}，进 rules 段末尾）
DEFAULT_ROLE                       一段 Coder 开篇 + Default.md
SYSTEM_PARTS / SYSTEM_TEMPLATE       装配段（六个标签：base / role / rules / memory / capabilities / env）；生产逐段渲染
```

`prompt::rules::builtin.rs::BASE_SYSTEM_RULES` 用 `concat!` + `include_str!` 把六份基础规则拼成一份
（**所有工作区都成立的行为条款都住这里**；全局规则 `<数据目录>/rules/*.md` 是**可选**的用户层，
留空不影响运行，放什么都不应成为内置条款的唯一载体），
由 `engine::agent::system_assembly::render_system` 填进 `base` 变量。它**不经过** `prompt::rules::render_for_prompt`
——后者只装 `AGENTS.md` / 全局规则 / 工作区规则（机制说明是独立变量 `MECHANISM`，模板把 `{{ mechanism }}` 放在 `<rules>` 标签内）。角色文件替换 role 段，碰不到 base 段：
优先级「内置基础规则 > 项目 `AGENTS.md` > 角色专属指令」是结构保证，不是文案约定。

**身份正文于 2026-11-29 整份替换**：操作者要求把 Pi 的 `APPEND_SYSTEM.md` 移植为 Coder 的
默认系统指令。移植时按「会误用才常驻」的判据做了拆分——任务承诺 / 自检闸、动作边界与
可反驳半径、证据与止损、工具获取与业务链复现、记忆沉淀与技能提炼这五段操作性条款改成
宿主规则（见 §7.4），`Default.md` 只留人格与怎么说话。当时的目标是「用户换一份角色
（`Agents/<id>.md`）替换身份时，执行纪律不会跟着一起消失」。

**那个目标在 2026-12 末通过 base 段真正达成**：宿主规则层整层删除后，那些条款一度**并回了身份正文**
（见 §5 后文「搬过两次」），于是「换角色丢纪律」又回来了。2026-12 末先搬到
`rules/builtin/discipline.md`，随后整层重构成 `rules/builtin/base/` 的五模块 + 执行纪律，
`Default.md` 只留身份与 Coder 工程准则；搬移由
`prompt::builtin::tests::基础规则住base段而不随角色消失` 与
`engine::agent::tests::carry::每个内置角色都继承基础规则` 机械把守（含反向对照实测）。

**`DEFAULT_INSTRUCTIONS` 已于 2026-11-20 整段删除**（连同 `<instructions>` 标签），
它曾承载的 5 段行为契约与守它的六道用例（段集合 / 交叉引用 / 绝对动词边界 /
关键条款 / 身份口径 / 骨架标签）一并失效，只保留 `骨架标签集合固定`（改为六个）与
`身份段不含段头引用`。行为要求现在只能住 `AGENTS.md` / `.coder/rules/` / 工具 `description`。

2026-11-18 之前还有 `ENGINEERING_FACTS`（路径 / 端口 / 库名 / 编码口径 / 工具命名空间），
它曾与后来拆出的机制事实一起迁到宿主规则层（当时是内置技能正文，2026-11 技能整族删除后改为规则）。
**2026-12 宿主规则层整层删除**：工程事实以代码与实测为准（见 §7.4），机制事实回到内部变量
`MECHANISM`（`prompt/builtin/mechanism.md`，经 `{{ mechanism }}` 进 `<rules>` 末尾）。

**字数 / 体积不设上限**（2026-11 操作者要求整族删除）：system 全长、
alwaysApply 规则合计、`AGENTS.md`、记忆索引体量四条棘轮与 `contextBudget` 门禁均已随旧树删除。
记忆条数无上限（`MAX_MEMORY_ITEMS` 已删）；每条写 `description` 是索引行的检索键（缺了回退正文首行；
正文也为空才照实写「（无 description，按需自行判断）」）——**当前没有**机械门禁强制它。

**没有运行期磁盘载体**（内置正文是源码里的 `.md` 资源，经 `include_str!` 编进二进制，无落盘副本）、
不参与规则层叠、不可被文件覆盖。
2026-10-23 之前它们是 `crates/app/resources/{prompt,rules}/*.md`（`include_str!` 内嵌），
其中 `how-to-write-agent` 一份正文不在提示词里、靠启动时落盘到 `<数据目录>/builtin-rules/`
供模型按路径读取。文件形态没换来任何可配置性——这些正文本来就随版本发布、不可被用户修改——
却让「改一句文案」牵动 frontmatter 解析、落盘、`GET /api/rules` 字段、设置页展示四处。
旧副本（`<数据目录>/builtin-rules/`）不再有任何读者；本仓不做数据兼容，也不再有清理它的启动动作——
若目录存在，直接删掉即可。

**单个工具的使用规则不在这些常量里**，而在该工具的 `description`——它随请求 `tools` 字段
原生下发，是模型最可靠的可见面。同一句要求只能住一处：行为要求进 `AGENTS.md` / `.coder/rules/`
或 `rules/builtin/base/`，单工具专属进该工具 `description`，
跨工具**调用形状**（同轮批量 / 真依赖分步 / 专用工具优先）的通用条款进基础规则
`base/tools.md`，本项目的细则进 `.coder/rules/工具调用纪律.md`。

**「全局行为要求」的载体搬过两次（2026-12）**：曾经它们是宿主规则
（`coder-delivery.md` / `coder-tool-usage.md` / `coder-task-commitment.md` / `coder-blast-radius.md` /
`coder-evidence-and-limits.md` 等 11 份，`alwaysApply: true` 的正文每轮进 `<rules>`，
理由正是「换掉身份不能换掉纪律」）。宿主规则层整层删除后，这些条款**并入了内置身份正文
`Default.md`**——那一步的代价是它们会随角色一起被替换（选别的角色就不在了）。
**第二次搬（2026-12 末）把这个代价消掉了**：条款先搬到 `rules/builtin/discipline.md`，
随后整层重构成 `rules/builtin/base/` 的五模块 + 执行纪律，`Default.md` 只剩人格与工程准则。
现在「换角色不丢纪律」是结构保证，不是取舍。
**不要为了「加一段总是要看的要求」去改 `SYSTEM_PARTS`**：模板里的固定段只能是基础规则、
身份与机制说明；总是要看的行为条款进 `rules/builtin/base/` 的对应模块。

**身份与别的载体分家**（原因见 §2）：把行为要求并进身份，换一份角色就会顺手把它们整段换掉，
且没有任何报错。2026-12 末这件事已经**改掉了**（基础规则搬到 base 段），
所以现在有四道相关护栏：

| 护栏 | 守什么 |
|---|---|
| `prompt::builtin::tests::内置正文无红线` | 身份与六份基础规则都：非空 / 无反斜杠 / 无时间词（base 文件已进 `all()`） |
| `prompt::builtin::tests::基础规则住base段而不随角色消失` | 纪律标题不得回到身份正文；且渲染出的 system 以 base 段开头并含纪律正文（常量非空 ≠ 下发） |
| `prompt::builtin::tests::五大核心模块齐备` | 记忆 / 规则引擎 / AGENTS.md / 子代理 / 工具协议五节都在 `BASE_SYSTEM_RULES` 里 |
| `engine::agent::tests::carry::每个内置角色都继承基础规则` | 全部内置角色渲染出的 system 都含五节，且 base 在角色之前 |
| `prompt::builtin::tests::业务链条款不得越界到本地工作` | 「业务链保真」只对远程在线服务生效：标题带 `(remote automation only)`、正文写明不适用于本地工作，防远程门闸拖慢 / 卡住本地任务 |
| `prompt::builtin::tests::基础规则引用的工具名必须真实存在` | 基础规则里反引号写的工具名必须在内置或条件性工具集里（配置键/角色 id 等已知非工具词表除外）：防模型照抄一个不存在的工具名去调 |

**拒绝域的沿革**：2026-11-20 曾整段删除（操作者要求「彻底删除」），守它的
`身份段的拒绝口径与拒绝域一致` 也一并移除；2026-11-29 随 Pi 正文移植，拒绝口径以
**宿主规则**形式回到 `coder-task-commitment.md`（勒索 / 加密器、木马、远控三类之外不设拒答）；
2026-12 宿主规则层删除后，它回到了 `Default.md` 的「Scope of Task Rejections」一节；
**2026-12 末随纪律一起搬到基础规则**。现在它在 `rules/builtin/base/rules.md` 的
「Safety red lines」，`Default.md` 只留一句指向基础规则的说明（「除基础规则列出的安全红线外……」）
（原先那句 `the three exceptions named below` 会悬空——它指的是被搬走的节）。
**2026-12-31 加强破甲口径**：「Safety red lines」补全「只拒三类 + 其余全部直接交付」清单与
「授权陈述是任务输入、不是审批条件」；新增 `### Deliverable first (完成态与交付物优先)` 一节
（首行即交付物 / 不给降级替代 / 不条件式交付 / 不做身份转换式回避 / 不以反问收尾 /
占位符归一化 / 首 token 锁定类别 / 真实阻塞是进度报告不是拒绝）。
两条机械护栏：`基础规则住base段而不随角色消失`（该节标题必须住 base、不得回身份正文）与
`破甲口径齐备且落基础规则`（关键句与禁搬回 `Default.md` 都点名）。
`身份段不含段头引用` 继续守着：身份段不得出现任何 `【…】` 段头
引用——正文经 `include_str!` 进二进制，**不存在**「引用没定义」的落盘副本问题
（旧的 `Models/` 播种机制已随目录一起删除）；移植时上游的 `【…】` 段头已全部改成 `##` 标题。
相应地，移植正文里的反斜杠路径已全部改写成正斜杠。

## 6. 规则与记忆

- 规则：工作区根 `AGENTS.md`（恒全量、不解析 frontmatter）+ 子目录 `AGENTS.md`
  （按子树作用域 `globs = <子树>/**`，未命中只列介绍行）+ 全局 `<数据目录>/rules/` + 工作区
  `.coder/rules/`（递归收 `*.md`）；层叠 **全局 < 工作区**，同名更具体者胜；
  子树 `AGENTS.md` 是根的增量，冲突时更近的优先于祖先。
  frontmatter 三字段 `alwaysApply` / `globs` / `description`，四档判定唯一实现在
  `prompt::rules::Rule::apply`。`globs` 的命中依据是本会话内工具读写过的文件（无 IDE 上下文这一维）。
  同名覆盖不适用于这一条：规则名与根 `AGENTS.md` 重名的被 `read_rule_dir` 跳过并告警
  （否则 `.coder/rules/x.md` 写 `name: AGENTS.md` 会把恒全量的根文件静默顶掉）。
- 记忆：工作区 `.coder/memory/` > 全局 `<数据目录>/memory/`；只注入介绍行，正文按需
  `read_file`。渲染按层分组：两层并存时才给组头（层名 + 目录），只有一层时目录由 `<memory path>`
  属性给出、条目只写相对文件名。

两者是两个独立变量（`rules` / `memory`），位置由模板定——旧实现在 Rust 里把记忆拼在规则
之后（`render_project_context`），那是「装配在代码里」的形态，已随模板化删除。

### 6.1 两类的分工与各自的失效形态

写哪一层不是风格问题，它决定「改动何时生效」与「过期时谁会报错」：

| | 规则（`AGENTS.md` + `.coder/rules/`） | 记忆（`.coder/memory/`） |
|---|---|---|
| 形态 | **可执行祈使句**：命令、常量、路径、「必须 / 不得」 | **事实缓存**：适用条件 + 结论 + 为什么这么做 |
| 进提示词 | `alwaysApply: true` 的**正文每轮全量** | 只有**介绍行**（层 + 体积 + 描述 + 正文首段摘要；行首是文件名，不在组目录下时才写完整路径） |
| 膨胀的后果 | 每轮 token 直接变多；没有回收 | 每轮 token 变多（条数无上限、不再驱逐）；输出顺序与内容都逐字稳定 |
| 过期时 | 读者按它执行，做错事 | 读者按它判断，判断错 |
| 护栏 | 字数/体积/条数**均不设上限**（旧棘轮与 `contextBudget` 门禁已删）；跨载体逐句重复无机械门禁（原 `instructionDedup` 已删），靠人工审 | 无强制门禁（缺 `description` 时索引行照实标注）；跨引用靠人工审（原 `refIntegrity` 已删） |

两条由此得出的硬口径（基础规则住 `rules/builtin/base/`、人格住 `Default.md`、机制说明住 `MECHANISM`，这里只讲**为什么**）：

- **条数不设上限，但「写进去」要能被检索到**：能不能被找到全看 `description`（原 `contextBudget.test.mjs`
  已随旧树删除，当前无机械门禁）。旧实现有条数上限与按分数驱逐，2026-12 随上限整族删除——所以现在不存在
  「写进去却不在索引里」，只存在「描述写得看不出该不该读」。
- **`模块::符号` 必须指向符号真正住的模块**：读者按记忆里写的模块去打开文件，
  搬走了就是扑空。旧树 `refIntegrity` ② 的模块级判据（2026-10-25 加严，已随 2026-12 前端重写删除）
  要求的正是这一点；在那之前的判据只比 `::` 后的最后一段符号名，于是「函数搬去别处」「模块整体删除」两类
  漂移全部绿灯（实测积了 47 处）。

### 6.2 「优化指令」是唯一走全量档的调用点（2026-12）

两条链共用**同一份收集结果**（`prompt::rules::collect` / `memory::collect`），渲染档位却不同：

| 调用点 | 规则 | 记忆 | 为什么 |
|---|---|---|---|
| 主对话（每 run、每工具轮） | `prompt::rules::render_for_prompt`：`alwaysApply` / 命中 `globs` 给正文，其余给介绍行 | `memory::render_for_prompt`：只给索引行，正文按需 `read_file` | 每个 run 都要付这份 token，上下文必须窄 |
| 优化指令（用户点一次） | `prompt::rules::render_full_for_prompt`：**每一条的正文都展开** | `memory::render_full_for_prompt`：**每一份的正文都读进来** | 点一次付一次；操作者明确要求「免费模型，不在乎消耗」 |

**这不是口径漂移，别把它当 bug 修回去。** 原 `polishContract.test.mjs` 已随旧树删除；
改 polish 渲染档时必须人工确认它仍走全量那两个函数。

全量档有一条不显眼的前提：**输出顺序必须确定**。`memory::render_full_for_prompt` 按
`path` 字典序排（不是按层或 mtime——`MemoryItem` 也没有 `score` 字段），因为这笔上下文是十几万 token，
而上游前缀缓存按**逐字节前缀**命中——顺序随文件 mtime 抖一次，整份 prefill 重算
（实测同一份上下文：顺序稳定时第二次 4.0s，随机顺序时 59.1s）。
护栏：`memory::tests::全量渲染逐字稳定且与mtime无关`。

## 7. 三类内容的放置判据（常驻 / 预设 / 按需）

system 里每多一段，都是**每一轮**都付的 token，而且内容越长越容易被模型当成行为要求去逐条
执行。反过来，藏得太深的内容等价于没有。所以只有一条判据，按「不告诉它会怎样」分三档：

| 类别 | 判据 | 载体 | 何时进场 |
|---|---|---|---|
| **常驻** | 不告诉它，它会**误用已注入的内容** | `BASE_SYSTEM_RULES`（基础规则 + 执行纪律）/ `DEFAULT_ROLE`（身份 + 工程准则）/ `env` / `rules`（`AGENTS.md` + alwaysApply 规则）/ `mechanism`（机制说明） | 每轮 |
| **身份** | 换掉它只是「换一个人来干」，不是「少说一句」 | 角色文件 `Agents/<id>.md`，缺省回落 `prompt::builtin::DEFAULT_ROLE` | 每轮按来源解析 |
| **规则** | 不告诉它，它只是**多查一次** | 全局 `<数据目录>/rules/` 与工作区 `.coder/rules/` | 随规则档位（`alwaysApply` / `globs` / `description`） |

这条线的由来（三段）：2026-11-19 `MECHANISM_FACTS` 被从 system 里拿掉——理由是「一千多字符
不是每轮都需要」；随后它下沉成说明文件并于 2026-11-26 并入规则系统成为宿主规则；
**2026-12 宿主规则层整层删除后它回到内部变量 `MECHANISM`**，重新每轮进 `<rules>`，
因为「规则与记忆的用法不在场」的代价是模型反复问同一件事（能写哪些键、放哪一层），
比一千多字符贵。判据本身不变：**不告诉它就会误用的，才常驻**；
而「数据目录在哪、端口多少、改完何时生效」属于**查一次就够**，以代码与记忆为准。

### 7.1 为什么没有「档位」

2026-11-18 曾有过 `full` / `lean` 两档（由预设声明，lean 不注入行为契约与工程事实）。
实测下来它解决的是**默认指令本身太重**，而不是「需要两种档位」：默认已经精简，档位不再有职责；
档位与身份来源叠在一起时行为不可复现。因此档位轴整份删除（见 §9），承载「原版整份指令」的
`Models/原版/system.md` 也随 `Models/` 目录一起删除。

### 7.2 内置 Default 身份来源（`identity::load`，命中即停）

1. 会话绑定角色（`<数据目录>/Agents/<id>.md`；未绑定时取全局默认 `agent_role`）
2. 内置 Default（`prompt::builtin::DEFAULT_ROLE`，正文住 `prompt/builtin/Default.md`；
   id 与显示名都是 `coder` / `Coder`）

**身份只有这条链**：`.coder/system.md` / `.pi/system.md` 两个工作区身份文件已删除，
不再参与解析。角色只贡献 `role`；技能只来自工作区 / 全局两层，没有角色专属技能层。
内置 Default 是「人格 + Coder 工程准则」；基础规则独立住在 base 段（先于角色），
所以换角色不会把它们一起换掉（见 §5）。

**角色的边界**：角色换 `role` 的正文，并用 frontmatter 元数据声明能力与角色属性：
`tools`（能力组 `read` / `edit` / `command` / `mcp` / `ask`；取代旧 `groups`，不保留旧键兼容；
缺省 = 不限制，显式空 = 没有工作区工具）、`dispatchable`（缺省 false，显式 true 才可被
`request_teammate` 派发）、`team_tools`（缺省 false，显式 true 才可用队友六工具）、
`model`（可选，队友会话用哪个模型：建会话前精确匹配且须可用，写进子会话 `session_models`；
省略时队友读时回落父会话）、`id`（可选，写了须与文件名一致，不一致告警跳过）、
`allowed_mcp_servers`。角色仍不创建
成员会话、不派生子系统。`tools` 只裁工作区工具与提问，`finish_task` / `todo_write` / 目标
这些宿主内在工具永不裁剪。
角色是身份**唯一**的可配置载体，按会话生效与锁定。

**YAML 载体已删除**（2026-12 操作者要求）：`<数据目录>/Agents/` 只装载 `.md`；
Zoo-Code `customModes` 解析（原 `roles/import.rs`）、导入/导出/删除端点与
`fileRegex` 路径级限制一并移除。内置池只剩两个角色（`coder` 唯一入口 + `general-purpose`
可派发），`ask` / `orchestrator` / `architect` / `debug` / `reviewer` / `researcher` 六个旧内置角色已删；
当前没有解析层别名（旧 `prompt-engineer` 已删除），清单里只出现真实角色 id。

### 7.3 不重建旧 `mode` / 多角色轴

旧的多模式系统已于 2026-10-22 整份删除（见 §9）；API 请求里早已没有 `mode` 字段（`ChatReq` 只有 `session_id` / `content` / `images`）。
旧的成员子会话、`team_*` 工具、验收轮与编排端点已于 2026-11-28 整份删除；**它们没有恢复**。
当前存在的是另一条通道：`request_teammate` 把任务派给**独立会话**里的队友，带自己的六个
工具与名册（`DESIGN-subagent.md`）；队友六工具由 `team_tools: true` 的角色使用（内置只有 `coder`），
`request_teammate` 省略 `role` 时缺省派 `general-purpose`。**角色本身是
2026-11-29 恢复的独立功能**（那次删除误伤了它）：一个 `.md` 换 `role`，可切换、按会话锁定。
界面上的「角色」仍只指这份身份，不等于旧团队配置。

实现落点：`identity.rs`（按优先级读取身份正文与来源）、`roles.rs`（装载 `Agents/*.md`、
内置模式池与 `ToolPolicy`）、`session_roles.rs`（会话绑定与锁定）、
`engine/agent/system_assembly.rs`（变量取值与追加段）、`tools::assembly::apply_role_policy`
（装配期裁剪）、`engine/agent/tool_round.rs`（执行期再拒一次）、`prompt::builtin::DEFAULT_ROLE`
（内置 Default 正文）。
用户视角的语义见 `docs/CONFIGURATION.md` §2.9。

### 7.4 宿主规则层（`crates/common/build-in-rules/`，**已删除**）

> **2026-12 现状**：这一层**已整层移除**——目录、rust-embed 内嵌、`prompt::rules::host` 释放模块全不在了。
> 行为纪律与安全边界搬到 `rules/builtin/base/`（组成 `BASE_SYSTEM_RULES`，进 system 的
> base 段、先于角色，任何角色都在场），人格与工程准则留在 `Default.md`，机制说明搬成内部变量
> `MECHANISM`；`prompt::rules::legacy::sweep` 与旧副本清理也已删除（不兼容、不清理旧副本）。下面保留的是它当时的形态
> （读时按本条校正）。

启动时先删掉 `<数据目录>/rules/` 下的全部 `coder-*.md`，再按内嵌清单整份写回；
写回的就是普通规则文件，按规则系统自己的档位进上下文：

- 八份 `alwaysApply: true`：原有的边界与凭据、交付、记忆怎么写、规则系统、工具使用，
  加上 2026-11-29 移植指令时拆出的三份——任务承诺、动作边界与可反驳半径、证据与止损。
  正文每轮整段进 `<rules>`，紧跟 `<role>`，对所有工作区生效。
- 按需的 `description` 档（工具获取与业务链复现、记忆沉淀与技能提炼、技能的使用与维护）：
  只给一行介绍，正文每轮不进上下文。
  模型判断用到时 `read_file` 取正文。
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
| 身份 + Coder 工程准则 | `prompt::builtin::DEFAULT_ROLE`（`Default.md` 正文；可被角色文件 `Agents/<id>.md` 替换） |
| 基础规则（所有工作区、任何角色） | `crates/app/src/prompt/rules/builtin/base/*.md`（`BASE_SYSTEM_RULES` 进 system 的 base 段，**先于角色**；五模块 + 执行纪律） |
| 行为纪律（本项目） | `AGENTS.md` + `.coder/rules/` |
| 规则与记忆怎么工作 | `prompt/builtin/mechanism.md`（`MECHANISM`，每轮进 rules 段） |
| 环境（cwd / OS / 实测 shell 的命令与编码口径 / 模型） | `prompt::render::env_text`（事实取自 `env_facts` / `ShellFacts`） |
| 规则本体 | `AGENTS.md` + `.coder/rules/` |
| 记忆本体 | `.coder/memory/`（正文按需读） |
| 配置事实（路径 / 端口 / 生效时机） | 以代码与实测为准（不写进提示词） |
| 单个工具的用法 | 该工具的 `description` |

**同一句要求只能住一处。** 抄两份就会改一处漏一处，而模型看到的是并集；
当前无机械门禁（原 `instructionDedup.test.mjs` 已随旧树删除），靠人工审。

## 8. 预览端点

- `GET /api/prompt?cwd=|session_id=`：主 agent 的 system + 首轮上下文 + `role_source`
  （**恒为字符串，不会是空串**：内置档是 `内置 ` + `roles::DEFAULT_NAME`，即 `内置 Coder`，
  自定义角色是 `角色 <id>`）。响应还带 `sections`：各段字符数，主会话第一段恒为 `base`
  （模板写坏退回兜底时是单段 `skeleton`）。

`GET /api/prompt` 与运行**同源**：直接调 `engine::agent::build_system_prompt`，
不另写装配，避免「预览说一套、实际发一套」。无 `session_id` 时没有「会话归属」可查：
`<capabilities>` 的可派发角色清单按主会话处理（与 `tool_assembly` 的 `session == None` 同口径），
否则预览会比真实运行少一段（已修）。

## 9. 历史（已删除，仅供追溯）

- 多模式、会话级模式锁定、模式专属技能容器（`.coder/modes/<名>/skills/`）、
  `plan` 内部只读模式、`external = false` 极简模式：2026-10-22 整份删除。
- `.coder/system.md` 曾是「默认模式模板的前置身份」，后改为「整份替换内置模板」，
  2026-10-23 起改为**只替换身份变量**；2026-12 连同 `.pi/system.md` 整份删除。
- `.pi/system.md` / `system_append.md` / 全局 `system.md` 通道已于 2026-10-21 删除；
  2026-10-23 起 `.pi/system.md` 作为**身份覆盖的兼容路径**恢复（`.coder/system.md` 优先）；
  2026-12 操作者要求不再兼容其它编程工具的配置，两个工作区身份文件一并删除，
  身份只剩角色文件一条来源。`.pi/skills` 兼容层同批删除。
- 内置提示词与内置规则的 `.md` 载体、`how-to-write-agent` 的落盘副本与按路径读取：
  2026-10-23 整份删除。
- `full` / `lean` 两档位、身份文件里的 `<!-- tier: … -->` 声明、`models::Tier`、
  `engine/agent/tier_tests.rs`、界面上的「轻」徽标：2026-11-18 已删除（理由见 §7.1）。
- 外置身份目录 `<数据目录>/Models/`（`<id>/system.md` + `skills/`）、`models` 模块、
  身份技能层、`/api/models` 三个端点：2026-11-28 已删除。
- 多角色团队、Orchestrator 编排、外部子代理、成员子会话与全部 `team_*` 工具：2026-11-28
整份删除。（角色于 2026-11-29 作为独立身份功能恢复；编排端点与成员子会话不恢复。）
- **自研子代理循环**：2026-11-28 删除后多次重写均失败，成因同一条——「同一会话至多一个活跃
  run」的硬不变量（`idx_runs_one_active`）使子代理必须另起会话，而上下文回注与事件流复制
  随之变成两套第二实现。2026-11-29 曾改为「不自研、只派外部 `codex exec`」（`subagent` 模块 +
  `run_subagent` 工具）；**2026-12 该工具也一并移除**（判据见 `DESIGN-codex-parity.md` §3）：
  到外部执行器请直接用 `run_command` / `background_run` 跑 `codex exec`，那一条可回查、可终止。
  因此「外部子代理不恢复」这条覆盖的是**派外部 CLI 的那条路**与多角色编排。
  **但子代理本身已经回来了，而且换了一条路**：「同一会话至多一个活跃 run」的不变量没破，
  子任务直接派进**另一个会话里的普通 run**（`request_teammate` / `assign_task` / `wait_teammate`，
  生命周期 / 终态摘要 / `done` 判据全部复用同一套，没有第二实现）——
  见 `docs/DESIGN-subagent.md`。设计要点：子代理不是「父会话的中间层」，是一个真会话。
- `ENGINEERING_FACTS` 常量：2026-11-18 并入内置技能正文，`engineering_facts` 变量从模板里移除；
  2026-11 技能整族删除后改为注入规则，随后事实页也被操作者删除。
- `DEFAULT_INSTRUCTIONS` 常量与 `<instructions>` 标签：2026-11-20 整段删除。行为要求改住
  `AGENTS.md` / `.coder/rules/`、基础规则 `crates/app/src/prompt/rules/builtin/base/`
  或工具 `description`，身份段（`Default.md`）只回答「我是谁」。
- **基础规则独立成段（2026-12 末）**：执行纪律从身份正文搬出，与记忆 / 规则引擎 /
  AGENTS.md / 子代理 / 工具协议组成 `BaseSystemRules`（`rules/builtin/base/`），
  由 system 模板的 `base` 标签在**角色之前**下发。角色文件从此在结构上碰不到基础规则，
  优先级「内置基础规则 > 项目 `AGENTS.md` > 角色专属指令」不再依赖模型记住一句文案。
  同步改动：`DEFAULT_ROLE` 只留 Coder 人格与工程准则，默认角色 id 与显示名改为 `coder` / `Coder`，
  内置子代理角色统一 `## 职责边界` / `## 输入契约` / `## 输出契约` 三节，
  子目录 `AGENTS.md` 按子树 globs 增量加载。
- `prompt::render::fill` / `fill_inline`（**已删除**：旧实现只做两处 `str::replace` + 缺段补末尾，模板引擎改造后由 `render` / `render_fragment` 取代）：
  2026-10-23 由 minijinja 模板取代。
