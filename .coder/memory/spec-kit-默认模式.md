---
description: 默认模式（三层骨架 + 专属行为要求）与内置 spec-kit 快照
---
# 默认模式（三层骨架 + 专属行为要求）与内置 spec-kit 快照（SDD）

适用条件：改动默认模式指令（`crates/app/resources/prompt/mode/default.md`）、内置 spec-kit 快照
（`crates/app/resources/speckit/**` 与 `crates/app/src/spec_kit.rs`）、`/api/spec-kit*` 端点、
或首轮上下文段的注入门（`agent::build_initial_context`）时，以本文件为准。

## 2026-10-18 起的口径（先读）

- **默认模式指令 = 三层骨架 + 它的专属行为要求**（`## 干活方式` / `## 交付与验证` 两段，约 30 行），
  **不再承载 SDD、也不再引用 `spec-kit` / `use_command`**：默认模式因此**拿不到**快照段与命令清单段。
  行为要求**故意写在模板里而不写进内置规则**：内置规则是共享面（所有模式 `inject: full`），
  写进去会顺带改掉 minimal / plan / 子代理；模板段只对默认模式生效，且空工作区也拿得到。
  守它的用例是 `agent/tests.rs::默认模式指令自带行为要求且不注入快照与命令段`（断在模板段，不在整份 system）。
- 快照机制本身不变（仍随版本发布、仍可经 `/api/spec-kit*` 管理），但改为**按引用注入**：
  只有指令里写了 `spec-kit` 的模式 / 子代理类型才拿到「spec-kit 参考快照」段。想走 SDD 需自建引用它的模式。
- 下文凡「默认模式 = SDD」的表述均属 2026-10-18 之前的历史；描述**快照机制本身**的部分仍有效。

## 事实（正确值）

- **默认模式（省略 `mode` 即选它）的 system 指令** = `resources/prompt/mode/default.md`，
  内容 = **三层骨架**（角色行 + 专属行为要求 + `{{project_context}}` + `{{env}}`），**不含 SDD**。
  行数**不设硬上限**（旧口径「≤10 行」已取消）；空工作区实测 system 从 3235 → **4101 字符**，
  模板自己（`## 规则` 之前那 902 字符）是「默认模式专有行为」的**唯一住处**。
- **空工作区是这类改动的唯一可靠基准**：本工作区里 default 的 system 有 32889 字符（
  AGENTS.md 从偏移 4758 开始、工作区规则 7445、记忆库 20532），在其中看不出模板自己贡献了什么。
  量法：`GET /api/prompt/preview?kind=mode&name=default&cwd=<空目录>`，取 system 里
  `## 规则` **之前**那段 = 模板贡献（角色行 + 两段行为要求）。
- **改完怎么验线上真送达**：把线上 preview 的模板段与 `default.md` 的 `## 规则` 之前那段
  **归一化换行后逐字比对**（本轮实测 `live_tpl_len == src_tpl_len == 902`）。
  只看「system 里有这几个词」不够——内置规则也可能含同名词。
- **SDD（规范驱动开发）现只住在内置 spec-kit 快照里**（内置指令不再承载）：三类入口（新功能全流程 /
  缺陷修复三段 / 只调查）、产物契约（`.specify/memory/constitution.md`、`.specify/templates/*`、
  `specs/NNN-短名/{spec,plan,tasks}.md`、`research.md`、`data-model.md`、`contracts/`、`quickstart.md`、
  `checklists/`、`bugs/<短名>.md`）、阶段门禁（constitution → specify → plan → tasks → implement ⇄ converge）
  与一条窄通道（改动只落一处 + 不新增对外行为 + 一条命令可回退时，仍要短版 `spec.md` + 单条 `tasks.md`）。
  这些正文在 `workflow.md` / `commands/*.md` 里，随快照按引用注入给自建模式。
- **快照 20 个文件**：5 份上游逐字模板（`templates/*.md`）+ 上游 `LICENSE`（MIT，再分发要求随附）+
  `workflow.md`（总纲）+ 11 个 `commands/*.md`（triage / constitution / specify / clarify / plan / tasks /
  analyze / implement / converge / checklist / bugfix）+ `README.md` + `UPSTREAM.json`。
  上游**新增**的 `templates/*.md` 不在这里——它们由自动跟随纳入本机层（见下）。
  模型从**首轮上下文**拿到本机路径后按需 `read_file`。
- **层叠只有两层**：内置（`include_str!` 内嵌，随版本发布）→ `<数据目录>/spec-kit/`
  （默认 `%APPDATA%/coder/spec-kit`）。**没有项目级层**（项目里真正的产物是 `.specify/` 与 `specs/`）。
- **启动同步**：`main.rs::bootstrap` 调 `spec_kit::sync_layer()`——补缺、跟进内置升级；
  内容指纹与记账不符或 `origin = upstream` 的文件**不动**（记账在 `<数据目录>/spec-kit/_meta.json`）。
- **自动跟随上游（默认开，2026-10-13 加，2026-10-17 改为「先探测后定向下载」）**：常驻任务
  `spec_kit_refresh`，心跳 `AUTO_TICK_SECS` = 600s；到期才真发请求，周期 `AUTO_REFRESH_SECS` = 6h；
  **首次（记账缺失）立即到期**。一轮四步：
  ① 探测清单 `{WEB_BASE}/{repo}/tree-commit-info/main/templates`（条件请求，实测 18 KB / 304）
  → `{名 → oid}`（`oid` = 最后触及该路径的 commit，**不是** blob sha）；
  ② `HEAD {WEB_BASE}/{repo}/releases/latest`（**不跟随重定向**）→ 302 `Location` 尾部即版本号，零正文；
  ③ 对账：新增→自动纳入并下载；消失→只记 `retired`（不删本地）；指针变/缺失/指纹不符→下载；其余→跳过；
  ④ 记账进 `_meta.json` 的 `auto` 段（ETag / oid 表 / adopted / retired / 版本号 / drift_unknown）。
  失败退避由纯函数 `next_due_secs(now, last, failures)` 给：600s → 1200s → … 封顶 6h，成功清零；
  记账落盘，**重启不清零**。入口 `spec_kit::auto_refresh_if_due(client, RAW_BASE)`。
- **不得用 atom feed 做目录级侦测**（2026-10-17 实测否掉）：`commits/<ref>/templates.atom` 与
  `commits/<ref>/templates/commands.atom` 的 ETag 与条目列表**逐条相同**（都是 `a2de39ab…`），
  即对多级路径退化成仓库级 feed；拿它做条件请求会在「`templates/` 变了但仓库级 feed 未变」时误判 304。
  对照：仓库级 `commits/main.atom` 是 `3dd057af…`。
- **不得用 `api.github.com` 取 commit**（2026-10-17 实测）：未认证配额 60/h 在本机被别的进程用尽，
  返回 403 `API rate limit exceeded` ⇒ 原来的 `fetch_commit` 永远取不到且每次白打一次，已删除。
- **判据唯一实现**：`refresh_surface`（刷新面 = 内置五份 ∪ adopted）/ `is_adoptable_template`
  （纳入形态门）/ `fetch_reason`（要不要下载，含「本地改过」与「上游也变了」的拆分）。
  `UPSTREAM_TEMPLATES` 语义收窄为「内置下限」，不再是刷新面全部。
- **纳入形态门的四条判据**（`is_adoptable_template`，缺一即不纳入）：① 必须以 `.md` 结尾
  （大小写敏感）；② 必须是单个路径段——不含 `/`、`\`、不含 `..`、不以 `.` 开头；
  ③ 长度上限 128 字符；④ 不得与内置不可刷新文件同名（`UPSTREAM.json` / `README.md` / `LICENSE`）
  ——否则一次目录误报就能把出处记录本身覆盖掉。上游 `templates/` 顶层实测混着 `commands`（目录）
  与 `vscode-settings.json`（非 md），两者都被这条门挡住。
- **不引入 GitHub token**（有意为之，非目标）：所有探测都走 `github.com` 网页面
  （`tree-commit-info` 与 `releases/latest` 的 302），**不消耗 API 配额**；
  `api.github.com` 那 60/h 未认证配额在本机实测已被别的进程用尽。
- **探测用独立客户端，不共享 `state.http`**：`Client::builder().redirect(Policy::none())`
  ——必须**读** `Location` 而不跟随（`llm::build_client()` 默认跟随重定向）。
  也不把重定向策略改到共享 client 上（那会改掉 LLM 侧的语义）。
- **桩服务器测这组行为**：`TcpListener::bind("127.0.0.1:0")` + `axum::Router` + `axum::serve`
  进程内桩（既有先例：`llm/tests.rs` / `plugins/tests.rs` / `agent/tests.rs`），
  桩 `/api/tree-commit-info/<path>`、`/releases/latest`（302）、`/<ref>/<rel>`（文件正文）
  三类路由，基址可注入 ⇒ 能断言请求次数、`If-None-Match` 头、以及「304 时一次文件 GET 都没发」。
- **`drift_unknown` 是「不知道」而不是「没问题」**：探测失败不判 `failed`、不阻塞逐文件同步、
  不进 `/api/health` 降级判据。它持续为 `true` 多半是 `tree-commit-info` 端点变了。
- **人改过的文件永不被自动覆盖**：`apply_upstream` 的判据是「指纹与记账一致」；
  不一致 → 跳过 + 报进 `UpdateReport::kept_modified`，但**仍更新 ETag**（不动 `sha`）。
  反向对照：去掉该判据，`自动检查不覆盖人改过的文件` / `手工放入的文件不被覆盖` 两条即红。
  这也是「退出跟随」的唯一旋钮（无配置项）。
- **写盘失败必须回流 `report.failed`**（2026-10-17 修）：此前 `ApplyOutcome::failed` 是局部 `usize`
  且从不回流 ⇒ 写盘失败被记成 `unchanged`、失败计数不涨、退避失效。守它的用例
  `写盘失败必须可见` **必须在桩端到端里**（直接拼 `apply_upstream`+`record_auto` 是假绿，实测过）。
- **`save_meta` 必须先建父目录**（2026-10-17 修）：探测发生在「本轮还没有文件要写」时，
  目录可能不存在 ⇒ 读数静默丢失（症状：探测跑了但 `auto` 一直是空的）。
- **commit 不再是上游指针**：`UpstreamPin::commit` 字段保留（JSON 契约），但本版起通常为 `None`。
- **端点**：`GET /api/spec-kit`（本机层目录、内置 pin、**`auto` 自动跟随读数**（`upstream_version` /
  `manifest` / `adopted` / `retired` / `drift_unknown` / `last_*`）、逐文件来源
  `embedded|local|upstream|modified`、字节数、**`upstream_oid`**）、`POST /api/spec-kit/update`
  （**无条件**拉全量；逐项独立成败；一个字节都没更新则 502）。
- **首轮上下文段的注入门（两道，缺一不注入）**：本轮那份**指令模板**里出现过 `spec-kit`
  （`spec_kit::wanted_in_context`；判据读模板，不读渲染后的 system）**且** `Pipeline::check("read_file")` 放行。
  段标题 `spec-kit 参考快照`。**内置 `default` 自 2026-10-18 起不再引用它，因此默认模式不注入这段。**
- **上游 pin**：`resources/speckit/UPSTREAM.json`（repo / ref / commit / upstream_version / license）
  = **内置版 pin，随版本发布、运行期不被重写**（旧文档说「刷新会更新它」是错的，已修）。
  刷新只覆盖 `templates/`（内置五份 + 上游新增）；`workflow.md` / `commands/` 是 coder 自写口径，
  不随上游刷新（上游同名文件服务另一套 harness）。
- **交付终态纪律（2026-10-13 加；2026-10-18 起只随快照发布）**：快照 `workflow.md` 与相关
  `commands/*.md` 描述「一次做到交付终态」（产物落盘 + 覆盖该行为的验证跑过 + 未验证项如实标注 + 提交）；
  阶段门禁是**质量要求不是人工批准门**，写完一份产物就继续，不停下来问「要不要继续」。只有三类情形问人
  （需求多解且选错代价高 / 破坏性不可逆操作授权 / 同一目标多个等价方案且项目内证据无法判定），
  一律 `ask_user_question` 一次问完；只读问答不套全流程，答完即收尾。
  **默认模式指令已不再承载它**（2026-10-18 起），该纪律只对引用 `spec-kit` 的模式生效；
  载体：`speckit/workflow.md` 与 `commands/{specify,clarify,implement,converge,constitution}.md`；
  断言 `spec_kit::tests::交付终态纪律在快照细则里可核对`。背景机制（纯正文轮可能被按完成收尾，
  反问会成为交付物）见 `docs/DESIGN-spec-kit.md` §8。

## 反直觉 / 易错

- **注入门的判据是「指令模板」，不是渲染后的 system**：渲染结果里含 `{{project_context}}`
  展开的 AGENTS.md 与工作区规则，两者中任何一句提到 `spec-kit` 都会误点亮这道门，让
  minimal / plan / 子代理凭空多出一段 spec-kit 快照段（2026-10-13 线上 preview 实测）。
  守它的用例是 `agent/tests.rs::项目上下文提到快照不得让其他模式拿到快照段`（空工作区测不到）。
- **`spec-kit` 不是模式名**：没有 `spec` 模式，`GET /api/modes` 仍是 default / minimal（plan 是内部回退）。
  提交 `mode="spec"` → 400。2026-10-18 前改造的是 `default` 本身（内置 SDD 指令）；**现 `default` 已改回
  三层骨架**，SDD 改为「自建模式 + 指令里引用 `spec-kit`」的可选形态。
- **快照内容不进 `{{project_context}}`、也不进内置规则**：内置规则与工作区规则对所有模式 `inject: full`，
  写进去就等于顺带改掉 minimal / plan / 子代理的行为（正是「不影响其他 mode」要防的事）。
- **指纹不是安全哈希**：`spec_kit::fingerprint` = FNV-1a 64 + 长度，只回答「这份还是不是宿主写的那份」，
  不得当校验和用于跨机器比对。
- **上游 `scripts/`（bash / powershell / python）、`extensions/`、`presets/`、`bundles/` 有意不内置**：
  建目录与拷模板由 agent 自己的工具完成。快照与上游 CLI **不等价**，不要声称 100% 一致。
- **刷新带 3 次重试**（单次超时 25s）：本机到 `raw.githubusercontent.com` 实测间歇失败，
  一次尝试的实现下「点一下刷新就该齐」几乎不可能；失败项逐条列在 `report.failed` 里。
- **更新路径有四条**：① 自动跟随（默认，6h + 退避 + 自动纳入新模板）；② `POST /api/spec-kit/update` 立即对一遍；
  ③ 手改 `<数据目录>/spec-kit/` 同名文件（改过的宿主不再覆盖，这也是「退出跟随」的唯一旋钮）；④ 手写
  `<数据目录>/modes/default/mode.md` 或 `.coder/modes/default/mode.md`（换掉模式指令本身——
  内置模式定义不经界面与 API 改写）。
- **自动纳入只做形态门，不做内容审查**：上游往 `templates/` 加什么就跟什么（用户已确认接受）；
  实测顶层还混着 `commands`（目录）与 `vscode-settings.json`（非 md），两者都被门挡住。

## 整体端到端验收（2026-10-13，五个能力一起跑）

> **历史记录**：这次验收跑在「默认模式 = SDD」的时期。2026-10-18 默认模式改为三层骨架后，
> 「默认模式主动路由 + 自建 SDD」不再发生；下面结果保留为**当时**的取证。

适用条件：怀疑「各能力单测都绿但合起来不工作」时，或要复核本模式的核心承诺时。

前几轮分别验过每个能力（命令机制、宪法注入、自动更新、SDD 流程），但**从未让它们一起跑一个真实任务**。
补做的验收：全新工作区（只有 `README.md` + `weather.py`，**无宪法**）+ 普通口吻、**无斜杠**：

> 「weather.py 运行后打的是「暂无数据」，但我要它读同目录的 data.txt 并打印出来。现在这样不对。」

结果（实测）：

| 观测项 | 实测 |
|---|---|
| 是否主动路由 | 调了 `use_command`，参数是 **`bugfix`**（不是 specify）——模型自己把「现在这样不对」判成了**缺陷修复** |
| 是否自建 SDD 基础设施 | 自建 `.specify/memory/constitution.md`（3 条原则，每条带可判定的核对）+ 五份模板 |
| 产物路径 | `specs/001-weather-read-data/bugs/weather-prints-no-data.md`（**bugs/** ——bugfix 流程的四段：复现/根因/修复/验证） |
| 根因质量 | 写明「读取逻辑从未实现」（而非分支走错），并留了排除法痕迹 |
| 交付物 | `python weather.py` → `23.5`，exit 0（**旁证**：它自己建了 `data.txt` 并在文档里说明「报告时该文件不存在」） |
| 是否阻塞 | 36 条消息，**0 次 `ask_user_question`** ——无人值守下自主完成 |
| 环境洞察 | 自己发现了 Windows 控制台 cp936 导致的乱码，把验证命令统一成 `python -X utf8 …` |

**结论**：五个能力（默认模式 SDD / 命令主动路由 / 宪法 / 模板 / bugfix 子流程）协同正常，
且新工作区无宪法时不报错、不干扰流程（模型自己建一份）。

## 改动后必跑的验证

- `cargo test -p app --bins spec_kit`（模块：内嵌表 / pin / 同步分支 / 段正文 / 注入判据 /
  探测与纳入（桩端到端）/ 跳过判据 / 写盘失败可见）——当前 25 条
- `cargo test -p app --bins 默认模式`（装配链：默认模式 system 含三层骨架与它自己的行为要求、**不含** `spec-kit` /
  `.specify/`；默认与 minimal / plan / 子代理**都不得**注入快照段或命令清单段，共享规则段同样不得混入）
- `cargo test -p app --bins 注入判据看模式指令`（spec_kit 与 commands 各一条：引用即注入、不引用即不注入）
- 联网真拉（可选）：`cargo test -p app --bins 真实上游刷新可写盘 -- --ignored`
  （也验证条件请求：第二次检查应全部 304）
- 自动检查读数：`curl http://127.0.0.1:7610/api/spec-kit` 看 `auto` 段；
  常驻任务自身在 `/api/health` 的 `residents` 里叫 `spec_kit_refresh`
- 线上读数：`curl http://127.0.0.1:7610/api/spec-kit`
