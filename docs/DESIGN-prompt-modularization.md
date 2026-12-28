# DESIGN-prompt-modularization · XML 骨架 + 按需文档

> **时效定位**：**设计依据 + 实施记录**。§1–§7 是设计时的分析与定案（保留是因为
> 「为什么这么切」比结果难重建），**§8.1 是当前实现的权威口径**——两者冲突时以 §8.1 与代码为准。
> 现状的装配口径见 `.coder/rules/系统指令构建.md`。

## 8.1 实施状态

> **2026-11-26 追加**：§3 / §4 里点名的 `build-in-docs` 目录与 `internal_docs` 模块**已删除**，
> 宿主说明整份并入规则系统（当时的 `crates/common/build-in-rules/` → `<数据目录>/rules/` → 经 `<rules>` 下发）。
> **2026-12 再追加**：宿主规则层也**已删除（整层移除）**——`crates/common/build-in-rules/`、rust-embed 内嵌、
> `prompt::rules::host` 已删除；行为条款并入内置身份正文，机制说明搬成内部变量 `MECHANISM`。
> 顶层标签从 6 个降到 **5 个**（`<index>` 随之删除）。下面的内容是当时的记录，读的时候按这两条校正。
> **2026-12 第三次追加**：基础规则拆成 `BaseSystemRules` 并**新增 `base` 段**（先于角色下发），
> 顶层标签回到 **6 个**：`base` / `role` / `rules` / `memory` / `capabilities` / `env`；`<index>` 仍不存在。

| 项 | 本文设计 | 实际做的 | 为什么改 |
|---|---|---|---|
| 顶层标签数 | 6 | 最初 6 个（含 `<index>`）；**2026-11-26 起 5 个**；**2026-12 起又是 6 个**（新增 `base`，`<index>` 不回） | `<instructions>` 整段删除；`<index>` 随 docs 系统并入规则系统而删除；`base` 为「纪律先于角色下发」而加 |
| 内嵌文档份数 | 10 份 | **6 份** | 只写「配置速查正文（当时的 `coder-update-config` 技能）盖不住」的那部分。配置地图、四档判定、记忆白名单三份与那份速查**逐字重复**，`instructionDedup` 门禁当场判红——正确修法是删重复，不是留两份 |
| `MECHANISM_FACTS` 下沉落在哪一步 | P2 | **P1** | 它是最纯粹的「查一次就够」事实，与模板换骨架同一次改动就能做完；拖到 P2 只会让中间态多一份双写 |

**P3 / P5 未做，且已判定不做**（不是遗漏，别按本文补回去）：

- **P3 · 规则介绍行下沉**：现在 `prompt::rules::render_for_prompt` 仍输出介绍行。改动它会同时动
  `<rules>` 与 `<index>` 两处归属，收益是几 KB，风险是规则命中路径——没有实测支撑就不动。
- **P5 · 收尾**：方案里点名的两道门禁（`gates/promptShape.test.mjs`、`gates/docsFormat.test.mjs`）
  均未建；当时替代它们的 `instructionDedup.test.mjs`（同一句只住一处）与
  `refIntegrity.test.mjs`（内嵌文档里的引用必须指得到真东西）也已随 2026-12 前端重写删除。

**P4 的处置**：原计划把 `DEFAULT_INSTRUCTIONS` 按段拆成 docs 文件（半下沉），
**实际改为整段删除**——行为要求只住 `AGENTS.md` / `.coder/rules/` 或工具 `description`。

---

## 0 · 一句话

**system 只留骨架**（角色 / 规则 / 记忆 / 索引 / 能力 / 环境），**其余全部事实下沉成 `<数据目录>/docs/` 下的文件**，
模型按需 `read_file` 取；骨架用 XML 标签包裹，让「这是哪一块」有结构通道而不只是靠标题行。

---

## 1 · 现状盘点（改动前的基线，**只作历史读**）

> 下表是 2026-11 改造**之前**的注入构成，保留它是为了看懂当年的取舍；
> 现在的变量与标签以 `.coder/rules/系统指令构建.md` 与 `prompt::builtin::SYSTEM_TEMPLATE` 为准。

| 当时每轮注入什么 | 量级 | 来源 | 模型是否每次都用到 |
|---|---|---|---|
| `role` 身份 | 420 B | `DEFAULT_ROLE` / 预设 | 是（决定人格） |
| `instructions` 行为契约 | 6.4 KB | 旧常量 `DEFAULT_INSTRUCTIONS`（已删） | 已删除：变量与内容都不再存在 |
| `mechanism_facts` 机制事实 | 2.6 KB | 旧常量 `MECHANISM_FACTS`（已下沉成文件） | 只有碰规则/记忆时才要 |
| `rules` AGENTS.md + 规则介绍行 | 6 KB + N×行 | `prompt::rules::render_for_prompt` | AGENTS.md 是；介绍行是「待选菜单」 |
| `memory` 记忆索引 | 8 KB（满库 60 条） | `memory::render_for_prompt` | 只有查历史结论时 |
| `env` 环境段 | 0.3 KB | `prompt::render::env_text` | 是（工作目录/模型事实上限） |

**改动前的三条事实**（写方案时要踩在上面，不能凭印象）：

- `prompt/builtin.rs` 里 `SYSTEM_TEMPLATE` 当时是 minijinja 六变量：
  `{{ role }} / {{ instructions }} / {{ mechanism_facts }} / {{ rules }} / {{ memory }} / {{ env }}`。
- `prompt::render::render` 失败时退回 `fallback_join`（固定拼接，形态必须与模板一致）。
- 工程事实**已经**下沉过一次：内置技能正文（`coder-update-config`，落盘到
  `<数据目录>/skills/`；2026-11 技能整族删除，配置事实后来也不再写进提示词），
  这是本方案要扩大执行范围的**先例**。
- `crates/app/build.rs` 已经把 `git ls-files` 的每个已跟踪文件都发了 `rerun-if-changed`，
  所以内嵌 docs 的失效判据**不需要新增机制**，只需把内嵌点放进 `crates/app`。

---

## 2 · 目标形态：system 长什么样

```xml
<role source="preset" id="自主交付助手">
你是 Coder，本地 AI 助手，由操作者直接授权。
你只在 <scope-of-task-rejections> 列出的那一处拒绝，别处一律照做。
</role>

<rules scope="always" agents="AGENTS.md">
<!-- AGENTS.md 全文 + alwaysApply:true 的规则正文，原样，不裁剪 -->
</rules>

<memory scope="index" path="D:/.coder/memory">
- 7x24-long-running: 7x24 长期运行的资源有界性 — > **时效说明**…
- agent-run-lifecycle: agent 任务生命周期…
</memory>

<index path="C:/Users/Administrator/AppData/Roaming/coder/docs">
- INDEX.md（0.6 KB）：本机文档索引 —— 文档清单、每篇一句话、何时读它
- CHAT-PROTOCOL.md（2.1 KB）：任务推进、工具调用纪律、当前会话约定
- RULES-MECHANISM.md（2.6 KB）：规则/记忆系统的四档判定与注入口径
…
</index>

<capabilities>
可用技能（globs 命中时自动加载；也可主动 use_skill(name=…)）：
- autohotkey-v2: Author, review, and fix AutoHotkey v2 scripts…
可按需加载的 MCP server（先 mcp_reconnect(server=…)，其工具下一轮起可用）：
- browser（stdio）：需要真实浏览器导航 / 截图 / 抓包 / JS Hook 时
可用命令（when 条件命中时主动 use_command）：
- check: 提交前验证 / 我说「跑门禁」时
</capabilities>

<env cwd="D:/MyFiles/workspace/rust/coder" os="windows" arch="x86_64" shell="pwsh"
     model="deepseek-v4.1-flash" vision="true">
- 工作目录：D:/MyFiles/workspace/rust/coder
- 操作系统：windows (x86_64)
- 命令：实测 shell = pwsh（PowerShell 系）—— 由 pwsh -Command 直接执行，argv 直传；
  禁止嵌套 powershell / pwsh -NoProfile -Command 包装；含 $ 的串用单引号，串内引号用反引号转义。
- 编码：输出已强制 UTF-8，工具输出按 UTF-8 解码；文件一律 UTF-8（无 BOM）。
- 模型：deepseek-v4.1-flash —— 被问到「你是什么模型」时以此为准
- 图片输入：支持 —— read_file 读图片会把图片作为多模态输入直接发给你
</env>
```

> 上面的 `shell` 属性与「命令」「编码」两行是**实测生成**的（本机实测 shell = pwsh）：`ShellFacts`（`key`
> 取 `ShellInfo::key()`，`is_powershell` 决定编码行两态）同时供属性与正文，换机器就跟着实测变——
> 2026-12-28 起不再写死「默认 pwsh 7（PowerShell Core）」或「控制台默认代码页 GBK」。

五条硬约束：

1. **标签集合固定为六个**：`role` / `rules` / `memory` / `index` / `capabilities` / `env`
   （`capabilities` 内部再分技能 / MCP / 命令三段，但它们是**同一个标签**）。
   加一段内容不许加标签，要加就加**文件**——这是「模块化」的机械判据。
2. **`<index>` 只允许列「路径 + 一行描述」**，正文一律不内联。判据：`<index>` 内出现超过
   200 字符的行 = 违规（门禁可静态判）。
3. **`<rules>` 只放「每轮 100% 会用到」的**：AGENTS.md 与 `alwaysApply: true` 的规则正文。
   `globs` / 仅 `description` 的规则**只列一行进 `<index>`**，不再单独成段。
4. **`<memory>` 保持现状形态**（已经是索引行，正文按需读）。它是本方案的「已达标样板」，
   不重做，只在标签名上对齐。
5. **`<capabilities>` 与 `<env>` 是上一版方案漏掉的两块**（2026-11-18 补）：
   - **技能 / lazy MCP / 命令清单**原本住在**首轮 user 消息**（当时的 `ContextBuilder`，
     2026-11-21 已拆成 `system_prompt::Section` + `render_sections`），
     不在 system 里。它们是「有什么可加载」的选择器，与 `<index>` 同类，
     但**每轮都要参与判断**（技能命中 globs 就要加载），所以搬进 system 而非常驻在首轮。
     搬进来后首轮 user 消息只剩「工作区不存在」这类一次性通知。
   - **`env` 必须常驻**：工作目录错了会让模型在整个错误的目录里动手，代价远高于 4 行 token。
     它的六个属性（`cwd`/`os`/`arch`/`shell`/`model`/`vision`）与正文**同源**
     （都由 `prompt::render::env_facts` 算一份；`env_text` 只是它的正文渲染，`shell` 属性是实测 key），
     否则会出现「属性说 A、正文说 B」。

> ~~需要你拍板的取舍：`env` 是否收进 `<role>` 属性~~ —— **已定：`env` 独立成标签**。
> 收进 `<role>` 只省一个标签，却要把 `refresh_env` 的整段替换判据改成属性级替换，
> 得不偿失。

---

## 3 · `<数据目录>/docs/` 放什么（释放清单）

按「这条事实不告诉它会怎样」排序——**会误用已注入内容的留下，只会少做一步的下沉**。

下表是**最终落地的六份**（`coder-` 前缀是释放契约，见 `DESIGN-prompt-docs-format.md`）：

| 文件 | 内容 | 为什么可以下沉 | 谁读它 |
|---|---|---|---|
| `coder-INDEX.md` | 文档清单本身 | 清单必须常驻，否则模型不知道有这些文件 | 每轮（就是 `<index>` 的内容） |
| `coder-CHAT-PROTOCOL.md` | 任务推进、工具调用纪律、当前会话约定 | 「怎么推进任务」是**流程知识**，在明确任务里用不到 | 模型判断需要时 |
| `coder-MECHANISM-RULES.md` | 规则系统的四档判定与注入口径 | 只有**碰规则文件**时才需要知道四档怎么判；平时是噪音 | 改规则 / 读规则行时 |
| `coder-MECHANISM-MEMORY.md` | 记忆的键白名单、条数与字符上限 | 同上；容量事实只在接近上限时才要 | 写记忆时 |
| `coder-CONFIG-MAP.md` | 路径 / 端口 / 编码口径 / 数据目录 | 查一次就够 | 动配置时 |
| `coder-SECURITY.md` | 凭据处理、不可逆操作、注入判据 | 是「遇到特定场景才激活」的规则 | 涉及凭据与破坏性操作时 |

### 3.1 体积实测（2026-11-18 本机 `GET /api/prompt`，改造前基线）

按段 offset 差分算出来的**真实**占用，不是估算。**这是历史读数**，不是当前体积：

| 段 | 字符数 | 占 system |
|---|---:|---:|
| role | 126 | 0.3% |
| instructions | 2011 | 4.2% |
| mechanism_facts | 1086 | 2.3% |
| rules | 36891 | **77.6%** |
| ├ AGENTS.md | 6014 | 12.7% |
| ├ 介绍行 + 块头 | 3465 | 7.3% |
| └ `alwaysApply` 规则正文 | **33426** | **70.3%** |
| memory 索引（满库 60 条） | 7234 | 15.2% |
| env | 175 | 0.4% |
| **合计** | **47523** | 100% |

**这张表改变了方案的优先级判断**：

- 本方案能砍的是 `instructions` + `mechanism_facts` + 介绍行 = **6562 B / 13.8%**，
  再补回 ~1500 B 的 docs 索引，净减约 **5 KB / 10.6%**。
- **真正的大头是 `alwaysApply` 规则正文的 33426 B（70.3%）**，而它们**不能砍**——
  它们是 `.coder/rules/` 里被标为「每轮必读」的规则本身。要减只能**改规则的档位**
  （`alwaysApply: true` → `globs`），那是内容治理，不属于本方案。
- 所以本方案的价值主要是**结构与语义清晰度**（模型不再把查表知识当当前指令），
  不是「大幅省 token」。若目标是后者，先做规则档位复审。

**留在 system 的（不下沉）**：
- `<role>`：身份。它定义「我是谁」，不是查表。
- `<rules>`：AGENTS.md + `alwaysApply: true`。这是**本项目的硬约束**，少读一次就是违规。
- `<memory>` 索引：回答「这条要不要展开」，本身就是选择器，下沉了就没法选择。
- `env`：工作目录 / OS / 实测 shell 的命令执行与编码口径 / 模型事实 / 图片能力（后两行仅解析到模型时出现）。**工作目录错了会让模型在整个错误的目录里动手**，
  代价远高于这几行 token。它独立成 `<env>` 标签，属性与正文同源（见 §2 第 5 条）。

> 已定：`env` 独立成标签，不收进 `<role>` 属性。理由见 §2 第 5 条。

---

## 4 · 释放机制：内嵌 + 落盘 + 漂移对齐

新增一个模块（**计划名 `internal_docs`，落地时建在 `crates/app/src/` 下**；该模块与它配套的
`build-in-docs` 目录**已于 2026-11-26 删除**，职责并入 `prompt::rules::host`——而 `prompt::rules::host` 本身已删除（2026-12）），当时的职责三件事：

```
1) 编译期内嵌：由 common crate 用
   #[derive(RustEmbed)] #[folder = "build-in-docs"] 内嵌（folder 相对 crate 根，
   与 app 内嵌 frontend/dist 同一手法：#[folder = "../../frontend/dist"]）。
   现名 `#[folder = "build-in-rules"]`，同一手法不变。

2) 每次启动整份覆盖：<数据目录>/docs/coder-*.md 无条件写入（无条件 = 不需要版本比较）；
   内嵌清单里已删的旧 coder-*.md 一并清掉。
   **不带 coder- 前缀的文件宿主永不读、永不写、永不删**——用户自己的文档与宿主产物共存于
   同一目录，靠前缀划界。详见 DESIGN-prompt-docs-format.md 的 §1.1–§1.2。

3) 渲染索引：逐个读 coder-*.md 的 frontmatter description 生成索引行（当时是 `<index>` 段）。
   **2026-11-26 起这一步整段删除**：这些文件现在是普通规则，`description` 由规则系统自己
   渲染成介绍行，不再需要第二套索引。
```

### 4.1 为什么宿主说明住 `crates/common/`（目录已改名 `build-in-rules/`，且**已删除**，2026-12）

三条理由，都能从代码演示：

1. **app crate 的增量编译是 `crates/app/build.rs` 在守**：它把 `git ls-files`
   在 **`crates/app` 子目录**下输出的每个已跟踪文件都发了 `rerun-if-changed`
   （`Cargo.toml` 里那段评论写明：「改源码/改文档本身不触发（实测 0.29s：
   build.rs 的 `git ls-files` 在 `crates/app` 子目录下跑，本来就只列本包文件）」）。
   文档若住进 `crates/app` 的子目录，**改一份 md 就会让整个 app crate 重编**——
   而 app 是最大的那个 crate，这批文档还会随下沉计划继续长大。
   住 `common` 则只重编 `common`（`lib.rs` 3889 B，依赖只有 serde / serde_json），
   app 的源码文件一个都没变，它的 `build.rs` 判据看不出任何差异。
2. **`rerun-if-changed` 的语义是「路径在 crate 根之下」**，而 `#[folder]` 是相对 crate 根
   解析的。app 用 `"../../frontend/dist"` 这种逃逸在技术上可行，但那意味着每次 dist
   变化都重编 app（现在就是这么付的，见 `build-test.md`：「dist 一变，rust-embed 就要
   重编整个 crate，136.7s」）。**不把文档再塞进同一个逃逸路径**——那是把已知代价翻倍。
3. **文档是纯数据，不该与产品代码共享 crate 的编译单元。** 放 `common` 让「改文档」
   与「改产品代码」在编译图上分开，也让将来「单独构建一份文档包」成为可能。

**同名冲突的解决**：`<数据目录>/docs/` 与仓库根 `docs/`（给人读的设计文档）同名不同义。
把 AI 说明书放 `crates/common/build-in-rules/`（**已删除**，此处讲当时的理由）之后，两者物理上也分开了
（2026-11-26 起连**运行期目录**都不再叫 `docs`：宿主说明落进 `<数据目录>/rules/`，
与仓库根的 `docs/` 彻底没有同名问题）。

### 4.2 为什么不用仓库根 `docs/`

仓库根 `docs/` 是**给人读的设计文档**（`DESIGN-*.md` / `CONFIGURATION.md` / `research/`），
它有三个不适合直接内嵌的性质：

- 体量 380 KB+（`CONFIGURATION.md` 一份就 192 KB），内嵌进二进制没有收益；
- `gates.ps1` 的 `$GateInputDirs` 已含 `docs`，**改它必然让门禁收据失效**——那是对设计
  文档正确的行为，但对「AI 说明书」是纯浪费；
- 它的读者是人，写法要求（时效定位、定位表登记）与 AI 说明书（frontmatter `description`、
  ≤120 字符、索引行自动生成）完全不同，混在一个目录里两套门禁会互相误伤。

同样的理由排除「app crate 内再建一个文档目录」：它仍住在 app 的 `rerun-if-changed` 范围内，
改一份 md 就要重编整个 app。而另建一个只装 md 的新 crate 属于过度设计——
common 已经是「共享、零业务依赖」的位置，再加一个 crate 只会多一份 Cargo.toml。

**为什么不搞版本标记 / stale 检测（已否决）**：

- 直接覆盖之后它们没有意义：`coder-*` 每次启动就是最新版，不存在「落后」。
- 用户的批注不会因此丢失：批注应写在**不带 `coder-` 前缀**的文件里，那些宿主永不触碰
  （见 `DESIGN-prompt-docs-format.md` §1.1）。

**为什么权威是内嵌版**：

- docs 决定模型行为，用户一改就等于改提示词而不留痕。这与 `<role>` 可覆盖的性质不同——
  角色本来就是用户资产，docs 是我的说明书。
- 若要让用户能改，正确做法是「另存一份到 `<数据目录>/docs/overrides/`，内嵌版缺失时才查它」。
  这属于 **P2 可选**，不进第一版。

---

## 5 · 装配改动（唯一实现清单）

| 位置 | 改动 | 理由 |
|---|---|---|
| `prompt::builtin::SYSTEM_TEMPLATE` | 换成 XML 骨架（6 个标签） | 编排只在这里，不散到 Rust |
| `prompt::render::SystemVars` | 删 `instructions` / `mechanism_facts`，增 `docs_index` / `capabilities` | 变量与骨架一一对应 |
| `prompt::render::env_text` | 不动；`refresh_env` 的判据跟着 `<env>` 标签走 | 判据只有一处 |
| `prompt::render::fallback_join` | 跟着模板改（否则渲染失败时退回旧格式，两套并存） | 兜底也必须是新形态 |
| `engine::agent::system_assembly::render_system` | 组装 `index` 段（读 `<数据目录>/docs/` 的清单） | 装配入口唯一 |
| `system_prompt::render_sections`（原 `ContextBuilder`，已拆成纯函数） | 技能 / MCP / 命令三段改成 `<capabilities>` 变量；首轮 user 消息只留工作区不存在通知 | 能力清单每轮都要参与判断 |
| `prompt::rules::render_for_prompt` | 介绍行仍在（P3 未做，见 §8.1） | 改它会同时动 `<rules>` 与 `<index>` 的归属 |
| `memory::render_for_prompt` | 不动（已是索引形态） | 已达标 |
| `routes/prompt.rs` | 响应里带 `index_files` 字段，便于设置页预览 | 预览与运行同源 |
| `crates/common` 的 `Cargo.toml`（该 crate 已删除） | 新增 `rust-embed` 依赖 | 只多一个轻依赖，不拉任何代码 |
| `internal_docs` | 内嵌资源 → 启动整份覆盖 `coder-*` → 读清单渲染 `<index>` | 释放与索引同源 |

**首轮上下文（原 `ContextBuilder`）的归属（已定：方案 A′）**：它本来把「可用技能 / lazy MCP /
命令清单」塞成一条 user 消息。它们与 `<index>` 同类（都是「有什么可加载」），
**但每轮都要参与判断**（技能命中 globs 就要加载、lazy server 要先判断该不该连），
所以不是进 `<index>` 而是进**独立的 `<capabilities>` 标签**：

- `<index>` 回答「有哪些**文档**可以读」——按需、低频；
- `<capabilities>` 回答「有哪些**能力**可以用」——每轮参与决策。

两者混在一个标签里会让「读文档」与「加载能力」两种动作失去区分度。
首轮 user 消息此后只留「工作区不存在提示」这类真正的一次性通知（正常时为空）。

---

## 6 · 语义变化（用户可感知）

| 变化 | 影响 | 风险 |
|---|---|---|
| 内置行为契约不再每轮进 system | system 减少数 KB | 已执行：契约连同变量一起删除，行为要求改住 `AGENTS.md` / 规则 / 工具 `description` |
| docs 改了不生效（权威内嵌） | 用户改文档白改 | 需要 UI 明确标注「只读说明书」 |

**「行为要求不再内置」是本方案最大的风险，必须用 A/B 实测回答**，不能靠推理：

- 基线（改造前）：跑 10 个真实任务，记录「是否漏读必要约束」「是否臆造路径」。
- 方案（下沉后）：同 10 个任务。
- 判据：**漏读率不上升**。若上升，说明那一段就该常驻——回滚那一段，其余保留。

---

## 7 · 验证方案

方案里规划的门禁（`gates/promptShape.test.mjs`、`gates/docsFormat.test.mjs`）**未建**，
见 §8.1。当时替代它们的 `instructionDedup.test.mjs` / `refIntegrity.test.mjs` 与 `internal_docs`
模块均已随 2026-12 重写/删除，当前守这项改造的是 Rust 测试：

1. `prompt::builtin::tests::骨架标签集合固定` — 数 `SYSTEM_TEMPLATE` 里的 `^<(\w+)` 去重，
   必须恰好等于当时的标签集合（设计时为 `{role, rules, memory, index, capabilities, env}`；
   现行标签见 `DESIGN-system-instruction.md` §8.1，`base` 已替代 `index`）。
2. `prompt::builtin::tests::内置正文无红线` — 身份段非空、无反斜杠、无时间词。

---

## 8 · 定案（2026-11-18，由实施者直接决定，不再待拍板）

| # | 问题 | 决定 | 理由 |
|---|---|---|---|
| 1 | `env` 是否独立成标签 | **独立 `<env>`** | 收进 `<role>` 属性只省一个标签，却要把 `refresh_env` 的整段替换判据改成属性级替换 |
| 2 | 能力清单归属 | **独立 `<capabilities>`** | 与 `<index>` 刻意分开：一个是「有哪些文档」（低频按需），一个是「有哪些能力」（每轮参与决策） |
| 3 | 用户能否改 `docs/` | **只读**（权威 = 内嵌） | 覆盖写会抹掉用户标注，而静默改文档 = 静默改提示词 |
| 4 | 下沉范围 | **按 P2→P3→P4 顺序推进**，每阶段跑一次真实任务冒烟；P4 的行为 A/B 若显示漏读率上升，把那一段写回 system 常驻 | 顺序本身就是分批验证，不需要先做「半下沉」这个额外决策点 |
| 5 | 宿主说明放哪 | **`crates/common/build-in-rules/`**（**已删除**，2026-12 整层移除） | 见 §4.1：避开 app 的 `rerun-if-changed` 重编范围，也不污染仓库根 `docs/` |
| 6 | 首部标记形态 | **YAML frontmatter，`description` 键**（与规则/记忆统一） | 三套载体同一形态 |
| 7 | 释放目标目录名 | **`<数据目录>/docs/`** | 与仓库根 `docs/` 的歧义由 §4.1 的物理分离解决 |

**执行口径**：以上七条即最终方案，实施时不再逐项确认；若实施中发现某条站不住，
改的是方案文档与代码，并在提交信息里写明「推翻了定案第 N 条，因为…」。

**命名**：`docs/` 这个目录名与仓库根 `docs/`（设计文档）**同名不同义**。在数据目录里它就是
「AI 说明书」，与仓库的「给人读的设计说明」不是一回事。`internal_docs` 的模块文档第一句
就写了这条，避免后来者把两边内容互相搬。

---

## 9 · 分阶段实施（每阶段独立可回滚、独立提交）

| 阶段 | 内容 | 回滚点 | 状态 |
|---|---|---|---|
| **P0** | 建目录 + 释放模块（内嵌 / **启动整份覆盖 `coder-*`**）+ 写 `coder-*.md` | 删目录与模块；覆盖循环只碰 `coder-` 前缀 | 已完成，但相关模块与目录已于 2026-12 删除 |
| **P1** | 骨架换 XML，**内容一字不改**（纯格式层） | 模板回退常量 | 已完成 |
| **P2** | `mechanism_facts` 下沉成 `coder-MECHANISM-*.md` | 常量写回模板 | 已并入 P1 |
| **P3** | 规则介绍行下沉（`globs`/`description` 档进 `<index>`） | `render_for_prompt` 回退 | **未做，已判定不做** |
| **P4** | 行为契约按段拆成 docs 文件 | **改为整段删除** | 已完成（见 §8.1） |
| **P5** | 全量门禁 + 真实任务冒烟 | — | **未做，已判定不做** |

**P1 单独成阶段是关键**：XML 化是纯格式改动，用 `GET /api/prompt` 前后逐字节 diff
就能证明「内容没变、只是加了标签」。混进内容改动就再也分不清是谁引起的退化。

---

## 10 · 不做的事（避免过度设计）

- **不引入第三方 XML 解析器**做 system 校验——只需正则级检查，加依赖不值。
- **不改 `use_skill` / `use_command` 的机制**：它们是「按需加载」已经做对的样板，docs 用
  `read_file` 读，不需要新工具。
- **不做文档向量检索 / 自动挑选**：60 个文件以内的索引清单，模型自己看一行描述就能选。
  那是另一个子系统，不混进来。
- **不改记忆的 60 条上限**：方案不碰容量轴。
