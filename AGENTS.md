# 工作区约定（coder）

> 客观事实以代码与实测为准；宿主侧路径/端口住 .coder/memory/配置与装配.md。行为要求只住本文件与 .coder/rules/；本文件只写本工作区特有的路径、命令与门槛。

## 规则载入方式

.coder/rules/ 11 份：7 份 alwaysApply: true 每轮注入正文（7x24服务器标准/mcp配置字段/工具调用纪律/服务器权威/系统指令构建/规则与记忆时效性/长期维护规程）；数据库升级/测试准入与淘汰/内置规则维护 按 globs 命中才注入；build-test.md 无 frontmatter，只列介绍行、按需 read_file。AGENTS.md 恒全量。

## 服务器权威

判据、四条硬要求、违例表只在 .coder/rules/服务器权威.md。前端机械判据：frontend/gates/code.test.mjs ② 与 contract.test.mjs（原 serverAuthority.test.mjs 已随 2026-12 前端重写删除）；改这条只改那一处。

## 代码定位：先 locate_code

- 「某符号在哪定义/某功能在哪实现/某段逻辑在哪」→ 先 locate_code(question=…)：返回 hits[{path,start,end,symbol,why,anchor}]（服务端校验坐标），再按 path + start/end 用 read_file 精确读；坐标不对或 not_found/cut 才回退 search_code。
- 精确字面量（字符串、错误文本、配置键）用 search_code。

## 索引

docs/README.md（设计文档/配置/插件 API）｜.coder/memory/索引-结论去哪查.md（结论：端口、常量、坑）｜根 README.md「目录结构」｜CHANGELOG.md（用户可感知变更）。载体分工见 .coder/rules/规则与记忆时效性.md。

## 工作区层 vs 内置正文

.coder/rules/、.coder/memory/、AGENTS.md 只在工作区生效。全局且每轮在场的落点只有内置正文：基础规则 → crates/app/src/prompt/rules/builtin/base/（BaseSystemRules，base 段，先于角色）｜人格与工程准则 → crates/app/src/prompt/builtin/Default.md（role 段）｜规则/记忆机制 → crates/app/src/prompt/builtin/mechanism.md（rules 段）。三者是 include_str! 编译期快照，改完同一次改动里重编部署。落点分工见 .coder/rules/系统指令构建.md「内容归属」。纪律与人格必须分居两个文件：角色文件整份替换角色段，纪律写在里面时换角色会把它静默带走——改内置正文时不得把纪律写进身份/角色文件；机械判据 cargo test -p app --lib prompt::builtin 与 prompt::roles。

## 验证纪律

- 读命令退出码用 $LASTEXITCODE，不用 $?（会被紧随其后的命令重置）：紧接着读或存变量。
- 新增/修改门禁先反向对照：改坏被测行为确认变红，再还原；没做不算验证过。
- 失败自己查因、修好、重跑；改 installer/migration/破坏性流程连回滚一起验。
- 明说哪些行为未被验证（尤其依赖环境的路径）。

## 评审纪律

- 缺陷优先（P0 → P1 → P2 → P3），格式 [P1] 命令式标题 — 路径:行号；合格发现须：影响正确性/安全/性能/可维护性、离散可执行、由本次改动引入、受影响路径能从代码演示。
- 不报：推测性担忧、改动前就有的问题、有意为之的行为变化、不遮蔽含义的风格瑕疵；没有写「无发现」。
- 只读评审不改文件；要第二双眼睛时从 git diff 重读整个 diff。

## 改动完整性

- 动手前列影响面：前端 ↔ 后端 ↔ 接口契约 ↔ 数据读写点 ↔ 配置 ↔ 测试 ↔ 文档；改完逐项对照。
- 反向自检：从需求倒推，还有哪里没改？
- 三类最常漏：改前端忘改后端、改调用方忘改被调用方、改代码忘改测试与文档。

## 文档同步

见 .coder/rules/规则与记忆时效性.md「各载体写法约束」（docs/README.md 索引表、DESIGN-architecture.md、CONFIGURATION.md § 号锚点、旧字面量回查）。

## 卫生与边界

- 保留用户无关的改动；小而可逆、跟随既有模式。不提交凭据、token、cookie、私钥、本地数据库或未脱敏日志。
- 探针脚本写 .tmp/（已 gitignore），同一轮清理干净。
- 绝不删除/移动线上数据文件（%APPDATA%\coder\ 下 data.db/-wal/-shm，完整清单见 .coder/rules/数据库升级.md）：查库先复制到 .tmp/。
- sqlite3 CLI 无 TTY 会挂起；改用 #[ignore] 测试或 node:sqlite 的 .tmp/ 副本。

## 提交

- 一个自洽改动一次提交，细粒度、高频次，不结尾补大提交；祈使语气 + 前缀 feat:/fix:/refactor:/test:/docs:/chore:。
- 提交后看 git status --porcelain：只有出现被重新装回的改动才 git reset -q（Qoder tracker 型钩子）；不要使用 GIT_INDEX_FILE（激活的钩子会记成假删除）。

## 构建与部署

- 改完直接跑 pwsh ./build.ps1，不要先问：默认推 GitHub Actions 编译，本机只推送与下载，不在本机跑 release 编译；看门狗自动替换 .new 并重启，重启打断当前会话是预期（recover_runs 续跑）。基础规则 outward-facing 条款已预授权：push 本仓 origin 与看门狗替换/重启属任务内，不必 ask_user_question（回滚点 = git revert 对应提交）；2026-12-30 曾误读为阻断停在 build 前。
- 禁止本机 cargo build --release --workspace；本机只允许 cargo check/筛选用例诊断。
- 提交前 pwsh ./check.ps1 全部门禁（退出码 0，只验证不部署）；云端连编译带门禁 pwsh ./build.ps1 -WithGates。
- -Local 路径经 Invoke-CpuLimited 限流（cpu-guard.ps1，默认 67%）；新脚本不要自己 & cargo。
- 云端链路约束（缓存、dist 与 rust-embed 先后、产物三层校验）与内层循环见 .coder/rules/build-test.md。
- 重启后读 .coder/memory/索引-结论去哪查.md「续跑须知」，不从头上重来。
