# 构建与自迭代

本工作区的每一次构建都是一次「自我迭代」：coder 服务器正在运行的任务就是执行这次构建的 agent 本身。构建把新产物写入 `dist\coder\coder.exe.new`，**替换与重启由外部看门狗 `RoboTask.exe` 自动完成**（本仓库内没有任何看门狗脚本，看门狗是仓库外的第三方工具）；重启后服务器自动恢复被中断的任务并继续执行同一目标。因此可以真正做到「改自己 → 编译自己 → 重启自己 → 接着干」。

## 谁负责替换与重启：仓库外的 RoboTask.exe 看门狗自动完成

> 曾长期误记为「有外部看门狗自动完成替换与重启」，后来又被「已实测推翻、没有看门狗」的结论回滚；
> 2026-09-15 再次实测确认：**看门狗确实存在**，它是 `C:\Program Files\RoboTask\RoboTask.exe`。

- 实测判据（**必须查父进程**）：`coder.exe` 的 `ParentProcessId` 指向 `RoboTask.exe`。
  搜 `Get-ScheduledTask` / `Get-Service` **都为空**——「搜不到计划任务或服务」不等于「没有看门狗」。
- `build.ps1` 只做「编译 + 复制为 `dist\coder\coder.exe.new` + 等 5 秒」，**不**替换 `coder.exe`、**不**重启进程；
  替换与重启由 RoboTask 在 `.new` 出现后自动完成（实测构建完成约 2 秒后生效）。- **不要**手工替换/重启 `coder.exe`：会与 RoboTask 争抢文件造成重启竞态。构建完等几秒即可。
- 确认「替换真的生效」的证据（替换 `.new` 前先确认服务确实在跑）：
  `target\release\coder.exe` 与 `dist\coder\coder.exe` 的 `Get-FileHash` 相等，
  且 `Get-Process coder` 的 `StartTime` ≈ `dist\coder\coder.exe` 的 `LastWriteTime`。

## 静态门禁一键检查：`check.ps1`（构建之前先跑它）

```powershell
pwsh ./check.ps1            # 全部步骤：fmt / clippy / Rust 测试 / 前端契约 / 前端端到端 / 前端构建
pwsh ./check.ps1 -Fast      # 只跑 fmt + clippy（约 20s，边写边查）
pwsh ./check.ps1 -Backend   # 只跑 Rust 侧三项
pwsh ./check.ps1 -Frontend  # 只跑前端步骤
pwsh ./check.ps1 -E2E       # 追加「端到端（真实网关）」，与上面任意组合叠加
```

- **退出码 = 失败步骤数**（0 全绿）。一步失败**不中断后续**，一次跑完能看全部问题。
- 存在的理由：门禁不会自己保持绿色。`cargo fmt` 门禁红了一段时间才被发觉
  （2026-09-25 恢复，见 `代码质量基线.md`），根因就是「没有一条命令会让人顺手跑一遍」。
- clippy 用 `-D warnings`：告警即失败，不留「以后再修」。
- **`-E2E` 为什么默认不跑**：那 3 个 `#[ignore]` 用例要打本地 LLM 网关
  （`127.0.0.1:3099`），网关离线时**必红**。把「环境没准备好」和「代码坏了」混进同一个
  退出码，结果是整个门禁被忽略 —— 所以要显式加 `-E2E`。
  `-E2E` 与筛选开关是「池子」关系：`-E2E -Fast` 仍只有 2 项（端到端不是 fmt/clippy），
  `-E2E -Backend` 是 4 项。改 `crates/app/src/llm/` 的流式解析后**应当**跑一次。
- 与 `build.ps1` 的分工：`check.ps1` **只验证不部署**（不产 `.new`、不触发看门狗重启）；
  交付/自迭代仍走 `pwsh ./build.ps1`。改完源码的顺序是「check → build」。
- 已验证它会红（不是摆设）：往 `auth.rs` 追加一段不合规矩的代码 →
  `-Fast` 退出码非 0 并打印 FAIL。
  `-E2E` 步骤同样做过反向对照（把该步命令换成必然失败的 cargo 调用 → 打印
  `FAIL (exit=1)`、汇总「失败 1 项」、**脚本自身退出码为 1**）。
  注意看退出码时**不要把 `check.ps1` 接管道**：`pwsh ... | tail` 之后 `$?` 是 `tail` 的，
  会恒为 0，看起来像「红不了」。要读退出码就先重定向到文件再看 `$?`。

## 强制使用 build.ps1 构建

构建一律经 `build.ps1`。不要把产物直接写到 `dist\coder\coder.exe`——该文件被运行中的服务器占用，直接覆盖会因文件被锁而失败。

- 完整构建：`pwsh ./build.ps1`
- 前端源码未改动时跳过前端：`pwsh ./build.ps1 -SkipFrontend`

build.ps1 的关键行为（参见脚本本身）：

1. 环境检查 `cargo` / `node` / `npm`。
2. 构建前端（`frontend`，可 `-SkipFrontend` 跳过）。
3. `cargo build --release --workspace`。
4. 把 `target\release\coder.exe` 复制为 `dist\coder\coder.exe.new`（该文件不被运行进程占用，因此无需先停进程）。
5. 等待 5 秒后返回。**替换 `coder.exe` 与重启服务器由 RoboTask 看门狗完成**，不是本脚本职责，也不需要 agent 手工介入。

build.ps1 **不**终止任何进程、**不**覆盖 `dist\coder\coder.exe`。

## 前端改动的最小验证（不得省略）

前端是 **JS/JSX，没有编译期标识符检查**：「用了但没导入」的符号不会让 `vite build`
失败，只会在浏览器里抛 `ReferenceError` 并炸掉整个 React 树（曾因此漏 `useRef` 而白屏）。
因此前端改动后必跑：

```powershell
cd frontend
npm test            # 含 wsName/toolDiff/visibility/... 单测 + 静态检查
npm run test:e2e      # 端到端：自带临时 HTTP 服务，不需要 coder 在跑（已并入 check.ps1）
npm run build
```

`npm test` 内的两项静态检查（任一失败即非零退出，工具见 `frontend/scripts/`）：

| 脚本 | 拦什么 |
|---|---|
| `check-imports.mjs` | 「用了没导入」→ 浏览器白屏级 `ReferenceError` |
| `check-unused-imports.mjs` | 「导了没用」→ 死导入清理 |
| `check-undefined.mjs` | 「未声明的自由标识符」→ 同样是白屏级（AST 实现，不用正则） |
| `check-tdz.mjs` | 「同一作用域内先引用后声明的 `let`/`const`」→ 渲染期 TDZ 白屏 |
| `check-imports.mjs`（末段）| `src/*.test.mjs` / `src/*.e2e.mjs` **漏登记**进 package.json 的两条 test 链 |

最后一条针对的是**静默失效**：漏登记的测试在本地照样跑（文件在磁盘上），新克隆的仓库却永远不跑它，
护栏看起来存在。新增测试文件时**不需要**再记得去改 package.json —— 门禁会红着告诉你。

**判「import 没人用」时禁止用「全文出现次数 ≤1」**：一个符号恰好只被使用一次时该启发式会误删 import。


**验收口径是「浏览器里能跑」，不是「构建通过」**：
用 `browser_navigate` 打开 `http://127.0.0.1:7610`，再用 `browser_evaluate` 收集
`window.onerror` / `console.error` 并断言 `#root` 有实际内容（非 0 长度）。

## 自迭代闭环

```
agent 在 coder 内执行任务
   → 改源码
   → pwsh ./build.ps1           （编译 + 复制为 dist\coder\coder.exe.new）
   → RoboTask 看门狗自动把 coder.exe.new 替换为 coder.exe 并重启服务器
   → 启动时 recover_runs（main.rs）把上次未完成的 pending/running 任务重新调度
   → 被中断的任务从最后一个完整边界继续
   → 若还需要改，重复以上步骤
```

支撑机制（均为已实现代码，不是设想）：

- **任务自动恢复** `recover_runs`（`crates/app/src/main.rs`，在 `bootstrap()` 之后、启动 HTTP 服务之前调用）：读取 `runs` 表中状态为 `pending` / `running` 的记录（`db/mod.rs::list_recoverable_runs`），对每个任务调 `agent::spawn_run(state, run_id, true)` 重新调度。**必须用 `spawn_run` 而不是裸 `tokio::spawn(run_chat)`**：它兜住 panic 并补一次终态收尾（error 事件 + 释放活跃 entry），否则 `runs.status` 会永久停在 `running` 并被部分唯一索引 `idx_runs_one_active` 锁死该会话。
- **上下文重建**：恢复时任务上下文由 DB 消息重建（user 消息幂等插入，工具循环缺口由 `heal_orphan_tool_calls` 自愈），因此从最后一个完整边界继续，不重复已完成的工具结果。
- **事件日志是运行期唯一事实源，但不是永久归档**：`run_events` 记录流式事件供重放，但有三层回收（活跃 run 流式帧裁到窗口、`finish_run` 终态只留一条 `outcome` 摘要、周期维护按窗口清旧终态事件）。因此**恢复中的任务靠事件重放重建视图，而终态任务的正文必须同时落 `messages` 表**（见 `docs/DESIGN-task-persistence.md` 与 `.coder/memory/database-schema.md`）；新加一个只写事件、不写消息的可见内容，刷新后就会丢。

## 执行自迭代任务时的约定

- **改完必须构建**：任何影响运行中服务器行为的源码改动，交付前都要跑通 `build.ps1`，否则新旧代码不一致。
- **重启由 RoboTask 看门狗自动触发，会中断当前进程**：`.new` 被替换并重启服务器后，如果被重启的正是你自己，那么当前轮对话随之中断。这是预期行为，不是错误。
- **不要与其它动作争抢 coder.exe**：替换与重启由 RoboTask 独占执行，agent 不得手工替换/重启，避免并发争抢文件导致重启竞态。- **恢复从边界继续**：重启后 `recover_runs` 会把你正在进行的任务接着跑。恢复时若某个**正在执行中的工具**结果丢失（进程内状态无法跨进程恢复），你会收到一段占位说明，据此自行决定重试或调整。
- **一个任务目标贯穿多轮重启**：把「改 → 构建 → 重启 → 继续」视为同一个任务的多个阶段，不要因为进程重启就把任务当成失败重来。
- **失败退出码**：`build.ps1` 通过 `$ErrorActionPreference = 'Stop'` 保证任一步失败即中止；失败时先修错误再重跑，不要带着编译错误进入下一轮重启。

## 前端壳构建（Pake）

前端壳与服务端分离构建。服务端仍使用 `pwsh ./build.ps1`，前端壳使用 Pake 打包访问 `http://127.0.0.1:7610`，不得把 Pake 产物复制为 `dist\coder\coder.exe`，避免覆盖或冲突。

### 固定资源与产物

- Pake 图标：`assets\app-icon.ico`。**2026-10-03 已换为原创图标**（终端提示符 `>_` + 蓝紫渐变圆角方块，7 档尺寸 16/24/32/48/64/128/256，纯几何绘制、无外部素材）。
  换图标后**必须重跑 Pake 打包**，否则安装器内仍是旧图标。
- Pake 输出目录：`dist\pake`。
- `dist\pake` **只保留**安装器 `Coder.msi`；独立 `Coder.exe` 不需要，必须删除，避免与服务端 `dist\coder\coder.exe` 混淆。
- 服务端程序仍是：`dist\coder\coder.exe`。

### 前端壳编译命令

**脚本路径（2026-10-03 实测纠正）**：`build-pake.ps1` 在
**`D:\MyFiles\workspace\skills\pake-webapp\scripts\build-pake.ps1`**。

**归属要分清（易混，别推断）**：该目录是 **pi 的技能库**（其 `.pi/GOAL.md` 含 pi 专有字段），
**不是 coder 的技能目录**。coder 的技能来源是 `skills::resolve_dir`：`settings.skills_dir`
非空则用之，否则 `<数据目录>/skills`（默认 `%APPDATA%\coder\skills`，可被 `CODER_DATA_DIR` 覆盖），
且**没有项目级层**。截至 2026-10-03 本机 `skills_dir=''`、`%APPDATA%\coder\skills` 不存在，
故 **coder 生效技能为 0 个**（权威读数 `GET /api/skills` 返回 `skills:[]`）。

含义：下面的命令能用，是因为那个 `.ps1` **作为磁盘文件存在**，与 coder 的技能机制无关；
不要把 `workspace\skills` 当成 coder 的技能路径，也不要指望 coder 能 `use_skill` 到 pake-webapp。

旧文档写的 `%APPDATA%\coder\skills\pake-webapp\scripts\...` **整个目录不存在**，
照它执行会直接报「找不到脚本」。不确定时先 `Test-Path`，可用 `-CheckOnly` 只查环境（node/pake/rust）。

**实测耗时**：冷编译约 **3.3 分钟**（首次会下载并编译 Rust 壳）——必须用 `run_background`，
不要用默认 60s 同步超时。实测产物：`Coder.msi` 约 **3.4 MB**、`Coder.exe` 约 **8.5 MB**（后者按约定删除）。

**执行前先记录 `dist\coder\coder.exe` 的哈希**，构建后比对以验证「未被覆盖」（验收 5）。
该脚本会在 OutDir 下建 `src-tauri/` 等目录（`dist/` 已被 `.gitignore` 忽略，不污染仓库）。

在项目根目录执行以下命令。命令会加载 MSVC 环境，使用本机 MSVC Rust 工具链，并启用系统托盘与关闭隐藏功能：

```powershell
$envLines = cmd /c 'call "C:\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && set'
foreach ($line in $envLines) {
    $p = $line.IndexOf('=')
    if ($p -gt 0) {
        [Environment]::SetEnvironmentVariable($line.Substring(0, $p), $line.Substring($p + 1), 'Process')
    }
}
$env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-msvc'
$env:PAKE_USE_CN_MIRROR = '1'

pwsh D:\MyFiles\workspace\skills\pake-webapp\scripts\build-pake.ps1 `
  -Url "http://127.0.0.1:7610" `
  -Name "Coder" `
  -OutDir "D:/MyFiles/workspace/rust/coder/dist/pake" `
  -Icon "D:/MyFiles/workspace/rust/coder/assets/app-icon.ico" `
  -ExtraArgs "--show-system-tray --hide-on-close --keep-binary --min-width 800 --min-height 600"

Remove-Item "D:/MyFiles/workspace/rust/coder/dist/pake/Coder.exe" -Force -ErrorAction SilentlyContinue
```

### 前端壳构建验收

1. `http://127.0.0.1:7610` 可访问。
2. 构建命令退出码为 `0`，Pake 输出 `打包成功`。
3. `dist\pake\Coder.msi` 存在且为最新产物。
4. `dist\pake\Coder.exe` 不存在。
5. 服务端 `dist\coder\coder.exe` 未被删除或覆盖。
6. 安装后验证系统托盘显示正常；关闭窗口时应用隐藏到托盘，而不是退出。
