# 技能子系统（skills）

AI 按需加载工作流程的机制：上下文里只留**清单**（名称 + 描述），正文用 `use_skill` 工具主动拉取。

## 来源：只有磁盘一处，程序不内置技能

- 位置：`<数据目录>/skills/<名>/SKILL.md`，默认 `%APPDATA%/coder/skills`。
- 可用 settings 键 `skills_dir` **整目录覆盖**。
- 清单一律来自 `skills::list(dir)`；正文经 `use_skill` → `load_body` 按名查找。

**已决策（不要回退）**：曾实现过「内置技能」（`BUILTIN_SKILLS` + `include_str!`，编译进 exe）
并内置了一个 `coder-doc` 手册，**已明确撤销**（用户否定）——技能语义是「**用户可增删的工作流程**」，
而 coder 自身的用法属于程序本身（改由 system 段的「工程事实」承载）。
**不得重新引入 `BUILTIN_SKILLS` / `list_all`；清单入口就叫 `skills::list`。**

## 格式与限制

- 每个技能一个目录 + `SKILL.md`，YAML frontmatter 提供 `name` / `description`。
- frontmatter 的 `name` 优先于目录名；都没有则技能名为空。
- 正文上限 **30 KiB**（`DEFAULT_BODY_LIMIT`），超出截断并提示用 `read_file` 读完整文件。
- 清单最多 **40** 条（`MAX_SKILLS_IN_PROMPT`），单条描述最多 **200** 字符（`MAX_SKILL_DESC_CHARS`）。
- 读取走 `tools::encoding::decode_file_bytes`（GBK/BOM 兼容）。**踩过的坑**：旧实现 `list` 用解码器而正文用 `read_to_string`，GBK 文件会「列表里有、加载正文失败」。
- 用户输入以 `/技能名` 开头时直接注入该技能正文；技能名不含路径分隔符（`is_skill_token` 排除含 `/`、`\`、以 `~` 开头及 `.`/`..`，以免 Unix 绝对路径被误当技能名）。

## 反直觉事实（易记错）

- 当前**没有任何内置技能**（若目录不存在，`## 可用技能` 段就是空的）。
- `use_skill` 成功时的输出**带**「（技能目录: …）」后缀（指向磁盘 SKILL.md）。
