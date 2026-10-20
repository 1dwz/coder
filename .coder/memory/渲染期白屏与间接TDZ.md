---
description: 渲染期白屏：跨函数的间接 TDZ（声明点在使用点之后），四道静态检查全放行
---
# 渲染期白屏：跨函数的间接 TDZ

## 适用条件

侧栏/面板「点一下就整页全黑、只有 F5 能恢复」时；或新增一个「在 render 里被立即调用」的
函数（局部函数、hook 返回值）时。**与静默失败是两回事**：这里是抛异常炸掉整棵树，界面上
什么都没有，控制台有一条 `ReferenceError`。

## 已实测的形态（2026-10-20，用户报「搜索会导致网页全黑，刷新才会恢复」）

`App.jsx` 的 render 尾部：

```
const visibleSessions = q ? userSessions.filter((s) => … wsDisplayName(s.cwd) …) : userSessions
…
const wsNameMap = disambiguateNames(…)      // 声明在搜索过滤之后
const wsLabelOf = (cwd) => { … }
```

`wsDisplayName` 的函数体读 `wsLabelOf` / `wsNameMap`，而
`Array.prototype.filter` 的**回调是立即执行的**（只有回调体本身延后到调用那一刻）。
于是搜索框输入第一个字符 → `q` 非空 → 进入 `filter` → `wsDisplayName` 读到尚未初始化的
`let/const` → `ReferenceError: Cannot access 'wsLabelOf' before initialization`
→ React 卸掉整棵树 → `#root` 变空 → **整个页面全黑**，只能 F5（state 已丢，重挂载才重建）。

**为什么四道静态检查全放行**（这是它值得单独记一条的原因）：

| 检查 | 为什么放过 |
|---|---|
| `check-undefined.mjs` | 只看「有没有声明」——`wsLabelOf` 确实声明了 |
| `check-tdz.mjs` | 只看**同一函数作用域内**的先引用后声明，且把「引用在函数体内」当作延迟执行（`const f = () => x; const x = 1` 是合法的）。本例引用在 `wsDisplayName` 体内、问题在**调用点**早于声明点 → 跨函数的间接 TDZ，它抓不到 |
| `check-imports.mjs` / `vite build` | 语法完全合法 |
| `npm test`（纯函数单测） | 单测不跑 render |

→ **只有真实浏览器会红**。所以静态侧补「声明点偏移 < 调用点偏移」的判据，浏览器侧补
「点开搜索框 + 输入一个字符后 `#root` 仍非空」的断言。

## 两条守卫（都做过反向对照）

| 层 | 位置 | 断言 | 反向对照实测 |
|---|---|---|---|
| 静态 | `frontend/src/wsName.test.mjs` | `wsLabelOf` / `wsNameMap` 的 `indexOf` 必须**小于**搜索过滤里 `wsDisplayName(s.cwd)` 的 `indexOf`；并断言 `wsDisplayName` 体内真的读 `wsLabelOf`（否则判据落在空处） | 把两块搬回搜索过滤之后 → 该条红并打印 `decl=123141 use=122230`；逐字节还原 → 14/14 绿 |
| 真实浏览器 | `frontend/scripts/dom-check.mjs` | 展开搜索框 → `Input.insertText` 输入 `e`、`o` → `#root > *` 数量始终 > 0；顺带断言受控组件值真的变成 `eo`、Esc 能收起 | 缺陷原貌下 FAIL 并打出 `before=1 after1=0`；还原后 86/86 绿 |

## 判据（下次写 render 里的派生量时先问）

- 这段代码在 **render 期间就会执行**吗？是的话，它读到的一切绑定都必须**已在上方初始化**。
  `.map` / `.filter` / `.some` / 解构默认值 / `useMemo` 的**回调体**都属「立即执行」。
- 别把「引用写在函数体内」当成安全：函数可能被**上方**的代码立即调用。
- 修顺序时顺带检查语义：把消歧集合从「过滤后的工作区」改回「全量工作区（pins ∪ 全部会话）」
  ——否则搜索时同名目录的显示名会从 `rust / coder` 塌回 `coder`，读数前后不一致。
