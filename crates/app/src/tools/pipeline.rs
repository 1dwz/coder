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
    /// 额外的工具白名单（`None` = 不额外限制）。
    ///
    /// 唯一来源是**子代理类型自己的 `tools`**（`subagent::child_tools`）。它与模式的 roster
    /// 是**求交**关系：两层都放行才放行。合成一条判据而不是在上层各判一次，是因为
    /// 「下发侧拦了但执行侧没拦」（或反之）正是本项目已经踩过的旁路形态。
    tool_limit: Option<&'a [String]>,
}

impl<'a> Pipeline<'a> {
    pub fn new(cwd: &'a str, mode: &'a RunMode, tool_limit: Option<&'a [String]>) -> Self {
        Self {
            cwd,
            mode,
            tool_limit,
        }
    }

    /// 裁定一次调用（或一个待下发的定义）。
    pub fn check(&self, canonical: &str, _raw: &str) -> GateDecision {
        if !self.mode.restriction_at(self.cwd).permits(canonical) {
            return GateDecision {
                canonical: canonical.to_string(),
                reason: Some(self.mode.deny_reason_at(self.cwd, canonical)),
            };
        }
        // 第二层：子代理类型自己的白名单（只对子代理非空）。拒绝文案必须说清
        // **是哪一层拦的**——「模式不让用」与「你这种子代理类型不让用」的下一步动作完全不同
        // （换模式 vs 换个类型 / 改类型的 tools）。
        if let Some(limit) = self.tool_limit {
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
        let p = Pipeline::new("", &RunMode::Plan, None);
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
        let p = Pipeline::new("", &RunMode::Default, None);
        assert!(p.check("write_file", "write_file").allowed());
        assert!(p.check("mcp__x__y", "mcp__x__y").allowed());
    }

    /// 模式的 roster 是**绝对白名单**：名单外一律拒（含协议工具以外的内置与外部名）。
    #[test]
    fn 模式白名单拒绝名单外的一切() {
        use std::sync::Arc;
        let m = RunMode::Mode(Arc::from(crate::preset::MINIMAL));
        let p = Pipeline::new("", &m, None);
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
        let p = Pipeline::new("", &RunMode::Plan, None);
        let d = p.check("write_file", "write_file");
        let reason = d.reason.unwrap();
        assert!(reason.contains("write_file"), "{reason}");
        assert!(reason.contains("只读"), "{reason}");
    }
}
