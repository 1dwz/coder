# 技能子系统（skills）

AI 按需加载工作流程的机制：上下文里只留**清单**（名称 + 描述），正文用 `use_skill` 工具主动拉取。

## 来源：只有磁盘一处，程序不内置技能

- 位置：`<数据目录>/skills/<名>/SKILL.md`，默认 `%APPDATA%/coder/skills`（由 `paths::skills_dir() = data_dir().join("skills")` 得出，
  `data_dir()` 可被环境变量 `CODER_DATA_DIR` 覆盖）。
- 可用 settings 键 `skills_dir` **整目录覆盖**。**注意空串不算覆盖**：
  `skills::resolve_dir` 的判据是 `get_setting("skills_dir")` 非空才用，
  而设置页会写入空串占位 → 此时走默认全局目录。
- 清单一律来自 `skills::list(dir)`；正文经 `use_skill` → `load_body` 按名查找。
- **技能没有项目级层**（不读 `<工作区>/.coder/skills`）：技能是全局资源，
  只有「数据目录下的全局目录」与「`skills_dir` 覆盖」两个来源。

## 本机实况（2026-10-08 实测，勿凭猜测）

- `settings.skills_dir = 'C:\Users\Administrator\.pi\agent\skills'`（**非空 → 整目录覆盖**）。
  权威读数：`GET /api/settings` 的 `skills_dir`，以及 `GET /api/skills` 的 `dir`。
- **生效技能 = 21 个**（`GET /api/skills` 的 `skills` 数组长度）；system 段里**有**「## 可用技能」这一节。
- `%APPDATA%\coder\skills` 现在是**符号链接**（SymbolicLink，ReparsePoint）→
  `C:\Users\Administrator\.pi\agent\skills`，两者是**同一物理目录**。
  判据：`(Get-Item "$env:APPDATA\coder\skills").LinkType` 返回 `SymbolicLink`、`.Target` 返回上述路径。
  **反直觉**：不能再用「`%APPDATA%\coder\skills` 不存在/为空」推断技能为 0——该路径是链接。
- 两个 pi 技能库位置不同，勿混淆：`D:\MyFiles\workspace\skills`（23 目录，历史位置，pake 脚本所在）
  与 `C:\Users\Administrator\.pi\agent\skills`（21 目录，**当前 coder 实际使用的**）。

**判据（真伪验证）**：技能是否生效**不要看磁盘有什么目录**，要看 `GET /api/skills` 的
`skills` 数组长度与 `dir`，以及 system 段里有没有「## 可用技能」。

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
