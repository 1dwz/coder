# 工作区约定（coder）

> 客观事实以代码与实测为准；宿主侧路径 / 端口住 `.coder/memory/配置与装配.md`。
> 行为要求只能住本文件与 `.coder/rules/`。本文件只写**本工作区特有**的路径、命令与门槛。

## 核心规则：服务器权威

**一条事实只有一个作者，作者是「失去它之后仍然知道它的那一侧」。** 任务生命周期、数据库行、
进程内注册表在服务端，客户端的一切副本都必须是可重拉覆盖的读视图。

四条硬要求、真实违例表与判据边界**只在** `.coder/rules/服务器权威.md`（每轮注入）；
当前实际存在的前端机械判据是 `frontend/gates/code.test.mjs` ② 与 `contract.test.mjs`
（原 `serverAuthority.test.mjs` 已随 2026-12 前端重写删除）。改这条规则就改那一处。

## 代码定位：先 `locate_code`

- 要找「某符号在哪定义 / 某功能在哪实现 / 某段逻辑在哪」——**先调 `locate_code(question=…)`**：
  一次调用给出 `hits[{path,start,end,symbol,why,anchor}]`（服务端校验过的坐标），比多轮 `search_code` + `read_file` 省轮次。
- 拿到 `hits` 就按 `path` + `start/end` 用 `read_file` 精确读那几行；坐标不对或工具返回 `not_found` / `cut` 再回退 `search_code`。
- 精确字面量（字符串、错误文本、配置键）仍用 `search_code`——它更准、更快。

## 索引

| 想查什么 | 去哪 |
| --- | --- |
| 设计文档、配置说明、插件 API | `docs/README.md` |
| 规则与记忆里的**结论**（端口、常量、踩过的坑） | `.coder/memory/索引-结论去哪查.md` |
| 文件/目录在哪 | 根 `README.md`「目录结构」 |
| 用户能感知的变更 | `CHANGELOG.md` |

载体分工：规则（本文件 + `.coder/rules/`，每轮注入）／记忆（`.coder/memory/`，只注入介绍行）／
docs（`docs/`，给人读）。谁压谁、各写什么见 `.coder/rules/规则与记忆时效性.md`。

## 项目级规则与记忆不随版本发布

`.coder/rules/`、`.coder/memory/`、`AGENTS.md` 都是**工作区层**：只在本目录生效，换个 cwd 就看不见。
要让一条要求**全局生效**（所有工作区、每轮都在场），落点只有内置正文：

1. **基础规则**（冲突优先级 / 记忆系统 / AGENTS.md 解析 / 子代理标准 / 工具协议 / 执行纪律）
   → `crates/app/src/prompt/rules/builtin/base/`，组成 `BaseSystemRules`，进 system 的 base 段，
   **先于角色**，换任何角色都在场；人格与 Coder 工程准则 → `crates/app/src/prompt/builtin/Default.md`
   （进 role 段）；规则 / 记忆机制 → `crates/app/src/prompt/builtin/mechanism.md`（进 rules 段）。
2. **优先级只有一条**：内置基础规则 > 项目 `AGENTS.md` / `.coder/rules/` > 角色专属指令。
   角色只能改工作方式与交付风格，不能放宽基础规则或项目规则。
3. **同一次改动里重编部署**——以上都是 `include_str!` 编译期快照，只改 md 等于一段没人看得见的正文。

**纪律与人格必须分居两个文件**：角色文件是**整份替换** `<role>` 的，纪律写在里面时换角色会
把它静默带走。判据与五类错位形态见 `.coder/rules/内置规则维护.md`；机械判据是
`cargo test -p app --lib prompt::builtin` 与 `cargo test -p app --lib prompt::roles`
（原 `builtinRuleScope.test.mjs` 已随旧树删除）。

优先级：**`<数据目录>/rules/` 用户全局规则 < `.coder/rules/` 工作区规则**，同名时更具体那层整体覆盖。

## 验证纪律

- 读命令退出码用 `$LASTEXITCODE`，**不要用 `$?`**：`$?` 会被紧随其后的任何命令重置；要紧接着读或立刻存进变量。
- **新增或修改门禁先做反向对照**：把被测行为改坏，确认检查真的会红，再还原。没做这一步不算验证过。
- 检查失败自己查因、修好、重跑；改 installer / migration / 破坏性流程时连**回滚**一起验。
- 明确说明哪些行为**未**被验证（尤其依赖环境的路径）。

## 评审纪律

- 缺陷优先，按 `P0` → `P1` → `P2` → `P3` 排序，格式 `[P1] 命令式标题 — 路径:行号`。
- 合格发现须同时满足：影响正确性/安全/性能/可维护性、离散可执行、**由本次改动引入**、受影响路径**能从代码演示**。
- **不报**：推测性担忧、改动前就存在的问题、有意为之的行为变化、不遮蔽含义的风格瑕疵。没有就写「无发现」。
- 只读评审不改文件；需要第二双眼睛时从 `git diff` 重新完整读一遍整个 diff。

## 改动完整性（本项目最高频的真实事故）

- 动手前列影响面：前端 ↔ 后端 ↔ 接口契约 ↔ 数据读写点 ↔ 配置 ↔ 测试 ↔ 文档；改完逐项对照。
- 做一次**反向自检**：从需求出发倒推，还有哪里没改？
- 三类最常漏：改前端忘改后端、改调用方忘改被调用方、改代码忘改测试与文档。

## 文档同步义务

- 新增 `docs/DESIGN-*.md`：同一次改动在 `docs/README.md` 定位表登记一行并写明定位（当前无机械门禁，人工核对）。
- 跨模块契约、执行顺序、启动流程变了就同步 `docs/DESIGN-architecture.md`（与 `README.md`「目录结构」互为入口）。
- 用户可见能力与配置以 `docs/CONFIGURATION.md` 为准；**删小节留空号，不要重编号**。
- 改完检索旧字面量（端口 / 路径 / 常量 / 工具名）并同步记忆与规则，见 `.coder/rules/规则与记忆时效性.md`。

## 卫生与边界

- 保留用户无关的改动；偏好小而可逆、跟随既有模式的改动。
- 绝不提交凭据、token、cookie、私钥、本地数据库或未脱敏日志。
- 探针脚本一律写在 `.tmp/`（已 gitignore），同一轮清理干净。
- **绝不删除/移动线上数据文件**（`%APPDATA%\coder\` 下的 `data.db` / `-wal` / `-shm`）：查库先复制到 `.tmp/`。
- `sqlite3` CLI 在无 TTY 的工具调用里会挂起；改用 `#[ignore]` 测试或 `node:sqlite` 的 `.tmp/` 副本。

## 提交

- 一个自洽改动提交一次，细粒度、高频次，不在结尾补一次性大提交。
- 提交信息用祈使语气 + 前缀（`feat:` / `fix:` / `refactor:` / `test:` / `docs:` / `chore:`）。
- 提交后读一眼 `git status --porcelain`：只有出现被重新装回的改动时才 `git reset -q`（Qoder tracker 型钩子）；
  **不要使用 `GIT_INDEX_FILE`**（被激活的钩子会把改动记成假删除）。

## 构建与部署

- **部署是默认交付动作：不要先问，改完直接跑 `pwsh ./build.ps1`**——它默认把编译推到 GitHub Actions，
  本机只推送与下载，**不在本机跑 release 编译**。外部看门狗自动替换 `.new` 并重启；
  重启打断当前会话是预期（`recover_runs` 会续跑）。
  **这条已是对内置基础规则 outward-facing 条款的具体预授权**：push 到本仓 origin 与看门狗替换/重启都属任务内，
  不必再走 `ask_user_question`（回滚点 = `git revert` 对应提交）。2026-12-30 实测过一次因把 base
  「写远端要授权」误读成阻断而停在 build 前，不要再犯。
- **禁止在本机跑 `cargo build --release --workspace`**：那正是被搬走的负载；本机只允许 `cargo check` / 筛选用例这类诊断。
- 提交前用 `pwsh ./check.ps1` 过全部门禁（退出码 0；只验证、不部署）；要连同编译一起在云端过门禁用
  `pwsh ./build.ps1 -WithGates`。
- 云端链路的约束（缓存、dist 与 rust-embed 的先后、产物三层校验）与内层循环口径见 `.coder/rules/build-test.md`。
- `-Local` 路径的编译与门禁统一经 `Invoke-CpuLimited` 限流（`cpu-guard.ps1`，默认 67%）；新脚本不要自己 `& cargo`。
- 重启后读 `.coder/memory/索引-结论去哪查.md` 的「续跑须知」，不要从头重来。
