//! 工具执行流水线的门禁：**装配期**（下发哪些工具）与**执行期**（允许不允许跑）
//! 共用同一份判据。
//!
//! 为什么必须共用（血的教训，见 `.coder/memory/工具开关子系统.md`）：
//! 这两个阶段原先各写一份判定——装配期在 `tool_catalog::apply_*`，执行期在
//! `agent::execute_tool_round` 的 `verdict` 闭包。任何一处漏改都会留下
//! 「不下发但照样执行」或「下发却执行报错」的旁路，而症状都不报错、极难归因。
//! 现在两边都调 [`Pipeline::check`]，改判据只改一处。
//!
//! 顺序即优先级：先按**任务**（模式 / 预设），再按**项目**（工具开关）。
//! `canonical` 与 `raw` 都要问一次：内置工具的变形名由装配期归一，而 MCP 的分发
//! 按**原始全名**精确路由——只问归一化名等于把白名单建在「归一化恰好不改 MCP 名」
//! 的隐含前提上。

use crate::run_mode::RunMode;
use crate::tool_policy::ToolPolicy;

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

/// 有序门禁链。
///
/// 两段判据，职责不重叠：
/// 1. **任务级**（模式 roster）——名字集合语义，由 [`RunMode::restriction_at`] 表达；
/// 2. **项目级**（`.coder/tools.json`）——内置轴是名字集合，MCP / 插件轴是**前缀 + 清单**
///    语义（`mcp__*` 里只有清单内的放行，但清单外的名字无法枚举），因此交给
///    [`ToolPolicy::deny_reason`]（它已内置前缀分流）。强行把项目级折进名字集合
///    会漏掉 MCP / 插件，反而制造「下发集合与开关面各算一遍」的回归。
///
/// `cwd` 必须传入：工作区自定义模式（`.coder/modes/*.md`）的 roster 只能靠 cwd 解析得到。
/// 拿不到 cwd 时用空串（只看内置模式）——**但生产路径必须传真实 cwd**，否则自定义模式会被
/// 静默当成「不认识」而全拒。
pub struct Pipeline<'a> {
    /// 工作区根（解析模式定义用）。
    cwd: &'a str,
    mode: &'a RunMode,
    policy: &'a ToolPolicy,
}

impl<'a> Pipeline<'a> {
    pub fn new(cwd: &'a str, mode: &'a RunMode, policy: &'a ToolPolicy) -> Self {
        Self { cwd, mode, policy }
    }

    /// 裁定一次调用（或一个待下发的定义）。
    ///
    /// 先按任务级名字集合，再按策略的前缀分流（两个名字都问一次：`canonical` 让内置
    /// 变形名归位，`raw` 保 MCP 原全名能精确路由）。
    pub fn check(&self, canonical: &str, raw: &str) -> GateDecision {
        if !self.mode.restriction_at(self.cwd).permits(canonical) {
            return GateDecision {
                canonical: canonical.to_string(),
                reason: Some(self.mode.deny_reason_at(self.cwd, canonical)),
            };
        }
        if let Some(reason) = self
            .policy
            .deny_reason(canonical)
            .or_else(|| self.policy.deny_reason(raw))
        {
            return GateDecision {
                canonical: canonical.to_string(),
                reason: Some(reason),
            };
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
        let open = ToolPolicy::default_open();
        let p = Pipeline::new("", &RunMode::Plan, &open);
        assert!(!p.check("write_file", "write_file").allowed());
        assert!(!p.check("run_command", "run_command").allowed());
        assert!(p.check("read_file", "read_file").allowed());
        // 外部工具宿主判不了读写 → 不受模式约束（边界已如实声明）
        assert!(p
            .check("mcp__github__search_code", "mcp__github__search_code")
            .allowed());
    }

    #[test]
    fn 默认模式与未裁剪策略放行一切() {
        let open = ToolPolicy::default_open();
        let p = Pipeline::new("", &RunMode::Default, &open);
        assert!(p.check("write_file", "write_file").allowed());
        assert!(p.check("mcp__x__y", "mcp__x__y").allowed());
    }

    #[test]
    fn 收窄策略拒绝清单外的内置但放行协议与插件() {
        let policy = ToolPolicy::restricted_to(&["read_file"]);
        let p = Pipeline::new("", &RunMode::Default, &policy);
        assert!(p.check("read_file", "read_file").allowed());
        assert!(!p.check("edit_file", "edit_file").allowed());
        // 协议工具与插件工具恒放行（不在收窄面内）
        assert!(p.check("finish_task", "finish_task").allowed());
        assert!(p.check("ex__plugin__do_it", "ex__plugin__do_it").allowed());
    }

    /// 拒绝文案来自 `RunMode::deny_reason_at`（唯一实现），执行期与流水线一致。
    #[test]
    fn 拒绝文案是可读的中文并含工具名() {
        let open = ToolPolicy::default_open();
        let p = Pipeline::new("", &RunMode::Plan, &open);
        let d = p.check("write_file", "write_file");
        let reason = d.reason.unwrap();
        assert!(reason.contains("write_file"), "{reason}");
        assert!(reason.contains("只读"), "{reason}");
    }
}
