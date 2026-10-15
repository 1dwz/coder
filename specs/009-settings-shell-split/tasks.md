# 任务清单：设置页外壳拆分

**特性**：`specs/009-settings-shell-split/spec.md`
**进度合计**：2 / 13 块完成（`general`、`goal`）

## 每块的固定流程（T 编号为「一轮一块」的模板）

| # | 任务 | 验证判据 |
|---|---|---|
| T-a | 锚点 slice 原文 → 新文件加组件壳 | `.tmp/verify-move-*.mjs` 输出「正文逐字相同」（行数下限断言） |
| T-b | App.jsx 换成组件调用 + 清死导入 | `node scripts/check-unused-imports.mjs` 报 0 |
| T-c | 四道静态检查 | `check-imports` / `check-unused-imports` / `check-undefined` / `check-tdz` 全 0 |
| T-d | 静态守卫改指新文件 | 反向对照：改坏 → 红并点名该字段 → 还原绿 |
| T-e | 契约测试 | `cd frontend && npm test` 退出码 0 |
| T-f | DOM 断言补该块 | `dom-check.mjs` 项数增加且全过（dev + 线上各一遍） |
| T-g | 全量门禁 | `pwsh ./check.ps1` 6/6、退出码 0 |
| T-h | 部署 | `npm run build` → `pwsh ./build.ps1` → `dist == target` 哈希相等、进程 StartTime ≈ `.new` 写入时间 |
| T-i | 线上真实验收 | `/api/health` `status=ok` + `dom-check.mjs http://127.0.0.1:7610/` 退出码 0 |
| T-j | 提交 | `git status --porcelain` 无遗留学生改动 |

## 已完成

### T001 `general`（通用分区，66 行 / 11 props）
- [X] `settingsGeneral.jsx::SettingsGeneral` 抽出；App.jsx 4107 → 4055 行
- [X] `settingsFoot.test.mjs` 改按分区映射文件（`[GENERAL, …]` / `[APP, …]`）
- [X] 反向对照 2 方向（`skills_dir`、局域网开关）→ 均红
- [X] 提交 `refactor(ui): 设置页「通用分区」抽出为 SettingsGeneral`

### T002 `goal`（提问与目标，61 行 / 3 props）
- [X] `settingsGoal.jsx::SettingsGoal` 抽出；App.jsx 4055 → **3999 行**
- [X] 保真核对：59 行正文逐字相同
- [X] 块前注释转 `//` 行移组件上方（`return (` 之后不能放注释——非 JSX 元素会语法错误）
- [X] `settingsFoot.test.mjs` 三条「提问与目标」项改指 `GOAL`
- [X] **补既有缺口**：`goal_token_budget` 从未登记 → 补登记 + 加机械比对守卫
- [X] `goalCard.test.mjs` 「markdown 记号」断言改读 `settingsGoal.jsx`，保留长度门槛
- [X] 反向对照 6 方向全红（settingsFoot 3 处落盘 + 注入未登记字段；goalCard 字面 `**` / 反引号 / 去掉 App 接线）
- [X] `dom-check.mjs` 补 5 项（4 个数字输入 + 4 条文案 + 「渲染文本无字面 markdown 记号」）→ 25/25
- [X] 门禁 6/6、部署与线上复验通过
- [X] 提交 `refactor(ui): 设置页「提问与目标」分区从 App.jsx 抽出为 SettingsGoal`

## 待做

- [ ] **T005 `modes`（25 行 / 21 props）**——与 `agents` 完全同构，**先抽状态簇**
      （照 `useAgents.js` 的手法：8 state + 6 handler → `useModes.js`），别产出 21 props 的巨组件。
      注意事项：模式侧多了 `loadTemplate`（以某个模式为模板，不写界面状态）与 `refreshTools()`
      副作用；两者都要一起搬。
- [ ] T006 `tasks` / `catalog` / `storage` 三个小块（15 / 10 / 10 行）
- [ ] T007 头部按钮组 5 块 + `mcp` / `plugin` 空壳 2 块（各 ≤2 props）
- [ ] T008 `SettingsShell` 层（左栏导航 + 右栏头部 + 分区分发）

## 已完成

### T004 `agents` 状态簇（自 App.jsx 抽出，2026-10-15）
- [X] `useAgents.js::useAgents({ currentCwdRef, setPromptPreview })`；App.jsx 3989 → **3834 行**
- [X] 保真核对：158 行正文逐字相同（仅缩进/位置不同）
- [X] `toolPreview.test.mjs` 的作废口径守卫改为**按符号所在文件解析**（模式侧 App / 子代理侧 hook）
- [X] 反向对照 5 方向全部变红并各自点名；还原后绿
- [X] 四道静态检查全 0；门禁 6/6；dev 真实 DOM 40/40（子代理全流程含保存后作废预览）

### T003 `model`（模型分区，36 行 / 5 props）
- [X] `settingsModelPanel.jsx::SettingsModelPanel` 抽出；App.jsx 3999 → **3968 行**
- [X] 保真核对：JSX 正文 27 行逐字相同
- [X] 块前 JSX 注释转 `//` 行移组件上方
- [X] `settingsFoot.test.mjs` 的 `onEdit={openModelDialog}` 改指 `MODEL` + 补「App 必须渲染 <SettingsModelPanel」
- [X] **堵上一个真缺口**：模型分区两处落盘（`pickPurposeModel` / `clearPurposeBinding`）从来无断言；已补（含 onFail 回滚），`body()` 扩展认箭头写法
- [X] 反向对照 4 方向全红并各自点名（含「破坏真的落地了」自检）
- [X] `dom-check.mjs` 27 → **29 项**（三块结构 / 卡片渲染）→ dev 与线上各 29/29
- [X] 门禁 6/6、部署与线上复验通过

## 覆盖边界（不得当成「已验证」）

- `dom-check.mjs` 只做「打开设置页 + 读 DOM」；**点击开关 / 拖拽 / 上传等真实交互未被覆盖**。
- 搬迁不改变行为，因此本特性没有「新行为需要交互验证」的部分，
  但既有交互逻辑（如开关即时落盘）本身依旧只有契约测试把守。

## 假设

- 无人在场，未征询「重构优先级」；按「最大块优先」推进（收益/风险比最高，且最大块的
  props 数反而最少，风险更低）。
