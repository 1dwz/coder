//! 主 agent 的**角色覆盖**：`.coder/system.md`（项目级，优先）或 `.pi/system.md`（兼容）。
//!
//! # 语义（2026-10-23 起）
//!
//! 两份文件**只替换 system 模板里的 `role` 变量**，其余变量照常注入：
//!
//! ```text
//! 内置默认                    项目覆盖
//! ────────────────────────    ────────────────────────
//! role   ← DEFAULT_ROLE       role   ← .coder/system.md 或 .pi/system.md
//! rules  ← AGENTS.md + 规则    rules  ← 不变
//! memory ← 记忆库介绍行         memory ← 不变
//! env    ← 工作目录 + 模型事实   env    ← 不变
//! ```
//!
//! # 为什么只替换角色
//!
//! 旧实现是「整份替换内置模板」：`.coder/system.md` 一旦存在，规则与记忆的注入就全靠作者
//! 自己写 `{{project_context}}` 兜底。两个后果——写漏了项目规则整份消失（静默），写对了也要
//! 每个项目各抄一遍编排。现在项目只回答「你是什么角色、怎么干活」，规则与记忆是工作区里
//! 已有的事实来源，由宿主统一注入。
//!
//! # 两个文件的分工与优先级
//!
//! - `.coder/system.md`：本仓自己的项目级覆盖，**优先**。
//! - `.pi/system.md`：兼容既有工作区（`.pi/` 是历史遗留目录）。两者同时存在时只读前者，
//!   并在日志里说清后者被忽略——两份各说一套时模型无从判断听谁。
//!
//! # 团队会话（2026-11-26，多角色团队）
//!
//! 会话绑定了团队（`sessions.team_id`）时，本模块再叠一层：
//!
//! | 会话 | `role` 取自 | `append` 追加 |
//! |---|---|---|
//! | 队长会话（`parent_session_id` 为空） | 队长角色的 `system.md`（**覆盖**预设，团队选中即队长身份） | `team::runtime::leader_prompt_append`（协作纪律 + 名册 + 队长任务书） |
//! | 成员子会话（`parent_session_id` 有值） | 该成员角色的 `system.md` | `team::runtime::member_prompt_append`（成员纪律 + 它的任务书） |
//!
//! 团队段是**追加**而不是替换：队长/成员的人设仍由各自角色的 `system.md` 决定，
//! 团队只回答「在这支团队里怎么协作」。工作区的 `.coder/system.md` 仍优先（项目级比团队更具体）。
//!
//! # 不变量
//!
//! - 逐字节稳定：同一份文件内容 → 同一段文本（system 是 KV cache 前缀，任何抖动都贵）。
//! - 编码安全：复用 `crate::encoding::decode_file_bytes`（GBK/UTF-16 等非 UTF-8 自动归一）。
//! - 不截断：作者写多少就下发多少，长度只影响 token 账单。
//! - 读失败只告警、视为「无」，绝不阻塞 agent 循环。

use std::path::Path;

/// 项目级角色覆盖文件（相对工作区根）。**优先**。
pub const SYSTEM_FILE: &str = ".coder/system.md";

/// 兼容路径：`pi` 时代的工作区约定。仅在 [`SYSTEM_FILE`] 不存在时生效。
pub const PI_SYSTEM_FILE: &str = ".pi/system.md";

/// 追加在最终 system 末尾的项目级正文（相对工作区根）。
///
/// 与角色覆盖是两件事：覆盖回答「你是谁」，追加回答「还要额外遵守什么」。
pub const APPEND_FILE: &str = ".coder/append_system.md";

/// 一次读取的结果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SystemOverride {
    /// 替换 `role` 变量的正文。
    pub role: Option<String>,
    /// 追加在最终 system 末尾的正文。
    pub append: Option<String>,
}

/// 角色正文来自哪一份载体（`None` = 内置默认）。
///
/// 独立成一个函数而不是放进 [`SystemOverride`]：消费者只需要正文，
/// 「来自哪里」只服务于日志与预览展示。
pub enum RoleSource<'a> {
    /// 内置常量 [`crate::prompt_builtin::DEFAULT_ROLE`]。
    Builtin,
    /// 工作区文件（`.coder/system.md` 或 `.pi/system.md`）。
    Project(&'a str),
    /// 角色预设：`<数据目录>/Models/<id>/system.md`。
    Preset(String),
}

impl RoleSource<'_> {
    /// 供 `GET /api/prompt` 的 `role_source` 字段与日志使用。
    ///
    /// 项目文件沿用原来的值（相对路径），预设给 `Models/<id>/system.md`：两者的区别
    /// 对用户是有意义的——前者随工作区变，后者是全局选中的那个。
    pub fn label(&self) -> String {
        match self {
            RoleSource::Builtin => String::new(),
            RoleSource::Project(f) => (*f).to_string(),
            RoleSource::Preset(id) => format!("Models/{id}/{}", crate::models::SYSTEM_FILE),
        }
    }
}

/// 解析生效的角色正文（不读追加文件）。
///
/// 优先级（**工作区优先于预设**）：
/// 1. `<工作区>/.coder/system.md`
/// 2. `<工作区>/.pi/system.md`
/// 3. 本会话绑定的角色预设（`None` 时回落到全局默认，见 [`crate::session_presets`]）
/// 4. 内置默认（返回 `None`，由调用方取常量）
///
/// 为什么工作区赢：项目级文件是「这个仓库里我就该怎么干活」，比全局选中的预设更具体。
/// 预设在那种工作区里仍贡献它的**技能层**（见 `skills::resol///
/// `session` 是**会话级**绑定的预设 id（见 [`crate::session_presets`]）；`None` 时回落到
/// 全局选中的那个（= 新会话的默认值）。角色是会话级的事实，所以这个参数一路从
/// `run_loop` / 预览端点传进来，而不是在这里再读一次全局——两处读法分叉就会出现
/// 「界面说富江破甲、实际跑的是默认」。
fn resolve_role(
    db: &crate::db::Db,
    cwd: &str,
    session: Option<&str>,
) -> (Option<String>, RoleSource<'static>) {
    let (role, file) = read_role(cwd);
    if let Some(text) = role {
        return (Some(text), RoleSource::Project(file.unwrap_or(SYSTEM_FILE)));
    }
    match active_role_for(db, session) {
        Some((text, id)) => (Some(text), RoleSource::Preset(id)),
        None => (None, RoleSource::Builtin),
    }
}

/// 按会话解析预设正文，返回 `(正文, 实际生效的 id)`。
///
/// **唯一实现**：`identity`(装配) 与 `skills::resolve_scope`（技能层）都走它——角色与它的
/// 技能层必须是同一个预设，否则会出现「system 说你是 A、可用技能列的是 B 的」。
///
/// 分工：本模块负责「读哪条绑定」（它是 `session_presets` 的上层），
/// [`crate::models::existing_or_default`] 负责「这个 id 还能不能用」（它管 `Models/` 目录）。
/// 把后者压进 `models` 会成环（`archAcyclic` 报 `[session_presets, models]`）。
fn active_role_for(db: &crate::db::Db, session: Option<&str>) -> Option<(String, String)> {
    let id = effective_preset(db, session)?;
    let text = crate::models::role_body(&id)?;
    Some((text, id))
}

/// 本会话**生效的预设 id**（不读正文）：`role_source` 与技能作用域都要它。
pub(crate) fn effective_preset(db: &crate::db::Db, session: Option<&str>) -> Option<String> {
    match session.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sid) => crate::session_presets::effective(db, sid),
        // 没有会话：读全局默认（= 新会话会拿到的那个）。
        None => crate::models::existing_or_default(db, None),
    }
}

/// 读取工作区下的覆盖/追加文件。不存在 / 空白 / 二进制 / 读失败都当作「无」。
pub fn load(db: &crate::db::Db, cwd: &str, session: Option<&str>) -> SystemOverride {
    let (role, _) = resolve_role(db, cwd, session);
    let append = read_text(&Path::new(cwd).join(APPEND_FILE), "append_system");
    // 团队层：队长/成员的身份与协作纪律。只在本会话绑定了团队时才叠。
    let team = team_layer(db, session);
    match team {
        Some(t) => SystemOverride {
            // 队长的身份强制取队长角色（团队选中即队长身份）；成员取成员角色。
            // 工作区 `.coder/system.md` 若有则仍优先（上面 resolve_role 已判）。
            role: t.role.or(role),
            append: merge_append(append, t.append),
        },
        None => SystemOverride { role, append },
    }
}

/// 团队层解析结果：`role` = 队长/成员角色的正文（None = 用默认解析）；`append` = 团队段。
struct TeamLayer {
    role: Option<String>,
    append: Option<String>,
    /// 团队层把 `role` 换成了谁（队长 / 成员角色 id）。`role_source()` 必须报它——
    /// 否则会出现「正文是主控的、source 却说来自全局默认预设」的自相矛盾
    /// （2026-11-26 真机冒烟抓到：`resolve_role().1` 完全绕过团队层）。
    source: Option<String>,
}

/// 按会话归属解析团队层：队长会话 → 队长身份 + 队长任务书；成员子会话 → 成员身份 + 成员任务书。
///
/// 任何一步读不到（团队被删、角色目录被删、库故障）都返回 `None` 并告警：退化为单 agent
/// 而不是让一次 system 装配失败——但成员子会话退化成单 agent 会丢掉「必须 team_report」
/// 的纪律，所以成员路径下即使团队读不到也至少补一段最小纪律。
fn team_layer(db: &crate::db::Db, session: Option<&str>) -> Option<TeamLayer> {
    let sid = session.map(str::trim).filter(|s| !s.is_empty())?;
    let s = match db.get_session(sid) {
        Ok(Some(s)) => s,
        Ok(None) => return None,
        Err(e) => {
            tracing::warn!(session = %sid, "读取会话团队归属失败，按单 agent 装配: {e:#}");
            return None;
        }
    };
    // 判据走 `effective_team`（三分：无行跟全局 / 空串 = 单 agent / id = 用它），不直接读 `sessions.team_id`：
    // 那一列是首条消息时的**快照**，而「选好团队还没开口」的窗口里只有 settings 绑定有值。
    let team_id = crate::team::runtime::effective_team(db, sid)?;
    let team = match crate::team::def::load(&team_id) {
        Some(t) => t,
        None => {
            tracing::warn!(team = %team_id, session = %sid, "会话绑定的团队已不可用，按单 agent 装配");
            return None;
        }
    };
    match s.parent_session_id.as_deref() {
        None => Some(TeamLayer {
            role: crate::models::role_body(&team.lead),
            append: Some(crate::team::runtime::leader_prompt_append(&team)),
            source: Some(team.lead.clone()),
        }),
        Some(_) => {
            // 成员子会话：成员 id 存在 `title` 里（建子会话时写入）。
            let member_id = s.title.clone();
            let role = crate::models::role_body(&member_id);
            Some(TeamLayer {
                role,
                append: crate::team::runtime::member_prompt_append(&team, &member_id),
                source: Some(member_id),
            })
        }
    }
}

/// 把工作区的 `append_system.md` 与团队段合并：工作区段在前，团队段在后。
///
/// 顺序理由：工作区段是「这个仓库里的额外要求」，团队段是「在这支团队里怎么协作」；
/// 越具体的越靠后（与规则的层叠同向），模型读到后面时前者已在上下文里。
fn merge_append(workspace: Option<String>, team: Option<String>) -> Option<String> {
    match (workspace, team) {
        (None, None) => None,
        (Some(a), None) | (None, Some(a)) => Some(a),
        (Some(a), Some(b)) => Some(format!("{a}\n\n{b}")),
    }
}

/// 角色正文来自哪里（`None` = 内置默认）。供预览端点与日志说清「角色来自哪」。
pub fn role_source(db: &crate::db::Db, cwd: &str, session: Option<&str>) -> RoleSource<'static> {
    // 与 `load` 同一优先级：**只有工作区文件**（`.coder/system.md` / `.pi/system.md`）压得过团队层；
    // 全局默认预设压不过（团队选中即队长身份）。判据是 `RoleSource::Project`，不是「有没有角色」——
    // 真机上全局默认是「自主交付助手」时，正文已是主控的、source 却报预设（2026-11-26 实测）。
    let ws_source = resolve_role(db, cwd, session).1;
    if matches!(ws_source, RoleSource::Project(_)) {
        return ws_source;
    }
    match team_layer(db, session) {
        Some(t) if t.role.is_some() => match t.source {
            Some(id) => RoleSource::Preset(id),
            None => ws_source,
        },
        _ => ws_source,
    }
}

/// 读工作区的两个角色文件（`.coder/system.md` 优先，`.pi/system.md` 回落）。
///
/// 注意：两个文件都没读到正文时返回 `None`——不能因为「试过 `.pi/system.md`」
/// 就报它生效（那会让预览端点指向一个不存在的文件）。
fn read_role(cwd: &str) -> (Option<String>, Option<&'static str>) {
    let root = Path::new(cwd);
    if let Some(text) = read_text(&root.join(SYSTEM_FILE), "system") {
        if read_text_quiet(&root.join(PI_SYSTEM_FILE)) {
            tracing::info!(
                ignored = %root.join(PI_SYSTEM_FILE).display(),
                used = %root.join(SYSTEM_FILE).display(),
                "{PI_SYSTEM_FILE} 与 {SYSTEM_FILE} 同时存在，按优先级忽略前者"
            );
        }
        return (Some(text), Some(SYSTEM_FILE));
    }
    match read_text(&root.join(PI_SYSTEM_FILE), "system") {
        Some(text) => (Some(text), Some(PI_SYSTEM_FILE)),
        None => (None, None),
    }
}

/// 读单个文件；`NotFound` 静默，其它 IO 错误告警后当作「无」。
fn read_text(path: &Path, label: &str) -> Option<String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!(path = %path.display(), "读取 {label} 文件失败，已忽略: {e}");
            return None;
        }
    };
    if crate::text::looks_binary(&bytes) {
        tracing::warn!(path = %path.display(), "{label} 文件疑似二进制，已忽略");
        return None;
    }
    let decoded = crate::encoding::decode_file_bytes(&bytes);
    let text = decoded.text.trim();
    if text.is_empty() {
        return None;
    }
    tracing::info!(path = %path.display(), "已载入 {label} 文件");
    Some(text.to_string())
}

/// 只为回答「另一个文件存在吗」：内容不用，读到即返回。
fn read_text_quiet(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| !crate::text::looks_binary(&bytes))
}

#[cfg(test)]
mod tests;
