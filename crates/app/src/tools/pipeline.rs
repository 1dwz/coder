//! 工具执行流水线的门禁：**装配期**（下发哪些工具）与**执行期**（允许不允许跑）
//! 共用同一份判据。
//!
//! 为什么必须共用（血的教训）：这两个阶段原先各写一份判定——装配期在 `tool_catalog::apply_*`，
//! 执行期在 `agent::execute_tool_round` 的 `verdict` 闭包。任何一处漏改都会留下
//! 「不下发但照样执行」或「下发却执行报错」的旁路，而症状都不报错、极难归因。
//! 现在两边都调 [`Pipeline::check`]，改判据只改一处。
//!
//! # 两条轴：任务的运行模式 + 子代理类型的 tools
//!
//! 本仓曾有过一条**项目级工具开关**（`.coder/tools.json`，按工作区再收窄一次），
//! 已于 2026-10-08 **整份删除**：两条轴同时存在时，「为什么这个工具没下发」有四个可能
//! 的原因（模式 roster / 模式 read_only / 内置白名单 / MCP 白名单），而每一条的失效方式都不报错。
//!
//! 2026-10-09 新增的第二条轴是**子代理类型自己的 `tools`**（`tool_limit`），它与被删掉的那条
//! 有两点关键不同，因此不会重蹈覆辙：
//! ① 它是**同一个闭包求交**（`check` 里顺序判两层），不是又一个装配期的独立过滤器；
//! ② 拒绝文案**说清是哪一层拦的**——「模式不让用」与「你这种子代理类型不让用」的下一步动作
//!    完全不同（换模式 vs 换类型 / 改类型的 tools）。四个可能原因不报错的旧问题，正是不说清来源。
//!
//! `raw` 仍要问一次：内置工具的变形名由装配期归一，而 MCP 的分发按**原始全名**精确路由，
//! 只问归一化名等于把判定建在「归一化恰好不改 MCP 名」的隐含前提上。

use crate::run_mode::RunMode;

/// 一次门禁裁定。
#[derive(Debug, Clone)]
pub struct GateDecision {
    /// 归一化后的规范名（拒绝文案按它生成）。
    pub canonical: String,
    /// `None` = 放行；`Some(reason)` = 拒绝及人读原因。
    pub reason: Option<String>,
}

impl GateDecision {
    /// 是否放行。
    pub fn allowed(&self) -> bool {
        self.reason.is_none()
    }
}

/// 门禁：按**任务的运行模式**裁定（roster + 只读）。
///
/// `cwd` 必须传入：工作区自定义模式（`.coder/modes/*.md`）的 roster 只能靠 cwd 解析得到。
/// 拿不到 cwd 时用空串（只看内置模式）——**但生产路径必须传真实 cwd**，否则自定义模式会被
/// 静默当成「不认识」而全拒。
pub struct Pipeline<'a> {
    /// 工作区根（解析模式定义用）。
    cwd: &'a str,
    mode: &'a RunMode,
    /// 本 run **注入**的工具名（普通对话为空；目标轮 = `finish_goal` / `get_goal_status`）。
    ///
    /// 注入项**不受任何白名单管辖**（模式 roster 与子代理类型 `tools` 都不裁它们）——
    /// 不是因为「它们是协议工具所以要豁免」，而是因为它们**不在白名单管辖的集合里**：
    /// 组装侧由 `tool_catalog::inject_goal_defs` 在过滤之后放进 `defs`，本字段只是让执行期
    /// 认得出同一个集合（否则「下发时注入、执行时拒绝」）。
    ///
    /// 必须由调用方显式传（普通对话传空切片）：漏传的后果是目标轮里模型拿到一个调了必报错的
    /// `finish_goal`，且不报错。
    injected: &'a [String],
    /// 额外的工具白名单（`None` = 不额外限制）。
    ///
    /// 唯一来源是**子代理类型自己的 `tools`**（`subagent::child_tools`）。它与模式的 roster
    /// 是**求交**关系：两层都放行才放行。合成一条判据而不是在上层各判一次，是因为
    /// 「下发侧拦了但执行侧没拦」（或反之）正是本项目已经踩过的旁路形态。
    tool_limit: Option<&'a [String]>,
}

impl<'a> Pipeline<'a> {
    pub fn new(
        cwd: &'a str,
        mode: &'a RunMode,
        injected: &'a [String],
        tool_limit: Option<&'a [String]>,
    ) -> Self {
        Self {
            cwd,
            mode,
            injected,
            tool_limit,
        }
    }

    /// 本名是否属于本次**注入**的集合（[`Pipeline::injected`]）。
    fn is_injected(&self, canonical: &str) -> bool {
        self.injected.iter().any(|n| n == canonical)
    }

    /// 裁定一次调用（或一个待下发的定义）。
    pub fn check(&self, canonical: &str, _raw: &str) -> GateDecision {
        // **注入项不受白名单管辖**。这是「不在集合里」而不是「例外」：注入集合由
        // `tool_catalog::injected_tool_names(goal_active)` 给出，与白名单管辖的工具名集合
        // 没有交集（目标工具刻意不在 `catalog_names()` 里，用户也写不进模式 `tools`）。
        //
        // 历史（2026-10-19，别退回这个形态）：旧实现是「目标轮里 goal 协议工具越过两层白名单」
        // ——一个写在本函数开头的 `if self.goal_active && is_goal_tool(..)` 早退。它能让
        // `minimal` 开启目标后调得通 `finish_goal`，但代价是白名单多了一条例外：模式 roster
        // 写着收窄却挡不住那两个名字，而 `GET /api/tools` 与设置页又把它们当成可配置项列出。
        // 现在白名单零例外，目标工具只由 `goal_active` 决定存在与否。
        //
        // 反向对照：把 `injected` 恒传空切片，`pipeline.rs::注入项不受白名单管辖` 即红。
        if self.is_injected(canonical) {
            return GateDecision {
                canonical: canonical.to_string(),
                reason: None,
            };
        }
        if !self.mode.restriction_at(self.cwd).permits(canonical) {
            return GateDecision {
                canonical: canonical.to_string(),
                reason: Some(self.mode.deny_reason_at(self.cwd, canonical)),
            };
        }
        // 第二层：子代理类型自己的白名单（只对子代理非空）。拒绝文案必须说清
        // **是哪一层拦的**——「模式不让用」与「你这种子代理类型不让用」的下一步动作完全不同
        // （换模式 vs 换个类型 / 改类型的 tools）。
        //
        // **协议工具不受本层约束**：类型白名单回答「这个类型能对外部世界做什么」，
        // 而 `update_plan` / `finish_task` 只是本轮的协议动作（一个写库、一个声明收尾），
        // 不碰任何外部资源。让只读类型拿不到 `finish_task` 的后果不是「更安全」，而是
        // 它只能跑「追问一次 → 以正文收尾」的降级路径（实测 `explore` 即如此），
        // 而子代理指令又要求它用 `finish_task` 交付——提示词与下发的 `tools` 自相矛盾。
        // 模式层（上面那一步）不豁免：那是用户显式写的词表，`preset::MINIMAL_TOOLS`
        // 自己就列了这两个名字。
        if let Some(limit) = self.tool_limit {
            if !crate::tool_catalog::is_protocol(canonical) {
                let allowed = limit
                    .iter()
                    .any(|p| crate::tools::restriction::pattern_matches(p, canonical));
                if !allowed {
                    return GateDecision {
                        canonical: canonical.to_string(),
                        reason: Some(format!(
                            "不允许调用 {canonical}：它不在本子代理类型的工具白名单里（白名单：{}）。\
                             需要这个能力请换一个放行了该工具的子代理类型，或由用户调整该类型的 tools",
                            limit.join("、")
                        )),
                    };
                }
            }
        }
        GateDecision {
            canonical: canonical.to_string(),
            reason: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 无注入项的空切片：普通对话（非目标轮）的工具集里没有任何注入工具。
    const NONE: &[String] = &[];

    #[test]
    fn 只读模式拒绝写类工具但放行读类与外部工具() {
        let p = Pipeline::new("", &RunMode::Plan, NONE, None);
        assert!(!p.check("write_file", "write_file").allowed());
        assert!(!p.check("run_command", "run_command").allowed());
        assert!(p.check("read_file", "read_file").allowed());
        // 外部工具宿主判不了读写 → 不受模式约束（边界已如实声明）
        assert!(p
            .check("mcp__github__search_code", "mcp__github__search_code")
            .allowed());
    }

    #[test]
    fn 默认模式放行一切() {
        let p = Pipeline::new("", &RunMode::Default, NONE, None);
        assert!(p.check("write_file", "write_file").allowed());
        assert!(p.check("mcp__x__y", "mcp__x__y").allowed());
    }

    /// 模式的 roster 是**绝对白名单**：名单外一律拒（含协议工具以外的内置与外部名）。
    #[test]
    fn 模式白名单拒绝名单外的一切() {
        use std::sync::Arc;
        let m = RunMode::Mode(Arc::from(crate::preset::MINIMAL));
        let p = Pipeline::new("", &m, NONE, None);
        assert!(p.check("read_file", "read_file").allowed());
        assert!(
            p.check("run_command", "run_command").allowed(),
            "极简 roster 含 run_command"
        );
        assert!(!p.check("search_code", "search_code").allowed());
        assert!(!p.check("run_background", "run_background").allowed());
        // 外部工具同样按名字剔除（roster 是绝对白名单）
        assert!(!p.check("ex__plugin__do_it", "ex__plugin__do_it").allowed());
    }

    /// 拒绝文案来自 `RunMode::deny_reason_at`（唯一实现），执行期与流水线一致。
    #[test]
    fn 拒绝文案是可读的中文并含工具名() {
        let p = Pipeline::new("", &RunMode::Plan, NONE, None);
        let d = p.check("write_file", "write_file");
        let reason = d.reason.unwrap();
        assert!(reason.contains("write_file"), "{reason}");
        assert!(reason.contains("只读"), "{reason}");
    }

    /// **协议工具不受子代理类型白名单约束**。
    ///
    /// 为什么必须这样：类型的 `tools` 回答「这个类型能对外部世界做什么」，而
    /// `update_plan` / `finish_task` 只是本轮的协议动作（一个写库、一个声明收尾）。
    /// 把它们一并裁掉会让「只读类型」永远无法正常收尾——实测 `explore`
    /// （`tools: [read_file, list_dir, search_code]`）拿不到 `finish_task`，而它自己的指令
    /// 又要求用 `finish_task` 交付，提示词与下发的 `tools` 自相矛盾。
    ///
    /// 反向对照：把 `check` 里的 `is_protocol` 判断删掉，本用例即红。
    #[test]
    fn 协议工具不受子代理类型白名单约束() {
        // 一个只许读的白名单，正是内置 explore 的形状
        let limit: Vec<String> = ["read_file", "list_dir", "search_code"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let p = Pipeline::new("", &RunMode::Default, NONE, Some(&limit));
        // 协议工具：放行
        for proto in crate::tool_catalog::protocol_names() {
            assert!(
                p.check(&proto, &proto).allowed(),
                "协议工具 {proto} 不得被类型白名单裁掉"
            );
        }
        // 非协议的内置工具：该拦的照旧拦（豁免不得溢出到能力类工具）
        assert!(!p.check("write_file", "write_file").allowed());
        assert!(!p.check("search_code_x", "search_code_x").allowed());
        // 名单内的照常放行
        assert!(p.check("read_file", "read_file").allowed());
        // 外部工具不在名单里 → 照旧拦（豁免只针对协议工具名，不得按前缀放宽）
        assert!(!p.check("mcp__github__x", "mcp__github__x").allowed());
    }

    /// 模式层**不**豁免协议工具：那是用户显式写的词表，极简自己就列了这两个名字。
    ///
    /// 用工作区自定义模式来测：`RunMode::Mode` 持的是模式**名**，roster 由
    /// `restriction_at(cwd)` 从该 cwd 的定义解析得到。
    #[test]
    fn 模式层仍然可以拒绝协议工具() {
        let dir = std::env::temp_dir().join(format!("coder-pipeline-mode-{}", std::process::id()));
        let md = dir
            .join(crate::modes::MODES_DIR)
            .join("narrow")
            .join(crate::modes::MODE_FILE);
        std::fs::create_dir_all(md.parent().unwrap()).unwrap();
        // 自定义模式：roster 只列 read_file（**没有** finish_task）
        std::fs::write(
            &md,
            "---\ndescription: 窄名单\ntools: [read_file]\n---\n正文\n",
        )
        .unwrap();
        let cwd = dir.to_string_lossy().to_string();
        let mode = RunMode::Mode(std::sync::Arc::from("narrow"));
        let p = Pipeline::new(&cwd, &mode, NONE, None);
        assert!(p.check("read_file", "read_file").allowed());
        assert!(
            !p.check("finish_task", "finish_task").allowed(),
            "模式的 roster 是绝对白名单，协议工具也不得越过用户显式写的词表"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 空 roster（`tools: []`）到底留下了什么：实测是**一个都不留**（协议工具也被拒）。
    ///
    /// 钉住它的理由：文档与记忆里长期写着「`[]` = 全拒（只留协议工具）」，而 `[]` 经
    /// `Mode::restriction` → `allow_only(空集)` 就是全拒，没有任何协议工具豁免。
    /// 这条断言与那句话只能有一方是对的。
    #[test]
    fn 空roster连协议工具也拒() {
        let dir = std::env::temp_dir().join(format!("coder-pipeline-empty-{}", std::process::id()));
        let md = dir
            .join(crate::modes::MODES_DIR)
            .join("empty")
            .join(crate::modes::MODE_FILE);
        std::fs::create_dir_all(md.parent().unwrap()).unwrap();
        std::fs::write(&md, "---\ndescription: 空名单\ntools: []\n---\n正文\n").unwrap();
        let cwd = dir.to_string_lossy().to_string();
        let mode = RunMode::Mode(std::sync::Arc::from("empty"));
        let p = Pipeline::new(&cwd, &mode, NONE, None);
        for name in crate::tool_catalog::protocol_names() {
            assert!(
                !p.check(&name, &name).allowed(),
                "空 roster 是全拒，{name} 也不留"
            );
        }
        assert!(!p.check("read_file", "read_file").allowed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **注入项不受白名单管辖**（用户报：「minimal 模式下开启目标，模型没有 finish_goal」）。
    ///
    /// 判据是**注入集合**而不是「goal 工具特例」：目标轮由
    /// `tool_catalog::injected_tool_names(true)` 给出注入名，它们不参与白名单判定；
    /// 普通对话注入集合为空，同样的名字照旧被 roster 裁掉。
    ///
    /// 为什么必须是「不在集合里」而不是「早退豁免」：豁免让白名单多出例外，用户写的
    /// 收窄（`tools: [...]`）挡不住它们，而 `GET /api/tools` 又把它们当成可配置项列出
    /// ——结构上自相矛盾。注入则把「本 run 有哪些工具」与「白名单允许哪些」拆成两件事。
    ///
    /// 反向对照：把 `injected` 恒传 [`NONE`]，本用例即红。
    #[test]
    fn 注入项不受白名单管辖() {
        // minimal 的 roster 是绝对白名单，且**不含** finish_goal / get_goal_status。
        let minimal = RunMode::Mode(std::sync::Arc::from(crate::preset::MINIMAL));
        assert!(
            !crate::preset::MINIMAL_TOOLS.contains(&crate::goal::TOOL_NAME),
            "前提：minimal roster 不含 finish_goal，否则本用例测不出注入"
        );
        // ① 目标轮：注入集合里的名字放行，不受 roster 约束。
        let injected = crate::tool_catalog::injected_names(crate::goal::GoalRound::Execute);
        let g = Pipeline::new("", &minimal, &injected, None);
        for name in crate::tool_catalog::goal_tool_names() {
            assert!(
                g.check(&name, &name).allowed(),
                "目标轮里 {name} 必须可用（它由 inject_goal_defs 注入，不在白名单管辖范围）"
            );
        }
        // 注入**不得溢出**到能力类工具：minimal roster 外的照旧拦。
        assert!(!g.check("search_code", "search_code").allowed());
        // roster 内的照常放行。
        assert!(g.check("read_file", "read_file").allowed());

        // ② 非目标轮：注入集合为空，同一个模式里它们照旧被 roster 裁掉——
        //    否则任何会话都能凭空看到一个用不上的「结束目标」。
        let none = crate::tool_catalog::NO_INJECTED.to_vec();
        let n = Pipeline::new("", &minimal, &none, None);
        for name in crate::tool_catalog::goal_tool_names() {
            assert!(
                !n.check(&name, &name).allowed(),
                "普通对话里 {name} 必须仍受模式白名单约束"
            );
        }
    }

    /// 注入项同样不受**子代理类型白名单**（第二层）管辖。
    ///
    /// 与 [`协议工具不受子代理类型白名单约束`] 的分工：那条管 `update_plan` / `finish_task`
    /// （恒开协议工具，与 goal 无关）；本条管注入集合。两条不能合并成一条：
    /// 合并后任一方失效都会被另一方的断言掩盖。
    ///
    /// 反向对照：把 `injected` 恒传 [`NONE`]，`目标轮` 那半条即红。
    #[test]
    fn 注入项不受子代理类型白名单管辖() {
        let limit: Vec<String> = ["read_file", "list_dir"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let injected = crate::tool_catalog::injected_names(crate::goal::GoalRound::Execute);
        let g = Pipeline::new("", &RunMode::Default, &injected, Some(&limit));
        for name in crate::tool_catalog::goal_tool_names() {
            assert!(
                g.check(&name, &name).allowed(),
                "目标轮里 {name} 不得被类型白名单裁掉"
            );
        }
        assert!(!g.check("write_file", "write_file").allowed());

        // 非目标轮：类型白名单照常管辖（这里 Default 模式不拦，所以拦截只能来自类型层）。
        let none = crate::tool_catalog::NO_INJECTED.to_vec();
        let n = Pipeline::new("", &RunMode::Default, &none, Some(&limit));
        for name in crate::tool_catalog::goal_tool_names() {
            assert!(
                !n.check(&name, &name).allowed(),
                "非目标轮里 {name} 必须仍受类型白名单约束"
            );
        }
    }
}
