# Implementation Plan: 项目宪法参与每轮注入（本仓启用 SDD）

**Feature**: `001-sdd-bootstrap` | **Spec**: [`spec.md`](./spec.md) | **Created**: 2026-10-13

## 技术上下文（已查证，非推测）

| 项 | 值 | 查证方式 |
|---|---|---|
| 落点 | `crates/app/src/rules/mod.rs` | 全仓唯一的规则采集实现 |
| 现有来源 | `AGENTS.md`（恒全量）+ `.coder/rules/*`（按 frontmatter） | 读 `collect()` |
| 恒全量的既有做法 | `read_rule(path, name, is_agents=true)` → 不解析 frontmatter、`inject=Full` | 同上 |
| 渲染入口 | `render_for_prompt()`：AGENTS.md 块 → 内置规则 → 工作区规则 | 读该函数 |
| 对外面 | `GET /api/rules` 直接用 `rules::collect`，**无需改动** | 读 `routes/files.rs::list_rules` |
| 去重门禁 | `frontend/src/instructionDedup.test.mjs`，阈值 16 连续汉字 | 读该文件 |
| 预算常量 | `MAX_RULE_COUNT`=50、`TOTAL_MAX_BYTES`=256 KiB、`PER_RULE_MAX_BYTES`=64 KiB | 读同文件 |

**无新增依赖、无 DB 变更、无新端点。**

## 宪法检查

| 条款 | 结论 | 说明 |
|---|---|---|
| I. 代码与实测是唯一事实源 | 符合 | spec 的背景表逐条附查证方式；实现后以实测为准复核 |
| II. 判据唯一 | 符合 | 只改 `rules::collect` 一处；`/api/rules` 与 system 渲染都经它，天然共用 |
| III. 长期资源有界 | 不适用 | 不新增长期结构、不新增常驻循环 |
| IV. 破坏性改动先确认回滚 | 不适用 | 纯新增读取点；回滚 = 删掉那个读取点（一处改动） |
| V. 门禁改动必做反向对照 | **符合（本次必做）** | 新增断言要证明会红：去掉读取点 → 用例必须失败 |
| VI. 改动完整性 | 符合 | 影响面见下节清单，逐项落实 |
| VII. 验证分级如实标注 | 符合 | 交付分「已通过 / 未验证」两段 |
| VIII. 治理条款自身 | 符合 | 宪法是本特性产物，其条款被本次实现自检过一遍 |

**无违背项，Complexity Tracking 不需要。**

## 决策与取舍

### D1. 只识别 `constitution.md` 一个路径，不整目录扫描

`collect` 只认 `.specify/memory/constitution.md`。理由：若扫整个 `.specify/memory/`，
「往那个目录随手放个文件」会**意外变成每轮注入**（用户不知道；且该目录按 spec-kit 语义是放宪法的地方，
不是规则目录）。显式单路径让「什么会被每轮注入」保持可枚举、可解释。

**否掉的备选**：把 `.specify/memory/` 加进 `collect_memory_index` 那类扫描——该函数已不存在（记忆索引注入已删），
且会与「记忆按需读取」的现状自相矛盾。

### D2. 恒全量，不解析 frontmatter

宪法若支持 `inject: index`，会出现「宪法存在但内容不进提示词」的状态——那正好违背宪法存在的意义。
因此与 `AGENTS.md` 同口径：**整份进正文**，作者要控制长度就自己写短。

实现上复用 `read_rule` 的既有分支：把参数名从 `is_agents: bool` 改为语义更准的 `always_full: bool`
（同一分支现服务两个调用点），不新增第二套解析路径。

### D3. 渲染位置：AGENTS.md 之后、内置规则之前

顺序表达层级：工作区硬约束 → **项目宪法** → 宿主内置规则 → 工作区规则。
放在内置规则之前是因为宪法是**项目自己的**原则，应压过宿主随附的通用纪律（治理条款也是这么写的）。

### D4. 计入预算但优先读入

宪法在 `.coder/rules/` 之前读，因此永远不会被工作区规则挤掉（那 50 条上限是给用户规则用的）。
它仍计入总量，避免「宪法写 200 KB」把上下文撑爆。

### D5. 纳入去重门禁

`instructionDedup.test.mjs` 的 `CARRIERS` 加一条宪法。
宪法天然想复述 `AGENTS.md` / 规则的内容（它就是从那里提炼的），这个门禁是**唯一**能机械拦住复述的手段。
已预检：当前宪法对全部载体（含模式/子代理提示词）的最长连续汉字重合 ≤ 16。

## 变更面清单（逐项：动不动、动哪里）

| 面 | 动否 | 位置 |
|---|---|---|
| 规则采集 | **动** | `rules/mod.rs::collect`（新增读取点） |
| 规则渲染 | **动** | `rules/mod.rs::render_for_prompt`（新增一个块） |
| 常量 | **动** | `rules/mod.rs`（路径常量 + 规则名） |
| 规则单测 | **动** | `rules/tests.rs`（新增用例 + 反向对照说明） |
| 装配链测试 | **动** | `agent/tests.rs`（system 里能找到宪法正文） |
| 去重门禁 | **动** | `frontend/src/instructionDedup.test.mjs`（CARRIERS 加一条） |
| `/api/rules` | 不动 | 走 `collect`，自动带出（FR-006 由实测确认） |
| DB / 迁移 | 不动 | 不涉及持久化 |
| 模式 / 子代理 / 技能 / 命令 | 不动 | 不改变各自语义 |
| 本仓 `.specify/` | **动（新增）** | `memory/constitution.md` + `templates/*.md`（五份） |
| 本仓 `specs/` | **动（新增）** | 本特性目录 |
| 过期声明 | **动** | `AGENTS.md`(1) + `.coder/rules/规则与记忆时效性.md`(2) |
| 用户文档 | **动** | `docs/CONFIGURATION.md` §5.1 规则来源、`docs/DESIGN-spec-kit.md`（宪法一节） |
| 架构文档 | 不动 | 无跨模块契约/顺序变化（规则采集是模块内新增来源） |
| 目录结构 | **动** | 根 `README.md`（`.specify/` 一行） |
| 记忆 | **动** | 新增/更新一条（宪法生效方式 + 记忆不注入的现状） |

## 测试策略

| 层次 | 用例 | 验证什么 |
|---|---|---|
| 单元（`rules/tests.rs`） | 宪法进 collect 且 `inject=Full`、`builtin=false` | FR-001 / FR-002 |
| 单元 | 无宪法时零影响（条数与内容不变） | FR-004 |
| 单元 | 带 frontmatter 的宪法仍整份注入 | FR-002 的边界 |
| 单元 | 宪法先于 `.coder/rules/` 读入（预算挤压场景） | FR-005 |
| 装配链（`agent/tests.rs`） | system 正文里有宪法、位置在 AGENTS.md 之后 | FR-003 / SC-001 |
| 契约（前端） | 宪法纳入去重门禁且通过 | FR-008 |
| 手工 | `GET /api/rules` 含宪法条目 | FR-006 |
| 手工 | 改后全仓搜 `render_memory_index` 零命中 | FR-009 / SC-004 |

**反向对照（必做）**：临时把 `collect` 里的宪法读取点注释掉 → 至少 2 条用例变红 → 还原。

## 交付

- `cargo fmt --all && pwsh ./check.ps1` 退出码 0。
- `pwsh ./build.ps1` 部署后，用 `GET /api/prompt/preview?kind=mode&cwd=<本仓>&name=default`
  确认宪法正文在 system 里（**线上实测**，不是只看单测）。

## 未决问题

无。spec 的 `[NEEDS CLARIFICATION]` 为零（用户已在提问里选定「本仓启用 SDD，规则保留」并授权改宿主）。
