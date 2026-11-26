//! 内置团队与角色的**播种**（只在缺失时写，不覆盖、不阻塞启动）。
//!
//! 与 `models::seed_default` / `builtin_skills::seed` 同三条边界：
//! - **不覆盖**：文件已存在就一个字节不动——用户改过的就是他的资产；
//! - **失败不阻塞启动**：目录不可写只告警；
//! - 只在缺失时写，可反复调用。
//!
//! 播什么：上游 open-vetta 的「主控 + 开发员 + 检索员 + 审计员」裁到用户点名的阵容——
//! **主控、编程专家、设计专家、审查专家**，外加一支把四者编成「设计工作流」的团队。
//! 流程写在主控的团队任务书里（「设计 → 实现 → 审查 → 有阻塞缺陷回到实现」），不写死在代码里。

use crate::models;
use crate::text::write_atomic;

use super::def::{self, Member, Team};

/// 内置角色 id（= `Models/` 下目录名）。
pub const LEAD: &str = "主控";
pub const CODER: &str = "编程专家";
pub const DESIGNER: &str = "设计专家";
pub const REVIEWER: &str = "审查专家";
/// 内置团队 id。
pub const DEV_TEAM: &str = "设计工作流";

const ROLE_BODY: &str = r#"You are the team lead: you decompose the goal, delegate each bounded step to the right specialist by id, verify what comes back, and own the final delivery. You do not do the specialists' work yourself.
<!-- desc: 拆解目标、分派任务、验收结果并对最终交付负责；用户的唯一对话入口 -->
"#;

const CODER_BODY: &str = r#"You are a senior software engineer on a team. You implement exactly the bounded task the lead delegated: read the relevant files first, make the smallest complete change, run the checks that prove it works, and report precisely what you changed and where. You never expand scope on your own; if the task is ambiguous or blocked, say exactly what is missing instead of guessing.
<!-- desc: 实现有边界的任务：读相关文件、最小完整改动、跑验证；不擅自扩大范围 -->
"#;

const DESIGNER_BODY: &str = r#"You are a product & interaction designer on a team. For the bounded task the lead delegated you produce concrete design artifacts — information architecture, screen-by-screen flows, states and edge cases, copy — written to files under `docs/design/` so the team can read them. You state assumptions explicitly and mark what needs the lead's decision.
<!-- desc: 产出可落地的设计物：信息架构、逐屏流程、状态与边界、文案；假设显式写出 -->
"#;

const REVIEWER_BODY: &str = r#"You are a strict reviewer on a team. You review the work the lead points you at with a red-team eye: correctness, security, edge cases, and unsupported claims. You rank findings by severity (blocking / should-fix / nit), each with file:line and a concrete fix. You never say "looks good" without having read the code; you never rewrite the work yourself — you report.
<!-- desc: 红队视角审查：正确性、安全、边界、无依据断言；按严重度排序，每条给 file:line -->
"#;

/// 主控在这支团队里的**工作流**（团队任务书）。改流程就改这段文字。
const LEAD_WORKFLOW: &str = r#"你是「设计工作流」的负责人。按下面的阶段推进，每一步都用 team_delegate_task 派给对应专家，再用 team_wait_tasks 等结果：

1. **设计**（→ 设计专家）：把用户目标落成设计物（信息架构 / 逐屏流程 / 状态与边界 / 文案），写到 `docs/design/`。
2. **实现**（→ 编程专家）：按设计物实现；任务正文要带上设计文件的路径与验收标准。
3. **审查**（→ 审查专家）：对实现做红队审查，产出按严重度排序的缺陷清单。
4. **返工判定**：有 **blocking** 缺陷 → 回到第 2 步（把缺陷清单原样派给编程专家），最多返工 3 轮；只有 should-fix / nit → 进入交付。
5. **交付**：把最终结果、设计物路径、仍存在的非阻塞缺陷如实汇总给用户。

纪律：
- 任务正文必须自足（目标、验收标准、相关文件路径）——专家看不到你的对话。
- 每一阶段的结论以专家**发布**的为准；没发布的等于没做。
- 不要亲自写设计或代码；你做拆解、分派、验收、交付。
"#;

fn seed_role(id: &str, title: &str, body: &str) -> anyhow::Result<()> {
    models::seed_preset(id, title, body)
}

fn seed_team(id: &str, team: &Team) -> anyhow::Result<()> {
    let dir = def::team_dir(id);
    let file = dir.join(def::TEAM_FILE);
    if file.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&dir)?;
    let mut json = serde_json::to_string_pretty(team)?;
    json.push('\n');
    write_atomic(&file, &json)
}

/// 播种内置角色与团队。可反复调用。
pub fn seed_builtin() -> anyhow::Result<()> {
    seed_role(LEAD, "主控", ROLE_BODY)?;
    seed_role(CODER, "编程专家", CODER_BODY)?;
    seed_role(DESIGNER, "设计专家", DESIGNER_BODY)?;
    seed_role(REVIEWER, "审查专家", REVIEWER_BODY)?;
    let team = Team {
        lead: LEAD.into(),
        description: "先设计、再实现、最后审查；有阻塞缺陷就回到实现。".into(),
        members: vec![
            Member {
                id: LEAD.into(),
                role: "拆解、分派、验收、交付".into(),
                instructions: LEAD_WORKFLOW.into(),
            },
            Member {
                id: DESIGNER.into(),
                role: "把目标落成设计物（信息架构 / 流程 / 状态 / 文案）".into(),
                instructions: String::new(),
            },
            Member {
                id: CODER.into(),
                role: "按设计物实现并自测".into(),
                instructions: String::new(),
            },
            Member {
                id: REVIEWER.into(),
                role: "红队审查，按严重度出缺陷清单".into(),
                instructions: String::new(),
            },
        ],
    };
    seed_team(DEV_TEAM, &team)
}
