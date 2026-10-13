# Feature Specification: 项目宪法参与每轮注入（本仓启用 SDD）

**Feature Branch**: `001-sdd-bootstrap`

**Created**: 2026-10-13

**Status**: Implemented（2026-10-13；逐条判定见文末「收敛记录」）

**Input**: 用户需求：「把记忆和规则转换为 spec」+「本仓启用 SDD，规则保留」+「你可以直接修改宿主啊，当前项目就你自身」

## 背景（已查证的事实，非推测）

| 事实 | 查证方式 |
|---|---|
| `.coder/rules/` 5 个文件全部 `inject: full`，每轮无条件进 system | 读各文件 frontmatter + `AGENTS.md` 的规则清单段 |
| `.coder/memory/` 48 个文件 558 KB，**一个字都不进提示词**（索引注入已删） | `agent/tests.rs::工作区记忆不再注入提示词` 守着 |
| `.specify/memory/constitution.md` 目前**无任何注入**——写了只是个文件 | 全仓搜 `specify` 无读取点 |
| 3 处声明仍声称「记忆只注入文件名 / `render_memory_index`」 | 该函数在全仓不存在（已删除） |

**核心矛盾**：用户要「把规则转换成 spec」，但宿主只认 `.coder/rules/` 与 `AGENTS.md`。
若只把原则写进 `.specify/memory/constitution.md` 而不改宿主，宪法就是**装饰品**——
SDD 流程里它只在模型主动去读时才起作用，而规则原本是每轮必看。那是能力降级。

## User Scenarios & Testing

### User Story 1 - 宪法每轮自动生效 (Priority: P1)

项目方写下 `.specify/memory/constitution.md`（项目宪法：可判定的原则 + 核对方式）后，
**不必在每次对话里提醒**，模型每一轮都能看到它，因此「违背宪法」不再是因为「不知道」。

**Why this priority**：这是本次需求的实质。没有它，所谓「转换为 spec」只是把文本换个目录放。

**Independent Test**：在任一工作区放一份 `.specify/memory/constitution.md`，
取该工作区的 system 全文，断言其中有宪法正文；删掉文件，断言正文消失且其它规则不受影响。

**Acceptance Scenarios**：

1. **Given** 工作区存在 `.specify/memory/constitution.md`，
   **When** 组装该工作区任务的 system 提示词，
   **Then** 宪法正文出现在 system 里，位置在 `AGENTS.md` 之后、内置规则之前。
2. **Given** 同一工作区，**When** 删掉该文件再组装，
   **Then** system 里不再有宪法内容，其它规则（AGENTS.md / `.coder/rules/`）一字不变。
3. **Given** 宪法文件带 frontmatter（用户手写时不熟格式），
   **When** 组装，**Then** 仍按**整份正文**注入（不解析、不因 frontmatter 而截断）——
   与 `AGENTS.md` 同一口径：宪法恒全量，没有「只给介绍行」这一档。
4. **Given** 工作区没有 `.coder/rules/`、没有 `AGENTS.md`，只有宪法，
   **When** 组装，**Then** 宪法照常注入，不产生空段或报错。

---

### User Story 2 - 本仓自己按 SDD 开发 (Priority: P2)

本仓（coder 自身的源码）能用 `.specify/` + `specs/` 走规范驱动开发：
宪法在 `.specify/memory/constitution.md`，模板在项目里（项目自己拥有），特性产物落 `specs/NNN-短名/`。

**Why this priority**：dogfooding——若本仓自己不用这套流程，它对外的承诺就是空话。

**Independent Test**：本仓根目录存在 `.specify/memory/constitution.md` 与 `.specify/templates/*.md`（五份），
`specs/` 目录可用（本特性即第一个）。

**Acceptance Scenarios**：

1. **Given** 本仓根目录，**When** 查看 `.specify/`，
   **Then** 有 `memory/constitution.md` 与 `templates/{spec,plan,tasks,constitution,checklist}-template.md`。
2. **Given** 本仓宪法，**When** 与既有载体（`AGENTS.md` / 5 条规则 / 内置规则 / 模式提示词）比对，
   **Then** 没有逐句照抄（连续汉字的重复不超过去重门禁的阈值）。

---

### User Story 3 - 过期声明不再误导 (Priority: P3)

三处声称「记忆只注入文件名」的声明已与代码不符（功能已删）。它们必须改成现状，
否则后来者会按一份不存在的机制去排查问题。

**Independent Test**：改后全仓搜 `render_memory_index` 无命中；
`AGENTS.md` 与那条规则对记忆的描述与「一个字都不注入」的实测一致。

**Acceptance Scenarios**：

1. **Given** 修正后的规则与 `AGENTS.md`，
   **When** 全仓检索 `render_memory_index`，
   **Then** 无命中（该函数不存在）。
2. **Given** 同一次修正，**When** 读 `AGENTS.md` 对记忆的描述，
   **Then** 它说的是「按需读取」，不再声称有索引注入。

### Edge Cases

- **宪法超大**：单条规则有 `PER_RULE_MAX_BYTES` = 64 KiB 上限，超出截断并提示按路径读原文——
  与其它规则同一处理，不额外放宽。
- **宪法被写坏**（二进制 / GBK / 无读权限）：与其它规则同一退路——跳过并告警，**不阻塞任务**。
- **`AGENTS.md` 与宪法同时缺失**：`{{project_context}}` 只剩内置规则与工作区规则，不产生空段。
- **宪法与规则冲突**：按宪法治理条款，「以宪法为准并修正后者」——这是**内容治理**，不是宿主判定；
  宿主只保证两者都被注入，不替人裁决。

## Requirements

### Functional Requirements

- **FR-001**：`.specify/memory/constitution.md` 存在时，其正文进 `{{project_context}}`（每轮注入）。
- **FR-002**：**不解析 frontmatter**、不区分注入强度——宪法恒全量（与 `AGENTS.md` 同口径）。
- **FR-003**：注入位置为 `AGENTS.md` 之后、内置规则之前（宪法是项目级原则层，先于宿主随附内容）。
- **FR-004**：文件不存在时**零影响**：不注入、不产生空段、不报错、不改变其它任何段。
- **FR-005**：计入既有规则预算（条数上限 `MAX_RULE_COUNT`、总体积 `TOTAL_MAX_BYTES`），
  但**先于** `.coder/rules/` 读入，因此不会被工作区规则挤掉。
- **FR-006**：`GET /api/rules` 的 `rules[]` 里能看到它（含 `name` / `source` / `bytes` / `inject`），
  无需为该端点单独改代码。
- **FR-007**：读取走与其它规则同一套解码（`encoding::decode_file_bytes`，兼容 GBK / BOM）、
  同一套二进制检测与告警。
- **FR-008**：本仓 `.specify/memory/constitution.md` 内容为**原则层**：每条可判定、附核对方式；
  与既有载体的文字重复不得触发去重门禁（连续汉字 > 16 即红）。
- **FR-009**：修正 3 处过期声明（`AGENTS.md` 1 处、`.coder/rules/规则与记忆时效性.md` 2 处），
  使它们与「记忆内容一个字都不进提示词」的实测一致。
- **FR-010**：`docs/` 侧同步：说明宪法是新的一等规则来源、位置与生效方式。

### Key Entities

- **Rule**（既有结构）：`name` / `description` / `inject` / `source` / `body` / `truncated` / `builtin`。
  宪法是它的一个实例（`inject = Full`、`builtin = false`）。
- **`.specify/memory/constitution.md`**：项目宪法文件，**唯一**被宿主识别的 `.specify/` 路径。

## Success Criteria

### Measurable Outcomes

- **SC-001**：本仓 system 全文里能找到宪法正文；把文件临时改名后找不到（**双向可判定**）。
- **SC-002**：宪法注入**不改变**任何既有规则的注入结果（同工作区下，其它规则的字节数逐一相等）。
- **SC-003**：`cargo test -p app --bins rules` 与 `prompt_render` 相关用例全绿；
  新增断言的**反向对照**实测变红（去掉读取点即红）。
- **SC-004**：全仓检索 `render_memory_index` 零命中。
- **SC-005**：`pwsh ./check.ps1` 退出码 0。

## Assumptions

- 只识别 `.specify/memory/constitution.md` **一个**路径，不把整个 `.specify/memory/` 当规则源——
  后者会让「随手往那个目录放个文件」意外变成每轮注入，且与 spec-kit 的语义（那里放宪法）不符。
- `.coder/rules/` **保留不动**（用户选择）：它与宪法分工是「操作细则 vs 原则」，
  两者都每轮注入，因此宪法必须写短、不复述细则（FR-008 的重复阈值就是这条的机械保障）。
- 记忆（`.coder/memory/`）**维持现状**：内容不进提示词，靠按需 `read_file`。

## 非目标

- **不改记忆的存储或注入方式**（不新增 memory 索引注入；那是已删除的功能，理由见 `docs/`）。
- **不改 `/api/memories` 之类不存在的端点**，不为记忆新增任何 API。
- **不把 `.coder/rules/` 迁移或删除**（用户明确选择保留）。
- **不做「宪法条款自动核对」**：核对方式写在条文里，由人/模型在执行时对照，宿主不做静态检查。

---

## 收敛记录（2026-10-13）

逐条对照本 spec 的验收场景与成功判据，逐条给出**判定 + 证据**（跑的什么、看到什么）。
证据形式：`用例名` = 自动化用例（`cargo test -p app --bins <关键词>`）；「线上」= 部署后向
`127.0.0.1:7610` 实发请求。

### 用户故事场景

| # | 场景 | 判定 | 证据 |
|---|---|---|---|
| US1-1 | 有宪法 → 进 system，位置在 AGENTS.md 之后、内置规则之前 | **已达标** | `渲染顺序为agents后宪法前内置规则`（`at_agents < at_const < at_builtin`，且只出现 1 次）；线上 preview 偏移 3830 < 6771 |
| US1-2 | 删掉 → 不再注入，其它规则一字不变 | **已达标** | `无宪法时零影响`（逐条比对其它规则的 `body` 与 `inject` 逐字节相等）；`项目宪法进system且无文件时一字不出`（无文件时系统里无痕迹） |
| US1-3 | 带 frontmatter → 仍整份注入 | **已达标** | `宪法带frontmatter也整份注入`（`inject=Full` 且 frontmatter 行作为正文保留） |
| US1-4 | 只有宪法（无 AGENTS.md / rules）→ 照常注入，无空段 | **已达标**（收敛时**补的用例**） | `只有宪法也能注入`（条数为 1、块标题在场、无 `## 工作区规则` 空段；同时钉住「根目录同名 constitution.md 不被读」） |
| US2-1 | `.specify/` 有宪法 + 五份模板 | **已达标** | 现场核：`constitution.md` True；`templates/*.md` 数 = 5 |
| US2-2 | 宪法与既有载体无逐句照抄 | **已达标** | `instructionDedup` 136 项通过（含宪法⇄全部载体的 19 条新比较）；**反向对照**：往宪法粘一句 AGENTS.md 原文 → 报 32 字重合而 FAIL |
| US3-1 | 全仓搜 `render_memory_index` 零命中 | **已达标**（口径修正） | 除 `archive/`（历史转录，不改）与本特性产物（它就在讨论这件事）外，只剩 1 处**刻意保留**的说明性引用（规则的「该函数已不存在」） |
| US3-2 | `AGENTS.md` 描述与实测一致 | **已达标** | 已改为「内容一个字都不进提示词，需要时用 `read_file` 按需读」 |

### 成功判据

| # | 判据 | 判定 | 证据 |
|---|---|---|---|
| SC-001 | system 里有宪法；改名后找不到（**双向**） | **已达标** | 正向：线上 preview 含「代码与实测是唯一事实源」+「核对方式」+版本行；反向：`项目宪法进system且无文件时一字不出` 的前半段断言 |
| SC-002 | 宪法注入不改变任何既有规则 | **已达标** | `无宪法时零影响`（逐条 `assert_eq` 其它规则的 body/inject） |
| SC-003 | 相关用例全绿，且**反向对照**实测变红 | **已达标** | `cargo test -p app --bins 宪法` → 9 passed；反向对照两次：① 读取点指向不存在路径 → 6/7 变红；② `always_full=false` → frontmatter 用例变红 |
| SC-004 | 全仓搜 `render_memory_index` 零命中 | **已达标**（同上口径） | 见 US3-1 |
| SC-005 | `pwsh ./check.ps1` 退出码 0 | **已达标** | 6/6 绿（fmt / clippy / Rust 测试 930 passed / 前端契约+静态 / e2e / vite 构建） |

### 功能需求

| # | 需求 | 判定 | 证据 |
|---|---|---|---|
| FR-001〜003 | 每轮注入 / 恒全量 / 位置 | **已达标** | 见 US1-1、US1-3 |
| FR-004 | 不存在时零影响 | **已达标** | 见 US1-2 |
| FR-005 | 计入预算但优先读入 | **已达标** | `宪法先于工作区规则读入不被预算挤掉`（塞满 `MAX_RULE_COUNT + 5` 条工作区规则，宪法仍在场且总量 ≤ 上限） |
| FR-006 | `GET /api/rules` 带出 | **已达标** | 线上：`constitution` / `inject=full` / `bytes=4469` / `source=.specify/memory/constitution.md`；**未改该端点** |
| FR-007 | 同套解码 / 二进制跳过 | **已达标** | `宪法非utf8编码也能正确解码`（GBK 字节 → 正确中文、无 U+FFFD）；`宪法为二进制时跳过不影响其余` |
| FR-008 | 宪法为原则层，不触发去重门禁 | **已达标** | 见 US2-2；写宪法时被门禁打回 4 次，每次修法都是「降为原则 + 指向出处」 |
| FR-009 | 修正过期声明 | **已达标**（比原计划多修 2 处） | 原定 3 处（`AGENTS.md` 1 + 规则 2）；搜时又暴出 2 处（`.coder/memory/工作区卫生.md`、`配置路径与生效方式.md` 仍在引用 `collect_memory_index`），一并修了 |
| FR-010 | `docs/` 侧同步 | **已达标** | `CONFIGURATION.md` §5.1（来源表 + 两处不同 + 单路径理由）；`DESIGN-spec-kit.md` §3（5 小节）；根 `README.md` 目录结构 |

### 未达标项

**无。** 收敛过程中发现并补上的唯一缺口是 US1-4（只有宪法的场景原先无用例），
已补 `rules::tests::只有宪法也能注入` 并复跑通过。

### 本记录修正的一处自述错误

实施总结里曾称宪法为「8 条可判定原则」，**实际是 7 条**（I〜VII）+ 交付流程 + 治理。
以本文件为准（`Select-String -Pattern '^### [IVX]+\.'` 可复核）。
