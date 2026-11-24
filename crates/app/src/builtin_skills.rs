//! 内置技能：`coder-update-config`。
//!
//! # 为什么它是一份技能而不是常驻 system 段
//!
//! 「本机配置在哪、改完何时生效、规则 frontmatter 有哪三档、记忆上限多少、MCP 怎么按需连」
//! 这些都是**查一次就够**的事实。原来它们（`ENGINEERING_FACTS`）每轮随 system 全量注入，
//! 代价是每一轮对话都要为「可能用不到」的查表知识付 token，而且它越长、越容易被模型当成
//! 行为要求去逐条执行。
//!
//! 现在它住在这里：首轮上下文的技能清单里有名字与一句描述，模型**判断需要时**才
//! `use_skill` 读正文（技能只有「被加载」一种形态，不因为触发者是谁而多出一段常驻 system）。
//!
//! # 边界
//!
//! - **不覆盖**：`<数据目录>/skills/coder-update-config/SKILL.md` 已存在就一个字节都不动
//!   （用户可能照着它写了自己的版本）。
//! - **失败不阻塞启动**：目录不可写只告警（与日志落盘、预设播种同一原则）。

use std::path::PathBuf;

/// 技能目录名 = frontmatter 里的 `name`（两者必须一致，否则 `use_skill` 找不到）。
pub const NAME: &str = "coder-update-config";

/// 技能正文。frontmatter 只写本仓解析器认的 `name` / `description`。
pub const BODY: &str = r#"---
name: coder-update-config
description: 本机配置速查：数据目录 / 端口 / 库名 / 编码口径、角色与预设优先级、规则 frontmatter 三档、记忆白名单与上限、MCP 与插件命名空间、相关 HTTP 端点、改完何时生效。要动配置、或要回答「这个仓库的配置在哪」时读它。
---

# coder-update-config

改配置、或回答「本机配置在哪 / 为什么没生效」之前读这一页。**这些是事实，不是行为要求**；
读它是为了不猜。

## 1. 路径与端口

| 是什么 | 位置 |
|---|---|
| 数据目录 | `%APPDATA%/coder/`（`CODER_DATA_DIR` 可覆盖） |
| 数据库 | `<数据目录>/data.db`（**不是** `coder.db`） |
| 设置 | `<数据目录>/settings.json` |
| 角色预设 | `<数据目录>/Models/<id>/system.md` + `skills/` |
| 全局技能 | `<数据目录>/skills/` |
| 全局规则 | `<数据目录>/rules/**/*.md`（递归） |
| 全局记忆 | `<数据目录>/memory/` |
| MCP 配置 | 项目级 `<cwd>/.coder/mcp.json`；全局 `<数据目录>/mcp.json` |
| HTTP 服务 | `127.0.0.1:7610`（`CODER_PORT` 可覆盖） |

- `CODER_DATA_DIR` / `CODER_PORT` 默认都**未设置**。「可被覆盖」不等于「已被覆盖」。
- **会话 cwd = 工作区根**：规则、工作区记忆、技能、项目级 MCP 都按它解析。
  工具子进程的 CWD 不保证相同——要确知当前在哪，读 `(Get-Location).Path`。
- 会话临时工作区是 `<数据目录>/workspace/<会话 id>/`，**它不是会话 cwd**。

## 2. 编码口径

读取配置兼容 UTF-8 BOM / UTF-16 / UTF-32；但**写回一律 UTF-8 无 BOM**。
写侧口径只认这一种，别指望解析器替你纠错。

## 3. 角色与预设

优先级（命中即停）：`<cwd>/.coder/system.md` > `<cwd>/.pi/system.md` >
**本会话绑定的**预设 `Models/<id>/system.md` > 内置常量。

- 预设**只替换 `role`**；规则、记忆、环境照常注入（机制事实与配置事实都不在 role 里）。
- 角色是**会话级**的：全局键 `model_preset`（空串 = 内置默认）只是「新会话从哪个角色起步」，
  首条 user 消息落库时快照进会话绑定 `session_presets`。
- **一旦开始就不许换**：会话有 user 消息后 `POST /api/models/select` 返 409，换角色要新建会话。
  判据是库里的 user 消息，不是内存标志。
- 预设的 `skills/` 是**叠加层**（优先级最高），即使角色被工作区文件压过也照样加载。
- 预设正文里的 `<!-- desc: … -->` 是展示用说明，读取时被摘掉，不会下发。
- 改预设的 `system.md`：**下一个任务**生效，不用重启；但只对未开始的会话与新会话生效。
- 端点：`GET /api/models`（带 `?session_id=` 时含 `locked`）、
  `POST /api/models/select`（body `{"id": …, "session_id": …}`，空串回默认，已开始 409）、
  `GET /api/models/:id/body`（预览实际会下发的正文）。

## 4. 规则（Rules）

三层来源，同名时**工作区完全覆盖全局**：

1. `<cwd>/AGENTS.md`（每轮强制全量注入正文，不解析 frontmatter）
2. `<cwd>/.coder/rules/*.md`
3. `<数据目录>/rules/**/*.md`

frontmatter 只认 3 个字段，按顺序**短路**判定：

| 字段 | 效果 |
|---|---|
| `alwaysApply: true` | 每轮注入正文 |
| `globs` | 命中本会话内**工具读写过的文件**时注入正文（没有「编辑器当前标签页」这一维） |
| `description` | 只注入一行摘要，正文按需 `read_file` |

三个都没有 = 完全不出现。

## 5. 记忆（Memory）

- 分层：`<cwd>/.coder/memory/` > `<数据目录>/memory/`，同名工作区优先；只收顶层 `.md` / `.txt`。
- **正文永不进 system**：提示词里只有索引行；正文必须 `read_file` 读。
- frontmatter 白名单只有三个键（其余**静默忽略**，要加字段得先改解析器）：
  `name`（缺省=文件名去后缀，截 80）、`description`（缺省=正文首行，**不剥 markdown**，截 120）、
  `summary`（缺省=首段跳过标题，截 80）。
- 上限 `MAX_MEMORY_ITEMS` = **60 条**（两层合计）。超限按「层优先级 + mtime」评分
  **静默剔除**，无告警。逼近上限先合并同主题文件。

## 6. 扩展工具

- 命名空间：MCP `mcp__<server>__<tool>`，插件 `ex__<plugin>__<tool>`。同名撞车会被拒。
- `eager` 的 server 随进程启动连接；`lazy` 的**不预先下发**，需要时显式调 `mcp_reconnect` 连上。
- 实时状态与工具清单以 `GET /api/mcp/servers` 为准。
- 其余外部能力（另一些 MCP / 浏览器 / 反编译）也是 `lazy`，先 `mcp_reconnect` 再调。

## 7. 改完何时生效

| 改了什么 | 何时生效 |
|---|---|
| `system.md`（项目或预设）、`append_system.md`、`AGENTS.md`、`.coder/rules/`、记忆文件 | 下一个任务 |
| `.coder/mcp.json` / 全局 `mcp.json` | 指纹周期任务自动重载，或 `POST /api/mcp/reload` |
| `settings.json`（模型、端口类） | 视字段而定；端口需重启 |
| `prompt_builtin.rs` 等 Rust 常量 | 改代码，必须重新构建部署 |

预览与真实运行同源：`GET /api/prompt?cwd=<路径>` 返回的 system 就是这一轮会发出去的那份
（响应里的 `role_source` 恒为字符串，空串 = 内置角色）。
"#;

/// 该内置技能在磁盘上的目录。
pub fn dir() -> PathBuf {
    crate::paths::skills_dir().join(NAME)
}

/// 把一个内置技能落盘（缺失时写入；已存在不动）。
pub fn seed() -> anyhow::Result<()> {
    let dir = dir();
    let file = dir.join("SKILL.md");
    if file.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&dir)?;
    crate::text::write_atomic(&file, BODY)?;
    tracing::info!(path = %file.display(), "已落盘内置技能");
    Ok(())
}

#[cfg(test)]
mod tests;
