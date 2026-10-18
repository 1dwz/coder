---
description: 技能子系统（skills）+ 模式专属技能
---
# 技能子系统（skills）+ 模式专属技能

AI 按需加载工作流程的机制：上下文里只留**清单**（名称 + 描述），正文用 `use_skill` 工具主动拉取。

## 来源：磁盘两处（全局 + 模式专属），程序不内置技能

| 来源 | 目录 | 何时参与 |
|---|---|---|
| 全局 | `<数据目录>/skills`（默认 `%APPDATA%/coder/skills`；设置项 `skills_dir` **非空**才整目录覆盖） | 模式 `skills: all`（缺省）时 |
| 模式专属 | **模式容器内**的 `skills/`，即 `<层>/modes/<模式名>/skills/` | `all` 与名字数组都参与 |

- **同名技能以「模式专属那份」为准**：`skills::resolve_scope` 把专属目录排在**前**，
  `list_in_dirs` 是「先出现者获胜」。改顺序即改覆盖方向（别在调用方重排目录）。
- `skills: none`（frontmatter）→ 一个都不加载；`skills: [a, b]` → 只这几个名字，
  **名单外的连正文都取不到**（只过滤清单不够：模型仍能用 `use_skill` 读到）。
- **`external: false` 比 `skills` 更早**：技能连目录都不扫（`resolve_scope` 先判它）。
- 内建模式 `minimal` 两条轴都指向「不加载」（`external: false` + `skills: none`）。

## 判据唯一：`skills::resolve_scope`（四处消费者）

正确值：`resolve_scope(db, cwd, mode) -> Scope{dirs, only}` 是唯一实现，四处共用：

| 消费者 | 用途 |
|---|---|
| `agent::assemble_tool_defs` | 决定是否追加 `use_skill`（清单非空才追加） |
| `agent::build_system_prompt` | context 段的「可用技能」清单 |
| `agent::execute_tool_round` | `use_skill` 执行（传 `&skill_scope`） |
| `agent::augment_user_content` | `/技能名` 注入（传 `&scope`） |

四处各判一次必然漂移，症状是「清单里列着但调用被拒」或反之，**且都不报错**。

## 模式容器布局（2026-10 起，旧的扁平布局已迁移）

```
<层>/modes/<模式名>/
  mode.md                    # 定义（frontmatter + 正文=专属系统指令）
  skills/<技能名>/SKILL.md   # （可选）专属技能
```

- 常量：`modes::MODE_FILE = "mode.md"`、`modes::MODE_SKILLS_DIR = "skills"`、
  `modes::MODES_DIR = ".coder/modes"`；`skills::mode_skills_dir_of(file)` 由定义文件路径推专属目录。
- **模式名取自容器目录名**（`name:` 可覆盖）；文件恒为 `mode.md`。
- 缺 `mode.md` 的目录整体跳过，不影响其余模式。
- 旧布局迁移：`crates/app/src/modes/migrate.rs`（`migrate_all` / `migrate_layer`），
  调用点 `main.rs::migrate_mode_layouts`（启动）+ `agent::migrate_workspace_modes`（每个 run 开头，
  因为会话按目录划分）。幂等、同层 rename、目标存在则跳过（不覆盖），只搬家不删内容。

## 本机实况（2026-10-15 重新实测；旧读数已作废）

- `settings.skills_dir = 'C:\Users\Administrator\.pi\agent\skills'`（**非空 → 整目录覆盖**）。
  权威读数：`GET /api/settings` 的 `skills_dir`，以及 `GET /api/skills` 的 `dir`。
- **技能数会变，不要写死**（实测教训：2026-10-08 记「21 个」、10-15 复测 12 个、
  同一天再次读为 10 个——技能目录会被外部增删，任何写死的数字必然误导）。
  需要数字时现读 `GET /api/skills` 的 `skills` 数组长度。
- **两个路径是同一份数据**（实测）：`%APPDATA%\coder\skills` 是**符号链接**
  （SymbolicLink）→ `C:\Users\Administrator\.pi\agent\skills`，两侧条目列表逐项相同。
  **反直觉**：不能再用「该路径不存在/为空」推断技能数。
  因此「技能应该放哪」这个问题没有分叉：往任一侧放都落到同一目录。
- ⚠️ 用户反馈的「skills 路径乱放找不到」**不是配置错误**：目录本身没问题，
  问题是文档/提示里出现过两个路径（历史位置 `D:\MyFiles\workspace\skills` 与当前生效的
  `.pi\agent\skills`），令人以为放错了。**当前唯一权威来源是 `GET /api/skills` 的 `dir`**。
- 两个 pi 技能库位置不同：`D:\MyFiles\workspace\skills`（历史位置，pake 脚本所在，
  **不被 coder 读取**）与 `C:\Users\Administrator\.pi\agent\skills`（**当前 coder 实际使用的**）。

**判据（真伪验证）**：技能是否生效**不要看磁盘有什么目录**，要看 `GET /api/skills` 的
`skills` 数组长度与 `dir`，以及 system 段里有没有「## 可用技能」。

**已决策（不要回退）**：曾实现过「内置技能」（`BUILTIN_SKILLS` + `include_str!`）并已明确撤销。
**不得重新引入 `BUILTIN_SKILLS` / `list_all`；清单入口就叫 `skills::list`。**

## 格式与限制

- 每个技能一个目录 + `SKILL.md`，YAML frontmatter 提供 `name` / `description`。
- frontmatter 的 `name` 优先于目录名；都没有则技能名为空。
- 正文上限 **30 KiB**（`DEFAULT_BODY_LIMIT`），超出截断并提示用 `read_file` 读完整文件。
- 清单最多 **40** 条（`MAX_SKILLS_IN_PROMPT`），单条描述最多 **200** 字符（`MAX_SKILL_DESC_CHARS`）。
- 读取走 `tools::encoding::decode_file_bytes`（GBK/BOM 兼容）。**踩过的坑**：旧实现 `list`
  用解码器而正文用 `read_to_string`，GBK 文件会「列表里有、加载正文失败」。
- 用户输入以 `/技能名` 开头时直接注入该技能正文；**只能命中本轮作用域内的技能**
  （`augment_user_content` 收 `&Scope`）。技能名不含路径分隔符。

## 反直觉事实（易记错）

- **没有任何内置技能**（目录不存在时「## 可用技能」段就是空的）。
- `use_skill` 成功时的输出**带**「（技能目录: …）」后缀（指向磁盘 SKILL.md，见 `skills.rs`
  成功输出模板）；曾有 `hard_facts::技能正文实际截断字节` 用它切出正文字节数，
  该用例已随 hard_facts 模块删除（2026-10-11），改后缀格式前先确认没有现存探针依赖它。
- 专属技能是**磁盘目录**，不在模式定义文件里：`PUT /api/modes/:name` **不会**写它，
  「复制自模板」也**不复制**它。
- 模式专属技能目录与模式定义**同层**、不跨层查找（项目级模式的专属技能不会从全局层找）。
