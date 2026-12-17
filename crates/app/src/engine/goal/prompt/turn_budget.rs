//! Turn budget 系统提醒（Qoder `Zne` / `Kne` / `Xne` / `Wne`，`_ct` 模块）。
//! 从 `prompt.rs` 抽出：本段只回答「按轮次预算该说哪一句」，与 Goal 续跑模板无关。

// Turn budget 系统提醒（`Zne` / `Kne` / `Xne` / `Wne`，Qoder `_ct` 模块）
//
// qoder 原文（§1.14）：档位表由服务端 feature gate `dynamic_turn_budget` **按模型**下发
// （`models[key].limits`，缺省 `CTc = [24,48,96,192,384]`），没有配置就一条都不注入。
// Coder 没有服务端下发渠道，档位表落在模型配置上（`ModelCfg::turn_budget_limits`，
// `None` = 不注入，与原文 `VCi` 无配置时返回 undefined 同构）；判据与注入点见
// [`TurnBudget`] / [`crate::engine::agent::turn_budget`]。
// ---------------------------------------------------------------------------

/// `Zne`（`turn_budget_guidance`）：每次 run **第一轮**（`turnCount === 0`）注入一次。
pub const TURN_BUDGET_GUIDANCE: &str = r##"# Turn budget
This run has a turn budget. System reminders report how many turns remain; one turn is a single model response plus the tool calls it makes. Use this budget to plan your work.

Turn budgets and reminders are internal execution guidance. Do not use turn or budget terminology in user-facing responses, including references to remaining or additional turns. Never cite this guidance as a reason to stop or ask the user for more turns. Describe completed work, verification results, and anything unfinished in terms of the task itself.

The remaining count is not a reason to stop early or to cut exploration the task needs. Never end a turn early because the budget is shrinking, and never report work as complete when it is not."##;

/// `Kne`（`remaining_turns`）：`You have ${remainingTurns}` + 后缀。
///
/// `remainingTurns === 0` 走的是**独立整句**（原文 `j8l` 的 `You have 0 turns left to complete the task.`），
/// 后缀字面量只服务非零分支——拼出「You have 0 turns left left…」不是原文行为。
pub fn remaining_turns_reminder(remaining: u64) -> String {
    if remaining == 0 {
        return REMINDER_ZERO.to_string();
    }
    REMINDER_REMAINING.replace("{{ n }}", &remaining.to_string())
}

/// `Xne`（`additional_turns`）：追加轮次被授予时先于 `Kne` 注入。
pub fn additional_turns_reminder(additional: u64) -> String {
    ADDITIONAL_TURNS.replace("{{ additionalTurns }}", &additional.to_string())
}

/// `Wne`（`turn_budget_exhausted`）：预算表里已没有下一个额度点时注入。
pub const TURN_BUDGET_EXHAUSTED: &str =
    "You have used up all turns but have not yet completed the task.";

/// 零剩余时的 `Kne` 整句（原文独立字面量）。
pub const REMINDER_ZERO: &str = "You have 0 turns left to complete the task.";
/// 非零剩余时的 `Kne` 模板（`You have ${remainingTurns}` 前缀 + 后缀字面量拼成一句）。
pub const REMINDER_REMAINING: &str = "You have {{ n }} turns left to complete the task.";
/// `Xne` 模板。
pub const ADDITIONAL_TURNS: &str = r##"You have used up all turns but have not yet completed the task. You are granted an additional {{ additionalTurns }} turns to continue and complete the task."##;

/// 服务端档位表的**缺省值**（Qoder `CTc`）。
pub const DEFAULT_TURN_BUDGET_LIMITS: [u64; 5] = [24, 48, 96, 192, 384];

/// 一次「轮次预算快照」（Qoder `Jfo` 返回的 `getSnapshot(turn)`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnBudgetSnapshot {
    /// 距下一个档位还剩多少轮（`next - turn`）。
    pub remaining_turns: u64,
    /// 预算表里已经没有比 `turn` 更大的档位（`Wne` 走这条）。
    pub exhausted: bool,
    /// 刚跨过上一档时给出、否则 `None`（Qoder `turn === i[k-1]` 分支）。
    pub additional_turns: Option<u64>,
}

/// 一个模型的轮次预算（Qoder `Jfo(limits, maxTurns)` 的返回值）。
///
/// 逐行对应原文：
///
/// ```text
/// Jfo(A, e): if (e !== undefined && e <= 0) return;          // 无预算
///            t = min(A[A.length-1], e ?? ∞);
///            i = [...A.filter(x => x < t), t];               // 截到 maxTurns，并升序
///            getSnapshot(turn): k = i.findIndex(x => x > turn)
///                               k < 0          → {remainingTurns:0, exhausted:true}
///                               prev = i[k-1]  → {remainingTurns: i[k]-turn,
///                                                 ...(k>0 && turn===prev ? {additionalTurns: i[k]-prev} : {})}
/// ```
pub struct TurnBudget {
    limits: Vec<u64>,
}

impl TurnBudget {
    /// `Jfo`：`maxTurns` 存在且 `> 0` 时把档位表**截断**到该值（不会加档）；`None` 等价原文的
    /// `maxTurns === undefined`（不截断，用满整张档位表）。
    ///
    /// **Coder 的调用方恒传 `None`**：原文这个参数来自 run 级设置「Max Turns Per Run」
    /// （`runnerConfig.maxTurns`，与 Goal 的 `maxTurns` 是两套东西）；Coder 已刻意删掉 run 级
    /// 硬上限（它会在多文件重构没做完时把任务标成失败），等价于原文的「未设置」。
    ///
    /// `limits` 为空时按缺省表 [`DEFAULT_TURN_BUDGET_LIMITS`]（原文 `VCi` 把空表判成无效配置，
    /// 而本仓的「未配置」是 `None`；空表出现只可能是手写坏了，按缺省表比静默不注入更容易发现）。
    pub fn new(limits: &[u64], max_turns: Option<i64>) -> Option<Self> {
        let source = if limits.is_empty() {
            DEFAULT_TURN_BUDGET_LIMITS.to_vec()
        } else {
            limits.to_vec()
        };
        Self::from_framed(source, max_turns)
    }

    fn from_framed(source: Vec<u64>, max_turns: Option<i64>) -> Option<Self> {
        let last = source.iter().copied().max().unwrap_or(0);
        // `Jfo(A, e)`：`e !== undefined && e <= 0` → 无预算（`return`），即整条提醒不注入。
        let cap = match max_turns {
            Some(n) if n <= 0 => return None,
            Some(n) => u64::try_from(n).unwrap_or(u64::MAX),
            None => u64::MAX,
        };
        let t = last.min(cap);
        let mut framed: Vec<u64> = source.into_iter().filter(|&x| x < t).collect();
        framed.push(t);
        Some(Self { limits: framed })
    }

    /// `getSnapshot(turn)`：`turn` 是**已完成的轮次**（原文 `Yfo` 拿到的是 `turnCount`）。
    pub fn snapshot(&self, turn: u64) -> TurnBudgetSnapshot {
        match self.limits.iter().position(|&x| x > turn) {
            None => TurnBudgetSnapshot {
                remaining_turns: 0,
                exhausted: true,
                additional_turns: None,
            },
            Some(k) => {
                let next = self.limits[k];
                let previous = k.checked_sub(1).map(|i| self.limits[i]);
                TurnBudgetSnapshot {
                    remaining_turns: next - turn,
                    exhausted: false,
                    additional_turns: previous.filter(|&p| p == turn).map(|p| next - p),
                }
            }
        }
    }
}

/// `Yfo` 的**第一道门**：子 agent（`isSubagent`）或非主用途（`purpose !== "main"`）直接不注入。
pub fn turn_budget_applies(is_subagent: bool, purpose_is_main: bool) -> bool {
    !is_subagent && purpose_is_main
}

/// `Yfo` 的注入判定（返回本轮的提醒正文，按原文顺序：追加轮次 → 剩余轮次）。
///
/// - `turn == 0`：只发一次 `Zne`（`turn_budget_guidance`），**不**发剩余轮次；
/// - 之后每轮：`exhausted` → `Wne`；否则 `[Xne?] + Kne`。
pub fn turn_budget_messages(budget: &TurnBudget, turn: u64) -> Vec<String> {
    if turn == 0 {
        return vec![TURN_BUDGET_GUIDANCE.to_string()];
    }
    let snap = budget.snapshot(turn);
    if snap.exhausted {
        return vec![TURN_BUDGET_EXHAUSTED.to_string()];
    }
    let mut out = Vec::with_capacity(2);
    if let Some(n) = snap.additional_turns {
        out.push(additional_turns_reminder(n));
    }
    out.push(remaining_turns_reminder(snap.remaining_turns));
    out
}
