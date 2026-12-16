# 规则与记忆的注入提取口径（实测对照表）

> **方案稿（2026-11-18）** 本文回答「一次请求里，规则与记忆各自有哪些字段、哪几种情况会
> 进 system、哪几种只进一行、哪几种完全不出现」。所有结论都来自读源码，不是推断。
> 权威实现：`crates/app/src/prompt/rules/mod.rs`、`crates/app/src/prompt/memory.rs`、
> `crates/app/src/platform/frontmatter.rs`。
>
> **时效定位**：§1 / §2 的提取与渲染口径是现状描述；§3 / §4 是当时的方案记录——
> 里面的 `<index>` 标签与「宿主自带规则层」（`<数据目录>/rules/coder-*.md`）**都已删除**，
> 读 §3 / §4 时按这两条校正（现状口径见 `.coder/rules/系统指令构建.md`）。

---

## 1 · 规则（`.coder/rules/*.md` 与 `AGENTS.md`）

### 1.1 从文件里提哪几个字段

`prompt::rules::read_rule` 只读 **4 个 frontmatter 键**，其余**静默忽略**：

| 键 | 取法 | 缺省 | 落在哪 |
|---|---|---|---|
| `name` | `frontmatter::value(head, "name")`，trim 后非空才用 | 文件名去扩展名 | 介绍行的名字、正文小节标题 |
| `description` | 同上，**截断到 120 字符**（`MAX_RULE_DESC_CHARS`） | 正文首个非空行（也截 120） | 介绍行 |
| `globs` | 逗号分隔，去两端空白与引号，也接受 `[a, b]` 中括号形态 | 空 | 决定档位 + 介绍行里显示 |
| `alwaysApply` | 只认字面量 `true`（大小写不敏感） | `false` | 决定档位 |

**正文 = frontmatter 之后的部分**（`frontmatter::split` 的 `body`），**逐字、不截断、无长度上限**。

**`AGENTS.md` 是特例**：`always_full = true`，**不解析 frontmatter**，整份文件就是正文，
`name` 恒为 `"AGENTS.md"`、`description` 空、`globs` 空、`always_apply = true`。

**编码**：走 `encoding::decode_file_bytes`（GBK / UTF-16 都正确转码），**含 NUL 的二进制直接跳过**
（`text::looks_binary`）并 warn。

### 1.2 四档判定（`Rule::apply`，按顺序短路）

```text
alwaysApply == true          → Always       每轮注入正文
globs 非空                    → Glob         本轮上下文命中时注入正文
description 非空              → Description  只注入一行摘要，正文按需 read_file
三者都没有                    → Manual       只注入一行，且标注「需显式提及」
```

**「本轮上下文命中」的唯一判据**：`platform::db::tool_touched_paths` —— 本会话内
`read_file` / `write_file` / `edit_file` 的 `path` 参数，经 `prompt::rules::rel_path` 归一成
**相对工作区、正斜杠**后，用 `glob::matches` 逐个比。**没有「编辑器当前标签页」这一维。**

### 1.3 每次渲染实际拼出什么（`render_for_prompt`）

顺序固定，四段：

```text
1) AGENTS.md 正文（整份，无标题包裹）
2) ## 全局规则
   一行说明 + 每条规则的介绍行：
   - 名字: 描述（档位中文；globs: …；来源路径）
   然后：本轮 wants_body 的那些，逐个
   ### 规则名
   <正文>
3) ## 工作区规则
   同上形态（排除 AGENTS.md，它已在 1）
4) trim_end()
```

介绍行里的「来源路径」是 `rel_source(&r.source)`，档位中文由 `apply_label_cn` 给出：
`恒生效` / `按文件匹配` / `按需读取` / `需显式提及`。

**这条路径是 `read_file` 的入参，所以它必须读得到**：工作区内的规则给相对 cwd 的形态
（`.coder/rules/<名>.md`、子目录规则给绝对路径），`<数据目录>/rules/` 的全局层给**绝对路径**
——它不在工作区里，写成 `rules/<名>.md` 会被按 cwd 解析到别处（2026-12 实测 `os error 3`）。
护栏：`prompt::rules::tests::规则介绍行给出的路径必须能真的读到文件`。

所以一条规则的**四档在提示词里的可见差异**是：

| 档位 | 介绍行 | 正文 |
|---|---|---|
| Always | 恒生效 | ✅ 每轮都有 |
| Glob（命中） | 按文件匹配 | ✅ 有 |
| Glob（未命中） | 按文件匹配 | ❌ 没有 |
| Description | 按需读取 | ❌ 没有 |
| Manual | 需显式提及 | ❌ 没有 |

### 1.4 层叠与上限

- **层**：`AGENTS.md`（工作区根）→ 全局 `<数据目录>/rules/` → 工作区 `<工作区>/.coder/rules/`。
- **同名覆盖**：后读到的层**替换**低层那条（位置留在原处，不追加），日志写「同名规则覆盖低层那份」。
- **条数与正文长度都不设上限**（旧的 `MAX_RULE_COUNT = 50` 已于 2026-12 删除）。
- **递归深度** `MAX_RULE_DEPTH = 4`；只认 `.md`；跳过 `.` 开头的隐藏项。

---

## 2 · 记忆（`.coder/memory/*.md` 与 `<数据目录>/memory/*.md`）

### 2.1 从文件里提哪几个字段

`memory::read_item` 只读 **3 个 frontmatter 键**，其余静默忽略：

| 键 | 取法 | 缺省 | 截断 | 落在哪 |
|---|---|---|---|---|
| `name` | `frontmatter::value(head, "name")` | 文件名去扩展名 | 80 字符 | 索引行的名称 |
| `description` | 同上 | **正文首个非空行**（`first_line`，**不剥 markdown**，所以 `# 标题` 会带井号进索引） | 120 字符 | 索引行的简介 |
| `summary` | 同上 | **正文首个非空段**（`first_paragraph`：跳过空行与 `#` 开头的标题行，拼到下个空行为止） | 80 字符 | 索引行的摘要 |

**正文永不进 system**——只 extract 上面三个字段。正文必须 `read_file` 读。

**收录范围**：只收**顶层** `.md` / `.txt`，跳过子目录与 `.` 开头的文件。

**编码 / 二进制**：同规则，走 `decode_file_bytes`，含 NUL 跳过并 warn。

### 2.2 每层实际拼出什么（`render_for_prompt`）

记忆索引与规则清单同一形态：一句导语 + 一行一份 `- 文件名（体积）：什么时候读`。

```text
本目录是跨会话积累的技术记忆（工作区 `.coder/memory/` + 全局 `<数据目录>/memory/`）。
正文不在这里：先看简介与开头判断相关度，**只读与当前任务相关的那一两条**。
行首是文件名，完整路径 = `<memory path>` 属性 + 行首文件名；组头给了目录的按组头拼；
名称与文件名不同的那条会直接给出完整路径。

工作区记忆：
- ws-a.md（1.0 KB, 工作区）：简介 — 摘要
全局记忆（C:/Users/Administrator/AppData/Roaming/coder/memory）：
- gl-b.md（1.0 KB, 全局）：简介 — 摘要
```

**只有一层时**不写组头、行内也不带层标签（目录已由 `<memory path="…">` 属性给出）：
`- facts.md（0.5 KB）：简介 — 摘要`。层标签只在两层并存时出现。

三种行形态（`description` / `summary` 任一为空时降级）与文档索引同一句口径：

| 有 description | 有 summary | 输出 |
|---|---|---|
| ✅ | ✅ | `- 文件名（体积）：简介 — 摘要` |
| ✅ | ❌ | `- 文件名（体积）：简介` |
| ❌ | — | `- 文件名（体积）：（无 description，按需自行判断）` |

**行首为什么必须是文件名**：它是 `read_file` 的入参，可直接照抄。旧形态是 `- 名称: 简介 — 摘要`，
文件名要模型自己用「名称 + `.md`」推导——推错就去读一个不存在的文件，且没有任何反馈。
绝对路径前缀不逐条重复（在 `<memory path>` 属性里），只有条目不在本层目录下时才写完整路径。

### 2.3 上限与淘汰

- **条数不设上限**（`MAX_MEMORY_ITEMS` = 60 与它的「层优先级 + mtime」驱逐已于 2026-12 整族删除）：
  目录里有几份就进几条索引。
- 单条仍有字符上限（名称 / 描述 / 摘要）；输出顺序由「层顺序 + 目录内文件名排序」完全决定。
- 同名条目：**更具体那层整条胜出**，低层那条丢弃（`debug!` 日志），不并列。

---

## 3 · 与「下沉到 docs」的关系（本文的直接用途）

这两张表决定了**哪些内容可以搬进 `docs/`、哪些必须留在 system**——判据是
「宿主每轮替你提取的那几个字段，模型看不看得见」：

| 载体 | 每轮注入的字段 | 正文何时可见 | 能否下沉 |
|---|---|---|---|
| 规则 Always | 介绍行 + 正文 | 每轮 | ❌ 不下沉（它们就是 `alwaysApply` 的语义） |
| 规则 Glob | 介绍行（+ 命中时正文） | 命中文件时 | ✅ 介绍行进 `<index>` |
| 规则 Description / Manual | 仅介绍行 | `read_file` | ✅ 介绍行进 `<index>` |
| 记忆（全部） | 名称 / 简介 / 摘要 | `read_file` | ✅ 已经是需读形态，形态不动 |
| `DEFAULT_INSTRUCTIONS` / `MECHANISM_FACTS` | 整段正文 | 每轮 | ✅ 整段搬进 `docs/` 文件 |

**结论**：记忆与规则的「按需读取」形态已经是本方案要达成的目标形态（`read_file` 一刀切），
**不需要改它们的提取逻辑**。本方案只动两块：① 把「整段常量」变成 docs 文件；
② 把 Description/Manual 规则的介绍行从 `## 工作区规则` 段搬进 `<index>`。

---

## 4 · 三类载体现在共用同一套 frontmatter

**2026-11-19 起，三方载体统一改用 YAML frontmatter**（原先是 `<!Hit:` 首行形态）。于是三处
解析口径统一到 `frontmatter::split` / `frontmatter::value`：

| 载体 | 取哪个键 | 解析点 |
|---|---|---|
| `.coder/rules/*.md` | `alwaysApply` / `globs` / `description` / `name` | `prompt::rules::Rule::apply` |
| `.coder/memory/*.md` | `name` / `description` / `summary`（白名单） | `memory::read_item` |
| `<数据目录>/rules/coder-*.md`（宿主自带） | 同上四键 | 同一个 `prompt::rules::read_rule` |

**旧坑已消失**：以前 docs 用 `<!Hit:` 首行，`frontmatter::split` 对它返回 `head = ""`，
那一行会留在正文里；反过来把 `<!Hit:` 写进规则文件会被当正文注入。两种头部语法并存时，
「这段该用什么形态」是每次都要查的问题。统一之后只剩一种。

**2026-11-26 之后只剩两个目录**：`<数据目录>/docs/` 那套已删除，宿主自带说明落进
`<数据目录>/rules/`（`coder-` 前缀）——它们走的就是规则系统的解析点，不再有第三套读法。
三者的隔离靠目录，不靠头部形态。
