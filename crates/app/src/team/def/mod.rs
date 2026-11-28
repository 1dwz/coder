//! Orchestrator 的内置协作名册（不再有 `team.json` 或外部团队目录）。
//!
//! 团队关系是代码事实：Orchestrator 是唯一首领，Worker / Task-Acceptance 是固定成员，
//! `<数据目录>/Agents/*.md` 里的外部子代理自动加入名册。`sessions.team_id` 只在角色为
//! Orchestrator（或成员的子会话）时持有 [`ORCHESTRATOR_ID`]，用于复用既有的任务表与
//! 成员子会话引擎。

use serde::{Deserialize, Serialize};

use crate::roles;

/// 内置协作编排的标识；不是用户可创建的团队。
pub const ORCHESTRATOR_ID: &str = "orchestrator";

/// 一支编排名册的成员。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// 角色 id（内置角色或外部 Agents 文件名）。
    pub id: String,
    /// 名册上的一句话职责。
    #[serde(default)]
    pub role: String,
    /// 团队内补充指令；当前内置流程写在 Orchestrator 角色正文里，通常为空。
    #[serde(default)]
    pub instructions: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    pub lead: String,
    #[serde(default)]
    pub description: String,
    pub members: Vec<Member>,
}

fn roster_role(id: &str) -> String {
    let Some(r) = roles::find(id) else {
        return id.to_string();
    };
    match (r.description.trim(), r.when_use.trim()) {
        ("", "") => r.name,
        (d, "") => d.to_string(),
        ("", w) => format!("{}：{w}", r.name),
        (d, w) => format!("{d}（何时使用：{w}）"),
    }
}

/// 构造当前可用的内置名册：Orchestrator + 所有其它角色（含外部 Agents）。
///
/// 名册是**代码派生**的：`roles::list()` 每次现读（内置在前、外部按 id 排序），所以
/// `Agents/` 里增删文件下一轮就是新名单，不需要重启，也没有可编辑的团队定义。
pub fn built_in() -> Team {
    let mut members = vec![Member {
        id: roles::ORCHESTRATOR_ID.to_string(),
        role: roster_role(roles::ORCHESTRATOR_ID),
        instructions: String::new(),
    }];
    for r in roles::list() {
        if r.id == roles::ORCHESTRATOR_ID {
            continue;
        }
        members.push(Member {
            id: r.id.clone(),
            role: roster_role(&r.id),
            instructions: String::new(),
        });
    }
    Team {
        lead: roles::ORCHESTRATOR_ID.to_string(),
        description: "Orchestrator 按关注点派专家成员（规划 / 排查 / 审计 / 文档 / 交付），Task-Acceptance 做独立验收。".into(),
        members,
    }
}

/// 只有内置编排 id 可加载。
pub fn load(id: &str) -> Option<Team> {
    (id.trim() == ORCHESTRATOR_ID).then(built_in)
}

/// 成员在名册上的生效职责。
pub fn effective_role(member: &Member) -> String {
    if !member.role.trim().is_empty() {
        return member.role.trim().to_string();
    }
    roster_role(&member.id)
}

/// 供名册端点序列化。
pub fn to_json(id: &str, team: &Team) -> serde_json::Value {
    let members: Vec<serde_json::Value> = team
        .members
        .iter()
        .map(|m| {
            let role = roles::find(&m.id);
            serde_json::json!({
                "id": m.id,
                "role": m.role,
                "instructions": m.instructions,
                "effective_role": effective_role(m),
                "is_lead": m.id == team.lead,
                "agent_exists": role.is_some(),
                "builtin": role.as_ref().is_some_and(|r| r.builtin),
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
