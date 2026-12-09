//! 角色：一角色一份 Markdown，替换 system 模板里的 `role` 变量。
//!
//! # 它是什么，不是什么
//!
//! 角色只回答「以什么身份答」：正文整份替换 `<role>`，规则 / 记忆 / 能力清单 / 环境照常注入
//! （见 [`crate::identity`]）。它**不**带工具白名单、不派生
//! 协作模式、不创建成员会话——团队编排已于 2026-11-29 整份删除，角色是那次删除里被误伤、
//! 随后恢复的独立功能。
//!
//! # 载体
//!
//! - **内置角色池**（随二进制发布，见 [`BUILTINS`]）：`coder`（默认）、
//!   `orchestrator`（编排）、`architect`（架构）、`reviewer`（审查）、`researcher`（研究）。
//!   前两个是**入口角色**（能在新建会话 / 默认角色里选），后三个只能靠
//!   `request_teammate(role=…)` 进入——专业角色出现在会话下拉里只会让用户误选。
//!   `orchestrator` 能选**不能派**（见下表三条判据）：它被派下来没有队友工具可用。
//! - 用户角色：`<数据目录>/Agents/*.md`，一个文件一个角色，文件名（去扩展名）就是 id。
//!   放进去即可，下一次读取生效；没有热重载，也不需要重启。用户角色都是入口角色。
//!
//! `coder` 的正文就是 [`crate::prompt_builtin::DEFAULT_ROLE`]（`Default.md` + Coder 开篇）；
//! 其余四个住 `prompt_builtin/roles/<id>.md`，格式与用户角色文件**完全一致**——
//! 用户想改就把那份复制到 `<数据目录>/Agents/` 下改（同名会被内置压掉，所以改个 id）。
//!
//! # 三条判据必须分开
//!
//! | 用途 | 函数 | 判据来源 |
//! | --- | --- | --- |
//! | 设置页 / 新建会话选默认角色 | [`selectable_id`] | `entry`（内置 `Builtin::entry`，用户角色恒 true） |
//! | 能不能被 `request_teammate(role=…)` 派成队友 | [`dispatchable`] | 角色文件 frontmatter 的 `dispatchable` |
//! | 「这个 id 存在吗」 | [`exists`] | 清单元数据 |
//!
//! **入口可选与可派发互不蕴含**，两个方向都有现成的反例：内置 `orchestrator` 是入口
//! （能在新建会话里选）却**不可派发**（队友会话不下发队友工具，派它只能拿到一份没人执行的计划）；
//! 专业角色（`architect` / `reviewer` / `researcher`）相反，能派不能选。所以三条判据各自读
//! 自己的来源，谁也不能拿另一条近似。
//!
//! 混成一套的后果两边都错：要么专业角色出现在新建会话下拉里（用户会选），
//! 要么派发时被拒（清单成空承诺），要么把 `orchestrator` 列进派发清单叫模型白跑一轮。
//!
//! # 文件契约
//!
//! ```text
//! ---
//! name: Example
//! description: 一句话说明它适合什么任务
//! ---
//! 角色正文（整份替换 role）
//! ```
//!
//! `name` / `description` / `dispatchable` 都可省：前两个缺省分别取文件名与正文首个非空行，
//! `dispatchable` 缺省 `true`。正文为空、疑似二进制、读失败的文件**逐份跳过并告警**，
//! 绝不阻塞其它角色或任务执行。
//!
//! # 生效与锁定
//!
//! - 绑定按会话记在 settings（`session_presets` 键）：并行的两个会话可以各用各的角色。
//! - 没有打开会话时选择的是「新会话的默认值」（`agent_role` 键），不影响已有会话。
//! - 会话发出第一条消息后锁定：system 是请求的第一个 token，历史是在另一个身份下生成的。
//!
//! # 优先级
//!
//! **身份只有这一条来源链**：会话绑定 / 全局默认角色 > 内置默认。工作区身份文件
//! （`.coder/system.md` / `.pi/system.md`）已删除，不再参与这条链。
//!
//! # 不变量
//!
//! - 逐字节稳定：清单按 id 排序，正文读取不做任何改写（KV cache 前缀）。
//! - 编码安全：复用 `crate::encoding::decode_file_bytes`。
//! - 不截断：作者写多少就下发多少。

use std::path::{Path, PathBuf};

use crate::db::Db;

/// 内置默认角色的 id（也是「没有绑定」时实际生效的那个）。
///
/// **id 与显示名是两个东西**：id 是 setting 里存的值、是接口路径参数，也是
/// 「与内置同名的角色文件要被忽略」的判据（[`crate::roles::list`]）。
/// 2026-12 操作者要求把默认角色整体绑定为 Coder，id 由 `worker` 改为 `coder`。
/// **不保留旧 id 的兼容**：没有迁移、没有别名；未知 id 一律按「角色不存在」处理。
pub const DEFAULT_ID: &str = "coder";

/// 内置默认角色的**显示名**。
///
/// 唯一来源：`/api/agents` 的清单与正文两处都用它，不要再写字面量（曾经两处各写一份
/// `"Worker"`，改名时漏一处就会出现「清单叫 Default、点开叫 Worker」）。
/// 与 `DEFAULT_ID` 分开是有意的——见 [`DEFAULT_ID`] 的注释。
///
/// 2026-12 操作者要求默认启动角色整体绑定为 Coder：id 与显示名都是 `Coder`。
pub const DEFAULT_NAME: &str = "Coder";

/// 全局默认角色存放在 settings 里的键（值就是角色 id 本身）。
pub const DEFAULT_KEY: &str = "agent_role";

/// 会话级绑定存放在 settings 里的键（值是 JSON 对象 `{ session_id: agent_id }`）。
pub const BINDINGS_KEY: &str = "session_presets";

/// 一个内置角色。
///
/// 带 `src` 的从 `prompt_builtin/roles/<id>.md` 读（`include_str!`，frontmatter 里写 `name` /
/// `description`）；`src` 为空的那个是 `coder`，正文取 [`crate::prompt_builtin::DEFAULT_ROLE`]——
/// **不另存一份**，否则同一段身份正文会有两个作者。
struct Builtin {
    id: &'static str,
    /// `include_str!` 的整份正文（含 frontmatter）。空串 = 复用内置 Default 身份。
    src: &'static str,
    /// 能否在「新建会话 / 默认角色」里被选中。
    entry: bool,
}

/// 内置角色池。
///
/// **id 是契约**：它存在 settings 的 `session_presets` 里、是接口路径参数、也是
/// 「用户文件与内置同名则跳过」的判据。改名等于让已存的绑定全部失效，所以新增只能追加。
///
/// 顺序即清单顺序的基准（`list()` 最终按 id 排序，这里只决定自检与文档的可读顺序）。
const BUILTINS: &[Builtin] = &[
    Builtin {
        id: DEFAULT_ID,
        src: "",
        entry: true,
    },
    Builtin {
        id: "orchestrator",
        src: include_str!("prompt_builtin/roles/orchestrator.md"),
        entry: true,
    },
    Builtin {
        id: "architect",
        src: include_str!("prompt_builtin/roles/architect.md"),
        entry: false,
    },
    Builtin {
        id: "reviewer",
        src: include_str!("prompt_builtin/roles/reviewer.md"),
        entry: false,
    },
    Builtin {
        id: "researcher",
        src: include_str!("prompt_builtin/roles/researcher.md"),
        entry: false,
    },
];

/// `coder` 的 `description`（其余四个从各自 frontmatter 里读）。
///
/// 它是「可派发的角色」清单里那一行的人读说明，也是 `/api/agents` 的字段。
/// 写一句「什么时候派它」，不是复述名字。
const DEFAULT_DESC: &str =
    "Coder / 通用执行者：面向工程落地，按最小修改原则实现并自己跑验证，把一件自包含的事做完";

/// 外部角色目录里的示例文件：目录为空时写一份，让用户知道格式。
pub const EXAMPLE_FILE: &str = "example.md";

pub const EXAMPLE: &str = r#"---
name: Example
description: 示例角色；复制本文件改名，正文写这个角色该怎么想、怎么说话。
---
# Example

你以 Example 的身份工作：

- 先读上下文再动手；缺信息时写明假设并继续。
- 只做任务要求的事，不扩大范围。
- 完成时给出做了什么、改了哪些文件、如何验证、还有什么没验证。
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub id: String,
    pub name: String,
    pub description: String,
    /// 正文（已 trim）。整份替换 `role`。
    pub body: String,
    /// 随二进制发布（不在 `<数据目录>/Agents/` 里）。
    pub builtin: bool,
    /// 能否在「新建会话 / 默认角色」里被选中；非入口角色只能靠派发指定。
    pub entry: bool,
    /// 能否被 `request_teammate(role=…)` 派成队友（frontmatter `dispatchable`，缺省 true）。
    ///
    /// 与 `entry` **互不蕴含**：`orchestrator` 能选不能派，专业角色能派不能选。
    pub dispatchable: bool,
    pub source: Option<PathBuf>,
}

/// frontmatter `dispatchable` 键的**唯一解析实现**（[`role_at`] 与 [`builtin_roles`] 共用）。
///
/// 只有**显式** `false` 表示「不能作为队友派发」；缺键、写错值（`no` / 空串 / `0`）一律按
/// 可派发处理。两条失败侧的代价不对称：多列一行只是清单多一行，而把一个真能派的角色
/// 静默藏起来，模型就再也不会派它——没有人会发现少了一个选项。
fn dispatchable_of(head: &str) -> bool {
    // YAML 的**行内注释不是值的一部分**（`dispatchable: false # 靠多轮提问…`）。
    // `frontmatter::value` 的单行分支只做 trim + 去成对引号，不剥 `#`，所以不在这里截断的话，
    // 一句注释就让 `false` 变成「不是 false」——保护静默失效，而界面上看不出来（2026-12 评审发现）。
    let raw = crate::frontmatter::value(head, "dispatchable").unwrap_or_default();
    let value = raw.split('#').next().unwrap_or("").trim();
    !value.eq_ignore_ascii_case("false")
}

/// 外部角色目录：`<数据目录>/Agents`。
pub fn root() -> PathBuf {
    crate::paths::data_dir().join("Agents")
}

fn role_at(path: &Path) -> Option<Role> {
    if !path.is_file()
        || path
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case("md"))
    {
        return None;
    }
    let id = crate::frontmatter::file_stem(path.file_name()?.to_str()?);
    if id.trim().is_empty() {
        return None;
    }
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(path = %path.display(), "读取角色失败，已跳过: {e}");
            return None;
        }
    };
    if crate::text::looks_binary(&raw) {
        tracing::warn!(path = %path.display(), "角色文件疑似二进制，已跳过");
        return None;
    }
    let text = crate::encoding::decode_file_bytes(&raw).text;
    let fm = crate::frontmatter::split(&text);
    let body = fm.body.trim();
    if body.is_empty() {
        tracing::warn!(path = %path.display(), "角色正文为空，已跳过");
        return None;
    }
    let name = crate::frontmatter::value(fm.head, "name")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| id.clone());
    let description = crate::frontmatter::value(fm.head, "description").unwrap_or_default();
    Some(Role {
        id,
        name,
        description: description.trim().to_string(),
        body: body.to_string(),
        builtin: false,
        // 用户放进去的 `.md` 就是入口：他写了它，就是想能在界面里选到。
        entry: true,
        dispatchable: dispatchable_of(fm.head),
        source: Some(path.to_path_buf()),
    })
}

/// 内置角色池 → `Role` 列表。
fn builtin_roles() -> Vec<Role> {
    BUILTINS
        .iter()
        .map(|b| {
            if b.src.is_empty() {
                return Role {
                    id: b.id.to_string(),
                    name: DEFAULT_NAME.to_string(),
                    description: DEFAULT_DESC.to_string(),
                    body: crate::prompt_builtin::DEFAULT_ROLE.to_string(),
                    builtin: true,
                    entry: b.entry,
                    // `src` 为空的 `coder` 复用内置 Default 身份，没有自己的 frontmatter：
                    // 通用执行者恒可派发。
                    dispatchable: true,
                    source: None,
                };
            }
            // 与用户角色文件同一套解析：frontmatter 里的 `name` / `description` 是唯一来源，
            // 不在 Rust 里再抄一份文案（抄两份 = 改一处漏一处，而模型与界面各看到一份）。
            let fm = crate::frontmatter::split(b.src);
            let name = crate::frontmatter::value(fm.head, "name")
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| b.id.to_string());
            Role {
                id: b.id.to_string(),
                name,
                description: crate::frontmatter::value(fm.head, "description")
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
                body: fm.body.trim().to_string(),
                builtin: true,
                entry: b.entry,
                dispatchable: dispatchable_of(fm.head),
                source: None,
            }
        })
        .collect()
}

/// 全部角色（内置角色池 + 用户角色），按 id 排序——目录遍历顺序不影响清单，
/// 清单逐字节稳定是上游前缀缓存的前提。
///
/// 与任一**内置 id** 同名的用户文件会被忽略并告警：内置 id 是回落与派发的锚点，
/// 被外部文件占掉之后「选默认」或「派给 reviewer」就会指向一份可随时删除的正文。
pub fn list() -> Vec<Role> {
    let mut out = builtin_roles();
    for r in std::fs::read_dir(root())
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| role_at(&e.path()))
    {
        // 当前是「内置优先」：用户那份不覆盖内置，只告警。换一种做法的代价（静默改变
        // 派发目标）比「改不了内置角色」严重得多。
        if BUILTINS.iter().any(|b| b.id == r.id) {
            tracing::warn!(path = ?r.source, id = %r.id, "外部角色与内置角色 id 重名，已跳过");
            continue;
        }
        out.push(r);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 能进「新建会话 / 默认角色」下拉的角色（入口角色），按 id 排序。
pub fn entry_roles() -> Vec<Role> {
    list().into_iter().filter(|r| r.entry).collect()
}

/// 能被 `request_teammate(role=…)` 派成队友的角色，按 id 排序。
///
/// `<capabilities>` 的「可派发的角色」段与 [`crate::subagent::request`] 的拒绝文案都只认它：
/// 清单里出现的东西必须能直接拿去用（见 [`crate::system_prompt::roles_section`]）。
/// 它**不是** [`list`] 的子集过滤器就完了——`list()` 仍要给出全部角色（`/api/agents` 与
/// 会话身份选择都读它），两条消费路径各取所需。
pub fn dispatchable() -> Vec<Role> {
    list().into_iter().filter(|r| r.dispatchable).collect()
}

pub fn find(id: &str) -> Option<Role> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    list().into_iter().find(|r| r.id == id)
}

/// 某角色的正文；`None` = 该 id 不存在（内置默认由调用方回落）。
pub fn body(id: &str) -> Option<String> {
    find(id).map(|r| r.body)
}

pub fn exists(id: &str) -> bool {
    let id = id.trim();
    !id.is_empty() && list().iter().any(|r| r.id == id)
}

/// 选择校验（**只收入口角色**）：返回规范化后的 id，或一句可以直接给用户看的原因。
///
/// 只收空串（= 内置默认）与**入口**角色 id。两种拒绝必须分开说，否则用户不知道是
/// 「写错了」还是「这个角色不能这样进」：
/// - 未知 id → 列出可选内置默认与角色目录；
/// - 非入口角色 → 说清它只能由 `request_teammate` 指定。
///
/// 未知 id 必须报错而不是静默回落——回落会让「我选了 X」在下一轮变成另一个身份，
/// 而界面仍显示 X。
pub fn selectable_id(raw: &str) -> Result<String, String> {
    let id = raw.trim();
    if id.is_empty() {
        return Ok(DEFAULT_ID.to_string());
    }
    match list().into_iter().find(|r| r.id == id) {
        Some(r) if r.entry => Ok(r.id),
        Some(r) => Err(format!(
            "角色 `{id}`（{}）只能由派发指定（`request_teammate(role=\"{id}\")`），\
             不能在新建会话里选；可选：{}",
            r.name,
            entry_roles()
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        )),
        None => Err(format!(
            "角色 `{id}` 不存在：可选内置默认 `{DEFAULT_ID}` 或 {} 下的任一 .md",
            root().display()
        )),
    }
}

/// 全局默认角色 id（新会话从它起步）。缺失或文件已删时回落到内置默认。
pub fn selected_id(db: &Db) -> String {
    // 读失败与「没设置过」必须分开：前者说明库有问题，编一个默认值会让用户以为
    // 「我选的角色丢了」。它只影响本轮用哪个身份，所以告警后回落，不阻塞装配。
    match db.get_setting(DEFAULT_KEY) {
        Ok(Some(v)) => {
            let v = v.trim();
            // 只认**入口**角色：settings 里的值可能是旧版写的，也可能被人手改过。
            // 拿到一个非入口 id（例如 `reviewer`）就回落默认——全局默认角色是「新会话从哪个
            // 身份起步」，拿一个只能在派发时用的专业角色当默认，会让每个新会话都变成审查员。
            match list().into_iter().find(|r| r.id == v) {
                Some(r) if r.entry => r.id,
                _ => DEFAULT_ID.to_string(),
            }
        }
        Ok(None) => DEFAULT_ID.to_string(),
        Err(e) => {
            tracing::warn!("读取默认角色失败，本轮回落到内置默认: {e:#}");
            DEFAULT_ID.to_string()
        }
    }
}

/// 写全局默认角色。
pub fn select(db: &Db, id: &str) -> anyhow::Result<()> {
    let id = selectable_id(id).map_err(anyhow::Error::msg)?;
    db.set_setting(DEFAULT_KEY, &id)
}

/// 角色目录不存在时写入示例文件；目录非空则一字不动。
///
/// 失败只告警：示例是说明书，不是启动前提。
pub fn ensure_example() {
    let dir = root();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(dir = %dir.display(), "创建角色目录失败: {e}");
        return;
    }
    let has_files = std::fs::read_dir(&dir)
        .map(|rd| rd.flatten().any(|e| e.path().is_file()))
        .unwrap_or(false);
    if has_files {
        return;
    }
    if let Err(e) = crate::text::write_atomic_bytes(&dir.join(EXAMPLE_FILE), EXAMPLE.as_bytes()) {
        tracing::warn!(dir = %dir.display(), "写入角色示例失败: {e}");
    }
}

#[cfg(test)]
mod tests;
