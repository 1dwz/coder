# 构建与部署

默认 pwsh ./build.ps1（云端编译，本机不跑 cargo）；提交前 pwsh ./check.ps1 退出码 0；直接调 cargo/npm 的脚本必须经 Invoke-CpuLimited。

## 默认路径：云端编译

build.ps1 把 release 编译交给 GitHub Actions（前端 ubuntu、编译 windows），本机只推送 → 下载 → 写 dist\coder\coder.exe.new → 等看门狗替换；改完直接跑，不要先问。细节见 .coder/memory/运行与部署.md。

- 本机 release 编译吃满 12 核、桌面卡顿；只有 -Local 走本机路径（cpu-guard.ps1 限流）。
- 云端编 HEAD 不是工作树：脏工作树直接拒绝（tools/cloud-build.ps1 -AllowDirty 可放行但产物不含改动；build.ps1 无该开关）。
- 产物校验三层，任一不过拒部署：build-info.json 的 sha == 本地 HEAD、云端未标记 dirty、二进制含短 sha（CODER_BUILD 由 option_env! 编入）；短 sha 取 build-info.json.short 搜，不用本地 git rev-parse --short。
- 部署后核对 /api/health 的 build（没有则 frontend_build）须是本次 commit 前缀；都拿不到如实报「无法核对」。
- 缓存属于仓库 + ref：迭代期固定 origin/main。

## 部署：看门狗接管

- 看门狗轮询 dist/coder/coder.exe.new，替换并重启不属于需授权的破坏性操作；重启打断当前会话是预期（recover_runs 接着跑完）。唯一要先问：.new 60 秒没被消费（看门狗不在位），或正手工改库。
- 活服务跑 C:\files\programs\coder\coder.exe，不是 dist\coder\coder.exe。不要手工替换/重启 coder.exe（与看门狗抢文件）；判据：ParentProcessId 指向 AutoHotkey64.exe；Get-ScheduledTask/Get-Service 搜不到不等于没有。
- 哈希相等只证明同一文件被复制，不证明同一源码（Rust 构建非可复现）——比对二进制里该源码特有的字符串。
- CODER_BUILD 须跟着工作树变：crates/app/build.rs 对 git ls-files 每个已跟踪文件发 rerun-if-changed；build.rs 的 cwd 是 crates/app，路径不加 ../../ 前缀。

## 脚本与 workflow

| 文件 | 作用 |
| --- | --- |
| build.ps1 | 默认云端编译 + 部署；-Local 本机路径（-SkipFrontend/-NoGates/-ForceGates/-NoPriorityGuard/-NoAffinityFix 仅 -Local）；-WithGates 云端并行门禁；-NoDeploy 只下载；-NoPrune 不清理旧 run |
| tools/cloud-build.ps1 | 云端驱动：推送 → 等 push 触发的 run → 并行等门禁 → 下载 → 三层校验 → 可选部署 → 清理旧 run |
| .github/workflows/build-windows.yml | frontend(ubuntu) → build(windows) → 产物冒烟 → coder-windows artifact |
| .github/workflows/gates.yml | frontend(ubuntu) → check.ps1 -Shard × 3 分片并行（与编译同时跑） |
| check.ps1 | 静态门禁；-Fast/-Backend/-Frontend/-Changed/-Plan/-Shard N/M/-E2E |
| gates.ps1 | 门禁步骤表与判据的唯一实现（本地脚本与云端 workflow 共用） |

- gates.yml 只做「选哪片 → 调 check.ps1 -Shard」，不得重写 cargo test/clippy（漂移症状 = 「CI 绿、本地红」）。
- workflow 必须设 CODER_CPU_PERCENT=100：默认 67% 给本机留核，CI 照用等于 4 核 runner 砍成 2 核。
- frontend/dist 必须先于任何 cargo 步骤存在（rust-embed 编译期读，缺则 clippy/test/build 全失败）：frontend 是独立 job 且被 needs 依赖，不能拆成互不依赖的两个 job。
- artifact 是账户级 500MB 池（与 Packages 共享）：retention-days 保持 2，跑完由脚本删旧 run。
- 门禁分片只切执行不切判据：check.ps1 -Shard N/M 按每步 Weight 贪心均衡（LPT），N 片合起来等于一次全量；云端实测 3 片 593/356/197s（轮转版 698s；593 是 app lib 测试下限）。

## 内层循环

| 命令 | 改一行后 | 用途 |
| --- | --- | --- |
| pwsh ./build.ps1 | 热缓存分钟级 | 默认：云端编 + 下载 + 部署 |
| pwsh ./check.ps1 -Changed | 按改动面 | 提交前只跑受影响那几步 |
| cargo check -p app --lib | 3～6s | 只在本机诊断时用，云端路径不跑 |

release 全量编译已搬走：本地只跑 cargo check 与筛选用例；测试住在 lib，--bins 跑 0 个用例；全量 check.ps1 只在提交前跑。

### -Changed 三条硬口径

- 改门禁自己的实现（gates.ps1/check.ps1/build.ps1）必然退回全量（不在任何步骤的 Globs 里）——别去修。
- 新增读新目录的门禁必须把该目录加进对应步骤的 Globs（$GateSteps 那一行）；漏加 = 「改了那个目录，-Changed 判成没有步骤要跑」的静默假绿。
- 子集通过不是全绿：-Changed/-Plan 不落门禁收据，汇报不能说「门禁过了」。

## 编译限流与增量（只在 -Local 下生效）

cpu-guard.ps1 是限流唯一实现（build.ps1 -Local 与 gates.ps1 都 dot-source）；原生命令一律经 Invoke-CpuLimited，不要自己 & cargo；$env:CODER_CPU_PERCENT=100 可临时放开。

- Get-Command npm 只回 npm.ps1，不枚举同目录 npm.cmd：Invoke-CpuLimited 必须显式找 <名>.cmd 的 Application 形态再启动；经 cmd /c 包 npm.ps1 时 Start-Process 重定向 stdio 会卡住。
- release 开 incremental 后改一行重建约 43s；incremental 与 codegen-units 不可拆；别去掉 lto = "thin"。
- 任何写 .git/ 的操作后下一次构建都是全量——不要为省时间去 build.rs 对 .git 的监听。

## 前端改动的验证顺序

cd frontend → npm run typecheck（不可省，vite build 只转译不查类型）→ npm test → npm run build（旧 npm run test:e2e/gates/e2e-smoke.mjs 已随 2026-12 前端重写删除；真实网关链路用 tools/e2e/coder-e2e.mjs）。云端路径下 typecheck/test/build 在 gates.yml（-WithGates）与 build-windows.yml 的 frontend job 跑。真实界面验收用 node tools/cdp-shot.mjs [url] [out.png]；门禁读 CSS/源码前先剥注释。

## 自迭代闭环

改源码 → build.ps1（云端）→ 看门狗替换并重启 → recover_runs 恢复未完成任务。

- recover_runs 必须用 engine::agent::spawn_run，不能用裸 tokio::spawn(run_chat)。
- 终态正文必须同落 messages 表：只写事件不写消息，刷新即丢。
- 工具循环缺口由 heal_orphan_tool_calls 自愈；上下文由 DB 消息重建。

## Pake 桌面壳（Coder.msi）

图标 assets/app-icon.ico；dist/pake 只留 Coder.msi；服务端产物 dist/coder/coder.exe；打包前后比对服务端 coder.exe 哈希。验收：退出码 0、「打包成功」、Coder.msi 最新、无残留 Coder.exe、服务端产物未被覆盖。
