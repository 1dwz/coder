# 规则与记忆机制

## 路径速查

`<数据目录>`：Windows `%APPDATA%/coder/`；Unix `$XDG_DATA_HOME/coder`（未设回落 `~/.local/share/coder`）；`CODER_DATA_DIR` 覆盖。

- 全局规则 `<数据目录>/rules/*.md`：全机共用
- 工作区规则 `<工作区>/.coder/rules/*.md`：仅本工作区；子目录递归，有深度上限
- 工作区指令 `<工作区>/AGENTS.md`：恒全量，不解析 frontmatter
- 子树指令 `<工作区>/<子树>/AGENTS.md`：按子树作用域按需注入（根增量）；跳过隐藏项与依赖/构建目录，有深度上限
- 记忆 `<工作区>/.coder/memory/*.md`/`<数据目录>/memory/*.md`：只收顶层 `*.md`、`*.txt`
- 知识库 `<工作区>/.coder/skills/<名>/SKILL.md`/`<数据目录>/skills/<名>/SKILL.md`：一条目一子目录，分享与自建同等；全局层可被 `skills_dir` 整目录覆盖；清单 ≤40 条、描述截 100 字；正文经 `use_skill` 按需加载，≤30 KiB，超出附 read_file 提示
- 追加段 `<工作区>/.coder/append_system.md`：存在且非空时渲染后追加到 system 末尾（项目级最后一档 system 正文，排在规则之后）

AGENTS.md 作用域、注入时机与跳过规则见基础规则。命令 `<数据目录>/commands/*.md`/`<工作区>/.coder/commands/*.md`：指令模板（角色正文或追加段）写了 `use_command` 才列清单，命中 `when` 先 `use_command` 再照指引。

## 一条新要求写在哪

- 每轮必在场：规则加 `alwaysApply: true`（`AGENTS.md` 本身全量）
- 只跟某类文件：`globs`
- 只跟某子项目：子树放 `AGENTS.md`（进子树才展开）或 `.coder/rules/` 子目录的 `.md`（可再分 `globs`/`alwaysApply`）
- 用到再说：只写 `description`（只进介绍行）
- 可复用领域流程：知识库条目 `SKILL.md`
- 项目级硬性追加：`.coder/append_system.md`

## 犯错即自升级：写进哪一档

触发、同一轮落盘与三要素见基础规则 记忆系统规范「Mistake → self-upgrade」；按修正的形态分流：

- 行为底线 / 做法 → 规则：本工作区 `<工作区>/.coder/rules/*.md`（或 `<工作区>/AGENTS.md`）；跨项目 `<数据目录>/rules/*.md`；所有工作区、换角色也在的底线条款只住内置基础规则（base 段），不落 `<数据目录>/rules/`。
- 可复用的一类任务流程 / 脚本 / 判定（含已验证走不通的做法）→ 知识库条目 `<工作区>/.coder/skills/<名>/SKILL.md`（跨项目 `<数据目录>/skills/<名>/SKILL.md`）；准入与写法见基础规则 Knowledge Base Distillation。
- 只是事实 / 状态 → 记忆 `<工作区>/.coder/memory/*.md` / `<数据目录>/memory/*.md`。
- 写完确认会被注入：按「一条新要求写在哪」与「四档与同名覆盖」选 `alwaysApply: true` / `globs` / `description` 档，按「写了却没生效，按这个顺序查」逐条核对——不进上下文的规则等于没写。

## 四档与同名覆盖

`alwaysApply: true` > 有 `globs` > 有 `description` > 都没有。前两档注入正文；后两档只列介绍行，正文用 `read_file` 取；`description` 缺省取正文首行，故只在正文也空时才落到最后一档，仍列「需显式提及」，不是不加载。`globs` 只匹配本会话真读写过的路径。全局规则是可选层：整目录清空仍可运行，内置条款不放这里，只放覆盖或追加的个人偏好；同名覆盖与层间优先级见基础规则。`alwaysApply` 每轮都付，能用 `globs` 就别用。

## 写了却没生效，按这个顺序查

1. 按会话 cwd 解析（`<cwd>/.coder/rules/`），不是宿主启动目录。
2. frontmatter 只认 `---` 开头且闭合。
3. 只认 `name`/`description`/`globs`/`alwaysApply`，余键静默忽略不报错；`alwaysApply` 只认字符串 `true`（不分大小写），`yes`/`1` 当没有。
4. `globs` 判据是本会话真读写过的路径；子树 `AGENTS.md` 同理（未触达仅介绍行），跳过目录或超深度不收集。
5. 同名被更具体层的同名文件整体覆盖。
6. 仍不对：请操作者看 `GET /api/rules?cwd=<路径>` 核对后端结果。

## 写规则时的形态

正文从 `##` 起，不写 `name` 当 H1（注入器自动加标题）。一条条款一行、可判真假；一文件一主题，不写源码位置；多会话未触发的删掉；多一行每轮多付一次，写前先搜同题、同一件事只写一处。

## 记忆的 frontmatter

只认 `name`/`description`/`summary` 三个键，其余静默忽略：

```
---
name: 标题（省 = 文件名）
description: 何时读（省 = 正文首行）
summary: 提要（省 = 正文首段）
---
```

`description` 写「何时读这份」而非复述标题，决定可检索性；新文件下一个任务进索引，不需重启。

## 知识库的 frontmatter

`SKILL.md` 只认三个键：`name`（缺省 = 目录名）、`description`（适用场景，清单显示，空则只列名）、`globs`（可省；命中本会话读写文件时自动补 `use_skill`，每轮至多 3 条）；其余静默忽略。

同名条目工作区层覆盖全局层；没写 `globs` 的等模型按场景 `use_skill`。

## 命令的 frontmatter

`<工作区>/.coder/commands/<名>.md`/`<数据目录>/commands/<名>.md` 只认三个键：`name`（缺省 = 文件名；仅字母数字与 `- _ .`，非法跳过）、`description`（一行说明，清单显示）、`when`（触发条件，用户可能说出口；不写只能 `/命令名` 显式触发）；其余静默忽略。

同名命令工作区层覆盖全局层；目录上限 64 条，清单只列前 40 条。
