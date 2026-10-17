# 缺陷：用 /goal 开启目标后，首轮任务的内容不自动出现（要 F5 或切会话再切回）

**发现**：2026-10-17（用户报的原话：「不会自动刷新 我要我手动f5 或者切换其他会话再换回来才出现」，
附截图：目标条「进行中的目标 · 让设备通过春秋检测」+ 输入区「Agent 执行中…」，消息区却是
空状态「开始你的第一个任务 →」）
**严重度**：P1（界面停在空态且**永远不会自愈**；用户看不到模型正在做什么，也无法判断任务是否卡死）
**状态**：已修复并验证

## 复现（真实浏览器 + 真实后端，2026-10-17 15:07）

1. 新建会话（cwd = `.tmp/gprobe`），在输入区打 `/goal 复现探测：列出当前目录的文件名即可，不要做别的`
   并回车（走 `handleSend` 的 Goal 模式分支）。
2. **缺陷现场**：目标条立刻出现（「进行中的目标」）、输入框变成「Agent 执行中…」，
   但消息区仍是空状态 `开始你的第一个任务 →`，`document.querySelectorAll('.msg').length === 0`。
3. 后端 meanwhile 正常跑完：`GET /api/sessions/<sid>/active-run` 在 9 秒后返回
   `status=done`、`max_seq=33632578`，`GET /api/sessions/<sid>/goal` 返回 `status=completed`
   且 `report` 已是完整 HTML 报告。
4. 期间浏览器**没有任何** `/api/runs/` 请求（`browser_list_network_requests` 过滤 `/api/runs/`
   → 0 条），即前端从未订阅事件流。
5. **等 30 秒仍在空态**（不是慢，是停摆）。按 F5 后内容立刻全部出现（走 `openSession` 的
   active-run 分支重建）——这正是用户说的「手动 F5 才出现」。

## 定因（读源码 + 实测证据）

`/goal` 与普通消息走的是**两条不同链路**，而首轮的「建立 run → 订阅视图」只接在了普通消息上：

| 环节 | 普通消息（`handleSend`） | Goal 首轮（`handleSend` 的 goal 分支） |
|---|---|---|
| 谁建 run | 前端 `await startChat(...)` → 拿到 `run.id` | **后端** `POST /api/sessions/:id/goal` 内 `spawn_run`，前端只拿到 goal DTO |
| 记录 run id | `activeRunRef.current = run.id`（App.jsx L2317） | **没有** |
| 订阅事件流 | `subscribeActiveRun(run.id, …)`（L2328） | **没有** |
| 置忙 | `setBusy(true)`（L2246） | `setBusy(true)`（L2224 / L2235） |

于是进入一个**两条自愈路径都被挡住**的死锁态：

- `busy === true`、`activeRunRef === null`。
- 路径 A「busy 心跳」的 `resyncFromServer()` 第一行就是 `if (!sid || !runId) return`
  （App.jsx L1478）——没有 runId，**每次都早退**。
- 路径 B「会话列表轮询」的 `adoptRunningRunForCurrentSession()` 守卫是
  `if (busyRef.current) return`（L1427）——busy 为真，**也早退**。

两条路径都要求「另一半」条件成立，正好被这次漏设同时破坏。界面因此永久停在空态，
只能靠 F5（`openSession` 里显式 `getActiveRun` + `restoreRun`）或切会话再切回
（同一条 `openSession` 路径）才恢复——与用户描述逐字吻合。

**排除法**：
- 不是 SSE 断流（一路零请求，从未建立）；不是事件内容缺失（后端 `max_seq` 与 goal 报告都齐全）。
- 不是 `refreshSessions` 没跑（目标条与侧栏标题都更新了）。
- 不是后端不建 run（`active-run` 返回了完整 run 对象，且 9 秒后 done）。

## 影响面

- 所有用 `/goal` 或手打 `/goal <任务>` 开启的目标，**每一轮首轮都是这个形态**：
  第一轮最明显；后续轮由 `handleRunEnd` 把 busy 置 false 后交回列表轮询接管
  （`adoptRunningRunForCurrentSession`），因此只有「目标开启的那一轮」完全停摆。
- 数据未污染：后端 run / goal / messages 全部正确落库，F5 后视图与 DB 一致。
  所以这是一个**纯前端可见性**缺陷，不需要修数据。

## 修复

只改 `frontend/src/App.jsx`（一处新增函数 + 两条分支改调用），不动后端：

1. 新增 `adoptStartedRun(session)`：`setBusy(true)` 后并行拉
   `getActiveRun(sid)` + `getMessages(sid)`，
   - 有 `pending/running` 的 run → 走 `restoreRun(...)`（与「切到运行中会话」**完全同一条**
     恢复路径，`since=0` 重放事件日志）；
   - 已瞬间终态（极快目标）→ 按 DB 重建（`reloadSessionMessages`）并复位 busy；
   - 拉取失败 → 复位 busy，交回列表轮询（`busy=false` 才允许接管）。
2. Goal 模式分支与手打 `/goal <任务>` 分支的 `setBusy(true)` 换成 `adoptStartedRun(current)`。

判据（写进代码注释，防回归）：**`/goal` 首轮 run 由后端创建，前端必须在开启成功后
主动取一次 active-run 并订阅**；只 `setBusy(true)` 会让 heartbeat（要 runId）与
列表接管（要 `!busy`）双双早退。

回滚：删掉 `adoptStartedRun` 的两处调用、恢复两处 `setBusy(true)` 即回到缺陷前行为
（单一文件、单一 commit 可回退）。

## 验证

**A. 原始复现步骤（真实浏览器 + vite dev → 真实后端 7610）**

修复前（2026-10-17 15:07 / 15:18 两次，见上「复现」）：
`msgNodes=0` / `empty="开始你的第一个任务 →"` / `/api/runs/` 请求 **0 条**；
等 20 秒后**仍然**是空态、请求仍 0 条，而后端 `active-run` 已 `status=done` ——
不是「慢」，是**永久停摆**。

修复后（同一路径）：
- 提交 `/goal …` 后**无需任何操作**：`msgNodes=1`（user 气泡）、`toolRows=2`、
  `empty=null`，事件流已建立（`/api/runs/<id>/events?since=0` 出现在网络记录里）；
- 任务终态后**自动**更新：目标条 `进行中的目标 → 已达成的目标`、结论卡 `.conclusion-card` 1 张、
  输入框从「Agent 执行中…」回到「输入任务，例如：…」；
- **与 F5 后的视图逐项一致**（同一会话刷新前后对比，六项读数全同）：
  `goalBar / conclusionCards / assistantBodies / processNotes / toolRows / msgNodes`
  = `已达成的目标 / 1 / 0 / 0 / 2 / 1`。

**B. 静态契约断言**（`frontend/src/goalCard.test.mjs`，新增 1 条共 23 条全绿）
断言：存在 `adoptStartedRun` 且其函数体内真的取 `getActiveRun`、走 `restoreRun`、
有 `reloadSessionMessages`，**catch 段内**有 `setBusy(false)`；
且**每一处** `goalCtl.start(` 之后都必须出现 `adoptStartedRun(`。

**反向对照 5 方向（全部实测变红后还原，脚本 `.tmp/neg-control-goal.mjs`）**
① 删 Goal 模式分支的调用；② 删手打兜底分支的调用；③ 函数内不再取 active-run；
④ catch 段不复位 busy；⑤ 不走 `restoreRun`。五条全红且都命中预期断言。
另有**真实浏览器反向对照**：把两处调用退回 `setBusy(true)` → 症状逐字重现
（`msgNodes=0` / 空状态 / 零 `/api/runs/` 请求 / 后端已 `done` 仍不刷新），还原后恢复。

**踩到并修掉的两个假绿（记录备查）**
1. **破坏注入改错位置**：`getActiveRun(sid),` 与 `setBusy(false) + handleErr(e)` 在
   `adoptRunningRunForCurrentSession` 里也有一模一样的写法，全局 `String.replace`
   只替换第一处 → 改的不是被测函数，测得「仍全绿」看似断言失效。修法：**先切出
   `adoptStartedRun` 函数体**再替换，并加「函数外同形代码保持原样」的副作用自检。
   （本仓此前已踩过同一坑两次，`specs/013` 的 bug 记录里也记着。）
2. **断言判到了函数里的另一处**：函数内有**两处** `setBusy(false)`（成功但已终态那条、
   catch 那条），只对整段 body 判 `setBusy(false)` → 破坏④（删掉 catch 那处）仍全绿。
   修法：切出 `.catch(` 之后那一段再判。

**C. 回归面**
- `cd frontend && npm test`：全绿（含新增用例）。
- `pwsh ./check.ps1`：**6 项全 PASS，失败 0**（rustfmt / clippy 零告警 / `cargo test -p app --bins` /
  前端契约测试+静态检查 / 前端 e2e 横幅生命周期 / 前端构建）。
- 普通消息链路、队列提升接管（`adoptRunningRunForCurrentSession`）未受影响：
  改动只新增一个函数、替换 goal 两处分支的调用，未触碰这两条路径（人工核对 diff）。

**结论**：`verified`。唯一未覆盖：移动端浏览器（Android/iOS 真机）上 `/goal` 的同一路径
——本地只有桌面 Chromium，未验证；逻辑与设备无关（同一份 `App.jsx`），风险低。
