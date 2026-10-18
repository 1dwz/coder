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
    /// 本 run 是不是某个**活跃目标的当前轮**。
    ///
    /// 为真时 goal 协议工具（`finish_goal` / `get_goal_status`）**越过两层白名单**：
    /// 它们是目标的唯一完成出口，不是「能力」。详见 [`crate::tool_catalog::is_goal_tool`]。
    ///
    /// 必须由调用方显式传：普通对话（`false`）里这两个名字照旧被 roster 裁剪。
    goal_active: bool,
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
        goal_active: bool,
        tool_limit: Option<&'a [String]>,
    ) -> Self {
        Self {
            cwd,
            mode,
            goal_active,
            tool_limit,
        }
    }

    /// 裁定一次调用（或一个待下发的定义）。
    pub fn check(&self, canonical: &str, _raw: &str) -> GateDecision {
        // **goal 协议工具越过两层白名单**（唯一判据：`tool_catalog::is_goal_tool`）。
        //
        // 为什么必须早退而不是在两层里各加一个例外：目标一旦开启，`finish_goal` 就是
        // 目标的**唯一完成出口**（目标提示词这么要求模型）。用 `minimal` 等收窄模式开启目标时，
        // roster 里没有它 → 模型照提示词去调只会拿到「不允许调用 finish_goal」→ 目标永远
        // 无法以 complete 收尾，只能烧到轮数上限判 failed。执行期与装配期共用本函数，
        // 因此两处同时豁免，不会留下「不下发但能执行」的旁路。
        //
        // 反向对照：删掉本段，`pipeline.rs::goal工具在目标轮越过模式白名单` 即红。
        if self.goal_active && crate::tool_catalog::is_goal_tool(canonical) {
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

    #[test]
    fn 只读模式拒绝写类工具但放行读类与外部工具() {
        let p = Pipeline::new("", &RunMode::Plan, false, None);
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
        let p = Pipeline::new("", &RunMode::Default, false, None);
        assert!(p.check("write_file", "write_file").allowed());
        assert!(p.check("mcp__x__y", "mcp__x__y").allowed());
    }

    /// 模式的 roster 是**绝对白名单**：名单外一律拒（含协议工具以外的内置与外部名）。
    #[test]
    fn 模式白名单拒绝名单外的一切() {
        use std::sync::Arc;
        let m = RunMode::Mode(Arc::from(crate::preset::MINIMAL));
        let p = Pipeline::new("", &m, false, None);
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
        let p = Pipeline::new("", &RunMode::Plan, false, None);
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
        let p = Pipeline::new("", &RunMode::Default, false, Some(&limit));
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
        let p = Pipeline::new(&cwd, &mode, false, None);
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
        let p = Pipeline::new(&cwd, &mode, false, None);
        for name in crate::tool_catalog::protocol_names() {
            assert!(
                !p.check(&name, &name).allowed(),
                "空 roster 是全拒，{name} 也不留"
            );
        }
        assert!(!p.check("read_file", "read_file").allowed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **goal 协议工具在目标轮越过两层白名单**（用户报：「minimal 模式下开启目标，模型没有
    /// finish_goal」）。
    ///
    /// 缺陷形态：`append_conditional_defs(goal_active=true)` 确实把 `finish_goal` /
    /// `get_goal_status` 追加进了 defs，但紧接着 `apply_pipeline` 用模式 roster 过滤，
    /// 而 `preset::MINIMAL_TOOLS` 里没有这两个名字 → 它们被**静默裁掉**。模型照目标提示词
    /// 去调只会拿到「不允许调用 finish_goal」，于是目标永远无法以 complete 收尾，只能烧到
    /// 轮数上限判 failed。执行期同一个 `Pipeline` 再拒一次，两处都堵死。
    ///
    /// 反向对照：删掉 `Pipeline::check` 开头那段 `is_goal_tool` 早退，本用例即红。
    #[test]
    fn goal工具在目标轮越过模式白名单() {
        // minimal 的 roster 是绝对白名单，且**不含** finish_goal / get_goal_status。
        let minimal = RunMode::Mode(std::sync::Arc::from(crate::preset::MINIMAL));
        assert!(
            !crate::preset::MINIMAL_TOOLS.contains(&crate::goal::TOOL_NAME),
            "前提：minimal roster 不含 finish_goal，否则本用例测不出豁免"
        );
        // ① 目标轮（goal_active=true）：两个 goal 工具都放行，不受 roster 约束。
        let g = Pipeline::new("", &minimal, true, None);
        for name in crate::tool_catalog::goal_tool_names() {
            assert!(
                g.check(&name, &name).allowed(),
                "目标轮里 {name} 必须越过模式白名单（它是目标的完成出口）"
            );
        }
        // 豁免**不得溢出**到能力类工具：minimal roster 外的照旧拦。
        assert!(!g.check("search_code", "search_code").allowed());
        // roster 内的照常放行。
        assert!(g.check("read_file", "read_file").allowed());

        // ② 非目标轮（goal_active=false）：同一个模式里它们照旧被 roster 裁掉——
        //    否则任何会话都能凭空看到一个用不上的「结束目标」。
        let n = Pipeline::new("", &minimal, false, None);
        for name in crate::tool_catalog::goal_tool_names() {
            assert!(
                !n.check(&name, &name).allowed(),
                "普通对话里 {name} 必须仍受模式白名单约束"
            );
        }
    }

    /// goal 协议工具同样越过**子代理类型白名单**（第二层）。
    ///
    /// 与 [`协议工具不受子代理类型白名单约束`] 的分工：那条管 `update_plan` / `finish_task`
    /// （恒开，与 goal 无关）；本条管 `finish_goal` / `get_goal_status`（**只在目标轮**）。
    /// 两条不能合并成一条：合并后任一方失效都会被另一方的断言掩盖。
    ///
    /// 反向对照：把早退条件里的 `self.goal_active &&` 去掉，`goal_active=false` 那半条即红。
    #[test]
    fn goal工具在目标轮越过子代理类型白名单() {
        let limit: Vec<String> = ["read_file", "list_dir"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let g = Pipeline::new("", &RunMode::Default, true, Some(&limit));
        for name in crate::tool_catalog::goal_tool_names() {
            assert!(
                g.check(&name, &name).allowed(),
                "目标轮里 {name} 不得被类型白名单裁掉"
            );
        }
        assert!(!g.check("write_file", "write_file").allowed());

        // 非目标轮：类型白名单照常管辖（这里 Default 模式不拦，所以拦截只能来自类型层）。
        let n = Pipeline::new("", &RunMode::Default, false, Some(&limit));
        for name in crate::tool_catalog::goal_tool_names() {
            assert!(
                !n.check(&name, &name).allowed(),
                "非目标轮里 {name} 必须仍受类型白名单约束"
            );
        }
    }
}
