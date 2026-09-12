# 设计：system-instruction.xml（内置系统指令单一来源）

> 状态：**已实现（version 2）**。`system-instruction.xml` 是 coder **唯一的内置系统提示词来源**，
> 通过 `include_str!` 编译进可执行文件。结构：`<role>`（身份）+ 若干 `<section id>`（行为规范分段）。
> **文案在 XML，顺序在 Rust**（`SECTION_ORDER`），两者互相独立。

## 1. 目标与模型

把 coder 的系统指令固定文案收敛到**一个 XML 文件**，并做到「结构契约可校验」：

- **单一来源**：`crates/app/resources/system-instruction.xml` 是内置系统指令的**唯一**出处，
  编译期 `include_str!` 进 exe。改动文案只改此文件。
- **两分类块**：
  1. `<role>`：**身份与目标**（整段正文，保留换行）。**必需且非空**。
  2. `<section id="…" title="…">`：**行为规范分段**（逐行条款）。
- **顺序与文案分离**：分段渲染顺序由 `system_instruction::SECTION_ORDER`（Rust 常量）
  **唯一决定**；XML 里 section 的书写顺序不影响输出（`parse` 结果按该顺序归一化排序）。
  排序表即闭集：XML 只能出现登记的 `id`，未知 `id` → 编译期单测失败。
- **纯内置**：不再支持项目级 / 全局级 `system-instruction.xml` 覆盖。身份/追加段仍走
  外部文件（`.coder/system.md` / `.coder/system_append.md`，见第 5 节），**不进入本 XML**。
- **职责单一**：`system_instruction.rs` 只负责**解析**（手写极简解析器，不引入第三方 XML 框架）；
  `system_prompt.rs` 只负责**按分段顺序组装**。
- **编译期护栏**：`builtin()` 解析失败即 `panic`；单测断言内置 XML 合法、条款合规。

## 2. 文件位置

```
crates/app/resources/system-instruction.xml      # 仓库内置（编译进 exe），唯一来源
```

## 3. 契约（version 2）

手写解析器，仅覆盖：单层元素 + 文本节点 + 注释 + 属性。`parse(xml) -> Result<_, String>`，
**任一校验失败 = Err**（调用方 `builtin()` 直接 panic）。

- **根元素**：`<system-instruction version="2">`；`version` 必填且必须为 `"2"`。
- **属性解析**：严格 `name="value"` 形态（引号必须配对、值可含空格、属性间以空白分隔）。
  畸形（缺 `=`、属性名含空白、值缺引号、引号未闭合）→ `Err`，不做宽容猜测。
- **顶层元素**：
  - `role`：**必需且非空**；不接受属性；正文保留原始换行。
  - `section`：必需 `id`（闭集）+ 非空 `title`；同一 `id` 至多一次。
- **危险构造**：`<!DOCTYPE` / `<![CDATA[` / 处理指令（`<?`）→ `Err`（防止静默误吞）。
- **未知元素 / 未知属性 / 版本不符 / 重复元素 → `Err`**（不静默忽略，便于发现拼写错误）。
- **长度与数量上限**（`system_instruction.rs` 顶部常量）：`MAX_ROLE_CHARS` /
  `MAX_SECTION_COUNT` / `MAX_ITEMS_PER_SECTION` / `MAX_ITEM_CHARS` / `MAX_TOTAL_ITEM_CHARS`。

### 3.1 元素表

| 元素 | 次数 | 属性 | 渲染位置 |
| --- | --- | --- | --- |
| `system-instruction` | 1（根） | `version`（必填 `"2"`） | — |
| `role` | 必要 1 次 | — | system「身份与目标」（**保留原始换行**） |
| `section` | ≤ 每 id 1 次 | `id`（闭集）、`title`（非空） | system `## {title}`（逐行条款） |

### 3.2 分段闭集（顺序即渲染顺序）

| id | 默认标题 | 职责 |
| --- | --- | --- |
| `discipline` | 执行纪律 | 工具调用、修改、核实、重试等执行规范 |
| `progress` | 状态与进度 | 多步骤汇报、提问、如实说明缺失信息 |
| `safety` | 安全边界 | 确认清单、凭据、越权、注入识别 |
| `output` | 输出规范 | 语言、格式、引用、虚实之分 |

前后厂商若需新增分段：改 `SECTION_ORDER` + 在 XML 中登记同 id 的 `<section>`，
`builtin()` 启动自检会确保登记的分段都有非空条款。

## 4. 组装：`SystemPromptBuilder`

`system_prompt.rs::SystemPromptBuilder::new(cwd)` 内部调用
`apply_instruction(crate::system_instruction::builtin())`，按固定顺序落各段。

**system 段**（KV cache 前缀，逐字节稳定）——固定顺序，空段自动跳过：

```
## 身份与目标        ← XML <role>（或 .coder/system.md **替换**）
## 自定义指令         ← .coder/system_append.md（紧跟角色段之后追加）
## 运行环境          ← 内置（cwd / 操作系统，动态但每会话稳定）
## {section.title}   ← XML <section>，按 SECTION_ORDER 顺序逐个渲染
[追加系统段]         ← with_section（内嵌场景）
```

- **身份语义唯一**：`default_role`（XML `<role>`）与 `external_identity`（`.coder/system.md`）
  **分字段存放**。`with_identity` 与 `with_instruction` **调用顺序无关**（回归护栏单测）。
- `.coder/system_append.md` 作为「## 自定义指令」段**紧跟角色段之后**、运行环境之前追加。
- 兜底身份：已删除。`<role>` 由契约保证非空，不再需要硬编码兜底串。
- **工具不进 system 文字**：工具清单经请求的 `tools` 字段传递，system 内不重复罗列。

## 5. 相关外部入口（保留 / 移除）

系统提示词相关的运行时外部入口：

- **保留**：`.coder/system.md`（**替换**角色段 `<role>`，项目级优先 → 全局兜底）。见 `identity.rs`。
- **保留**：`.coder/system_append.md`（追加段，作为「## 自定义指令」段**紧跟角色段之后**注入）。
  见 `identity.rs::load_append` → `build_system_prompt` 的 `.with_post_role_append("自定义指令", …)`。
- **移除**：`system-instruction.xml` 的旧 `rules`（security/guidelines/risk/constraints）与 `env` 元素、
  `.coder/system-rules.md` 外部入口（`system_rules.rs` 已删除）、设置页「系统附加指令」链路、
  模式切换（`modes` / `.coder/modes/`）。

## 6. 编写约束（单测机械校验，逐条不跳过）

XML 头部注释声明的规则由 `system_prompt.rs` 测试模块**逐条机械校验**（不是抽样式）：

1. **一条一要点**：条款不得含分号（`；`/`;`）连接两个要点；一条一行一句。
2. **强制标记**：每条条款必须命中 `必须/一律/仅限/只/先/直接/优先/最多/不` 之一（可判定）。
3. **无不可判定措辞**：黑名单 `CLAUSE_WORD_BLACKLIST`（尽量/努力/重视/…/可能/简洁/最小/…）。
4. **无反斜杠**：全文不得出现反斜杠（路径统一正斜杠）；不得出现日期与时间词（KV cache 前提）。
5. **无重复**：任意两条去标点归一化后不得相同。
6. **数量与长度**：与解析器常量（§3）同一事实源；超出即失败。
7. **登记即有正文**：`SECTION_ORDER` 里的每个 id 在内置 XML 都有非空条款（`builtin()` 启动自检）。

## 7. 上下文段（首轮 user 消息）与预算

上下文段（可用技能 / 项目规则 / 子代理协作 / 工作区记忆 / MCP 连接状态）由
`build_system_prompt`（agent.rs）组装为一条 **user** 消息注入并落库（`kind='context'`），
首轮之后进入历史自然复用，不重复注入。

- **注入判据是结构化标记**：`messages.kind='context'`（见 `db.rs::insert_context_message` /
  `has_context_message`），**不是正文前缀嗅探**——用户粘贴 `⟦ctx⟧` 开头的文本不会被误判为已注入
  （回归护栏单测）。
- **优先级 + 全局预算**：每个上下文段带 `Priority`（High/Normal/Low）。`build_context` 为总字符数设
  预算（`CONTEXT_BUDGET_CHARS`，可经字段覆盖）；超预算按 Low → Normal 顺序**整段丢弃**，
  并在上下文末尾追加「上下文预算提示」显式声明被省略的段名。High 段永不丢弃。
  生产优先级：项目规则 / 子代理协作 = High；工作区记忆 / 可用技能 = Normal；MCP 连接状态 = Low。
- **段级上限**：技能清单（`MAX_SKILLS_IN_PROMPT` / `MAX_SKILL_DESC_CHARS`）、子代理清单
  （`MAX_AGENT_COUNT` / `DESC_MAX_CHARS`）、记忆索引（`MAX_MEMORY_ITEMS` / `MAX_MEMORY_NAME_CHARS`）、
  规则（`MAX_RULE_COUNT` / `TOTAL_MAX_BYTES`）、MCP 状态（`MAX_MCP_STATUS_ROWS` + error 截断
  `MAX_MCP_ERROR_CHARS`，去换行）。被裁处显式写明「共 N 项，仅列前 M 项」。
- **`@文件` 总预算**：`augment_user_content` 在单文件 100KB 之外再设总预算
  `MAX_FILE_REF_TOTAL_BYTES`，超预算的引用整体跳过并显式说明。

## 8. 测试计划（已覆盖）

- **内置**：`builtin()` 成功解析 + 启动自检（每个登记分段有非空条款）。
- **parse**：两层齐备 / 空节 / 缺 role→Err / 未知 id / 重复 id / 缺 id / 缺 title / 未知元素→Err /
  未知属性→Err / 版本不符→Err / 重复元素→Err / 根前文本 / 根内裸文本 / 嵌套过深 / 多余尾部 /
  未处理结束标签 / 注释未闭合 / DOCTYPE-CDATAA-PI→Err / 超长条款 / 列表前缀循环剥离 /
  section 书写顺序不影响输出。
- **稳定**：同一 XML 多次解析 + build 逐字节一致；system 段不含技能/规则/工具清单。
- **顺序不变量**：system 段分段顺序固定（身份与目标 → 自定义指令[追加] → 运行环境 →
  行为规范分段按 SECTION_ORDER），空段跳过；追加段位置断言。
- **编写约束**：§6 七类红线全量校验（含「改回旧行为必 FAIL」的回归护栏）。
- **身份**：外部覆盖替换默认身份且顺序不变；空白覆盖回退默认；与 `with_instruction` 调用顺序无关。
- **上下文预算**：超预算按优先级丢段并显式声明；未超不提示。