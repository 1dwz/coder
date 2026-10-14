# Implementation Plan: 默认模式一次推进到可交付终态

**Branch**: `004-drive-to-done` | **Date**: 2026-10-13 | **Spec**: [`spec.md`](./spec.md)

**Input**: Feature specification from `/specs/004-drive-to-done/spec.md`

## Summary

把「明确的任务一次做到可交付终态、不半途把决定权交回用户」写成默认模式的硬纪律，
落在两处**同口径**的载体上：

1. `crates/app/resources/prompt/mode/default.md`（默认模式 system 的第一部分）——
   新增「交付终态 / 结束回合的判据」一节，并把「阶段收尾向用户汇报（含待确认项）」改成「留痕 + 继续推进」；
2. `crates/app/resources/speckit/**`（内置快照：`workflow.md` 与 `commands/*.md`）——
   总纲与四处最易误停的命令正文同步，`ask_user_question` 的使用面收紧为三类。

配一条新断言守住这两组条款（删掉即红），并同步三处文档与记忆。

## Technical Context

**Language/Version**: Rust（workspace；改动主体是 `crates/app/resources/**` 下的 Markdown 资源，
经 `include_str!` 编译期内嵌，改 md 即触发重编，不存在「改了忘了重建」）

**Primary Dependencies**: 无新增依赖（纯文本资源 + 一条 `#[test]`）

**Storage**: 无（不涉库表；`<数据目录>/spec-kit/` 本机层由既有 `spec_kit::sync_layer` 在启动时
跟随内置升级——用户手改过的文件不覆盖，这是既有行为，不是本次改动）

**Testing**: `cargo test -p app --bins`（Rust；本次新增 1 条，位于 `spec_kit.rs::tests`）；
`pwsh ./check.ps1`（全门禁：fmt + clippy + Rust 三项 + 前端）；`cd frontend && npm test`
（含 `instructionDedup.test.mjs` 去重门禁，它把 `default.md` 与 `AGENTS.md` / 宪法逐对比）

**Target Platform**: 与平台无关（纯文本）；本机 Windows x86_64

**Project Type**: 单仓库（Rust workspace + `frontend/`）；本次改「宿主随版本发布的提示词与流程快照」

**Performance Goals**: N/A（文本体量：default.md 预计 +700~900 字节；四个命令正文各 +100~200 字节）

**Constraints**:
- `default.md`：无反斜杠、无时间词（`prompt_render.rs::内置模板与规则无红线`）；
  与 `AGENTS.md` 及项目宪法的**连续汉字重合 ≤16**（`frontend/src/instructionDedup.test.mjs`）；
  必须保留既有六个关键词（`agent/tests.rs::默认模式走规范驱动开发且不波及其他模式`）：
  `你是 coder` / `.specify/memory/constitution.md` / `specs/NNN-短名/spec.md` / `tasks.md` /
  `converge` / `[NEEDS CLARIFICATION`
- speckit 的 coder 自写文件：无反斜杠、正文 >200 字符（`spec_kit.rs::内嵌快照完整`）
- **不得**写进内置规则 / 工作区规则 / `AGENTS.md`（所有模式共享的注入面，会波及其他模式）

**Scale/Scope**: 改动 8 个既有文件 + 1 个测试函数 + 3 处文档/记忆；不新增文件类型、不改任何命令的 `when`

## Constitution Check

*GATE: Must pass before Phase 0 research. Re-check after Phase 1 design.*

| 条款 | 判定 | 依据 |
|---|---|---|
| I. 代码与实测是唯一事实源 | 符合 | spec 背景表的每条事实都带查证位置（`agent/mod.rs` 1199-1211 / 1598-1630、`finish.rs`、`default.md`、`workflow.md`、`triage.md`）；改动后的核对方式 = 新断言 + `check.ps1` + `GET /api/prompt/preview`（送达证据） |
| II. 判据唯一 | 符合 | 「交付终态」与「可问三类」的定义**只在 `default.md` 写一次**；`workflow.md` 与命令正文是同一口径的展开与引用，不另立第二套判据（措辞上不复用同一句子，避免形成两个真相源） |
| III. 长期存活的资源必须有界 | 不适用 | 无新增长期结构 / 后台循环 / 句柄 |
| IV. 破坏性改动先确认回滚 | 符合 | 无数据迁移与删除；回滚 = `git checkout` 相关文件（`<数据目录>/spec-kit/` 本机层会在下次启动按「指纹与记账一致」跟随内置内容回到旧文本——恢复路径可用，且不动用户手改过的副本） |
| V. 门禁改动必做反向对照 | 符合（任务里落实） | 新增断言先证明「删掉 `default.md` 的纪律句 → 变红 → 还原」，记录进 `tasks.md` |
| VI. 改动完整性 | 符合 | 变更面清点见下（七类逐项）；反向自检：指令 ↔ 总纲 ↔ 命令正文 ↔ 断言 ↔ 文档/记忆 五侧同口径 |
| VII. 验证分级如实标注 | 符合（任务里落实） | 结论分「已通过验证（附命令）」与「未验证（附原因）」；SC-005 的真实会话验收若未执行，如实标注 |

无违背项，Complexity Tracking 不适用。

## Project Structure

### Documentation (this feature)

```text
specs/004-drive-to-done/
├── spec.md              # 本特性规范（已完成）
├── plan.md              # 本文件
└── tasks.md             # 任务清单（下一步产出）
```

### Source Code (repository root)

```text
crates/app/
├── resources/prompt/mode/default.md          # ① 默认指令：新增「交付终态」一节 + 改「阶段收尾」句
├── resources/speckit/workflow.md             # ② 总纲：动作序列「汇报→留痕」、不设批准门、ask 边界、反模式+1
├── resources/speckit/commands/specify.md     # ③ 提问判据收紧
├── resources/speckit/commands/clarify.md     # ③ 同上
├── resources/speckit/commands/implement.md   # ④ 不得停在边界询问；收尾即交付
├── resources/speckit/commands/converge.md    # ④ 同上
├── resources/speckit/commands/constitution.md# ⑤ 去掉「列出待确认项」的停顿诱导
└── src/spec_kit.rs                           # ⑥ 新增断言（tests 模块）
```

**Structure Decision**: 不改模块布局、不新增文件。断言放在 `spec_kit.rs::tests`（它已内嵌
`workflow.md` / `commands/*.md` 并有 `embedded(rel)` 取文 helper，且「默认模式 SDD 流程」这一主题
本就属于该模块）；`default.md` 用 `include_str!("../resources/prompt/mode/default.md")` 一并读入
（同 crate 内已有先例：`commands.rs` / `prompt_render.rs` 都这样读它）。

## 结构决策（选它 / 被否的备选 / 理由）

1. **把纪律写成「结束回合的判据」，而不是再加一条「要努力做完」的口号**。
   - 选它：现状缺的是**判据**——「什么时候算做完」「什么时候可以问」。判据可核对，口号不可。
   - 否掉「只加一句『不要中途停下来问』」：它无法回答「那什么时候能问」，模型遇到真歧义时只能二选一
     （擅自拍板 / 继续问），两种失败都会发生。
2. **总纪律只写 `default.md` 与 `workflow.md` 两处，命令正文只点「不要停在这里」**。
   - 选它：命令正文有 11 份，逐份抄同一句话会让「同一要求住多处」，将来改一处必漏一处
     （`instructionDedup.test.mjs` 的立意就是这个）。命令正文只做**就地提醒**，不重复定义三类情形。
   - 否掉「在 11 份命令里都加一节」：冗余且与去重理念相悖。
3. **不动宿主机制与工具 description**。
   - 选它：用户诉求是「默认指令 + spec 功能」；宿主「只吐正文 → 追问一次 → 按正文收尾」的语义是
     与 codex 对齐的既定行为，收窄它会误伤只读问答（`finish.rs` 模块文档记录的 2026-09-25 实测）。
   - 否掉「禁止无工具调用的正文收尾」：那会让「只问一个问题」的任务永远结束不了。
4. **新断言的判据用关键词而不是整句**。
   - 选它：措辞会演进，纪律本身（交付终态 / 不把决定权交回 / 只问三类）才是契约；关键词消失 = 纪律被删。
   - 否掉「比对整段文本」：任何一次文字润色都会假红。
5. **`constitution.md` 的「列出待确认项」改为「待拍板项一次问完」**。
   - 选它：该措辞是「停下等人批」的另一个入口（用户报的症状正是这一类）；宪法是每项目一次，
     允许确认，但不该诱导「先列出来等你回话」。

## 数据与契约

- **数据模型**：N/A（无表、无字段）。
- **HTTP 契约**：无端点与形状变化。内容面两处会被动：`GET /api/commands` 返回的 `body`
  （四条命令正文的新增句）、`GET /api/prompt/preview?kind=mode&name=default` 返回的 system（新条款）。
  命令的 `name` / `description` / **`when` 一律不变**（`when` 是路由依据，有既有断言逐条核对）。
- **注入门**：不变——快照段与命令清单段的判据仍挂在指令模板的 `spec-kit` / `use_command` 字样上，
  本改动不触碰这两个字样（`default.md` 保留原文）。

## 变更面清点（七类，逐项）

| 面 | 要不要动 | 动哪里 |
|---|---|---|
| 前端 | **不动** | 只跑门禁（`instructionDedup.test.mjs` 会把 `default.md` 与 AGENTS.md/宪法逐对比） |
| 后端（Rust 逻辑） | 不动 | 只新增 1 条测试；无运行时逻辑变化 |
| 接口契约 | 内容面被动变化 | `GET /api/commands` 的 `body`、`GET /api/prompt/preview` 的 system（形状不变） |
| 数据读写点 | 不动 | 无库表、无文件读写逻辑变化 |
| 配置项 | 不动 | 无新增键；`<数据目录>/spec-kit/` 本机层由既有启动同步跟进 |
| 测试 | **要动** | 新增 `spec_kit.rs::tests::交付终态纪律在指令与细则里可核对`；反向对照实测记录 |
| 文档 | **要动** | `docs/CONFIGURATION.md` §2.9 末节、`docs/DESIGN-spec-kit.md`、`.coder/memory/spec-kit-默认模式.md` |

反向自检（从需求倒推）：需求说「优化默认指令与 spec 功能」→ 指令（`default.md`）✓、
流程细则（`workflow.md` + 命令正文）✓、**被模型实际读到的那一份**是 `<数据目录>/spec-kit/` 的落盘副本
（启动时同步，需重启后生效；`GET /api/spec-kit` 可核对来源）✓、守住成果的断言 ✓、用户可见文档与记忆 ✓。

## 测试策略

| 层次 | 内容 | 命令 / 判据 |
|---|---|---|
| 新断言 | 交付终态 / 不把决定权交回 / 只问三类 三组关键词在 `default.md`、`workflow.md`、`commands/{implement,converge}.md` 在场 | `cargo test -p app --bins 交付终态` 退出码 0 |
| 反向对照（宪法 V） | 临时删掉 `default.md` 的纪律句 → 断言变红 → 还原 | 记录字面输出（哪条断言、什么消息） |
| 既有契约回归 | 六个关键词断言、快照完整性、去重门禁、其他模式不受影响 | `cargo test -p app --bins 规范驱动开发`；`cd frontend && npm test` |
| 全量门禁 | fmt + clippy（-D warnings）+ Rust 三项 + 前端 | `pwsh ./check.ps1` 退出码 0 |
| 送达核对（可选，若服务在跑） | `GET /api/prompt/preview?kind=mode&name=default` 的 system 含新条款 | 字面输出摘录 |
| 行为验收（人工，可标未验证） | 真实会话发一条明确任务 → 「是否继续」类提问 0 次、以结论卡收尾 | 若未执行，结论里如实标「未验证」 |

## Complexity Tracking

无违背项，本节不适用。
