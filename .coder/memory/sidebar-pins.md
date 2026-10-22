---
description: 侧栏工作区属性：置顶 / 别名 / 同名消歧 / 会话排序
---
# 侧栏工作区属性：置顶 / 别名 / 同名消歧 / 会话排序

适用：`crates/app/src/pins.rs`、`crates/app/src/workspaces.rs`、`routes/mod.rs`、
`frontend/src/App.jsx`、`frontend/src/wsName.js`。

这四项共享同一套「**工作区级属性**」思路：都按 cwd（不是会话 id）存，都共用同一份路径归一
（`wsName.js::samePath` 与 `pins.rs::normalize`），都不建新表、不做迁移。

## 路径归一必须含「正反斜杠统一」（曾漏掉，导致侧栏重复分组）

两个归一实现**必须逐字同源**，三步缺一不可：**统一正反斜杠为 `\` → 去尾斜杠 → 转小写**：

- Rust `pins.rs::normalize`：`p.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()`
- JS `wsName.js::samePath`：`String(p||'').replace(/\//g,'\\').replace(/\\+$/,'').toLowerCase()`

**反直觉事实（正确值）**：同一个工作区在 DB 的 sessions 表里**会同时存在两种写法**——
`D:\MyFiles\workspace\rust\coder`（反斜杠）与 `D:/MyFiles/workspace/rust/coder`（正斜杠），
因为不同入口写入。`pins` 里存的是反斜杠形式。

若 JS 侧只做「去尾斜杠 + 小写」而漏掉正反斜杠统一，则正斜杠写法的会话被判为**另一个工作区**，
「工作区分组跳过已置顶 cwd」的防重复逻辑随之失效，侧栏就会出现**两个同名分组**
（置顶组一个、工作区组一个）——这正是实测到的现象。修复：`wsName.js::samePath` 补 `replace(/\//g,'\\')`，
回归单测见 `wsName.test.mjs` 的「samePath：正反斜杠 / 大小写 / 尾斜杠 均视为同一工作区」。
空值必须不相等（`samePath('','')===false`），否则会凭空合并出不存在的工作区。

## 置顶（工作区级）

- 置顶是**工作区级**（按 cwd），不是会话级。置顶的工作区即使**没有任何会话**也常驻侧栏「置顶」分组（便于从其右侧 + 直接开新会话）；取消置顶后才消失。
- 存储：settings 表键 `workspace_pins`，值为 JSON 字符串数组（cwd 列表）。
- 键名为何是 `workspace_pins` 而非旧键 `ws_pins`：早期 `ws_pins` 存的是**会话 id**，
  若沿用同键会把 id 误读成工作区路径，凭空造出指向不存在路径的置顶项。
  单用户场景不做兼容迁移，直接换键（旧键可留在库里，无读取方）。**不得复用 `ws_pins` 键。**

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

## 别名（重命名）

- 存储：settings 表键 `workspace_aliases`，值 JSON 数组 `[{cwd, name}]`。与 `workspace_pins` 同一套路
  （无新表/无迁移）。
- 语义：**只改侧栏显示名，不动真实 cwd** —— 会话/规则/技能等按 cwd 的查找全不受影响。
  （别写成「工作目录是隔离边界」：`tools/fs` 的 `resolve_path` 不做越界判定、绝对路径原样使用，
  `run_command` 以服务器进程身份执行任意命令 —— 界面与文档都按实际语义说，见文档 §1.5。
  可选的写路径限制 `write_sandbox` 只管两个内置写工具且缺省关闭，不改变这条结论。）
- `normalize` 与 `pins.rs::normalize` 逐字同源（`/`→`\`、去尾斜杠、小写）：别名、置顶、分组必须对同一个工作区达成一致。
- 空/空白 name = **清除别名**（回落目录名），不会写入空名字条目；同一工作区的不同写法（尾斜杠/大小写）会覆盖而非新增。

## 接口

- `GET /api/workspaces/names` → `{ names: [{cwd, name}] }`。
- `POST /api/workspaces/rename` body `{ cwd, name }` → `{ names }`；cwd 为空 → 400，name 为空 = 清除。

## 前端要点

- 状态 `wsNames` + `refreshWsNames()`（首屏 + 与 sessions/pins 同节奏轮询）。
- `wsDisplayName(cwd)`：`hit?.name || wsLabelOf(cwd) || wsBasename(cwd)`
  —— 别名优先，其次同名消歧名，最后回落目录名。（**三段**，缺一不可；早期只写两段是错的。）
- 侧栏「置顶」与「工作区」两处的行标题共用 `WsRow` 组件（避免两套渲染漂移）：双击行或点铅笔 `.ws-rename` 进入内联输入 `.ws-name-input`；Enter/失焦提交、Esc 取消；空值提交 = 恢复默认名。
- 搜索过滤同时命中别名（`visibleSessions` 的 q 匹配含 alias）。

## 同名目录消歧（rust/coder 与 go/coder）

**问题**：只取目录名（`wsBasename`）时，`...\rust\coder` 与 `...\go\coder` 在侧栏都显示 `coder`，
不可区分。**同名目录是常态，不是边缘情况，必须消歧。**

**方案**：`frontend/src/wsName.js`（纯函数 + 单测 `wsName.test.mjs`，`node frontend/src/wsName.test.mjs`）：

- `disambiguateNames(cwds)`：默认显示目录名；**仅当目录名与其它工作区重复时**逐级向上补父目录
  （`rust / coder`、`go / coder`），直到该「后缀」在集合中唯一；补到盘根仍冲突则退化为完整路径。
- 别名优先：已起别名的工作区**从消歧集合中排除**（不参与唯一性判定、也不参与补前缀）；因此给
  `go\coder` 起别名后，剩下的 `rust\coder` 会**自然回落到简洁的 `coder`**。
- 段比较忽略大小写（Windows）。
- `basename` / `samePath` 也收敛到本文件：**`samePath` 是唯一一份路径归一实现**，别名、置顶、
  分组、消歧必须共用，否则规则漂移（此前 App.jsx 内联了一份）。

**App.jsx 接线**（`wsLabelOf` 必须在 `visibleSessions` 之前定义，否则 TDZ 报错）：
- 消歧集合 = 置顶 cwd ∪ 会话分组 cwd，再去掉已有别名的 cwd；据此建 `wsNameMap` 与 `wsLabelOf`。
- `wsDisplayName(cwd)` = 别名 || `wsLabelOf(cwd)` || `basename(cwd)`。
- 搜索过滤同时命中别名与消歧名。

**重命名按钮**：`.ws-rename`（铅笔）**必须常显**（`opacity:.32`，hover 到 1），
不得改回 `opacity:0` 仅 hover 显示（用户找不到该功能）。行 `title` 提示「双击或点铅笔图标重命名工作区」。

## 会话按最近使用时间排序

侧栏各工作区内会话列表按 `updated_at` 降序（`byUpdatedDesc`），工作区分组之间按各自最新会话的
`updated_at` 排序。

- 「最近使用」由 `updated_at` 表达，活动会刷新它：`agent/mod.rs` 在首轮 user 消息落库后与
  **每次补入输入**时调 `db.touch_session`。
- **重命名会话标题「不」刷新 `updated_at`**（2026-09-25 改）。原先 `db::rename_session` 顺手
  `updated_at=now()`，于是「给一条三个月前的会话补个标题」会把它整条顶到列表最前 ——
  改名是改元数据，不是活动。护栏：`db::tests::重命名会话不刷新活动时间因此不重排列表`。

## 会话手动重命名（2026-09-25）

会话标题此前只有两个来源：建会话时的工作目录 basename、首轮后的 LLM 自动生成。用户无法命名自己的会话。

- 接口：`POST /api/sessions/:id/rename` body `{ title }` → `{ ok, title }`。
  先判归属再判内容：会话不存在 **404**（不得塌成 400），DB 故障 **500**，归一后为空 **400**。
  **响应里的 `title` 是归一化后实际入库的那一份**，前端必须用它更新界面；
  回显用户输入会让「折叠换行 + 截断」在服务端发生而界面看不见。
- 归一化在 `title::normalize_manual_title`：折叠空白（含换行/制表）为单空格、去首尾、按
  **Unicode 字符**截断到 60。与 `clean_title`（清洗模型输出）**故意不同** —— 剥引号、
  剥 Markdown 前缀、去末尾句号是治模型的习惯性赘余，用户手打的字符是他的原意。
  上限必须保留：标题会进侧栏一行、tooltip 与每个会话 DTO。
- 与自动生成的关系：`is_default_title(标题 == cwd basename)` 是自动标题唯一的闸门，
  手动改名后闸门自动关闭，不会覆盖用户输入。护栏：`title::手动重命名后的标题不再被自动生成覆盖`。
  **固有歧义（有意接受）**：把标题改回恰好等于目录名 = 视作「仍是默认值」，可能被重新生成一次；
  代价只是这样，不值得加一列标志位。
- 前端 `SessionRow`：铅笔 `.s-rename` 进入内联输入 `.s-name-input`，Enter/失焦提交、Esc 取消。
  **故意不绑双击**（与工作区别名的差异）：这里的单击是「打开会话」，而 `openSession` 会换草稿、
  断订阅、清撤销条 —— 双击改名等于顺手把视图切走。铅笔必须 `stopPropagation`。
  空标题或未改动 → 静默收起、不发请求（后端一律 400，弹错误只会误导）。
- **窄屏上顶栏铅笔是唯一入口**：`.s-actions { display: none }` 在 ≤480px 断点里把侧栏行的
  改名/删除整排藏掉，所以手机只能从顶栏改。相应地那个 20px 图标必须放大（断点内 30×30，
  负 margin 抵消以免行高变化），且不能靠 `:hover` 提亮透明度——**触屏没有 hover**，
  常显 `.38` 看起来就像不可点，断点内提到 `.72`。
  实测（400×720 真实点击）：`elementFromPoint` 命中铅笔本体 → 点开输入框 → Enter 提交 →
  顶栏与库里都是新标题。另注意移动端 `.sidebar.open` 是 `position:fixed; z-index:60` 的抽屉，
  它展开时**盖住整个聊天顶栏**，此时探针式地量顶栏控件会得到「不可点」的假结论 ——
  验证前必须先点掉 `.sidebar-mask` 把抽屉收起。
- **聊天顶栏也显示并可改当前会话标题**（`.chat-title` / `.chat-rename`）：侧栏可折叠、
  窄屏还会整列隐藏，「现在在哪条任务上」不能只在侧栏说得出。
  `editingSess` 因此是 `{id, from}`，`from` 记住**发起入口**（`'side'` | `'head'`），
  两处各自只在 `from` 匹配时渲染输入框。**不做这个 gate 就会同时出现两个输入框**、
  两个 `autoFocus`，焦点落在哪个取决于渲染顺序。
- 响应式陷阱：窄屏原规则 `.chat-head > span:first-child { display: none }` 用来隐藏
  「工作目录」标签；把标题插到行首后，这条规则会**改成把标题藏掉**。已给标签命名
  `.chat-cwd-label` 并改为按类名隐藏（两处媒体查询都改）。
  **往 flex 行首插元素之前，先查有没有靠 `first-child` / `last-child` 定位的规则。**
- 实测（真实浏览器 + 真实服务）：点铅笔**不**改变 `localStorage['coder:session']`（没误打开）；
  含换行的标题入库为 `修复登录 bug` 且 `updated_at == created_at`（顺序不动）；
  纯空白提交保留原标题、无错误横幅；Esc 后 `fetch` 里没有任何 rename 请求；F5 后新标题仍在。
  顶栏入口同样实测过：从顶栏铅笔进入时 DOM 里**只有 1 个**输入框（在 `.chat-head` 内、侧栏行没有），
  改完顶栏与侧栏同步更新且库里已落；从侧栏铅笔进入时输入框只在侧栏行里；400px 窄屏下
  标题仍可见、「工作目录」标签按预期隐藏、`.chat-head` 无横向溢出。

