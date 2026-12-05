# 同类项目前端调研（外部对标存档）

**定位：外部项目的调研记录，不是本仓现状描述。** 文中出现的路径与符号属于**被调研的项目**
（cline / Cherry Studio / LibreChat / LobeHub / Open WebUI / Continue），不要当成本仓的模块读。

**调研时间**：2026-12-05
**取证方式**：cline 为一手精读（10 个核心文件逐行读）；其余五家只读了 `package.json`
与门禁编排脚本 —— 「他们怎么渲染流式」这部分是从依赖与脚本**推断**的，不是一手结论（见 §7）。

---

## 1. 结论先行

本仓的状态权威模型与契约门禁比同类更严。真正值得抄的只有两件：

1. **低风险只读工具折叠成组**（cline 的做法）
2. **门禁按改动面裁剪 + 分片**（Cherry Studio 的做法）

其余候选分两类：本仓已经更强、不必回头抄的 3 条；明确不要抄的 3 条。见 §4 / §5 / §6。

---

## 2. 对象与规模

| 对象 | 版本 / 位置 | 前端栈 |
| --- | --- | --- |
| cline | `D:/MyFiles/workspace/cline`（新 monorepo：bun 1.4.2 + protobuf；`apps/vscode/webview-ui` 0.3.0） | React 18 + Vite + Tailwind 4 + HeroUI/Radix + react-virtuoso + vitest + storybook |
| Cherry Studio | 2.2.6 | Electron + electron-vite + React 19 + pnpm 多包 + vitest（多 project）+ Playwright |
| LibreChat | v0.8.9（`client/`） | React 18 + Vite + jotai **+ recoil + swr + react-query** + 三套虚拟滚动 + jest |
| LobeHub | 2.3.7 | Next 16 + zustand 5 + react-query 5 + trpc + 自研 `alint` / `knip` / `dpdm` |
| Open WebUI | 0.13.5 | Svelte 5 + SvelteKit + socket.io + svelte-virtual-list（纯 JS，无 TS） |
| Continue | `gui/` | React 18 + Redux Toolkit + redux-persist + socket.io + tiptap |

规模对照（同一口径：`[IO.File]::ReadAllLines` 逐文件累加）：

| 项 | cline webview | 本仓前端 |
| --- | --- | --- |
| 源码 | 234 文件 / 36 874 行 | 204 文件 / 41 773 行 |
| 测试 | 37 文件 / 5 508 行（vitest + 15 个 storybook） | 91 文件 / 16 487 行 |
| 静态契约门禁 | 无（只有 biome lint） | 61 脚本 / 16 228 行 |

---

## 3. 分维度对照

### 3.1 架构与状态管理

**cline 走「收敛副本」。** 整个 webview 只有一个 `ExtensionStateContext`（633 行，单个
`useState` 装全量 `ExtensionState`），**没有** React Query、没有 Zustand。核心是
`components/chat/chat-view/messageReducer.ts`：给每条消息打三个标 ——

- `ts`：消息身份 / 合并键（进程级单调 id）
- `seq`：同一个 `ts` 的新鲜度（更高的 seq = 更新的副本）
- `epoch`：会话 / 副本栅栏（新 epoch 替换，旧 epoch 丢弃）

再加快照级的 `stateVersion` 与 `turnState.seq`。双通道（增量 partial 流 + 全量 state 快照）
都过这个**纯函数** reducer，因此能用顺序无关的用例穷举（`messageReducer.test.ts`）。
规则要点：

- 旧 epoch → 丢弃（上一轮任务的游离消息）
- 新 epoch → 整体替换，但**单条**新 epoch 的 partial 不许清空对话 —— 注释写明后果：
  `messages.length === 0` 会把回车路由到 `newTask()`
- 同 epoch → 按 ts/seq upsert；快照**永不截断**（注释点名修的是「last message missing」）
- 陈旧时返回**同一个 state 对象**，让 React 跳过重渲染

**本仓走「服务端权威」**，判据是后端声明的 `block_persisted`。这比 cline 彻底：它靠
`seq` / `epoch` **修复**乱序，我们把乱序变成结构上不可能 —— 只有后端说落库了才摘流式副本。

那个 reducer 有两处本仓没有等价物（值得注意，但**不是要抄**）：

- `turnState.seq` 的**单调门**：晚到的旧快照不能把界面从 `streaming` 回退成 `idle`
- `stateVersion` 对**整份快照**的新旧判定

反面样本：LibreChat 同时挂着 recoil 0.7.7 + jotai 2.12 + swr 2.3 + @tanstack/react-query 4，
另有 react-virtuoso + react-virtualized + react-vtree 三套虚拟滚动 —— 长期演进债，不是设计。
本仓「React Query 管服务端事实、Zustand 管 live 与界面开关」两分是干净的。

### 3.2 流式消息与工具卡

**cline 的低风险工具分组**（`components/chat/chat-view/components/messages/ToolGroupRenderer.tsx`，12 KB）：

- 低风险集合固定为 `readFile` / `listFilesTopLevel` / `listFilesRecursive` /
  `searchFiles` / `listCodeDefinitionNames`
- 折叠成一行摘要：`Cline read 5 files, 2 folders, performed 2 searches:` 后跟逐条可展开项
- 进行中的项用 `TypewriterText` 打 `Reading src/foo.ts...`，并与已完成项**按 path 去重**
  （同一文件不会既显示完成又显示活跃）
- 摘要文字由计数拼出（`getToolGroupSummaryFromParsedTools`），随内容变化

**cline 的 Thinking loader**（`hooks/useThinkingLoaderRow.ts`，10.8 KB）解决的是**另一个问题**：
防「turn 结束时 loader 闪一下」。

- `turnState.phase` 是权威：只有 `streaming` 才可能是 thinking，其余 phase 一律不是
- `THINKING_LOADER_GRACE_MS = 500`：当触发源是「尾部消息刚从 partial 结束」时延后 500ms 再显示
  —— turn 结束时这个转换会先于 `done` 事件发生，立即显示就会闪
- `reasoning` 结尾**不适用**宽限（模型想完一定会输出正文，不可能在此结束 turn）
- 明确写了 `RequestStartRow` **不再重复**这个 loader —— 单一早期 loading 指示

对照本仓：`ToolRow` 走的是「一行五列定长栅格 + 点开展开」，`view` 由后端归一化后声明，
前端不再做字符串归一化。两者不冲突 —— 折叠态仍是一行，只是把「连续 N 条同类只读」
压成一行摘要 + 计数。

### 3.3 交互细节

cline 有三处比本仓细：

1. **IME**：`components/chat/ChatTextArea.tsx:591-606` —— `isComposing` 判断 + Safari 回退
   （`isSafari ? event.nativeEvent.keyCode === 229 : isComposing`），并有**组件级**用例
   `components/chat/__tests__/UserMessage.ime.test.tsx`（真 `fireEvent.compositionStart`
   + `nativeEvent.isComposing: true`）。本仓 `imeGuard.test.mjs` 是静态扫源码，缺真事件的
   组件级用例。
2. **mention / 斜杠命令的两次退格**：第一次删尾随空格、第二次删整段引用
   （`ChatTextArea.tsx:606-660`）。本仓 `@` 引用没有这层。
3. **按钮文案与动作的单一真源**：`components/chat/chat-view/shared/buttonConfig.ts`（440 行）
   的 `BUTTON_CONFIGS`，注释自称 "the single source of truth for both button display and
   actions"。本仓 `askContract.test.mjs` 守了契约，但文案散在 `AskCard` 与 Composer，没有一张表。

另有一条很实的注释（`ChatTextArea.tsx:597-601`）：发送后**不要**清 `isTextAreaFocused` ——
textarea 发送后仍持有 DOM focus，程序化 `.focus()` 不会重新触发 `onFocus`，状态会永久错位。

### 3.4 工程化与门禁

本仓测试量是 cline 的 3 倍，契约门禁 cline 完全没有：`apiContract` / `eventFieldContract` /
`askContract` / `finishBlockContract` / `toolCardLayout` 把跨端契约钉死。调研对象里没有一家
有对等物 —— LobeHub 最接近（`alint` + `knip` 死代码 + `dpdm` 循环依赖 +
`gen:density:check` 设计 token），但都不是契约门禁。

**设计上落后一步的是「裁剪」。** Cherry Studio 的 `scripts/validation/run.mjs`：

- `changedFiles(root, base, head)` → `createPlan(...)` 只选命中改动的 task 与 vitest project
- 支持 `--shard=N/M` 分片、`--group` 分组（repository / lint / types / i18n / main /
  renderer / packages / platform / checks / tests）、`--no-tests`
- 把 plan 塞进 `GITHUB_OUTPUT`，让 CI 按**同一份 plan** 分片执行
- 比较历史不可用时才退化成全量

另有一套 docs 治理门禁（links / structure / frontmatter / notes / pairing / terminology /
index，七条 `docs:check-*`），以及 i18n 硬编码串检查（`i18n:hardcoded`）。

对照本仓：`gates.ps1` 是一张**固定顺序的全量步骤表**（`cargo fmt --all` → `clippy
--workspace --all-targets` → `cargo test -p app --lib`（含 `MinTests = 950` 下限）→ mdtable →
tsc → npm test → e2e → vite build → cargo audit），改一行 CSS 也要跑 clippy 与全量 Rust 测试。

---

## 4. 值得抄的四条

1. **只读工具折叠成组** —— 落点 `frontend/src/features/thread/{Thread,ToolRow}.tsx` + `cut.ts`。
   判据：连续 ≥4 条 read / search / list 折叠为一行摘要（`读取 5 个文件 · 搜索 2 次`），
   点开逐行还原，折叠态仍是五列栅格一行。`toolCardLayout.test.mjs` 加「折叠后行数」断言，
   反向对照改回逐条即红。收益最大 —— 实测一次调研就在流里留下 6 行只读工具。
2. **门禁按改动面裁剪 + 分片** —— 落点 `gates.ps1` 的 `$GateSteps` 每项加 `Globs` 字段，
   `check.ps1 -Changed` 只跑命中集；全量 `check.ps1` 行为一字不改（步骤表仍只有一份实现）。
   判据：只改 `frontend/**` 跳过 fmt / clippy / cargo test；只改 `crates/**` 跳过 npm 链路。
3. **按钮文案 / 动作收成一张表** —— 新增 `frontend/src/features/thread/askButtons.ts`，
   `AskCard` 与 Composer 都读它；`askContract.test.mjs` 加「表覆盖所有 askKind」断言。
4. **补一条组件级 IME 用例** —— `frontend/src/features/composer/Composer.test.tsx`，
   真 `compositionStart` + `isComposing` 下回车不得发送。与静态 `imeGuard.test.mjs` 并存
   （静态扫源码、动态验行为，不可互替）。

---

## 5. 本仓更强、不必抄的三条

1. **服务端权威 > 收敛副本**。cline 的 `utils/pendingResponse.ts` 靠 text + images + files
   **逐字段全等**确认乐观消息（`sameOptimisticMessage`），正是本仓 `serverAuthority` 明令禁止的
   「按正文全等猜 live 块 ↔ 历史行」；它的 `turnState.seq` 是给这个启发式打补丁，不是根治。
2. **不做虚拟滚动是对的**。cline 为此付出 `hooks/useScrollBehavior.ts` 397 行，注释里留着
   `behavior: "auto" // instant causes crash`、sticky 用户消息头 32 px 偏移、以及
   「元素不在 DOM 里只能靠 `foundAnyVisibleElement` 反推它滚到上方还是下方」。
   本仓 `Thread.tsx` 的 ADR-07（`content-visibility: auto` + 行级 memo，理由是「可验证性优先、
   不预置未验证的复杂度」）避开了整类 bug。
3. **契约门禁是本仓独有资产**（61 脚本 / 16 228 行），调研对象里一家都没有对等物。
   不要因为「别人没这么干」而怀疑它。

---

## 6. 明确不要抄的三条

1. **LibreChat 的四套状态库并存**（recoil + jotai + swr + react-query）与三套虚拟滚动。
2. **内容全等确认乐观消息**（cline `sameOptimisticMessage`）—— 已有 `block_persisted`，
   退化没有收益。
3. **Open WebUI 的纯 JS 无类型**（Svelte 5 + `svelte-check` 兜底）—— 对 4 万行的本仓不适用。

---

## 7. 本次没有验证的部分

- **折叠阈值的 N 没实测**：4 条是拍的，合理值要靠真实长任务会话里只读工具的占比，未在真浏览器
  里量过。
- **门禁裁剪的收益没计时**：只论证了「能裁」，没有跑过「全量 vs 裁剪」的对照耗时。
- **线上五家只读了 `package.json` 与部分脚本**，没逐文件读渲染实现 —— 「他们怎么渲染流式」
  是从依赖与脚本推断的，不是一手结论。只有 cline 是一手精读。
- **`content-visibility` vs react-virtuoso 的性能差异没有真实浏览器数据**（本仓 ADR-07 自己也
  承认这一点，是待补的 M8 项）。

---

## 8. 取证索引

| 主题 | cline 文件 | 关键读数 |
| --- | --- | --- |
| 收敛副本 reducer | `apps/vscode/webview-ui/src/components/chat/chat-view/messageReducer.ts` | ts / seq / epoch / stateVersion 四标，纯函数 |
| 双通道接线 | `src/context/ExtensionStateContext.tsx`（633 行） | 快照走 `applyStateSnapshot`，增量走 `applyMessage`，陈旧返回同一对象 |
| 工具组折叠 | `src/components/chat/chat-view/components/messages/ToolGroupRenderer.tsx`（12 KB） | 5 个低风险工具、按 path 去重 |
| Thinking loader | `src/components/chat/chat-view/hooks/useThinkingLoaderRow.ts`（10.8 KB） | `THINKING_LOADER_GRACE_MS = 500` |
| 滚动 | `src/components/chat/chat-view/hooks/useScrollBehavior.ts`（397 行） | virtuoso + sticky 头 32 px + `instant causes crash` |
| 乐观消息确认 | `src/components/chat/chat-view/utils/pendingResponse.ts` | text/images/files 全等 `sameOptimisticMessage` |
| 按钮单一真源 | `src/components/chat/chat-view/shared/buttonConfig.ts`（440 行） | `BUTTON_CONFIGS` |
| IME | `src/components/chat/ChatTextArea.tsx:591-606` | `isSafari ? keyCode === 229 : isComposing` |
| 传输 | `src/services/grpc-client-base.ts` | 不是真 gRPC：postMessage 自造协议，uuid 匹配 request_id，流式靠 `is_streaming === false` 收尾 |
| 门禁裁剪 | Cherry Studio `scripts/validation/run.mjs` | `changedFiles` → plan、`--shard`、`--group`、`GITHUB_OUTPUT` |
