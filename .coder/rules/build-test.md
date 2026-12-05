---
description: 构建、部署与自迭代的流程与门禁
alwaysApply: false
globs: *.ps1,dist/**,tools/**
---
# 构建与自迭代

**每轮都适用的三条**：提交前 `pwsh ./check.ps1` 过全部门禁（退出码 0，只验证不部署）；
**改完直接跑 `pwsh ./build.ps1` 部署（不要先问，见下）**；
任何直接调 `cargo` / `npm` 的脚本必须经 `Invoke-CpuLimited`。
其余细节在本文件，改构建 / 部署 / 发布路径时读。

## 部署：默认就做，不额外请示

**本机有外部看门狗在位**（AutoHotkey 脚本轮询 `dist/coder/coder.exe.new`），
所以 `build.ps1` 写完 `.new` 之后，替换与重启**是自动发生的**——不需要人再点一次，
也不属于「需要授权的破坏性操作」。

- **改完代码就直接部署**，不再问「要不要现在部署」：等待一轮问答的代价远大于一次 5 秒重启。
- **重启会打断当前会话，这是预期**：`recover_runs` 会把未完成任务接着跑完
  （`AGENTS.md` 的「续跑须知」写了重启后怎么接）。**会话中断不是不部署的理由。**
- 唯一要先问的情况：**部署会打断你正在做的另一件事**（例如你刚说「先别动，我在手工改库」），
  或看门狗**不在位**（`.new` 60 秒没被消费——那时才需要人来决定）。

`build.ps1` 只写 `dist/coder/coder.exe.new`；**替换与重启由仓库外的 AutoHotkey 脚本完成**。
机理与实测读数见 `.coder/memory/运行与部署.md`。

- **活服务跑在 `C:\files\programs\coder\coder.exe`**，不是 `dist\coder\coder.exe`（后者是分发点与复制的源）。
- **不要手工替换或重启 `coder.exe`**（会与看门狗的轮询和四步替换抢文件）。判据：`ParentProcessId`
  指向 `AutoHotkey64.exe`；`Get-ScheduledTask` / `Get-Service` 搜不到**不等于**没有。
- **哈希相等只证明「同一个文件被复制」，不证明「同一源码」**（Rust 构建非可复现）——
  要比对二进制里该源码特有的字符串。
- **`CODER_BUILD` 必须跟着工作树变**：`crates/app/build.rs` 对 `git ls-files` 的每个已跟踪文件发
  `rerun-if-changed`。build.rs 的 cwd 是 `crates/app`，路径**不加 `../../` 前缀**。

## 两个脚本：一个验证、一个部署

| 脚本 | 作用 |
|---|---|
| `pwsh ./check.ps1` | 静态门禁，**只验证不部署**；退出码 = 失败步骤数；一步失败不中断后续。开关 `-Fast` / `-Backend` / `-Frontend` / `-E2E` / `-Changed` / `-Plan` / `-Shard N/M` |
| `pwsh ./build.ps1` | **先跑门禁**，全绿才构建并组装 `dist/coder`（vite → `cargo build --release --workspace` → 写 `.new`）。**不终止进程、不覆盖交付件**；`-NoGates` 仅诊断用，不交付 |

- **门禁步骤表只有一份实现：`gates.ps1`**，两个脚本都 dot-source 它，改门禁只改那一个文件。
  唯一排除的是 vite 构建（按名字字面量，改名即抛错）。步骤清单见 `docs/CONFIGURATION.md` §9。
- **`-SkipFrontend` 只在「无新提交且前端源码未改」时可用**；改文档/后端时先提交再一次性完整部署。
- `-E2E` 默认不跑（那批 `#[ignore]` 用例打 LLM 网关，离线必红）。

## 内层循环：先 check 再 test

| 命令 | 改一行后 | 用途 |
| --- | --- | --- |
| `cargo check -p app --lib` | 3～6s | 绝大多数往返停在这里 |
| `cargo test -p app --lib --no-run` | 15s | 准备跑用例，先把测试二进制链出来 |
| `cargo test -p app --lib <filter>` | 15s + 执行 | 验证行为 |
| `pwsh ./check.ps1 -Changed` | 按改动面 | 只跑本轮会影响到的那几步（内层循环；判据见下） |

测试住在 lib，`--bins` 会跑 0 个用例。全量 `check.ps1` 只在提交前跑。

### `-Changed` 的三条硬口径

- **改门禁自己的实现（`gates.ps1` / `check.ps1` / `build.ps1`）必然退回全量**：它们不在任何步骤的
  `Globs` 里，安全阀会点名并把计划换成全量。**这是对的，别去「修」它。**
- **新增一个读新目录的门禁时，必须把该目录加进对应步骤的 `Globs`**（`$GateSteps` 里那一行）。
  漏加的症状是「改了那个目录的文件，`-Changed` 判成没有步骤要跑」——静默假绿。
- **子集通过不是全绿**：`-Changed` / `-Plan` 不落门禁收据，`build.ps1` 仍跑全量。
  汇报时不能说「门禁过了」，只能说「按改动面跑的那几步过了」。


## 编译限流与增量

`cpu-guard.ps1` 是限流的**唯一实现**，`build.ps1` 与 `gates.ps1` 都 dot-source 它；所有原生命令
（cargo / npm / node）统一经 `Invoke-CpuLimited` 启动，**不要自己 `& cargo`**。
`$env:CODER_CPU_PERCENT=100` 可临时放开。

- `release` 开 `incremental` 后改一行重建约 43s。`incremental` 与 `codegen-units` **不可拆**；
  别去掉 `lto = "thin"`。
- **任何写 `.git/` 的操作之后下一次构建都是全量**——不要为省时间去掉 build.rs 对 `.git` 的监听。

## 前端改动的验证顺序

`cd frontend` → `npm run typecheck` → `npm test` → `npm run test:e2e` → `npm run build`。

**`npm run typecheck` 不可省**（`vite build` 只转译不查类型）。真实界面验收用
`node frontend/gates/dom-check.mjs [url]`；门禁读 CSS/源码前**必须先剥注释**。

## 自迭代闭环

改源码 → `build.ps1` → 看门狗替换并重启 → `recover_runs` 恢复未完成任务。

- `recover_runs` **必须用 `agent::spawn_run`**，不能用裸 `tokio::spawn(run_chat)`。
- 终态正文必须同落 `messages` 表：只写事件不写消息，刷新即丢（`run_events` 的三层回收见
  `.coder/memory/数据与回收.md`）。
- 工具循环缺口由 `heal_orphan_tool_calls` 自愈；上下文由 DB 消息重建。

## Pake 桌面壳（`Coder.msi`）

只留入口与验收；窗口尺寸/DPI 机理与构建细节见 `.coder/memory/运行与部署.md`。

- 图标 `assets/app-icon.ico`；`dist/pake` 只留 `Coder.msi`；服务端产物是 `dist/coder/coder.exe`。
- **打包前后比对服务端 `coder.exe` 的哈希**（防误覆盖）。
- 验收：退出码 0 且输出「打包成功」；`Coder.msi` 最新；无残留 `Coder.exe`；服务端产物未被覆盖。
