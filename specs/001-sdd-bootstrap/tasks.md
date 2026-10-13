# Tasks: 项目宪法参与每轮注入（本仓启用 SDD）

**Input**: [`spec.md`](./spec.md) / [`plan.md`](./plan.md) | **Feature**: `001-sdd-bootstrap`

**说明**：验证通过后把 `[ ]` 改 `[X]`，并在该条下追加一行 `Verify:` 记录（命令 + 结果）。

## Phase 1: 宿主改动（US1）

- [X] T001 [US1] `rules/mod.rs`：新增宪法路径常量与规则名常量，并在 `collect` 里 **读在 `AGENTS.md` 之后、`.coder/rules/` 之前**；复用现有的「恒全量」读取分支（把 `is_agents` 参数改名为语义准确的 `always_full`，两个调用点共用）。验证：`cargo test -p app --bins rules::` 通过。
  - Verify：`cargo test -p app --bins rules::` → 16 passed（含 6 条新增宪法用例）。
- [X] T002 [US1] `rules/mod.rs::render_for_prompt`：在 AGENTS.md 块之后、内置规则之前输出宪法块（带小节标题）。验证：同上下文的断言里宪法位置正确。
  - Verify：`rules::tests::渲染顺序为agents后宪法前内置规则` → ok（`at_agents < at_const < at_builtin`，且宪法只出现 1 次）。
- [X] T003 [P] [US1] `rules/tests.rs`：新增 6 条用例 —— ① 有宪法时进 `collect` 且 `inject=Full`/`builtin=false`；② 无宪法时**零影响**（其它规则条数与正文逐字节不变）；③ 带 frontmatter 的宪法仍整份注入；④ 宪法先于 `.coder/rules/` 读入（构造挤预算场景）；⑤ 渲染顺序；⑥ 二进制跳过不影响其余。验证：6 条全绿。
  - Verify：6/6 ok。过程中本条自己的断言出过一次**假阳性**：临时目录名叫 `...-constitution-absent`，而渲染出的规则带**来源路径**，`contains("constitution")` 命中的是路径——已改为断言块标题 `### constitution`，并把标签改为不含该词。
- [X] T004 [P] [US1] `agent/tests.rs`：装配链用例 —— 本仓 system 含宪法正文、且位置在 `AGENTS.md` 之后；无该文件时一字不出。验证：该用例通过。
  - Verify：`agent::tests::项目宪法进system且无文件时一字不出` → ok。
- [X] T005 [US1] **反向对照**（分两次）：① 把读取点指向不存在的路径 → **6/7 变红**；② 把 `always_full` 改成 `false` → `宪法带frontmatter也整份注入` 变红（name 被 frontmatter 改成「不应被解析」，找不到宪法）。两次都已还原并复绿。
  - Verify：①`rules::tests::宪法进规则采集且恒全量` 等 5 条 + `agent::tests::项目宪法进system` 共 6 条 FAILED；② `宪法带frontmatter也整份注入` FAILED；还原后 `cargo test -p app --bins 宪法` → 7 passed。

## Phase 2: 本仓 SDD 产物（US2）

- [x] T006 [US2] `.specify/templates/` 五份模板（从内置快照复制，项目自此拥有）。验证：`ls .specify/templates` 有五份。
- [x] T007 [US2] `.specify/memory/constitution.md`：原则层（8 条，每条附核对方式）+ 交付流程 + 治理；版本 1.0.0。验证：文件存在且每条都有「核对方式」。
- [X] T008 [US2] 去重门禁：`frontend/src/instructionDedup.test.mjs` 的 `CARRIERS` 加宪法一条。验证：`cd frontend && node src/instructionDedup.test.mjs` 全绿。
  - Verify：136 项通过（+19 条新比较）。**反向对照**：临时往宪法粘一句 AGENTS.md 原文 → 报 32 字重合而 FAIL；还原后复绿。
- [x] T009 [US2] `specs/001-sdd-bootstrap/{spec,plan,tasks}.md`（本特性产物本身）。验证：三份存在且 spec 无悬空的 `[NEEDS CLARIFICATION]`。

## Phase 3: 修正过期声明（US3）

- [X] T010 [US3] `AGENTS.md`：把「事实与结论在 `.coder/memory/`（索引会注入，正文按需读）」改为与实测一致。验证：该句不再声称有注入。
  - Verify：改为「**内容一个字都不进提示词**，需要时用 `read_file` 按需读」。
- [X] T011 [P] [US3] 过期引用清理：除已知 3 处，搜索又暴出**两处**（`.coder/memory/工作区卫生.md`、`.coder/memory/配置路径与生效方式.md` 仍在引用 `collect_memory_index`）——一并修正。验证：全仓搜 `render_memory_index|collect_memory_index` 只剩 1 处刻意保留（规则里声明「该函数已不存在」）。
  - Verify：复检命令输出仅 `.coder/rules/规则与记忆时效性.md:14` 一条（说明性引用）；`archive/` 是历史记录不改。

## Phase 4: 文档同步

- [X] T012 [P] `docs/CONFIGURATION.md` §5.1：规则来源表加宪法一行（位置、恒全量、先于工作区规则）。验证：表中出现 `.specify/memory/constitution.md`。
  - Verify：§5.1 表已加行，并补「两处不同（恒全量 / 读在最前）」与「只认一个路径」的说明。
- [X] T013 [P] `docs/DESIGN-spec-kit.md`：新增「宪法如何生效」一节（为什么必须改宿主、为什么只认一个路径、为什么恒全量）。验证：该节存在且写明三条取舍。
  - Verify：新增 §3（5 个小节：单路径 / 恒全量 / 位置 / 预算 / 去重门禁），后续小节编号已顺延（4→4、5→6、6→7）。
- [X] T014 [P] 根 `README.md`「目录结构」：补 `.specify/` 与 `specs/` 两行。验证：目录结构段含 `.specify/`。
- [X] T015 `finish_task` 收尾前跑：`cargo fmt --all` → `pwsh ./check.ps1`（退出码 0）→ `pwsh ./build.ps1` → 线上 `GET /api/prompt/preview?kind=mode&cwd=<本仓>&name=default` 断言 system 含宪法正文。验证：四步全部通过，附命令与输出。
  - Verify：`check.ps1` 6/6 绿（`cargo test -p app --bins` → **930 passed / 0 failed**）；`build.ps1` 部署后进程重启（dist 11:38:35 / proc 11:38:39）；线上 preview：
    ① 含「代码与实测是唯一事实源」与「核对方式」与版本行 → True；
    ② AGENTS.md 位置 3830 < 宪法位置 6771（顺序正确）；
    ③ 正文只出现 1 次（无重复注入）；
    ④ `GET /api/rules` 带出 `constitution`（`inject=full`、`bytes=4469`、`source=.specify/memory/constitution.md`）。
  - 另核：`minimal` 模式的 system 也含宪法与 AGENTS.md（**有意**：宪法与 AGENTS.md / 规则同层，都是项目级真相，对所有模式生效）。

## 依赖与顺序

- T001 → T002（同一文件，顺序改）→ T003/T004（[P] 可并行）→ T005。
- 宿主改动（Phase 1）**先于**文档（Phase 4）：文档要写实测确认后的行为。
- T007/T006/T009 已完成（宪法与产物先行，与 SDD 阶段顺序一致）。
- T008 独立（前端门禁）。

## 备注

- 本特性**没有** data-model.md / contracts/ / quickstart.md：无数据模型、无新对外接口
  （`/api/rules` 是既有接口且自动带出）、验收脚本已内联在 T015。
- research.md 也不需要：spec 的「背景」表已经是查证结论。
- **收敛自检补的缺口**：spec 的 US1-场景 4（只有宪法、无 AGENTS.md 与 rules）原先无用例，
  已补 `rules::tests::只有宪法也能注入`（同时钉住「根目录同名 constitution.md 不被读」——
  只认 `.specify/memory/` 约定路径）。
