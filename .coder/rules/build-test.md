---
description: 构建、部署与自迭代的流程与门禁
alwaysApply: true
---
# 构建与自迭代

## 部署：产物由**外部看门狗**接管

`build.ps1` 只写 `dist/coder/coder.exe.new`；**替换与重启由仓库外的
`C:\Program Files\RoboTask\RoboTask.exe` 完成**。

- **不要手工替换或重启 `coder.exe`**（会与 RoboTask 抢文件）。
- 判据：`coder.exe` 的 `ParentProcessId` 指向 `RoboTask.exe`。
  `Get-ScheduledTask` / `Get-Service` 搜不到**不等于**没有。
- 替换生效：`target/release/coder.exe` 与 `dist/coder/coder.exe` 的 `Get-FileHash` 相等，
  且 `Get-Process coder` 的 `StartTime` ≈ `.new` 的 `LastWriteTime`。
- **哈希相等只在「同一文件被复制」这一语境下有效，不代表「同一源码」**：Rust 构建非可复现，
  同源码两次 `cargo build --release` 产出的 PE 头 `TimeDateStamp`（偏移 0x88）不同，
  实测两份产物差 133 字节、大小完全相同。因此**手工 `cargo build --release` 后再与 dist 比哈希
  必不相等**，别据此判定「没部署上」。要确认线上是否含当前源码，改为在两侧二进制里定位该源码
  特有的字符串并比对相同偏移处的字节。

## 两个脚本：一个验证、一个部署

| 脚本 | 作用 | 关键口径 |
|---|---|---|
| `pwsh ./check.ps1` | 静态门禁，**只验证不部署**（不产 `.new`） | 退出码 = **失败步骤数**；一步失败不中断后续；clippy 用 `-D warnings`。开关：`-Fast`（fmt+clippy）、`-Backend`、`-Frontend`、`-E2E` |
| `pwsh ./build.ps1` | 构建并组装 `dist/coder` | 前端 vite → `cargo build --release --workspace` → 复制为 `coder.exe.new` → 等 5 秒。**不终止任何进程、不覆盖 `dist/coder/coder.exe`**。前端未改可加 `-SkipFrontend` |

`-E2E` 默认不跑：那 3 个 `#[ignore]` 用例打 LLM 网关 `127.0.0.1:3099`，离线必红——
把它并进默认退出码会训练出「这个门禁偶尔红，忽略它」的习惯。**先 check 后 build**。
退出码怎么读见 `AGENTS.md` 的「验证纪律」段（唯一出处）。

## 前端改动的验证顺序

`cd frontend` → `npm test` → `npm run test:e2e` → `npm run build`。

`npm test` 串起四道静态检查，它们各自拦一类**只在浏览器里才炸**的问题：

| 脚本 | 拦什么 |
|---|---|
| `check-imports.mjs` | 「用了没导入」→ `ReferenceError`；末段还查「新增 `*.test.mjs` / `*.e2e.mjs` 漏登记进 `package.json` 的 test 链」 |
| `check-unused-imports.mjs` | 导了没用（死导入） |
| `check-undefined.mjs` | 未声明的自由标识符 |
| `check-tdz.mjs` | 同一作用域内先引用后声明的 `let`/`const`（渲染期 TDZ → 整页白屏） |

**禁用「全文出现次数 ≤ 1」判 import 没人用**（会把注释/字符串里的出现漏掉）。
真实界面验收：`node frontend/scripts/dom-check.mjs [url]`——CDP 直连本机 Chrome，
改源码后先指向 `http://localhost:5173/`（vite dev 只绑 `localhost`），部署后再指向 7610。

## 自迭代闭环

改源码 → `pwsh ./build.ps1` → 看门狗替换 `.new` 并重启 → `recover_runs` 恢复未完成任务。

- `recover_runs`（`crates/app/src/main.rs`，`bootstrap()` 后、启动 HTTP 前）读 `runs` 表里
  pending/running 的行，调 `agent::spawn_run(state, run_id, true)`。**必须用 `spawn_run`**，
  不能用裸 `tokio::spawn(run_chat)`——否则 `runs.status` 永停 `running`，被 `idx_runs_one_active`
  锁死该会话。
- 上下文由 DB 消息重建；工具循环缺口由 `heal_orphan_tool_calls` 自愈。
- `run_events` 三层回收：活跃帧裁窗 → `finish_run` 终态只留 `outcome` → 周期维护清旧终态。
  **终态正文必须同落 `messages` 表**：只写事件不写消息，刷新即丢。

## Pake 桌面壳（`Coder.msi`）

规则这里只留**入口与验收**，窗口尺寸/DPI 的机理与已排除方向见 `.coder/memory/pake桌面壳.md`。

- 图标 `assets/app-icon.ico`（换图标要重跑打包）；`dist/pake` 只留 `Coder.msi`，删 `Coder.exe`；
  服务端产物是 `dist/coder/coder.exe`。
- 脚本：`D:\MyFiles\workspace\skills\pake-webapp\scripts\build-pake.ps1`（pi 技能库，非 coder
  技能目录；coder 的实际技能目录与生效数以 `.coder/memory/skills-subsystem.md` 为准）。
- **执行前存 `dist/coder/coder.exe` 的哈希，构建后比对**（防误覆盖服务端产物）。
- 冷编译约 3.3 分钟（用 `run_background`）；`Coder.msi` 约 3.4 MB。
- 先注入 MSVC 环境（`C:\BuildTools\VC\Auxiliary\Build\vcvars64.bat`）：逐行按首个 `=` 切分写入
  进程环境，再设 `$env:RUSTUP_TOOLCHAIN='stable-x86_64-pc-windows-msvc'` 与 `$env:PAKE_USE_CN_MIRROR='1'`。

```
pwsh D:\MyFiles\workspace\skills\pake-webapp\scripts\build-pake.ps1 -Url http://127.0.0.1:7610 -Name Coder -OutDir D:/MyFiles/workspace/rust/coder/dist/pake -Icon D:/MyFiles/workspace/rust/coder/assets/app-icon.ico -ExtraArgs "--show-system-tray --hide-on-close --keep-binary --min-width 800 --min-height 600"
Remove-Item D:/MyFiles/workspace/rust/coder/dist/pake/Coder.exe -Force -ErrorAction SilentlyContinue
```

验收：7610 通；退出码 0 且输出「打包成功」；`Coder.msi` 是最新的；无 `Coder.exe`；
服务端 `coder.exe` 未被覆盖；安装后托盘正常、关闭隐藏到托盘。
