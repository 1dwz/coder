# 计划：设置页外壳拆分

**特性**：`specs/009-settings-shell-split/spec.md` | **任务**：同目录 `tasks.md`
**版本**：1.0.0 | **创建**：2026-10-15

## 技术上下文（已查证的事实）

| 事实 | 证据 |
|---|---|
| `App.jsx` 现 3999 行（拆分前 4107） | `(Get-Content frontend/src/App.jsx).Count` |
| 设置页整段 402 行、剥注释后需注入 112 个标识符 | `.coder/memory/前端视图拆分.md` 的实测勘察 |
| 段范围 15 个块（内容 10 + 头部按钮 5 + 空壳 2） | 同上，逐块给了行数与 props 数 |
| 前端契约测试靠 `readFileSync` 读**源码路径** | `goalCard.test.mjs` / `settingsFoot.test.mjs` 实测 |
| 搬迁会导致这类断言**静默变假绿** | 本轮实测（片段取空，靠长度门槛才报红） |
| `frontend/dist` 被 `RustEmbed` 编进二进制 | 内置规则「7x24服务器标准」的交付前验证段 |
| 部署链：`npm run build` → `build.ps1` → RoboTask 替换重启 | `.coder/rules/build-test.md` |
| browser MCP 整条失效 | 本轮两次实测（`require is not defined` / 子服务端口 7711 无监听） |

**前端文件不必逐个注册**：`check-imports.mjs` 只要求 `src/*.test.mjs` 与 `src/*.e2e.mjs`
登记进 `package.json` 的两条测试链；普通 `.jsx` / `.js` 模块无需登记（实测：本轮新增
`settingsGoal.jsx` 未登记任何清单，四道静态检查全 0）。

## 结构决策

**每块一个文件，props 用宿主原名**。不做 `SettingsShell` 层直到内容块搬完——
理由是内容块的 props 才是大头（112 个），先把它们变成有名字的块，
壳层剩下的（导航项 / 徽标 / 标题 / 分发）自然收敛为小 props。

**每块独立提交**：单文件新增 + 宿主替换 + 守卫改指，一条 `git revert` 即可回退。

## 数据与契约

- 无数据库、无接口、无字段变更。唯一「契约」是前端文案与 DOM 结构：
  由 `dom-check.mjs`（渲染侧）与各 `*.test.mjs`（源码侧）双重把守。
- 落盘契约不变：`putSettingsNow` 仍是唯一的「改了就落盘」入口
  （其登记表由 `settingsFoot.test.mjs` 的机械比对守卫）。

## 测试策略

| 层 | 手段 | 覆盖 |
|---|---|---|
| 源码侧 | 各 `*.test.mjs` 读源码断言 | 文案、判据、组件接线 |
| 契约侧 | `settingsFoot.test.mjs` 机械比对 | 「清单 vs 实际」的漏登记 |
| 渲染侧 | `dom-check.mjs`（CDP 直连 Chrome） | 元素计数、渲染后 `innerText`、零页面异常 |
| 全量 | `check.ps1` 6 项 | 含 Rust 侧不受影响 |
| 部署 | 哈希相等 + 进程 StartTime + `/api/health` | 线上确为新构建 |

**新增/修改断言一律做反向对照**（改坏 → 红 → 还原），记录在 `tasks.md` 与提交信息里。

## 宪法检查

| 条款 | 结论 | 说明 |
|---|---|---|
| I. 代码与实测是唯一事实源 | 符合 | 勘察数据均来自 `App.jsx` 实测行数与 props 计数 |
| II. 判据唯一 | 符合 | 落盘唯一入口 `putSettingsNow`；形状校验唯一实现 `nameShapeError`（本轮未动） |
| III. 长期存活的资源必须有界 | 不适用 | 纯前端结构重构，无新增长期资源 |
| IV. 破坏性改动先确认回滚 | 符合 | 无破坏性改动；每块独立提交，`git revert` 即回滚 |
| V. 门禁改动必做反向对照 | 符合 | 本轮 6 个方向全部实测变红后还原 |
| VI. 改动完整性 | 符合 | 影响面逐项清点：新模块 / 宿主 / 死导入 / 静态守卫 / DOM 断言 / 记忆文档 |
| VII. 验证分级如实标注 | 符合 | `spec.md` A1–A6 附命令，交互未覆盖写在「覆盖边界」 |

无违背项，不需要 Complexity Tracking。

## 风险与缓解

| 风险 | 缓解 |
|---|---|
| 守卫改指后成永真（片段取空） | 保留长度门槛 + 反向对照；`goalCard` 已有先例 |
| 手写清单漏登记 | 机械比对守卫（`settingsFoot.test.mjs`），本轮已建 |
| 注释位置导致语法错误 | 块前注释转 `//` 移至组件上方（`settingsGoal.jsx` 样板） |
| 构建期会话中断（看门狗重启） | 用 `run_background`；重启后读 `build-rN.log` 尾部与产物时间核对 |
