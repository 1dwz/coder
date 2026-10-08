# 前端页面可见性感知与事件流自愈设计

> 状态：**已实现**。解决三类「界面卡住不动、必须按 F5 才恢复」：
> ① 页面切到后台（hidden）；② 页面在服务器重启窗口内失去连接；
> ③ 移动端切走时系统**静默**掐断 TCP（不触发 `onerror`，见 §2.5）。
> 相关代码：`frontend/src/visibility.js`、`frontend/src/api.js`、`frontend/src/App.jsx`、
> `routes/mod.rs::run_status`。
> 任务持久化本身见 `docs/DESIGN-task-persistence.md`——本文件只处理**浏览器侧**的
> 「视图与后端不一致」。
>
> **时效定位**：本文的机制（可见性判据 / 隐藏时不做事 / 重对齐 / seq 比对发现静默失效 /
> 横幅状态机 / 会话切换视图卫生）**仍与代码一致**。但它是设计记录，不保证随每次改动同步：
> 文内的**计数与尺寸**（用例个数、调用点个数、历史体积读数）与**端点载荷字段名**属易漂移项，
> 权威口径在 `.coder/memory/前端前台后台同步.md` 与代码，两边不一致时以那两处为准。
> 另：主会话任务在进程重启后由 `recover_runs` **自动续跑**，不会被置成 `interrupted`；
> 该状态现在只用于子代理遗留任务的回收与前端呈现（§4.4 的分类表仍成立，只是主会话很少进入该分支）。
>
> ⚠️ 判据是**页面是否隐藏**，不是**窗口是否聚焦**——详见 §2 的前置纠正。

---

## 1. 根因

任务本身早已与连接解耦（F5 / 切会话 / 断网都不影响后端执行），但**前端视图的重建完全
依赖 SSE**，而浏览器对后台标签页有两条硬限制：

1. **定时器节流**：后台标签页的 `setInterval` / `setTimeout` 被压到约 **1 次/分钟**
   （Chrome 的 intensive throttling，标签页隐藏 ≥5 分钟后生效）。
2. **连接节流/掐断**：后台标签页的 `EventSource` 连接会被限制甚至断开；更关键的是
   **EventSource 的自动重连同样受节流约束**，所以「断线重连」这条兜底路径在后台基本失效。

于是切回来时的现象是：

- SSE 已经静默失效，前端**无法察觉**（没有事件到达与「任务正在思考」在界面上不可区分）；
- 原本每秒轮询一次的兜底心跳被压到分钟级，用户等不到它；
- 唯一能让前端重新对齐的路径是 F5（重新挂载 → `openSession` → 重新订阅）。

一句话：**「界面已过期」这件事前端根本不知道**，而唯一能问后端「现在到底什么状态」的
通道（SSE）偏偏就是失效的那条。

## 2. 方案：把「页面可见性判定」提升为一等公民

**前置纠正（2026-09-15 实测修正）**：最初方案把「窗口未聚焦」也当作「后台」，并据此停掉
轮询与心跳。这是错的——浏览器只对 **hidden** 页面做 intensive throttling 并掐断 SSE，
**可见但未聚焦**的窗口不被节流。结果是用户在别的窗口操作时，本页所有轮询/心跳全部停摆：
侧栏标记不更新、任务跑完仍显示「执行中」，即用户报的「总是不同步」（已在真实浏览器复现：
未聚焦时 12 秒内零请求）。因此**同步判据只能是 `isPageHidden`（hidden / visibilityState），
绝不能掺入 `hasFocus`**；`isForeground`（含焦点）仅供交互层使用。下述三机制的触发源相应改为
`watchVisibility`（只关心 hidden↔visible）。

三条相互独立的探测机制：**一条决定「要不要继续轮询」（`isPageHidden`），两条驱动「重新对齐」
（`watchVisibility` + `watchActivation`，口径 A）**。

### 2.1 可见性 / 激活判定（`visibility.js`）

```js
isPageHidden(doc)    // document.hidden / visibilityState==='hidden' → 隐藏（唯一轮询判据）
isForeground(doc)    // 可见且有焦点；用于激活探测，不做轮询判据
watchVisibility(cb)  // hidden → visible 触发一次
watchActivation(cb)  // 未激活 → 激活（含「可见但失焦 → 得焦」）触发一次
```

- 只看 `document.hidden` 足够决定「要不要轮询」：这是浏览器实际节流的唯一条件。
- 不能把「失焦」当后台：同屏切窗口可见性不变、不被节流，误判会让界面停摆（见前置纠正）。
- **两条对齐路径互补**（这是本设计的要点）：
  - 切标签页/最小化恢复 → 可见性变化 → `watchVisibility` 覆盖；
  - 同屏切到别的应用再切回 → 可见性**不变**、只有焦点变化 → 只能由 `watchActivation` 覆盖。
  把 `focus` 直接塞进 `watchVisibility` 不行：那会让它在持续可见时被重复 focus 反复触发。
- 三个事件来源（`focus` / `visibilitychange` / `pageshow`）都会重复触发，因此每个 watcher
  内部都用状态机**只在跳变时回调一次**，且初始状态不空触发。
- 纯逻辑（`isPageHidden` / `isForeground` / `shouldTreatAsForegroundChange`）与副作用
  （事件绑定）分离，由 `frontend/src/visibility.test.mjs` 用桩对象覆盖一组用例
  （含「可见但未聚焦不得判为隐藏」「失焦→得焦驱动 watchActivation 而非 watchVisibility」等回归护栏）。

### 2.2 隐藏时不做无用功，重新可见/激活时一次补齐

| 位置 | 隐藏时行为 | 重新可见 / 激活时行为 |
|---|---|---|
| `busy` 心跳（1s，`/api/runs/:id/status` 权威核对 `status`+`seq` + `runPhase` 兜底推进） | 跳过 `tick` | `resyncFromServer()` |
| 侧栏轮询（2s/6s） | 跳过本轮请求 | `refreshSessions/Pins/WsNames` |
| 工具列表轮询（8s） | 跳过本轮请求 | `refreshTools` |

隐藏时空转没有意义：浏览器本来就把隐藏页的定时器压到分钟级；而重新可见是一次性补齐的时机。
**但「未聚焦」不在此列**：它不被节流，照常轮询。
两条对齐路径共用同一个 `alignWithServer()`，避免各写一份而漂移。

### 2.3 「重新可见 / 激活」时的重对齐（`App.jsx::resyncFromServer`，两条路径共用）

对齐的固定动作是**向后端问一次权威状态**，再按结果决定动作。为此新增一条**普通 HTTP
短请求**端点（不受隐藏页节流影响，也不建立长连接）：

```
GET /api/runs/:id/status → { id, status, phase, seq, terminal, error }
```

- `seq` 与 `/api/runs/:id/events?since=` **同源**（都是 `run_events.id`），
  因此可以据此无缝重订阅；
- 不存在的 run 返回 `200` + `terminal=true`（如实表达「无从推进也无从恢复」），
  调用方不必多写错误分支。

分支决策（`resyncFromServer`）：

```
status ∈ {pending, running}?
├─ 是 → 本地仍停在该会话且本地视图落后（流已关 or seq 落后）→ 重建事件流（since=0 重放）
│        否则（如后台期间已由别处重连上）→ 什么都不做
└─ 否 → 本地仍显示「执行中」→ handleRunEnd 统一收尾（复位 busy/停止按钮/刷新侧栏与 token）
         本地从未建过回合（后台期间任务跑完了）→ reloadSessionMessages 呈现结果
```

### 2.4 事件流的「不可信」信号（`api.js::subscribeRun`）

`subscribeRun` 增加 `onClose(reason)`，只在**因自身原因关闭**时回调：

| reason | 含义 | 调用方动作 |
|---|---|---|
| `terminal` | 收到终态事件（done/error/cancelled） | 正常收尾，不视为异常 |
| `source-closed` | EventSource 进入 `CLOSED`，无法自动恢复 | 置 `streamClosedRef`，心跳立即 `resyncFromServer()` |

`streamClosedRef` 一旦有值，1s 心跳下一次 tick 就直接重对齐，不再依赖
「10s 无事件」这种启发式（后者在后台/重建场景下太慢）。

### 2.5 事件流的「静默失效」：必须靠 seq 比对发现（2026-09-15 补）

§2.4 的 `source-closed` 只覆盖「EventSource 明确进入 CLOSED」。**移动端还存在一种它盖不住
的失效**：切到别的 App / 锁屏时系统直接掐断 TCP，而浏览器**未必**触发 `onerror`
——连接静默挂起（`readyState` 长期 `CONNECTING`），`streamClosedRef` 始终为 `null`。
此时若兜底只用 `/api/active-run` 复核，它只会如实回答「run 还在跑」，代码据此什么都不做，
界面便**永久停在旧进度**（工具卡本地计时器还在自增，看着像"活着"），必须 F5 才恢复
——即用户报的「手机切走再回来像卡住」。

**修法**：`busy` 心跳在静默超过 `REVISIT_INTERVAL_MS`（`App.jsx`，15000ms）后
**也走 `resyncFromServer()`**（用 `/api/runs/:id/status` 取代 `/api/active-run`），
因为 `/status` 同时给 `status` 与 `seq`，两种失效都能发现：

- 落后判据抽成纯函数 `connectivity.js::isViewStale({streamClosed, serverSeq, localSeq})`
  → `streamClosed || serverSeq > localSeq`；
- 活跃判据抽成 `connectivity.js::isRunActive(status)`。

**两处必须留意**：

1. **必须节流**。静默条件一旦成立就持续成立（长 `wait_task` 期间事件日志本就不增长），
   每拍都核对就是每秒一次无谓请求。做法是核对后把 `lastEventAtRef` 推到现在 = 每 15s 一次。
   实测：改前 20s 内 25 次 → 改后 60s 内 2 次（间隔 15007ms）。
2. **`localSeq` 是「本端已消费的最大 seq」，不是「收到的条数」，不得拿 0 当基线**。
   `run_events.id` 是**全局自增**（跨所有 run 共享一个序列，实测新 run 的首个事件 id
   可能是 827531 这种大数），拿 0 当基线会让 `serverSeq > 0` 恒为真、健康流被误判为陈旧
   → 每个心跳重建一次流（请求风暴，比原缺陷更糟）。

回归护栏见 `frontend/src/connectivity.test.mjs`（含「流看似健康但 seq 已超前 → 陈旧」
「seq 追平 → 不陈旧」「存量库全局自增 id 不得误判」「长任务静默期不得反复重建」）。

**复现/验证手法**：`browser_route_intercept` abort `/api/runs/` **不会**掐断已建立的
长连接 SSE（实测 4 次 abort 命中而流照常投递）；要真断网必须用 CDP
`Network.emulateNetworkConditions {offline:true}`，待任务在服务端跑完
（`/api/runs/:id/status` 为 `done` 且 seq 跳变）后恢复 `{offline:false}`，
断言页面**无需任何操作**就显示完成结果且 `busy=false`、无错误横幅。

### 2.6 后台完成提醒：标题徽标 + 可选桌面通知（2026-09-25 补）

前面几节解决的是「切回来时界面得是新的」；这一节解决另一半问题——**用户根本不打算切回来**。
7x24 用法是「提交任务 → 去干别的 → 回来看结果」，而任务跑完时页面若没在被看，
此前**没有任何信号**（全文没有 `Notification` / `document.title` / favicon 的任何一处）。

- 纯逻辑在 `frontend/src/unseen.js`（标题派生、该不该计数、通知文案与权限回显），
  契约测试 `unseen.test.mjs`。
- **判据是 `isForeground()`（可见且有焦点），不是 §2.1 的 `isPageHidden()`**。
  两个判据**必须**不同，别去"统一"它们：
  - 轮询/同步只能用 `hidden`——可见但未聚焦的页面不被浏览器节流，用它会造成
    「明明看着却不同步」（§2.1 记录过的真实缺陷）；
  - 提醒反过来：用户在另一个窗口操作时**确实没在看我们**，这时正该给徽标。
    统一成 `hidden` 就得到「切到别的窗口就没提醒」，统一成 `hasFocus` 就得到
    「人盯着屏幕也弹通知」。
- 计数只在**终态且没在看**时 +1；回到前台（`visibilitychange` / `focus` / `watchActivation`
  任一跳变）即清零。标题写成 `(N) 基础标题`，`baseTitle()` 每次先剥掉旧徽标再派生，
  所以别的代码改 `document.title` 也不会叠成 `(1) (2) x`，且归零后不留 `(0)`。
- 桌面通知是**可选**的（设置 → 常规，默认关；分区显示名是「常规」不是「通用」）：
  权限**只在用户主动打开开关那一刻**申请，
  `granted / denied / default / 不支持` 四种结果都如实显示（被拒时界面无法绕过，得去站点设置放行）。
  ⚠️ 未申请过时 Chrome 报的是 **`"default"`**，不是 `"prompt"`——把文案落到 `default` 分支上，
  就会在**支持**通知的浏览器里显示「这台设备的浏览器不支持桌面通知」（实测踩过）。
  发送前还要 `canNotify()` 再确认一次权限，因为用户可能事后在浏览器里收回它。
- 终态状态由 `handleRunEvent` 捕获到 `terminalStatusRef`（`handleRunEnd` 的调用点会随改动增减，
  逐处传参必漏）；后端把「中断」也发成 `type=error`，真状态在 `ev.status`，
  所以通知文案取 `ev.status || ev.type`，四种终态各有说法。

## 3. 一个关键细节：重订阅必须从 `since=0` 重放

**看起来**更省事的做法是从「本地已消费的 seq」续传（`since=lastSeq`），但那是错的：

- 服务端的 `/events?since=N` 语义是「重放 `id > N` 的事件，若该 run 已终态则补发一条
  终态摘要」。后台期间浏览器可能已经丢掉 `last-event-id`，甚至已把连接状态清空；
- 此时用 `since=lastSeq` 续传，只要 run 在后台期间**已经结束**（事件被 `finish_run`
  回收成一条 `outcome` 摘要），服务端会补发摘要 → 前端把「任务已结束」渲染到界面上，
  而实际语义应是「重放整段历史以重建视图」；
- 传 `since=0` 时，DDL 保证 `run_events.id` 全局单调，重放的就是该 run 的完整事件流，
  视图可被精确重建（`restoreRun` 本来就是按这个假设写的）。

因此契约明确为：**重订阅一律 `since=0`；断线自动重连仍走浏览器的 `Last-Event-ID`**
（服务端保持 `id: <seq>` 输出，重连不丢事件）。代码里 `subscribeActiveRun` 是唯一的重建
入口，`lastSeqRef` 只用于「本地是否落后」的判定，**不作为重放起点**。

## 4. 服务器重启窗口内的横幅与页面自愈

前一节解决「后台标签页」；本节解决另一个同样导致「必须 F5」的场景：**服务器自己重启**。

`build.ps1` 把新产物写为 `coder.exe.new`，随后由**外部看门狗 `RoboTask.exe`** 替换并重启服务——
在此期间前端的一切
请求全部失败。重启动完成后，旧实现在底部残留一条「请求失败…」横幅：

| 问题 | 原因 |
|---|---|
| 文案是浏览器原文（`Failed to fetch`） | 旧 catch 一律 `setError(String(e.message \|\| e))` |
| 服务已回来横幅却挂着 | 横幅是**粘性**的，只能手动点击关闭 |
| 重启窗口内加载的页面停在空态 | 首屏 `getSessions()` 失败，`coder:session` 没人恢复 |

### 4.1 传输失败 vs 业务错误（`connectivity.js::isTransportError`）

- **传输层失败**：fetch 直接抛错，**无 HTTP 状态码**（服务退出后端口无监听，连接被拒）。
- **后端明确答复**：`api()` 已把非 2xx 转成带 message 的 `Error`（`res.ok === false`）。

两者语义完全不同：前者表示「后端暂时不在，稍后会回来」，不该当成用户要处理的错误。
`AbortError`（主动取消）也不算故障。

### 4.2 单一错误入口（`App.jsx::handleErr` → `connectivity.js::createBannerMachine`）

全部网络调用的 catch 统一走 `handleErr`，而**转移规则本身在 `connectivity.js::createBannerMachine`
里只有一份**（`App.jsx` 用 `useMemo(() => createBannerMachine(setError), [])` 挂上）：

- 传输失败 → `OFFLINE_MESSAGE`（明说「正在自动重连」），且**只在第一次**刷横幅 —— 重启窗口内
  轮询会连续失败几十次，反复 `setError` 同一句话会让用户以为错误在更新；
- 业务错误（有 HTTP 状态码）→ 原样显示、**不自动消失**（用户需要看到并决定怎么办）。

新增网络调用必须走 `handleErr`，直接 `setError(String(e.message))` 会让本修复退化。

### 4.3 自动收起（`App.jsx::clearOffline` → 同一台状态机）

任何一次**成功**的请求都证明后端已回来，因此挂在 `refreshSessions` / `refreshPins` 上；
`clearOffline` 只做两件事：置 `everConnectedRef`、转调 `bannerMachine.onRecover()`。

- 用 `prev === OFFLINE_MESSAGE` 精确比对，**只清失联横幅**，不误清真实业务错误
  （失联之后又冒出业务错误时，恢复动作必须把那条业务错误留在屏幕上）；
- 返回「本次是否从失联恢复」，调用方据此重拉首屏基础数据（工具/技能/MCP/插件/设置）；
- 同时调 `restoreSavedSession()`，补上重启窗口内加载页面错过的会话恢复。

端到端护栏 `banner.e2e.mjs` **import 的就是这台状态机**（不再抄一份 App 里的实现），
用真实 `fetch` 打真实端口：宕机 → 失联文案 → 连续失败不重复刷 → 服务回来自动收起 →
业务错误不被清掉。

### 4.4 终态分类（`connectivity.js::classifyRunStatus`）

`resyncFromServer` 拿到终态后的动作必须按「本端是否订阅过这条流」分开：

| `streamKnown` | `status` | 动作 |
|---|---|---|
| true（对话是自己发起的） | `interrupted` | `handleRunEnd` + **提示重发**（服务重启后任务被中断，界面停在中途） |
| true | `done`/`error`/`cancelled` | `handleRunEnd` 静默收尾（只是漏收了终态事件） |
| false（另一处发起的 run） | 任意终态 | `reloadSessionMessages` 呈现结果，**不弹错** |

### 4.5 验证方式（不用真的重启服务器）

浏览器 MCP 的 `browser_route_intercept` 把 `/api/` 全部 `abort` 等同宕机，清除拦截等同服务上线。
离线可跑的真实 fetch 复现：`frontend/src/connectivity.e2e.mjs`、`banner.e2e.mjs`。

实测断言（三段，均**不做任何用户操作**）：

1. 宕机 → 横幅为失联文案，非浏览器原文；
2. 恢复 → 横幅自动清空（不点关闭、不 F5），控制台无未捕获异常；
3. 在宕机中加载页面（且 `coder:session` 指向真实存在的会话）→ 恢复后自动打开该会话，
   不再停在「选择或新建一个任务会话」空态。

## 5. 边界与取舍

| 场景 | 行为 | 说明 |
|---|---|---|
| 切标签页 → 回来（hidden→visible） | 立即重对齐；任务已跑完则直接呈现结果 | 由 `watchVisibility` 覆盖 |
| 同屏切应用窗口 → 回来（可见但失焦→得焦） | 立即重对齐 | 由 `watchActivation` 覆盖（口径 A） |
| 同屏切窗口后**仍**未聚焦 | **照常轮询**，不触发额外对齐 | 已修正：误判会「看着却不同步」 |
| bfcache 恢复 | `pageshow` 触发重对齐 | 页面被冻结又唤醒 |
| 隐藏期间任务跑完 | 重新可见 → `terminal=true` + `busy=false` → 重载消息 | 不需要 F5 |
| 隐藏期间 SSE 被掐断但任务仍在跑 | 重新可见 → 重建事件流，从事件日志补齐 | 不丢事件、不重复渲染 |
| 移动端切走 → 系统静默掐断 TCP（不触发 `onerror`） | 静默超 15s 后由 `seq` 比对发现落后 → 重建流 | 见 §2.5；这是「像卡住」的直接修复 |
| 另一窗口/设备发起的任务 | 侧栏轮询发现 → `reloadSessionMessages` 呈现结果 | 未聚焦时也照常轮询 |
| 前台网络抖动断线 | 不变：EventSource 自动重连 + Last-Event-ID | 免费获得 |
| 前端探测请求失败 | 静默忽略，下一轮心跳/下次可见或激活时再试 | 不打扰用户 |

**取舍**：对齐**不无条件重载整段会话历史**（当时实测的重载体积只作量级直觉，不是现行读数）。
先打 `/api/runs/:id/status`（外加 4 个列表请求，约 120ms），**由后端状态决定**是否
重建流 / 收尾 / 重载消息。因此每次「激活」的常态开销很小，只有本地确实落后时才做重活。

**不做的取舍**：不在「变为隐藏」时主动 `close()` 事件流。浏览器自己会节流/掐断，主动关
只会让「回来时是否需要重建」的判定更复杂；本方案是「隐藏时什么都不做，重新可见/激活时以
服务端为准对齐一次」，更简单且没有副作用。

## 6. 验证

- `node frontend/src/visibility.test.mjs`（或 `npm test`）。关键回归护栏：
  `isPageHidden：可见但未聚焦 => false`（不得把焦点当轮询判据）、
  `watchVisibility：可见但失焦→获得焦点不得触发`（同步未中断，不该补）、
  `watchActivation：可见但失焦 → 取得焦点即触发`（口径 A 必须补对齐）。
  其余覆盖去重、初始不空触发、仅跳变才回调、bfcache、取消监听、`hasFocus` 抛错。
- `frontend/src/connectivity.test.mjs`，其中多例钉住 §2.5 的 seq 判据，
  最关键的是「流看似健康但后端 seq 已超前 → 陈旧」（这正是「像卡住」的形状）
  与「存量库全局自增 id 不得误判」（防请求风暴）。
- `cargo test -p app --bins`：`routes::tests::运行状态端点返回权威游标与终态标志`
  覆盖 ① `seq` 与 `run_events.id` 同源 ② 活跃 run `terminal=false`
  ③ 终态 run `terminal=true` 且 `error` 如实透传 ④ 不存在的 run 判为终态。
- 手工验证：发一条长任务 → 切到别的标签页停留 1 分钟以上 → 切回：
  应立刻看到进度继续（或直接呈现已完成结果），**无需 F5**。
- 端到端（真断网，见 §2.5）：CDP 置 offline → 任务服务端跑完 → 恢复 → 页面自动呈现结果。

## 7. 会话切换的视图卫生（2026-10-04 补：用户报「新对话里出现其他工作区的残留信息」）

**现象**：新建会话后消息区里仍显示上一个会话的一串工具卡片，新会话的空状态被挤到卡片
下方紧贴输入框。截图经像素级核对（PIL 逐行墨迹带 + 亮度扫描）：卡片与空状态
**同一容器、同一水平中心**（x≈1011，即 `max-width:820px` 的 `.messages-inner`），
输入框是另一容器（更宽，x≈691–1339）；整屏**无滚动条**（内容 716px < 容器 800px）。
这两条一起排除了「陈旧像素」的可能——残留卡片是**真实布局内容**，即容器里确实多出了节点。

两类成因，逐一根治：

1. **DOM 残留**：`.messages` 原先只做就地 diff。现在带**会话级 key**
   （`sessionScope.js::messagesPaneKey`）：
   - 不同会话 ⇒ 不同 key ⇒ React 卸载旧容器并挂载新容器，残留节点无论来历
     （React 自己的、或外部脚本/扩展插入的）都随子树一起被摘掉；
   - 同一会话 ⇒ key 不变 ⇒ 流式重渲染不重建 DOM（否则滚动位置会跳、打字机被打断）。
   - 无会话时的键是 `no-session`（带 `session:` 前缀，故不与任何真实会话 id 相撞）。
2. **状态残留**：项目规则（`wsRules`）、
   可用子代理（`wsAgents`）都按 **cwd** 取值，与会话是两码事。切/建会话必须
   `resetWorkspaceScopedView()` 置空，并用 `refreshToolsForSession(session, myEpoch)`
   按**目标会话的 cwd** 重拉（显式传 cwd，不读 `currentCwdRef`：它要等一次渲染，
   读它会把清单挂到上一个项目上）。错误条一并清，但**失联横幅不能清**——
   `connectivity.js::createBannerMachine` 只在首次失败时写文案，外部清空后
   「与服务器失联」永久消失；判据固化在 `sessionScope.js::shouldClearSessionError`。
   （旧文里还列过一项工具白名单标注 `toolsPolicySource`，**已随项目级工具开关于 2026-10-08 删除**。）

**切换在途闸门**（同类残留的另一条路径）：`currentIdRef` 在**渲染期**才更新，而切会话要
`await createSession/openSession` 之后才提交渲染。这段窗口里 `sessionEpochRef` **已经**递增、
`currentIdRef` 还指着上一个会话，于是「代际一致 + id 就是当前会话」的守卫会误判为
「这些在途回调仍代表当前视图」。受影响的三处都加 `if (sessionSwitchRef.current) return`：
`adoptRunningRunForCurrentSession`（列表轮询接管运行中任务，会把旧 run 的历史与事件灌进新视图）、
`resyncFromServer`（心跳/激活重对齐）、`checkCurrentSessionGone`（已删除探针，会把新会话的
视图当成「已被别处删除」清掉）。闸门在 `startSession` / `openSession` / `dropCurrentView` /
删除当前会话时置位，由 `useEffect(..., [current?.id])` 在新会话提交渲染后清除。

**验证**：

- `frontend/src/sessionScope.test.mjs`：换会话换 key、同会话稳定、无会话键不与真实 id 相撞、
  失联中不清错误条（`npm test` 已登记）。
- 端到端（浏览器 MCP）：打开有历史的会话 → 点另一个工作区的「＋」新建 →
  断言 `.messages` 是**新的 DOM 节点**、`.messages-inner` 只剩「空状态 + 尾锚」两个子节点、
  且发出的是 `/api/tools?cwd=<新工作区>`。
