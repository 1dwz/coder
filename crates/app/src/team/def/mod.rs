//! 多角色团队：**定义层**（`<数据目录>/Models/<团队>/team.json` 的读写与校验）。
//!
//! # 复刻对象与本地化取舍
//!
//! 模型复刻 open-vetta 的 agent-teams：**智能体（角色）≠ 团队**。角色是一个人设 + 一套技能；
//! 团队是「队长 + 若干成员 + 每个成员在这支团队里的任务书」。流程**写在队长的任务书里**，
//! 不写死在代码里——改流程就是改一段文字。
//!
//! 上游把两者放在独立的 `agent-teams/agents/` 与 `agent-teams/teams/` 下；本仓把两者都放在
//! 既有的 `Models/` 下，**用文件名区分**：有 `team.json` 的目录是团队，有 `system.md` 的是角色。
//! 理由：用户已经按 `Models/<角色>/` 的约定建好了一批角色，团队只是「在它们之上再编个组」，
//! 另起一棵目录树会让同一个人设出现两个家。
//!
//! # 三条口径
//!
//! 1. **成员只引用、不复制**：`members[].id` 就是 `Models/` 下的角色目录名。上游有「引用 / 复制」
//!    两种绑定，本仓只做引用——单人自托管没有「团队私有副本」的真实需求，少一种状态就少一处漂移。
//! 2. **队长也是成员**：`lead` 必须出现在 `members` 里，且不多不少一个。队长 = 用户的唯一对话入口。
//! 3. **任务书是增量**：`role`（团队内职责，进全队名册）与 `instructions`（只给它自己的补充指令）
//!    留空就回到角色档案的设定；它们追加在角色 `system.md` 之后，不替换它。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::models;

/// 团队清单文件名（固定）。目录里有它即视为团队。
pub const TEAM_FILE: &str = "team.json";

/// 一支团队的成员条目（= 角色 + 它在这支团队里的任务书）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// 角色 id（`Models/` 下的目录名，**引用**而非复制）。
    pub id: String,
    /// 团队内职责：一句话，进全队名册，是队长分派的依据。空 = 用角色档案的 `description`。
    #[serde(default)]
    pub role: String,
    /// 团队内补充指令：追加在该角色 `system.md` 之后的团队内交待。**只有它自己看得到**。
    /// 队长的 `instructions` 就是这支团队的**工作流**（「先设计、再实现、最后审查」）。
    #[serde(default)]
    pub instructions: String,
}

/// 一支团队（`team.json` 的形状）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    /// 队长的角色 id：用户的唯一对话入口，负责拆解、分派、验收、交付。必须是 `members` 之一。
    pub lead: String,
    /// 一句话说明（设置页展示）。
    #[serde(default)]
    pub description: String,
    /// 成员（含队长）。顺序即名册顺序。
    pub members: Vec<Member>,
}

/// 读取错误：区分「不是团队 / 坏文件」与「IO 失败」，调用方据此决定 400 还是 500。
#[derive(Debug)]
pub enum ReadError {
    /// JSON 解析失败或语义校验不过（队长不在成员里 / 成员为空）。
    Invalid(String),
    /// IO 错误（权限、被占用）。
    Io(std::io::Error),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Invalid(why) => write!(f, "团队定义无效：{why}"),
            ReadError::Io(e) => write!(f, "读取团队定义失败：{e}"),
        }
    }
}

/// 团队目录。`id` 为空时返回 `Models/` 本身（只用于展示）。
pub fn team_dir(id: &str) -> PathBuf {
    models::preset_dir(id)
}

/// 某个目录是不是团队目录。
pub fn is_team_dir(dir: &Path) -> bool {
    dir.join(TEAM_FILE).is_file()
}

/// 读一个团队定义。
///
/// 解析走 `crate::encoding::decode_file_bytes`（与本仓其它配置文件同一解码口径：UTF-8 BOM / UTF-16 都认）。
pub fn read_team(dir: &Path) -> Result<Team, ReadError> {
    let path = dir.join(TEAM_FILE);
    let raw = std::fs::read(&path).map_err(ReadError::Io)?;
    let text = crate::encoding::decode_file_bytes(&raw).text;
    let team: Team = serde_json::from_str(&text)
        .map_err(|e| ReadError::Invalid(format!("{} 不是合法的团队清单：{e}", path.display())))?;
    validate(&team)?;
    Ok(team)
}

/// 语义校验（解析成功 ≠ 定义可用）。
///
/// - 成员至少一人；
/// - `lead` 必须恰好在 `members` 里出现一次；
/// - 成员 id 不得重复（重复会让任务分派到「哪一个」产生歧义）。
pub fn validate(team: &Team) -> Result<(), ReadError> {
    if team.members.is_empty() {
        return Err(ReadError::Invalid("成员为空：至少要有队长".into()));
    }
    let mut seen = std::collections::BTreeSet::new();
    for m in &team.members {
        let id = m.id.trim();
        if id.is_empty() {
            return Err(ReadError::Invalid("成员 id 不能为空".into()));
        }
        if !seen.insert(id.to_string()) {
            return Err(ReadError::Invalid(format!("成员 {id} 出现了多次")));
        }
    }
    let leads = team.members.iter().filter(|m| m.id == team.lead).count();
    if leads != 1 {
        return Err(ReadError::Invalid(format!(
            "队长 `{}` 必须恰好是成员之一（当前匹配 {leads} 个）",
            team.lead
        )));
    }
    Ok(())
}

/// 按 id 读团队（目录不存在 / 不是团队 → `None`；坏了 → 告警并 `None`，不让一次列举失败）。
pub fn load(id: &str) -> Option<Team> {
    let dir = team_dir(id);
    if !is_team_dir(&dir) {
        return None;
    }
    match read_team(&dir) {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!(team = %id, "团队定义不可用，已跳过：{e}");
            None
        }
    }
}

/// 列出全部可用团队，按 id 排序（与 `models::list` 同口径：顺序稳定，前端列表不抖）。
/// 坏掉的团队**跳过并告警**，不让一个坏文件拖垮整个列表。
pub fn list() -> Vec<(String, Team)> {
    let Ok(rd) = std::fs::read_dir(models::root()) else {
        return Vec::new();
    };
    let mut out: Vec<(String, Team)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && is_team_dir(p))
        .filter_map(|p| {
            let id = p.file_name()?.to_string_lossy().into_owned();
            match read_team(&p) {
                Ok(t) => Some((id, t)),
                Err(e) => {
                    tracing::warn!(team = %id, "团队定义不可用，已跳过：{e}");
                    None
                }
            }
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// 保存团队定义（原子写：崩溃不留半截文件——半截 `team.json` 下次启动会被当成坏团队跳过，
/// 用户的编排就这么静默消失）。
///
/// 保存前校验，校验不过**不写**（与 `models::select` 同一纪律：不接受一个与所选不符的状态）。
pub fn save(id: &str, team: &Team) -> anyhow::Result<()> {
    let id = id.trim();
    if id.is_empty() {
        anyhow::bail!("团队 id 不能为空");
    }
    validate(team).map_err(|e| anyhow::anyhow!("{e}"))?;
    let dir = team_dir(id);
    std::fs::create_dir_all(&dir)?;
    // UTF-8 无 BOM、两空格缩进、末尾换行：可 diff、可进版本管理（与上游同一取舍）。
    let mut json = serde_json::to_string_pretty(team)?;
    json.push('\n');
    crate::text::write_atomic(&dir.join(TEAM_FILE), &json)
}

/// 删除团队（只删 `team.json`；角色目录是别人的资产，不动）。
/// 目录里只剩 `team.json` 时连目录一起删，避免留下一个空壳占着名字。
pub fn remove(id: &str) -> anyhow::Result<bool> {
    let dir = team_dir(id);
    let file = dir.join(TEAM_FILE);
    if !file.is_file() {
        return Ok(false);
    }
    std::fs::remove_file(&file)?;
    let empty = std::fs::read_dir(&dir)
        .map(|mut it| it.next().is_none())
        .unwrap_or(false);
    if empty {
        let _ = std::fs::remove_dir(&dir);
    }
    Ok(true)
}

/// 成员在团队里的**生效职责**：任务书的 `role` 优先，空则回落角色档案的 `description`。
///
/// 这是全队名册上那一行——队长据此决定派给谁。两处都空时回落 id（不编一个职责出来）。
pub fn effective_role(member: &Member) -> String {
    if !member.role.trim().is_empty() {
        return member.role.trim().to_string();
    }
    match crate::models::read_preset(&models::preset_dir(&member.id)) {
        Some(p) if !p.description.trim().is_empty() => p.description.trim().to_string(),
        _ => member.id.clone(),
    }
}

/// 供端点序列化：每个成员附带生效职责与「它的角色目录还在不在」。
pub fn to_json(id: &str, team: &Team) -> serde_json::Value {
    let members: Vec<serde_json::Value> = team
        .members
        .iter()
        .map(|m| {
            serde_json::json!({
                "id": m.id,
                "role": m.role,
                "instructions": m.instructions,
                "effective_role": effective_role(m),
                "is_lead": m.id == team.lead,
                // 角色目录被删是合法动作；如实报出来，队长才不会把任务派给一个不存在的人。
                "agent_exists": models::preset_dir(&m.id).join(models::SYSTEM_FILE).is_file(),
            })
        })
        .collect();
    serde_json::json!({
        "id": id,
        "lead": team.lead,
        "description": team.description,
        "members": members,
    })
}

#[cfg(test)]
mod tests;
