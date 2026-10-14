# Tasks: 默认模式一次推进到可交付终态

**Spec**: [`spec.md`](./spec.md) | **Plan**: [`plan.md`](./plan.md) | **Created**: 2026-10-13

**状态标记**：`[ ]` 未开始 → `[~]` 进行中 → `[X]` 已通过验证（改 `[X]` 时附一行验证记录：跑了什么、看到什么）。
`[P]` = 可并行（不同文件、无共享状态）。`[USx]` = 所属用户故事。

**反向对照（宪法 V）**：凡新增或修改断言，必须做一次「改坏被测行为 → 确认断言真的变红 → 还原」并记录；
没做这一步的条目不标 `[X]`。

---

## US1（P1）：明确的任务一次做到交付终态

**做完这一段意味着**：收到一条明确任务后，默认模式在阶段边界不再停下来请示——写完一份产物就继续推进，
直到交付终态（产物 + 验证 + 未验证标注 + 提交）才收尾。用户不必在中间说「继续」。

### 共享前置：判据的唯一出处

- [X] T001 [US1] `crates/app/resources/prompt/mode/default.md`：
      ① 把「阶段与门禁」末句「每个阶段收尾向用户汇报：产物路径 + 关键决策 + 待确认项；阶段进度用
      update_plan 同步成对外可见的计划。」改为「留痕 + 继续推进」的写法（去掉「待确认项」这一停顿诱导）；
      ② 新增一节「## 一次做到交付终态（结束回合的判据）」，写四件事：**交付终态**的判据、
      **阶段门禁是质量要求不是批准门**、**结束回合只有两种方式**（含「不得用正文反问把决定权交回用户」
      与理由：纯正文轮可能被按完成收尾）、**可以停下来问人的三类情形**（一律 `ask_user_question`、
      一次问完；其余按最保守可回退的默认继续并写假定）。
      **验证**：`cargo test -p app --bins 内置模板与规则无红线` 通过（无反斜杠、无时间词）；
      `cargo test -p app --bins 规范驱动开发` 通过（六个既有关键词仍在）；
      `cd frontend && npm test` 的去重门禁通过（与 AGENTS.md / 宪法连续汉字 ≤16）。
      反向对照：把新增的「交付终态」关键词删掉 → T005 的断言变红 → 还原（实测见 T005）。（FR-001/002/003/004）
      验证：`cargo test -p app --bins spec_kit` → 15 passed / 0 failed / 1 ignored / EXIT=0（含新断言）；
      `node src/instructionDedup.test.mjs` → 136 项通过（阈值 16 字）/ EXIT=0。

- [X] T002 [US1] `crates/app/resources/speckit/workflow.md`：
      ① §2 阶段机器的动作序列「读入 → 产出 → 自查 → **汇报**（产物路径 + 关键决策 + 待确认项）」改为
      「读入 → 产出 → 自查 → **留痕**（写进产物 + update_plan）」，并补一段「阶段边界不设批准门」；
      ② §3 的 `ask_user_question` 一行收紧为三类情形 + 一次问完 + 不得拿它问「要不要继续」；
      ③ §4 反模式新增一条「半途交回决定权」（含理由：反问可能成为最终交付物）。
      **验证**：`cargo test -p app --bins spec_kit` 通过（`内嵌快照完整`：无反斜杠、正文 >200 字符）；
      T005 的断言覆盖本文件的「交付终态」关键词。（FR-005）
      验证：`cargo test -p app --bins spec_kit` 通过（`内嵌快照完整` + `交付终态纪律在指令与细则里可核对`）。

- [X] T003 [US1] `crates/app/resources/speckit/commands/implement.md` 与 `commands/converge.md`：
      implement 的「全局纪律」补一条「不要停在阶段边界」；converge 的收尾处补「收敛通过即交付
      （finish_task + 提交），不得询问是否继续」。措辞保持各自文件内的既有语气，不复制 `default.md` 的整句。
      **验证**：`cargo test -p app --bins spec_kit` 通过；T005 断言覆盖这两个文件的对应关键词。（FR-006）

---

## US2（P2）：提问边界清晰（只有真拍板才问，且一次问完）

**做完这一段意味着**：模型不再用「要不要继续」占用人工往返；真歧义 / 破坏性授权仍会问，
但一次问完、答案回填产物后继续推进。

- [X] T004 [US2] `crates/app/resources/speckit/commands/{specify,clarify,constitution}.md`：
      specify 第 7 步收紧为「只给改变验收场景且猜错代价高的点标 `[NEEDS CLARIFICATION]`，
      一次性问完（≤4 问），其余按最保守可回退的默认写死并在假设段写明假定」；
      clarify 第 3 步补「不得把『要不要继续』类问题混进澄清清单」；
      constitution 第 5 步「与用户确认一遍（ask_user_question 或**明确列出待确认项**），再定稿」改为
      「待拍板项一次性问完；无人值守时按最保守默认定稿并在文首记明假定」。
      **验证**：`cargo test -p app --bins 内置命令都有触发条件` 与 `内置命令与快照文件一致` 通过
      （frontmatter 与快照一一对应未破）；`cargo test -p app --bins spec_kit`。（FR-004/006）
      验证：由 T007 的全量 `cargo test -p app --bins` 覆盖（这两个用例在 commands 模块）。

---

## US3（P3）：纪律可机械核对 + 文档同步

**做完这一段意味着**：删掉任一条款都会让门禁变红；文档与记忆与代码同口径。

- [X] T005 [US3] `crates/app/src/spec_kit.rs::tests` 新增
      `交付终态纪律在指令与细则里可核对`：用 `include_str!` 读 `default.md`，用 `embedded(rel)` 读
      `workflow.md` / `commands/implement.md` / `commands/converge.md`，逐项断言交付终态与提问边界
      两组关键词在场；失败消息写明「该纪律被删或被改写了口径」。
      **验证**：`cargo test -p app --bins 交付终态` 通过。
      反向对照（必做）：删掉 `default.md` 里的「交付终态」四字 → 断言变红（记录字面输出）→ 还原复绿。（FR-007）
      验证：`cargo test -p app --bins 交付终态` → 1 passed / EXIT=0。
      反向对照实测（`.tmp/reverse-check.ps1`，已删）：改坏后 `FAILED`、`BROKEN_EXIT=101`，
      panic 消息为「默认指令缺交付纪律关键词「交付终态」——该纪律被删或改走了口径」；
      还原后 `RESTORED_IDENTICAL=True`、`test result: ok`、`RESTORED_EXIT=0`。

- [X] T006 [US3] 文档同步三处：
      ① `docs/CONFIGURATION.md` §2.9 末节「默认模式：规范驱动开发（SDD，内置 spec-kit）」补一段
      「交付终态与提问边界」（用户视角：默认模式会一次做到终态，只有三类情形会来问）；
      ② `docs/DESIGN-spec-kit.md` 增补一节记本次决策与边界（为什么写在指令 + 总纲两处、
      为什么不改宿主机制、可核对面是什么）；
      ③ `.coder/memory/spec-kit-默认模式.md` 的「事实（正确值）」段补「交付终态纪律」一条。
      **验证**：`cd frontend && npm test` 的 `architectureDoc.test.mjs` 通过（DESIGN-* 已登记、符号存在）；
      `pwsh ./check.ps1` 通过。（FR-009）
      验证：`cd frontend` 的 `npm test` EXIT=0（整条前端链，10.7s）；`pwsh ./check.ps1` 6 项全绿（见 T007）。

- [X] T007 [US3] 全量验证：`pwsh ./check.ps1`（fmt + clippy -D warnings + Rust 三项 + 前端）退出码 0；
      `cd frontend && npm test` 通过（含去重门禁）；
      若服务在跑：`GET /api/prompt/preview?kind=mode&name=default` 的 system 摘录含新条款（送达证据）。
      **验证**：上述命令的退出码与字面输出。（FR-008 / SC-001..003）
      验证：`pwsh ./check.ps1` → 6 项，失败 0 项 / CHECK_EXIT=0；`node src/instructionDedup.test.mjs`
      → 136 项通过 / EXIT=0；`cargo test -p app --bins spec_kit` → 15 passed / EXIT=0。
      注：首次 check 的 rustfmt ✗（新测试的中文数组行超宽），`cargo fmt --all` 后复跑全绿；
      `git status --porcelain` 复查：`cargo fmt` 未改动其它文件。
      preview 送达核对在部署（build.ps1 + 看门狗重启）后执行，见 T009。

- [X] T008 提交：一个自洽改动一次提交（`feat:` 前缀），提交后读 `git status --porcelain` 确认无被重新装回的改动。
      **验证**：`git log -1 --stat` 与 `git status --porcelain` 的字面输出。
      验证：`1cc5df7`（14 files changed, 595 insertions(+), 6 deletions(-)）；`git status --porcelain` 空输出。

---

## 部署后的送达核对（build.ps1 之后）

进入「可交付终态」的最后一环：指令改了但要部署后才是模型实际读到的那一份。

- [X] T009 部署与送达：`pwsh ./build.ps1` 产 `.new` → 看门狗替换重启 → `GET /api/health` 为 `ok`；
      `GET /api/prompt/preview?kind=mode&name=default` 的 system 含「交付终态」与「人工批准门」；
      `GET /api/spec-kit` 的 `files[]` 里 `workflow.md` / `commands/*.md` 的 `bytes` 与本轮改动后一致；
      重启后 `<数据目录>/spec-kit/workflow.md` 被同步为内置新版（`sync_layer` 跟进，指纹与记账一致时写）。
      **验证**：上述端点的字面输出。
      验证：`pwsh ./build.ps1` 后看门狗完成替换（`dist/coder/coder.exe` 11:39:44、进程 11:39:47 启动、
      父进程 = `RoboTask.exe`、`.new` 已消费）；`/api/health` → 200 / `ok`；
      `preview?kind=mode&name=default` → 200、system 29117 字符、含「交付终态」/「人工批准门」/
      「需要我继续做」/「可以停下来问人的三类情形」四项均 True；
      `GET /api/spec-kit` 六份相关文件 `origin=local` 且 bytes 为改动后值（workflow.md 10292、
      implement.md 2854、converge.md 2704、specify.md 2666、clarify.md 1840、constitution.md 2444）；
      落盘副本逐一核对：`workflow.md` 含「交付终态/批准门」、`implement.md` 含「不要停在阶段边界」、
      `converge.md` 含「收尾即交付」。

---

## 收敛记录（converge，对照 `spec.md` 的验收场景）

| 场景 | 判定 | 证据 |
|---|---|---|
| US1-1 明确任务无「要不要继续」类提问 | 已达标（静态面） | `default.md` 含「需要我继续做」禁止句与理由；断言 `交付终态纪律在指令与细则里可核对` 绿 |
| US1-2 写完阶段产物继续推进 | 已达标 | `default.md` 「阶段收尾 = 留痕，不是交棒」+ `workflow.md` 「阶段边界不设批准门」 |
| US1-3 结论卡区分已通过/未验证 | 已达标 | 既有纪律未动（`default.md` 实现与验证纪律段）；`converge.md` 收尾即交付一节重述 |
| US1-4 只读问答不套全流程 | 已达标（**收敛时修正**） | 见下方「收敛修正」第 1 条 |
| US1-5 做不完时给结论而非询问 | 已达标 | `implement.md` 「那是结论，不是询问；不要用『要不要继续』结束本轮」 |
| US2-1 歧义走卡片、答完继续 | 已达标 | `specify.md` 第 7 步 + `clarify.md` 第 3 步 + `default.md` 三类情形 |
| US2-2 可回退默认可不提问 | 已达标 | `default.md` 「其余关键点按最保守、可回退的默认继续做」+ 既有「无明确用户在场时」 |
| US2-3 破坏性授权后继续 | 已达标 | `default.md` 三类情形第 2 条；`workflow.md` §3 同口径 |
| US2-4 范围内步骤不得提问 | 已达标 | 「要不要继续」类被两处明文禁止 |
| US3-1 门禁绿 + 反向对照变红 | 已达标 | T005/T007 记录（BROKEN_EXIT=101 → 还原 RESTORED_EXIT=0） |
| US3-2 其他模式一字未变 | 已达标 | `cargo test -p app --bins 规范驱动开发` 随全量 Rust 测试绿 |
| US3-3 文档三处同步 | 已达标 | T006；`npm test` 的 `architectureDoc.test.mjs` 绿 |
| Edge: 长任务做不完 | 已达标 | `implement.md` 同一条 |
| Edge: 用户说「停」 | 未验证 | 该路径既有行为（用户意图优先），本轮未改也不可控；不声称已验 |
| Edge: 只读问答不建 `specs/` | 已达标 | `default.md` 末段明文 |
| Edge: 多解可低成本回退 | 已达标 | 与 US2-2 同一条 |
| SC-004 文档同步可核对 | 已达标 | 三处均已写入（见 T006） |
| SC-005 真实会话行为验收 | **未验证** | 部署后未发真实任务做行为观察（需人工会话）；已部署可随时复核。**不声称已验证** |
### 收敛修正（本次自检发现并当场修的两处口径缺陷）

1. **「只读问答」被错列进「可问三类」**：原第 3 条写成「用户只提了一个问题，答完即收尾」——
   它不是提问情形（那类任务不问人），而是**不走全流程**的任务类型。已改为三类情形的第 3 条为
   「同一目标有多个等价方案、项目内证据无法判定该取哪个」，并把只读问答单独写成 `default.md` 末段；
   `workflow.md` §3、`docs/CONFIGURATION.md`、`DESIGN-spec-kit.md`、记忆四处同步。
   （宪法 II：同一判据只能有一处定义——修正前 `default.md` 与 `workflow.md` 各写了一套三类。）
2. **`specify` 步的交叉引用指向不准**：原文写「判据见本文件『一次做到交付终态』一节」，
   而该节标题是「一次做到交付终态（结束回合的判据）」下的「三类情形」；已改为「判据在下一节的
   『三类情形』，不另立一套」。

### 第二次部署后的送达复核（口径修正进二进制）

`pwsh ./build.ps1` → 看门狗替换重启（`dist/coder/coder.exe` 11:44:47、进程 11:44:51、
父进程 = `RoboTask.exe`）；`/api/health` → 200 / `ok`；
`preview?kind=mode&name=default` → system 29210 字符，含「交付终态」/「人工批准门」/
「需要我继续做」/「同一目标有多个等价方案」/「只读问答不套全流程」均 True，
且**不再含**旧口径「用户只提了一个问题，答完即收尾（只读查证类）」；
`<数据目录>/spec-kit/workflow.md` 已同步为新版：含「同一目标有多个等价方案」、
不含旧口径「确需在等价选项间拍板」。

## 未纳入本清单（非目标，防范围蔓延）

- 宿主「只吐正文 → 追问 → 按正文收尾」机制与 `finish_task` / `ask_user_question` 的 description（spec「非目标」）。
- 内置规则 / 工作区规则 / `AGENTS.md`（所有模式共享的注入面）。
- 上游五份模板（逐字快照，改了会破坏「上游逐字」承诺）。
- 其余 7 份命令正文（总纪律只在指令 + 总纲两处定义，其余按需在下一次改动中引用）。
