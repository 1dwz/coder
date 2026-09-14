# 侧栏置顶（工作区级）

适用：`crates/app/src/pins.rs`、`crates/app/src/routes.rs`、`frontend/src/App.jsx`。

## 结论

- 置顶是**工作区级**（按 cwd），不是会话级。置顶的工作区即使**没有任何会话**也常驻侧栏「置顶」分组（便于从其右侧 + 直接开新会话）；取消置顶后才消失。
- 存储：settings 表键 `workspace_pins`，值为 JSON 字符串数组（cwd 列表）。
- 键名为何是 `workspace_pins` 而非旧键 `ws_pins`：早期 `ws_pins` 存的是**会话 id**，若沿用同键会把 id 误读成工作区路径，凭空造出指向不存在路径的置顶项。单用户场景不做兼容迁移，直接换键（旧键可留在库里，无读取方）。

## 接口

- `GET /api/pins` → `{ pins: [cwd...] }`（与 sessions 分开拉，因为置顶工作区可能没有会话）。
- `POST /api/pins/toggle` body `{ cwd }` → `{ pinned, pins }`；cwd 为空 → 400。
- `GET /api/sessions` **不再**下发 `pinned` 字段（置顶不再随会话 DTO 走）。
- `DELETE /api/sessions/:id` 不再清理置顶（按 cwd 保存，与会话存亡无关）。

## 路径比较

`pins.rs::normalize`：`/`→`\`、去尾斜杠、转小写。切换/去重据此判定，`D:\Ws\A` 与 `d:/ws/a/` 视为同一工作区。

## 前端要点

- `App.jsx` 状态 `pins`（cwd 数组），`refreshPins()` 轮询（2s/6s 与 sessions 同节奏）+ 首屏加载。
- `pinPendingRef` 在置顶请求在途时让位轮询，保乐观更新不闪回。
- 图钉按钮在**工作区行**（`.ws-row` 内 `.ws-pin`），`SessionRow` 已移除置顶按钮。
- 置顶组渲染 `pinnedWorkspaces`（cwd + 其会话列表），无会话时显示「暂无会话」占位；工作区分组跳过已置顶 cwd 避免重复。

# 工作区别名（重命名）

同一套「工作区级属性」思路的另一项：**工作区显示名**（重命名），实现于 `crates/app/src/workspaces.rs`。

- 存储：settings 表键 `workspace_aliases`，值 JSON 数组 `[{cwd, name}]`。与 `workspace_pins` / `ws_bookmarks` 同一套路（无新表/无迁移）。
- 语义：**只改侧栏显示名，不动真实 cwd** —— 工作目录仍是执行隔离边界，会话/规则/技能等按 cwd 的查找全不受影响。
- `normalize` 与 `pins.rs::normalize` 逐字同源（`/`→`\`、去尾斜杠、小写）：别名、置顶、分组必须对同一个工作区达成一致。
- 空/空白 name = **清除别名**（回落目录名），不会写入空名字条目；同一工作区的不同写法（尾斜杠/大小写）会覆盖而非新增。

## 接口

- `GET /api/workspaces/names` → `{ names: [{cwd, name}] }`。
- `POST /api/workspaces/rename` body `{ cwd, name }` → `{ names }`；cwd 为空 → 400，name 为空 = 清除。

## 前端要点

- 状态 `wsNames` + `refreshWsNames()`（首屏 + 与 sessions/pins 同节奏轮询）。
- `wsDisplayName(cwd)`：`wsNames.find(samePath)?.name || wsBasename(cwd)` —— 别名优先，回落目录名。
- 侧栏「置顶」与「工作区」两处的行标题共用 `WsRow` 组件（避免两套渲染漂移）：双击行或点铅笔 `.ws-rename` 进入内联输入 `.ws-name-input`；Enter/失焦提交、Esc 取消；空值提交 = 恢复默认名。
- 搜索过滤同时命中别名（`visibleSessions` 的 q 匹配含 alias）。

# 工作区同名目录消歧（rust/coder 与 go/coder）

**问题**：只取目录名（`wsBasename`）时，`...\rust\coder` 与 `...\go\coder` 在侧栏都显示 `coder`，
不可区分（同名目录是常态，不是边缘情况）。已用真实服务端验证过该重名。

**方案**：`frontend/src/wsName.js`（纯函数 + 单测 `wsName.test.mjs`，`node frontend/src/wsName.test.mjs`）：

- `disambiguateNames(cwds)`：默认显示目录名；**仅当目录名与其它工作区重复时**逐级向上补父目录
  （`rust / coder`、`go / coder`），直到该「后缀」在集合中唯一；补到盘根仍冲突则退化为完整路径。
- 别名优先：已起别名的工作区**从消歧集合中排除**（不参与唯一性判定、也补前缀）；因此给
  `go\coder` 起别名后，剩下的 `rust\coder` 会**自然回落到简洁的 `coder`**（已实证）。
- 段比较忽略大小写（Windows）。
- `basename` / `samePath` 也收敛到本文件：**`samePath` 是唯一一份路径归一实现**，别名、置顶、
  分组、消歧必须共用，否则规则漂移（此前 App.jsx 内联了一份）。

**App.jsx 接线**（`wsLabelOf` 必须在 `visibleSessions` 之前定义，否则 TDZ 报错）：
- 消歧集合 = 置顶 cwd ∪ 会话分组 cwd，再去掉已有别名的 cwd；据此建 `wsNameMap` 与 `wsLabelOf`。
- `wsDisplayName(cwd)` = 别名 || `wsLabelOf(cwd)` || `basename(cwd)`。
- 搜索过滤同时命中别名与消歧名。

**重命名按钮**：`.ws-rename`（铅笔）原为 `opacity:0` 仅 hover 显示 → 用户找不到，改为常显
`opacity:.32`（hover 到 1）。行 `title` 提示「双击或点铅笔图标重命名工作区」。

# 会话按最近使用时间排序

侧栏各工作区内会话列表按 `updated_at` 降序（`byUpdatedDesc`），工作区分组之间按各自最新会话的 `updated_at` 排序。

- 「最近使用」由 `updated_at` 表达，活动会刷新它：`agent.rs` 在首轮 user 消息落库后与**每次补入输入**时调 `db.touch_session`；重命名会话标题也刷新 `updated_at`。
- 已用真实 run 验证：对某工作区内较旧的会话发一条消息后，其 `updated_at` 更新并升到该工作区列表最前。

